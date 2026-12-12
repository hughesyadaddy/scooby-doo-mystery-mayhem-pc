//! Shard A: STREAM file I/O for stream voices (REPLACEMENT for the IOP's chunked disc streaming,
//! SOUND_PlayStream / SOUND_PlayInterleavedStream).
//!
//! The first port read each STREAM\..\*.VAG / *.INT file whole on one serial loader thread and only
//! started the voice once every byte had arrived. Over a NAS-hosted disc image a music .INT (several
//! MB) took seconds, every voice line queued behind it, and a short line's EFNewAudioMgr voice ran
//! out its length before its data arrived: the host never keyed it on (dropped line), and a failed
//! read was cached as "failed" for the rest of the session (missing music).
//!
//! Here:
//! - [`DiscIndex`] maps ISO paths to their sectors so a file can be read in ranges (the engine's
//!   `IsoFs` only reads whole files);
//! - [`StreamBuf`] is a file filled chunk by chunk by the loader while the audio thread already
//!   decodes the chunks that are in (lock-free: each chunk is a `OnceLock`);
//! - [`StreamPool`] runs several reader threads with two priorities: `urgent` (a voice is waiting)
//!   before `prefetch` (the level's stream bank, queued at level load). A prefetch read yields to
//!   urgent work between slices. Transient read errors are retried with back-off; a file that still
//!   fails is marked failed and can be retried by the host (`retry`), never cached as dead.
use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

const SECTOR: u64 = 2048;
/// bytes per `StreamBuf` chunk (a multiple of 16 = one SPU ADPCM block, so a block never straddles)
pub const CHUNK: usize = 0x10000;
/// bytes read per I/O slice (a prefetch job yields to urgent work between slices)
pub const SLICE: usize = 0x80000;
/// prefetch / pre-buffer size of a long stream (music .INT, long cut-scene .INT): ~7 s of 44.1 kHz
/// stereo ADPCM; the rest is read while it plays (the NAS reads far faster than the 50 KB/s it plays)
pub const PREBUFFER: usize = 0x60000;
/// streams up to this size are read completely before they start (VAG voice lines: a few 100 KB)
pub const WHOLE_MAX: usize = 0x200000;
/// read attempts per slice before the file is marked failed
const READ_TRIES: u32 = 5;

fn le32(b: &[u8], o: usize) -> u32 {
    b.get(o..o + 4).map_or(0, |v| u32::from_le_bytes([v[0], v[1], v[2], v[3]]))
}

/// ISO name normalisation (as engine::iso): '/' separators, upper case, no ";1", no leading '/'
pub fn norm(p: &str) -> String {
    let p = p.replace(char::from(0x5c), "/").to_ascii_uppercase();
    let p = p.trim_start_matches('/');
    match p.rfind(';') {
        Some(i) => p[..i].to_string(),
        None => p.to_string(),
    }
}

/// Sector map of a disc image: path -> (lba, size), plus the image's sector layout.
#[derive(Debug)]
pub struct DiscIndex {
    pub path: PathBuf,
    files: HashMap<String, (u32, u32)>,
    /// (bytes per sector, offset of the 2048 user bytes): 2048/0 .iso, 2352/24 MODE2, 2352/16 MODE1
    layout: (u64, u64),
    /// Quest 3 standalone: extracted disc files (engine::iso::loose_index), read in place
    loose: Option<HashMap<String, PathBuf>>,
}

