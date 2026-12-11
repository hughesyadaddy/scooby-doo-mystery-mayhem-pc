//! Wave 0 split of game.rs: audio (EFNewAudioMgr voices -> Bevy audio entities, STREAM loader, capture,
//! device watch). Moved verbatim from game.rs (zero behavioural change); Shard A: STREAM loader
//! rewritten (prefetch, prioritised parallel reads, partial-data playback, no dropped voices).
#[allow(unused_imports)]
use crate::*;
use scooby_recomp::engine::audio::streamio::{self, StreamInfo, StreamPool};
// ---------------------------------------------------------------------------------------------
// audio: EFNewAudioMgr voices -> Bevy audio entities (SPU2 replacement, see audio/bevy_adapter)

/// J7: STREAM bank (VAG / INT) loader. Shard A: was one serial thread reading each file whole
/// before the voice could start (over a NAS disc a music .INT took seconds, the voice lines queued
/// behind it ran out their mgr length unheard, and a failed read was cached as failed for good).
/// Now (engine::audio::streamio): the level's stream bank is prefetched at level load on a small
/// reader pool (short files whole, long ones a pre-buffer), a keyed-on voice's file is read with
/// priority, long streams start from partial data while the rest streams in, and a voice whose
/// data is not in yet is held in the mgr (`EFNewAudioMgr::stream_hold`, clock stopped) instead of
/// dropped. Every stream voice start / miss is logged (`stream: voice start` / `stream: voice MISS`).
pub(crate) struct StreamLoader {
    pool: std::sync::Arc<std::sync::OnceLock<Option<StreamPool>>>,
    /// stream bank names the prefetch ran for ("" = not yet for this level)
    sig: String,
    /// serial -> stream voice waiting for its data
    pending: HashMap<u32, StreamWait>,
    /// serials already keyed on / given up (one log line and count each)
    started: HashSet<u32>,
    missed: HashSet<u32>,
    /// highest mgr serial seen (a smaller one = a new level's mgr)
    last_serial: u32,
    /// play_audio ran while no level was loaded (level change): reset the per-level state
    pub(crate) level_gap: bool,
}

struct StreamWait {
    path: String,
    since: std::time::Instant,
    frame: u32,
    ev: u32,
    retries: u32,
    last_try: std::time::Instant,
}

/// Shard A: stream voice counters for the whole run (summary at exit / in each start line)
pub(crate) static STREAM_VOICES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
pub(crate) static STREAM_MUSIC: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
pub(crate) static STREAM_MISSES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// a stream voice waiting longer than this for its data is given up (logged as a miss)
const STREAM_WAIT_MAX: std::time::Duration = std::time::Duration::from_secs(30);
/// reader threads (the NAS serves parallel ranged reads; one urgent voice never waits on music)
const STREAM_WORKERS: usize = 3;

enum StreamReady {
    Go(StreamInfo),
    Wait,
    Miss(&'static str),
}

pub(crate) fn stream_summary() -> String {
    use std::sync::atomic::Ordering::Relaxed;
    format!("voice starts {}, music starts {}, misses {}", STREAM_VOICES.load(Relaxed), STREAM_MUSIC.load(Relaxed), STREAM_MISSES.load(Relaxed))
}

impl StreamLoader {
    pub(crate) fn new(iso: String) -> Self {
        let pool = std::sync::Arc::new(std::sync::OnceLock::new());
        let p = pool.clone();
        // the disc index is walked off the main thread (a few directory reads over the network)
        let _ = std::thread::Builder::new().name("stream-index".into()).spawn(move || {
            let r = StreamPool::open(&iso, STREAM_WORKERS);
            match &r {
                Ok(_) => eprintln!("stream: reader pool ready ({STREAM_WORKERS} threads) on {iso}"),
                Err(e) => eprintln!("stream: disc index failed ({e}) on {iso}: stream voices / music disabled"),
            }
            let _ = p.set(r.ok());
        });
        StreamLoader { pool, sig: String::new(), pending: HashMap::new(), started: HashSet::new(), missed: HashSet::new(), last_serial: 0, level_gap: false }
    }

