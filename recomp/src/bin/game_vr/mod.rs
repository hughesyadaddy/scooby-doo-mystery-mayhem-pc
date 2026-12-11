//! Wave 2 (feature `vr`, run time `--vr` / `SCOOBY_VR=1`): the glue between the game binary and `scooby_recomp::vr`.
//! Nothing here is compiled without the feature, and nothing runs without the run-time switch, so the flat desktop
//! game is unchanged.
//!
//! - start-up: [`prepare`] (process-local OpenXR runtime selection, before any thread), [`wrap`] (the OpenXR plugin
//!   group around the game's `DefaultPlugins`), [`GameVrPlugin`] (= `vr::VrGamePlugin` + the systems below).
//! - view: the flat game camera is the stereo anchor (`VrViewAnchor`, the `spawn_view` seam); the comfort rig
//!   (VR-C) reads it after `render_frame` (`ComfortCameraIn`) and its output drives the eyes (`VrRigPose`).
//! - input: VR-C's merged Touch + gamepad pad (`VrPad`) is OR-merged into the game's pad after `read_pad`; while
//!   VR-B's menu is open (`VrMenuOpen`) or the headset is off (`VrPause`) the game gets an idle pad.
//! - pause: `VrPause::freeze` stops the logic steps (`step_runtime` checks [`frozen`]).
//! - culling: the engine frustum is widened for the per-eye FOV plus head look (`camera::set_frustum_vr_scale`).
//! - looks: the display-space decode pass runs on the per-eye overlay cameras (after the HUD panel, like order 3 on
//!   the flat path) and the game camera's distance fog is mirrored onto the eyes.
//! - menu actions owned by the game: warp (a level switch like APIgame::LoadLevel) and the eye MSAA.
#[allow(unused_imports)]
use crate::*;
use bevy::app::PluginGroupBuilder;
use scooby_recomp::vr::comfort::{ComfortCameraIn, ComfortRigState, ComfortRigSystems, ComfortSettings, ComfortView, SceneKind, VrPause, VrSceneContext};
use scooby_recomp::vr::hud_layer::{HUD_QUAD_RENDER_LAYER, HudHeadPose, HudLayerConfig, HudTarget, head_from_views};
use scooby_recomp::vr::input::{VrPad, merge_into, vr_input_system};
use scooby_recomp::vr::menu::{VrMenuCam, VrMenuEvent, VrMenuOpen, VrMenuSettings, VrMenuVisual, vr_menu_system};
use scooby_recomp::vr::openxr_backend::resources::OxrViews;
use scooby_recomp::vr::session;
use scooby_recomp::vr::stereo::{EyeRole, EyeView, StereoConfig, StereoStats, VrRigPose, VrStageRoot, VrViewAnchor, frustum_hscale_for, max_eye_htan};
use bevy::camera::visibility::RenderLayers;
use std::sync::atomic::{AtomicBool, Ordering};

static FROZEN: AtomicBool = AtomicBool::new(false);

/// `VrPause::freeze`: the headset is off (after the START press opened the pause menu); skip the logic steps.
pub(crate) fn frozen() -> bool {
    FROZEN.load(Ordering::Relaxed)
}

/// Start-up (before any thread): true when this run uses VR. `--vr` / `SCOOBY_VR=1` asks for it; the OpenXR
/// runtime is chosen for this process only (`QVR_REQUIRE_RUNTIME` guard: never falls back to SteamVR).
pub(crate) fn prepare() -> bool {
    if !session::requested() {
        return false;
    }
    match session::prepare_runtime_env() {
        Ok(rt) => {
            eprintln!("game: VR on (OpenXR runtime manifest {})", rt.as_deref().map_or("<system default>".into(), |p| p.display().to_string()));
            true
        }
        Err(m) => {
            eprintln!("game: VR off: {m}");
            false
        }
    }
}

/// The OpenXR plugin group around the game's plugin group (VR runs only).
pub(crate) fn wrap<G: PluginGroup>(g: G) -> PluginGroupBuilder {
    session::xr_plugins(g)
}

pub(crate) struct GameVrPlugin;

