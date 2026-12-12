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
use scooby_recomp::vr::hud_layer::{HUD_QUAD_RENDER_LAYER, HudHeadPose, HudLayerConfig, HudTarget, VrTheater, head_from_views};
use scooby_recomp::vr::input::{VrPad, merge_into, vr_input_system};
use scooby_recomp::vr::menu::{VrMenuCam, VrMenuEvent, VrMenuOpen, VrMenuSettings, VrMenuVisual, vr_menu_system};
use scooby_recomp::vr::openxr_backend::resources::OxrViews;
use scooby_recomp::vr::session;
use scooby_recomp::vr::stereo::{EyeRole, EyeStencilWanted, EyeView, StereoConfig, StereoStats, VrRigPose, VrStageRoot, VrViewAnchor, frustum_hscale_for, max_eye_htan};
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
            .init_resource::<VrInterp>()
            .add_systems(Update, interp.after(render_frame).after(eye_shot).before(camera_in))
            .add_systems(Update, (flat_mirror, restore_flat_window, stencil_wanted.after(render_frame), camera_report))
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

/// Pure (N100F move_ref = head): the game moves the character relative to ITS camera; the follow rig's view is the
/// head, so the left stick is turned from head-relative to game-camera-relative (yaws + = left, Bevy axes).
pub(crate) fn head_relative_stick(lx: u8, ly: u8, move_yaw: f32, cam_yaw: f32) -> (u8, u8) {
    let r = (lx as f32 - 128.0) / 127.0;
    let f = (128.0 - ly as f32) / 127.0;
    if r.abs() < 1e-3 && f.abs() < 1e-3 {
        return (lx, ly);
    }
    let world = Quat::from_rotation_y(move_yaw) * Vec3::new(r, 0.0, -f);
    let local = Quat::from_rotation_y(-cam_yaw) * world;
    let q = |v: f32| (v * 127.0 + 128.0).round().clamp(0.0, 255.0) as u8;
    (q(local.x), q(local.z))
}