impl DiscIndex {
    /// Walks the ISO-9660 directory tree (same rules as engine::iso::IsoFs::open).
    pub fn open(path: impl AsRef<Path>) -> std::io::Result<Self> {
        let path = crate::engine::iso::resolve_image(path.as_ref())?;
        if path.is_dir() {
            let idx = crate::engine::iso::loose_index(&path)?;
            let files = idx.iter().map(|(k, (_, s))| (k.clone(), (0, *s))).collect();
            let loose = Some(idx.into_iter().map(|(k, (p, _))| (k, p)).collect());
            return Ok(DiscIndex { path, files, layout: (SECTOR, 0), loose });
        }
        let mut f = File::open(&path)?;
        let layout = [(SECTOR, 0), (2352, 24), (2352, 16)]
            .into_iter()
            .find(|&l| read_sectors(&mut f, l, 16, 0, 6).is_ok_and(|v| &v[1..6] == b"CD001"))
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "not an ISO-9660 image"))?;
        let pvd = read_sectors(&mut f, layout, 16, 0, SECTOR as usize)?;
        let root = &pvd[156..156 + 34];
        let mut files = HashMap::new();
        let mut seen = std::collections::HashSet::new();
        let mut stack = vec![(String::new(), le32(root, 2), le32(root, 10))];
        while let Some((prefix, lba, size)) = stack.pop() {
            if !seen.insert(lba) || seen.len() > 100_000 || size > (16 << 20) {
                continue;
            }
            let dir = read_sectors(&mut f, layout, lba as u64, 0, size as usize)?;
            let mut off = 0usize;
            while off < dir.len() {
                let len = dir[off] as usize;
                if len == 0 {
                    off = (off / SECTOR as usize + 1) * SECTOR as usize;
                    continue;
                }
                let rec = &dir[off..(off + len).min(dir.len())];
                off += len;
                let Some(&nlen) = rec.get(32) else { continue };
                let Some(name) = rec.get(33..33 + nlen as usize) else { continue };
                if nlen == 1 && (name[0] == 0 || name[0] == 1) {
                    continue;
                }
                let name = norm(&String::from_utf8_lossy(name));
                let full = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
                if rec.get(25).is_some_and(|f| f & 2 != 0) {
                    stack.push((full, le32(rec, 2), le32(rec, 10)));
                } else {
                    files.insert(full, (le32(rec, 2), le32(rec, 10)));
                }
            }
        }
        // demo disc (see engine::iso): English root dirs answer for the engine's names
        if std::env::var("GAME_LANG").map_or(true, |v| !v.eq_ignore_ascii_case("RU")) {
            for (en, ru) in [("LEVE_/", "LEVEL/"), ("GLOBA_/", "GLOBAL/"), ("STREA_/", "STREAM/")] {
                let alt: Vec<_> = files.iter().filter_map(|(k, v)| k.strip_prefix(en).map(|r| (format!("{ru}{r}"), *v))).collect();
                files.extend(alt);
            }
        }
        Ok(DiscIndex { path, files, layout, loose: None })
    }

    /// file size, None when the file is not on the disc
    pub fn size(&self, name: &str) -> Option<usize> {
        self.files.get(&norm(name)).map(|e| e.1 as usize)
    }

    /// true = extracted disc files (no image handle: [`Self::read_loose`])
    pub fn is_loose(&self) -> bool {
        self.loose.is_some()
    }

    /// loose-files mode: `len` bytes at byte `off` of file `name`
    pub fn read_loose(&self, name: &str, off: usize, len: usize) -> std::io::Result<Vec<u8>> {
        let key = norm(name);
        let p = self.loose.as_ref().and_then(|m| m.get(&key)).ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, name.to_string()))?;
        if off + len > self.files.get(&key).map_or(0, |e| e.1 as usize) {
            return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "range past the end of the file"));
        }
        let mut f = File::open(p)?;
        f.seek(SeekFrom::Start(off as u64))?;
        let mut v = vec![0u8; len];
        f.read_exact(&mut v)?;
        Ok(v)
    }

    /// `len` bytes at byte `off` of file `name`, through the open image handle `f`
    pub fn read_range(&self, f: &mut File, name: &str, off: usize, len: usize) -> std::io::Result<Vec<u8>> {
        let &(lba, size) = self.files.get(&norm(name)).ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, name.to_string()))?;
        if off + len > size as usize {
            return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "range past the end of the file"));
        }
        read_sectors(f, self.layout, lba as u64, off as u64, len)
    }
}

/// `len` user bytes starting `off` bytes into sector `lba`, whatever the image's sector layout
fn read_sectors(f: &mut File, (stride, data): (u64, u64), lba: u64, off: u64, len: usize) -> std::io::Result<Vec<u8>> {
    let mut v = vec![0u8; len];
    if stride == SECTOR {
        f.seek(SeekFrom::Start(lba * SECTOR + off))?;
        f.read_exact(&mut v)?;
        return Ok(v);
    }
    let mut done = 0usize;
    while done < len {
        let p = off + done as u64;
        let (sec, in_sec) = (lba + p / SECTOR, (p % SECTOR) as usize);
        let n = (SECTOR as usize - in_sec).min(len - done);
        f.seek(SeekFrom::Start(sec * stride + data + in_sec as u64))?;
        f.read_exact(&mut v[done..done + n])?;
        done += n;
    }
    Ok(v)
}

