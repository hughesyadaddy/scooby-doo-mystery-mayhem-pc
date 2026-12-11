//! Wave 0: opt-in VR for the PC port (feature `vr`; never part of the default build).
//!
//! Target: Meta Quest 3 over Steam Link with SteamVR as the OpenXR runtime, through `bevy_mod_openxr`
//! (Bevy 0.19 / wgpu 29, Vulkan) plus the local `questvr-sys` bridge (shared questvr library: GPU test lock,
//! mock runtime). Plan order: head-tracked theater screen + Touch controllers first, then a mono
//! head-look mode; true stereo is a feasibility study only.
//!
//! The VR shards own their files exclusively (see SHARDS.toml):
//! - VR-A (`shard/vr-a-stereo`): [`session`], [`stereo`], this file and `recomp/questvr-sys/`
//! - VR-B (`shard/vr-b-hud-menu`): [`hud_layer`], [`menu`]
//! - VR-C (`shard/vr-c-input-rig`): [`input`], [`comfort`]
//! - Wave 2 integration: [`touch`] (OpenXR Touch actions + headset state for VR-C) and [`VrGamePlugin`]
//!
//! Wiring (VR-A): `session::prepare_runtime_env()` at start-up, `session::xr_plugins(DefaultPlugins...)`
//! instead of the plain plugin group, then `app.add_plugins(vr::VrPlugin)`; the flat game camera gets
//! [`stereo::VrViewAnchor`] so the eyes follow it.
pub mod comfort;
pub mod hud_layer;
pub mod input;
pub mod menu;
pub mod session;
pub mod stereo;
pub mod touch;

/// The OpenXR backend crate (pinned in Cargo.toml), re-exported so the shards use one path.
pub use bevy_mod_openxr as openxr_backend;
/// The questvr bridge (stub in Wave 0).
pub use questvr_sys as questvr;

/// VR is opt-in at run time too (nothing starts unless the player enables it: `--vr` / `SCOOBY_VR=1`).
pub const VR_DEFAULT_ENABLED: bool = false;

/// Session lifecycle + per-eye stereo cameras. Add after [`session::xr_plugins`].
pub struct VrPlugin;

impl bevy::app::Plugin for VrPlugin {
    fn build(&self, app: &mut bevy::app::App) {
        app.add_plugins((session::VrSessionPlugin, stereo::StereoPlugin));
    }
}

/// Wave 2: everything the game binary needs in one plugin, added only on the `--vr` path after
/// [`session::xr_plugins`]: session + stereo eyes ([`VrPlugin`]), the HUD panel ([`hud_layer::HudLayerPlugin`],
/// switched on), the in-VR menu ([`menu::VrMenuPlugin`]), Touch + gamepad input and the comfort rig
/// ([`comfort::VrComfortPlugin`], which adds [`input::VrInputPlugin`]) and the OpenXR Touch / headset feed
/// ([`touch::VrTouchPlugin`]). The game-side glue (camera, pad, pause, frustum) lives in the game binary.
pub struct VrGamePlugin;

impl bevy::app::Plugin for VrGamePlugin {
    fn build(&self, app: &mut bevy::app::App) {
        app.add_plugins(VrPlugin)
            .add_plugins(hud_layer::HudLayerPlugin)
            .insert_resource(hud_layer::HudLayerConfig { enabled: true, ..Default::default() })
            .add_plugins(menu::VrMenuPlugin)
            .add_plugins(comfort::VrComfortPlugin)
            .add_plugins(touch::VrTouchPlugin);
    }
}