fn apply_vr_pad(mut game: ResMut<Game>, vr: Res<VrPad>, open: Res<VrMenuOpen>, pause: Res<VrPause>, view: Res<ComfortView>, cam: Res<ComfortCameraIn>, scene: Res<VrSceneContext>) {
    FROZEN.store(pause.0.freeze, Ordering::Relaxed);
    if game.autoplay {
        return;
    }
    let mut p = game_pad(game.pad, vr.0, open.0, pause.0.block_input, pause.0.press_start);
    if session::active() && view.0.follow && scene.scene == SceneKind::Gameplay && !open.0 {
        // N100F pc_vr_rig_camera: movement follows the head; pc_vr_pad: the game's C-stick is the rig's (orbit/zoom)
        let cam_yaw = scooby_recomp::vr::comfort::yaw_of(cam.cam_rot);
        (p.lx, p.ly) = head_relative_stick(p.lx, p.ly, view.0.move_yaw, cam_yaw);
        p.rx = 128;
        p.ry = 128;
    }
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

/// Game camera (this frame, after render_frame; interpolated between logic passes in VR) + latched head pose ->
/// the comfort rig's input.
fn camera_in(game: Res<Game>, cam: Query<&Transform, With<GameCam>>, it: Res<VrInterp>, views: Option<Res<OxrViews>>, vr: Res<VrPad>, mut out: ResMut<ComfortCameraIn>) {
    let Some(raw) = cam.iter().next() else { return };
    // N100F pc_vr_rig_camera follows the player: the team leader (Scooby unless the level hands the lead over)
    let player = (game.loaded && game.movie.is_none() && scooby_recomp::engine::input::host::episode_level(&game.level)).then(|| crate::game_route::pos_of(&game, crate::leader(&game))).flatten().map(Vec3::from_array).filter(|p| p.is_finite());
    let t = it.cam_now.as_ref().unwrap_or(raw);
    let hmd = views.as_deref().and_then(head_from_views).map(|h| (h.position, h.rotation));
    let stick = |v: u8| (v as f32 - 128.0) / 127.0;
    let move_amount = Vec2::new(stick(vr.0.lx), stick(vr.0.ly)).length().min(1.0);
    *out = ComfortCameraIn { cam_pos: t.translation, cam_rot: t.rotation, hmd, move_amount, player };
}

/// Comfort rig output -> the eye rig (base x recenter).
fn rig_pose(
    view: Res<ComfortView>,
    rig: Res<ComfortRigState>,
    settings: Res<ComfortSettings>,
    mut pose: ResMut<VrRigPose>,
    target: Option<Res<crate::game_cams::Target>>,
    images: Res<Assets<Image>>,
    mut theater: ResMut<VrTheater>,
) {
    let (yaw, pos) = rig.0.recenter_pose();
    // N100F theater: needs the flat picture (no target in audio-only runs: stay in the world)
    let in_theater = session::active() && view.0.theater && target.is_some();
    let want = VrRigPose {
        active: session::active(),
        base: Transform { translation: view.0.base_pos, rotation: view.0.base_rot, scale: Vec3::ONE },
        recenter: if settings.software_recenter { VrRigPose::recenter_from(yaw, pos) } else { Transform::IDENTITY },
        head_position: settings.head_position,
        theater: in_theater,
    };
    if pose.active != want.active || pose.base != want.base || pose.recenter != want.recenter || pose.head_position != want.head_position || pose.theater != want.theater {
        *pose = want;
    }
    let source = target.map(|t| t.0.clone());
    let aspect = source.as_ref().and_then(|h| images.get(h)).map(|i| i.width() as f32 / i.height().max(1) as f32).unwrap_or(1280.0 / 896.0);
    // the room's forward in the tracking space is the recenter heading (software recenter), else raw -Z
    let room_yaw = if settings.software_recenter { yaw } else { 0.0 };
    let t = VrTheater { active: in_theater, source, aspect, room_yaw };
    if *theater != t {
        *theater = t;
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

/// N100F `cull_margin`: the head frustum is widened by this so nothing pops at the eye edges.
const CULL_MARGIN: f32 = 1.25;

/// Pure: RW camera matrix (right, up, at, pos) of a Bevy camera pose (inverse of `rw_camera_transform`).
pub(crate) fn ltm_of(pos: Vec3, rot: Quat) -> scooby_recomp::engine::camera::DTMatrix {
    let (x, y, z) = (rot * Vec3::X, rot * Vec3::Y, rot * Vec3::Z);
    scooby_recomp::engine::camera::DTMatrix { right: (-x).to_array(), up: y.to_array(), at: (-z).to_array(), pos: pos.to_array() }
}

fn vr_frustum(mut game: ResMut<Game>, stats: Res<StereoStats>, view: Res<ComfortView>, cam: Res<ComfortCameraIn>) {
    // N100F pc_vr_cull_override: on the follow rig the world is culled from the HEAD pose (the PS2 camera is
    // somewhere else entirely), with the widest eye tangents x cull_margin
    let head_cull = session::active() && stats.max_htan > 0.0 && view.0.follow && view.0.eye_pos.is_finite() && view.0.eye_rot.is_finite();
    let cull = head_cull.then(|| ltm_of(view.0.eye_pos, view.0.eye_rot));
    for c in game.rt.gfx.cameras.cameras.iter_mut().flatten() {
        if c.vr_cull != cull {
            c.vr_cull = cull;
        }
    }
    let (h, v) = if head_cull {
        let vw = game.rt.gfx.cameras.cameras.iter().flatten().next().map(|c| c.rw.view_window).unwrap_or([0.0, 0.0]);
        let (h, v) = frustum_scales(&stats.fov, 0.0, vw);
        (h * CULL_MARGIN, v * CULL_MARGIN)
    } else if session::active() && stats.max_htan > 0.0 {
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
/// In the theater the flat picture is drawn exactly as on the desktop (fades included), so the panel mode is off.
fn panel_flag(cfg: Res<HudLayerConfig>, theater: Res<VrTheater>) {
    VR_PANEL.store(cfg.enabled && !theater.active, Ordering::Relaxed);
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
    time: Res<Time>,
    view: Res<ComfortView>,
    mut blink: Local<(f32, f32)>,
    head: Res<HudHeadPose>,
    root: Query<Entity, With<VrStageRoot>>,
    mut quad: Query<(&mut Transform, &mut Visibility, &MeshMaterial3d<StandardMaterial>), With<VrFadeQuad>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut mats: ResMut<Assets<StandardMaterial>>,
) {
    let fade = *VR_FADE.lock().unwrap();
    // N100F cut(): full black at once, then back over the cut's duration (snap, mode change, warp, recenter)
    if let Some(b) = view.0.blink.filter(|b| *b > 0.0) {
        *blink = (b, b);
    } else {
        blink.0 = (blink.0 - time.delta_secs()).max(0.0);
    }
    let cut_a = if blink.1 > 0.0 { blink.0 / blink.1 } else { 0.0 };
    let fade = if cut_a > fade.map_or(0.0, |c| c[3]) { Some([0.0, 0.0, 0.0, cut_a]) } else { fade };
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
    mut shot_cams: Query<(&EyeShotCam, &mut Transform, &mut Projection, &mut Camera), Without<EyeView>>,
    mut st: Local<(bool, Option<Handle<Image>>, usize)>,
    mut off_in: Local<u32>,
) {
    // VR smoothness: the capture's world camera is a third full scene pass: it renders only for the frames just
    // before a capture (it used to run every frame of a test run and skewed the pacing numbers). The overlay
    // capture camera stays on: the display-decode pass must keep its camera count.
    if *off_in > 0 {
        *off_in -= 1;
    }
    if *off_in == 1 {
        for (sc, _, _, mut c) in &mut shot_cams {
            if sc.0 == EyeRole::Game && c.is_active {
                c.is_active = false;
            }
        }
    }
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
                Camera { order, clear_color: clear, is_active: role != EyeRole::Game, ..default() },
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
    for (sc, mut t, mut p, mut c) in &mut shot_cams {
        let src = if sc.0 == EyeRole::Game { game } else { over };
        *t = *src.1;
        *p = src.2.clone();
        let on = sc.0 != EyeRole::Game || stats.xr_frames + 3 >= at;
        if c.is_active != on {
            c.is_active = on;
        }
    }
    if stats.xr_frames < at {
        return;
    }
    let path = shot_path(&path, at, ats.len());
    st.2 += 1;
    *off_in = 6;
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
    fn interp_lerps_and_detects_jumps() {
        let a = Transform::from_xyz(0.0, 0.0, 0.0);
        let b = Transform::from_xyz(1.0, 0.0, 0.0).with_rotation(Quat::from_rotation_y(0.4));
        let m = lerp_tf(&a, &b, 0.5);
        assert!((m.translation.x - 0.5).abs() < 1e-5);
        assert!((m.rotation.angle_between(Quat::from_rotation_y(0.2))).abs() < 1e-4);
        assert_eq!(lerp_tf(&a, &b, 1.0).translation, b.translation);
        assert_eq!(lerp_tf(&a, &b, 7.0).translation, b.translation, "alpha clamps");
        assert!(!is_jump(&a, &b, ENT_JUMP_UNITS, ENT_JUMP_RAD));
        assert!(is_jump(&a, &Transform::from_xyz(10.0, 0.0, 0.0), ENT_JUMP_UNITS, ENT_JUMP_RAD), "teleport");
        assert!(is_jump(&a, &a.with_rotation(Quat::from_rotation_y(2.0)), ENT_JUMP_UNITS, ENT_JUMP_RAD), "snap turn");
        assert!(is_jump(&a, &a.with_scale(Vec3::splat(3.0)), ENT_JUMP_UNITS, ENT_JUMP_RAD), "scale pop");
    }

    #[test]
    fn head_relative_movement_and_head_cull_matrix() {
        // head and game camera agree: unchanged
        assert_eq!(head_relative_stick(128, 0, 0.3, 0.3), (128, 0));
        // head turned 90 deg left of the game camera: stick forward = the camera's left
        let (lx, ly) = head_relative_stick(128, 1, std::f32::consts::FRAC_PI_2, 0.0);
        assert!(lx <= 2 && (ly as i32 - 128).abs() <= 1, "{lx} {ly}");
        assert_eq!(head_relative_stick(128, 128, 1.0, 0.0), (128, 128));
        // ltm_of inverts rw_camera_transform
        let rot = Quat::from_euler(EulerRot::YXZ, 0.7, -0.2, 0.0);
        let m = ltm_of(Vec3::new(1.0, 2.0, 3.0), rot);
        let t = scooby_recomp::engine::gfx::bevy_adapter::rw_camera_transform(&m);
        assert!(t.translation.distance(Vec3::new(1.0, 2.0, 3.0)) < 1e-5 && t.rotation.angle_between(rot) < 1e-4);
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

// ------------------------------------------------------------------------------------------------------------
// VR smoothness (vr/smoothness-fidelity): Night of 100 Frights renders every headset frame with the fresh pose and
// never lets the game's own cadence show. Mystery Mayhem's logic + draw list run once per 2 vsyncs (30 Hz, like the
// PS2), so at 72/90/120 Hz the camera and actors stood still for 2-4 headset frames, then jumped: "jumpy".

/// Desktop mirror window size in VR (game.rs uses the same value).
#[allow(dead_code)]
pub(crate) const MIRROR_RES: (u32, u32) = (1440, 1080);
/// A draw-list object moving more than this (game units) or turning more than [`ENT_JUMP_RAD`] in one logic pass
/// teleported: show the new pose at once instead of sliding there.
pub(crate) const ENT_JUMP_UNITS: f32 = 3.0;
pub(crate) const ENT_JUMP_RAD: f32 = 1.2;

/// Interpolation state: the game camera and every moving draw-list entity between the last two logic passes.
#[derive(Resource, Default)]
pub(crate) struct VrInterp {
    seq: u64,
    cam: Option<(Transform, Transform)>,
    /// the interpolated game camera of this frame (None outside a VR session: camera_in uses the raw camera)
    pub(crate) cam_now: Option<Transform>,
    ents: HashMap<Entity, (Transform, Transform)>,
}

/// Pure: a by t (0..1) toward b (lerp position / scale, slerp rotation).
pub(crate) fn lerp_tf(a: &Transform, b: &Transform, t: f32) -> Transform {
    let t = t.clamp(0.0, 1.0);
    Transform { translation: a.translation.lerp(b.translation, t), rotation: a.rotation.slerp(b.rotation, t).normalize(), scale: a.scale.lerp(b.scale, t) }
}

/// Pure: a -> b is a cut / teleport (too far, too much turn or a scale pop), not motion to smooth.
pub(crate) fn is_jump(a: &Transform, b: &Transform, max_dist: f32, max_angle: f32) -> bool {
    let ang = a.rotation.angle_between(b.rotation);
    (b.translation - a.translation).length() > max_dist || !ang.is_finite() || ang > max_angle || (b.scale - a.scale).abs().max_element() > 0.5 * a.scale.abs().max_element().max(1e-3)
}

/// After render_frame: on a new logic pass shift (prev, curr) for the game camera and the draw-list entities;
/// every frame show prev -> curr at `Game::interp_alpha` (one logic pass behind, like any fixed-step
/// interpolation; the head pose itself is never delayed). Headless / scripted pacing has alpha 1 (= curr).
fn interp(game: Res<Game>, comfort: Res<ComfortSettings>, mut st: ResMut<VrInterp>, cam: Query<&Transform, (With<GameCam>, Without<DrawListEntity>)>, mut ents: Query<(Entity, &DrawListEntity, &mut Transform, &Visibility), Without<GameCam>>) {
    if !session::active() || std::env::var_os("SCOOBY_VR_NO_INTERP").is_some() {
        if st.cam.is_some() || !st.ents.is_empty() || st.cam_now.is_some() {
            *st = VrInterp { seq: game.render_seq, ..default() };
        }
        return;
    }
    let st = &mut *st;
    if game.render_seq != st.seq {
        st.seq = game.render_seq;
        if let Some(c) = cam.iter().next().copied() {
            let cut_ang = comfort.cut_angle_deg.to_radians();
            st.cam = Some(match st.cam {
                Some((_, last)) if !is_jump(&last, &c, comfort.cut_distance, cut_ang) => (last, c),
                _ => (c, c),
            });
        }
        let old = std::mem::take(&mut st.ents);
        for (e, d, t, vis) in &ents {
            if d.owner >= HUD_OWNER || *vis == Visibility::Hidden {
                continue;
            }
            let cur = *t;
            let prev = old.get(&e).map(|x| x.1).filter(|p| !is_jump(p, &cur, ENT_JUMP_UNITS, ENT_JUMP_RAD)).unwrap_or(cur);
            st.ents.insert(e, (prev, cur));
        }
    }
    let a = game.interp_alpha;
    for (e, (p, c)) in st.ents.iter() {
        if p == c {
            continue;
        }
        if let Ok((_, _, mut t, _)) = ents.get_mut(*e) {
            let v = lerp_tf(p, c, a);
            if *t != v {
                *t = v;
            }
        }
    }
    st.cam_now = st.cam.map(|(p, c)| lerp_tf(&p, &c, a));
}

/// While the headset session runs the flat game view (a second full scene render into the desktop window) is
/// off: the window keeps the last image. `SCOOBY_VR_MIRROR=1` keeps rendering it.
/// N100F theater: the flat view is the theater picture, so it renders while the theater is up; its own display
/// decode (order 3) stays off then (the eye overlay camera decodes the whole eye, theater screen included).
fn flat_mirror(
    theater: Res<VrTheater>,
    mut q: Query<&mut Camera, Or<(With<GameCam>, With<crate::game_cams::StencilCam>)>>,
    mut decode: Query<&mut Camera, (With<game_fx::DisplayDecode>, Without<EyeView>, Without<EyeShotCam>, Without<GameCam>, Without<crate::game_cams::StencilCam>)>,
) {
    static MIRROR: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let keep = *MIRROR.get_or_init(|| std::env::var("SCOOBY_VR_MIRROR").is_ok_and(|v| v == "1"));
    let on = keep || !session::active() || theater.active;
    for mut c in &mut q {
        if c.is_active != on {
            c.is_active = on;
        }
    }
    let dec = !(session::active() && theater.active);
    for mut c in &mut decode {
        if c.is_active != dec {
            c.is_active = dec;
        }
    }
}

/// VR never came up (no OpenXR instance after 5 s, or no session after 90 s): give the player the window from
/// settings.toml back (mode, size, vsync) instead of the small VR mirror.
fn restore_flat_window(time: Res<Time<Real>>, instance: Option<Res<scooby_recomp::vr::openxr_backend::resources::OxrInstance>>, mut done: Local<bool>, mut windows: Query<&mut Window>) {
    if *done || windows.is_empty() {
        return;
    }
    if session::active() {
        *done = true;
        return;
    }
    let t = time.elapsed_secs();
    if !((instance.is_none() && t > 5.0) || t > 90.0) {
        return;
    }
    *done = true;
    game_settings::VR_MIRROR.store(false, Ordering::Relaxed);
    let s = game_settings::get();
    eprintln!("game: VR did not start: restoring the {:?} window", s.graphics.window_mode);
    for mut w in &mut windows {
        w.mode = game_settings::window_mode(s.graphics.window_mode);
        w.present_mode = game_settings::present_mode(s.graphics.vsync);
        if let Some((x, y)) = s.graphics.resolution {
            w.resolution.set(x as f32, y as f32);
        }
    }
}

/// Frames the eye stencil cameras stay on after the last stencil-writing object (the mask gets cleared).
const STENCIL_TAIL_FRAMES: u32 = 3;

/// The eye stencil-mask cameras run only while a stencil-writing object (STENCIL_LAYER) is drawn, plus a short
/// tail. `SCOOBY_VR_STENCIL_ALWAYS=1` keeps them on.
fn stencil_wanted(theater: Res<VrTheater>, q: Query<(&RenderLayers, Option<&Visibility>), (With<Mesh3d>, Without<Camera>)>, mut want: ResMut<EyeStencilWanted>, mut idle: Local<u32>) {
    static ALWAYS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let always = *ALWAYS.get_or_init(|| std::env::var("SCOOBY_VR_STENCIL_ALWAYS").is_ok_and(|v| v == "1"));
    let layer = RenderLayers::layer(STENCIL_LAYER);
    let any = always || q.iter().any(|(l, v)| v != Some(&Visibility::Hidden) && l.intersects(&layer));
    *idle = if any { 0 } else { idle.saturating_add(1) };
    // theater: the eyes draw no world, so no eye stencil masks either
    let on = *idle <= STENCIL_TAIL_FRAMES && !theater.active;
    if want.0 != on {
        want.0 = on;
    }
}

/// Test evidence: `SCOOBY_VR_CAMS=<frame>` lists the active cameras once at that OpenXR frame (render-world cost).
fn camera_report(stats: Res<StereoStats>, cams: Query<(&Camera, Option<&RenderLayers>, Option<&Msaa>, Option<&EyeView>, Option<&Name>)>, mut done: Local<bool>) {
    if *done {
        return;
    }
    let Some(at) = std::env::var("SCOOBY_VR_CAMS").ok().and_then(|v| v.parse::<u64>().ok()) else {
        *done = true;
        return;
    };
    if stats.xr_frames < at {
        return;
    }
    *done = true;
    for (c, l, m, ev, n) in &cams {
        eprintln!(
            "game: VR camera order {} active {} layers {:?} msaa {:?} eye {:?} name {:?} size {:?}",
            c.order, c.is_active, l, m, ev.map(|e| (e.eye, e.role)), n.map(|n| n.as_str()), c.physical_target_size()
        );
    }
}