    fn pool(&self) -> Option<&StreamPool> {
        self.pool.get().and_then(|p| p.as_ref())
    }

    /// Level change: the new mgr hands out serials from 1 again.
    fn reset_level(&mut self) {
        for (s, w) in self.pending.drain() {
            eprintln!("stream: voice serial {s} ev {:#x} {} still loading at level change (not counted)", w.ev, w.path);
        }
        self.started.clear();
        self.missed.clear();
        self.sig.clear();
        self.last_serial = 0;
        self.level_gap = false;
    }

    /// Level load: queue the level's stream bank files (short ones whole, long ones a pre-buffer)
    /// and drop the previous level's idle buffers.
    fn prefetch_level(&mut self, a: &scooby_recomp::engine::audio::mgr::EFNewAudioMgr) {
        let banks: Vec<&scooby_recomp::engine::audio::bank::SoundBank> = a.banks.iter().flatten().filter(|b| b.sbh.is_stream()).collect();
        let sig = banks.iter().map(|b| b.name.as_str()).collect::<Vec<_>>().join("|");
        if sig.is_empty() || sig == self.sig {
            return;
        }
        let Some(pool) = self.pool() else { return };
        let paths: Vec<String> = banks.iter().flat_map(|b| b.sbh.samples.iter().map(|s| scooby_recomp::engine::audio::paths::stream_path(&s.name))).collect();
        let keep: HashSet<String> = paths.iter().map(|p| streamio::norm(p)).collect();
        pool.retain(&keep);
        let (mut n, mut bytes, mut absent) = (0usize, 0usize, 0usize);
        for p in &keep {
            match pool.buf(p) {
                Some(b) => {
                    let need = streamio::start_need(&b);
                    bytes += need.saturating_sub(b.filled());
                    n += 1;
                    pool.request(p, Some(need), false);
                }
                None => absent += 1,
            }
        }
        eprintln!("stream: level prefetch {sig}: {n} files, {} KB queued{}", bytes / 1024, if absent > 0 { format!(", {absent} not on the disc") } else { String::new() });
        self.sig = sig;
    }

    /// Header info of a loaded / loading stream (rate, interleaved) for the per-frame gains.
    fn info(&self, path: &str, rate: u32) -> Option<StreamInfo> {
        self.pool().and_then(|p| p.buf(path)).and_then(|b| streamio::stream_info(&b, rate))
    }

    /// Can stream voice `v` key on now?
    fn ready(&mut self, v: &scooby_recomp::engine::audio::mgr::Voice, path: &str, frame: u32) -> StreamReady {
        let now = std::time::Instant::now();
        let w = self.pending.entry(v.serial).or_insert_with(|| StreamWait { path: path.to_string(), since: now, frame, ev: v.event_id, retries: 0, last_try: now });
        let Some(pool) = self.pool.get() else { return StreamReady::Wait }; // index still being walked
        let Some(pool) = pool.as_ref() else { return StreamReady::Miss("no disc index") };
        let Some(b) = pool.request(path, None, true) else { return StreamReady::Miss("file not on the disc") };
        if b.failed() {
            if w.retries >= 3 {
                return StreamReady::Miss("disc read failed");
            }
            if now.duration_since(w.last_try).as_millis() >= 1000 || w.retries == 0 {
                w.retries += 1;
                w.last_try = now;
                eprintln!("stream: read of {path} failed; retry {} for voice serial {}", w.retries, v.serial);
                pool.retry(&b);
            }
            return StreamReady::Wait;
        }
        if b.filled() >= streamio::start_need(&b) {
            if let Some(info) = streamio::stream_info(&b, v.sample_rate) {
                return StreamReady::Go(info);
            }
        }
        if now.duration_since(w.since) > STREAM_WAIT_MAX {
            return StreamReady::Miss("data not in after 30 s");
        }
        StreamReady::Wait
    }