/// What a reader finds at a byte offset of a [`StreamBuf`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fetch {
    /// the 16 bytes are in
    Ready([u8; 16]),
    /// not read yet (the loader is behind): play silence and try again
    Pending,
    /// past the end, or the file failed to read
    End,
}

/// A stream file filled chunk by chunk while it plays (one writer: the pool; any readers).
#[derive(Debug)]
pub struct StreamBuf {
    pub path: String,
    pub len: usize,
    chunks: Box<[OnceLock<Box<[u8]>>]>,
    /// contiguous bytes in from the start
    filled: AtomicUsize,
    /// the loader reads up to here (raised by `StreamPool::request`)
    want: AtomicUsize,
    busy: AtomicBool,
    failed: AtomicBool,
    /// a voice waits on it: its reads never yield to other work
    urgent: AtomicBool,
    /// reads that hit missing data (decoder underruns) since creation
    pub starved: AtomicU32,
}

impl StreamBuf {
    pub fn new(path: &str, len: usize) -> Self {
        let n = len.div_ceil(CHUNK);
        StreamBuf {
            path: path.to_string(),
            len,
            chunks: (0..n).map(|_| OnceLock::new()).collect(),
            filled: AtomicUsize::new(0),
            want: AtomicUsize::new(0),
            busy: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            urgent: AtomicBool::new(false),
            starved: AtomicU32::new(0),
        }
    }
    /// A complete buffer from bytes already in memory (tests, synthetic streams).
    pub fn from_bytes(path: &str, data: &[u8]) -> Self {
        let b = StreamBuf::new(path, data.len());
        b.put(0, data);
        b
    }
    pub fn filled(&self) -> usize {
        self.filled.load(Ordering::Acquire)
    }
    pub fn complete(&self) -> bool {
        self.filled() >= self.len
    }
    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }
    /// writer: `data` at chunk-aligned `off` (a short tail chunk only at the end of the file)
    fn put(&self, off: usize, data: &[u8]) {
        debug_assert!(off % CHUNK == 0);
        for (i, c) in data.chunks(CHUNK).enumerate() {
            let _ = self.chunks[off / CHUNK + i].set(c.into());
        }
        self.filled.store((off + data.len()).min(self.len), Ordering::Release);
    }
    #[cfg(test)]
    pub(crate) fn test_put(&self, off: usize, data: &[u8]) {
        self.put(off, data)
    }
    /// 16 bytes at `off` (an ADPCM block; 16-byte aligned offsets never straddle a chunk)
    pub fn fetch16(&self, off: usize) -> Fetch {
        if off + 16 > self.len {
            return Fetch::End;
        }
        let (ci, co) = (off / CHUNK, off % CHUNK);
        match self.chunks[ci].get() {
            Some(c) if co + 16 <= c.len() => Fetch::Ready(c[co..co + 16].try_into().unwrap()),
            Some(c) => {
                // unaligned straddle (not produced by the decoders): assemble
                let mut b = [0u8; 16];
                let k = c.len() - co;
                b[..k].copy_from_slice(&c[co..]);
                match self.chunks.get(ci + 1).and_then(|n| n.get()) {
                    Some(n) => { b[k..].copy_from_slice(&n[..16 - k]); Fetch::Ready(b) }
                    None if self.failed() => Fetch::End,
                    None => Fetch::Pending,
                }
            }
            None if self.failed() => Fetch::End,
            None => {
                self.starved.fetch_add(1, Ordering::Relaxed);
                Fetch::Pending
            }
        }
    }
    /// bytes [off, off+n) when they are in
    pub fn bytes(&self, off: usize, n: usize) -> Option<Vec<u8>> {
        if off + n > self.filled() {
            return None;
        }
        let mut v = Vec::with_capacity(n);
        let mut p = off;
        while p < off + n {
            let c = self.chunks[p / CHUNK].get()?;
            let s = p % CHUNK;
            let k = (c.len() - s).min(off + n - p);
            v.extend_from_slice(&c[s..s + k]);
            p += k;
        }
        Some(v)
    }
}

/// A window of a [`StreamBuf`]: logical offset 0 = file byte `base`, `len` bytes.
#[derive(Debug, Clone)]
pub struct StreamView {
    pub buf: Arc<StreamBuf>,
    pub base: usize,
    pub len: usize,
}

