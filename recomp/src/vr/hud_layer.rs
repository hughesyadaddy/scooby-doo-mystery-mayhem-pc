//! VR-B: the PS2 4:3 HUD / sprite overlay / FMV picture as a crisp offscreen image shown on a lazy-follow
//! quad in front of the player (feature `vr`). Owner: VR-B (see SHARDS.toml).
//!
//! Layout matches Night of 100 Frights VR: the panel sits [`HUD_DISTANCE_M`] (1.8 m) in front of the head and
//! spans [`HUD_WIDTH_DEG`] (34 deg) horizontally at the PS2 4:3 aspect, so it is
//! `2 * 1.8 * tan(17 deg)` = 1.1006 m wide and 0.8255 m tall.
//!
//! What this module does while [`HudLayerConfig::enabled`] is set (the run-time VR switch):
//! - **Camera routing** ([`route_hud_cameras`]): the cameras the game spawns for the screen-space passes are
//!   found by their `Camera::order` (the bin's marker components are private to `game.rs`):
//!   order 1 = EFSpriteMgr 4:3 ortho overlay (layer 1), order 2 = EFHud3DWindow HUD camera (layer 2),
//!   order 10 = FMV movie camera (layer 7). They are re-targeted to one offscreen `Image`
//!   ([`HudTarget`], 1280x960 Rgba8UnormSrgb by default), with no viewport (the whole 4:3 image), the overlay
//!   projection back at the PS2 640-unit width (Hor+ widening off), one shared MSAA setting, and the order-1
//!   pass clearing to transparent so the panel composites over the scene. Order 10 keeps its opaque black clear
//!   (FMVs fill the panel). The original target / clear / viewport / MSAA are restored when VR is switched off.
//! - **Lazy follow** ([`LazyFollow`]): the panel keeps its yaw / pitch until the head leaves a deadzone, then
//!   eases back to the view centre and stops once it is within [`HudLayerConfig::settle_deg`]. Head-locked and
//!   world-locked modes and an explicit recenter ([`HudRecenter`]) are supported.
//! - **Presentation**: [`HudQuadLayer`] holds the panel pose (in the OpenXR primary reference space, the same
//!   space as `OxrViews`), its size in metres and the image handle: everything an `XrCompositionLayerQuad`
//!   needs. `bevy_mod_openxr` 0.6 only ships projection / passthrough `LayerProvider`s (no quad layer and no
//!   second swapchain), so until the session shard (VR-A) adds a quad swapchain, the panel is also drawn as an
//!   unlit alpha-blended mesh ([`HudQuadMesh`], render layer [`HUD_QUAD_RENDER_LAYER`]) parented to the entity
//!   marked [`HudStageRoot`] (the XR tracking root): the eye cameras only need that render layer.
//!
//! Head pose source, first match wins: an entity marked [`HudHeadSource`] (its local `Transform` = head pose in
//! reference space), else the mean of the `OxrViews` eye poses, else the last pose.
use crate::vr::openxr_backend::resources::OxrViews;
use bevy::camera::visibility::RenderLayers;
use bevy::camera::{ClearColorConfig, RenderTarget, ScalingMode, Viewport};
use bevy::image::{Image, ImageSampler};
use bevy::prelude::*;
use bevy::render::render_resource::{TextureFormat, TextureUsages};

/// Panel distance from the head (Night of 100 Frights VR).
pub const HUD_DISTANCE_M: f32 = 1.8;
/// Panel horizontal angular width (Night of 100 Frights VR).
pub const HUD_WIDTH_DEG: f32 = 34.0;
/// PS2 display aspect of the panel.
pub const HUD_ASPECT: f32 = 4.0 / 3.0;
/// Default offscreen resolution (4:3; ~37.6 px/deg over 34 deg, ~1.5x the Quest 3 centre density: 2x the PS2
/// 640-wide HUD, crisp text, and not so dense that the mesh fallback (no mipmaps) shimmers).
/// Quest 3 standalone: 1024x768 (~30 px/deg, nearer the display's ~25 px/deg centre density: less minification
/// shimmer on the mip-less panel, less fill on the mobile GPU).
pub const HUD_DEFAULT_RES: UVec2 = if cfg!(target_os = "android") { UVec2::new(1024, 768) } else { UVec2::new(1280, 960) };
/// N100F theater screen: `theater_degrees` 40 wide at `theater_distance` 3.5 m, re-placed when the head walks more
/// than 0.75 m away from where it was placed.
pub const THEATER_DISTANCE_M: f32 = 3.5;
pub const THEATER_WIDTH_DEG: f32 = 40.0;
pub const THEATER_REPLACE_M: f32 = 0.75;
/// Render layer of the theater screen (drawn by the eye overlay cameras, like the panel).
pub const THEATER_RENDER_LAYER: usize = HUD_QUAD_RENDER_LAYER;
/// PS2 screen units of the EFSpriteMgr overlay camera (game_cams `SCREEN`).
pub const PS2_SCREEN: (f32, f32) = (640.0, 448.0);
/// Camera orders that belong on the HUD panel: sprite overlay, HUD 3D window, movie.
pub const HUD_CAMERA_ORDERS: [isize; 3] = [ORDER_OVERLAY, ORDER_HUD3D, ORDER_MOVIE];
/// EFSpriteMgr 4:3 ortho overlay camera (render layer 1).
pub const ORDER_OVERLAY: isize = 1;
/// EFHudMgr HUD 3D-window camera (render layer 2).
pub const ORDER_HUD3D: isize = 2;
/// FMV movie camera (render layer 7).
pub const ORDER_MOVIE: isize = 10;
/// Render layer of the fallback panel mesh: add it to the XR eye cameras (VR-A).
pub const HUD_QUAD_RENDER_LAYER: usize = 24;

/// Physical panel size in metres for a distance, horizontal angular width and aspect (w / h).
pub fn quad_size_m(distance_m: f32, width_deg: f32, aspect: f32) -> Vec2 {
    let w = 2.0 * distance_m * (width_deg.to_radians() * 0.5).tan();
    Vec2::new(w, w / aspect)
}

/// How the panel follows the head.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HudFollowMode {
    /// Stays put until the head leaves the deadzone, then eases back in front (default, as in NO100F VR).
    #[default]
    LazyFollow,
    /// Always centred in the view (no roll).
    HeadLocked,
    /// Fixed in the play space; moves only on recenter.
    WorldLocked,
}

impl HudFollowMode {
    pub const ALL: [HudFollowMode; 3] = [HudFollowMode::LazyFollow, HudFollowMode::HeadLocked, HudFollowMode::WorldLocked];
    pub fn label(self) -> &'static str {
        match self {
            HudFollowMode::LazyFollow => "LAZY FOLLOW",
            HudFollowMode::HeadLocked => "HEAD LOCKED",
            HudFollowMode::WorldLocked => "WORLD LOCKED",
        }
    }
}

