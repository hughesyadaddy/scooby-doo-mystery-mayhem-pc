//! VR-A (feature `vr`): per-eye stereo rendering into the OpenXR swapchain.
//!
//! Per eye (OpenXR PRIMARY_STEREO, swapchain array layer = eye index):
//! - a game camera rendering straight into the eye's swapchain layer at full runtime resolution
//!   (Quest 3: [`EYE_SIZE`] 2900x3104) with 4x MSAA ([`EYE_MSAA`]), asymmetric per-eye FOV ([`EyeProjection`]),
//!   pose = anchor (the game camera, [`VrViewAnchor`]) x head-tracked eye pose x [`StereoConfig::world_scale`];
//! - a stencil-mask camera (destination-alpha mask of the flat path, `STENCIL_LAYER`) with the same view into its
//!   own per-eye mask image ([`EyeStencilTargets`]), so per-eye `stencil_read` / `occ_*` lookups line up.
//! - [`StereoStats`]: eye separation (IPD from the located views), per-eye FOV, the wide-FOV cull scale
//!   ([`frustum_hscale_for`]) and frame pacing (display period, missed frames) from `xrWaitFrame`.
//!
//! - a HUD overlay camera ([`EyeRole::Overlay`], Wave 2) drawing only the HUD panel / menu render layers on top of the
//!   eye image with its own depth (so world geometry never hides the panel, like an `XrCompositionLayerQuad`); the
//!   game binary puts its display-space decode pass on it.
//! - [`VrRigPose`] (Wave 2): when the comfort rig drives the view, eye = rig base x recenter x eye pose, and the
//!   [`VrStageRoot`] entity (the HUD panel's parent, `HudStageRoot`) gets the same base x recenter, so the panel
//!   lives in the same tracking space as the eyes.
//!
//! Pacing: the eye cameras run once per OpenXR frame (`xrWaitFrame` paces the loop at the runtime rate, 72/90/120 Hz);
//! game logic keeps its own fixed 60 Hz step and is not tied to this rate.
use bevy::camera::{CameraProjection, ManualTextureViewHandle, RenderTarget, SubCameraView};
use bevy::camera::visibility::RenderLayers;
use bevy::core_pipeline::tonemapping::Tonemapping;
use bevy::math::Vec3A;
use bevy::prelude::*;
use bevy::render::render_resource::{TextureFormat, TextureUsages};
use bevy::render::texture::ManualTextureViews;
use bevy::transform::TransformSystems;
use bevy_mod_openxr::render::{XR_TEXTURE_INDEX, locate_views};
use bevy_mod_openxr::resources::{OxrCurrentSessionConfig, OxrFrameState, OxrViews};
use crate::vr::hud_layer::HudRouteExcluded;
use std::io::Write;

/// Meta Quest 3 recommended per-eye swapchain size at 1.0 render scale (SteamVR / Link).
pub const EYE_SIZE: (u32, u32) = (2900, 3104);
/// MSAA sample count of the eye game cameras.
pub const EYE_MSAA: u32 = 4;

/// Per-eye swapchain size asked of the runtime: [`EYE_SIZE`] x `SCOOBY_VR_EYE_SCALE` (0.5..1.5, default 1.0; test /
/// tuning knob, the runtime may still pick its own size).
pub fn eye_size() -> (u32, u32) {
    let s = std::env::var("SCOOBY_VR_EYE_SCALE").ok().and_then(|v| v.parse::<f32>().ok()).filter(|v| v.is_finite()).unwrap_or(1.0).clamp(0.5, 1.5);
    (((EYE_SIZE.0 as f32 * s).round() as u32) & !1, ((EYE_SIZE.1 as f32 * s).round() as u32) & !1)
}