impl Plugin for GameVrPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(scooby_recomp::vr::VrGamePlugin)
            .configure_sets(Update, ComfortRigSystems.after(render_frame))
            .add_systems(Startup, sync_world_scale)
            .add_systems(PreUpdate, (anchor_game_cam, scene_context, panel_flag))
            .add_systems(Update, (noclip_sync.after(vr_menu_system).after(menu_actions), noclip_look.after(ComfortRigSystems)))
            .add_systems(PostUpdate, vr_fade.before(bevy::transform::TransformSystems::Propagate))
            .add_systems(Update, eye_shot.after(render_frame))
            .add_systems(Update, apply_vr_pad.after(read_pad).after(vr_input_system).after(vr_menu_system).before(step_runtime))
            .add_systems(Update, menu_actions.after(vr_menu_system))
            .add_systems(Update, repair_menu_visual.after(switch_level))
            .add_systems(Update, camera_in.after(render_frame).before(ComfortRigSystems))
            .add_systems(Update, (rig_pose, vr_frustum).chain().after(ComfortRigSystems))
            .add_systems(Update, (decode_on_overlay, fog_to_eyes).after(render_frame))
            .add_systems(Last, hud_shot);
    }
}

/// comfort head translation in the same game units per metre as the eyes
fn sync_world_scale(stereo: Res<StereoConfig>, mut comfort: ResMut<ComfortSettings>) {
    comfort.units_per_meter = stereo.world_scale;
}

/// the `spawn_view` seam: the flat game camera is the eyes' anchor (flat output unchanged)
fn anchor_game_cam(mut commands: Commands, q: Query<Entity, (With<GameCam>, Without<VrViewAnchor>)>) {
    for e in &q {
        commands.entity(e).insert(VrViewAnchor);
    }
}

/// What the game shows (same rules as `read_pad`'s menu / gameplay split).
fn scene_context(game: Res<Game>, mut ctx: ResMut<VrSceneContext>) {
    let scene = if game.movie.is_some() {
        SceneKind::Cutscene
    } else if !game.loaded {
        SceneKind::Loading
    } else {
        let (paused, cut) = {
            let p = game.rt.particles.lock().unwrap();
            (p.world.paused, p.cutscene.as_ref().is_some_and(|c| c.flags & 1 != 0))
        };
        let page = game_settings::PAGE.lock().unwrap().open;
        let episode = scooby_recomp::engine::input::host::episode_level(&game.level);
        if !episode {
            SceneKind::Title
        } else if paused || page {
            SceneKind::Menu
        } else if cut {
            SceneKind::Cutscene
        } else {
            SceneKind::Gameplay
        }
    };
    if ctx.scene != scene {
        ctx.scene = scene;
    }
}

/// Pure: the pad the game reads this frame.
pub(crate) fn game_pad(base: PadState, vr: PadState, menu_open: bool, block: bool, press_start: bool) -> PadState {
    let mut p = if menu_open || block { PadState { connected: base.connected, mode: base.mode, ..idle_pad() } } else { merge_into(base, vr) };
    if press_start && !menu_open {
        p.buttons |= pad::START;
    }
    p
}

fn apply_vr_pad(mut game: ResMut<Game>, vr: Res<VrPad>, open: Res<VrMenuOpen>, pause: Res<VrPause>) {
    FROZEN.store(pause.0.freeze, Ordering::Relaxed);
    if game.autoplay {
        return;
    }
    let p = game_pad(game.pad, vr.0, open.0, pause.0.block_input, pause.0.press_start);
    if game.pad != p {
        game.pad = p;
    }
}

/// Menu items the game binary owns.
fn menu_actions(mut events: MessageReader<VrMenuEvent>, mut game: ResMut<Game>, mut eyes: Query<(&EyeView, &mut Msaa)>) {
    for e in events.read() {
        match e {
            VrMenuEvent::Warp(level) => {
                eprintln!("game: VR menu warp -> {level}");
                game.level_req = Some(scooby_recomp::engine::host::game::LevelRequest { level: level.to_string(), pack: String::new(), video: None, external_files: Vec::new() });
            }
            VrMenuEvent::Msaa(n) => {
                let want = scooby_recomp::vr::hud_layer::msaa_from_samples(*n);
                // the game and overlay cameras of an eye share its target: same MSAA
                for (ev, mut m) in &mut eyes {
                    if ev.role != EyeRole::Stencil && *m != want {
                        *m = want;
                    }
                }
            }
            VrMenuEvent::RenderScale(s) => eprintln!("game: VR render scale {s:.1}x applies at the next start (the swapchain is fixed per session)"),
            VrMenuEvent::Noclip(on) => game_noclip::set(*on),
            _ => {}
        }
    }
}