/// HUD panel settings (the in-VR menu edits `mode`; VR-A sets `enabled` from the run-time VR switch).
#[derive(Resource, Clone, Debug, PartialEq)]
pub struct HudLayerConfig {
    /// Route the HUD cameras to the panel. Off = the flat desktop path, untouched.
    pub enabled: bool,
    pub mode: HudFollowMode,
    pub distance_m: f32,
    pub width_deg: f32,
    /// Offscreen image size (kept 4:3).
    pub resolution: UVec2,
    /// MSAA samples of the routed cameras (they share one target, so they must agree): 1, 2, 4 or 8.
    pub msaa: u32,
    /// Head yaw offset from the panel centre that starts a follow.
    pub deadzone_yaw_deg: f32,
    /// Head pitch offset from the panel centre that starts a follow.
    pub deadzone_pitch_deg: f32,
    /// N100F lazy follow: constant chase speeds (deg/s) of yaw and pitch once a follow started.
    pub yaw_speed_deg_s: f32,
    pub pitch_speed_deg_s: f32,
    /// A yaw follow ends once the panel is within this (+ one frame's step) of the view centre (N100F 5 deg).
    pub settle_deg: f32,
    /// A pitch follow ends within this (+ one step) of its target (N100F 2 deg).
    pub settle_pitch_deg: f32,
    /// N100F `hud_pitch`: the panel sits this far below the gaze (deg, negative = down) and its pitch stays in
    /// [pitch_min_deg, pitch_max_deg] (`hud_pitch_follow`).
    pub pitch_offset_deg: f32,
    pub pitch_min_deg: f32,
    pub pitch_max_deg: f32,
    /// N100F `hud_height`: panel centre this far above (below if negative) eye height before the pitch lift (m).
    pub height_m: f32,
    /// Panel pitch is clamped to +-this (looking straight down does not flip the panel).
    pub max_pitch_deg: f32,
    /// Exponential rate at which the panel anchor tracks head translation (1/s); 0 = no positional follow.
    pub position_rate: f32,
}

impl Default for HudLayerConfig {
    fn default() -> Self {
        HudLayerConfig {
            enabled: crate::vr::VR_DEFAULT_ENABLED,
            mode: HudFollowMode::LazyFollow,
            distance_m: HUD_DISTANCE_M,
            width_deg: HUD_WIDTH_DEG,
            resolution: HUD_DEFAULT_RES,
            msaa: 4,
            // N100F frame_loop(): chase when > 20 deg off at 90 deg/s, stop within 5 deg; pitch target gaze - 6 deg in
            // [-35, +10], chase when > 12 deg off at 60 deg/s, stop within 2 deg; position eases with tau 0.5 s
            deadzone_yaw_deg: 20.0,
            deadzone_pitch_deg: 12.0,
            yaw_speed_deg_s: 90.0,
            pitch_speed_deg_s: 60.0,
            settle_deg: 5.0,
            settle_pitch_deg: 2.0,
            pitch_offset_deg: -6.0,
            pitch_min_deg: -35.0,
            pitch_max_deg: 10.0,
            height_m: -0.1,
            max_pitch_deg: 60.0,
            position_rate: 2.0,
        }
    }
}

impl HudLayerConfig {
    pub fn quad_size(&self) -> Vec2 {
        quad_size_m(self.distance_m, self.width_deg, HUD_ASPECT)
    }
}

/// Head pose in the OpenXR primary reference space (Bevy axes: -Z forward, +Y up).
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct HudHeadPose {
    pub position: Vec3,
    pub rotation: Quat,
}

impl Default for HudHeadPose {
    fn default() -> Self {
        HudHeadPose { position: Vec3::new(0.0, 1.6, 0.0), rotation: Quat::IDENTITY }
    }
}

/// Marker: this entity's local `Transform` is the head pose in reference space (overrides `OxrViews`).
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct HudHeadSource;

/// Marker: the XR tracking root; the fallback panel mesh is parented to it.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct HudStageRoot;

/// Message: snap the panel in front of the head now (menu Recenter, VR-A/VR-C recenter).
#[derive(Message, Clone, Copy, Debug, Default)]
pub struct HudRecenter;

/// yaw (about +Y, 0 = looking down -Z, positive = turning left) and pitch (positive = up) of a rotation, radians.
pub fn yaw_pitch(rot: Quat) -> (f32, f32) {
    let f = rot * Vec3::NEG_Z;
    let yaw = (-f.x).atan2(-f.z);
    let pitch = f.y.clamp(-1.0, 1.0).asin();
    (yaw, pitch)
}

