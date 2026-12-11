//! questvr-sys: Rust bindings to the shared questvr library (Quest VR Core, dist `questvr-0.2.9`, plain C ABI,
//! `include/questvr/questvr.h`). Shard VR-C (input / Touch mapper / comfort) wrote this; VR-A's session / stereo
//! code uses the same crate (see `recomp/src/vr/mod.rs`).
//!
//! Layout:
//! - the C types, enums and constants of `questvr.h` (verbatim names, `#[repr(C)]`), always compiled;
//! - [`ffi`]: the raw `extern "C"` functions, only when `build.rs` found and linked the dist (`cfg(questvr_linked)`,
//!   default `H:\questvr-work\dist\questvr-0.2.9`, override with `QUESTVR_DIR`, opt out with `QUESTVR_SYS_NO_LINK=1`);
//! - [`Mapper`]: safe owner of a standalone `qvr_mapper` (`qvr_mapper_create` / `qvr_mapper_update`; no runtime, no
//!   OpenXR: INTEGRATION.md 5 "a standalone mapper needs no runtime");
//! - [`soft::SoftMapper`]: a pure-Rust mapper with the same defaults and chord / hold rules, used when the dist is not
//!   linked and as a deterministic reference in tests;
//! - [`TouchMapper`]: the trait both implement, so the game picks one at run time ([`new_mapper`]).
//!
//! Safety rule for every caller: nothing in this crate calls `qvr_create*` / `qvr_query_*` (the only entry points
//! that load an OpenXR runtime). Tests set `QVR_REQUIRE_RUNTIME=mock` and check [`ffi::qvr_check_runtime_guard`] refuses
//! without a mock manifest, so SteamVR can never be started from here.
#![allow(non_camel_case_types, non_upper_case_globals, clippy::upper_case_acronyms)]

use core::ffi::{c_char, c_int, c_void};
use core::marker::{PhantomData, PhantomPinned};
use core::mem::size_of;

/// questvr dist version these bindings are written against (`QUESTVR_API_VERSION_STRING`).
pub const QUESTVR_VERSION: &str = "0.2.9";
pub const QUESTVR_API_VERSION_MAJOR: u32 = 0;
pub const QUESTVR_API_VERSION_MINOR: u32 = 2;
pub const QUESTVR_API_VERSION_PATCH: u32 = 9;
pub const fn questvr_make_version(maj: u32, min: u32, pat: u32) -> u32 {
    (maj << 22) | (min << 12) | pat
}
pub const QUESTVR_API_VERSION: u32 = questvr_make_version(QUESTVR_API_VERSION_MAJOR, QUESTVR_API_VERSION_MINOR, QUESTVR_API_VERSION_PATCH);

/// true when the questvr static library is linked into this build (build.rs found the dist).
pub const fn linked() -> bool {
    cfg!(questvr_linked)
}

// ------------------------------------------------------------------ results
pub type qvr_result = i32;
pub const QVR_OK: qvr_result = 0;
pub const QVR_ERR_INVALID_ARG: qvr_result = -1;
pub const QVR_ERR_VERSION: qvr_result = -2;
pub const QVR_ERR_NO_RUNTIME: qvr_result = -3;
pub const QVR_ERR_UNSUPPORTED: qvr_result = -4;
pub const QVR_ERR_CALL_ORDER: qvr_result = -5;
pub const QVR_ERR_RUNTIME: qvr_result = -6;
pub const QVR_ERR_NOT_RUNNING: qvr_result = -7;
pub const QVR_ERR_OUT_OF_MEMORY: qvr_result = -8;
pub const QVR_ERR_SESSION_LOST: qvr_result = -9;
pub const QVR_ERR_NOT_READY: qvr_result = -10;
pub const QVR_ERR_FORMAT_UNSUPPORTED: qvr_result = -11;

macro_rules! opaque {
    ($($n:ident),*) => {$(
        #[repr(C)]
        pub struct $n {
            _data: [u8; 0],
            _marker: PhantomData<(*mut u8, PhantomPinned)>,
        }
    )*};
}
opaque!(qvr_context, qvr_mapper, qvr_layer);

// ------------------------------------------------------------------ create
pub type qvr_graphics_api = u32;
pub const QVR_GFX_NONE: qvr_graphics_api = 0;
pub const QVR_GFX_D3D11: qvr_graphics_api = 1;
pub const QVR_GFX_D3D12: qvr_graphics_api = 2;
pub const QVR_GFX_OPENGL: qvr_graphics_api = 3;
pub const QVR_GFX_VULKAN: qvr_graphics_api = 4;

