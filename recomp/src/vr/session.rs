//! VR-A (feature `vr`): OpenXR instance / session lifecycle on Vulkan through `bevy_mod_openxr` 0.6.
//!
//! - VR is opt-in at run time as well: [`requested`] (`--vr` or `SCOOBY_VR=1`); nothing here runs otherwise.
//! - Runtime selection is process-local only ([`prepare_runtime_env`]): `QVR_REQUIRE_RUNTIME=mock` points
//!   `XR_RUNTIME_JSON` of THIS process at the questvr mock runtime (never the registry `ActiveRuntime`, never a
//!   system-wide variable) and fails closed instead of falling through to the system runtime (SteamVR).
//! - [`xr_plugins`] wraps the app's plugin group (`add_xr_plugins`); the eye cameras are ours ([`super::stereo`]),
//!   so `OxrRenderPlugin` runs with `spawn_cameras: false`.
//! - [`VrSessionPlugin`]: swapchain config (2900x3104 per eye on Quest 3, sRGB, opaque), session-started
//!   tracking ([`active`]), a clean OpenXR exit (`xrRequestExitSession` -> STOPPING -> end -> destroy, then
//!   `AppExit`) for `SCOOBY_VR_FRAMES=N` test runs and [`VrQuit`].
use bevy::app::{AppExit, PluginGroup, PluginGroupBuilder};
use bevy::prelude::*;
use bevy::render::pipelined_rendering::PipelinedRenderingPlugin;
use bevy_mod_openxr::add_xr_plugins;
use bevy_mod_openxr::init::OxrInitPlugin;
use bevy_mod_openxr::render::OxrRenderPlugin;
use bevy_mod_openxr::resources::{OxrFrameState, OxrInstance, OxrSessionConfig, OxrSessionStarted};
use bevy_mod_openxr::session::OxrSession;
use bevy_mod_openxr::types::{AppInfo, EnvironmentBlendMode, OxrExtensions, Version};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// questvr 0.2.9 mock runtime manifest (x64); `QVR_MOCK_RUNTIME_JSON` overrides it.
pub const MOCK_RUNTIME_JSON: &str = r"H:\questvr-work\dist\questvr-0.2.9\mock\x64\questvr_mock_runtime_x64.json";

static ACTIVE: AtomicBool = AtomicBool::new(false);

/// True while an OpenXR session is running (other modules, e.g. the 60 Hz pacing, can check it cheaply).
pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

fn env_on(k: &str) -> bool {
    std::env::var(k).is_ok_and(|v| !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false"))
}

/// The run-time VR switch: `--vr` on the command line or `SCOOBY_VR=1`.
pub fn requested() -> bool {
    env_on("SCOOBY_VR") || std::env::args().any(|a| a == "--vr")
}

/// `QVR_REQUIRE_RUNTIME` guard (same convention as questvr: off / none / 0 / empty = no guard, any unknown
/// value fails closed as `Any`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeGuard {
    Mock,
    Sim,
    /// mock or simulator, never a real runtime
    Any,
}

pub fn runtime_guard() -> Option<RuntimeGuard> {
    parse_guard(std::env::var("QVR_REQUIRE_RUNTIME").ok().as_deref())
}

pub fn parse_guard(v: Option<&str>) -> Option<RuntimeGuard> {
    let v = v?.trim().to_ascii_lowercase();
    match v.as_str() {
        "" | "0" | "off" | "none" => None,
        "mock" => Some(RuntimeGuard::Mock),
        "sim" => Some(RuntimeGuard::Sim),
        _ => Some(RuntimeGuard::Any),
    }
}

fn names_mock(p: &Path) -> bool {
    let s = p.to_string_lossy().to_ascii_lowercase();
    s.contains("questvr_mock_runtime") || std::fs::read_to_string(p).is_ok_and(|t| t.contains("QuestVR Mock Runtime"))
}

fn names_sim(p: &Path) -> bool {
    let s = p.to_string_lossy().to_ascii_lowercase();
    s.contains("simulator")
}

