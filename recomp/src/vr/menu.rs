//! VR-B: in-headset mod / settings menu (feature `vr`). Owner: VR-B (see SHARDS.toml).
//!
//! Open / close: hold **both grips for 0.6 s** (fires once per hold; release both to re-arm) or press the
//! gamepad **Back** (Select) button. While open: up / down (d-pad, left stick, Touch stick) moves the cursor
//! (wraps, auto-repeats when held), left / right changes the value, A / Confirm activates, B / Cancel (or Back)
//! closes. The pure state machine is [`VrMenu::update`]; the Bevy side only gathers input and draws.
//!
//! Items: warp to a level ([`WARP_LEVELS`], the episode levels the port's routes load), comfort (turn mode,
//! snap angle, vignette), HUD panel mode (lazy follow / head locked / world locked, applied to
//! [`HudLayerConfig`]), MSAA and per-eye render scale, recenter (writes [`HudRecenter`] + [`VrMenuEvent::Recenter`]),
//! noclip, close. Every change is published as a [`VrMenuEvent`] message and kept in [`VrMenuSettings`];
//! the owners of the systems that act on them read those (VR-A: eye MSAA / render scale / recenter of the
//! tracking space, VR-C: comfort, shard E / game.rs: warp + noclip). [`VrMenuOpen`] tells the game input path
//! to ignore the pad while the menu has it.
//!
//! Drawing: the menu is rasterised on the CPU with a built-in 5x7 bitmap font into a 960x720 image (nearest
//! filtering, 1:1 with the 1280x960 HUD panel where it covers 75% of the width) and shown by its own ortho
//! camera (order 11, render layer [`MENU_RENDER_LAYER`]) on top of the HUD, sprites and movies: into the HUD
//! panel image when the panel is enabled, else onto the window.
use crate::engine::settings::MSAA;
/// MSAA choices of the VR menu: the Quest 3 GPU (Adreno 740) supports 1, 2 and 4 samples only (8x crashed Run 3)
const VR_MSAA: &[u32] = if cfg!(target_os = "android") { &[1, 2, 4] } else { &MSAA };
use crate::vr::hud_layer::{HudFollowMode, HudLayerConfig, HudRecenter, HudTarget, msaa_from_samples};
use bevy::camera::visibility::RenderLayers;
use bevy::camera::{ClearColorConfig, RenderTarget, ScalingMode};
use bevy::core_pipeline::tonemapping::Tonemapping;
use bevy::image::{Image, ImageSampler};
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use bevy::asset::RenderAssetUsages;

/// Both grips must be held this long to toggle the menu.
pub const GRIP_HOLD_SECS: f32 = 0.6;
/// Float slack for the hold timer (60 frames of 0.01 s sum to 0.59999996 in f32).
const HOLD_EPS: f32 = 1e-4;
/// Up / down auto-repeat: first repeat after this long held...
pub const REPEAT_DELAY: f32 = 0.4;
/// ...then every this long.
pub const REPEAT_RATE: f32 = 0.12;
/// Stick deflection that counts as a d-pad press.
pub const STICK_THRESHOLD: f32 = 0.6;
/// Menu camera order: after the movie camera (10) so the menu is readable over FMVs too.
pub const MENU_CAMERA_ORDER: isize = 11;
/// Render layer of the menu quad.
pub const MENU_RENDER_LAYER: usize = 25;
/// Menu raster size (4:3).
pub const MENU_RES: (u32, u32) = (960, 720);

/// Warp targets: the episode levels (`EPn/Lnn[x]`, the names game.rs `switch_level` / `--level` accept).
pub const WARP_LEVELS: [&str; 37] = [
    "EP1/L01", "EP1/L02", "EP1/L03", "EP1/L03A", "EP1/L03B", "EP1/L04", "EP2/L01A", "EP2/L01B", "EP2/L01C", "EP2/L02A", "EP2/L02B", "EP2/L02C",
    "EP2/L03A", "EP2/L03B", "EP2/L03C", "EP2/L03D", "EP2/L04", "EP2/L09", "EP3/L01", "EP3/L02", "EP3/L03", "EP3/L04", "EP3/L05", "EP4/L01",
    "EP4/L02A", "EP4/L02B", "EP4/L03A", "EP4/L03B", "EP4/L04", "EP4/L09B", "EP6/L01", "EP6/L02", "EP6/L03", "EP6/L04A", "EP6/L04B", "EP6/L05",
    "EP6/L05B",
];
/// Snap-turn angles offered (degrees).
pub const SNAP_ANGLES: [u32; 4] = [30, 45, 60, 90];
/// Per-eye render-resolution scales offered.
pub const RENDER_SCALES: [f32; 8] = [0.6, 0.8, 1.0, 1.2, 1.4, 1.6, 1.8, 2.0];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TurnMode {
    #[default]
    Snap,
    Smooth,
}

/// The values the menu edits (VR-C / VR-A mirror these into their own resources from [`VrMenuEvent`]).
#[derive(Resource, Clone, Debug, PartialEq)]
pub struct VrMenuSettings {
    pub warp_index: usize,
    pub turn: TurnMode,
    pub snap_angle_deg: u32,
    pub vignette: bool,
    pub hud_mode: HudFollowMode,
    /// 1 = off, 2, 4, 8 (`engine::settings::MSAA`).
    pub msaa: u32,
    pub render_scale: f32,
    pub noclip: bool,
}

impl Default for VrMenuSettings {
    fn default() -> Self {
        VrMenuSettings { warp_index: 0, turn: TurnMode::Smooth, snap_angle_deg: 90, vignette: false, hud_mode: HudFollowMode::LazyFollow, msaa: 4, render_scale: 1.0, noclip: false }
    }
}

/// Menu rows, top to bottom.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuItem {
    Warp,
    Turn,
    SnapAngle,
    Vignette,
    Hud,
    Msaa,
    RenderScale,
    Recenter,
    Noclip,
    Close,
}