/// A level switch despawns every mesh entity (switch_level): VR-B's menu quad with it. Drop the stale visual so
/// the menu builds a new one on its next open (the HUD panel quad respawns by itself).
fn repair_menu_visual(mut commands: Commands, visual: Option<Res<VrMenuVisual>>, alive: Query<(), With<Mesh3d>>, cams: Query<Entity, With<VrMenuCam>>) {
    let Some(v) = visual else { return };
    if alive.get(v.quad).is_ok() {
        return;
    }
    for c in &cams {
        commands.entity(c).despawn();
    }
    commands.remove_resource::<VrMenuVisual>();
}

/// Game camera (this frame, after render_frame) + latched head pose -> the comfort rig's input.
fn camera_in(cam: Query<&Transform, With<GameCam>>, views: Option<Res<OxrViews>>, vr: Res<VrPad>, mut out: ResMut<ComfortCameraIn>) {
    let Some(t) = cam.iter().next() else { return };
    let hmd = views.as_deref().and_then(head_from_views).map(|h| (h.position, h.rotation));
    let stick = |v: u8| (v as f32 - 128.0) / 127.0;
    let move_amount = Vec2::new(stick(vr.0.lx), stick(vr.0.ly)).length().min(1.0);
    *out = ComfortCameraIn { cam_pos: t.translation, cam_rot: t.rotation, hmd, move_amount };
}

/// Comfort rig output -> the eye rig (base x recenter).
fn rig_pose(view: Res<ComfortView>, rig: Res<ComfortRigState>, settings: Res<ComfortSettings>, mut pose: ResMut<VrRigPose>) {
    let (yaw, pos) = rig.0.recenter_pose();
    let want = VrRigPose {
        active: session::active(),
        base: Transform { translation: view.0.base_pos, rotation: view.0.base_rot, scale: Vec3::ONE },
        recenter: if settings.software_recenter { VrRigPose::recenter_from(yaw, pos) } else { Transform::IDENTITY },
        head_position: settings.head_position,
    };
    if pose.active != want.active || pose.base != want.base || pose.recenter != want.recenter || pose.head_position != want.head_position {
        *pose = want;
    }
}

/// Pure: engine frustum scales (x, y) covering the eye FOVs widened by the head's angle off the game camera.
pub(crate) fn frustum_scales(fov: &[[f32; 4]; 2], head_off: f32, view_window: [f32; 2]) -> (f32, f32) {
    let h = frustum_hscale_for(max_eye_htan(fov, head_off), view_window[0]);
    let up = fov.iter().flat_map(|f| [f[2].abs(), f[3].abs()]).fold(0.0f32, f32::max);
    let vt = (up + head_off).min(89f32.to_radians()).tan();
    let v = frustum_hscale_for(vt, view_window[1]);
    (h, v)
}

fn vr_frustum(mut game: ResMut<Game>, stats: Res<StereoStats>, view: Res<ComfortView>, cam: Res<ComfortCameraIn>) {
    let (h, v) = if session::active() && stats.max_htan > 0.0 {
        let vw = game.rt.gfx.cameras.cameras.iter().flatten().next().map(|c| c.rw.view_window).unwrap_or([0.0, 0.0]);
        let off = (view.0.eye_rot * Vec3::NEG_Z).angle_between(cam.cam_rot * Vec3::NEG_Z);
        frustum_scales(&stats.fov, if off.is_finite() { off } else { 0.0 }, vw)
    } else {
        (1.0, 1.0)
    };
    if scooby_recomp::engine::camera::set_frustum_vr_scale(h, v) {
        game.rt.gfx.cameras.cameras.iter_mut().flatten().for_each(|c| c.frustum_dirty = 1);
    }
}