/// Eye camera MSAA: [`EYE_MSAA`] unless `SCOOBY_VR_MSAA` = 1 / 2 / 4 / 8 (test / tuning knob).
pub fn eye_msaa() -> Msaa {
    match std::env::var("SCOOBY_VR_MSAA").ok().and_then(|v| v.parse::<u32>().ok()).unwrap_or(EYE_MSAA) {
        1 | 0 => Msaa::Off,
        2 => Msaa::Sample2,
        // Adreno 740 (Quest 3) has no 8x MSAA: wgpu validation aborts the app (Run 3 crash)
        8 if !cfg!(target_os = "android") => Msaa::Sample8,
        _ => Msaa::Sample4,
    }
}
/// Render layer of the flat path's stencil-mask camera (game_cams::STENCIL_LAYER).
pub const STENCIL_LAYER: usize = 29;
/// Camera orders. The flat path uses -1 (stencil), 0 (game), 1..3 (overlay, HUD, decode), 10 (movie) and VR-B uses
/// 11 (menu); `hud_layer` re-targets cameras BY ORDER (1, 2, 10), so the eye cameras must never use those.
pub const ORDER_EYE_STENCIL: isize = -3;
pub const ORDER_EYE_GAME: isize = 20;
pub const ORDER_EYE_OVERLAY: isize = 30;

/// VR smoothness: false = no stencil-writing object is drawn, so the per-eye stencil-mask cameras (a third full
/// scene pass per eye in the render world) sleep. The game binary keeps them on for a few frames after the last
/// stencil object so the masks are cleared before they sleep.
#[derive(Resource, Clone, Copy, Debug)]
pub struct EyeStencilWanted(pub bool);

impl Default for EyeStencilWanted {
    fn default() -> Self {
        Self(true)
    }
}

/// Put this on the flat game camera (the `spawn_view` seam): the eyes follow its transform.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct VrViewAnchor;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EyeRole {
    Game,
    Stencil,
    /// HUD panel / menu layers only, drawn after `Game` into the same eye image with a fresh depth buffer
    Overlay,
}

/// Comfort-rig override of the view (Wave 2). `active` = eye = `base` x `recenter` x eye pose (eye translation in
/// metres times [`StereoConfig::world_scale`]); else the eyes follow the [`VrViewAnchor`] as before.
#[derive(Resource, Clone, Copy, Debug)]
pub struct VrRigPose {
    pub active: bool,
    /// rig base in the game world (game camera position, yaw-only rotation incl. the player's snap / smooth turn)
    pub base: Transform,
    /// recenter transform in the tracking space (metres): rotation by -recenter yaw, minus the recentred head position
    pub recenter: Transform,
    /// apply head translation (6DoF); false = only the eye offsets around the head centre
    pub head_position: bool,
    /// N100F theater (title, cutscenes, movies, loading): the eyes draw no world, only the overlay layers (the theater
    /// screen showing the game's flat picture) on black
    pub theater: bool,
}

impl Default for VrRigPose {
    fn default() -> Self {
        VrRigPose { active: false, base: Transform::IDENTITY, recenter: Transform::IDENTITY, head_position: true, theater: false }
    }
}

impl VrRigPose {
    /// The recenter transform for a recentred yaw (rad) and head position (metres).
    pub fn recenter_from(yaw: f32, pos: Vec3) -> Transform {
        let inv = Quat::from_rotation_y(-yaw);
        Transform { translation: -(inv * pos), rotation: inv, scale: Vec3::ONE }
    }
}

/// The tracking-space root in the game world (parent of the HUD panel mesh: carries `hud_layer::HudStageRoot`).
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct VrStageRoot;

/// One per-eye camera (eye 0 = left, 1 = right).
#[derive(Component, Clone, Copy, Debug)]
pub struct EyeView {
    pub eye: u32,
    pub role: EyeRole,
}

/// Per-eye destination-alpha masks (index = eye), the per-eye twin of the flat `StencilMask`.
#[derive(Resource, Clone, Debug)]
pub struct EyeStencilTargets(pub [Handle<Image>; 2]);