/// Pure decision for [`prepare_runtime_env`]: which manifest this process must use, or why it refuses.
pub fn choose_runtime(guard: Option<RuntimeGuard>, xr_runtime_json: Option<&Path>, mock_default: &Path) -> Result<Option<PathBuf>, String> {
    match guard {
        None => Ok(xr_runtime_json.map(Path::to_path_buf)),
        Some(RuntimeGuard::Mock) => {
            let p = xr_runtime_json.map(Path::to_path_buf).unwrap_or_else(|| mock_default.to_path_buf());
            if !names_mock(&p) {
                return Err(format!("QVR_REQUIRE_RUNTIME=mock but XR_RUNTIME_JSON={} is not the questvr mock runtime", p.display()));
            }
            Ok(Some(p))
        }
        Some(RuntimeGuard::Sim) => match xr_runtime_json {
            Some(p) if names_sim(p) => Ok(Some(p.to_path_buf())),
            p => Err(format!("QVR_REQUIRE_RUNTIME=sim but XR_RUNTIME_JSON={:?} is not a simulator manifest", p)),
        },
        Some(RuntimeGuard::Any) => match xr_runtime_json {
            Some(p) if names_mock(p) || names_sim(p) => Ok(Some(p.to_path_buf())),
            p => Err(format!("QVR_REQUIRE_RUNTIME requires a test runtime but XR_RUNTIME_JSON={:?} is neither the mock nor a simulator", p)),
        },
    }
}

/// Selects the OpenXR runtime for THIS process only (see the module docs). Call once at start-up, before
/// any thread exists and before [`xr_plugins`]. Err = refuse to start VR (never fall back to SteamVR).
pub fn prepare_runtime_env() -> Result<Option<PathBuf>, String> {
    let cur = std::env::var_os("XR_RUNTIME_JSON").filter(|v| !v.is_empty()).map(PathBuf::from);
    let mock = std::env::var_os("QVR_MOCK_RUNTIME_JSON").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(MOCK_RUNTIME_JSON));
    let chosen = choose_runtime(runtime_guard(), cur.as_deref(), &mock)?;
    if let Some(p) = &chosen {
        if !p.is_file() {
            return Err(format!("OpenXR runtime manifest not found: {}", p.display()));
        }
        if cur.as_deref() != Some(p.as_path()) {
            // SAFETY: start-up, before any other thread exists (documented contract of this function)
            unsafe { std::env::set_var("XR_RUNTIME_JSON", p) };
        }
    }
    Ok(chosen)
}

/// Pipelined rendering is on by default (the main thread and the render thread overlap: on the full game scene the
/// frame budget is max(update, render) instead of their sum; measured in the Meta XR Simulator, see the PR).
/// `SCOOBY_VR_NO_PIPELINE=1` turns it off for strict OpenXR call-order runs (questvr 0.2.12 mock gate: 0 violations).
pub fn no_pipeline() -> bool {
    std::env::var("SCOOBY_VR_NO_PIPELINE").is_ok_and(|v| v == "1")
}

/// Wraps the app's plugin group with the OpenXR plugins (Vulkan backend, our own eye cameras).
///
/// With `SCOOBY_VR_NO_PIPELINE=1` pipelined rendering is turned off (when the group has it). With it on, `xrWaitFrame` / `xrLocateViews` run a frame
/// ahead of the render thread, which breaks the OpenXR call order (a second `xrWaitFrame` before `xrBeginFrame`) and
/// locates the views at predicted time + one period instead of the frame's predicted display time. Same advice as
/// the `bevy_mod_openxr` examples; it also cuts input-to-photon latency.
pub fn xr_plugins<G: PluginGroup>(group: G) -> PluginGroupBuilder {
    let mut group = group.build();
    if no_pipeline() && group.contains::<PipelinedRenderingPlugin>() {
        group = group.disable::<PipelinedRenderingPlugin>();
    }
    add_xr_plugins(group)
        .set(OxrInitPlugin {
            app_info: AppInfo { name: "Scooby-Doo! Mystery Mayhem".into(), version: Version(1, 0, 0) },
            exts: OxrExtensions::default(),
            ..default()
        })
        .set(OxrRenderPlugin { spawn_cameras: false, default_wait_frame: true })
}

/// Ask for a clean OpenXR exit (write it to quit the game from VR code); the app exits once the session is gone.
#[derive(Message, Clone, Copy, Debug, Default)]
pub struct VrQuit;

#[derive(Resource, Default)]
struct ExitState {
    requested_at: Option<std::time::Instant>,
    had_session: bool,
    xr_frames: u64,
    limit: Option<u64>,
    started: Option<std::time::Instant>,
    failed: bool,
}

/// `SCOOBY_VR_FRAMES` runs give up (error exit) when no OpenXR session runs within this many seconds
/// (`SCOOBY_VR_INIT_TIMEOUT_S`, default 60: the Meta XR Simulator needs ~30 s to start).
fn init_timeout_s() -> f32 {
    std::env::var("SCOOBY_VR_INIT_TIMEOUT_S").ok().and_then(|v| v.parse().ok()).unwrap_or(60.0)
}

pub struct VrSessionPlugin;