impl MenuItem {
    pub const ALL: [MenuItem; 10] =
        [MenuItem::Warp, MenuItem::Turn, MenuItem::SnapAngle, MenuItem::Vignette, MenuItem::Hud, MenuItem::Msaa, MenuItem::RenderScale, MenuItem::Recenter, MenuItem::Noclip, MenuItem::Close];
    pub fn label(self) -> &'static str {
        match self {
            MenuItem::Warp => "WARP TO",
            MenuItem::Turn => "TURN",
            MenuItem::SnapAngle => "SNAP ANGLE",
            MenuItem::Vignette => "VIGNETTE",
            MenuItem::Hud => "HUD",
            MenuItem::Msaa => "MSAA",
            MenuItem::RenderScale => "RENDER SCALE",
            MenuItem::Recenter => "RECENTER",
            MenuItem::Noclip => "NOCLIP",
            MenuItem::Close => "CLOSE",
        }
    }
    /// Value text (None = action row).
    pub fn value(self, s: &VrMenuSettings) -> Option<String> {
        let onoff = |b: bool| if b { "ON".to_string() } else { "OFF".to_string() };
        Some(match self {
            MenuItem::Warp => WARP_LEVELS[s.warp_index.min(WARP_LEVELS.len() - 1)].to_string(),
            MenuItem::Turn => match s.turn {
                TurnMode::Snap => "SNAP".into(),
                TurnMode::Smooth => "SMOOTH".into(),
            },
            MenuItem::SnapAngle => format!("{} DEG", s.snap_angle_deg),
            MenuItem::Vignette => onoff(s.vignette),
            MenuItem::Hud => s.hud_mode.label().into(),
            MenuItem::Msaa => if s.msaa <= 1 { "OFF".into() } else { format!("{}X", s.msaa) },
            MenuItem::RenderScale => format!("{:.1}X", s.render_scale),
            MenuItem::Noclip => onoff(s.noclip),
            MenuItem::Recenter | MenuItem::Close => return None,
        })
    }
}

/// What the menu did (one message per change / action).
#[derive(Message, Clone, Debug, PartialEq)]
pub enum VrMenuEvent {
    Opened,
    Closed,
    /// Load this level (`EPn/Lnn`), see [`WARP_LEVELS`].
    Warp(&'static str),
    Turn(TurnMode),
    SnapAngle(u32),
    Vignette(bool),
    HudMode(HudFollowMode),
    Msaa(u32),
    RenderScale(f32),
    /// Recenter the play space (VR-A) and the HUD panel (done here through [`HudRecenter`]).
    Recenter,
    Noclip(bool),
}

/// Held state of the menu inputs this frame. VR-C writes the Touch side (grips, stick as d-pad, A/B) into the
/// [`VrMenuInput`] resource; the gamepad is merged in by [`vr_menu_system`].
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq)]
pub struct VrMenuInput {
    pub grip_left: bool,
    pub grip_right: bool,
    /// Gamepad Back / Select (or a Touch menu button).
    pub back: bool,
    pub up: bool,
    pub down: bool,
    pub left: bool,
    pub right: bool,
    pub confirm: bool,
    pub cancel: bool,
}

impl VrMenuInput {
    /// Merge (OR) two inputs.
    pub fn or(self, o: VrMenuInput) -> VrMenuInput {
        VrMenuInput {
            grip_left: self.grip_left || o.grip_left,
            grip_right: self.grip_right || o.grip_right,
            back: self.back || o.back,
            up: self.up || o.up,
            down: self.down || o.down,
            left: self.left || o.left,
            right: self.right || o.right,
            confirm: self.confirm || o.confirm,
            cancel: self.cancel || o.cancel,
        }
    }
    /// Stick (x right, y up) as d-pad directions.
    pub fn with_stick(mut self, x: f32, y: f32) -> VrMenuInput {
        self.up |= y >= STICK_THRESHOLD;
        self.down |= y <= -STICK_THRESHOLD;
        self.right |= x >= STICK_THRESHOLD;
        self.left |= x <= -STICK_THRESHOLD;
        self
    }
}

/// True while the menu owns the pad (the game's pad read should ignore input).
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VrMenuOpen(pub bool);

/// Menu state machine.
#[derive(Resource, Clone, Debug, Default, PartialEq)]
pub struct VrMenu {
    pub open: bool,
    pub cursor: usize,
    /// Both grips held for this long (0 when either is up).
    pub grip_hold: f32,
    /// The current grip hold already toggled.
    pub grip_fired: bool,
    prev: VrMenuInput,
    repeat_dir: i8,
    repeat_t: f32,
    /// Needs a redraw.
    pub dirty: bool,
}

fn step_index(i: usize, n: usize, d: i32, wrap: bool) -> usize {
    let j = i as i32 + d;
    if wrap { j.rem_euclid(n as i32) as usize } else { j.clamp(0, n as i32 - 1) as usize }
}

fn step_in<T: PartialEq + Copy>(list: &[T], cur: T, d: i32, wrap: bool) -> T {
    let i = list.iter().position(|v| *v == cur).unwrap_or(0);
    list[step_index(i, list.len(), d, wrap)]
}

impl VrMenu {
    pub fn item(&self) -> MenuItem {
        MenuItem::ALL[self.cursor.min(MenuItem::ALL.len() - 1)]
    }

    fn set_open(&mut self, open: bool, out: &mut Vec<VrMenuEvent>) {
        if self.open == open {
            return;
        }
        self.open = open;
        self.dirty = true;
        self.repeat_dir = 0;
        self.repeat_t = 0.0;
        if open {
            self.cursor = 0;
            out.push(VrMenuEvent::Opened);
        } else {
            out.push(VrMenuEvent::Closed);
        }
    }