impl StreamView {
    pub fn fetch16(&self, pos: usize) -> Fetch {
        if pos + 16 > self.len {
            return Fetch::End;
        }
        self.buf.fetch16(self.base + pos)
    }
    /// bytes of this window already in memory
    pub fn available(&self) -> usize {
        self.buf.filled().saturating_sub(self.base).min(self.len)
    }
}

/// Parsed head of a stream file (as stream::load_stream_adpcm): rate, interleaved .INT?, playable
/// window. `rate_override` = SBH sample rate (0 = from the file header).
#[derive(Debug, Clone)]
pub struct StreamInfo {
    pub rate: u32,
    pub interleaved: bool,
    pub view: StreamView,
}

/// The header (first 0x30 bytes) must be in.
pub fn stream_info(buf: &Arc<StreamBuf>, rate_override: u32) -> Option<StreamInfo> {
    let h = buf.bytes(0, 0x30.min(buf.len))?;
    let be = |o: usize| h.get(o..o + 4).map_or(0, |b| u32::from_be_bytes(b.try_into().unwrap()));
    let (rate, interleaved, base, len) = if h.len() >= 0x30 && &h[0..4] == b"VAGp" {
        (be(0x10), false, 0x30, (be(0xc) as usize).min(buf.len - 0x30))
    } else if super::spu::is_interleaved(&h) {
        (be(0x10), true, 0, buf.len)
    } else {
        (0, false, 0, buf.len)
    };
    let rate = if rate_override != 0 { rate_override } else { rate };
    Some(StreamInfo { rate, interleaved, view: StreamView { buf: buf.clone(), base, len } })
}

/// Bytes of the file that must be in before the voice starts: short streams whole, long ones
/// a pre-buffer (the pool keeps reading ahead of the decoder).
pub fn start_need(buf: &StreamBuf) -> usize {
    if buf.len <= WHOLE_MAX { buf.len } else { PREBUFFER.min(buf.len) }
}

#[derive(Default)]
struct Queue {
    urgent: VecDeque<Arc<StreamBuf>>,
    prefetch: VecDeque<Arc<StreamBuf>>,
    stop: bool,
}

struct Shared {
    disc: DiscIndex,
    q: Mutex<Queue>,
    cv: Condvar,
    bufs: Mutex<HashMap<String, Arc<StreamBuf>>>,
    /// bytes read / read errors (stats)
    read_bytes: AtomicUsize,
    errors: AtomicU32,
}

/// Prioritised, parallel stream reader over one disc image.
pub struct StreamPool {
    sh: Arc<Shared>,
}

impl StreamPool {
    /// Indexes the disc and starts `workers` reader threads (each with its own image handle).
    pub fn open(iso: impl AsRef<Path>, workers: usize) -> std::io::Result<Self> {
        let disc = DiscIndex::open(iso)?;
        let sh = Arc::new(Shared { disc, q: Mutex::new(Queue::default()), cv: Condvar::new(), bufs: Mutex::new(HashMap::new()), read_bytes: AtomicUsize::new(0), errors: AtomicU32::new(0) });
        for i in 0..workers.max(1) {
            let sh = sh.clone();
            std::thread::Builder::new().name(format!("stream-io-{i}")).spawn(move || worker(sh))?;
        }
        Ok(StreamPool { sh })
    }

    /// The buffer of `path` (created empty on first use); None = not on the disc.
    pub fn buf(&self, path: &str) -> Option<Arc<StreamBuf>> {
        let key = norm(path);
        let mut m = self.sh.bufs.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(b) = m.get(&key) {
            return Some(b.clone());
        }
        let len = self.sh.disc.size(&key)?;
        let b = Arc::new(StreamBuf::new(&key, len));
        m.insert(key, b.clone());
        Some(b)
    }

    /// Read `path` up to `upto` bytes (None = whole file); `urgent` = a voice waits for it.
    pub fn request(&self, path: &str, upto: Option<usize>, urgent: bool) -> Option<Arc<StreamBuf>> {
        let b = self.buf(path)?;
        let upto = upto.unwrap_or(b.len).min(b.len);
        let prev = b.want.fetch_max(upto, Ordering::AcqRel);
        if urgent {
            b.urgent.store(true, Ordering::Release);
        }
        if b.filled() >= upto || b.failed() {
            return Some(b);
        }
        let mut q = self.sh.q.lock().unwrap_or_else(|e| e.into_inner());
        if urgent {
            if !q.urgent.iter().any(|x| Arc::ptr_eq(x, &b)) {
                q.urgent.push_back(b.clone());
            }
        } else if prev < upto && !q.prefetch.iter().any(|x| Arc::ptr_eq(x, &b)) {
            q.prefetch.push_back(b.clone());
        }
        drop(q);
        self.sh.cv.notify_all();
        Some(b)
    }