    fn log_start(&mut self, v: &scooby_recomp::engine::audio::mgr::Voice, info: &StreamInfo, music: bool, frame: u32) {
        use std::sync::atomic::Ordering::Relaxed;
        let w = self.pending.remove(&v.serial);
        if !self.started.insert(v.serial) {
            return; // re-key after an output device reopen
        }
        if music { STREAM_MUSIC.fetch_add(1, Relaxed) } else { STREAM_VOICES.fetch_add(1, Relaxed) };
        let (ms, f0) = w.map_or((0, frame), |w| (w.since.elapsed().as_millis(), w.frame));
        let b = &info.view.buf;
        eprintln!(
            "stream: {} start f{frame} serial {} ev {:#x} {} rate {} looped {} wait {ms} ms ({} frames) data {}/{} KB [{}]",
            if music { "music" } else { "voice" }, v.serial, v.event_id, b.path, info.rate, v.looped, frame.saturating_sub(f0), b.filled() / 1024, b.len / 1024, stream_summary()
        );
    }

    fn log_miss(&mut self, serial: u32, why: &str, frame: u32) {
        use std::sync::atomic::Ordering::Relaxed;
        let w = self.pending.remove(&serial);
        if !self.missed.insert(serial) {
            return;
        }
        STREAM_MISSES.fetch_add(1, Relaxed);
        let (path, ev, ms) = w.map_or((String::new(), 0, 0), |w| (w.path, w.ev, w.since.elapsed().as_millis()));
        eprintln!("stream: voice MISS f{frame} serial {serial} ev {ev:#x} {path}: {why} (waited {ms} ms) [{}]", stream_summary());
    }

    /// Pending voices the game stopped before their data came in (heard by nobody).
    fn sweep(&mut self, present: &HashSet<u32>, frame: u32) {
        let gone: Vec<u32> = self.pending.keys().filter(|s| !present.contains(s)).copied().collect();
        for s in gone {
            self.log_miss(s, "stopped by the game before its data arrived", frame);
        }
        self.started.retain(|s| present.contains(s));
        self.missed.retain(|s| present.contains(s));
    }

    pub(crate) fn pending_count(&self) -> usize {
        self.pending.len()
    }
}

/// A3: one SPU2 voice side as a Bevy audio source (REPLACEMENT for the SPU2 voice: spu::SpuVoice
/// plays the head once then loops from the ADPCM loop start, ADSR over the voice life, start delay
/// once before key-on). Side 0 = left-only, 1 = right-only stereo; the sink volume is VOLL/VOLR.
#[derive(Asset, TypePath, Clone)]
pub(crate) struct SpuClip {
    pub(crate) voice: SpuVoice,
    pub(crate) rate: u32,
    pub(crate) side: u8,
}

pub(crate) struct SpuDec {
    pub(crate) v: SpuVoice,
    pub(crate) rate: std::num::NonZero<u32>,
    pub(crate) side: u8,
    pub(crate) pend: Option<f32>,
}

impl Iterator for SpuDec {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        if let Some(x) = self.pend.take() {
            return Some(x);
        }
        let s = self.v.next()? as f32 / 32768.0;
        let (l, r) = if self.side == 0 { (s, 0.0) } else { (0.0, s) };
        self.pend = Some(r);
        Some(l)
    }
}

impl bevy_audio::Source for SpuDec {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> bevy_audio::ChannelCount {
        std::num::NonZero::new(2).unwrap()
    }
    fn sample_rate(&self) -> bevy_audio::SampleRate {
        self.rate
    }
    fn total_duration(&self) -> Option<std::time::Duration> {
        None
    }
}

impl bevy_audio::Decodable for SpuClip {
    type Decoder = SpuDec;
    fn decoder(&self) -> SpuDec {
        SpuDec { v: self.voice.clone(), rate: std::num::NonZero::new(self.rate.max(1)).unwrap(), side: self.side, pend: None }
    }
}