/// Shortest signed angle `to - from`, wrapped to [-pi, pi].
pub fn wrap_angle(a: f32) -> f32 {
    let mut a = (a + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
    if a <= -std::f32::consts::PI {
        a += std::f32::consts::TAU;
    }
    a
}

/// Lazy-follow state of the panel direction and anchor.
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct LazyFollow {
    pub yaw: f32,
    pub pitch: f32,
    /// Anchor (eye point the panel is placed around), eased towards the head position.
    pub anchor: Vec3,
    /// A yaw follow is in progress (started by leaving the deadzone, ends when settled).
    pub following: bool,
    /// A pitch follow is in progress (N100F follows yaw and pitch separately).
    pub pitch_following: bool,
    /// No head pose seen yet: the first update snaps.
    pub uninit: bool,
    /// Panel centre height offset (m) and distance used by [`Self::center`] (N100F hudH = hudY + dist * tan(pitch)).
    pub height: f32,
}

impl Default for LazyFollow {
    fn default() -> Self {
        LazyFollow { yaw: 0.0, pitch: 0.0, anchor: HudHeadPose::default().position, following: false, pitch_following: false, uninit: true, height: 0.0 }
    }
}

/// N100F pitch target of the panel: the gaze pitch plus the offset, clamped.
pub fn hud_pitch_target(head_pitch: f32, cfg: &HudLayerConfig) -> f32 {
    (head_pitch + cfg.pitch_offset_deg.to_radians()).clamp(cfg.pitch_min_deg.to_radians(), cfg.pitch_max_deg.to_radians())
}

impl LazyFollow {
    /// Snap in front of the head (recenter).
    pub fn recenter(&mut self, head: &HudHeadPose, cfg: &HudLayerConfig) {
        let (y, p) = yaw_pitch(head.rotation);
        let lim = cfg.max_pitch_deg.to_radians();
        self.yaw = y;
        self.pitch = if cfg.mode == HudFollowMode::HeadLocked { p.clamp(-lim, lim) } else { hud_pitch_target(p, cfg) };
        self.anchor = head.position;
        self.following = false;
        self.pitch_following = false;
        self.uninit = false;
        self.height = if cfg.mode == HudFollowMode::HeadLocked { 0.0 } else { cfg.height_m };
    }

    /// Advance one frame of `dt` seconds.
    pub fn update(&mut self, head: &HudHeadPose, cfg: &HudLayerConfig, dt: f32) {
        if self.uninit {
            self.recenter(head, cfg);
            return;
        }
        let lim = cfg.max_pitch_deg.to_radians();
        let (hy, hp) = yaw_pitch(head.rotation);
        let hp = hp.clamp(-lim, lim);
        match cfg.mode {
            HudFollowMode::HeadLocked => {
                self.yaw = hy;
                self.pitch = hp;
                self.anchor = head.position;
                self.following = false;
                self.height = 0.0;
                return;
            }
            HudFollowMode::WorldLocked => {
                self.following = false;
                return;
            }
            HudFollowMode::LazyFollow => {}
        }
        // N100F frame_loop() lazy follow: constant-speed chase, yaw and pitch separately
        self.height = cfg.height_m;
        let dt = dt.max(0.0);
        let dy = wrap_angle(hy - self.yaw);
        if !self.following && dy.abs() > cfg.deadzone_yaw_deg.to_radians() {
            self.following = true;
        }
        if self.following {
            let step = cfg.yaw_speed_deg_s.to_radians() * dt;
            if dy.abs() <= cfg.settle_deg.to_radians() + step {
                self.following = false;
            } else {
                self.yaw = wrap_angle(self.yaw + dy.signum() * step);
            }
        }
        let _ = hp;
        let target = hud_pitch_target(yaw_pitch(head.rotation).1, cfg);
        let dp = target - self.pitch;
        if !self.pitch_following && dp.abs() > cfg.deadzone_pitch_deg.to_radians() {
            self.pitch_following = true;
        }
        if self.pitch_following {
            let step = cfg.pitch_speed_deg_s.to_radians() * dt;
            if dp.abs() <= cfg.settle_pitch_deg.to_radians() + step {
                self.pitch_following = false;
            } else {
                self.pitch += dp.signum() * step;
            }
        }
        if cfg.position_rate > 0.0 {
            let k = 1.0 - (-cfg.position_rate * dt.max(0.0)).exp();
            self.anchor = self.anchor.lerp(head.position, k);
        }
    }

    /// Panel orientation: faces the anchor (the quad's +Z normal points back at the viewer), no roll.
    pub fn rotation(&self) -> Quat {
        Quat::from_euler(EulerRot::YXZ, self.yaw, self.pitch, 0.0)
    }

    /// Panel centre: `distance` metres out along the follow yaw, lifted by the height offset + distance * tan(pitch)
    /// (N100F hudH = hudY + dist * tan(pitch); head locked: straight along the gaze).
    pub fn center(&self, distance: f32) -> Vec3 {
        let flat = Quat::from_rotation_y(self.yaw) * Vec3::NEG_Z;
        self.anchor + flat * distance + Vec3::Y * (self.height + distance * self.pitch.tan())
    }
}

/// The offscreen HUD image the routed cameras draw into.
#[derive(Resource, Clone, Debug)]
pub struct HudTarget(pub Handle<Image>);

/// Everything a native `XrCompositionLayerQuad` needs (pose in the primary reference space).
#[derive(Resource, Clone, Debug, PartialEq)]
pub struct HudQuadLayer {
    pub visible: bool,
    pub position: Vec3,
    pub rotation: Quat,
    /// Width x height in metres.
    pub size_m: Vec2,
    /// Image extent in pixels (the sub-image rect).
    pub extent: UVec2,
}

impl Default for HudQuadLayer {
    fn default() -> Self {
        HudQuadLayer { visible: false, position: Vec3::ZERO, rotation: Quat::IDENTITY, size_m: quad_size_m(HUD_DISTANCE_M, HUD_WIDTH_DEG, HUD_ASPECT), extent: HUD_DEFAULT_RES }
    }
}

/// Marker of the fallback panel mesh entity.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct HudQuadMesh;

/// N100F theater (`update_mode` theater, `frame_loop` theater quad): title, cutscenes, movies and loading show the
/// game's whole flat picture (3D + HUD, the flat path's own target with every pass drawing into it as on the desktop)
/// on a big screen in the dark, placed in line with the room at the head's position and height. VR-A / the game
/// binary sets it every frame.
#[derive(Resource, Clone, Debug, Default, PartialEq)]
pub struct VrTheater {
    pub active: bool,
    /// the flat picture (game_cams Target)
    pub source: Option<Handle<Image>>,
    /// its width / height
    pub aspect: f32,
    /// room forward in the tracking space (yaw, + = left; the recenter heading)
    pub room_yaw: f32,
}

/// Theater screen placement state (tracking space, metres).
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq)]
pub struct TheaterPlacement {
    pub placed: bool,
    /// head position and room yaw at placement
    pub head: Vec3,
    pub yaw: f32,
    pub position: Vec3,
    pub rotation: Quat,
    pub size_m: Vec2,
}

impl TheaterPlacement {
    /// N100F: place on show, after a recenter (room yaw change) or once the head moved more than 0.75 m.
    pub fn update(&mut self, head: &HudHeadPose, room_yaw: f32, aspect: f32) -> bool {
        let moved = head.position.distance(self.head) > THEATER_REPLACE_M;
        let turned = wrap_angle(room_yaw - self.yaw).abs() > 1e-3;
        let size = quad_size_m(THEATER_DISTANCE_M, THEATER_WIDTH_DEG, if aspect > 0.1 { aspect } else { HUD_ASPECT });
        if self.placed && !moved && !turned && self.size_m == size {
            return false;
        }
        let rot = Quat::from_rotation_y(room_yaw);
        *self = TheaterPlacement { placed: true, head: head.position, yaw: room_yaw, position: head.position + rot * Vec3::NEG_Z * THEATER_DISTANCE_M, rotation: rot, size_m: size };
        true
    }
}

/// Marker of the theater screen mesh.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct TheaterQuadMesh;