    /// One frame: `inp` = held buttons, `dt` seconds. Pushes what happened to `out`.
    pub fn update(&mut self, inp: &VrMenuInput, dt: f32, s: &mut VrMenuSettings, out: &mut Vec<VrMenuEvent>) {
        let prev = self.prev;
        self.prev = *inp;
        let edge = |now: bool, was: bool| now && !was;
        // both-grips hold: toggles once per hold
        if inp.grip_left && inp.grip_right {
            self.grip_hold += dt.max(0.0);
            if !self.grip_fired && self.grip_hold + HOLD_EPS >= GRIP_HOLD_SECS {
                self.grip_fired = true;
                let o = !self.open;
                self.set_open(o, out);
                return;
            }
        } else {
            self.grip_hold = 0.0;
            self.grip_fired = false;
        }
        if edge(inp.back, prev.back) {
            let o = !self.open;
            self.set_open(o, out);
            return;
        }
        if !self.open {
            return;
        }
        if edge(inp.cancel, prev.cancel) {
            self.set_open(false, out);
            return;
        }
        // up / down with auto-repeat
        let dir: i8 = match (inp.up, inp.down) {
            (true, false) => -1,
            (false, true) => 1,
            _ => 0,
        };
        let mut moves = 0i32;
        if dir == 0 {
            self.repeat_dir = 0;
            self.repeat_t = 0.0;
        } else if dir != self.repeat_dir {
            self.repeat_dir = dir;
            self.repeat_t = -REPEAT_DELAY;
            moves = dir as i32;
        } else {
            self.repeat_t += dt.max(0.0);
            while self.repeat_t >= 0.0 {
                self.repeat_t -= REPEAT_RATE;
                moves += dir as i32;
            }
        }
        if moves != 0 {
            self.cursor = step_index(self.cursor, MenuItem::ALL.len(), moves, true);
            self.dirty = true;
        }
        let lr = if edge(inp.right, prev.right) {
            1
        } else if edge(inp.left, prev.left) {
            -1
        } else {
            0
        };
        if lr != 0 {
            self.adjust(lr, s, out);
        }
        if edge(inp.confirm, prev.confirm) {
            self.activate(s, out);
        }
    }

    /// Left / right on the current row.
    fn adjust(&mut self, d: i32, s: &mut VrMenuSettings, out: &mut Vec<VrMenuEvent>) {
        let before = s.clone();
        match self.item() {
            MenuItem::Warp => s.warp_index = step_index(s.warp_index, WARP_LEVELS.len(), d, true),
            MenuItem::Turn => {
                s.turn = step_in(&[TurnMode::Snap, TurnMode::Smooth], s.turn, d, true);
                out.push(VrMenuEvent::Turn(s.turn));
            }
            MenuItem::SnapAngle => s.snap_angle_deg = step_in(&SNAP_ANGLES, s.snap_angle_deg, d, false),
            MenuItem::Vignette => s.vignette = !s.vignette,
            MenuItem::Hud => s.hud_mode = step_in(&HudFollowMode::ALL, s.hud_mode, d, true),
            MenuItem::Msaa => s.msaa = step_in(VR_MSAA, s.msaa, d, false),
            MenuItem::RenderScale => s.render_scale = step_in(&RENDER_SCALES, s.render_scale, d, false),
            MenuItem::Noclip => s.noclip = !s.noclip,
            MenuItem::Recenter | MenuItem::Close => {}
        }
        if *s != before {
            self.dirty = true;
            self.publish(&before, s, out);
        }
    }

    /// A / Confirm on the current row.
    fn activate(&mut self, s: &mut VrMenuSettings, out: &mut Vec<VrMenuEvent>) {
        match self.item() {
            MenuItem::Warp => {
                out.push(VrMenuEvent::Warp(WARP_LEVELS[s.warp_index.min(WARP_LEVELS.len() - 1)]));
                self.set_open(false, out);
            }
            MenuItem::Recenter => out.push(VrMenuEvent::Recenter),
            MenuItem::Close => self.set_open(false, out),
            // value rows: A steps forward (wrapping lists wrap, clamped lists wrap back to the start)
            it => {
                let before = s.clone();
                match it {
                    MenuItem::SnapAngle => s.snap_angle_deg = step_in(&SNAP_ANGLES, s.snap_angle_deg, 1, true),
                    MenuItem::Msaa => s.msaa = step_in(VR_MSAA, s.msaa, 1, true),
                    MenuItem::RenderScale => s.render_scale = step_in(&RENDER_SCALES, s.render_scale, 1, true),
                    _ => {
                        self.adjust(1, s, out);
                        return;
                    }
                }
                self.dirty = true;
                self.publish(&before, s, out);
            }
        }
    }

    fn publish(&self, a: &VrMenuSettings, b: &VrMenuSettings, out: &mut Vec<VrMenuEvent>) {
        if a.snap_angle_deg != b.snap_angle_deg {
            out.push(VrMenuEvent::SnapAngle(b.snap_angle_deg));
        }
        if a.vignette != b.vignette {
            out.push(VrMenuEvent::Vignette(b.vignette));
        }
        if a.hud_mode != b.hud_mode {
            out.push(VrMenuEvent::HudMode(b.hud_mode));
        }
        if a.msaa != b.msaa {
            out.push(VrMenuEvent::Msaa(b.msaa));
        }
        if a.render_scale != b.render_scale {
            out.push(VrMenuEvent::RenderScale(b.render_scale));
        }
        if a.noclip != b.noclip {
            out.push(VrMenuEvent::Noclip(b.noclip));
        }
    }
}

// ---------------------------------------------------------------------------------------------------------
// drawing: built-in 5x7 bitmap font -> RGBA raster
// ---------------------------------------------------------------------------------------------------------

/// 5x7 glyph rows (bit 4 = leftmost pixel).
fn glyph(c: char) -> [u8; 7] {
    match c.to_ascii_uppercase() {
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x11, 0x19, 0x15, 0x13, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x15, 0x0A],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x11, 0x0A, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        ' ' => [0; 7],
        '.' => [0, 0, 0, 0, 0, 0x0C, 0x0C],
        ',' => [0, 0, 0, 0, 0x0C, 0x04, 0x08],
        '-' => [0, 0, 0, 0x1F, 0, 0, 0],
        '+' => [0, 0x04, 0x04, 0x1F, 0x04, 0x04, 0],
        '=' => [0, 0, 0x1F, 0, 0x1F, 0, 0],
        '_' => [0, 0, 0, 0, 0, 0, 0x1F],
        ':' => [0, 0x0C, 0x0C, 0, 0x0C, 0x0C, 0],
        '/' => [0, 0x01, 0x02, 0x04, 0x08, 0x10, 0],
        '%' => [0x18, 0x19, 0x02, 0x04, 0x08, 0x13, 0x03],
        '<' => [0x02, 0x04, 0x08, 0x10, 0x08, 0x04, 0x02],
        '>' => [0x08, 0x04, 0x02, 0x01, 0x02, 0x04, 0x08],
        '[' => [0x0E, 0x08, 0x08, 0x08, 0x08, 0x08, 0x0E],
        ']' => [0x0E, 0x02, 0x02, 0x02, 0x02, 0x02, 0x0E],
        '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        '!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0, 0x04],
        _ => [0x0E, 0x11, 0x01, 0x02, 0x04, 0, 0x04], // '?'
    }
}