/// P34 PC category of a voice: interleaved stream = music, other stream = voice, bank = SFX.
/// P36 R5: voices of the original Options "movies" group (0x300: CS*_*.INT in-engine cut-scene
/// streams, interleaved like music) follow the PC "Voice / movies" volume, not Music.
pub(crate) fn pc_cat(group: Option<u32>, stream: bool, interleaved: bool) -> game_settings::Cat {
    use game_settings::Cat;
    match scooby_recomp::engine::audio::device::pc_category(group, stream, interleaved) {
        0 => Cat::Music,
        1 => Cat::Sfx,
        _ => Cat::Voice,
    }
}

/// P36 R2: the decoders of a voice's two sides (A4: interleaved .INT music: L = channel 0, R = 1)
pub(crate) fn spu_sides(v: &scooby_recomp::engine::audio::mgr::Voice, data: SpuData) -> [SpuVoice; 2] {
    [0u8, 1].map(|side| match &data {
        SpuData::Adpcm(d) if scooby_recomp::engine::audio::spu::is_interleaved(d) => SpuVoice::new(SpuData::Interleaved(d.clone(), side), v.sample_rate, v.pitch, v.adsr, v.looped, v.delay),
        // Shard A: a streamed .INT: L = channel 0, R = 1 of the loading file
        SpuData::Streamed(view, Some(_)) => SpuVoice::new(SpuData::Streamed(view.clone(), Some(side)), v.sample_rate, v.pitch, v.adsr, v.looped, v.delay),
        _ => SpuVoice::new(data.clone(), v.sample_rate, v.pitch, v.adsr, v.looped, v.delay),
    })
}

/// P36 R2: the capture bus of a voice (data format split, as the P34 PC category before R5)
pub(crate) fn cat_bus(d: &SpuData) -> scooby_recomp::engine::audio::capture::Bus {
    use scooby_recomp::engine::audio::capture::Bus;
    match d {
        SpuData::Adpcm(a) if scooby_recomp::engine::audio::spu::is_interleaved(a) => Bus::Music,
        SpuData::Interleaved(..) => Bus::Music,
        SpuData::Streamed(_, Some(_)) => Bus::Music,
        SpuData::Adpcm(_) | SpuData::Streamed(_, None) => Bus::Voice,
        _ => Bus::Sfx,
    }
}

/// P36 R2: `GAME_AUDIO_WAV=path`: silent offline mix of every voice (+ FMV audio) into a WAV, written
/// at exit with per-bus levels (stderr + path.txt). Works headless (no audio device involved).
pub(crate) static CAPTURE: std::sync::Mutex<Option<scooby_recomp::engine::audio::capture::Capture>> = std::sync::Mutex::new(None);
pub(crate) static CAP_STEPS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// serials >= this are FMV soundtracks (kept until the movie ends)
pub(crate) const CAP_MOVIE: u32 = 0xffff_0000;

pub(crate) fn capture_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("GAME_AUDIO_WAV").is_some())
}

pub(crate) fn capture_with<R>(f: impl FnOnce(&mut scooby_recomp::engine::audio::capture::Capture) -> R) -> Option<R> {
    if !capture_on() {
        return None;
    }
    let mut c = CAPTURE.lock().unwrap_or_else(|e| e.into_inner());
    Some(f(c.get_or_insert_with(Default::default)))
}

pub(crate) fn capture_finish() {
    let Some(path) = std::env::var_os("GAME_AUDIO_WAV") else { return };
    let Some((bytes, mut rep)) = capture_with(|c| (c.wav_bytes(), c.report())) else { return };
    eprintln!("stream: summary {}", stream_summary());
    rep.push_str(&format!("stream: summary {}\n", stream_summary()));
    let path = std::path::PathBuf::from(path);
    let _ = std::fs::write(&path, bytes);
    let _ = std::fs::write(path.with_extension("txt"), &rep);
    eprint!("{}", rep.lines().take(6).map(|l| format!("{l}\n")).collect::<String>());
    eprintln!("capture: wrote {}", path.display());
}