/// Theater screen: an opaque unlit quad showing [`VrTheater::source`] while the theater is active.
pub fn sync_theater_quad(
    mut commands: Commands,
    theater: Res<VrTheater>,
    head: Res<HudHeadPose>,
    mut place: ResMut<TheaterPlacement>,
    root: Query<Entity, With<HudStageRoot>>,
    mut quad: Query<(Entity, &mut Transform, &mut Visibility, &MeshMaterial3d<StandardMaterial>, Option<&ChildOf>), With<TheaterQuadMesh>>,
    mut meshes: Option<ResMut<Assets<Mesh>>>,
    mut mats: Option<ResMut<Assets<StandardMaterial>>>,
    mut last_size: Local<Vec2>,
) {
    let show = theater.active && theater.source.is_some();
    if !show {
        place.placed = false;
        for (_, _, mut v, ..) in &mut quad {
            if *v != Visibility::Hidden {
                *v = Visibility::Hidden;
            }
        }
        return;
    }
    place.update(&head, theater.room_yaw, theater.aspect);
    let tf = Transform { translation: place.position, rotation: place.rotation, scale: Vec3::ONE };
    let src = theater.source.clone().unwrap();
    let root = root.iter().next();
    if let Some((e, mut t, mut v, m, parent)) = quad.iter_mut().next() {
        if *t != tf {
            *t = tf;
        }
        if *v != Visibility::Visible {
            *v = Visibility::Visible;
        }
        if let Some(r) = root {
            if parent.map(|p| p.parent()) != Some(r) {
                commands.entity(r).add_child(e);
            }
        }
        if *last_size != place.size_m {
            if let Some(ms) = meshes.as_deref_mut() {
                commands.entity(e).insert(Mesh3d(ms.add(Rectangle::new(place.size_m.x, place.size_m.y))));
            }
            *last_size = place.size_m;
        }
        if let Some(ma) = mats.as_deref_mut() {
            if ma.get(&m.0).is_some_and(|x| x.base_color_texture.as_ref() != Some(&src)) {
                if let Some(mut x) = ma.get_mut(&m.0) {
                    x.base_color_texture = Some(src);
                }
            }
        }
        return;
    }
    let (Some(meshes), Some(mats)) = (meshes.as_deref_mut(), mats.as_deref_mut()) else { return };
    let mesh = meshes.add(Rectangle::new(place.size_m.x, place.size_m.y));
    let mat = mats.add(StandardMaterial { base_color_texture: Some(src), unlit: true, alpha_mode: AlphaMode::Opaque, double_sided: true, cull_mode: None, fog_enabled: false, ..default() });
    let mut c = commands.spawn((TheaterQuadMesh, Mesh3d(mesh), MeshMaterial3d(mat), tf, Visibility::Visible, RenderLayers::layer(THEATER_RENDER_LAYER), Name::new("vr_theater_quad")));
    if let Some(r) = root {
        c.insert(ChildOf(r));
    }
    *last_size = place.size_m;
}

/// Opt-out: a camera with this marker is never routed even when its order matches.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct HudRouteExcluded;

/// A camera currently drawing into [`HudTarget`], with what to restore.
#[derive(Component, Clone, Debug)]
pub struct HudRouted {
    pub orig_target: RenderTarget,
    pub orig_clear: ClearColorConfig,
    pub orig_viewport: Option<Viewport>,
    pub orig_msaa: Option<Msaa>,
    pub orig_overlay_width: Option<f32>,
}

/// MSAA sample count -> Bevy `Msaa` (unknown counts = 4x, the port's default).
pub fn msaa_from_samples(n: u32) -> Msaa {
    match n {
        1 => Msaa::Off,
        2 => Msaa::Sample2,
        // Adreno 740 (Quest 3): no 8x MSAA (wgpu validation abort, Run 3 crash)
        8 if !cfg!(target_os = "android") => Msaa::Sample8,
        _ => Msaa::Sample4,
    }
}

/// The offscreen HUD image: 4:3, sRGB with alpha, cleared to transparent, linear filtering, copyable (screenshots
/// and a future quad swapchain copy).
pub fn make_hud_image(res: UVec2) -> Image {
    let w = res.x.max(4);
    let h = res.y.max(3);
    let mut img = Image::new_target_texture(w, h, TextureFormat::Rgba8UnormSrgb, None);
    img.texture_descriptor.usage |= TextureUsages::COPY_SRC | TextureUsages::TEXTURE_BINDING;
    img.sampler = ImageSampler::linear();
    img
}

/// Does this camera order belong on the panel?
pub fn is_hud_order(order: isize) -> bool {
    HUD_CAMERA_ORDERS.contains(&order)
}

/// Startup: create the offscreen image.
pub fn setup_hud_target(mut commands: Commands, mut images: ResMut<Assets<Image>>, cfg: Res<HudLayerConfig>, existing: Option<Res<HudTarget>>) {
    if existing.is_some() {
        return;
    }
    let h = images.add(make_hud_image(cfg.resolution));
    commands.insert_resource(HudTarget(h));
}