#[derive(Resource, Clone, Debug)]
pub struct StereoConfig {
    /// game units per metre of head motion (PS2 world units are not metres)
    pub world_scale: f32,
    pub near: f32,
    pub far: f32,
    /// layers the eye game cameras draw (the flat game camera's layer 0)
    pub game_layers: RenderLayers,
    pub stencil_layer: usize,
    /// also spawn the per-eye stencil cameras
    pub stencil: bool,
    /// layers of the per-eye overlay camera (HUD panel); empty = no overlay camera
    pub overlay_layers: Option<RenderLayers>,
}

impl Default for StereoConfig {
    fn default() -> Self {
        let world_scale = std::env::var("SCOOBY_VR_WORLD_SCALE").ok().and_then(|v| v.parse().ok()).unwrap_or(1.0);
        Self { world_scale, near: 0.1, far: 2000.0, game_layers: RenderLayers::layer(0), stencil_layer: STENCIL_LAYER, stencil: true, overlay_layers: Some(RenderLayers::layer(crate::vr::hud_layer::HUD_QUAD_RENDER_LAYER)) }
    }
}

#[derive(Resource, Clone, Debug, Default)]
pub struct StereoStats {
    pub xr_frames: u64,
    pub rendered_frames: u64,
    /// eye separation (m) of the last located views and its min / max over the run
    pub ipd_m: f32,
    pub ipd_min_m: f32,
    pub ipd_max_m: f32,
    /// per eye: angle_left, angle_right, angle_up, angle_down (rad)
    pub fov: [[f32; 4]; 2],
    /// largest horizontal |tan| of either eye (feeds the wide-FOV cull scale)
    pub max_htan: f32,
    pub display_period_ns: i64,
    pub missed: u64,
    pub max_dt_ns: i64,
    last_display_ns: i64,
}

/// Asymmetric per-eye projection (reverse-Z, infinite far like Bevy's perspective; `far` only for culling).
#[derive(Debug, Clone)]
pub struct EyeProjection {
    pub fov: [f32; 4],
    pub near: f32,
    pub far: f32,
}

impl Default for EyeProjection {
    fn default() -> Self {
        let a = 45f32.to_radians();
        Self { fov: [-a, a, a, -a], near: 0.1, far: 2000.0 }
    }
}

/// Clip-from-view of an OpenXR FOV (angle_left < 0 < angle_right, angle_down < 0 < angle_up), Bevy reverse-Z infinite.
pub fn eye_clip_from_view(near: f32, l: f32, r: f32, u: f32, d: f32) -> Mat4 {
    let (tl, tr, tu, td) = (l.tan(), r.tan(), u.tan(), d.tan());
    let (w, h) = (tr - tl, tu - td);
    Mat4::from_cols(
        Vec4::new(2.0 / w, 0.0, 0.0, 0.0),
        Vec4::new(0.0, 2.0 / h, 0.0, 0.0),
        Vec4::new((tr + tl) / w, (tu + td) / h, 0.0, -1.0),
        Vec4::new(0.0, 0.0, near, 0.0),
    )
}

impl CameraProjection for EyeProjection {
    fn update(&mut self, _width: f32, _height: f32) {}

    fn far(&self) -> f32 {
        self.far
    }

    fn get_frustum_corners(&self, z_near: f32, z_far: f32) -> [Vec3A; 8] {
        let [l, r, u, d] = self.fov;
        let (tl, tr, tu, td) = (l.tan(), r.tan(), u.tan(), d.tan());
        // same order as Bevy's PerspectiveProjection: bottom-right, top-right, top-left, bottom-left (near, then far)
        let c = |z: f32| [Vec3A::new(tr * z, td * z, -z), Vec3A::new(tr * z, tu * z, -z), Vec3A::new(tl * z, tu * z, -z), Vec3A::new(tl * z, td * z, -z)];
        let (n, f) = (c(z_near), c(z_far));
        [n[0], n[1], n[2], n[3], f[0], f[1], f[2], f[3]]
    }