/// Simple RGBA8 (sRGB) canvas.
pub struct Canvas {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u8>,
}

impl Canvas {
    pub fn new(w: u32, h: u32) -> Canvas {
        Canvas { w, h, px: vec![0; (w * h * 4) as usize] }
    }
    pub fn rect(&mut self, x: i32, y: i32, w: i32, h: i32, c: [u8; 4]) {
        let (x0, y0) = (x.max(0), y.max(0));
        let (x1, y1) = ((x + w).min(self.w as i32), (y + h).min(self.h as i32));
        for yy in y0..y1 {
            for xx in x0..x1 {
                let i = ((yy as u32 * self.w + xx as u32) * 4) as usize;
                self.px[i..i + 4].copy_from_slice(&c);
            }
        }
    }
    /// Advance of one character at `scale` (5 px glyph + 1 px gap).
    pub fn advance(scale: i32) -> i32 {
        6 * scale
    }
    pub fn text_width(t: &str, scale: i32) -> i32 {
        t.chars().count() as i32 * Self::advance(scale) - scale
    }
    pub fn text(&mut self, x: i32, y: i32, t: &str, scale: i32, c: [u8; 4]) {
        for (n, ch) in t.chars().enumerate() {
            let g = glyph(ch);
            let gx = x + n as i32 * Self::advance(scale);
            for (row, bits) in g.iter().enumerate() {
                for col in 0..5 {
                    if bits & (0x10 >> col) != 0 {
                        self.rect(gx + col * scale, y + row as i32 * scale, scale, scale, c);
                    }
                }
            }
        }
    }
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * self.w + x) * 4) as usize;
        [self.px[i], self.px[i + 1], self.px[i + 2], self.px[i + 3]]
    }
}

const BG: [u8; 4] = [14, 18, 38, 236];
const BORDER: [u8; 4] = [236, 196, 60, 255];
const TEXT: [u8; 4] = [240, 240, 232, 255];
const DIM: [u8; 4] = [150, 160, 190, 255];
const SEL_BG: [u8; 4] = [236, 196, 60, 255];
const SEL_TEXT: [u8; 4] = [14, 18, 38, 255];
/// Menu layout (pixels at [`MENU_RES`]).
pub const ROW_Y0: i32 = 112;
pub const ROW_H: i32 = 50;
const ITEM_SCALE: i32 = 4;

/// Rasterise the menu (RGBA8 sRGB, premultiplied-free straight alpha).
pub fn render_menu(menu: &VrMenu, s: &VrMenuSettings, w: u32, h: u32) -> Canvas {
    let mut c = Canvas::new(w, h);
    let (wi, hi) = (w as i32, h as i32);
    c.rect(0, 0, wi, hi, BG);
    for (x, y, rw, rh) in [(0, 0, wi, 6), (0, hi - 6, wi, 6), (0, 0, 6, hi), (wi - 6, 0, 6, hi)] {
        c.rect(x, y, rw, rh, BORDER);
    }
    let title = "MYSTERY MAYHEM VR";
    c.text((wi - Canvas::text_width(title, 5)) / 2, 30, title, 5, BORDER);
    c.rect(36, 88, wi - 72, 3, DIM);
    for (i, it) in MenuItem::ALL.iter().enumerate() {
        let y = ROW_Y0 + i as i32 * ROW_H;
        let sel = i == menu.cursor;
        let fg = if sel { SEL_TEXT } else { TEXT };
        if sel {
            c.rect(28, y - 8, wi - 56, ROW_H - 6, SEL_BG);
        }
        c.text(48, y, it.label(), ITEM_SCALE, fg);
        if let Some(v) = it.value(s) {
            let v = format!("< {v} >");
            c.text(wi - 48 - Canvas::text_width(&v, ITEM_SCALE), y, &v, ITEM_SCALE, fg);
        }
    }
    let hint = "UP/DOWN SELECT  LEFT/RIGHT CHANGE  A OK  B CLOSE";
    c.text((wi - Canvas::text_width(hint, 2)) / 2, hi - 44, hint, 2, DIM);
    c
}

// ---------------------------------------------------------------------------------------------------------
// Bevy side
// ---------------------------------------------------------------------------------------------------------

/// Menu render entities (created on first open).
#[derive(Resource, Clone, Debug)]
pub struct VrMenuVisual {
    pub image: Handle<Image>,
    pub camera: Entity,
    pub quad: Entity,
}

/// Marker of the menu camera.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct VrMenuCam;

