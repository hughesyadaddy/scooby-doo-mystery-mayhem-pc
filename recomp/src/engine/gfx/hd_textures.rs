//! HD texture pack (Night of 100 Frights recipe, its pc/rw/hd_textures.cpp): replacement PNGs for the game's
//! textures, picked up automatically from an `hd_textures/` folder when it is present.
//!
//! Lookup, same rule as N100F: first `<anything>_<crc8>.png` whose crc8 == crc32 of the decoded RGBA8
//! (level 0, exactly what [super::bevy_adapter::texture_to_image] uploads), then `<safe(name)>.png`
//! (safe = lowercase, [a-z0-9_.-] kept, everything else '_'). The pack the pipeline builds
//! (Quest_Scratch/hd-textures/hd) names every file `<safe(name)>_<crc8>.png`, so a texture the game
//! changed at run time (different pixels) keeps its original.
//!
//! Folder: $SCOOBY_HD_TEXTURES (a folder; "0"/"off" disables HD), else `hd_textures` beside the game
//! data (Quest 3: files/hd_textures next to files/data; PC: next to the disc image / data folder), else
//! beside the executable. A replacement must keep the aspect ratio and be at least the original size
//! (it is ignored otherwise); fully opaque originals get alpha forced to 255 like N100F.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

const fn crc_table() -> [u32; 256] {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}
static CRC: [u32; 256] = crc_table();

/// CRC-32 (IEEE, zlib's crc32) - the "pixel_hash" of the HD manifest.
pub fn crc32(d: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in d {
        c = CRC[((c ^ b as u32) & 0xff) as usize] ^ (c >> 8);
    }
    !c
}

/// N100F safe(): lowercase, [a-z0-9_.-] kept, others '_'.
pub fn safe_name(n: &str) -> String {
    n.chars()
        .map(|c| {
            let c = c.to_ascii_lowercase();
            if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '.' || c == '-' { c } else { '_' }
        })
        .collect()
}

/// File name the pipeline gives a texture: `<safe(name)>_<crc8>.png`.
pub fn file_name(name: &str, rgba: &[u8]) -> String {
    let s = safe_name(name);
    format!("{}_{:08x}.png", if s.is_empty() { "tex" } else { &s }, crc32(rgba))
}

#[derive(Default)]
struct Index {
    by_crc: HashMap<u32, PathBuf>,
    by_name: HashMap<String, PathBuf>,
}

static INDEX: Mutex<Option<Option<Index>>> = Mutex::new(None);
static HITS: AtomicU32 = AtomicU32::new(0);
static MISSES: AtomicU32 = AtomicU32::new(0);
static REJECTS: AtomicU32 = AtomicU32::new(0);

fn disabled_by_env() -> Option<bool> {
    let v = std::env::var("SCOOBY_HD_TEXTURES").ok()?;
    let v = v.trim();
    Some(v.is_empty() || v == "0" || v.eq_ignore_ascii_case("off") || v.eq_ignore_ascii_case("false"))
}

/// The folder HD textures come from (it exists), or None.
pub fn hd_dir() -> Option<PathBuf> {
    if let Ok(v) = std::env::var("SCOOBY_HD_TEXTURES") {
        if disabled_by_env() == Some(true) {
            return None;
        }
        let p = PathBuf::from(v.trim());
        if p.is_dir() {
            return Some(p);
        }
    }
    let mut c = Vec::new();
    if let Some(p) = crate::engine::gamedata::iso_path() {
        if p.is_dir() {
            c.push(p.join("hd_textures"));
        }
        if let Some(parent) = p.parent() {
            c.push(parent.join("hd_textures"));
        }
    }
    if let Some(d) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        c.push(d.join("hd_textures"));
    }
    c.into_iter().find(|p| p.is_dir())
}

fn scan(dir: PathBuf) -> Index {
    let mut ix = Index::default();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let p = e.path();
            if !p.extension().is_some_and(|x| x.eq_ignore_ascii_case("png")) {
                continue;
            }
            let Some(stem) = p.file_stem().and_then(|s| s.to_str()).map(|s| s.to_ascii_lowercase()) else { continue };
            if let Some((_, h)) = stem.rsplit_once('_') {
                if h.len() == 8 && h.bytes().all(|b| b.is_ascii_hexdigit()) {
                    if let Ok(v) = u32::from_str_radix(h, 16) {
                        ix.by_crc.insert(v, p.clone());
                    }
                }
            }
            ix.by_name.insert(stem, p);
        }
    }
    log::info!("hd_textures: {} files ({} by pixel hash) in {}", ix.by_name.len(), ix.by_crc.len(), dir.display());
    ix
}

/// Forget the folder scan (the next texture rescans; turning HD on/off at run time).
pub fn rescan() {
    *INDEX.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
}

/// HD files found (0 when HD is off or no folder).
pub fn file_count() -> usize {
    with_index(|ix| ix.map_or(0, |i| i.by_name.len()))
}

