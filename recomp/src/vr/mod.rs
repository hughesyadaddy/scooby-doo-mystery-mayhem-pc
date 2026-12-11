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