/// J7/A3: a voice as two entities (left-only / right-only) at unit gain; play_audio sets each
/// sink's volume to Voice::left/right every frame (SPU2 VOLL/VOLR). `k` = PC category volume.
pub(crate) fn spawn_spu_voice(cmd: &mut Commands, src: &mut Assets<SpuClip>, v: &scooby_recomp::engine::audio::mgr::Voice, data: SpuData, k: f32) -> [Entity; 2] {
    let sides = spu_sides(v, data);
    [(0u8, v.left), (1, v.right)].map(|(side, g)| {
        let voice = sides[side as usize].clone();
        let h = src.add(SpuClip { voice, rate: v.sample_rate, side });
        cmd.spawn((bevy_audio::AudioPlayer(h), bevy_audio::PlaybackSettings::DESPAWN.with_speed(scooby_recomp::engine::audio::spu::rodio_safe_speed(v.sample_rate, v.pitch)).with_volume(bevy_audio::Volume::Linear(if sound_on() { (g * k).clamp(0.0, 1.0) } else { 0.0 })), VoiceHandle(v.serial), VoiceSide(side))).id()
    })
}

/// P36 R5: audio device loss / reconnect (engine::audio::device policy) on bevy_audio's output
/// (vendor/bevy_audio patch: public AudioOutput, cpal DeviceNotAvailable/StreamInvalidated flag).
/// `GAME_AUDIO_FAKE_LOSS=N` simulates an unplug at frame N (test hook). True while a stream is open.
/// P36 R6: output-stream generation, +1 per successful reopen (the FMV soundtrack restarts on a new one)
pub(crate) static AUDIO_GEN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

pub(crate) fn audio_device_watch(world: &mut World, steps: u32) -> bool {
    use scooby_recomp::engine::audio::device::{DeviceAction, DeviceWatch};
    static WATCH: std::sync::Mutex<Option<(std::time::Instant, DeviceWatch)>> = std::sync::Mutex::new(None);
    static FAKE_DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let Some(mut out) = world.get_resource_mut::<bevy_audio::AudioOutput>() else { return true };
    let fake = std::env::var("GAME_AUDIO_FAKE_LOSS").ok().and_then(|v| v.parse::<u32>().ok()).is_some_and(|f| steps >= f)
        && !FAKE_DONE.swap(true, std::sync::atomic::Ordering::Relaxed);
    let mut w = WATCH.lock().unwrap_or_else(|e| e.into_inner());
    let (t0, w) = w.get_or_insert_with(|| (std::time::Instant::now(), DeviceWatch::default()));
    match w.step(t0.elapsed().as_secs_f64(), out.is_available(), out.is_lost() || fake) {
        DeviceAction::Close => {
            eprintln!("audio: output device lost at f{steps}{}; game continues silently, retrying", if fake { " (GAME_AUDIO_FAKE_LOSS)" } else { "" });
            out.close();
        }
        DeviceAction::Reopen => {
            let ok = out.reopen();
            w.reopened(ok);
            if ok {
                AUDIO_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                eprintln!("audio: output device reopened at f{steps} (attempt {}, reconnect {})", w.attempts, w.reconnects);
            }
        }
        DeviceAction::None => {}
    }
    // P36 R8: device underruns (late pulls, bevy_audio UnderrunProbe): log each new one, plus a
    // summary every 3600 steps (60 s) once the stream has played
    {
        use std::sync::atomic::Ordering::Relaxed;
        static SEEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        // R12: once per summary step (steps stays 0 for the whole load / boot movies: it flooded the log)
        static LAST: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(u32::MAX);
        let u = &bevy_audio::UNDERRUN;
        let late = u.late.load(Relaxed);
        if late != SEEN.swap(late, Relaxed) || (steps % 3600 == 0 && u.frames.load(Relaxed) > 0 && LAST.swap(steps, Relaxed) != steps) {
            let rate = u.rate.load(Relaxed).max(1);
            eprintln!("audio: playout f{steps}: {:.1} s played, {late} underruns (worst {:.1} ms), buffer {} frames = {:.1} ms",
                u.frames.load(Relaxed) as f64 / rate as f64, u.worst_us.load(Relaxed) as f64 / 1000.0,
                u.buffer_frames.load(Relaxed), u.buffer_frames.load(Relaxed) as f64 * 1000.0 / rate as f64);
        }
    }
    out.is_available()
}

