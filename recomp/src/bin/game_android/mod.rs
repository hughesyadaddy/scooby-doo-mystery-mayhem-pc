//! Quest 3 standalone (Meta Horizon OS, Android NativeActivity; the `recomp/quest` cdylib `libscooby_mayhem.so`).
//! Start-up before `main`: only compiled for `target_os = "android"`, so the PC game is unchanged.
//!
//! - Folder: the app's own external files dir, `/sdcard/Android/data/<package>/files` (no storage permission;
//!   `adb push` writes it, see quest/Install-Quest3.ps1). The disc image, `ScoobyMM/` (settings, saves, logs)
//!   and the optional `quest.env` tuning file live there. `LOCALAPPDATA` points at it, so the PC code paths
//!   (crashlog::user_dir, settings::paths, apiloadsave::user_card_dir) all land in it unchanged.
//! - stdout / stderr (every `eprintln!`) go to `ScoobyMM/logs/game.log` (Android sends them to /dev/null).
//! - VR is always on (`SCOOBY_VR=1`): the headset's own OpenXR runtime through the Khronos loader in the APK.
//! - Mobile GPU defaults (Adreno 740): eye scale 0.72 of the PC 2900x3104 (= 2088x2234, about the Quest 3
//!   recommended size) and 4x MSAA (tile-based Adreno resolves 4x on chip; 2x left jaggies on every edge); `quest.env` lines `KEY=VALUE` override any `SCOOBY_*` / `GAME_*` setting.
use bevy::android::android_activity::AndroidApp;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The package name in quest/AndroidManifest.xml (fallback folder when the activity gives none).
pub(crate) const PACKAGE: &str = "com.duffhughes.mysterymayhemvr";

static FILES: OnceLock<PathBuf> = OnceLock::new();

/// Mobile defaults set before `main` unless the environment or quest.env already has them.
pub(crate) const DEFAULTS: &[(&str, &str)] = &[("SCOOBY_VR", "1"), ("SCOOBY_VR_EYE_SCALE", "0.72"), ("SCOOBY_VR_MSAA", "4")];

/// The app folder (external files dir).
pub(crate) fn files_dir() -> PathBuf {
    FILES.get().cloned().unwrap_or_else(|| PathBuf::from(format!("/sdcard/Android/data/{PACKAGE}/files")))
}

/// Called first thing in `android_main` (one thread of ours so far).
pub(crate) fn prepare(app: &AndroidApp) {
    let files = app.external_data_path().or_else(|| app.internal_data_path()).unwrap_or_else(files_dir);
    let _ = std::fs::create_dir_all(&files);
    let _ = FILES.set(files.clone());
    let logs = files.join("ScoobyMM").join("logs");
    let _ = std::fs::create_dir_all(&logs);
    redirect_std(&logs.join("game.log"));
    let _ = std::env::set_current_dir(&files);
    let mut set: Vec<(String, String)> = vec![("LOCALAPPDATA".into(), files.to_string_lossy().into_owned())];
    if let Ok(t) = std::fs::read_to_string(files.join("quest.env")) {
        set.extend(parse_env(&t));
    }
    for (k, v) in DEFAULTS {
        if !set.iter().any(|(s, _)| s == k) {
            set.push(((*k).into(), (*v).into()));
        }
    }
    for (k, v) in &set {
        if std::env::var_os(k).is_none() || k == "LOCALAPPDATA" {
            // SAFETY: start-up on the app thread, before the game starts any thread of its own (Bevy's pools,
            // audio, streaming); the Java side never reads this process's C environment
            unsafe { std::env::set_var(k, v) };
        }
    }
    eprintln!("quest: Mystery Mayhem VR {} on {} (files {})", env!("CARGO_PKG_VERSION"), std::env::consts::ARCH, files.display());
    eprintln!("quest: env {}", set.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(" "));
    match data_dir(&files).or_else(|| find_iso(&files)) {
        Some(p) => eprintln!("quest: game data {}", p.display()),
        None => {
            let d = files.join("data");
            eprintln!(
                "quest: NO GAME DATA in {}/data (SYSTEM.CNF {:?}, LEVEL {:?}); run quest/Install-Quest3.ps1 on the PC: it extracts the disc and pushes the files",
                files.display(),
                std::fs::metadata(d.join("SYSTEM.CNF")).map(|m| m.len()),
                std::fs::metadata(d.join("LEVEL")).map(|m| m.is_dir())
            );
        }
    }
}