/// (replaced, no file, rejected) texture counts since start.
pub fn stats() -> (u32, u32, u32) {
    (HITS.load(Ordering::Relaxed), MISSES.load(Ordering::Relaxed), REJECTS.load(Ordering::Relaxed))
}

fn with_index<R>(f: impl FnOnce(Option<&Index>) -> R) -> R {
    let mut g = INDEX.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if g.is_none() {
        *g = Some(hd_dir().map(scan));
    }
    f(g.as_ref().and_then(|x| x.as_ref()))
}

/// Path of the HD file for a texture (pixel hash first, then name).
pub fn lookup(name: &str, rgba: &[u8]) -> Option<PathBuf> {
    with_index(|ix| {
        let ix = ix?;
        if ix.by_crc.is_empty() && ix.by_name.is_empty() {
            return None;
        }
        ix.by_crc.get(&crc32(rgba)).or_else(|| ix.by_name.get(&safe_name(name))).cloned()
    })
}

/// Decoded RGBA8 replacement.
pub struct HdImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// PNG -> RGBA8 (8-bit gray / gray-alpha / RGB / RGBA / palette; 16-bit is stripped).
pub fn load_png(p: &Path) -> Option<HdImage> {
    let f = std::fs::File::open(p).ok()?;
    let mut d = png::Decoder::new(std::io::BufReader::new(f));
    d.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut r = d.read_info().ok()?;
    let mut buf = vec![0u8; r.output_buffer_size()?];
    let info = r.next_frame(&mut buf).ok()?;
    let (w, h) = (info.width, info.height);
    let src = &buf[..info.buffer_size()];
    let n = (w * h) as usize;
    let rgba = match info.color_type {
        png::ColorType::Rgba => src.to_vec(),
        png::ColorType::Rgb => src.chunks_exact(3).flat_map(|c| [c[0], c[1], c[2], 255]).collect(),
        png::ColorType::GrayscaleAlpha => src.chunks_exact(2).flat_map(|c| [c[0], c[0], c[0], c[1]]).collect(),
        png::ColorType::Grayscale => src.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        _ => return None,
    };
    (rgba.len() == n * 4).then_some(HdImage { width: w, height: h, rgba })
}

/// The HD replacement for a decoded texture, or None (no folder / no file / wrong shape).
pub fn replacement(name: &str, w: u32, h: u32, rgba: &[u8]) -> Option<HdImage> {
    if w == 0 || h == 0 || rgba.len() != (w * h * 4) as usize {
        return None;
    }
    let Some(p) = lookup(name, rgba) else {
        MISSES.fetch_add(1, Ordering::Relaxed);
        return None;
    };
    let ok = load_png(&p).filter(|x| x.width >= w && x.height >= h && x.width <= 8192 && x.height <= 8192 && x.width as u64 * h as u64 == x.height as u64 * w as u64);
    let Some(mut x) = ok else {
        REJECTS.fetch_add(1, Ordering::Relaxed);
        log::warn!("hd_textures: {} rejected (unreadable or not {}x{} scaled)", p.display(), w, h);
        return None;
    };
    if rgba.chunks_exact(4).all(|p| p[3] == 255) {
        for px in x.rgba.chunks_exact_mut(4) {
            px[3] = 255;
        }
    }
    if HITS.fetch_add(1, Ordering::Relaxed) == 0 {
        log::info!("hd_textures: first replacement {} ({}x{} -> {}x{})", p.display(), w, h, x.width, x.height);
    }
    Some(x)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn crc_matches_zlib() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
    }
    #[test]
    fn safe_and_file_names() {
        assert_eq!(safe_name("Tree Leaves#2"), "tree_leaves_2");
        assert_eq!(file_name("A b", &[0, 0, 0, 255]), format!("a_b_{:08x}.png", crc32(&[0, 0, 0, 255])));
    }
    #[test]
    fn png_round_trip_and_lookup() {
        let dir = std::env::temp_dir().join(format!("hdtex_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let orig = vec![10u8, 20, 30, 255, 40, 50, 60, 255];
        let hd: Vec<u8> = (0..4 * 2 * 4).map(|i| (i * 7) as u8).collect();
        let f = std::fs::File::create(dir.join(file_name("Wall", &orig))).unwrap();
        let mut e = png::Encoder::new(std::io::BufWriter::new(f), 4, 2);
        e.set_color(png::ColorType::Rgba);
        e.set_depth(png::BitDepth::Eight);
        e.write_header().unwrap().write_image_data(&hd).unwrap();
        let ix = scan(dir.clone());
        assert_eq!(ix.by_crc.get(&crc32(&orig)).is_some(), true);
        let x = load_png(ix.by_crc.get(&crc32(&orig)).unwrap()).unwrap();
        assert_eq!((x.width, x.height), (4, 2));
        assert_eq!(&x.rgba[..8], &hd[..8]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
