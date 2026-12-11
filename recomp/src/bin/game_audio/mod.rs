//! Wave 0 split of game.rs: audio (EFNewAudioMgr voices -> Bevy audio entities, STREAM loader, capture,
//! device watch). Moved verbatim from game.rs (zero behavioural change).
#[allow(unused_imports)]
use crate::*;
// ---------------------------------------------------------------------------------------------
// audio: EFNewAudioMgr voices -> Bevy audio entities (SPU2 replacement, see audio/bevy_adapter)

/// J7: STREAM bank (VAG) loader thread: the IOP streamed STREAM\..\*.VAG from the disc while the
/// voice played (SOUND_PlayStream); here the file is read on a worker thread (no I/O in systems)
/// and the voice starts once its bytes arrived; A3: the ADPCM is decoded incrementally while the
/// voice plays (spu::AdpcmStream via stream::load_stream_adpcm), keeping the SPU loop points.
pub(crate) struct StreamLoader {
    pub(crate) req: std::sync::mpsc::Sender<scooby_recomp::engine::audio::mgr::Voice>,
    pub(crate) done: Mutex<Receiver<(String, Option<(u32, std::sync::Arc<[u8]>)>)>>,
    /// path -> (rate, ADPCM body); None = requested / failed
    pub(crate) cache: HashMap<String, Option<(u32, std::sync::Arc<[u8]>)>>,
}

impl StreamLoader {
    pub(crate) fn new(iso: String) -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<scooby_recomp::engine::audio::mgr::Voice>();
        let (dtx, drx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let Ok(fs) = IsoFs::open(&iso) else { return };
            for v in rx {
                let path = v.stream.clone().unwrap_or_default();
                let r = scooby_recomp::engine::audio::stream::load_stream_adpcm(&v, &mut |p| fs.read(p).ok());
                if dtx.send((path, r)).is_err() {
                    return;
                }
            }
        });
        StreamLoader { req: tx, done: Mutex::new(drx), cache: HashMap::new() }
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
        _ => SpuVoice::new(data.clone(), v.sample_rate, v.pitch, v.adsr, v.looped, v.delay),
    })
}

/// P36 R2: the capture bus of a voice (data format split, as the P34 PC category before R5)
pub(crate) fn cat_bus(d: &SpuData) -> scooby_recomp::engine::audio::capture::Bus {
    use scooby_recomp::engine::audio::capture::Bus;
    match d {
        SpuData::Adpcm(a) if scooby_recomp::engine::audio::spu::is_interleaved(a) => Bus::Music,
        SpuData::Interleaved(..) => Bus::Music,
        SpuData::Adpcm(_) => Bus::Voice,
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
    let Some((bytes, rep)) = capture_with(|c| (c.wav_bytes(), c.report())) else { return };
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
    if !(world.resource::<Game>().audio || capture_on()) || !world.resource::<Game>().loaded {
        return;
    }
    world.resource_scope(|world, mut game: Mut<Game>| {
        let g = &mut *game;
        let sl = &mut g.streams;
        while let Ok((p, r)) = sl.done.lock().unwrap().try_recv() {
            if r.is_none() {
                eprintln!("snd: stream load failed {p}");
            }
            sl.cache.insert(p, r);
        }
        let p = g.rt.particles.lock().unwrap();
        let a = &p.sub.audio;
        // P32 R1 debug: GAME_SNDSTAT=N dumps the sound manager every N frames (silence hunts)
        if let Some(n) = std::env::var("GAME_SNDSTAT").ok().and_then(|v| v.parse::<u32>().ok()).filter(|&n| n > 0) {
            if g.steps % n == 0 {
                let c = |f: &dyn Fn(&scooby_recomp::engine::audio::mgr::Voice) -> bool| a.voices.iter().filter(|v| f(v)).count();
                eprintln!(
                    "snd: stat f{} vol g{} fx{} st{} voices {} paused {} virt {} looped {} spu {}/48 host {} handles {} streams-failed {}",
                    g.steps, a.global_volume, a.fx_volume, a.stream_volume, a.voices.len(), c(&|v| v.paused), c(&|v| v.virt), c(&|v| v.looped),
                    a.spu.iter().filter(|x| **x).count(), g.voices.len(), a.handles.iter().filter(|h| h.used).count(),
                    sl.cache.values().filter(|x| x.is_none()).count()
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
            let rate = v.stream.as_ref().and_then(|p| sl.cache.get(p)).and_then(|x| x.as_ref()).map_or(v.sample_rate, |x| x.0);
            // P34: PC volume of the voice's category (interleaved stream = music, other stream = voice, bank = SFX)
            let interleaved = v.stream.as_ref().and_then(|p| sl.cache.get(p)).and_then(|x| x.as_ref()).map(|(_, d)| scooby_recomp::engine::audio::spu::is_interleaved(d));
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
                match sl.cache.get(path) {
                    Some(Some((rate, adpcm))) => {
                        let mut v = v.clone();
                        v.sample_rate = *rate;
                        new.push((key, v, SpuData::Adpcm(adpcm.clone())));
                    }
                    Some(None) => {}
                    None => {
                        sl.cache.insert(path.clone(), None);
                        let _ = sl.req.send(v.clone());
                    }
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
