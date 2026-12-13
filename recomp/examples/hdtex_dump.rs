//! HD texture pack, step 1 (Night of 100 Frights recipe): dump every unique texture the game can upload.
//! Walks every level pack (LEVEL/**/GEN/*.P2R) the way EngineRuntime loads a level: TEXDIC_n.TXD side files
//! (sorted) then the pack's 0x22 texture dictionaries, decoded to the exact RGBA8 that
//! bevy_adapter::texture_to_image uploads. Unique key = (safe name, crc32 of the RGBA8).
//! Also records, per texture, how geometry uses it (static world / 3D objects, material addressing,
//! UV ranges and tile-edge crossings) so the seam analysis can pick wrap vs mirrored padding.
//!
//! usage: hdtex_dump <data dir with LEVEL/> <out dir>   -> <out>/orig/*.png + <out>/logs/raw_manifest.json
use scooby_recomp::engine::gfx::hd_textures::{crc32, file_name, safe_name};
use scooby_recomp::engine::gfx::{EF3dObjRes, EFStatic3dObj, EFTextureDict};
use scooby_recomp::engine::iso::IsoFs;
use scooby_recomp::engine::rw::geometry::RpMaterial;
use scooby_recomp::engine::rw::image::RwTexDictionary;
use scooby_recomp::engine::runtime::EngineRuntime;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Default)]
struct Uv {
    tris: u64,
    umin: f32,
    umax: f32,
    vmin: f32,
    vmax: f32,
    cross_u: u64,
    cross_v: u64,
}
impl Uv {
    fn new() -> Self {
        Uv { umin: f32::MAX, vmin: f32::MAX, umax: f32::MIN, vmax: f32::MIN, ..Default::default() }
    }
    fn tri(&mut self, t: [[f32; 2]; 3]) {
        if t.iter().any(|p| !p[0].is_finite() || !p[1].is_finite() || p[0].abs() > 1e4 || p[1].abs() > 1e4) {
            return;
        }
        self.tris += 1;
        for p in t {
            self.umin = self.umin.min(p[0]);
            self.umax = self.umax.max(p[0]);
            self.vmin = self.vmin.min(p[1]);
            self.vmax = self.vmax.max(p[1]);
        }
        let span = |a: f32, b: f32, c: f32| {
            let (lo, hi) = (a.min(b).min(c), a.max(b).max(c));
            (hi - 1e-3).floor() > (lo + 1e-3).floor()
        };
        if span(t[0][0], t[1][0], t[2][0]) {
            self.cross_u += 1;
        }
        if span(t[0][1], t[1][1], t[2][1]) {
            self.cross_v += 1;
        }
    }
}

#[derive(Default)]
struct Rec {
    name: String,
    w: u32,
    h: u32,
    fa: BTreeSet<u32>,
    alpha: [u64; 4], // a==0, 0<a<128, 128<=a<255, a==255
    levels: BTreeSet<String>,
    sources: BTreeSet<String>,
    reachable: BTreeSet<String>,
    world: u64,
    obj: u64,
    mat_addr: BTreeMap<u32, u64>,
    uv: Option<Uv>,
}

fn js(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 || (c as u32) > 0x7e => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}
fn jset(s: &BTreeSet<String>) -> String {
    format!("[{}]", s.iter().map(|x| js(x)).collect::<Vec<_>>().join(","))
}

