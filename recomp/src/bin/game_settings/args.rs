//! Wave 0 split of game.rs: command-line arguments (`Args`, `parse_args`).
//! Moved verbatim from game.rs (zero behavioural change); items are `pub(crate)` so game.rs can use them.
#[allow(unused_imports)]
use crate::*;
#[derive(Clone)]
pub(crate) struct Args {
    pub(crate) level: String,
    pub(crate) iso: String,
    pub(crate) frames: Option<u32>,
    pub(crate) autoplay: bool,
    pub(crate) give_book: bool,
    pub(crate) headless: bool,
    pub(crate) shots: Option<String>,
    pub(crate) route: Option<String>,
    /// WP-G1: None = not given (headless keeps the legacy full-target output), Some(None) = auto
    pub(crate) aspect: Option<Option<f32>>,
    pub(crate) res: Option<(u32, u32)>,
    pub(crate) rt: bool,
}

pub(crate) fn parse_args() -> Args {
    // P24: no level argument = boot like the disc (LOADER: legal/logo FMVs -> INTRO title + main menu)
    let mut a = Args { level: "LOADER".into(), iso: String::new(), frames: None, autoplay: false, give_book: false, headless: false, shots: None, route: None, aspect: None, res: None, rt: false };
    let mut it = scooby_recomp::crashlog::args().into_iter();
    while let Some(s) = it.next() {
        match s.as_str() {
            "--iso" => a.iso = it.next().unwrap_or_default(),
            "--frames" => a.frames = it.next().and_then(|n| n.parse().ok()),
            "--autoplay" => a.autoplay = true,
            "--give-book" => a.give_book = true,
            "--headless" => a.headless = true,
            "--shots" => a.shots = it.next(),
            "--route" => a.route = it.next(),
            "--rt" => a.rt = true,
            "--sound" => SOUND.store(true, std::sync::atomic::Ordering::Relaxed),
            // Wave 2: opt-in VR; read by `vr::session::requested()` (feature `vr`), never a level name
            "--vr" => {
                if cfg!(not(feature = "vr")) {
                    eprintln!("game: --vr needs the `vr` cargo feature; ignored");
                }
            }
            "--aspect" => {
                let v = it.next().unwrap_or_default();
                a.aspect = Some(v.split_once(':').and_then(|(w, h)| Some(w.parse::<f32>().ok()? / h.parse::<f32>().ok()?)).or_else(|| v.parse().ok()));
            }
            "--res" => a.res = it.next().and_then(|v| v.split_once(['x', 'X']).and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))),
            l => {
                let l = l.to_ascii_uppercase();
                a.level = if l.contains('/') || !l.starts_with("EP") { l } else { l.find('L').map(|i| format!("{}/{}", &l[..i], &l[i..])).unwrap_or(l) };
            }
        }
    }
    // Quest 3 standalone: the disc image in the app folder (game_android::iso_path); the PC lookups below stay as they are
    #[cfg(target_os = "android")]
    if a.iso.is_empty() {
        a.iso = crate::game_android::iso_path();
    }
    if a.iso.is_empty() {
        // P34 R4: the disc chosen in the launcher (settings.toml [game] iso)
        let st = std::fs::read_to_string(scooby_recomp::engine::settings::paths().0).ok().and_then(|t| scooby_recomp::engine::settings::Settings::parse(&t).ok());
        if let Some(p) = st.and_then(|s| s.game.iso).filter(|p| p.is_file()) {
            a.iso = p.to_string_lossy().into_owned();
        }
    }
    if a.iso.is_empty() {
        // P24: also next to game.exe and its parents (a double-clicked exe runs with cwd = its folder)
        let mut cand: Vec<std::path::PathBuf> = ["../Scooby Doo Mystery Mayhem.ISO", "Scooby Doo Mystery Mayhem.ISO", "../../Scooby Doo Mystery Mayhem.ISO"].iter().map(Into::into).collect();
        if let Some(d) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())) {
            cand.extend(d.ancestors().take(5).map(|d| d.join("Scooby Doo Mystery Mayhem.ISO")));
        }
        a.iso = cand.iter().find(|p| p.exists()).unwrap_or(&cand[0]).to_string_lossy().into_owned();
    }
    a
}