    /// Clears a failed file's state and queues it again (urgent).
    pub fn retry(&self, b: &Arc<StreamBuf>) {
        b.failed.store(false, Ordering::Release);
        let _ = self.request(&b.path, None, true);
    }

    /// Drops idle buffers not in `keep` (normalised paths) and not playing (level change).
    pub fn retain(&self, keep: &std::collections::HashSet<String>) {
        let mut m = self.sh.bufs.lock().unwrap_or_else(|e| e.into_inner());
        m.retain(|k, b| keep.contains(k) || Arc::strong_count(b) > 1);
        let mut q = self.sh.q.lock().unwrap_or_else(|e| e.into_inner());
        q.prefetch.retain(|b| keep.contains(&b.path));
    }

    /// (buffers, bytes held, bytes read, read errors, queued urgent, queued prefetch)
    pub fn stats(&self) -> (usize, usize, usize, u32, usize, usize) {
        let m = self.sh.bufs.lock().unwrap_or_else(|e| e.into_inner());
        let q = self.sh.q.lock().unwrap_or_else(|e| e.into_inner());
        (m.len(), m.values().map(|b| b.filled()).sum(), self.sh.read_bytes.load(Ordering::Relaxed), self.sh.errors.load(Ordering::Relaxed), q.urgent.len(), q.prefetch.len())
    }
}

impl Drop for StreamPool {
    fn drop(&mut self) {
        self.sh.q.lock().unwrap_or_else(|e| e.into_inner()).stop = true;
        self.sh.cv.notify_all();
    }
}

fn worker(sh: Arc<Shared>) {
    let mut file: Option<File> = None;
    loop {
        let (b, urgent) = {
            let mut q = sh.q.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if q.stop {
                    return;
                }
                if let Some(b) = q.urgent.pop_front() {
                    break (b, true);
                }
                if let Some(b) = q.prefetch.pop_front() {
                    break (b, false);
                }
                q = sh.cv.wait(q).unwrap_or_else(|e| e.into_inner());
            }
        };
        // one reader per file: another worker that holds it sees the raised `want`
        loop {
            if b.busy.swap(true, Ordering::AcqRel) {
                break;
            }
            let yielded = fill(&sh, &b, &mut file, urgent);
            b.busy.store(false, Ordering::Release);
            if yielded {
                let mut q = sh.q.lock().unwrap_or_else(|e| e.into_inner());
                q.prefetch.push_front(b.clone());
                drop(q);
                sh.cv.notify_one();
                break;
            }
            // a request may have raised `want` after the last check: take it again
            if b.failed() || b.filled() >= b.want.load(Ordering::Acquire) {
                break;
            }
        }
    }
}

