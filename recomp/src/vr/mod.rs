//! Wave 0: opt-in VR for the PC port (feature `vr`; never part of the default build).
//!
//! Target: Meta Quest 3 over Steam Link with SteamVR as the OpenXR runtime, through `bevy_mod_openxr`
//! (Bevy 0.19 / wgpu 29) plus the local `questvr-sys` bridge (shared questvr library: GPU test lock,
//! mock runtime). Plan order: head-tracked theater screen + Touch controllers first, then a mono
//! head-look mode; true stereo is a feasibility study only.
//!
//! Wave 0 adds empty stubs only, so the VR shards own their files exclusively (see SHARDS.toml):
//! - VR-A (`shard/vr-a-stereo`): [`session`], [`stereo`], this file and `recomp/questvr-sys/`
//! - VR-B (`shard/vr-b-hud-menu`): [`hud_layer`], [`menu`]
//! - VR-C (`shard/vr-c-input-rig`): [`input`], [`comfort`]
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

/// Wave 0 stub: VR is opt-in at run time too (nothing starts unless the player enables it).
pub const VR_DEFAULT_ENABLED: bool = false;