/// Gather input (VR-C's [`VrMenuInput`] + any gamepad), run the state machine, apply / publish the changes.
#[allow(clippy::too_many_arguments)]
pub fn vr_menu_system(
    time: Res<Time>,
    touch: Res<VrMenuInput>,
    pads: Query<&Gamepad>,
    mut menu: ResMut<VrMenu>,
    mut settings: ResMut<VrMenuSettings>,
    mut open: ResMut<VrMenuOpen>,
    hud: Option<ResMut<HudLayerConfig>>,
    mut events: MessageWriter<VrMenuEvent>,
    mut recenter: MessageWriter<HudRecenter>,
) {
    let mut inp = *touch;
    for p in &pads {
        let pad = VrMenuInput {
            back: p.pressed(GamepadButton::Select),
            up: p.pressed(GamepadButton::DPadUp),
            down: p.pressed(GamepadButton::DPadDown),
            left: p.pressed(GamepadButton::DPadLeft),
            right: p.pressed(GamepadButton::DPadRight),
            confirm: p.pressed(GamepadButton::South),
            cancel: p.pressed(GamepadButton::East),
            ..default()
        }
        .with_stick(p.get(GamepadAxis::LeftStickX).unwrap_or(0.0), p.get(GamepadAxis::LeftStickY).unwrap_or(0.0));
        inp = inp.or(pad);
    }
    let mut out = Vec::new();
    menu.update(&inp, time.delta_secs(), &mut settings, &mut out);
    if open.0 != menu.open {
        open.0 = menu.open;
    }
    let mut hud = hud;
    for e in out {
        match &e {
            VrMenuEvent::HudMode(m) => {
                if let Some(h) = hud.as_deref_mut() {
                    h.mode = *m;
                }
            }
            VrMenuEvent::Recenter => {
                recenter.write(HudRecenter);
            }
            _ => {}
        }
        events.write(e);
    }
}

/// Create / show / redraw the menu. The menu camera draws into the HUD panel image when the panel is enabled,
/// else onto the window.
#[allow(clippy::too_many_arguments)]
pub fn sync_menu_visual(
    mut commands: Commands,
    mut menu: ResMut<VrMenu>,
    settings: Res<VrMenuSettings>,
    visual: Option<Res<VrMenuVisual>>,
    hud_cfg: Option<Res<HudLayerConfig>>,
    hud_target: Option<Res<HudTarget>>,
    mut images: ResMut<Assets<Image>>,
    mut meshes: Option<ResMut<Assets<Mesh>>>,
    mut mats: Option<ResMut<Assets<StandardMaterial>>>,
    mut cams: Query<(&mut Camera, &mut RenderTarget, &mut Msaa), With<VrMenuCam>>,
    mut vis: Query<&mut Visibility>,
) {
    let Some(visual) = visual else {
        if !menu.open {
            return;
        }
        let (Some(meshes), Some(mats)) = (meshes.as_deref_mut(), mats.as_deref_mut()) else { return };
        let mut img = Image::new_fill(
            Extent3d { width: MENU_RES.0, height: MENU_RES.1, depth_or_array_layers: 1 },
            TextureDimension::D2,
            &[0, 0, 0, 0],
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::default(),
        );
        img.sampler = ImageSampler::nearest();
        img.data = Some(render_menu(&menu, &settings, MENU_RES.0, MENU_RES.1).px);
        let image = images.add(img);
        // ortho 4 x 3 view; the menu covers 75% of it (3 x 2.25), centred
        let camera = commands
            .spawn((
                Camera3d::default(),
                Camera { order: MENU_CAMERA_ORDER, clear_color: ClearColorConfig::None, is_active: true, ..default() },
                Tonemapping::None,
                VrMenuCam,
                Msaa::Off,
                RenderLayers::layer(MENU_RENDER_LAYER),
                Projection::Orthographic(OrthographicProjection { scaling_mode: ScalingMode::Fixed { width: 4.0, height: 3.0 }, near: 0.0, far: 100.0, ..OrthographicProjection::default_3d() }),
                Transform::from_xyz(0.0, 0.0, 10.0),
                Name::new("vr_menu_cam"),
            ))
            .id();
        let mat = mats.add(StandardMaterial { base_color_texture: Some(image.clone()), unlit: true, alpha_mode: AlphaMode::Blend, ..default() });
        let quad = commands
            .spawn((Mesh3d(meshes.add(Rectangle::new(3.0, 2.25))), MeshMaterial3d(mat), Transform::IDENTITY, Visibility::Visible, RenderLayers::layer(MENU_RENDER_LAYER), Name::new("vr_menu_quad")))
            .id();
        commands.insert_resource(VrMenuVisual { image, camera, quad });
        menu.dirty = false;
        return;
    };
    let on_panel = hud_cfg.as_ref().is_some_and(|c| c.enabled) && hud_target.is_some();
    if let Ok((mut cam, mut rt, mut msaa)) = cams.get_mut(visual.camera) {
        if cam.is_active != menu.open {
            cam.is_active = menu.open;
        }
        let want_rt = match (on_panel, hud_target.as_ref()) {
            (true, Some(t)) => RenderTarget::Image(t.0.clone().into()),
            _ => RenderTarget::default(),
        };
        if rt.as_image() != want_rt.as_image() {
            *rt = want_rt;
        }
        // cameras sharing a target share MSAA
        let want = if on_panel { msaa_from_samples(hud_cfg.as_ref().map_or(4, |c| c.msaa)) } else { Msaa::Off };
        if *msaa != want {
            *msaa = want;
        }
    }
    if let Ok(mut v) = vis.get_mut(visual.quad) {
        let want = if menu.open { Visibility::Visible } else { Visibility::Hidden };
        if *v != want {
            *v = want;
        }
    }
    if menu.dirty && menu.open {
        if let Some(mut img) = images.get_mut(&visual.image) {
            img.data = Some(render_menu(&menu, &settings, MENU_RES.0, MENU_RES.1).px);
        }
        menu.dirty = false;
    }
}

/// In-VR menu plugin (one `add_plugins` line in VR-A's `vr::VrPlugin` or game.rs). Needs [`HudLayerPlugin`]
/// for the panel; works on the window without it.
///
/// [`HudLayerPlugin`]: crate::vr::hud_layer::HudLayerPlugin
pub struct VrMenuPlugin;