/// The display-space decode (flat: order-3 camera after the HUD) runs on each eye's overlay camera.
fn decode_on_overlay(mut commands: Commands, q: Query<(Entity, &EyeView), Without<game_fx::DisplayDecode>>) {
    if !scooby_recomp::engine::gfx::bevy_adapter::display_space() {
        return;
    }
    for (e, ev) in &q {
        if ev.role == EyeRole::Overlay {
            commands.entity(e).insert(game_fx::DisplayDecode::default());
        }
    }
}

/// The game camera's distance fog (ApplyFog) on the eye game cameras.
fn fog_to_eyes(mut commands: Commands, cam: Query<Option<Ref<bevy::pbr::DistanceFog>>, With<GameCam>>, eyes: Query<(Entity, &EyeView, Has<bevy::pbr::DistanceFog>)>) {
    let Some(fog) = cam.iter().next() else { return };
    for (e, ev, has) in &eyes {
        if ev.role != EyeRole::Game {
            continue;
        }
        match &fog {
            Some(f) if f.is_changed() || !has => {
                commands.entity(e).insert((**f).clone());
            }
            None if has => {
                commands.entity(e).remove::<bevy::pbr::DistanceFog>();
            }
            _ => {}
        }
    }
}

/// VR polish 1: the screen-space passes draw onto the panel (draw_sprites / draw_hud read it).
fn panel_flag(cfg: Res<HudLayerConfig>) {
    VR_PANEL.store(cfg.enabled, Ordering::Relaxed);
}

/// VR polish 1: keep the menu's NOCLIP row in step with F3.
fn noclip_sync(mut s: ResMut<VrMenuSettings>) {
    let on = game_noclip::on();
    if s.noclip != on {
        s.noclip = on;
    }
}

/// VR polish 1: noclip flies along the headset look (game world) while the session runs.
fn noclip_look(view: Res<ComfortView>) {
    let look = (session::active() && view.0.eye_rot.is_finite()).then(|| (view.0.eye_rot * Vec3::NEG_Z).to_array());
    *game_noclip::LOOK.lock().unwrap() = look;
}

/// Marker of the full-view fade quad.
#[derive(Component)]
struct VrFadeQuad;

/// Fade quad distance (m) in front of the head: nearer than the HUD panel (1.8 m) so the fade covers it too.
const FADE_DISTANCE_M: f32 = 0.3;

/// VR polish 1: a PS2 full-screen fade (draw_hud -> VR_FADE) covers the whole view: a large unlit quad just in
/// front of the head on the panel render layer (drawn by the eye overlay cameras over the world), instead of a
/// 34-degree dark rectangle on the panel.
fn vr_fade(
    mut commands: Commands,
    head: Res<HudHeadPose>,
    root: Query<Entity, With<VrStageRoot>>,
    mut quad: Query<(&mut Transform, &mut Visibility, &MeshMaterial3d<StandardMaterial>), With<VrFadeQuad>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut mats: ResMut<Assets<StandardMaterial>>,
) {
    let fade = *VR_FADE.lock().unwrap();
    let tf = Transform { translation: head.position + head.rotation * Vec3::new(0.0, 0.0, -FADE_DISTANCE_M), rotation: head.rotation, scale: Vec3::ONE };
    if let Some((mut t, mut v, m)) = quad.iter_mut().next() {
        let vis = if fade.is_some_and(|c| c[3] > 0.0) { Visibility::Visible } else { Visibility::Hidden };
        if *v != vis {
            *v = vis;
        }
        if let Some(c) = fade {
            if *t != tf {
                *t = tf;
            }
            let want = Color::linear_rgba(c[0], c[1], c[2], c[3].clamp(0.0, 1.0));
            if mats.get(&m.0).is_some_and(|mm| mm.base_color != want) {
                if let Some(mut mm) = mats.get_mut(&m.0) {
                    mm.base_color = want;
                }
            }
        }
        return;
    }
    let Some(r) = root.iter().next() else { return };
    if fade.is_none() {
        return;
    }
    let mesh = meshes.add(Rectangle::new(4.0, 4.0));
    let mat = mats.add(StandardMaterial { base_color: Color::NONE, unlit: true, alpha_mode: AlphaMode::Blend, double_sided: true, cull_mode: None, fog_enabled: false, ..default() });
    commands.spawn((VrFadeQuad, Mesh3d(mesh), MeshMaterial3d(mat), tf, Visibility::Hidden, RenderLayers::layer(HUD_QUAD_RENDER_LAYER), ChildOf(r), Name::new("vr_fade_quad")));
}