impl Plugin for VrSessionPlugin {
    fn build(&self, app: &mut App) {
        let (w, h) = super::stereo::eye_size();
        app.insert_resource(OxrSessionConfig {
            blend_mode_preference: vec![EnvironmentBlendMode::OPAQUE],
            formats: Some(vec![bevy::render::render_resource::TextureFormat::Rgba8UnormSrgb]),
            resolutions: Some(vec![UVec2::new(w, h)]),
        })
        .add_message::<VrQuit>()
        .insert_resource(ExitState { limit: std::env::var("SCOOBY_VR_FRAMES").ok().and_then(|v| v.parse().ok()), ..default() })
        .add_systems(Last, track_session);
    }
}

fn track_session(
    started: Option<Res<OxrSessionStarted>>,
    frame: Option<Res<OxrFrameState>>,
    session: Option<Res<OxrSession>>,
    instance: Option<Res<OxrInstance>>,
    mut quit: MessageReader<VrQuit>,
    mut st: ResMut<ExitState>,
    mut exit: MessageWriter<AppExit>,
    stats: Option<Res<super::stereo::StereoStats>>,
) {
    let on = started.is_some_and(|s| s.0);
    let t0 = *st.started.get_or_insert_with(std::time::Instant::now);
    // a test run (SCOOBY_VR_FRAMES) must never hang when OpenXR is unavailable or the session never starts
    if st.limit.is_some() && !st.failed && !st.had_session {
        let why = if instance.is_none() {
            Some("OpenXR instance could not be created (see the bevy_mod_openxr error above)".to_string())
        } else if t0.elapsed().as_secs_f32() > init_timeout_s() {
            Some(format!("no OpenXR session within {} s", init_timeout_s()))
        } else {
            None
        };
        if let Some(why) = why {
            error!("vr: {why}; exiting");
            eprintln!("vr: FAILED: {why}");
            st.failed = true;
            exit.write(AppExit::error());
            return;
        }
    }
    if on != ACTIVE.swap(on, Ordering::Relaxed) {
        info!("vr: OpenXR session {}", if on { "started" } else { "stopped" });
    }
    if session.is_some() {
        st.had_session = true;
    }
    if on && frame.is_some_and(|f| f.is_changed()) {
        st.xr_frames += 1;
    }
    let want = quit.read().count() > 0 || st.limit.is_some_and(|l| st.xr_frames >= l);
    if want && st.requested_at.is_none() {
        st.requested_at = Some(std::time::Instant::now());
        match &session {
            Some(s) if on => {
                info!("vr: requesting OpenXR exit after {} frames", st.xr_frames);
                if let Err(e) = s.request_exit() {
                    warn!("vr: xrRequestExitSession failed: {e}");
                }
            }
            _ => {}
        }
    }
    if let Some(t) = st.requested_at {
        // the session resource is removed once the session is destroyed; 3 s backstop
        if (st.had_session && session.is_none()) || !st.had_session || t.elapsed().as_secs_f32() > 3.0 {
            info!("vr: session closed, exiting ({} OpenXR frames)", st.xr_frames);
            if let Some(s) = &stats {
                eprintln!("{}", super::stereo::summary(s));
            }
            exit.write(AppExit::Success);
            st.requested_at = None;
            st.limit = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guard_parsing() {
        assert_eq!(parse_guard(None), None);
        assert_eq!(parse_guard(Some("off")), None);
        assert_eq!(parse_guard(Some("0")), None);
        assert_eq!(parse_guard(Some("MOCK")), Some(RuntimeGuard::Mock));
        assert_eq!(parse_guard(Some("sim")), Some(RuntimeGuard::Sim));
        assert_eq!(parse_guard(Some("bogus")), Some(RuntimeGuard::Any));
    }

    #[test]
    fn mock_guard_never_falls_through() {
        let mock = Path::new(r"X:\q\mock\x64\questvr_mock_runtime_x64.json");
        let steam = Path::new(r"C:\Steam\steamxr_win64.json");
        assert_eq!(choose_runtime(Some(RuntimeGuard::Mock), None, mock).unwrap().as_deref(), Some(mock));
        assert!(choose_runtime(Some(RuntimeGuard::Mock), Some(steam), mock).is_err());
        assert!(choose_runtime(Some(RuntimeGuard::Any), None, mock).is_err());
        assert!(choose_runtime(Some(RuntimeGuard::Any), Some(steam), mock).is_err());
        assert!(choose_runtime(Some(RuntimeGuard::Sim), Some(Path::new(r"H:\x\meta_openxr_simulator.json")), mock).is_ok());
        assert_eq!(choose_runtime(None, None, mock).unwrap(), None);
    }
}

/// Hidden, muted questvr mock run of a small stereo scene through the real OpenXR / Vulkan path
/// (no window, no audio). Run under the questvr GPU lock with:
///   QVR_REQUIRE_RUNTIME=mock QVR_MOCK_OUT=<dir> QVR_MOCK_W=2900 QVR_MOCK_H=3104 SCOOBY_VR_FRAMES=360
///   cargo test --lib --features game,vr vr::session::mock_run -- --ignored --nocapture
#[cfg(test)]
mod mock_run {
    use super::*;
    use crate::vr::stereo::VrViewAnchor;
    use bevy::app::ScheduleRunnerPlugin;
    use bevy::window::ExitCondition;
    use bevy::winit::WinitPlugin;

    fn scene(mut commands: Commands, mut meshes: ResMut<Assets<Mesh>>, mut mats: ResMut<Assets<StandardMaterial>>) {
        commands.spawn((Transform::from_xyz(0.0, 0.0, 0.0), VrViewAnchor));
        let unlit = |c: Color| StandardMaterial { base_color: c, unlit: true, ..default() };
        commands.spawn((Mesh3d(meshes.add(Plane3d::default().mesh().size(20.0, 20.0))), MeshMaterial3d(mats.add(unlit(Color::srgb(0.25, 0.3, 0.25))))));
        for (i, (x, z, c)) in [(-0.6, -1.0, Color::srgb(0.9, 0.2, 0.2)), (0.0, -1.6, Color::srgb(0.2, 0.9, 0.2)), (0.7, -2.5, Color::srgb(0.2, 0.3, 0.9)), (0.0, -6.0, Color::srgb(0.9, 0.9, 0.2))].into_iter().enumerate() {
            commands.spawn((Mesh3d(meshes.add(Cuboid::new(0.3, 0.3, 0.3))), MeshMaterial3d(mats.add(unlit(c))), Transform::from_xyz(x, 1.4 + 0.1 * i as f32, z)));
        }
    }

    #[test]
    #[ignore = "needs the questvr mock runtime + a Vulkan GPU (run under the GPU lock)"]
    fn mock_stereo_scene() {
        assert!(matches!(runtime_guard(), Some(RuntimeGuard::Mock | RuntimeGuard::Sim)), "set QVR_REQUIRE_RUNTIME=mock (or sim)");
        let rt = prepare_runtime_env().expect("runtime guard");
        eprintln!("vr: XR_RUNTIME_JSON (process-local) = {rt:?}");
        if std::env::var_os("SCOOBY_VR_FRAMES").is_none() {
            // SAFETY: before the app (and its threads) exist
            unsafe { std::env::set_var("SCOOBY_VR_FRAMES", "360") };
        }
        let mut app = App::new();
        app.add_plugins(xr_plugins(
            DefaultPlugins
                .set(bevy::window::WindowPlugin { primary_window: None, exit_condition: ExitCondition::DontExit, ..default() })
                .disable::<WinitPlugin>(),
        ))
        .add_plugins(ScheduleRunnerPlugin::run_loop(std::time::Duration::ZERO))
        // the scene has nothing on the stencil layer: skip the two full-size per-eye mask cameras (their cost is not part of the session gate)
        .insert_resource(crate::vr::stereo::StereoConfig { stencil: false, ..default() })
        .add_plugins(crate::vr::VrPlugin)
        .insert_resource(ClearColor(Color::srgb(0.05, 0.05, 0.1)))
        .add_systems(Startup, scene);
        let t0 = std::time::Instant::now();
        let r = app.run();
        assert!(r.is_success(), "VR run failed: {r:?}");
        let s = crate::vr::stereo::last_stats().unwrap_or_default();
        eprintln!("vr: run {:?} in {:.1} s", r, t0.elapsed().as_secs_f32());
        drop(app); // xrDestroyInstance -> the mock writes mock_report.txt
        assert!(s.rendered_frames > 60, "too few rendered OpenXR frames: {}", s.rendered_frames);
        assert!(s.ipd_max_m > 0.05 && s.ipd_max_m < 0.08, "eye separation {} m", s.ipd_max_m);
        // pacing: at most 1 % of the OpenXR frames missed (display time step > 1.5 periods), plus 10 warm-up frames
        // (pipeline / shader compilation at start-up). The mock's PNG dumps (QVR_MOCK_PNG_EVERY=n > 0: ~150 ms of PNG
        // encoding + a synchronous readback on every n-th frame, 70 PNGs of 27 MB) stall the frame loop by themselves,
        // so a dumping run also gets 2 missed periods per dumped frame; a run without dumps keeps the strict budget.
        let every = std::env::var("QVR_MOCK_PNG_EVERY").ok().and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
        let dump_allowance = if every > 0 { 2 * (s.xr_frames / every + 1) } else { 0 };
        let budget = 10 + s.xr_frames / 100 + dump_allowance;
        assert!(s.missed <= budget, "missed {} of {} frames (budget {budget}: 10 warm-up + 1 % + {dump_allowance} for PNG dumps)", s.missed, s.xr_frames);
    }
}