    fn get_clip_from_view(&self) -> Mat4 {
        let [l, r, u, d] = self.fov;
        eye_clip_from_view(self.near, l, r, u, d)
    }

    fn get_clip_from_view_for_sub(&self, _sub_view: &SubCameraView) -> Mat4 {
        self.get_clip_from_view()
    }
}

/// Wide-FOV culling: the `engine::camera::FRUSTUM_HSCALE` that covers a horizontal |tan| of `eye_htan`
/// (largest of both eyes, plus head yaw margin) for a game camera whose view window half-width is `view_window_x`
/// (tan of its horizontal half angle). Never below 1 (the flat 1:1 PS2 frustum).
pub fn frustum_hscale_for(eye_htan: f32, view_window_x: f32) -> f32 {
    if !(view_window_x > 0.0) || !eye_htan.is_finite() {
        return 1.0;
    }
    (eye_htan / view_window_x).max(1.0)
}

/// Largest horizontal |tan| of the eye FOVs widened by `yaw_margin` rad (head turns inside one game frame).
pub fn max_eye_htan(fov: &[[f32; 4]; 2], yaw_margin: f32) -> f32 {
    let a = fov.iter().flat_map(|f| [f[0].abs(), f[1].abs()]).fold(0.0f32, f32::max);
    (a + yaw_margin).min(89f32.to_radians()).tan()
}

pub struct StereoPlugin;

impl Plugin for StereoPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<StereoConfig>()
            .init_resource::<StereoStats>()
            .init_resource::<VrRigPose>()
            .init_resource::<EyeStencilWanted>()
            .add_systems(Startup, spawn_stage_root)
            .add_systems(PreUpdate, (spawn_eye_cameras, despawn_eye_cameras))
            .add_systems(PostUpdate, update_eye_cameras.after(locate_views).before(TransformSystems::Propagate))
            .add_systems(Last, write_stats);
    }
}

fn spawn_stage_root(mut commands: Commands) {
    commands.spawn((Transform::default(), Visibility::default(), VrStageRoot, crate::vr::hud_layer::HudStageRoot, Name::new("vr stage root")));
}

fn spawn_eye_cameras(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    cfg: Res<StereoConfig>,
    session: Option<Res<OxrCurrentSessionConfig>>,
    eyes: Query<(), With<EyeView>>,
) {
    let Some(session) = session else { return };
    if !eyes.is_empty() {
        return;
    }
    let res = session.resolution;
    let msaa = eye_msaa();
    info!("vr: eye swapchain {}x{} {:?}, MSAA x{}, world scale {}", res.x, res.y, session.format, msaa.samples(), cfg.world_scale);
    let mut masks = Vec::new();
    for eye in 0..2u32 {
        commands.spawn((
            Camera3d::default(),
            Camera { order: ORDER_EYE_GAME + eye as isize, ..default() },
            RenderTarget::TextureView(ManualTextureViewHandle(XR_TEXTURE_INDEX + eye)),
            Projection::custom(EyeProjection { near: cfg.near, far: cfg.far, ..default() }),
            msaa,
            Tonemapping::None,
            cfg.game_layers.clone(),
            Transform::default(),
            EyeView { eye, role: EyeRole::Game },
            HudRouteExcluded,
            Name::new(if eye == 0 { "vr eye L" } else { "vr eye R" }),
        ));
        if let Some(layers) = &cfg.overlay_layers {
            commands.spawn((
                Camera3d::default(),
                Camera { order: ORDER_EYE_OVERLAY + eye as isize, clear_color: ClearColorConfig::None, ..default() },
                RenderTarget::TextureView(ManualTextureViewHandle(XR_TEXTURE_INDEX + eye)),
                Projection::custom(EyeProjection { near: cfg.near, far: cfg.far, ..default() }),
                msaa,
                Tonemapping::None,
                layers.clone(),
                Transform::default(),
                EyeView { eye, role: EyeRole::Overlay },
                HudRouteExcluded,
                Name::new(if eye == 0 { "vr overlay L" } else { "vr overlay R" }),
            ));
        }
        if cfg.stencil {
            let mut mask = Image::new_target_texture(res.x, res.y, TextureFormat::Rgba8Unorm, None);
            mask.texture_descriptor.usage |= TextureUsages::TEXTURE_BINDING;
            let mask = images.add(mask);
            commands.spawn((
                Camera3d::default(),
                Camera { order: ORDER_EYE_STENCIL + eye as isize, clear_color: ClearColorConfig::Custom(Color::NONE), ..default() },
                RenderTarget::Image(mask.clone().into()),
                Projection::custom(EyeProjection { near: cfg.near, far: cfg.far, ..default() }),
                Msaa::Off,
                Tonemapping::None,
                RenderLayers::layer(cfg.stencil_layer),
                Transform::default(),
                EyeView { eye, role: EyeRole::Stencil },
                HudRouteExcluded,
            ));
            masks.push(mask);
        }
    }
    if let [l, r] = &masks[..] {
        commands.insert_resource(EyeStencilTargets([l.clone(), r.clone()]));
    }
}