/// Marker of the eye-shot debug cameras.
#[derive(Component)]
struct EyeShotCam(EyeRole);

/// Test evidence (VR polish 1): `SCOOBY_VR_EYE_SHOT=<file.png>` saves what the LEFT eye sees (world + HUD panel,
/// half the eye swapchain size) at OpenXR frames `SCOOBY_VR_EYE_SHOT_AT` (default 300). Two cameras copy the left
/// eye's game / overlay cameras (pose, projection, layers, fog, display decode) into an offscreen image, so the
/// capture is the headset view, not the flat window.
#[allow(clippy::too_many_arguments)]
fn eye_shot(
    mut commands: Commands,
    stats: Res<StereoStats>,
    mut images: ResMut<Assets<Image>>,
    eyes: Query<(&EyeView, &Transform, &Projection, &RenderLayers, Option<&bevy::pbr::DistanceFog>), Without<EyeShotCam>>,
    mut shot_cams: Query<(&EyeShotCam, &mut Transform, &mut Projection), Without<EyeView>>,
    mut st: Local<(bool, Option<Handle<Image>>, usize)>,
) {
    if st.0 {
        return;
    }
    let Some(path) = std::env::var_os("SCOOBY_VR_EYE_SHOT") else {
        st.0 = true;
        return;
    };
    let ats = shot_frames("SCOOBY_VR_EYE_SHOT_AT");
    let Some(&at) = ats.get(st.2) else {
        st.0 = true;
        return;
    };
    // the cameras are spawned with the eyes (same frame as their display decode): growing the decode pass's
    // camera count later trips a wgpu dynamic-offset validation error
    let left = |role: EyeRole| eyes.iter().find(|(ev, ..)| ev.eye == 0 && ev.role == role);
    let (Some(game), Some(over)) = (left(EyeRole::Game), left(EyeRole::Overlay)) else { return };
    if st.1.is_none() {
        let (w, h) = (scooby_recomp::vr::stereo::EYE_SIZE.0 / 2, scooby_recomp::vr::stereo::EYE_SIZE.1 / 2);
        let mut img = Image::new_target_texture(w, h, TextureFormat::Rgba8UnormSrgb, None);
        img.texture_descriptor.usage |= TextureUsages::COPY_SRC;
        let hnd = images.add(img);
        for (role, order, src) in [(EyeRole::Game, 50isize, game), (EyeRole::Overlay, 51, over)] {
            let clear = if role == EyeRole::Game { bevy::camera::ClearColorConfig::Default } else { bevy::camera::ClearColorConfig::None };
            let mut c = commands.spawn((
                Camera3d::default(),
                Camera { order, clear_color: clear, ..default() },
                bevy::camera::RenderTarget::Image(hnd.clone().into()),
                src.2.clone(),
                Msaa::Sample4,
                bevy::core_pipeline::tonemapping::Tonemapping::None,
                src.3.clone(),
                *src.1,
                EyeShotCam(role),
                scooby_recomp::vr::hud_layer::HudRouteExcluded,
            ));
            if let Some(f) = src.4 {
                c.insert(f.clone());
            }
            if role == EyeRole::Overlay && scooby_recomp::engine::gfx::bevy_adapter::display_space() {
                c.insert(game_fx::DisplayDecode::default());
            }
        }
        st.1 = Some(hnd);
        return;
    }
    for (sc, mut t, mut p) in &mut shot_cams {
        let src = if sc.0 == EyeRole::Game { game } else { over };
        *t = *src.1;
        *p = src.2.clone();
    }
    if stats.xr_frames < at {
        return;
    }
    let path = shot_path(&path, at, ats.len());
    st.2 += 1;
    eprintln!("game: VR left-eye screenshot -> {} (OpenXR frame {})", path.display(), stats.xr_frames);
    commands.spawn(Screenshot::image(st.1.clone().unwrap())).observe(save_to_disk(path));
}