/// Reads `b` up to its `want`; true = a prefetch read stopped early for urgent work.
fn fill(sh: &Shared, b: &StreamBuf, file: &mut Option<File>, urgent: bool) -> bool {
    loop {
        let (filled, want) = (b.filled(), b.want.load(Ordering::Acquire).min(b.len));
        if filled >= want || b.failed() {
            return false;
        }
        if !urgent && !b.urgent.load(Ordering::Acquire) && !sh.q.lock().unwrap_or_else(|e| e.into_inner()).urgent.is_empty() {
            return true;
        }
        // slices stay chunk-aligned (`put`); the last one ends at the end of the file
        let n = SLICE.min(b.len - filled);
        let mut tries = 0;
        let data = loop {
            let r = if sh.disc.is_loose() {
                sh.disc.read_loose(&b.path, filled, n)
            } else { match file {
                Some(f) => sh.disc.read_range(f, &b.path, filled, n),
                None => match File::open(&sh.disc.path) {
                    Ok(f) => {
                        *file = Some(f);
                        continue;
                    }
                    Err(e) => Err(e),
                },
            } };
            match r {
                Ok(d) => break Some(d),
                Err(e) => {
                    tries += 1;
                    sh.errors.fetch_add(1, Ordering::Relaxed);
                    eprintln!("stream: read {} @{filled:#x}+{n:#x} failed ({e}), try {tries}/{READ_TRIES}", b.path);
                    *file = None; // reopen: a dropped SMB session leaves the handle dead
                    if tries >= READ_TRIES {
                        break None;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(150 << tries));
                }
            }
        };
        match data {
            Some(d) => {
                sh.read_bytes.fetch_add(d.len(), Ordering::Relaxed);
                b.put(filled, &d);
            }
            None => {
                b.failed.store(true, Ordering::Release);
                return false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buf_fetch_and_bytes() {
        let data: Vec<u8> = (0..(CHUNK * 2 + 48)).map(|i| (i * 7) as u8).collect();
        let b = StreamBuf::new("X", data.len());
        assert_eq!(b.fetch16(0), Fetch::Pending);
        b.put(0, &data[..CHUNK]);
        assert_eq!(b.fetch16(16), Fetch::Ready(data[16..32].try_into().unwrap()));
        assert_eq!(b.fetch16(CHUNK), Fetch::Pending);
        assert!(b.bytes(CHUNK - 8, 16).is_none());
        b.put(CHUNK, &data[CHUNK..]);
        assert!(b.complete());
        assert_eq!(b.bytes(CHUNK - 8, 16).unwrap(), &data[CHUNK - 8..CHUNK + 8]);
        assert_eq!(b.fetch16(data.len() - 16), Fetch::Ready(data[data.len() - 16..].try_into().unwrap()));
        assert_eq!(b.fetch16(data.len() - 8), Fetch::End);
        let f = StreamBuf::new("Y", 64);
        f.failed.store(true, Ordering::Release);
        assert_eq!(f.fetch16(0), Fetch::End);
    }

    #[test]
    fn info_vag_and_int() {
        let mut vag = vec![0u8; 0x30 + 0x40];
        vag[0..4].copy_from_slice(b"VAGp");
        vag[0xc..0x10].copy_from_slice(&0x40u32.to_be_bytes());
        vag[0x10..0x14].copy_from_slice(&22050u32.to_be_bytes());
        let b = Arc::new(StreamBuf::from_bytes("A.VAG", &vag));
        let i = stream_info(&b, 0).unwrap();
        assert_eq!((i.rate, i.interleaved, i.view.base, i.view.len), (22050, false, 0x30, 0x40));
        assert_eq!(stream_info(&b, 32000).unwrap().rate, 32000);
        let mut int = vec![0u8; 0x30 + 0xC000];
        int[0..8].copy_from_slice(b"A2M\0PS2\0");
        int[0x10..0x14].copy_from_slice(&44100u32.to_be_bytes());
        let b = Arc::new(StreamBuf::from_bytes("M.INT", &int));
        let i = stream_info(&b, 0).unwrap();
        assert_eq!((i.rate, i.interleaved, i.view.base, i.view.len), (44100, true, 0, int.len()));
        // no header yet -> no info
        assert!(stream_info(&Arc::new(StreamBuf::new("Z", 0x1000)), 0).is_none());
    }

    /// Shard A: a stream pool over a synthetic ISO: prefetch + urgent reads, partial availability.
    #[test]
    fn pool_reads_iso_ranges() {
        let big: Vec<u8> = (0..(SLICE * 2 + 0x1234)).map(|i| (i % 251) as u8).collect();
        let small: Vec<u8> = (0..5000).map(|i| (i % 13) as u8).collect();
        let iso = crate::engine::iso::tests::build_iso(&[("STREAM/EN/MU.INT", &big), ("STREAM/EN/VO.VAG", &small)]);
        let dir = std::env::temp_dir().join(format!("shard_a_pool_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.iso");
        std::fs::write(&p, &iso).unwrap();
        let pool = StreamPool::open(&p, 2).unwrap();
        assert!(pool.buf("STREAM/EN/NOPE.VAG").is_none());
        let m = pool.request("stream\\en\\mu.int;1", Some(PREBUFFER), false).unwrap();
        let v = pool.request("STREAM/EN/VO.VAG", None, true).unwrap();
        let t0 = std::time::Instant::now();
        while !(v.complete() && m.filled() >= PREBUFFER.min(m.len)) && t0.elapsed().as_secs() < 20 {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(v.bytes(0, v.len).unwrap(), small);
        assert!(m.filled() >= PREBUFFER.min(m.len));
        pool.request("STREAM/EN/MU.INT", None, true);
        while !m.complete() && t0.elapsed().as_secs() < 20 {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(m.bytes(0, m.len).unwrap(), big);
        drop(pool);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