pub const QVR_FLAG_STANDING: u32 = 1 << 0;
pub const QVR_FLAG_NO_DEPTH: u32 = 1 << 1;
pub const QVR_FLAG_LINEAR_FORMAT: u32 = 1 << 2;
pub const QVR_FLAG_MSAA_2X: u32 = 1 << 3;
pub const QVR_FLAG_MSAA_4X: u32 = 1 << 4;
pub const QVR_FLAG_MSAA_8X: u32 = 1 << 5;
pub const QVR_FLAG_NO_MSAA: u32 = 1 << 6;
pub const QVR_FLAG_REQUIRE_MOCK: u32 = 1 << 7;
pub const QVR_FLAG_REQUIRE_SIM: u32 = 1 << 8;
pub const QVR_FLAG_REQUIRE_TEST_RUNTIME: u32 = QVR_FLAG_REQUIRE_MOCK | QVR_FLAG_REQUIRE_SIM;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct qvr_create_info {
    pub struct_size: u32,
    pub api_version: u32,
    pub app_name: *const c_char,
    pub app_version: u32,
    pub graphics: qvr_graphics_api,
    pub d3d11_device: *mut c_void,
    pub d3d12_device: *mut c_void,
    pub d3d12_queue: *mut c_void,
    pub gl_hdc: *mut c_void,
    pub gl_hglrc: *mut c_void,
    pub resolution_scale: f32,
    pub flags: u32,
    pub near_z: f32,
    pub far_z: f32,
    pub telemetry_csv_path: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct qvr_system_info {
    pub struct_size: u32,
    pub runtime_name: [c_char; 128],
    pub system_name: [c_char; 128],
    pub eye_width: u32,
    pub eye_height: u32,
    pub recommended_width: u32,
    pub recommended_height: u32,
    pub depth_enabled: u32,
    pub color_format: u32,
    pub depth_format: u32,
    pub standing: u32,
}

// ------------------------------------------------------------------ session / events
pub type qvr_session_state = u32;
pub const QVR_STATE_UNKNOWN: qvr_session_state = 0;
pub const QVR_STATE_IDLE: qvr_session_state = 1;
pub const QVR_STATE_READY: qvr_session_state = 2;
pub const QVR_STATE_SYNCHRONIZED: qvr_session_state = 3;
pub const QVR_STATE_VISIBLE: qvr_session_state = 4;
pub const QVR_STATE_FOCUSED: qvr_session_state = 5;
pub const QVR_STATE_STOPPING: qvr_session_state = 6;
pub const QVR_STATE_LOSS_PENDING: qvr_session_state = 7;
pub const QVR_STATE_EXITING: qvr_session_state = 8;

pub const QVR_EVENT_NONE: u32 = 0;
pub const QVR_EVENT_SESSION_STATE: u32 = 1;
pub const QVR_EVENT_RECENTERED: u32 = 2;
pub const QVR_EVENT_INSTANCE_LOSS: u32 = 3;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct qvr_event {
    pub r#type: u32,
    pub state: qvr_session_state,
    pub time_ns: i64,
}

/// INTEGRATION.md 5k: the headset is on and the game is shown (VISIBLE or FOCUSED). Anything else (SYNCHRONIZED =
/// proximity sensor off, IDLE, STOPPING, ...) means: pause the game.
pub const fn headset_visible(state: qvr_session_state) -> bool {
    matches!(state, QVR_STATE_VISIBLE | QVR_STATE_FOCUSED)
}
/// The game has input focus (no system menu / dashboard over it).
pub const fn headset_focused(state: qvr_session_state) -> bool {
    state == QVR_STATE_FOCUSED
}

// ------------------------------------------------------------------ poses / views
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct qvr_pose {
    /// meters, play space, OpenXR axes (+Y up, -Z forward)
    pub position: [f32; 3],
    /// quaternion x, y, z, w
    pub orientation: [f32; 4],
}
impl Default for qvr_pose {
    fn default() -> Self {
        qvr_pose { position: [0.0; 3], orientation: [0.0, 0.0, 0.0, 1.0] }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct qvr_fov {
    pub left: f32,
    pub right: f32,
    pub up: f32,
    pub down: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct qvr_view {
    pub pose: qvr_pose,
    pub fov: qvr_fov,
}

pub const QVR_VIEWS_VALID: u32 = 1;
pub const QVR_VIEWS_TRACKED: u32 = 2;
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct qvr_views {
    pub struct_size: u32,
    pub flags: u32,
    pub eye: [qvr_view; 2],
    pub head: qvr_pose,
    pub display_time_ns: i64,
    pub read_time_us: f64,
}
impl Default for qvr_views {
    fn default() -> Self {
        qvr_views { struct_size: size_of::<Self>() as u32, flags: 0, eye: [qvr_view::default(); 2], head: qvr_pose::default(), display_time_ns: 0, read_time_us: 0.0 }
    }
}

// ------------------------------------------------------------------ frame loop
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct qvr_frame {
    pub struct_size: u32,
    pub should_render: i32,
    pub predicted_display_time_ns: i64,
    pub predicted_period_ns: i64,
    pub frame_index: u64,
}
impl Default for qvr_frame {
    fn default() -> Self {
        qvr_frame { struct_size: size_of::<Self>() as u32, should_render: 0, predicted_display_time_ns: 0, predicted_period_ns: 0, frame_index: 0 }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct qvr_eye_target {
    pub struct_size: u32,
    pub width: u32,
    pub height: u32,
    pub color_format: u32,
    pub depth_format: u32,
    pub color: usize,
    pub depth: usize,
    pub image_index: u32,
    pub reserved: u32,
}
impl Default for qvr_eye_target {
    fn default() -> Self {
        qvr_eye_target { struct_size: size_of::<Self>() as u32, width: 0, height: 0, color_format: 0, depth_format: 0, color: 0, depth: 0, image_index: 0, reserved: 0 }
    }
}

pub const QVR_END_SKIP_LAYERS: u32 = 1 << 0;
pub const QVR_END_RESUBMIT_LAST: u32 = 1 << 1;
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct qvr_end_info {
    pub struct_size: u32,
    pub flags: u32,
    pub sim_tick: u64,
    pub near_z: f32,
    pub far_z: f32,
}
impl Default for qvr_end_info {
    fn default() -> Self {
        qvr_end_info { struct_size: size_of::<Self>() as u32, flags: 0, sim_tick: 0, near_z: 0.0, far_z: 0.0 }
    }
}

pub const QVR_MAT_GL_DEPTH: u32 = 1 << 0;
pub const QVR_MAT_ROW_MAJOR: u32 = 1 << 1;
pub const QVR_MAT_REVERSE_Z: u32 = 1 << 2;

// ------------------------------------------------------------------ input: Touch -> virtual pad
pub const QVR_TOUCH_X: u32 = 1 << 0;
pub const QVR_TOUCH_Y: u32 = 1 << 1;
pub const QVR_TOUCH_LTHUMB: u32 = 1 << 2;
pub const QVR_TOUCH_MENU: u32 = 1 << 3;
pub const QVR_TOUCH_A: u32 = 1 << 4;
pub const QVR_TOUCH_B: u32 = 1 << 5;
pub const QVR_TOUCH_RTHUMB: u32 = 1 << 6;
pub const QVR_POSE_LEFT_VALID: u32 = 1 << 0;
pub const QVR_POSE_RIGHT_VALID: u32 = 1 << 1;

/// Raw Touch state (hand 0 = left, 1 = right).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct qvr_touch_state {
    pub struct_size: u32,
    /// QVR_TOUCH_*
    pub buttons: u32,
    pub trigger: [f32; 2],
    pub grip: [f32; 2],
    /// [hand][x, y], -1..1, +y up
    pub stick: [[f32; 2]; 2],
    pub pose_valid: u32,
    pub grip_pose: [qvr_pose; 2],
    pub aim_pose: [qvr_pose; 2],
    /// 1 when the controllers are tracked this frame
    pub active: i32,
}
impl Default for qvr_touch_state {
    fn default() -> Self {
        qvr_touch_state {
            struct_size: size_of::<Self>() as u32,
            buttons: 0,
            trigger: [0.0; 2],
            grip: [0.0; 2],
            stick: [[0.0; 2]; 2],
            pose_valid: 0,
            grip_pose: [qvr_pose::default(); 2],
            aim_pose: [qvr_pose::default(); 2],
            active: 1,
        }
    }
}

pub const QVR_PAD_DPAD_UP: u32 = 0x0001;
pub const QVR_PAD_DPAD_DOWN: u32 = 0x0002;
pub const QVR_PAD_DPAD_LEFT: u32 = 0x0004;
pub const QVR_PAD_DPAD_RIGHT: u32 = 0x0008;
pub const QVR_PAD_START: u32 = 0x0010;
pub const QVR_PAD_BACK: u32 = 0x0020;
pub const QVR_PAD_LTHUMB: u32 = 0x0040;
pub const QVR_PAD_RTHUMB: u32 = 0x0080;
pub const QVR_PAD_LB: u32 = 0x0100;
pub const QVR_PAD_RB: u32 = 0x0200;
pub const QVR_PAD_A: u32 = 0x1000;
pub const QVR_PAD_B: u32 = 0x2000;
pub const QVR_PAD_X: u32 = 0x4000;
pub const QVR_PAD_Y: u32 = 0x8000;
/// every QVR_PAD_* bit
pub const QVR_PAD_ALL: u32 = 0xF3FF;

/// XInput-shaped virtual pad (QVR_PAD_* = XINPUT_GAMEPAD_* bits).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct qvr_pad_state {
    pub buttons: u32,
    pub lt: f32,
    pub rt: f32,
    pub lx: f32,
    pub ly: f32,
    pub rx: f32,
    pub ry: f32,
}

pub const QVR_MAPPER_EVT_RECENTER: u32 = 1 << 0;
pub const QVR_MAPPER_EVT_MODMENU: u32 = 1 << 1;

pub type qvr_source = u32;
pub const QVR_SRC_L_STICK: qvr_source = 0;
pub const QVR_SRC_R_STICK: qvr_source = 1;
pub const QVR_SRC_L_TRIGGER: qvr_source = 2;
pub const QVR_SRC_R_TRIGGER: qvr_source = 3;
pub const QVR_SRC_L_GRIP: qvr_source = 4;
pub const QVR_SRC_R_GRIP: qvr_source = 5;
pub const QVR_SRC_X: qvr_source = 6;
pub const QVR_SRC_Y: qvr_source = 7;
pub const QVR_SRC_A: qvr_source = 8;
pub const QVR_SRC_B: qvr_source = 9;
pub const QVR_SRC_L_THUMB: qvr_source = 10;
pub const QVR_SRC_R_THUMB: qvr_source = 11;
pub const QVR_SRC_MENU: qvr_source = 12;
pub const QVR_SRC_COUNT: qvr_source = 13;
pub const fn qvr_src_bit(src: qvr_source) -> u32 {
    1 << src
}

pub const QVR_TARGET_NONE: u32 = 0;
pub const QVR_TARGET_AXIS_LT: u32 = 0x10000;
pub const QVR_TARGET_AXIS_RT: u32 = 0x20000;
pub const QVR_TARGET_STICK_L: u32 = 0x40000;
pub const QVR_TARGET_STICK_R: u32 = 0x80000;
pub const QVR_TARGET_DPAD: u32 = 0x100000;
/// chord targets only
pub const QVR_TARGET_MODMENU: u32 = 0x200000;
pub const QVR_MAPPER_MAX_CHORDS: u32 = 4;
pub const QVR_MAPPER_MAX_CHORD_HOLD_MS: u32 = 10000;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct qvr_mapper_config {
    pub struct_size: u32,
    /// default 0.15
    pub stick_deadzone: f32,
    /// analog -> button press point, default 0.5
    pub digital_threshold: f32,
    /// default 0.6: hold = QVR_MAPPER_EVT_MODMENU, short press = START pulse
    pub menu_hold_seconds: f32,
    /// default 1.0: R thumb hold = QVR_MAPPER_EVT_RECENTER, short = RTHUMB pulse
    pub recenter_hold_seconds: f32,
    /// short-press pulse length, default 0.08
    pub pulse_seconds: f32,
}
impl Default for qvr_mapper_config {
    /// Same values as `qvr_mapper_config_init`.
    fn default() -> Self {
        qvr_mapper_config { struct_size: size_of::<Self>() as u32, stick_deadzone: 0.15, digital_threshold: 0.5, menu_hold_seconds: 0.6, recenter_hold_seconds: 1.0, pulse_seconds: 0.08 }
    }
}

pub const QVR_GC_LEFT: u16 = 0x0001;
pub const QVR_GC_RIGHT: u16 = 0x0002;
pub const QVR_GC_DOWN: u16 = 0x0004;
pub const QVR_GC_UP: u16 = 0x0008;
pub const QVR_GC_Z: u16 = 0x0010;
pub const QVR_GC_R: u16 = 0x0020;
pub const QVR_GC_L: u16 = 0x0040;
pub const QVR_GC_A: u16 = 0x0100;
pub const QVR_GC_B: u16 = 0x0200;
pub const QVR_GC_X: u16 = 0x0400;
pub const QVR_GC_Y: u16 = 0x0800;
pub const QVR_GC_START: u16 = 0x1000;
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct qvr_gc_pad {
    pub buttons: u16,
    pub stick_x: i8,
    pub stick_y: i8,
    pub substick_x: i8,
    pub substick_y: i8,
    pub trigger_l: u8,
    pub trigger_r: u8,
}

// ------------------------------------------------------------------ telemetry
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct qvr_telemetry_stats {
    pub frames: u64,
    pub missed_frames: u64,
    pub avg_frame_ms: f64,
    pub max_frame_ms: f64,
    pub avg_pose_to_submit_us: f64,
    pub max_pose_to_submit_us: f64,
}

// ------------------------------------------------------------------ layers (0.2)
pub type qvr_layer_kind = u32;
pub const QVR_LAYER_QUAD: qvr_layer_kind = 1;
pub const QVR_LAYER_THEATER: qvr_layer_kind = 2;
pub const QVR_LAYER_LASER: qvr_layer_kind = 3;
pub const QVR_LAYER_CROSSHAIR: qvr_layer_kind = 4;
pub const QVR_SPACE_WORLD: u32 = 0;
pub const QVR_SPACE_HEAD: u32 = 1;
pub const QVR_SPACE_FOLLOW: u32 = 2;
pub type qvr_ray_source = u32;
pub const QVR_RAY_LEFT_HAND: qvr_ray_source = 0;
pub const QVR_RAY_RIGHT_HAND: qvr_ray_source = 1;
pub const QVR_RAY_HEAD: qvr_ray_source = 2;
pub const QVR_LAYER_FLAG_OPAQUE: u32 = 1 << 0;
pub const QVR_LAYER_FLAG_PREMULTIPLIED: u32 = 1 << 1;
pub const QVR_LAYER_FLAG_EXCLUSIVE: u32 = 1 << 2;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct qvr_layer_create_info {
    pub struct_size: u32,
    pub kind: u32,
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub flags: u32,
    pub order: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct qvr_layer_params {
    pub struct_size: u32,
    pub visible: i32,
    pub space: u32,
    pub pose: qvr_pose,
    pub size: [f32; 2],
    pub distance: f32,
    pub height_offset: f32,
    pub follow_angle_deg: f32,
    pub follow_speed: f32,
    pub source: i32,
    pub angular_size_deg: f32,
    pub width: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct qvr_pointer {
    pub struct_size: u32,
    pub hit: i32,
    pub u: f32,
    pub v: f32,
    pub px: f32,
    pub py: f32,
    pub distance: f32,
    pub point: [f32; 3],
    pub pressed: i32,
    pub just_pressed: i32,
    pub just_released: i32,
    pub scroll: f32,
}

// ------------------------------------------------------------------ comfort (0.2)
pub type qvr_turn_mode = u32;
pub const QVR_TURN_OFF: qvr_turn_mode = 0;
pub const QVR_TURN_SNAP: qvr_turn_mode = 1;
pub const QVR_TURN_SMOOTH: qvr_turn_mode = 2;
pub const QVR_MOVE_HEAD: u32 = 0;
pub const QVR_MOVE_HAND: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct qvr_comfort {
    pub struct_size: u32,
    pub enabled: i32,
    pub turn_mode: u32,
    pub snap_degrees: f32,
    pub smooth_degrees_per_s: f32,
    pub apply_turn_to_view: i32,
    pub consume_turn_stick: i32,
    pub vignette: i32,
    pub vignette_strength: f32,
    pub move_mode: u32,
    pub move_hand: i32,
    pub move_speed: f32,
    pub standing: i32,
    pub height_offset: f32,
}
impl Default for qvr_comfort {
    /// Same values as `qvr_comfort_init`.
    fn default() -> Self {
        qvr_comfort {
            struct_size: size_of::<Self>() as u32,
            enabled: 0,
            turn_mode: QVR_TURN_SNAP,
            snap_degrees: 45.0,
            smooth_degrees_per_s: 120.0,
            apply_turn_to_view: 1,
            consume_turn_stick: 1,
            vignette: 1,
            vignette_strength: 0.6,
            move_mode: QVR_MOVE_HEAD,
            move_hand: 0,
            move_speed: 2.5,
            standing: 0,
            height_offset: 0.0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct qvr_comfort_state {
    pub struct_size: u32,
    pub turn_delta_rad: f32,
    pub total_turn_rad: f32,
    pub move_velocity: [f32; 3],
    pub vignette: f32,
    pub snap_count: u32,
}

pub const QVR_COMFORT_SUPPRESS_VIGNETTE: u32 = 0x1;
pub const QVR_COMFORT_SUPPRESS_TURN: u32 = 0x2;
pub const QVR_COMFORT_SUPPRESS_MOVE: u32 = 0x4;
pub const QVR_COMFORT_SUPPRESS_MENU: u32 = 0x7;

// ------------------------------------------------------------------ vr.ini config (0.2)
pub const QVR_CONFIG_MAX_BINDINGS: usize = 32;
pub const QVR_CONFIG_MAX_EXTRA: usize = 64;
pub const QVR_CONFIG_EXTRA_REMOVED: u32 = 1 << 0;
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct qvr_config_binding {
    pub source: [c_char; 16],
    pub target: [c_char; 48],
}
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct qvr_config_extra {
    pub section: [c_char; 32],
    pub key: [c_char; 64],
    pub value: [c_char; 156],
    pub flags: u32,
}
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct qvr_config {
    pub struct_size: u32,
    pub comfort: qvr_comfort,
    pub haptics_scale: f32,
    pub eye_scale: f32,
    pub mapper: qvr_mapper_config,
    pub binding_count: u32,
    pub bindings: [qvr_config_binding; QVR_CONFIG_MAX_BINDINGS],
    pub msaa: u32,
    pub extra_count: u32,
    pub extra: [qvr_config_extra; QVR_CONFIG_MAX_EXTRA],
    pub zero_turn_stick_y: i32,
}
pub const QVR_EYE_SCALE_MIN: f32 = 0.7;
pub const QVR_EYE_SCALE_MAX: f32 = 1.5;

// ------------------------------------------------------------------ 0.3 / 0.2.x extras
pub type qvr_log_level = i32;
pub const QVR_LOG_DEBUG: qvr_log_level = 0;
pub const QVR_LOG_INFO: qvr_log_level = 1;
pub const QVR_LOG_WARN: qvr_log_level = 2;
pub const QVR_LOG_ERROR: qvr_log_level = 3;
pub const QVR_LOG_OFF: qvr_log_level = 4;
pub type qvr_log_fn = Option<unsafe extern "C" fn(level: c_int, message: *const c_char, user: *mut c_void)>;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct qvr_listener {
    pub struct_size: u32,
    pub valid: i32,
    pub position: [f32; 3],
    pub forward: [f32; 3],
    pub up: [f32; 3],
    pub right: [f32; 3],
    pub velocity: [f32; 3],
    pub time_s: f64,
}
pub const QVR_LISTENER_FLIP_X: u32 = 1 << 0;
pub const QVR_LISTENER_FLIP_Y: u32 = 1 << 1;
pub const QVR_LISTENER_FLIP_Z: u32 = 1 << 2;
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct qvr_listener_opts {
    pub struct_size: u32,
    pub flags: u32,
    pub scale: f32,
    pub origin: [f32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct qvr_input_snapshot {
    pub struct_size: u32,
    pub poll_count: u64,
    pub pad: qvr_pad_state,
    pub events: u32,
    pub events_since_last_read: u32,
    pub touch: qvr_touch_state,
}
impl Default for qvr_input_snapshot {
    fn default() -> Self {
        qvr_input_snapshot { struct_size: size_of::<Self>() as u32, poll_count: 0, pad: qvr_pad_state::default(), events: 0, events_since_last_read: 0, touch: qvr_touch_state::default() }
    }
}

pub const QVR_HEAD_ORIENTATION_VALID: u32 = 1 << 0;
pub const QVR_HEAD_POSITION_VALID: u32 = 1 << 1;
pub const QVR_HEAD_ORIENTATION_TRACKED: u32 = 1 << 2;
pub const QVR_HEAD_POSITION_TRACKED: u32 = 1 << 3;
pub const QVR_HEAD_FROM_EYES: u32 = 1 << 4;
pub const QVR_HEAD_VALID: u32 = QVR_HEAD_ORIENTATION_VALID | QVR_HEAD_POSITION_VALID;
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct qvr_head_pose {
    pub struct_size: u32,
    pub flags: u32,
    pub pose: qvr_pose,
    pub display_time_ns: i64,
}
impl Default for qvr_head_pose {
    fn default() -> Self {
        qvr_head_pose { struct_size: size_of::<Self>() as u32, flags: 0, pose: qvr_pose::default(), display_time_ns: 0 }
    }
}

pub const QVR_XINPUT_ANY: u32 = 0xFFFF_FFFF;
pub const QVR_XINPUT_FORCE_ENABLE: u32 = 1;
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct qvr_xinput_merge_opts {
    pub struct_size: u32,
    pub user_index: u32,
    pub left_deadzone: f32,
    pub right_deadzone: f32,
    pub trigger_deadzone: f32,
    pub flags: u32,
}
impl Default for qvr_xinput_merge_opts {
    /// Same values as `qvr_xinput_merge_opts_init` (XInput SDK deadzones).
    fn default() -> Self {
        qvr_xinput_merge_opts { struct_size: size_of::<Self>() as u32, user_index: QVR_XINPUT_ANY, left_deadzone: 7849.0 / 32767.0, right_deadzone: 8689.0 / 32767.0, trigger_deadzone: 30.0 / 255.0, flags: 0 }
    }
}
/// XINPUT_GAMEPAD values.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct qvr_xinput_raw {
    pub buttons: u16,
    pub lt: u8,
    pub rt: u8,
    pub lx: i16,
    pub ly: i16,
    pub rx: i16,
    pub ry: i16,
}

// ------------------------------------------------------------------ raw functions
/// Raw `extern "C"` functions of `questvr.h` (0.2.9). Only present when the dist is linked (`linked()`).
/// Threading (header): everything for one context from the render thread, except the snapshot getters
/// (`qvr_get_touch`, `qvr_get_listener*`, `qvr_get_latched_views`, `qvr_get_session_state`, `qvr_get_input_snapshot`,
/// `qvr_get_head_pose`, ...). Standalone mapper / merge / math / config helpers need no context.
#[cfg(questvr_linked)]
pub mod ffi {
    use super::*;

    unsafe extern "C" {
        // version / diagnostics
        pub fn qvr_get_api_version() -> u32;
        pub fn qvr_get_version_string() -> *const c_char;
        pub fn qvr_result_string(r: qvr_result) -> *const c_char;
        pub fn qvr_last_error(ctx: *const qvr_context) -> *const c_char;
        pub fn qvr_set_log_callback(fn_or_null: qvr_log_fn, user: *mut c_void, min_level: c_int);

        // create / destroy (these load the OpenXR runtime: never call them without XR_RUNTIME_JSON + QVR_REQUIRE_RUNTIME)
        pub fn qvr_create_info_init(info: *mut qvr_create_info);
        pub fn qvr_create(info: *const qvr_create_info, out_ctx: *mut *mut qvr_context) -> qvr_result;
        pub fn qvr_destroy(ctx: *mut qvr_context);
        pub fn qvr_get_system_info(ctx: *const qvr_context, out: *mut qvr_system_info) -> qvr_result;
        pub fn qvr_check_runtime_guard(create_flags: u32, msg: *mut c_char, msg_size: u32) -> qvr_result;
        pub fn qvr_runtime_guard_mode_from_string(value: *const c_char) -> u32;

        // session / events
        pub fn qvr_poll_event(ctx: *mut qvr_context, ev: *mut qvr_event) -> c_int;
        pub fn qvr_get_session_state(ctx: *const qvr_context) -> qvr_session_state;
        pub fn qvr_is_session_running(ctx: *const qvr_context) -> c_int;
        pub fn qvr_request_exit(ctx: *mut qvr_context) -> qvr_result;

        // frame loop
        pub fn qvr_begin_frame(ctx: *mut qvr_context, out: *mut qvr_frame) -> qvr_result;
        pub fn qvr_latch_views(ctx: *mut qvr_context, out: *mut qvr_views) -> qvr_result;
        pub fn qvr_latch_eye(ctx: *mut qvr_context, eye: u32, out: *mut qvr_views) -> qvr_result;
        pub fn qvr_relatch_views(ctx: *mut qvr_context, out: *mut qvr_views) -> qvr_result;
        pub fn qvr_get_latched_views(ctx: *const qvr_context, out: *mut qvr_views) -> qvr_result;
        pub fn qvr_set_submit_views(ctx: *mut qvr_context, views: *const qvr_views) -> qvr_result;
        pub fn qvr_get_submitted_views(ctx: *const qvr_context, out: *mut qvr_views) -> qvr_result;
        pub fn qvr_acquire_eye(ctx: *mut qvr_context, eye: u32, out: *mut qvr_eye_target) -> qvr_result;
        pub fn qvr_release_eye(ctx: *mut qvr_context, eye: u32) -> qvr_result;
        pub fn qvr_end_info_init(info: *mut qvr_end_info);
        pub fn qvr_end_frame(ctx: *mut qvr_context, info: *const qvr_end_info) -> qvr_result;
        pub fn qvr_resubmit_last(ctx: *mut qvr_context) -> qvr_result;
        pub fn qvr_get_resubmit_count(ctx: *const qvr_context) -> u64;
        pub fn qvr_get_eye_fov(ctx: *const qvr_context, eye: u32, out: *mut qvr_fov) -> qvr_result;
        pub fn qvr_get_head_pose(ctx: *const qvr_context, out: *mut qvr_head_pose) -> qvr_result;

        // matrices (no context)
        pub fn qvr_make_projection(fov: *const qvr_fov, near_z: f32, far_z: f32, flags: u32, out: *mut f32);
        pub fn qvr_make_view_matrix(eye_pose: *const qvr_pose, flags: u32, out: *mut f32);
        pub fn qvr_pose_to_matrix(pose: *const qvr_pose, flags: u32, out: *mut f32);

        // input: Touch -> virtual pad
        pub fn qvr_mapper_config_init(cfg: *mut qvr_mapper_config);
        pub fn qvr_mapper_create(cfg_or_null: *const qvr_mapper_config) -> *mut qvr_mapper;
        pub fn qvr_mapper_destroy(m: *mut qvr_mapper);
        pub fn qvr_mapper_reset_bindings(m: *mut qvr_mapper);
        pub fn qvr_mapper_set_binding(m: *mut qvr_mapper, src: qvr_source, target: u32) -> qvr_result;
        pub fn qvr_mapper_get_binding(m: *const qvr_mapper, src: qvr_source) -> u32;
        pub fn qvr_mapper_set_binding_by_name(m: *mut qvr_mapper, source: *const c_char, target: *const c_char) -> qvr_result;
        pub fn qvr_mapper_update(m: *mut qvr_mapper, input: *const qvr_touch_state, now_seconds: f64, out_pad: *mut qvr_pad_state, out_events: *mut u32);
        pub fn qvr_mapper_set_chord(m: *mut qvr_mapper, slot: u32, source_mask: u32, target: u32) -> qvr_result;
        pub fn qvr_mapper_get_chord(m: *const qvr_mapper, slot: u32, source_mask: *mut u32, target: *mut u32) -> qvr_result;
        pub fn qvr_mapper_set_chord_by_name(m: *mut qvr_mapper, slot: u32, sources: *const c_char, targets: *const c_char) -> qvr_result;
        pub fn qvr_mapper_set_chord_hold(m: *mut qvr_mapper, slot: u32, hold_ms: u32) -> qvr_result;
        pub fn qvr_mapper_get_chord_hold(m: *const qvr_mapper, slot: u32, hold_ms: *mut u32) -> qvr_result;
        pub fn qvr_mapper_set_dpad_options(m: *mut qvr_mapper, threshold: f32, four_way: c_int) -> qvr_result;
        pub fn qvr_mapper_get_dpad_options(m: *const qvr_mapper, threshold: *mut f32, four_way: *mut c_int);
        pub fn qvr_mapper_set_rthumb_on_press(m: *mut qvr_mapper, on: c_int);
        pub fn qvr_mapper_get_rthumb_on_press(m: *const qvr_mapper) -> c_int;
        pub fn qvr_mapper_set_recenter_hold_enabled(m: *mut qvr_mapper, enabled: c_int);
        pub fn qvr_mapper_get_recenter_hold_enabled(m: *const qvr_mapper) -> c_int;
        pub fn qvr_pad_to_gc(pad: *const qvr_pad_state, out: *mut qvr_gc_pad);
        pub fn qvr_poll_input(ctx: *mut qvr_context, out_pad: *mut qvr_pad_state, out_events: *mut u32) -> qvr_result;
        pub fn qvr_get_touch(ctx: *const qvr_context, out: *mut qvr_touch_state) -> qvr_result;
        pub fn qvr_get_mapper(ctx: *mut qvr_context) -> *mut qvr_mapper;
        pub fn qvr_get_input_snapshot(ctx: *mut qvr_context, out: *mut qvr_input_snapshot) -> qvr_result;
        pub fn qvr_set_recenter_hold_enabled(ctx: *mut qvr_context, enabled: c_int) -> qvr_result;
        pub fn qvr_get_recenter_hold_enabled(ctx: *const qvr_context) -> c_int;

        // real XInput pad + Touch (0.2.7)
        pub fn qvr_xinput_merge_opts_init(opts: *mut qvr_xinput_merge_opts);
        pub fn qvr_merge_xinput(inout: *mut qvr_pad_state, opts_or_null: *const qvr_xinput_merge_opts, out_user_index_or_null: *mut u32) -> qvr_result;
        pub fn qvr_pad_from_xinput(raw: *const qvr_xinput_raw, opts_or_null: *const qvr_xinput_merge_opts, out: *mut qvr_pad_state) -> qvr_result;
        pub fn qvr_pad_merge(inout: *mut qvr_pad_state, other: *const qvr_pad_state);

        // haptics, recenter
        pub fn qvr_haptic(ctx: *mut qvr_context, hand: c_int, amplitude: f32, duration_s: f32, frequency_hz: f32) -> qvr_result;
        pub fn qvr_haptic_stop(ctx: *mut qvr_context, hand: c_int) -> qvr_result;
        pub fn qvr_rumble(ctx: *mut qvr_context, low_motor: f32, high_motor: f32, duration_s: f32) -> qvr_result;
        pub fn qvr_set_haptics_scale(ctx: *mut qvr_context, scale: f32);
        pub fn qvr_recenter(ctx: *mut qvr_context) -> qvr_result;

        // telemetry
        pub fn qvr_get_telemetry(ctx: *const qvr_context, out: *mut qvr_telemetry_stats) -> qvr_result;
        pub fn qvr_flush_telemetry(ctx: *mut qvr_context);
        pub fn qvr_telemetry_marker(ctx: *mut qvr_context, event: *const c_char);

        // layers, fades
        pub fn qvr_layer_create_info_init(info: *mut qvr_layer_create_info, kind: qvr_layer_kind);
        pub fn qvr_layer_params_init(p: *mut qvr_layer_params, kind: qvr_layer_kind);
        pub fn qvr_layer_create(ctx: *mut qvr_context, info: *const qvr_layer_create_info, out: *mut *mut qvr_layer) -> qvr_result;
        pub fn qvr_layer_destroy(layer: *mut qvr_layer);
        pub fn qvr_layer_set_params(layer: *mut qvr_layer, p: *const qvr_layer_params) -> qvr_result;
        pub fn qvr_layer_get_params(layer: *const qvr_layer, out: *mut qvr_layer_params) -> qvr_result;
        pub fn qvr_layer_set_visible(layer: *mut qvr_layer, visible: c_int) -> qvr_result;
        pub fn qvr_layer_set_texture(layer: *mut qvr_layer, game_texture: usize) -> qvr_result;
        pub fn qvr_layer_upload_rgba(layer: *mut qvr_layer, rgba8: *const c_void) -> qvr_result;
        pub fn qvr_layer_fill(layer: *mut qvr_layer, r: f32, g: f32, b: f32, a: f32) -> qvr_result;
        pub fn qvr_layer_acquire(layer: *mut qvr_layer, out: *mut qvr_eye_target) -> qvr_result;
        pub fn qvr_layer_release(layer: *mut qvr_layer) -> qvr_result;
        pub fn qvr_layer_get_world_pose(layer: *const qvr_layer, out_pose: *mut qvr_pose, out_size: *mut f32) -> c_int;
        pub fn qvr_pointer_update(ctx: *mut qvr_context, panel: *const qvr_layer, source: qvr_ray_source, laser: *mut qvr_layer, crosshair: *mut qvr_layer, out: *mut qvr_pointer) -> qvr_result;
        pub fn qvr_fade_to(ctx: *mut qvr_context, alpha: f32, seconds: f32) -> qvr_result;
        pub fn qvr_fade_set_color(ctx: *mut qvr_context, r: f32, g: f32, b: f32);
        pub fn qvr_get_fade(ctx: *const qvr_context) -> f32;
        pub fn qvr_set_wall_penetration(ctx: *mut qvr_context, meters: f32);
        pub fn qvr_set_wall_fade_range(ctx: *mut qvr_context, full_m: f32);
        pub fn qvr_scene_visible(ctx: *const qvr_context) -> c_int;

        // comfort
        pub fn qvr_comfort_init(c: *mut qvr_comfort);
        pub fn qvr_set_comfort(ctx: *mut qvr_context, c: *const qvr_comfort) -> qvr_result;
        pub fn qvr_get_comfort(ctx: *const qvr_context, out: *mut qvr_comfort) -> qvr_result;
        pub fn qvr_get_comfort_state(ctx: *const qvr_context, out: *mut qvr_comfort_state) -> qvr_result;
        pub fn qvr_comfort_turn(ctx: *mut qvr_context, radians: f32) -> qvr_result;
        pub fn qvr_set_turn_stick_zero_y(ctx: *mut qvr_context, zero: c_int) -> qvr_result;
        pub fn qvr_get_turn_stick_zero_y(ctx: *const qvr_context) -> c_int;
        pub fn qvr_set_artificial_motion(ctx: *mut qvr_context, amount: f32);
        pub fn qvr_comfort_suppress(ctx: *mut qvr_context, flags: u32);
        pub fn qvr_comfort_get_suppress(ctx: *const qvr_context) -> u32;

        // vr.ini config
        pub fn qvr_config_init(cfg: *mut qvr_config);
        pub fn qvr_config_load(path: *const c_char, cfg: *mut qvr_config) -> qvr_result;
        pub fn qvr_config_save(path: *const c_char, cfg: *const qvr_config) -> qvr_result;
        pub fn qvr_config_apply_to_create_info(cfg: *const qvr_config, ci: *mut qvr_create_info);
        pub fn qvr_apply_config(ctx: *mut qvr_context, cfg: *const qvr_config) -> qvr_result;
        pub fn qvr_clamp_eye_scale(scale: f32) -> f32;
        pub fn qvr_config_set_extra(cfg: *mut qvr_config, section: *const c_char, key: *const c_char, value_or_null_to_remove: *const c_char) -> qvr_result;
        pub fn qvr_config_get_extra(cfg: *const qvr_config, section: *const c_char, key: *const c_char) -> *const c_char;
        pub fn qvr_config_get_extra_float(cfg: *const qvr_config, section: *const c_char, key: *const c_char, fallback: f32) -> f32;
        pub fn qvr_config_set_extra_float(cfg: *mut qvr_config, section: *const c_char, key: *const c_char, value: f32) -> qvr_result;
        pub fn qvr_config_set_recenter_hold_enabled(cfg: *mut qvr_config, enabled: c_int) -> qvr_result;
        pub fn qvr_config_get_recenter_hold_enabled(cfg: *const qvr_config) -> c_int;
        pub fn qvr_config_set_mapper_option(cfg: *mut qvr_config, key: *const c_char, value_or_null: *const c_char) -> qvr_result;
        pub fn qvr_config_get_mapper_option(cfg: *const qvr_config, key: *const c_char) -> *const c_char;

        // audio listener
        pub fn qvr_get_listener(ctx: *const qvr_context, out: *mut qvr_listener) -> qvr_result;
        pub fn qvr_listener_opts_init(opts: *mut qvr_listener_opts);
        pub fn qvr_get_listener_ex(ctx: *const qvr_context, opts: *const qvr_listener_opts, out: *mut qvr_listener) -> qvr_result;
    }
}

// ------------------------------------------------------------------ mapper trait + backends
/// A Touch -> virtual pad mapper (the questvr one over FFI, or [`soft::SoftMapper`]).
pub trait TouchMapper: Send + Sync {
    /// One update: raw Touch state at `now_seconds` (any monotonic clock) -> (pad, QVR_MAPPER_EVT_* bits).
    fn update(&mut self, touch: &qvr_touch_state, now_seconds: f64) -> (qvr_pad_state, u32);
    /// `slot` 0..4, sources like "x+y" / "l_grip+r_grip", targets like "start" / "modmenu" / "none".
    fn set_chord_by_name(&mut self, slot: u32, sources: &str, targets: &str) -> qvr_result;
    /// chord fires only after all its sources were held `hold_ms` (0 = on the press).
    fn set_chord_hold(&mut self, slot: u32, hold_ms: u32) -> qvr_result;
    /// R3 hold -> QVR_MAPPER_EVT_RECENTER (default on).
    fn set_recenter_hold_enabled(&mut self, enabled: bool);
    /// vr.ini style remap ("r_grip", "a").
    fn set_binding_by_name(&mut self, source: &str, target: &str) -> qvr_result;
    /// "questvr" (FFI) or "soft" (pure Rust)
    fn backend(&self) -> &'static str;
}

/// The questvr mapper when the dist is linked, else the pure-Rust one.
pub fn new_mapper(cfg: &qvr_mapper_config) -> Box<dyn TouchMapper> {
    #[cfg(questvr_linked)]
    if let Some(m) = Mapper::new(Some(cfg)) {
        return Box::new(m);
    }
    Box::new(soft::SoftMapper::new(cfg))
}

/// Safe owner of a standalone questvr `qvr_mapper` (no context, no runtime).
#[cfg(questvr_linked)]
pub struct Mapper {
    raw: core::ptr::NonNull<qvr_mapper>,
}

// SAFETY: a standalone qvr_mapper is plain heap state with no thread affinity (it is not tied to a context or the render
// thread); every mutation goes through &mut self, the getters only read.
#[cfg(questvr_linked)]
unsafe impl Send for Mapper {}
#[cfg(questvr_linked)]
unsafe impl Sync for Mapper {}

#[cfg(questvr_linked)]
impl Mapper {
    pub fn new(cfg: Option<&qvr_mapper_config>) -> Option<Mapper> {
        let p = cfg.map_or(core::ptr::null(), |c| c as *const qvr_mapper_config);
        // SAFETY: cfg is a valid qvr_mapper_config (struct_size set) or null.
        core::ptr::NonNull::new(unsafe { ffi::qvr_mapper_create(p) }).map(|raw| Mapper { raw })
    }
    pub fn as_ptr(&self) -> *mut qvr_mapper {
        self.raw.as_ptr()
    }
    pub fn binding(&self, src: qvr_source) -> u32 {
        // SAFETY: live mapper
        unsafe { ffi::qvr_mapper_get_binding(self.raw.as_ptr(), src) }
    }
    pub fn set_binding(&mut self, src: qvr_source, target: u32) -> qvr_result {
        // SAFETY: live mapper
        unsafe { ffi::qvr_mapper_set_binding(self.raw.as_ptr(), src, target) }
    }
    pub fn chord(&self, slot: u32) -> Option<(u32, u32, u32)> {
        let (mut mask, mut target, mut hold) = (0u32, 0u32, 0u32);
        // SAFETY: live mapper, valid out pointers
        let r = unsafe { ffi::qvr_mapper_get_chord(self.raw.as_ptr(), slot, &mut mask, &mut target) };
        // SAFETY: as above
        let h = unsafe { ffi::qvr_mapper_get_chord_hold(self.raw.as_ptr(), slot, &mut hold) };
        (r == QVR_OK && h == QVR_OK).then_some((mask, target, hold))
    }
    pub fn recenter_hold_enabled(&self) -> bool {
        // SAFETY: live mapper
        unsafe { ffi::qvr_mapper_get_recenter_hold_enabled(self.raw.as_ptr()) != 0 }
    }
    pub fn reset_bindings(&mut self) {
        // SAFETY: live mapper
        unsafe { ffi::qvr_mapper_reset_bindings(self.raw.as_ptr()) }
    }
}

#[cfg(questvr_linked)]
fn cstr(s: &str) -> Option<std::ffi::CString> {
    std::ffi::CString::new(s).ok()
}

#[cfg(questvr_linked)]
impl TouchMapper for Mapper {
    fn update(&mut self, touch: &qvr_touch_state, now_seconds: f64) -> (qvr_pad_state, u32) {
        let mut pad = qvr_pad_state::default();
        let mut ev = 0u32;
        let mut t = *touch;
        t.struct_size = size_of::<qvr_touch_state>() as u32;
        // SAFETY: live mapper, valid in/out pointers
        unsafe { ffi::qvr_mapper_update(self.raw.as_ptr(), &t, now_seconds, &mut pad, &mut ev) };
        (pad, ev)
    }
    fn set_chord_by_name(&mut self, slot: u32, sources: &str, targets: &str) -> qvr_result {
        let (Some(s), Some(t)) = (cstr(sources), cstr(targets)) else { return QVR_ERR_INVALID_ARG };
        // SAFETY: live mapper, NUL-terminated strings
        unsafe { ffi::qvr_mapper_set_chord_by_name(self.raw.as_ptr(), slot, s.as_ptr(), t.as_ptr()) }
    }
    fn set_chord_hold(&mut self, slot: u32, hold_ms: u32) -> qvr_result {
        // SAFETY: live mapper
        unsafe { ffi::qvr_mapper_set_chord_hold(self.raw.as_ptr(), slot, hold_ms) }
    }
    fn set_recenter_hold_enabled(&mut self, enabled: bool) {
        // SAFETY: live mapper
        unsafe { ffi::qvr_mapper_set_recenter_hold_enabled(self.raw.as_ptr(), enabled as c_int) }
    }
    fn set_binding_by_name(&mut self, source: &str, target: &str) -> qvr_result {
        let (Some(s), Some(t)) = (cstr(source), cstr(target)) else { return QVR_ERR_INVALID_ARG };
        // SAFETY: live mapper, NUL-terminated strings
        unsafe { ffi::qvr_mapper_set_binding_by_name(self.raw.as_ptr(), s.as_ptr(), t.as_ptr()) }
    }
    fn backend(&self) -> &'static str {
        "questvr"
    }
}

#[cfg(questvr_linked)]
impl Drop for Mapper {
    fn drop(&mut self) {
        // SAFETY: created by qvr_mapper_create, destroyed once
        unsafe { ffi::qvr_mapper_destroy(self.raw.as_ptr()) }
    }
}

/// `qvr_pad_merge` in Rust (same rules, no FFI): buttons OR, triggers max, each stick axis takes the value further
/// from centre (ties keep `inout`).
pub fn pad_merge(inout: &mut qvr_pad_state, other: &qvr_pad_state) {
    let far = |a: f32, b: f32| if b.abs() > a.abs() { b } else { a };
    inout.buttons |= other.buttons;
    inout.lt = inout.lt.max(other.lt);
    inout.rt = inout.rt.max(other.rt);
    inout.lx = far(inout.lx, other.lx);
    inout.ly = far(inout.ly, other.ly);
    inout.rx = far(inout.rx, other.rx);
    inout.ry = far(inout.ry, other.ry);
}

/// Radial stick deadzone rescaled to 0..1 (the mapper's `stick_deadzone` rule).
pub fn stick_deadzone(x: f32, y: f32, dz: f32) -> (f32, f32) {
    let m = (x * x + y * y).sqrt();
    if !m.is_finite() || m <= dz || dz >= 1.0 {
        return (0.0, 0.0);
    }
    let s = ((m - dz) / (1.0 - dz)).min(1.0) / m;
    (x * s, y * s)
}

pub mod soft {
    //! Pure-Rust Touch mapper with questvr 0.2.9's defaults (INTEGRATION.md 5): sticks -> sticks, triggers -> LT/RT,
    //! grips -> LB/RB, A/B/X/Y -> A/B/X/Y, stick clicks -> LTHUMB/RTHUMB; Menu short press = START pulse, held
    //! `menu_hold_seconds` = MODMENU event; R3 short = RTHUMB pulse, held `recenter_hold_seconds` = RECENTER event;
    //! chords (two or more sources -> target, optional hold) take their sources' own bindings, the Menu hold and the R3
    //! hold off until each source is released.
    use super::*;

    const SOURCE_NAMES: [&str; QVR_SRC_COUNT as usize] = ["l_stick", "r_stick", "l_trigger", "r_trigger", "l_grip", "r_grip", "x", "y", "a", "b", "l_thumb", "r_thumb", "menu"];

    pub fn source_from_name(name: &str) -> Option<qvr_source> {
        SOURCE_NAMES.iter().position(|n| n.eq_ignore_ascii_case(name.trim())).map(|i| i as qvr_source)
    }

    /// One target name ("a", "lb", "start", "modmenu", "lt", "lstick", "dpad", "none", ...) -> target bits.
    pub fn target_from_name(name: &str) -> Option<u32> {
        Some(match name.trim().to_ascii_lowercase().as_str() {
            "none" => QVR_TARGET_NONE,
            "a" => QVR_PAD_A,
            "b" => QVR_PAD_B,
            "x" => QVR_PAD_X,
            "y" => QVR_PAD_Y,
            "lb" => QVR_PAD_LB,
            "rb" => QVR_PAD_RB,
            "start" => QVR_PAD_START,
            "back" | "select" => QVR_PAD_BACK,
            "lthumb" | "l_thumb" | "l3" => QVR_PAD_LTHUMB,
            "rthumb" | "r_thumb" | "r3" => QVR_PAD_RTHUMB,
            "up" | "dpad_up" => QVR_PAD_DPAD_UP,
            "down" | "dpad_down" => QVR_PAD_DPAD_DOWN,
            "left" | "dpad_left" => QVR_PAD_DPAD_LEFT,
            "right" | "dpad_right" => QVR_PAD_DPAD_RIGHT,
            "lt" => QVR_TARGET_AXIS_LT,
            "rt" => QVR_TARGET_AXIS_RT,
            "lstick" | "l_stick" => QVR_TARGET_STICK_L,
            "rstick" | "r_stick" => QVR_TARGET_STICK_R,
            "dpad" => QVR_TARGET_DPAD,
            "modmenu" => QVR_TARGET_MODMENU,
            _ => return None,
        })
    }

    fn targets_from_names(s: &str) -> Option<u32> {
        s.split('+').try_fold(0u32, |acc, n| target_from_name(n).map(|t| acc | t))
    }

    pub fn default_bindings() -> [u32; QVR_SRC_COUNT as usize] {
        [QVR_TARGET_STICK_L, QVR_TARGET_STICK_R, QVR_TARGET_AXIS_LT, QVR_TARGET_AXIS_RT, QVR_PAD_LB, QVR_PAD_RB, QVR_PAD_X, QVR_PAD_Y, QVR_PAD_A, QVR_PAD_B, QVR_PAD_LTHUMB, QVR_PAD_RTHUMB, QVR_PAD_START]
    }

    #[derive(Clone, Copy, Debug, Default)]
    struct Chord {
        mask: u32,
        target: u32,
        hold_ms: u32,
        since: Option<f64>,
        active: bool,
    }

    #[derive(Clone, Copy, Debug, Default)]
    struct Hold {
        since: Option<f64>,
        /// hold fired, or cancelled by a chord: no pulse on release
        done: bool,
    }

    #[derive(Clone, Debug)]
    pub struct SoftMapper {
        cfg: qvr_mapper_config,
        bindings: [u32; QVR_SRC_COUNT as usize],
        chords: [Chord; QVR_MAPPER_MAX_CHORDS as usize],
        recenter_hold: bool,
        dpad_threshold: f32,
        menu: Hold,
        rthumb: Hold,
        /// sources whose own bindings are off until released (after a chord)
        suppressed: u32,
        /// (bits, until) short-press pulses
        pulses: Vec<(u32, f64)>,
    }

    impl SoftMapper {
        pub fn new(cfg: &qvr_mapper_config) -> SoftMapper {
            SoftMapper {
                cfg: *cfg,
                bindings: default_bindings(),
                chords: [Chord::default(); QVR_MAPPER_MAX_CHORDS as usize],
                recenter_hold: true,
                dpad_threshold: 0.5,
                menu: Hold::default(),
                rthumb: Hold::default(),
                suppressed: 0,
                pulses: Vec::new(),
            }
        }
        pub fn set_chord(&mut self, slot: u32, mask: u32, target: u32) -> qvr_result {
            let Some(c) = self.chords.get_mut(slot as usize) else { return QVR_ERR_INVALID_ARG };
            let hold = if target == QVR_TARGET_NONE { 0 } else { c.hold_ms };
            *c = Chord { mask: if target == QVR_TARGET_NONE { 0 } else { mask }, target, hold_ms: hold, since: None, active: false };
            QVR_OK
        }

        fn held_mask(&self, t: &qvr_touch_state) -> u32 {
            let thr = self.cfg.digital_threshold;
            let dz = self.cfg.stick_deadzone;
            let mut m = 0u32;
            for (src, hand) in [(QVR_SRC_L_STICK, 0), (QVR_SRC_R_STICK, 1)] {
                let s = t.stick[hand];
                if (s[0] * s[0] + s[1] * s[1]).sqrt() > dz {
                    m |= qvr_src_bit(src);
                }
            }
            for (src, v) in [(QVR_SRC_L_TRIGGER, t.trigger[0]), (QVR_SRC_R_TRIGGER, t.trigger[1]), (QVR_SRC_L_GRIP, t.grip[0]), (QVR_SRC_R_GRIP, t.grip[1])] {
                if v >= thr {
                    m |= qvr_src_bit(src);
                }
            }
            for (src, b) in [(QVR_SRC_X, QVR_TOUCH_X), (QVR_SRC_Y, QVR_TOUCH_Y), (QVR_SRC_A, QVR_TOUCH_A), (QVR_SRC_B, QVR_TOUCH_B), (QVR_SRC_L_THUMB, QVR_TOUCH_LTHUMB), (QVR_SRC_R_THUMB, QVR_TOUCH_RTHUMB), (QVR_SRC_MENU, QVR_TOUCH_MENU)] {
                if t.buttons & b != 0 {
                    m |= qvr_src_bit(src);
                }
            }
            m
        }

        fn apply_target(&self, pad: &mut qvr_pad_state, target: u32, analog: f32, stick: (f32, f32)) {
            pad.buttons |= target & QVR_PAD_ALL;
            if target & QVR_TARGET_AXIS_LT != 0 {
                pad.lt = pad.lt.max(analog);
            }
            if target & QVR_TARGET_AXIS_RT != 0 {
                pad.rt = pad.rt.max(analog);
            }
            let far = |a: f32, b: f32| if b.abs() > a.abs() { b } else { a };
            if target & QVR_TARGET_STICK_L != 0 {
                pad.lx = far(pad.lx, stick.0);
                pad.ly = far(pad.ly, stick.1);
            }
            if target & QVR_TARGET_STICK_R != 0 {
                pad.rx = far(pad.rx, stick.0);
                pad.ry = far(pad.ry, stick.1);
            }
            if target & QVR_TARGET_DPAD != 0 {
                let th = self.dpad_threshold;
                if stick.1 > th {
                    pad.buttons |= QVR_PAD_DPAD_UP;
                }
                if stick.1 < -th {
                    pad.buttons |= QVR_PAD_DPAD_DOWN;
                }
                if stick.0 < -th {
                    pad.buttons |= QVR_PAD_DPAD_LEFT;
                }
                if stick.0 > th {
                    pad.buttons |= QVR_PAD_DPAD_RIGHT;
                }
            }
        }
    }

    impl TouchMapper for SoftMapper {
        fn update(&mut self, t: &qvr_touch_state, now: f64) -> (qvr_pad_state, u32) {
            let mut pad = qvr_pad_state::default();
            let mut events = 0u32;
            let held = self.held_mask(t);
            self.suppressed &= held;

            // chords first: they take their sources away from the plain bindings
            for c in self.chords.iter_mut().filter(|c| c.mask != 0) {
                if held & c.mask == c.mask {
                    let since = *c.since.get_or_insert(now);
                    if !c.active && (now - since) * 1000.0 + 1e-6 >= c.hold_ms as f64 {
                        c.active = true;
                        self.suppressed |= c.mask;
                        if c.target & QVR_TARGET_MODMENU != 0 {
                            events |= QVR_MAPPER_EVT_MODMENU;
                        }
                        if c.mask & qvr_src_bit(QVR_SRC_MENU) != 0 {
                            self.menu.done = true;
                        }
                        if c.mask & qvr_src_bit(QVR_SRC_R_THUMB) != 0 {
                            self.rthumb.done = true;
                        }
                    }
                } else {
                    c.since = None;
                    c.active = false;
                }
            }
            let chord_targets: Vec<u32> = self.chords.iter().filter(|c| c.active).map(|c| c.target & !QVR_TARGET_MODMENU).collect();
            for target in chord_targets {
                self.apply_target(&mut pad, target, 1.0, (0.0, 0.0));
            }

            let dz = self.cfg.stick_deadzone;
            let live = held & !self.suppressed;
            let ls = stick_deadzone(t.stick[0][0], t.stick[0][1], dz);
            let rs = stick_deadzone(t.stick[1][0], t.stick[1][1], dz);
            for src in 0..QVR_SRC_COUNT {
                let target = self.bindings[src as usize];
                if target == QVR_TARGET_NONE || self.suppressed & qvr_src_bit(src) != 0 {
                    continue;
                }
                match src {
                    QVR_SRC_L_STICK => self.apply_target(&mut pad, target, ls.0.hypot(ls.1), ls),
                    QVR_SRC_R_STICK => self.apply_target(&mut pad, target, rs.0.hypot(rs.1), rs),
                    QVR_SRC_L_TRIGGER | QVR_SRC_R_TRIGGER | QVR_SRC_L_GRIP | QVR_SRC_R_GRIP => {
                        let v = [t.trigger[0], t.trigger[1], t.grip[0], t.grip[1]][(src - QVR_SRC_L_TRIGGER) as usize];
                        let analog = target & (QVR_TARGET_AXIS_LT | QVR_TARGET_AXIS_RT);
                        if analog != 0 {
                            self.apply_target(&mut pad, analog, v.clamp(0.0, 1.0), (0.0, 0.0));
                        }
                        if live & qvr_src_bit(src) != 0 {
                            self.apply_target(&mut pad, target & !analog, 1.0, (0.0, 0.0));
                        }
                    }
                    QVR_SRC_MENU | QVR_SRC_R_THUMB => {} // hold logic below
                    _ => {
                        if live & qvr_src_bit(src) != 0 {
                            self.apply_target(&mut pad, target, 1.0, (0.0, 0.0));
                        }
                    }
                }
            }

            // Menu: short press -> binding pulse on release, hold -> MODMENU
            let menu_down = held & qvr_src_bit(QVR_SRC_MENU) != 0;
            let menu_hold = self.cfg.menu_hold_seconds as f64;
            let menu_target = self.bindings[QVR_SRC_MENU as usize];
            events |= step_hold(&mut self.menu, menu_down, now, menu_hold, QVR_MAPPER_EVT_MODMENU, menu_target, self.cfg.pulse_seconds as f64, &mut self.pulses);
            // R3: with the recenter hold, short -> pulse, hold -> RECENTER; without it a plain button
            let r3_down = held & qvr_src_bit(QVR_SRC_R_THUMB) != 0;
            let r3_target = self.bindings[QVR_SRC_R_THUMB as usize];
            if self.recenter_hold {
                let hold = self.cfg.recenter_hold_seconds as f64;
                events |= step_hold(&mut self.rthumb, r3_down, now, hold, QVR_MAPPER_EVT_RECENTER, r3_target, self.cfg.pulse_seconds as f64, &mut self.pulses);
            } else if r3_down && self.suppressed & qvr_src_bit(QVR_SRC_R_THUMB) == 0 {
                self.apply_target(&mut pad, r3_target, 1.0, (0.0, 0.0));
                self.pulses.push((r3_target & QVR_PAD_ALL, now + self.cfg.pulse_seconds as f64));
            }

            self.pulses.retain(|&(_, until)| now < until);
            for &(bits, _) in &self.pulses {
                pad.buttons |= bits;
            }
            (pad, events)
        }
        fn set_chord_by_name(&mut self, slot: u32, sources: &str, targets: &str) -> qvr_result {
            if targets.trim().eq_ignore_ascii_case("none") || sources.trim().eq_ignore_ascii_case("none") {
                return self.set_chord(slot, 0, QVR_TARGET_NONE);
            }
            let mask = sources.split('+').try_fold(0u32, |acc, n| source_from_name(n).map(|s| acc | qvr_src_bit(s)));
            match (mask, targets_from_names(targets)) {
                (Some(m), Some(t)) if m.count_ones() >= 2 => self.set_chord(slot, m, t),
                _ => QVR_ERR_INVALID_ARG,
            }
        }
        fn set_chord_hold(&mut self, slot: u32, hold_ms: u32) -> qvr_result {
            match self.chords.get_mut(slot as usize) {
                Some(c) if hold_ms <= QVR_MAPPER_MAX_CHORD_HOLD_MS => {
                    c.hold_ms = hold_ms;
                    QVR_OK
                }
                _ => QVR_ERR_INVALID_ARG,
            }
        }
        fn set_recenter_hold_enabled(&mut self, enabled: bool) {
            self.recenter_hold = enabled;
        }
        fn set_binding_by_name(&mut self, source: &str, target: &str) -> qvr_result {
            match (source_from_name(source), targets_from_names(target)) {
                (Some(s), Some(t)) if t & QVR_TARGET_MODMENU == 0 => {
                    self.bindings[s as usize] = t;
                    QVR_OK
                }
                _ => QVR_ERR_INVALID_ARG,
            }
        }
        fn backend(&self) -> &'static str {
            "soft"
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn step_hold(h: &mut Hold, down: bool, now: f64, hold_s: f64, event: u32, target: u32, pulse_s: f64, pulses: &mut Vec<(u32, f64)>) -> u32 {
        let mut ev = 0;
        if down {
            let since = *h.since.get_or_insert(now);
            if !h.done && now - since + 1e-9 >= hold_s {
                h.done = true;
                ev = event;
            }
        } else {
            if h.since.is_some() && !h.done {
                pulses.push((target & QVR_PAD_ALL, now + pulse_s));
            }
            *h = Hold::default();
        }
        ev
    }
}

#[cfg(test)]
mod tests {
    use super::soft::SoftMapper;
    use super::*;

    fn guard_env() {
        // belt and braces: even if a future test called qvr_create, questvr refuses anything but the mock / simulator
        // SAFETY: tests set this before any FFI call; no other thread reads the environment concurrently here
        unsafe { std::env::set_var("QVR_REQUIRE_RUNTIME", "mock") };
    }

    #[test]
    fn version_constant() {
        assert_eq!(QUESTVR_API_VERSION, (2 << 12) | 9);
        assert_eq!(QUESTVR_VERSION, "0.2.9");
    }

    #[test]
    fn struct_sizes_x64() {
        // hand-computed from questvr.h (x64): guards accidental field edits even when the dist is not linked
        assert_eq!(size_of::<qvr_pose>(), 28);
        assert_eq!(size_of::<qvr_touch_state>(), 160);
        assert_eq!(size_of::<qvr_pad_state>(), 28);
        assert_eq!(size_of::<qvr_mapper_config>(), 24);
        assert_eq!(size_of::<qvr_event>(), 16);
        assert_eq!(size_of::<qvr_frame>(), 32);
        assert_eq!(size_of::<qvr_comfort>(), 56);
        assert_eq!(size_of::<qvr_xinput_raw>(), 12);
        assert_eq!(size_of::<qvr_gc_pad>(), 8);
        #[cfg(target_pointer_width = "64")]
        assert_eq!(size_of::<qvr_create_info>(), 88);
    }

    fn touch() -> qvr_touch_state {
        qvr_touch_state::default()
    }

    /// Behaviour every backend must show (run on the soft mapper always and on questvr when linked).
    fn check_backend(m: &mut dyn TouchMapper) {
        assert_eq!(m.set_chord_by_name(0, "x+y", "start"), QVR_OK, "{}", m.backend());
        assert_eq!(m.set_chord_by_name(1, "l_grip+r_grip", "modmenu"), QVR_OK);
        assert_eq!(m.set_chord_hold(1, 600), QVR_OK);
        let dt = 1.0 / 90.0;
        let mut now = 0.0;
        let run = |m: &mut dyn TouchMapper, t: &qvr_touch_state, secs: f64, now: &mut f64| {
            let (mut or, mut ev, mut last) = (0u32, 0u32, qvr_pad_state::default());
            let n = (secs / dt).round() as usize;
            for _ in 0..n {
                let (p, e) = m.update(t, *now);
                or |= p.buttons;
                ev |= e;
                last = p;
                *now += dt;
            }
            (or, ev, last)
        };
        // idle
        let (b, e, p) = run(m, &touch(), 0.2, &mut now);
        assert_eq!((b, e), (0, 0));
        assert_eq!(p.lx, 0.0);
        // A -> A, trigger -> RT analog, left stick full right
        let mut t = touch();
        t.buttons = QVR_TOUCH_A;
        t.trigger[1] = 0.8;
        t.stick[0] = [1.0, 0.0];
        let (b, _, p) = run(m, &t, 0.1, &mut now);
        assert!(b & QVR_PAD_A != 0);
        assert!((p.rt - 0.8).abs() < 0.01, "rt {}", p.rt);
        assert!(p.lx > 0.95, "lx {}", p.lx);
        run(m, &touch(), 0.2, &mut now);
        // X+Y chord -> START (held while chorded)
        let mut t = touch();
        t.buttons = QVR_TOUCH_X | QVR_TOUCH_Y;
        let (b, _, _) = run(m, &t, 0.1, &mut now);
        assert!(b & QVR_PAD_START != 0, "{}: X+Y -> START", m.backend());
        assert!(b & (QVR_PAD_X | QVR_PAD_Y) == 0, "{}: chord sources off while chorded", m.backend());
        run(m, &touch(), 0.2, &mut now);
        // both grips: quick squeeze = LB+RB, no mod menu
        let mut t = touch();
        t.grip = [1.0, 1.0];
        let (b, e, _) = run(m, &t, 0.3, &mut now);
        assert!(b & (QVR_PAD_LB | QVR_PAD_RB) == QVR_PAD_LB | QVR_PAD_RB);
        assert_eq!(e & QVR_MAPPER_EVT_MODMENU, 0, "{}: quick squeeze must not open the mod menu", m.backend());
        run(m, &touch(), 0.2, &mut now);
        // both grips held 0.8 s -> MODMENU once
        let mut count = 0;
        for _ in 0..(0.8 / dt) as usize {
            let (_, e) = m.update(&t, now);
            count += (e & QVR_MAPPER_EVT_MODMENU != 0) as u32;
            now += dt;
        }
        assert_eq!(count, 1, "{}: grips hold fires MODMENU once", m.backend());
        run(m, &touch(), 0.2, &mut now);
        // R3 held 1.2 s -> RECENTER once
        let mut t = touch();
        t.buttons = QVR_TOUCH_RTHUMB;
        let (_, e, _) = run(m, &t, 1.2, &mut now);
        assert!(e & QVR_MAPPER_EVT_RECENTER != 0, "{}: R3 hold recenters", m.backend());
        run(m, &touch(), 0.2, &mut now);
        // R3 short click -> RTHUMB pulse, no recenter
        let (_, e1, _) = run(m, &t, 0.1, &mut now);
        let (b2, e2, _) = run(m, &touch(), 0.2, &mut now);
        assert_eq!((e1 | e2) & QVR_MAPPER_EVT_RECENTER, 0);
        assert!(b2 & QVR_PAD_RTHUMB != 0, "{}: short R3 = RTHUMB pulse", m.backend());
        // Menu short press -> START pulse
        let mut t = touch();
        t.buttons = QVR_TOUCH_MENU;
        run(m, &t, 0.1, &mut now);
        let (b, _, _) = run(m, &touch(), 0.2, &mut now);
        assert!(b & QVR_PAD_START != 0, "{}: Menu short press = START pulse", m.backend());
    }

    #[test]
    fn soft_mapper_behaviour() {
        let mut m = SoftMapper::new(&qvr_mapper_config::default());
        check_backend(&mut m);
    }

    #[test]
    fn soft_names() {
        let mut m = SoftMapper::new(&qvr_mapper_config::default());
        assert_eq!(m.set_chord_by_name(0, "x", "start"), QVR_ERR_INVALID_ARG, "one source is not a chord");
        assert_eq!(m.set_chord_by_name(9, "x+y", "start"), QVR_ERR_INVALID_ARG);
        assert_eq!(m.set_chord_hold(0, 20000), QVR_ERR_INVALID_ARG);
        assert_eq!(m.set_binding_by_name("r_grip", "a"), QVR_OK);
        assert_eq!(m.set_binding_by_name("nope", "a"), QVR_ERR_INVALID_ARG);
    }

    #[test]
    fn merge_rules() {
        let mut a = qvr_pad_state { buttons: QVR_PAD_A, lt: 0.2, lx: 0.5, ly: -0.1, ..Default::default() };
        let b = qvr_pad_state { buttons: QVR_PAD_START, lt: 0.7, lx: -0.9, ly: 0.05, ..Default::default() };
        pad_merge(&mut a, &b);
        assert_eq!(a.buttons, QVR_PAD_A | QVR_PAD_START);
        assert_eq!((a.lt, a.lx, a.ly), (0.7, -0.9, -0.1));
    }

    #[test]
    fn headset_states() {
        assert!(headset_visible(QVR_STATE_FOCUSED) && headset_visible(QVR_STATE_VISIBLE));
        assert!(!headset_visible(QVR_STATE_SYNCHRONIZED) && !headset_visible(QVR_STATE_IDLE));
    }

    #[cfg(questvr_linked)]
    mod linked {
        use super::*;

        #[test]
        fn library_version_matches() {
            guard_env();
            // SAFETY: pure getters
            let v = unsafe { ffi::qvr_get_api_version() };
            assert_eq!(v >> 22, QUESTVR_API_VERSION_MAJOR);
            assert!(((v >> 12) & 0x3ff) >= QUESTVR_API_VERSION_MINOR);
            // SAFETY: static NUL-terminated string
            let s = unsafe { std::ffi::CStr::from_ptr(ffi::qvr_get_version_string()) };
            assert!(s.to_str().unwrap().starts_with("0.2."), "{s:?}");
        }

        #[test]
        fn layouts_match_the_library() {
            // the library's *_init functions write sizeof(struct) into struct_size: compare with Rust's layout
            let mut c = qvr_mapper_config { struct_size: 0, stick_deadzone: 0.0, digital_threshold: 0.0, menu_hold_seconds: 0.0, recenter_hold_seconds: 0.0, pulse_seconds: 0.0 };
            // SAFETY: valid out pointers for every init call below
            unsafe { ffi::qvr_mapper_config_init(&mut c) };
            assert_eq!(c, qvr_mapper_config::default(), "mapper config defaults + size");
            let mut co = qvr_comfort { struct_size: 0, ..qvr_comfort::default() };
            unsafe { ffi::qvr_comfort_init(&mut co) };
            assert_eq!(co.struct_size as usize, size_of::<qvr_comfort>());
            assert_eq!((co.turn_mode, co.snap_degrees, co.enabled), (QVR_TURN_SNAP, 45.0, 0));
            let mut x = qvr_xinput_merge_opts { struct_size: 0, ..qvr_xinput_merge_opts::default() };
            unsafe { ffi::qvr_xinput_merge_opts_init(&mut x) };
            assert_eq!(x.struct_size as usize, size_of::<qvr_xinput_merge_opts>());
            assert_eq!(x.user_index, QVR_XINPUT_ANY);
            let mut e = qvr_end_info { struct_size: 0, ..qvr_end_info::default() };
            unsafe { ffi::qvr_end_info_init(&mut e) };
            assert_eq!(e.struct_size as usize, size_of::<qvr_end_info>());
            let mut lo = qvr_listener_opts::default();
            unsafe { ffi::qvr_listener_opts_init(&mut lo) };
            assert_eq!(lo.struct_size as usize, size_of::<qvr_listener_opts>());
            let mut li = qvr_layer_create_info::default();
            unsafe { ffi::qvr_layer_create_info_init(&mut li, QVR_LAYER_QUAD) };
            assert_eq!(li.struct_size as usize, size_of::<qvr_layer_create_info>());
            let mut lp = qvr_layer_params::default();
            unsafe { ffi::qvr_layer_params_init(&mut lp, QVR_LAYER_QUAD) };
            assert_eq!(lp.struct_size as usize, size_of::<qvr_layer_params>());
            let mut ci = core::mem::MaybeUninit::<qvr_create_info>::zeroed();
            unsafe { ffi::qvr_create_info_init(ci.as_mut_ptr()) };
            let ci = unsafe { ci.assume_init() };
            assert_eq!(ci.struct_size as usize, size_of::<qvr_create_info>());
            assert_eq!(ci.api_version >> 12, QUESTVR_API_VERSION >> 12);
            let mut cfg = Box::new(core::mem::MaybeUninit::<qvr_config>::zeroed());
            unsafe { ffi::qvr_config_init(cfg.as_mut_ptr()) };
            let cfg = unsafe { cfg.assume_init() };
            assert_eq!(cfg.struct_size as usize, size_of::<qvr_config>());
            assert_eq!(cfg.mapper, qvr_mapper_config::default());
        }

        #[test]
        fn runtime_guard_refuses_without_mock() {
            // proves the safety net: with REQUIRE_MOCK and no XR_RUNTIME_JSON in this process questvr refuses BEFORE the
            // OpenXR loader runs (so SteamVR / the registry runtime is never loaded)
            guard_env();
            // SAFETY: test-only env edit
            unsafe { std::env::remove_var("XR_RUNTIME_JSON") };
            let mut msg = [0 as c_char; 256];
            // SAFETY: valid buffer
            let r = unsafe { ffi::qvr_check_runtime_guard(QVR_FLAG_REQUIRE_MOCK, msg.as_mut_ptr(), msg.len() as u32) };
            assert_eq!(r, QVR_ERR_NO_RUNTIME);
        }

        #[test]
        fn questvr_mapper_behaviour() {
            guard_env();
            let mut m = Mapper::new(None).expect("qvr_mapper_create");
            assert_eq!(m.backend(), "questvr");
            assert_eq!(m.binding(QVR_SRC_A), QVR_PAD_A);
            assert_eq!(m.binding(QVR_SRC_L_GRIP), QVR_PAD_LB);
            assert!(m.recenter_hold_enabled());
            check_backend(&mut m);
            assert_eq!(m.chord(0), Some((qvr_src_bit(QVR_SRC_X) | qvr_src_bit(QVR_SRC_Y), QVR_PAD_START, 0)));
            assert_eq!(m.chord(1), Some((qvr_src_bit(QVR_SRC_L_GRIP) | qvr_src_bit(QVR_SRC_R_GRIP), QVR_TARGET_MODMENU, 600)));
        }

        #[test]
        fn soft_matches_questvr_defaults() {
            let m = Mapper::new(None).unwrap();
            let d = soft::default_bindings();
            for src in 0..QVR_SRC_COUNT {
                assert_eq!(m.binding(src), d[src as usize], "source {src}");
            }
        }

        #[test]
        fn merge_matches_library() {
            let cases = [
                (qvr_pad_state { buttons: QVR_PAD_A, lt: 0.2, lx: 0.5, ly: -0.1, rx: 0.0, ry: 0.3, rt: 0.0 }, qvr_pad_state { buttons: QVR_PAD_START, lt: 0.7, lx: -0.9, ly: 0.05, rx: -0.2, ry: -0.31, rt: 1.0 }),
                (qvr_pad_state::default(), qvr_pad_state { buttons: QVR_PAD_B, ly: 1.0, ..Default::default() }),
            ];
            for (a, b) in cases {
                let (mut r, mut c) = (a, a);
                pad_merge(&mut r, &b);
                // SAFETY: valid pointers
                unsafe { ffi::qvr_pad_merge(&mut c, &b) };
                assert_eq!(r, c);
            }
        }

        #[test]
        fn xinput_conversion() {
            let raw = qvr_xinput_raw { buttons: (QVR_PAD_A | QVR_PAD_START) as u16, lt: 255, rt: 0, lx: 32767, ly: 0, rx: 0, ry: -32768 };
            let mut p = qvr_pad_state::default();
            // SAFETY: valid pointers, pure conversion (no XInput call)
            let r = unsafe { ffi::qvr_pad_from_xinput(&raw, core::ptr::null(), &mut p) };
            assert_eq!(r, QVR_OK);
            assert_eq!(p.buttons, QVR_PAD_A | QVR_PAD_START);
            assert!(p.lx > 0.99 && p.ry < -0.99 && p.lt > 0.99);
        }
    }
}