/// `quest.env`: one `KEY=VALUE` per line, `#` comments and blank lines ignored.
pub(crate) fn parse_env(t: &str) -> Vec<(String, String)> {
    t.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| l.split_once('=').map(|(k, v)| (k.trim().to_string(), v.trim().trim_matches('"').to_string())))
        .filter(|(k, _)| !k.is_empty() && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        .collect()
}

/// The disc image for `parse_args`: `GAME_ISO` / quest.env, else the PC name, else the largest
/// `*.iso` / `*.bin` / `*.img` in the app folder. Empty = none (the game then reports the missing disc in game.log).
pub(crate) fn iso_path() -> String {
    if let Some(p) = std::env::var_os("GAME_ISO").filter(|p| !p.is_empty()) {
        return p.to_string_lossy().into_owned();
    }
    // the disc's files extracted by quest/Install-Quest3.ps1 (loose files, like Night of 100 Frights Q3): no image
    if let Some(d) = data_dir(&files_dir()) {
        return d.to_string_lossy().into_owned();
    }
    find_iso(&files_dir()).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
}

/// iles/data when it holds the extracted disc (SYSTEM.CNF + LEVEL/)
pub(crate) fn data_dir(files: &Path) -> Option<PathBuf> {
    let d = files.join("data");
    (d.join("SYSTEM.CNF").is_file() && d.join("LEVEL").is_dir()).then_some(d)
}

pub(crate) fn find_iso(dir: &Path) -> Option<PathBuf> {
    let named = dir.join("Scooby Doo Mystery Mayhem.ISO");
    if named.is_file() {
        return Some(named);
    }
    let mut v: Vec<(u64, PathBuf)> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()).is_some_and(|e| ["iso", "bin", "img"].contains(&e.to_ascii_lowercase().as_str())))
        .filter_map(|p| Some((std::fs::metadata(&p).ok().filter(|m| m.is_file())?.len(), p)))
        .collect();
    v.sort();
    v.pop().map(|(_, p)| p)
}

/// stdout + stderr -> game.log (appended, a session line per start)
fn redirect_std(log: &Path) {
    use std::os::fd::AsRawFd;
    let Ok(f) = std::fs::OpenOptions::new().create(true).append(true).open(log) else { return };
    let fd = f.as_raw_fd();
    // SAFETY: dup2 onto the process's own stdout / stderr descriptors; `f` is leaked so `fd` stays valid
    unsafe {
        libc::dup2(fd, 1);
        libc::dup2(fd, 2);
    }
    std::mem::forget(f);
}

/// Quest 3 (Adreno 740) GPU hang: Bevy's default GPU preprocessing builds the indirect draw parameters in a compute
/// pass and draws with `multi_draw_indexed_indirect_count`; on this driver that path hangs the GPU (kgsl "possible gpu
/// syncpoint deadlock" + a 5 s fault/recovery per frame, VrApi FPS=3/72) as soon as a 3D scene is drawn (the INTRO
/// title menu; the LOADER movies are 2D and ran fine). Every camera draws directly instead (`NoIndirectDrawing`, the
/// same fix bevy_mod_openxr's Android example uses: bevyengine/bevy#26928, awtterpip/bevy_oxr b339776).
/// `SCOOBY_QUEST_INDIRECT=1` (quest.env) turns indirect drawing back on for testing.
pub(crate) struct QuestRenderPlugin;

impl bevy::app::Plugin for QuestRenderPlugin {
    fn build(&self, app: &mut bevy::app::App) {
        if std::env::var("SCOOBY_QUEST_INDIRECT").is_ok_and(|v| v == "1") {
            eprintln!("quest: indirect drawing ON (SCOOBY_QUEST_INDIRECT=1)");
            return;
        }
        eprintln!("quest: indirect drawing off on every camera (Adreno 740 GPU hang)");
        app.add_systems(bevy::app::PostUpdate, no_indirect_drawing);
    }
}

fn no_indirect_drawing(
    mut commands: bevy::ecs::system::Commands,
    cams: bevy::ecs::system::Query<bevy::ecs::entity::Entity, (bevy::ecs::query::With<bevy::camera::Camera>, bevy::ecs::query::Without<bevy::render::view::NoIndirectDrawing>)>,
) {
    for e in &cams {
        commands.entity(e).insert(bevy::render::view::NoIndirectDrawing);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn env_file() {
        let v = parse_env("# c\n SCOOBY_VR_MSAA = 4 \nbad line\nGAME_ISO=\"/sdcard/a b.iso\"\n=x\n");
        assert_eq!(v, vec![("SCOOBY_VR_MSAA".into(), "4".into()), ("GAME_ISO".into(), "/sdcard/a b.iso".into())]);
    }
}