/// `SCOOBY_VR_*_SHOT_AT`: comma-separated OpenXR frames (default 300), ascending.
fn shot_frames(var: &str) -> Vec<u64> {
    let mut v: Vec<u64> = std::env::var(var).ok().map(|s| s.split(',').filter_map(|x| x.trim().parse().ok()).collect()).unwrap_or_default();
    if v.is_empty() {
        v.push(300);
    }
    v.sort_unstable();
    v
}

/// one frame: the path as given; several: `<stem>_f<frame>.<ext>`
fn shot_path(path: &std::ffi::OsStr, at: u64, n: usize) -> std::path::PathBuf {
    let p = std::path::PathBuf::from(path);
    if n <= 1 {
        return p;
    }
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "shot".into());
    let ext = p.extension().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "png".into());
    p.with_file_name(format!("{stem}_f{at}.{ext}"))
}

/// Test evidence: `SCOOBY_VR_HUD_SHOT=<file.png>` saves the HUD panel image once, at OpenXR frame
/// `SCOOBY_VR_HUD_SHOT_AT` (default 300).
fn hud_shot(mut commands: Commands, stats: Res<StereoStats>, target: Option<Res<HudTarget>>, mut done: Local<(bool, usize)>) {
    if done.0 {
        return;
    }
    let Some(path) = std::env::var_os("SCOOBY_VR_HUD_SHOT") else {
        done.0 = true;
        return;
    };
    let ats = shot_frames("SCOOBY_VR_HUD_SHOT_AT");
    let Some(&at) = ats.get(done.1) else {
        done.0 = true;
        return;
    };
    let Some(t) = target else { return };
    if stats.xr_frames < at {
        return;
    }
    done.1 += 1;
    let path = shot_path(&path, at, ats.len());
    eprintln!("game: VR HUD panel screenshot -> {} (OpenXR frame {})", path.display(), stats.xr_frames);
    commands.spawn(Screenshot::image(t.0.clone())).observe(save_to_disk(path));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_blocks_the_game_pad() {
        let base = PadState { connected: true, mode: 7, buttons: pad::CROSS, lx: 0, ly: 128, rx: 128, ry: 128, ..Default::default() };
        let mut vr = idle_pad();
        vr.buttons = pad::TRIANGLE;
        let p = game_pad(base, vr, false, false, false);
        assert_eq!(p.buttons & (pad::CROSS | pad::TRIANGLE), pad::CROSS | pad::TRIANGLE);
        let p = game_pad(base, vr, true, false, true);
        assert_eq!(p.buttons, idle_pad().buttons, "menu open: nothing reaches the game");
        assert_eq!((p.lx, p.ly), (128, 128));
        let p = game_pad(base, vr, false, true, true);
        assert_eq!(p.buttons, pad::START, "headset off: only the pause START");
    }

    #[test]
    fn frustum_covers_eyes_and_head_look() {
        let d = |x: f32| x.to_radians();
        let fov = [[d(-54.0), d(40.0), d(44.0), d(-50.0)], [d(-40.0), d(54.0), d(44.0), d(-50.0)]];
        // PS2 view window ~ 4:3 at 60 deg vertical
        let vw = [0.7698, 0.5774];
        let (h, v) = frustum_scales(&fov, 0.0, vw);
        assert!((h - d(54.0).tan() / vw[0]).abs() < 1e-4, "{h}");
        assert!((v - d(50.0).tan() / vw[1]).abs() < 1e-4, "{v}");
        let (h2, v2) = frustum_scales(&fov, d(30.0), vw);
        assert!(h2 > h && v2 > v);
        let (h3, _) = frustum_scales(&fov, d(80.0), vw);
        assert!(h3.is_finite() && h3 <= d(89.0).tan() / vw[0] + 1e-3);
    }
}