fn despawn_eye_cameras(
    mut commands: Commands,
    session: Option<Res<OxrCurrentSessionConfig>>,
    eyes: Query<Entity, With<EyeView>>,
    views: Option<ResMut<ManualTextureViews>>,
) {
    if session.is_some() || eyes.is_empty() {
        return;
    }
    for e in &eyes {
        commands.entity(e).despawn();
    }
    if let Some(mut v) = views {
        for eye in 0..2 {
            v.remove(&ManualTextureViewHandle(XR_TEXTURE_INDEX + eye));
        }
    }
    commands.remove_resource::<EyeStencilTargets>();
    info!("vr: eye cameras removed (session gone)");
}

#[allow(clippy::too_many_arguments)]
fn update_eye_cameras(
    cfg: Res<StereoConfig>,
    views: Res<OxrViews>,
    frame: Option<Res<OxrFrameState>>,
    rig: Res<VrRigPose>,
    anchor: Query<&Transform, (With<VrViewAnchor>, Without<EyeView>, Without<VrStageRoot>)>,
    mut root: Query<&mut Transform, (With<VrStageRoot>, Without<EyeView>, Without<VrViewAnchor>)>,
    mut eyes: Query<(&EyeView, &mut Camera, &mut Transform, &mut Projection), (Without<VrViewAnchor>, Without<VrStageRoot>)>,
    mut stats: ResMut<StereoStats>,
    stencil_wanted: Res<EyeStencilWanted>,
) {
    let Some(frame) = frame else { return };
    let render = frame.should_render;
    // tracking space -> game world: the comfort rig (base x recenter) or the anchor (Wave 0 behaviour)
    let (base, recenter) = if rig.active { (rig.base, rig.recenter) } else { (anchor.iter().next().copied().unwrap_or_default(), Transform::IDENTITY) };
    let ws = cfg.world_scale;
    for mut t in &mut root {
        // world = base x (scale ws) x recenter: tracking-space metres become game units like the eye offsets
        let r = Transform { translation: recenter.translation * ws, rotation: recenter.rotation, scale: Vec3::splat(ws) };
        let want = base * r;
        if *t != want {
            *t = want;
        }
    }
    if frame.is_changed() {
        stats.xr_frames += 1;
        stats.rendered_frames += render as u64;
        let t = frame.predicted_display_time.as_nanos();
        let p = frame.predicted_display_period.as_nanos();
        stats.display_period_ns = p;
        if stats.last_display_ns != 0 && p > 0 {
            let dt = t - stats.last_display_ns;
            stats.max_dt_ns = stats.max_dt_ns.max(dt);
            if dt * 2 > p * 3 {
                stats.missed += 1;
            }
        }
        stats.last_display_ns = t;
    }
    if views.len() < 2 {
        return;
    }
    let raw = |i: usize| Vec3::new(views[i].pose.position.x, views[i].pose.position.y, views[i].pose.position.z);
    let centre = (raw(0) + raw(1)) * 0.5;
    // recentred eye position (metres): without head translation only the offset around the head centre is kept
    let pos = |i: usize| {
        let p = recenter.rotation * raw(i) + recenter.translation;
        if rig.active && !rig.head_position { p - (recenter.rotation * centre + recenter.translation) } else { p }
    };
    let ipd = raw(0).distance(raw(1));
    stats.ipd_m = ipd;
    stats.ipd_min_m = if stats.ipd_min_m == 0.0 { ipd } else { stats.ipd_min_m.min(ipd) };
    stats.ipd_max_m = stats.ipd_max_m.max(ipd);
    for i in 0..2 {
        let f = &views[i].fov;
        stats.fov[i] = [f.angle_left, f.angle_right, f.angle_up, f.angle_down];
    }
    stats.max_htan = max_eye_htan(&stats.fov, 0.0);
    for (ev, mut cam, mut tf, mut proj) in &mut eyes {
        let i = ev.eye as usize;
        let theater = rig.active && rig.theater;
        let on = render && (ev.role != EyeRole::Stencil || stencil_wanted.0) && !(theater && ev.role != EyeRole::Overlay);
        if cam.is_active != on {
            cam.is_active = on;
        }
        if ev.role == EyeRole::Overlay {
            // theater: the overlay camera is the first pass of the eye, so it clears to black (N100F's dark room)
            let black = matches!(cam.clear_color, bevy::camera::ClearColorConfig::Custom(_));
            if black != theater {
                cam.clear_color = if theater { bevy::camera::ClearColorConfig::Custom(Color::BLACK) } else { bevy::camera::ClearColorConfig::None };
            }
        }
        let o = &views[i].pose.orientation;
        let eye = Transform { translation: pos(i) * ws, rotation: (recenter.rotation * Quat::from_xyzw(o.x, o.y, o.z, o.w)).normalize(), scale: Vec3::ONE };
        *tf = base * eye;
        if let Projection::Custom(c) = &mut *proj {
            if let Some(p) = c.get_mut::<EyeProjection>() {
                p.fov = stats.fov[i];
                p.near = cfg.near;
                p.far = cfg.far;
            }
        }
    }
}