fn write_png(p: &Path, w: u32, h: u32, rgba: &[u8]) {
    let f = std::fs::File::create(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    let mut e = png::Encoder::new(std::io::BufWriter::new(f), w, h);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    e.set_compression(png::Compression::Fast);
    e.write_header().unwrap().write_image_data(rgba).unwrap();
}

fn packs(data: &Path) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut stack = vec![data.join("LEVEL")];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("p2r")) && p.parent().and_then(|x| x.file_name()).is_some_and(|x| x.eq_ignore_ascii_case("GEN")) {
                let rel: Vec<String> = p.parent().unwrap().parent().unwrap().strip_prefix(data.join("LEVEL")).unwrap().components().map(|c| c.as_os_str().to_string_lossy().to_string()).collect();
                out.push((rel.join("/"), p.file_name().unwrap().to_string_lossy().to_string()));
            }
        }
    }
    out.sort();
    out
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let data = PathBuf::from(a.get(1).expect("data dir"));
    let out = PathBuf::from(a.get(2).expect("out dir"));
    std::fs::create_dir_all(out.join("orig")).unwrap();
    std::fs::create_dir_all(out.join("logs")).unwrap();
    let fs = IsoFs::open(&data).expect("data dir");
    let mut recs: BTreeMap<String, Rec> = BTreeMap::new();
    let mut raw_entries = 0u64;
    let mut log = String::new();
    let t0 = std::time::Instant::now();
    for (dir, file) in packs(&data) {
        let pack = match EngineRuntime::ReadLevel(&fs, &dir, &file) {
            Ok(p) => p,
            Err(e) => {
                log.push_str(&format!("{dir} {file}: ERROR {e}\n"));
                eprintln!("{dir} {file}: {e}");
                continue;
            }
        };
        // the level's texture dictionary, in runtime load order (later entries win: FindNamedTexture = rposition)
        let mut dict = RwTexDictionary::default();
        let mut src_of: Vec<String> = Vec::new();
        let mut txd: Vec<&(String, Vec<u8>)> = pack.side_files.iter().filter(|(p, _)| p.to_uppercase().contains("TEXDIC_")).collect();
        txd.sort_by(|x, y| x.0.cmp(&y.0));
        for (p, b) in txd {
            let n0 = dict.textures.len();
            EFTextureDict::LoadPropertiesBinary(b, &mut dict);
            let leaf = p.rsplit(['/', '\\']).next().unwrap_or(p).to_string();
            src_of.extend(std::iter::repeat_n(leaf, dict.textures.len() - n0));
        }
        let mut worlds = Vec::new();
        let mut objs = Vec::new();
        for o in &pack.objects {
            let Some(r) = o.as_raw() else { continue };
            match r.class_id {
                0x22 if r.data.len() > 4 => {
                    let n0 = dict.textures.len();
                    EFTextureDict::LoadPropertiesBinary(&r.data[4..], &mut dict);
                    src_of.extend(std::iter::repeat_n(format!("pack22:{:08x}", r.uid), dict.textures.len() - n0));
                }
                0x18 => {
                    let mut s = EFStatic3dObj::default();
                    if s.LoadPropertiesBinary(&r.data).is_ok() {
                        worlds.push(s);
                    }
                }
                0x5b => {
                    let mut x = EF3dObjRes::default();
                    if x.LoadPropertiesBinary(&r.data).is_ok() {
                        objs.push(x);
                    }
                }
                _ => {}
            }
        }
        let level = if dir.is_empty() { file.clone() } else { dir.clone() };
        let mut id_of_name: BTreeMap<String, String> = BTreeMap::new();
        for (i, t) in dict.textures.iter().enumerate() {
            raw_entries += 1;
            if t.width == 0 || t.height == 0 || t.rgba.len() != (t.width * t.height * 4) as usize {
                log.push_str(&format!("{level}: skipped bad texture {} {}x{}\n", t.name, t.width, t.height));
                continue;
            }
            let fname = file_name(&t.name, &t.rgba);
            let id = fname.trim_end_matches(".png").to_string();
            let reach = dict.FindNamedTexture(&t.name) == Some(i);
            if reach {
                id_of_name.insert(t.name.to_ascii_lowercase(), id.clone());
            }
            let r = recs.entry(id.clone()).or_insert_with(|| {
                write_png(&out.join("orig").join(&fname), t.width, t.height, &t.rgba);
                let mut al = [0u64; 4];
                for p in t.rgba.chunks_exact(4) {
                    al[match p[3] { 0 => 0, 1..=127 => 1, 128..=254 => 2, _ => 3 }] += 1;
                }
                Rec { name: t.name.clone(), w: t.width, h: t.height, alpha: al, ..Default::default() }
            });
            r.fa.insert(t.filter_addressing);
            r.levels.insert(level.clone());
            r.sources.insert(format!("{level}:{}", src_of.get(i).map(String::as_str).unwrap_or("?")));
            if reach {
                r.reachable.insert(level.clone());
            }
        }
        // geometry usage
        let use_mat = |recs: &mut BTreeMap<String, Rec>, m: &RpMaterial, world: bool, tris: &mut dyn Iterator<Item = [[f32; 2]; 3]>| {
            let Some(tr) = &m.texture else { return };
            let Some(id) = id_of_name.get(&tr.name.to_ascii_lowercase()) else { return };
            let r = recs.get_mut(id).unwrap();
            if world { r.world += 1 } else { r.obj += 1 }
            *r.mat_addr.entry((tr.filter_addressing >> 8) & 0xff).or_default() += 1;
            let uv = r.uv.get_or_insert_with(Uv::new);
            for t in tris {
                uv.tri(t);
            }
        };
        for s in &worlds {
            let Some(w) = &s.world else { continue };
            for sec in &w.sectors {
                for sm in &sec.meshes {
                    let Some(m) = w.materials.get(sm.material as usize) else { continue };
                    let uvs = &sm.mesh.uvs;
                    let mut it = sm.indices.chunks_exact(3).filter_map(|c| Some([*uvs.get(c[0] as usize)?, *uvs.get(c[1] as usize)?, *uvs.get(c[2] as usize)?]));
                    use_mat(&mut recs, m, true, &mut it);
                }
            }
        }
        for o in &objs {
            let Some(c) = &o.clump else { continue };
            for g in &c.geometries {
                let uvs: &[[f32; 2]] = g.uvs.first().map(|v| v.as_slice()).unwrap_or(&[]);
                for sm in g.submeshes() {
                    let Some(m) = g.materials.get(sm.material as usize) else { continue };
                    let mut it = sm.indices.chunks_exact(3).filter_map(|c| Some([*uvs.get(c[0] as usize)?, *uvs.get(c[1] as usize)?, *uvs.get(c[2] as usize)?]));
                    use_mat(&mut recs, m, false, &mut it);
                }
                if g.submeshes().is_empty() {
                    for m in &g.materials {
                        use_mat(&mut recs, m, false, &mut std::iter::empty());
                    }
                }
            }
        }
        let msg = format!("{level} ({file}): {} dict entries, {} worlds, {} objs, unique so far {}\n", dict.textures.len(), worlds.len(), objs.len(), recs.len());
        eprint!("{msg}");
        log.push_str(&msg);
    }
    // raw manifest
    let mut j = String::from("{\n \"raw_texture_entries\": ");
    j.push_str(&format!("{raw_entries},\n \"unique_textures\": {},\n \"pixel_hash_algo\": \"crc32(rgba8 level0)\",\n \"textures\": [\n", recs.len()));
    let n = recs.len();
    for (k, (id, r)) in recs.iter().enumerate() {
        let crc = id.rsplit('_').next().unwrap_or("");
        let uv = match &r.uv {
            Some(u) if u.tris > 0 => format!("{{\"tris\":{},\"u\":[{:.3},{:.3}],\"v\":[{:.3},{:.3}],\"cross_u\":{},\"cross_v\":{}}}", u.tris, u.umin, u.umax, u.vmin, u.vmax, u.cross_u, u.cross_v),
            _ => "null".into(),
        };
        j.push_str(&format!(
            "  {{\"id\":{},\"filename\":{},\"rw_name\":{},\"lookup_name\":{},\"pixel_hash\":{},\"width\":{},\"height\":{},\"filter_addressing\":[{}],\"alpha_hist\":[{},{},{},{}],\"levels\":{},\"sources\":{},\"reachable_in\":{},\"world_refs\":{},\"obj_refs\":{},\"mat_addr\":{{{}}},\"uv\":{}}}{}\n",
            js(id), js(&format!("{id}.png")), js(&r.name), js(&safe_name(&r.name)), js(crc), r.w, r.h,
            r.fa.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(","),
            r.alpha[0], r.alpha[1], r.alpha[2], r.alpha[3], jset(&r.levels), jset(&r.sources), jset(&r.reachable), r.world, r.obj,
            r.mat_addr.iter().map(|(k, v)| format!("\"{k}\":{v}")).collect::<Vec<_>>().join(","), uv,
            if k + 1 < n { "," } else { "" }
        ));
    }
    j.push_str(" ]\n}\n");
    std::fs::write(out.join("logs").join("raw_manifest.json"), j).unwrap();
    let _ = crc32;
    log.push_str(&format!("done: {raw_entries} entries, {} unique, {:.1}s\n", recs.len(), t0.elapsed().as_secs_f32()));
    std::fs::File::create(out.join("logs").join("extract.log")).unwrap().write_all(log.as_bytes()).unwrap();
    println!("{raw_entries} entries -> {} unique textures in {:.1}s", recs.len(), t0.elapsed().as_secs_f32());
}