impl Plugin for VrMenuPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<VrMenu>()
            .init_resource::<VrMenuSettings>()
            .init_resource::<VrMenuInput>()
            .init_resource::<VrMenuOpen>()
            .add_message::<VrMenuEvent>()
            .add_message::<HudRecenter>()
            .add_systems(Update, (vr_menu_system, sync_menu_visual).chain());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Rig {
        m: VrMenu,
        s: VrMenuSettings,
        ev: Vec<VrMenuEvent>,
    }
    impl Rig {
        fn new() -> Rig {
            Rig { m: VrMenu::default(), s: VrMenuSettings::default(), ev: Vec::new() }
        }
        fn step(&mut self, i: VrMenuInput, dt: f32) {
            self.m.update(&i, dt, &mut self.s, &mut self.ev);
        }
        /// press for one frame then release for one frame
        fn tap(&mut self, i: VrMenuInput) {
            self.step(i, 1.0 / 90.0);
            self.step(VrMenuInput::default(), 1.0 / 90.0);
        }
        fn open(&mut self) {
            self.tap(BACK);
            assert!(self.m.open);
            self.ev.clear();
        }
        fn goto(&mut self, it: MenuItem) {
            while self.m.item() != it {
                self.tap(DOWN);
            }
        }
    }
    const GRIPS: VrMenuInput = VrMenuInput { grip_left: true, grip_right: true, back: false, up: false, down: false, left: false, right: false, confirm: false, cancel: false };
    const BACK: VrMenuInput = VrMenuInput { back: true, ..NONE };
    const UP: VrMenuInput = VrMenuInput { up: true, ..NONE };
    const DOWN: VrMenuInput = VrMenuInput { down: true, ..NONE };
    const LEFT: VrMenuInput = VrMenuInput { left: true, ..NONE };
    const RIGHT: VrMenuInput = VrMenuInput { right: true, ..NONE };
    const OK: VrMenuInput = VrMenuInput { confirm: true, ..NONE };
    const CANCEL: VrMenuInput = VrMenuInput { cancel: true, ..NONE };
    const NONE: VrMenuInput = VrMenuInput { grip_left: false, grip_right: false, back: false, up: false, down: false, left: false, right: false, confirm: false, cancel: false };

    #[test]
    fn grip_hold_toggles_at_0_6_s_once_per_hold() {
        let mut r = Rig::new();
        for _ in 0..59 {
            r.step(GRIPS, 0.01);
        }
        assert!(!r.m.open, "0.59 s does not fire");
        assert!((r.m.grip_hold - 0.59).abs() < 1e-4);
        r.step(GRIPS, 0.01);
        assert!(r.m.open, "fires at 0.60 s");
        assert_eq!(r.ev, vec![VrMenuEvent::Opened]);
        for _ in 0..500 {
            r.step(GRIPS, 0.01);
        }
        assert!(r.m.open, "no re-fire while held");
        assert_eq!(r.ev.len(), 1);
        // releasing ONE grip re-arms; a new 0.6 s hold closes
        r.step(VrMenuInput { grip_right: false, ..GRIPS }, 0.01);
        assert_eq!(r.m.grip_hold, 0.0);
        assert!(!r.m.grip_fired);
        for _ in 0..30 {
            r.step(GRIPS, 0.02);
        }
        assert!(!r.m.open);
        assert_eq!(r.ev.last(), Some(&VrMenuEvent::Closed));
    }

    #[test]
    fn interrupted_grip_hold_does_not_fire() {
        let mut r = Rig::new();
        for _ in 0..5 {
            for _ in 0..50 {
                r.step(GRIPS, 0.01);
            }
            r.step(VrMenuInput { grip_left: false, ..GRIPS }, 0.01);
        }
        assert!(!r.m.open);
        assert!(r.ev.is_empty());
        // a single grip never opens
        for _ in 0..200 {
            r.step(VrMenuInput { grip_left: true, ..NONE }, 0.01);
        }
        assert!(!r.m.open);
    }

    #[test]
    fn long_single_frame_hold_fires() {
        let mut r = Rig::new();
        r.step(GRIPS, 0.75);
        assert!(r.m.open);
    }

    #[test]
    fn gamepad_back_toggles_on_press_edge() {
        let mut r = Rig::new();
        r.step(BACK, 0.01);
        assert!(r.m.open);
        for _ in 0..100 {
            r.step(BACK, 0.01);
        }
        assert!(r.m.open, "held Back does not toggle again");
        r.step(NONE, 0.01);
        r.step(BACK, 0.01);
        assert!(!r.m.open);
        assert_eq!(r.ev, vec![VrMenuEvent::Opened, VrMenuEvent::Closed]);
    }

    #[test]
    fn closed_menu_ignores_navigation() {
        let mut r = Rig::new();
        for i in [DOWN, RIGHT, OK, CANCEL, LEFT] {
            r.tap(i);
        }
        assert!(!r.m.open && r.m.cursor == 0 && r.ev.is_empty());
        assert_eq!(r.s, VrMenuSettings::default());
    }

    #[test]
    fn navigation_wraps_and_repeats() {
        let mut r = Rig::new();
        r.open();
        assert_eq!(r.m.cursor, 0);
        r.tap(UP);
        assert_eq!(r.m.item(), MenuItem::Close, "wraps to the bottom");
        r.tap(DOWN);
        assert_eq!(r.m.cursor, 0, "wraps to the top");
        for n in 1..=MenuItem::ALL.len() {
            r.tap(DOWN);
            assert_eq!(r.m.cursor, n % MenuItem::ALL.len());
        }
        // held: one move, then repeats after 0.4 s every 0.12 s
        r.step(DOWN, 0.01);
        assert_eq!(r.m.cursor, 1);
        r.step(DOWN, 0.38);
        assert_eq!(r.m.cursor, 1);
        r.step(DOWN, 0.03);
        assert_eq!(r.m.cursor, 2);
        r.step(DOWN, 0.12);
        assert_eq!(r.m.cursor, 3);
        r.step(NONE, 0.01);
        assert_eq!(r.m.cursor, 3);
        assert!(r.ev.is_empty(), "moving the cursor publishes nothing");
    }

    #[test]
    fn open_resets_cursor() {
        let mut r = Rig::new();
        r.open();
        r.tap(DOWN);
        r.tap(DOWN);
        r.tap(CANCEL);
        r.open();
        assert_eq!(r.m.cursor, 0);
    }

    #[test]
    fn comfort_toggles() {
        let mut r = Rig::new();
        r.open();
        // defaults (Night of 100 Frights / Duff's vr.ini): smooth turn, 90 deg snaps, vignette off
        assert_eq!((r.s.turn, r.s.snap_angle_deg, r.s.vignette), (TurnMode::Smooth, 90, false));
        r.goto(MenuItem::Turn);
        r.tap(RIGHT);
        assert_eq!(r.s.turn, TurnMode::Snap, "enum lists wrap");
        r.tap(RIGHT);
        assert_eq!(r.s.turn, TurnMode::Smooth);
        r.goto(MenuItem::SnapAngle);
        r.tap(LEFT);
        r.tap(LEFT);
        r.tap(LEFT);
        assert_eq!(r.s.snap_angle_deg, 30);
        r.tap(LEFT);
        assert_eq!(r.s.snap_angle_deg, 30, "numeric lists clamp");
        r.goto(MenuItem::Vignette);
        r.tap(OK);
        assert!(r.s.vignette);
        r.tap(LEFT);
        assert!(!r.s.vignette);
        r.goto(MenuItem::Hud);
        r.tap(RIGHT);
        assert_eq!(r.s.hud_mode, HudFollowMode::HeadLocked);
        r.tap(LEFT);
        r.tap(LEFT);
        assert_eq!(r.s.hud_mode, HudFollowMode::WorldLocked);
        assert_eq!(
            r.ev,
            vec![
                VrMenuEvent::Turn(TurnMode::Snap),
                VrMenuEvent::Turn(TurnMode::Smooth),
                VrMenuEvent::SnapAngle(60),
                VrMenuEvent::SnapAngle(45),
                VrMenuEvent::SnapAngle(30),
                VrMenuEvent::Vignette(true),
                VrMenuEvent::Vignette(false),
                VrMenuEvent::HudMode(HudFollowMode::HeadLocked),
                VrMenuEvent::HudMode(HudFollowMode::LazyFollow),
                VrMenuEvent::HudMode(HudFollowMode::WorldLocked),
            ]
        );
    }

    #[test]
    fn msaa_and_render_scale_cycle() {
        let mut r = Rig::new();
        r.open();
        r.goto(MenuItem::Msaa);
        assert_eq!(r.s.msaa, 4);
        r.tap(RIGHT);
        assert_eq!(r.s.msaa, 8);
        r.tap(RIGHT);
        assert_eq!(r.s.msaa, 8, "clamps at 8x");
        r.tap(OK);
        assert_eq!(r.s.msaa, 1, "A cycles back to off");
        r.goto(MenuItem::RenderScale);
        r.tap(RIGHT);
        assert_eq!(r.s.render_scale, 1.2);
        for _ in 0..20 {
            r.tap(LEFT);
        }
        assert_eq!(r.s.render_scale, 0.6);
        assert_eq!(&r.ev[..3], &[VrMenuEvent::Msaa(8), VrMenuEvent::Msaa(1), VrMenuEvent::RenderScale(1.2)]);
        assert_eq!(r.ev.last(), Some(&VrMenuEvent::RenderScale(0.6)));
    }

    #[test]
    fn recenter_noclip_and_close() {
        let mut r = Rig::new();
        r.open();
        r.goto(MenuItem::Recenter);
        r.tap(OK);
        assert_eq!(r.ev, vec![VrMenuEvent::Recenter]);
        assert!(r.m.open, "recenter keeps the menu open");
        r.goto(MenuItem::Noclip);
        r.tap(OK);
        assert!(r.s.noclip);
        r.tap(RIGHT);
        assert!(!r.s.noclip);
        r.goto(MenuItem::Close);
        r.tap(OK);
        assert!(!r.m.open);
        assert_eq!(r.ev, vec![VrMenuEvent::Recenter, VrMenuEvent::Noclip(true), VrMenuEvent::Noclip(false), VrMenuEvent::Closed]);
        // B closes too
        r.open();
        r.tap(CANCEL);
        assert!(!r.m.open);
    }

    #[test]
    fn warp_selects_and_fires_then_closes() {
        let mut r = Rig::new();
        r.open();
        assert_eq!(r.m.item(), MenuItem::Warp);
        r.tap(LEFT);
        assert_eq!(r.s.warp_index, WARP_LEVELS.len() - 1, "warp list wraps");
        r.tap(RIGHT);
        r.tap(RIGHT);
        r.tap(RIGHT);
        assert_eq!(WARP_LEVELS[r.s.warp_index], "EP1/L03");
        assert!(r.ev.is_empty(), "choosing a level does not warp yet");
        r.tap(OK);
        assert_eq!(r.ev, vec![VrMenuEvent::Warp("EP1/L03"), VrMenuEvent::Closed]);
        assert!(!r.m.open);
    }

    #[test]
    fn stick_and_merge() {
        let i = VrMenuInput::default().with_stick(0.0, 0.7);
        assert!(i.up && !i.down);
        let i = VrMenuInput::default().with_stick(-0.65, -0.59);
        assert!(i.left && !i.down);
        let m = VrMenuInput { grip_left: true, ..NONE }.or(VrMenuInput { grip_right: true, ..NONE });
        assert!(m.grip_left && m.grip_right);
    }

    #[test]
    fn warp_levels_are_valid_level_names() {
        for l in WARP_LEVELS {
            let (ep, lv) = l.split_once('/').unwrap();
            assert!(ep.starts_with("EP") && lv.starts_with('L'), "{l}");
        }
        let mut v = WARP_LEVELS.to_vec();
        v.dedup();
        assert_eq!(v.len(), WARP_LEVELS.len());
    }

    #[test]
    fn menu_raster_is_readable() {
        let mut m = VrMenu { open: true, ..Default::default() };
        let s = VrMenuSettings::default();
        let c = render_menu(&m, &s, MENU_RES.0, MENU_RES.1);
        assert_eq!(c.px.len(), (960 * 720 * 4) as usize);
        assert_eq!(c.pixel(2, 2), BORDER);
        assert_eq!(c.pixel(480, 700), BG);
        // the selected row is highlighted, the others are not
        assert_eq!(c.pixel(30, ROW_Y0 as u32), SEL_BG);
        assert_eq!(c.pixel(30, (ROW_Y0 + ROW_H) as u32), BG);
        m.cursor = 1;
        let c2 = render_menu(&m, &s, MENU_RES.0, MENU_RES.1);
        assert_eq!(c2.pixel(30, (ROW_Y0 + ROW_H) as u32), SEL_BG);
        // every row's label and value fit inside the frame without overlapping
        for it in MenuItem::ALL {
            let lw = Canvas::text_width(it.label(), ITEM_SCALE);
            let vw = it.value(&s).map_or(0, |v| Canvas::text_width(&format!("< {v} >"), ITEM_SCALE));
            assert!(48 + lw + 24 < 960 - 48 - vw, "{it:?}");
        }
        let worst = WARP_LEVELS.iter().map(|l| Canvas::text_width(&format!("< {l} >"), ITEM_SCALE)).max().unwrap();
        assert!(48 + Canvas::text_width("WARP TO", ITEM_SCALE) + 24 < 960 - 48 - worst);
        let last = ROW_Y0 + MenuItem::ALL.len() as i32 * ROW_H;
        assert!(last < 720 - 50, "rows end above the hint line");
        // glyph cap height 28 px: on the 1280x960 / 34 deg panel the menu is 1:1, ~0.74 deg tall text
        assert_eq!(7 * ITEM_SCALE, 28);
    }

    #[test]
    fn font_covers_menu_text() {
        let q = glyph('?');
        let mut texts: Vec<String> = MenuItem::ALL.iter().map(|i| i.label().to_string()).collect();
        texts.push("MYSTERY MAYHEM VR".into());
        texts.push("UP/DOWN SELECT  LEFT/RIGHT CHANGE  A OK  B CLOSE".into());
        texts.extend(WARP_LEVELS.iter().map(|l| format!("< {l} >")));
        for t in &texts {
            for ch in t.chars() {
                assert!(ch == '?' || glyph(ch) != q, "missing glyph {ch:?} in {t}");
            }
        }
        assert_ne!(glyph('A'), glyph('B'));
    }

    // ---- mock PNGs (written when VRB_PNG_DIR is set) ----
    fn crc32(data: &[u8]) -> u32 {
        let mut c = 0xFFFF_FFFFu32;
        for &b in data {
            c ^= b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
        }
        !c
    }
    fn png(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
        let mut raw = Vec::with_capacity((w * h * 4 + h) as usize);
        for y in 0..h as usize {
            raw.push(0);
            raw.extend_from_slice(&rgba[y * w as usize * 4..(y + 1) * w as usize * 4]);
        }
        let mut z = vec![0x78, 0x01];
        let chunks: Vec<&[u8]> = raw.chunks(65535).collect();
        for (i, ch) in chunks.iter().enumerate() {
            z.push((i + 1 == chunks.len()) as u8);
            let l = ch.len() as u16;
            z.extend_from_slice(&l.to_le_bytes());
            z.extend_from_slice(&(!l).to_le_bytes());
            z.extend_from_slice(ch);
        }
        let (mut a, mut b) = (1u32, 0u32);
        for &x in &raw {
            a = (a + x as u32) % 65521;
            b = (b + a) % 65521;
        }
        z.extend_from_slice(&((b << 16) | a).to_be_bytes());
        let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        let mut chunk = |t: &[u8; 4], d: &[u8]| {
            out.extend_from_slice(&(d.len() as u32).to_be_bytes());
            let mut cd = t.to_vec();
            cd.extend_from_slice(d);
            out.extend_from_slice(&cd);
            out.extend_from_slice(&crc32(&cd).to_be_bytes());
        };
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&w.to_be_bytes());
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        chunk(b"IHDR", &ihdr);
        chunk(b"IDAT", &z);
        chunk(b"IEND", &[]);
        out
    }

    /// Mock frames of the menu as it appears on the HUD panel (composited over a checkerboard "scene" so the
    /// translucency is visible). Run: `VRB_PNG_DIR=<dir> cargo test --features game,vr --lib vr::menu`.
    #[test]
    fn mock_menu_pngs() {
        let Some(dir) = std::env::var_os("VRB_PNG_DIR") else { return };
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut r = Rig::new();
        r.open();
        let shots: [(&str, &[VrMenuInput]); 4] =
            [("menu_open", &[]), ("menu_hud_mode", &[DOWN, DOWN, DOWN, DOWN, RIGHT]), ("menu_msaa_8x", &[DOWN, RIGHT]), ("menu_warp_ep3", &[UP, UP, UP, UP, UP, LEFT, LEFT, LEFT, LEFT, LEFT, LEFT, LEFT, LEFT, LEFT, LEFT, LEFT, LEFT, LEFT, LEFT, LEFT, LEFT, LEFT, LEFT, LEFT])];
        for (name, inputs) in shots {
            for i in inputs {
                r.tap(*i);
            }
            // the panel: 1280x960, menu 960x720 centred (75%), over a grey checkerboard
            let (pw, ph) = (1280u32, 960u32);
            let mut panel = vec![0u8; (pw * ph * 4) as usize];
            for y in 0..ph {
                for x in 0..pw {
                    let v = if ((x / 80) + (y / 80)) % 2 == 0 { 70 } else { 110 };
                    let i = ((y * pw + x) * 4) as usize;
                    panel[i..i + 4].copy_from_slice(&[v, v, v + 20, 255]);
                }
            }
            let m = render_menu(&r.m, &r.s, MENU_RES.0, MENU_RES.1);
            let (ox, oy) = ((pw - m.w) / 2, (ph - m.h) / 2);
            for y in 0..m.h {
                for x in 0..m.w {
                    let s = m.pixel(x, y);
                    let i = (((y + oy) * pw + x + ox) * 4) as usize;
                    let a = s[3] as u32;
                    for k in 0..3 {
                        panel[i + k] = ((s[k] as u32 * a + panel[i + k] as u32 * (255 - a)) / 255) as u8;
                    }
                }
            }
            std::fs::write(dir.join(format!("{name}.png")), png(pw, ph, &panel)).unwrap();
            std::fs::write(dir.join(format!("{name}_raw960.png")), png(m.w, m.h, &m.px)).unwrap();
        }
        assert!(dir.join("menu_open.png").is_file());
    }
}