/// `SCOOBY_VR_STATS=<file.csv>`: one row per OpenXR frame; a summary line on stderr at exit.
fn write_stats(stats: Res<StereoStats>, mut out: Local<Option<std::io::BufWriter<std::fs::File>>>, mut init: Local<bool>, mut last: Local<u64>, exit: MessageReader<AppExit>) {
    if !*init {
        *init = true;
        if let Some(p) = std::env::var_os("SCOOBY_VR_STATS") {
            match std::fs::File::create(&p) {
                Ok(f) => {
                    let mut w = std::io::BufWriter::new(f);
                    let _ = writeln!(w, "xr_frame,rendered,ipd_mm,fov_l_l,fov_l_r,fov_r_l,fov_r_r,fov_u,fov_d,max_htan,period_ms,missed");
                    *out = Some(w);
                }
                Err(e) => warn!("vr: SCOOBY_VR_STATS {:?}: {e}", p),
            }
        }
    }
    if stats.xr_frames != *last {
        *last = stats.xr_frames;
        if let Some(w) = out.as_mut() {
            let f = &stats.fov;
            let _ = writeln!(w, "{},{},{:.3},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.3},{}", stats.xr_frames, stats.rendered_frames, stats.ipd_m * 1000.0, f[0][0], f[0][1], f[1][0], f[1][1], f[0][2], f[0][3], stats.max_htan, stats.display_period_ns as f64 / 1e6, stats.missed);
        }
    }
    *LAST_STATS.lock().unwrap_or_else(|e| e.into_inner()) = Some(stats.clone());
    if !exit.is_empty() || stats.xr_frames % 90 == 0 {
        if let Some(w) = out.as_mut() {
            let _ = w.flush();
        }
    }
}