type RouteQuery<'w, 's> = Query<
    'w,
    's,
    (Entity, &'static mut Camera, &'static mut RenderTarget, Option<&'static mut Msaa>, Option<&'static mut Projection>, Option<&'static HudRouted>),
    Without<HudRouteExcluded>,
>;

/// Route (or restore) the HUD / overlay / movie cameras. Runs every frame in PostUpdate before the camera
/// update so it wins over `game_cams::apply_aspect`'s Hor+ viewports.
pub fn route_hud_cameras(mut commands: Commands, cfg: Res<HudLayerConfig>, target: Option<Res<HudTarget>>, theater: Option<Res<VrTheater>>, mut q: RouteQuery) {
    // theater: every pass goes back to the flat target (the theater screen shows the whole flat picture)
    let in_theater = theater.as_ref().is_some_and(|t| t.active && t.source.is_some());
    let active = cfg.enabled && target.is_some() && !in_theater;
    for (e, mut cam, mut rt, msaa, proj, routed) in &mut q {
        let order = cam.order;
        if active && is_hud_order(order) {
            let h = target.as_ref().unwrap().0.clone();
            if routed.is_none() {
                let orig_overlay_width = proj.as_deref().and_then(|p| match p {
                    Projection::Orthographic(o) => match o.scaling_mode {
                        ScalingMode::Fixed { width, .. } => Some(width),
                        _ => None,
                    },
                    _ => None,
                });
                commands.entity(e).insert(HudRouted {
                    orig_target: rt.clone(),
                    orig_clear: cam.clear_color,
                    orig_viewport: cam.viewport.clone(),
                    orig_msaa: msaa.as_deref().copied(),
                    orig_overlay_width,
                });
            }
            if rt.as_image() != Some(&h) {
                *rt = RenderTarget::Image(h.into());
            }
            if cam.viewport.is_some() {
                cam.viewport = None;
            }
            if order == ORDER_OVERLAY && !matches!(cam.clear_color, ClearColorConfig::Custom(c) if c == Color::NONE) {
                // first pass on the panel: clear to transparent so only HUD pixels cover the scene
                cam.clear_color = ClearColorConfig::Custom(Color::NONE);
            }
            let want = msaa_from_samples(cfg.msaa);
            match msaa {
                Some(mut m) if *m != want => *m = want,
                Some(_) => {}
                None => {
                    commands.entity(e).insert(want);
                }
            }
            if order == ORDER_OVERLAY {
                if let Some(mut p) = proj {
                    if let Projection::Orthographic(o) = &mut *p {
                        if let ScalingMode::Fixed { width, height } = o.scaling_mode {
                            if width != PS2_SCREEN.0 {
                                o.scaling_mode = ScalingMode::Fixed { width: PS2_SCREEN.0, height };
                            }
                        }
                    }
                }
            }
        } else if let Some(r) = routed {
            *rt = r.orig_target.clone();
            cam.clear_color = r.orig_clear;
            cam.viewport = r.orig_viewport.clone();
            match (msaa, r.orig_msaa) {
                (Some(mut m), Some(o)) => *m = o,
                (Some(_), None) => {
                    commands.entity(e).remove::<Msaa>();
                }
                _ => {}
            }
            if let (Some(mut p), Some(w)) = (proj, r.orig_overlay_width) {
                if let Projection::Orthographic(o) = &mut *p {
                    if let ScalingMode::Fixed { height, .. } = o.scaling_mode {
                        o.scaling_mode = ScalingMode::Fixed { width: w, height };
                    }
                }
            }
            commands.entity(e).remove::<HudRouted>();
        }
    }
}

/// Mean of the eye poses (OpenXR -> Bevy: same right-handed, -Z forward, +Y up convention).
pub fn head_from_views(views: &OxrViews) -> Option<HudHeadPose> {
    if views.0.is_empty() {
        return None;
    }
    let n = views.0.len() as f32;
    let mut p = Vec3::ZERO;
    let mut r = Vec4::ZERO;
    let mut first: Option<Vec4> = None;
    for v in views.0.iter() {
        let o = v.pose.orientation;
        let mut q = Vec4::new(o.x, o.y, o.z, o.w);
        // keep all quaternions in one hemisphere before averaging
        if let Some(f) = first {
            if f.dot(q) < 0.0 {
                q = -q;
            }
        } else {
            first = Some(q);
        }
        r += q;
        p += Vec3::new(v.pose.position.x, v.pose.position.y, v.pose.position.z);
    }
    let q = Quat::from_vec4(r).normalize();
    q.is_finite().then_some(HudHeadPose { position: p / n, rotation: q })
}

/// Update [`HudHeadPose`] from the marked head entity or `OxrViews`.
pub fn update_head_pose(mut head: ResMut<HudHeadPose>, src: Query<&Transform, With<HudHeadSource>>, views: Option<Res<OxrViews>>) {
    if let Some(t) = src.iter().next() {
        let p = HudHeadPose { position: t.translation, rotation: t.rotation };
        if *head != p {
            *head = p;
        }
        return;
    }
    if let Some(p) = views.as_deref().and_then(head_from_views) {
        if *head != p {
            *head = p;
        }
    }
}

/// Lazy follow + recenter, then publish [`HudQuadLayer`].
pub fn update_hud_quad(
    time: Res<Time>,
    cfg: Res<HudLayerConfig>,
    head: Res<HudHeadPose>,
    mut follow: ResMut<LazyFollow>,
    mut recenter: MessageReader<HudRecenter>,
    mut layer: ResMut<HudQuadLayer>,
    theater: Option<Res<VrTheater>>,
) {
    if recenter.read().count() > 0 {
        follow.recenter(&head, &cfg);
    } else {
        follow.update(&head, &cfg, time.delta_secs());
    }
    let in_theater = theater.as_ref().is_some_and(|t| t.active && t.source.is_some());
    let next = HudQuadLayer { visible: cfg.enabled && !in_theater, position: follow.center(cfg.distance_m), rotation: follow.rotation(), size_m: cfg.quad_size(), extent: cfg.resolution };
    if *layer != next {
        *layer = next;
    }
}

/// Fallback presentation: an unlit, alpha-blended panel mesh at the quad pose (render layer [`HUD_QUAD_RENDER_LAYER`]).
pub fn sync_hud_quad_mesh(
    mut commands: Commands,
    layer: Res<HudQuadLayer>,
    target: Option<Res<HudTarget>>,
    root: Query<Entity, With<HudStageRoot>>,
    mut quad: Query<(Entity, &mut Transform, &mut Visibility, Option<&ChildOf>), With<HudQuadMesh>>,
    mut meshes: Option<ResMut<Assets<Mesh>>>,
    mut mats: Option<ResMut<Assets<StandardMaterial>>>,
    mut last_size: Local<Vec2>,
) {
    let Some(target) = target else { return };
    let tf = Transform { translation: layer.position, rotation: layer.rotation, scale: Vec3::ONE };
    let vis = if layer.visible { Visibility::Visible } else { Visibility::Hidden };
    let root = root.iter().next();
    if let Some((e, mut t, mut v, parent)) = quad.iter_mut().next() {
        if *t != tf {
            *t = tf;
        }
        if *v != vis {
            *v = vis;
        }
        if let Some(r) = root {
            if parent.map(|p| p.parent()) != Some(r) {
                commands.entity(r).add_child(e);
            }
        }
        if *last_size != layer.size_m {
            if let Some(m) = meshes.as_deref_mut() {
                commands.entity(e).insert(Mesh3d(m.add(Rectangle::new(layer.size_m.x, layer.size_m.y))));
            }
            *last_size = layer.size_m;
        }
        return;
    }
    if !layer.visible {
        return;
    }
    let (Some(meshes), Some(mats)) = (meshes.as_deref_mut(), mats.as_deref_mut()) else { return };
    let mesh = meshes.add(Rectangle::new(layer.size_m.x, layer.size_m.y));
    let mat = mats.add(StandardMaterial {
        base_color_texture: Some(target.0.clone()),
        unlit: true,
        // VR polish 1: the routed cameras alpha-blend onto a transparent clear, so the image holds premultiplied
        // colour (rgb already x alpha; additive HUD pixels keep alpha 0). Blend would multiply by alpha again:
        // dark fringes, dim semi-transparent HUD art and invisible additive glows.
        alpha_mode: AlphaMode::Premultiplied,
        double_sided: true,
        cull_mode: None,
        ..default()
    });
    let mut c = commands.spawn((HudQuadMesh, Mesh3d(mesh), MeshMaterial3d(mat), tf, vis, RenderLayers::layer(HUD_QUAD_RENDER_LAYER), Name::new("vr_hud_quad")));
    if let Some(r) = root {
        c.insert(ChildOf(r));
    }
    *last_size = layer.size_m;
}

/// HUD panel plugin. Wiring (one `add_plugins` line in VR-A's `vr::VrPlugin` or game.rs): `HudLayerPlugin`.
pub struct HudLayerPlugin;

impl Plugin for HudLayerPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<HudLayerConfig>()
            .init_resource::<HudHeadPose>()
            .init_resource::<LazyFollow>()
            .init_resource::<HudQuadLayer>()
            .init_resource::<VrTheater>()
            .init_resource::<TheaterPlacement>()
            .add_message::<HudRecenter>()
            .add_systems(Startup, setup_hud_target)
            .add_systems(
                PostUpdate,
                (route_hud_cameras, update_head_pose, update_hud_quad, sync_hud_quad_mesh, sync_theater_quad).chain().before(bevy::camera::CameraUpdateSystems).before(TransformSystems::Propagate),
            );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    fn approx(a: f32, b: f32, eps: f32) -> bool {
        (a - b).abs() <= eps
    }
    fn head(yaw_deg: f32, pitch_deg: f32) -> HudHeadPose {
        HudHeadPose { position: Vec3::new(0.0, 1.6, 0.0), rotation: Quat::from_euler(EulerRot::YXZ, yaw_deg.to_radians(), pitch_deg.to_radians(), 0.0) }
    }

    #[test]
    fn quad_geometry_matches_no100f() {
        let s = quad_size_m(1.8, 34.0, 4.0 / 3.0);
        let w = 2.0 * 1.8 * 17f32.to_radians().tan();
        assert!(approx(s.x, w, 1e-6));
        assert!(approx(s.x, 1.10063, 1e-4), "width {}", s.x);
        assert!(approx(s.y, 0.825473, 1e-4), "height {}", s.y);
        assert!(approx(s.x / s.y, 4.0 / 3.0, 1e-6));
        // the edges subtend exactly 34 deg from 1.8 m
        assert!(approx(2.0 * (s.x * 0.5 / 1.8).atan().to_degrees(), 34.0, 1e-4));
        let c = HudLayerConfig::default();
        assert_eq!((c.distance_m, c.width_deg), (HUD_DISTANCE_M, HUD_WIDTH_DEG));
        assert_eq!(c.quad_size(), s);
        assert_eq!(c.resolution.x * 3, c.resolution.y * 4, "default resolution is 4:3");
    }

    #[test]
    fn yaw_pitch_and_wrap() {
        let (y, p) = yaw_pitch(Quat::IDENTITY);
        assert!(approx(y, 0.0, 1e-6) && approx(p, 0.0, 1e-6));
        let (y, p) = yaw_pitch(head(90.0, 0.0).rotation);
        assert!(approx(y.to_degrees(), 90.0, 1e-3), "{y}");
        assert!(approx(p, 0.0, 1e-5));
        let (y, p) = yaw_pitch(head(-30.0, 20.0).rotation);
        assert!(approx(y.to_degrees(), -30.0, 1e-3) && approx(p.to_degrees(), 20.0, 1e-3));
        assert!(approx(wrap_angle(350f32.to_radians()).to_degrees(), -10.0, 1e-3));
        assert!(approx(wrap_angle((-350f32).to_radians()).to_degrees(), 10.0, 1e-3));
        assert!(approx(wrap_angle(std::f32::consts::PI), std::f32::consts::PI, 1e-6));
    }

    #[test]
    fn first_update_snaps_and_quad_is_in_front() {
        let cfg = HudLayerConfig::default();
        let mut f = LazyFollow::default();
        f.update(&head(40.0, 0.0), &cfg, 0.016);
        assert!(!f.uninit);
        assert!(approx(f.yaw.to_degrees(), 40.0, 1e-3));
        let c = f.center(cfg.distance_m);
        let h = head(40.0, 0.0);
        let fwd = h.rotation * Vec3::NEG_Z;
        // N100F: 1.8 m out, 0.1 m low, pitched 6 deg below the gaze (hudH = hudY + dist * tan(pitch))
        assert!(approx(f.pitch.to_degrees(), -6.0, 1e-3));
        let want = h.position + fwd * 1.8 + Vec3::Y * (-0.1 + 1.8 * (-6f32).to_radians().tan());
        assert!((c - want).length() < 1e-4, "{c:?} vs {want:?}");
        // quad normal (+Z) points back at the viewer
        let n = f.rotation() * Vec3::Z;
        assert!(n.dot(h.position - c) > 0.0);
    }

    #[test]
    fn deadzone_holds_then_follows_and_settles() {
        let cfg = HudLayerConfig::default();
        let mut f = LazyFollow::default();
        f.recenter(&head(0.0, 0.0), &cfg);
        // inside the 20 deg yaw / 12 deg pitch deadzone (pitch target = gaze - 6): no motion at all
        let p0 = f.pitch;
        for _ in 0..300 {
            f.update(&head(19.0, 11.0), &cfg, 1.0 / 90.0);
        }
        assert!(approx(f.yaw, 0.0, 1e-6) && approx(f.pitch, p0, 1e-6) && !f.following && !f.pitch_following);
        // leave the deadzone: follow starts and converges monotonically
        let mut prev = f32::MAX;
        f.update(&head(35.0, 0.0), &cfg, 1.0 / 90.0);
        assert!(f.following);
        for _ in 0..1000 {
            f.update(&head(35.0, 0.0), &cfg, 1.0 / 90.0);
            let d = wrap_angle(35f32.to_radians() - f.yaw).abs();
            assert!(d <= prev + 1e-6);
            prev = d;
            if !f.following {
                break;
            }
        }
        assert!(!f.following, "follow settles");
        assert!(prev.to_degrees() <= cfg.settle_deg + cfg.yaw_speed_deg_s / 90.0 + 1e-3);
        // after settling, a small head move does not restart a follow (hysteresis)
        let y0 = f.yaw;
        f.update(&head(45.0, 0.0), &cfg, 1.0 / 90.0);
        assert_eq!(f.yaw, y0);
    }

    #[test]
    fn follow_speed_is_constant_and_frame_rate_independent() {
        let cfg = HudLayerConfig { settle_deg: 0.0, ..Default::default() };
        let run = |dt: f32, steps: usize| {
            let mut f = LazyFollow::default();
            f.recenter(&head(0.0, 0.0), &cfg);
            for _ in 0..steps {
                f.update(&head(60.0, 0.0), &cfg, dt);
            }
            f.yaw
        };
        assert!(approx(run(1.0 / 72.0, 36), run(1.0 / 120.0, 60), 1e-3));
        // N100F: 90 deg/s, so 45 deg after 0.5 s
        assert!(approx(run(1.0 / 90.0, 45).to_degrees(), 45.0, 0.05));
    }

    #[test]
    fn yaw_follow_wraps_the_short_way() {
        let cfg = HudLayerConfig::default();
        let mut f = LazyFollow::default();
        f.recenter(&head(170.0, 0.0), &cfg);
        for _ in 0..2000 {
            f.update(&head(-150.0, 0.0), &cfg, 1.0 / 90.0);
        }
        // 170 -> -150 is +40 deg through 180, never back through 0
        assert!(wrap_angle(f.yaw - (-150f32).to_radians()).to_degrees().abs() <= cfg.settle_deg + 1.0 + 1e-3);
        assert!(f.yaw.abs() > 2.5, "went through 180, not 0");
    }

    #[test]
    fn pitch_is_clamped() {
        let cfg = HudLayerConfig::default();
        let mut f = LazyFollow::default();
        f.recenter(&head(0.0, -85.0), &cfg);
        assert!(approx(f.pitch.to_degrees(), cfg.pitch_min_deg, 1e-3));
        f.recenter(&head(0.0, 60.0), &cfg);
        assert!(approx(f.pitch.to_degrees(), cfg.pitch_max_deg, 1e-3));
    }

    #[test]
    fn modes_and_recenter() {
        let mut cfg = HudLayerConfig { mode: HudFollowMode::HeadLocked, ..Default::default() };
        let mut f = LazyFollow::default();
        f.recenter(&head(0.0, 0.0), &cfg);
        f.update(&head(5.0, 3.0), &cfg, 0.01);
        assert!(approx(f.yaw.to_degrees(), 5.0, 1e-3) && approx(f.pitch.to_degrees(), 3.0, 1e-3));
        cfg.mode = HudFollowMode::WorldLocked;
        for _ in 0..500 {
            f.update(&head(120.0, 0.0), &cfg, 0.01);
        }
        assert!(approx(f.yaw.to_degrees(), 5.0, 1e-3), "world locked never follows");
        f.recenter(&head(120.0, 10.0), &cfg);
        assert!(approx(f.yaw.to_degrees(), 120.0, 1e-3) && approx(f.pitch.to_degrees(), 4.0, 1e-3));
        assert_eq!(HudFollowMode::ALL.len(), 3);
    }

    #[test]
    fn positional_follow_eases_anchor() {
        let cfg = HudLayerConfig::default();
        let mut f = LazyFollow::default();
        f.recenter(&head(0.0, 0.0), &cfg);
        let moved = HudHeadPose { position: Vec3::new(0.5, 1.6, 0.0), ..head(0.0, 0.0) };
        f.update(&moved, &cfg, 0.05);
        assert!(f.anchor.x > 0.0 && f.anchor.x < 0.5);
        for _ in 0..500 {
            f.update(&moved, &cfg, 0.02);
        }
        assert!(approx(f.anchor.x, 0.5, 1e-3));
    }

    #[test]
    fn hud_image_is_crisp_4x3_srgb_alpha() {
        let img = make_hud_image(HUD_DEFAULT_RES);
        let d = &img.texture_descriptor;
        assert_eq!((d.size.width, d.size.height), (1280, 960));
        assert_eq!(d.format, TextureFormat::Rgba8UnormSrgb);
        assert!(d.usage.contains(TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_SRC));
        assert_eq!(d.sample_count, 1);
        assert!(img.data.as_ref().unwrap().iter().all(|&b| b == 0), "starts fully transparent");
        assert!(matches!(img.sampler, ImageSampler::Descriptor(_)));
    }

    #[test]
    fn msaa_mapping() {
        assert_eq!(msaa_from_samples(1), Msaa::Off);
        assert_eq!(msaa_from_samples(2), Msaa::Sample2);
        assert_eq!(msaa_from_samples(4), Msaa::Sample4);
        assert_eq!(msaa_from_samples(8), Msaa::Sample8);
        assert_eq!(msaa_from_samples(3), Msaa::Sample4);
    }

    fn spawn_cams(w: &mut World) -> [Entity; 4] {
        let ortho = |width: f32, height: f32| Projection::Orthographic(OrthographicProjection { scaling_mode: ScalingMode::Fixed { width, height }, ..OrthographicProjection::default_3d() });
        let vp = Some(Viewport { physical_position: UVec2::new(240, 0), physical_size: UVec2::new(1440, 1080), ..default() });
        let game = w.spawn((Camera { order: 0, ..default() }, Msaa::Sample4)).id();
        let ov = w.spawn((Camera { order: 1, clear_color: ClearColorConfig::None, viewport: vp.clone(), ..default() }, Msaa::Sample4, RenderLayers::layer(1), ortho(853.3, 448.0))).id();
        let hud = w.spawn((Camera { order: 2, clear_color: ClearColorConfig::None, viewport: vp, ..default() }, Msaa::Sample2, RenderLayers::layer(2), ortho(1.0, 0.875))).id();
        let mov = w.spawn((Camera { order: 10, clear_color: ClearColorConfig::Custom(Color::BLACK), ..default() }, RenderLayers::layer(7))).id();
        [game, ov, hud, mov]
    }

    fn route_world() -> (World, Handle<Image>) {
        let mut w = World::new();
        w.init_resource::<Assets<Image>>();
        w.insert_resource(HudLayerConfig { enabled: true, ..Default::default() });
        w.run_system_once(setup_hud_target).unwrap();
        let h = w.resource::<HudTarget>().0.clone();
        (w, h)
    }

    #[test]
    fn routes_overlay_hud_and_movie_cameras_only() {
        let (mut w, h) = route_world();
        let [game, ov, hud, mov] = spawn_cams(&mut w);
        let game_target = w.get::<RenderTarget>(game).unwrap().clone();
        w.run_system_once(route_hud_cameras).unwrap();
        w.run_system_once(route_hud_cameras).unwrap();
        for e in [ov, hud, mov] {
            assert_eq!(w.get::<RenderTarget>(e).unwrap().as_image(), Some(&h), "order {} routed", w.get::<Camera>(e).unwrap().order);
            assert!(w.get::<Camera>(e).unwrap().viewport.is_none());
            assert_eq!(*w.get::<Msaa>(e).unwrap(), Msaa::Sample4, "routed cameras share one MSAA");
            assert!(w.get::<HudRouted>(e).is_some());
        }
        assert!(w.get::<HudRouted>(game).is_none());
        assert_eq!(w.get::<RenderTarget>(game).unwrap().as_image(), game_target.as_image());
        // order 1 clears to transparent, order 2 composites on top, order 10 keeps its opaque movie clear
        assert!(matches!(w.get::<Camera>(ov).unwrap().clear_color, ClearColorConfig::Custom(c) if c == Color::NONE));
        assert!(matches!(w.get::<Camera>(hud).unwrap().clear_color, ClearColorConfig::None));
        assert!(matches!(w.get::<Camera>(mov).unwrap().clear_color, ClearColorConfig::Custom(c) if c == Color::BLACK));
        // the overlay goes back to the PS2 640-unit width (no Hor+ widening on the 4:3 panel)
        let Projection::Orthographic(o) = w.get::<Projection>(ov).unwrap() else { panic!() };
        assert!(matches!(o.scaling_mode, ScalingMode::Fixed { width, height } if width == 640.0 && height == 448.0));
        // the HUD 3D window projection is left alone
        let Projection::Orthographic(o) = w.get::<Projection>(hud).unwrap() else { panic!() };
        assert!(matches!(o.scaling_mode, ScalingMode::Fixed { width, .. } if width == 1.0));
    }

    #[test]
    fn reasserts_after_aspect_system_and_restores_on_disable() {
        let (mut w, h) = route_world();
        let [_, ov, hud, mov] = spawn_cams(&mut w);
        w.run_system_once(route_hud_cameras).unwrap();
        // game_cams::apply_aspect re-applies its Hor+ viewport every frame: routing wins again
        w.get_mut::<Camera>(ov).unwrap().viewport = Some(Viewport { physical_size: UVec2::new(10, 10), ..default() });
        w.run_system_once(route_hud_cameras).unwrap();
        assert!(w.get::<Camera>(ov).unwrap().viewport.is_none());
        assert_eq!(w.get::<RenderTarget>(ov).unwrap().as_image(), Some(&h));
        // VR off: everything restored
        w.resource_mut::<HudLayerConfig>().enabled = false;
        w.run_system_once(route_hud_cameras).unwrap();
        for e in [ov, hud, mov] {
            assert!(w.get::<HudRouted>(e).is_none());
            assert!(w.get::<RenderTarget>(e).unwrap().as_image().is_none(), "back on the window");
        }
        assert!(matches!(w.get::<Camera>(ov).unwrap().clear_color, ClearColorConfig::None));
        assert_eq!(w.get::<Camera>(hud).unwrap().viewport.as_ref().unwrap().physical_size, UVec2::new(1440, 1080));
        assert_eq!(*w.get::<Msaa>(hud).unwrap(), Msaa::Sample2);
        assert!(w.get::<Msaa>(mov).is_none(), "an inserted Msaa is removed again");
        let Projection::Orthographic(o) = w.get::<Projection>(ov).unwrap() else { panic!() };
        assert!(matches!(o.scaling_mode, ScalingMode::Fixed { width, .. } if (width - 853.3).abs() < 1e-3));
    }

    #[test]
    fn excluded_and_disabled_cameras_are_untouched() {
        let (mut w, _) = route_world();
        let ex = w.spawn((Camera { order: 2, ..default() }, HudRouteExcluded)).id();
        w.run_system_once(route_hud_cameras).unwrap();
        assert!(w.get::<RenderTarget>(ex).unwrap().as_image().is_none());
        let mut w2 = World::new();
        w2.init_resource::<Assets<Image>>();
        w2.insert_resource(HudLayerConfig::default());
        w2.run_system_once(setup_hud_target).unwrap();
        let [_, ov, ..] = spawn_cams(&mut w2);
        w2.run_system_once(route_hud_cameras).unwrap();
        assert!(w2.get::<HudRouted>(ov).is_none(), "VR off by default: flat path untouched");
    }

    #[test]
    fn head_source_entity_drives_pose() {
        let mut w = World::new();
        w.init_resource::<HudHeadPose>();
        let t = Transform::from_xyz(0.1, 1.7, -0.2).with_rotation(Quat::from_rotation_y(0.5));
        w.spawn((t, HudHeadSource));
        w.run_system_once(update_head_pose).unwrap();
        let p = *w.resource::<HudHeadPose>();
        assert_eq!(p.position, t.translation);
        assert_eq!(p.rotation, t.rotation);
    }

    #[test]
    fn quad_layer_published_and_recentered_by_message() {
        let mut app = App::new();
        app.add_plugins(bevy::time::TimePlugin);
        app.init_resource::<Assets<Image>>();
        app.add_plugins(HudLayerPlugin);
        app.world_mut().resource_mut::<HudLayerConfig>().enabled = true;
        app.update();
        let l = app.world().resource::<HudQuadLayer>().clone();
        assert!(l.visible);
        assert_eq!(l.size_m, quad_size_m(1.8, 34.0, HUD_ASPECT));
        // N100F: 1.8 m out along the gaze yaw, 0.1 m low + 1.8 tan(-6 deg)
        let drop = -0.1 + 1.8 * (-6f32).to_radians().tan();
        assert!((l.position - HudHeadPose::default().position - Vec3::new(0.0, drop, -1.8)).length() < 1e-4);
        // turn the head 90 deg, recenter: the panel snaps in front
        app.world_mut().resource_mut::<HudHeadPose>().rotation = Quat::from_rotation_y(90f32.to_radians());
        app.world_mut().write_message(HudRecenter);
        app.update();
        let l = app.world().resource::<HudQuadLayer>().clone();
        let rel = l.position - HudHeadPose::default().position;
        assert!((rel - Vec3::new(-1.8, drop, 0.0)).length() < 1e-3, "{rel:?}");
        assert!(app.world().get_resource::<HudTarget>().is_some());
    }

    #[test]
    fn theater_screen_matches_n100f_and_replaces_on_walk_or_recenter() {
        let mut p = TheaterPlacement::default();
        let h = HudHeadPose { position: Vec3::new(0.2, 1.5, 0.1), rotation: Quat::from_rotation_y(1.0) };
        assert!(p.update(&h, 0.0, 1280.0 / 896.0));
        // in line with the ROOM (not the gaze), 3.5 m out at head height, 40 deg wide
        assert!((p.position - Vec3::new(0.2, 1.5, -3.4)).length() < 1e-4);
        assert!(approx(2.0 * (p.size_m.x * 0.5 / 3.5).atan().to_degrees(), 40.0, 1e-3));
        assert!(approx(p.size_m.x / p.size_m.y, 1280.0 / 896.0, 1e-4));
        // small head moves / turns: stays
        assert!(!p.update(&HudHeadPose { position: Vec3::new(0.6, 1.5, 0.1), rotation: Quat::IDENTITY }, 0.0, 1280.0 / 896.0));
        // walked > 0.75 m: re-placed
        assert!(p.update(&HudHeadPose { position: Vec3::new(1.0, 1.5, 0.1), ..h }, 0.0, 1280.0 / 896.0));
        // recenter (room yaw change): re-placed
        assert!(p.update(&HudHeadPose { position: Vec3::new(1.0, 1.5, 0.1), ..h }, 0.5, 1280.0 / 896.0));
        assert!(approx(yaw_pitch(p.rotation).0, 0.5, 1e-4));
    }
}