/// P36 R12: `GAME_HEADLESS_AUDIO=1`: headless run with the real audio device (soak test hook)
pub(crate) fn headless_audio() -> bool {
    std::env::var_os("GAME_HEADLESS_AUDIO").is_some_and(|v| v == "1")
}

pub(crate) fn play_audio(world: &mut World) {
    // P36 R2: the offline mix runs in lock-step with the game clock (also during movies / loads)
    if capture_on() {
        let steps = world.resource::<Game>().steps;
        capture_with(|c| c.advance(steps.saturating_sub(CAP_STEPS.swap(steps, std::sync::atomic::Ordering::Relaxed)) as f64 * STEP as f64));
    }
    if !(world.resource::<Game>().audio || capture_on()) {
        return;
    }
    if !world.resource::<Game>().loaded {
        world.resource_mut::<Game>().streams.level_gap = true;
        return;
    }
    world.resource_scope(|world, mut game: Mut<Game>| {
        let g = &mut *game;
        let sl = &mut g.streams;
        let mut p = g.rt.particles.lock().unwrap();
        // Shard A: a new level (new mgr: serials restart): per-level loader state, then the prefetch
        if sl.level_gap || p.sub.audio.next_serial < sl.last_serial {
            sl.reset_level();
        }
        sl.last_serial = p.sub.audio.next_serial;
        sl.prefetch_level(&p.sub.audio);
        let mut hold = HashSet::new();
        let a = &p.sub.audio;
        // P32 R1 debug: GAME_SNDSTAT=N dumps the sound manager every N frames (silence hunts)
        if let Some(n) = std::env::var("GAME_SNDSTAT").ok().and_then(|v| v.parse::<u32>().ok()).filter(|&n| n > 0) {
            if g.steps % n == 0 {
                let c = |f: &dyn Fn(&scooby_recomp::engine::audio::mgr::Voice) -> bool| a.voices.iter().filter(|v| f(v)).count();
                eprintln!(
                    "snd: stat f{} vol g{} fx{} st{} voices {} paused {} virt {} looped {} spu {}/48 host {} handles {} streams-waiting {}",
                    g.steps, a.global_volume, a.fx_volume, a.stream_volume, a.voices.len(), c(&|v| v.paused), c(&|v| v.virt), c(&|v| v.looped),
                    a.spu.iter().filter(|x| **x).count(), g.voices.len(), a.handles.iter().filter(|h| h.used).count(),
                    sl.pending_count()
                );
                for v in a.voices.iter().filter(|v| v.paused || v.looped || v.virt || v.stream.is_some()) {
                    eprintln!("snd:   h{} obj {:#x} ev {:#x} paused {} virt {} looped {} pitch {} l {:.3} r {:.3} stream {:?}", v.handle, v.owner, v.event_id, v.paused, v.virt, v.looped, v.pitch, v.left, v.right, v.stream);
                }
                let gv: Vec<_> = a.group_volume.iter().enumerate().filter(|(_, x)| **x != 1.0).collect();
                if !gv.is_empty() {
                    eprintln!("snd:   group volumes != 1: {gv:?}");
                }
            }
        }
        let mut live = HashSet::new();
        let mut gains = HashMap::new();
        let mut new = Vec::new();
        let mut paused = HashSet::new();
        let mut names: HashMap<u32, String> = HashMap::new();
        let mut cats: HashMap<u32, f32> = HashMap::new();
        let mut grp: HashMap<u32, Option<u32>> = HashMap::new();
        let cap = capture_on();
        let known = |voices: &HashMap<u32, [Entity; 2]>, k: u32| if cap { capture_with(|c| c.has(k)).unwrap_or(false) } else { voices.contains_key(&k) };
        for v in &a.voices {
            if v.virt {
                continue;
            }
            let key = v.serial;
            // P32 R9: SOUND_Pause/Resume hold the SPU voice (and the IOP stream) at its position; the
            // host used to despawn paused voices, so music/dialogue restarted from the top on resume.
            if v.paused {
                if known(&g.voices, key) {
                    live.insert(key);
                    paused.insert(v.serial);
                }
                continue;
            }
            live.insert(key);
            // P26 R23: speed snapped like at spawn (stream voices play at the loaded file's rate)
            let info = v.stream.as_ref().and_then(|p| sl.info(p, v.sample_rate));
            let rate = info.as_ref().map_or(v.sample_rate, |i| i.rate);
            // P34: PC volume of the voice's category (interleaved stream = music, other stream = voice, bank = SFX)
            let interleaved = info.as_ref().map(|i| i.interleaved);
            let k = game_settings::gain(pc_cat(a.voice_group(v), v.stream.is_some(), interleaved.unwrap_or(false)));
            gains.insert(v.serial, (v.left * k, v.right * k, scooby_recomp::engine::audio::spu::rodio_safe_speed(rate, v.pitch)));
            cats.insert(v.serial, k);
            if cap {
                grp.insert(v.serial, a.voice_group(v));
            }
            if known(&g.voices, key) {
                continue;
            }
            if let Some(path) = &v.stream {
                if sl.missed.contains(&key) {
                    continue;
                }
                match sl.ready(v, path, g.steps) {
                    StreamReady::Go(info) => {
                        let music = scooby_recomp::engine::audio::device::pc_category(a.voice_group(v), true, info.interleaved) == 0;
                        sl.log_start(v, &info, music, g.steps);
                        let mut v = v.clone();
                        v.sample_rate = info.rate;
                        let ch = info.interleaved.then_some(0u8);
                        new.push((key, v, SpuData::Streamed(info.view, ch)));
                    }
                    StreamReady::Wait => {
                        hold.insert(key);
                    }
                    StreamReady::Miss(why) => sl.log_miss(key, why, g.steps),
                }
            } else if let Some(Some(pcm)) = a.banks.get(v.bank as usize).and_then(|b| b.as_ref()).and_then(|b| b.pcm.get(v.sample as usize)) {
                if cap {
                    // P36 R4: bank sample name for the GAME_SNDLOG key-on line (SFX coverage checks)
                    if let Some(n) = a.banks.get(v.bank as usize).and_then(|b| b.as_ref()).and_then(|b| b.sample(v.sample)) {
                        names.insert(key, n.name.clone());
                    }
                }
                new.push((key, v.clone(), SpuData::Pcm(pcm.samples.clone().into(), pcm.loop_start)));
            }
        }
        let present: HashSet<u32> = a.voices.iter().map(|v| v.serial).collect();
        sl.sweep(&present, g.steps);
        p.sub.audio.stream_hold = hold;
        drop(p);
        if cap {
            capture_with(|c| {
                c.retain(&|s| s >= CAP_MOVIE || live.contains(&s));
                for (key, v, data) in &new {
                    let bus = cat_bus(data);
                    for (side, voice) in spu_sides(v, data.clone()).into_iter().enumerate() {
                        c.spawn(*key, side as u8, voice, v.sample_rate, scooby_recomp::engine::audio::spu::rodio_safe_speed(v.sample_rate, v.pitch), bus);
                    }
                    if std::env::var_os("GAME_SNDLOG").is_some() {
                        // P36 R3: body length in seconds (loop period of a looped stream) for seam checks
                        let secs = match data {
                            SpuData::Adpcm(d) if scooby_recomp::engine::audio::spu::is_interleaved(d) => {
                                use scooby_recomp::engine::audio::spu::{INT_HEADER, INT_INTERLEAVE};
                                ((d.len().saturating_sub(INT_HEADER) / (2 * INT_INTERLEAVE)) * INT_INTERLEAVE) as f64 / 16.0 * 28.0 / v.sample_rate.max(1) as f64
                            }
                            SpuData::Adpcm(d) => d.len() as f64 / 16.0 * 28.0 / v.sample_rate.max(1) as f64,
                            SpuData::Pcm(p, _) => p.len() as f64 / v.sample_rate.max(1) as f64,
                            SpuData::Interleaved(..) => 0.0,
                            SpuData::Streamed(view, Some(_)) => {
                                use scooby_recomp::engine::audio::spu::{INT_HEADER, INT_INTERLEAVE};
                                ((view.len.saturating_sub(INT_HEADER) / (2 * INT_INTERLEAVE)) * INT_INTERLEAVE) as f64 / 16.0 * 28.0 / v.sample_rate.max(1) as f64
                            }
                            SpuData::Streamed(view, None) => view.len as f64 / 16.0 * 28.0 / v.sample_rate.max(1) as f64,
                        };
                        eprintln!("capture: key-on f{} serial {key} ev {:#x} {bus:?} stream {:?} looped {} len {secs:.3}s owner {:#x} name {} group {:#x?}", g.steps, v.event_id, v.stream, v.looped, v.owner, names.get(key).map_or("-", |s| s.as_str()), grp.get(key).copied().flatten());
                    }
                }
                for (s, (l, r, sp)) in &gains {
                    c.set(*s, *l, *r, *sp, false);
                }
                for s in &paused {
                    c.set(*s, 0.0, 0.0, 1.0, true);
                }
            });
            if !g.audio {
                return;
            }
        }
        // P36 R5: output device lost / absent: drop the voices keyed on the dead stream (the live
        // mgr voices re-key on the reopened one) and spawn nothing until a stream is open again
        if !audio_device_watch(world, g.steps) {
            for (_, es) in g.voices.drain() {
                for e in es {
                    if let Ok(em) = world.get_entity_mut(e) {
                        em.despawn();
                    }
                }
            }
            return;
        }
        let gone: Vec<_> = g.voices.keys().filter(|k| !live.contains(k)).copied().collect();
        for k in gone {
            if let Some(es) = g.voices.remove(&k) {
                for e in es {
                    if let Ok(em) = world.get_entity_mut(e) {
                        em.despawn();
                    }
                }
            }
        }
        let mut q = bevy::ecs::system::SystemState::<(Commands, ResMut<Assets<SpuClip>>, Query<(&VoiceHandle, &VoiceSide, &mut bevy_audio::AudioSink)>)>::new(world);
        let (mut cmd, mut src, mut sinks) = q.get_mut(world).unwrap();
        // per-frame VOLL/VOLR of the playing voices (3D pan / distance follow the listener)
        update_voice_gains(&mut sinks, &|h| gains.get(&h).map(|g| if sound_on() { *g } else { (0.0, 0.0, g.2) }));
        for (h, _, sink) in sinks.iter_mut() {
            use bevy_audio::AudioSinkPlayback;
            match (paused.contains(&h.0), sink.is_paused()) {
                (true, false) => sink.pause(),
                (false, true) => sink.play(),
                _ => {}
            }
        }
        for (key, v, data) in new {
            let es = spawn_spu_voice(&mut cmd, &mut src, &v, data, cats.get(&key).copied().unwrap_or(1.0));
            g.voices.insert(key, es);
        }
        q.apply(world);
    });
}