static LAST_STATS: std::sync::Mutex<Option<StereoStats>> = std::sync::Mutex::new(None);

/// The last frame's [`StereoStats`] (readable after `App::run` returned, when the world is gone).
pub fn last_stats() -> Option<StereoStats> {
    LAST_STATS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// One-line run summary (the mock-run gate parses `vr-stereo:` lines).
pub fn summary(s: &StereoStats) -> String {
    format!(
        "vr-stereo: frames {} rendered {} eye_separation_mm {:.2} (min {:.2} max {:.2}) fov_deg L[{:.1},{:.1}] R[{:.1},{:.1}] max_htan {:.3} period_ms {:.3} missed {} max_dt_ms {:.3}",
        s.xr_frames,
        s.rendered_frames,
        s.ipd_m * 1000.0,
        s.ipd_min_m * 1000.0,
        s.ipd_max_m * 1000.0,
        s.fov[0][0].to_degrees(),
        s.fov[0][1].to_degrees(),
        s.fov[1][0].to_degrees(),
        s.fov[1][1].to_degrees(),
        s.max_htan,
        s.display_period_ns as f64 / 1e6,
        s.missed,
        s.max_dt_ns as f64 / 1e6
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symmetric_projection_matches_bevy() {
        let a = 45f32.to_radians();
        let m = eye_clip_from_view(0.1, -a, a, a, -a);
        let b = PerspectiveProjection { fov: 90f32.to_radians(), aspect_ratio: 1.0, near: 0.1, ..default() }.get_clip_from_view();
        assert!(m.abs_diff_eq(b, 1e-5), "{m:?} vs {b:?}");
    }

    #[test]
    fn asymmetric_projection_maps_edges() {
        let (l, r, u, d) = (-0.9f32, 0.7f32, 0.8f32, -0.85f32);
        let m = eye_clip_from_view(0.1, l, r, u, d);
        let edge = |x: f32, y: f32| {
            let c = m * Vec4::new(x, y, -1.0, 1.0);
            Vec2::new(c.x / c.w, c.y / c.w)
        };
        assert!((edge(l.tan(), 0.0).x + 1.0).abs() < 1e-5);
        assert!((edge(r.tan(), 0.0).x - 1.0).abs() < 1e-5);
        assert!((edge(0.0, u.tan()).y - 1.0).abs() < 1e-5);
        assert!((edge(0.0, d.tan()).y + 1.0).abs() < 1e-5);
    }

    #[test]
    fn hscale_from_quest3_fov() {
        // Quest 3 eye FOV ~ -52/+47 deg horizontal; PS2 game camera ~ 4:3 at 60 deg vertical -> half-width tan 0.77
        let fov = [[-52f32.to_radians(), 47f32.to_radians(), 48f32.to_radians(), -54f32.to_radians()], [-47f32.to_radians(), 52f32.to_radians(), 48f32.to_radians(), -54f32.to_radians()]];
        let t = max_eye_htan(&fov, 0.0);
        assert!((t - 52f32.to_radians().tan()).abs() < 1e-5);
        let s = frustum_hscale_for(t, 0.7698);
        assert!(s > 1.6 && s < 1.7, "{s}");
        assert_eq!(frustum_hscale_for(0.5, 0.77), 1.0);
        assert_eq!(frustum_hscale_for(f32::NAN, 0.77), 1.0);
        assert!(max_eye_htan(&fov, 1.0).is_finite());
    }
}
