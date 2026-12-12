//! VR-C (feature `vr`): Quest Touch controllers + Xbox / XInput gamepads -> the PS2 [`PadState`] the game reads.
//!
//! Path per frame ([`VrInput::step`]):
//! 1. Touch: the raw `qvr_touch_state` (VR-A's session fills [`VrTouchFeed`], or the hidden mock script in tests) goes
//!    through questvr's mapper (`qvr_mapper_update` over FFI; the pure-Rust [`questvr_sys::soft::SoftMapper`] when the
//!    dist is not linked). Chords: X+Y = START (Duff's Quest 3 over Steam Link never delivers the left Menu button,
//!    INTEGRATION.md 5), both grips held 0.6 s = mod menu, R3 held 1.0 s = recenter, Menu short = START pulse.
//! 2. Gamepads: every connected gilrs pad (Bevy `Gamepad`) -> the same XInput-shaped pad (South = A, ...).
//!    R3 held 1.0 s = recenter like the Touch gesture (the button still reaches the game); the gamepad opens VR-B's
//!    menu with Back (VR-B reads it itself; an optional LB+RB hold gesture is off by default).
//! 3. Merge with questvr's rule (`qvr_pad_merge`): buttons OR, triggers max, each stick axis the one further from centre,
//!    so Touch and gamepad work at the same time and a resting device never cancels the other.
//! 4. -> PS2 pad with the game's own mapping (A = cross, B = circle, X = square, Y = triangle, LB/RB = L1/R1,
//!    LT/RT = L2/R2, sticks clicks = L3/R3, Back = select, Start = start; `host::HostInput::to_pad` fills the bytes and the
//!    pressure slots). Short pulses (an 80 ms START) are latched until the game samples them ([`VrInput::take_pad`]).
//!
//! The game binary combines this with its keyboard / gamepad pad through [`merge_into`] (OR + further-from-centre per
//! stick byte; merging the same gamepad twice is harmless). Recenter requests go to [`VrInputEvents`] (consumed by
//! [`super::comfort`]).
//!
//! VR-B's menu ([`super::menu`]): [`vr_menu_bridge_system`] writes the Touch side of [`VrMenuInput`] every frame
//! (grips, left stick as d-pad, A = confirm, B = cancel, a Menu-button hold = one Back press); VR-B toggles its menu on
//! the both-grips 0.6 s hold itself and reads the gamepad. While [`VrMenuOpen`] is true the pad sent to the game is
//! neutral, and after it closes nothing reaches the game until every button is released (no stray A / B).
//! `VrInputEvents::modmenu_open` mirrors [`VrMenuOpen`].
use bevy::input::gamepad::{Gamepad, GamepadAxis, GamepadButton};
use bevy::prelude::*;

use super::menu::{VrMenuInput, VrMenuOpen};
use crate::engine::input::host::HostInput;
use crate::engine::input::{PadState, pad};
use questvr_sys::{self as qvr, TouchMapper, qvr_mapper_config, qvr_pad_state, qvr_touch_state};

/// Input options (VR-B's menu edits them; defaults = the shard spec).
#[derive(Resource, Clone, Debug, PartialEq)]
pub struct VrInputSettings {
    /// questvr mapper config (deadzone 0.15, digital threshold 0.5, Menu hold 0.6 s, R3 hold 1.0 s, pulse 80 ms)
    pub mapper: qvr_mapper_config,
    /// Touch X+Y = START (chord slot 0)
    pub xy_start: bool,
    /// both grips held this long = mod menu (chord slot 1); 0 = off
    pub grips_modmenu_ms: u32,
    /// Touch R3 hold recenters
    pub recenter_hold: bool,
    /// analog trigger value above which L2/R2 are pressed (the game's `Controls::trigger_threshold`)
    pub trigger_threshold: f32,
    /// in menus the Touch left stick also drives the d-pad (the PS2 menus are d-pad driven)
    pub menu_stick_dpad: bool,
    pub menu_stick_threshold: f32,
    /// read the gilrs gamepads here (on by default; harmless if the game merges them too)
    pub read_gamepads: bool,
    /// gamepad radial drift deadzone (the game's `Controls::deadzone`)
    pub gamepad_deadzone: f32,
    /// gamepad R3 held this long = recenter; 0 = off
    pub gamepad_recenter_hold_s: f32,
    /// gamepad LB+RB held this long = mod-menu gesture; 0 = off (default: VR-B opens its menu with gamepad Back)
    pub gamepad_modmenu_hold_s: f32,
}

impl Default for VrInputSettings {
    fn default() -> Self {
        VrInputSettings {
            mapper: qvr_mapper_config::default(),
            xy_start: true,
            grips_modmenu_ms: 600,
            recenter_hold: true,
            trigger_threshold: 0.3,
            menu_stick_dpad: true,
            menu_stick_threshold: 0.5,
            read_gamepads: true,
            gamepad_deadzone: 0.15,
            gamepad_recenter_hold_s: 1.0,
            gamepad_modmenu_hold_s: 0.0,
        }
    }
}

/// Which device produced the last press (for prompts / the mod menu).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InputSource {
    #[default]
    None,
    Touch,
    Gamepad,
}

/// Gesture results. Counters only grow, so readers can tell new requests from old ones without an event queue.
#[derive(Resource, Clone, Debug, Default, PartialEq)]
pub struct VrInputEvents {
    /// mod menu open (toggled by every mod-menu gesture; VR-B may also set it false when its menu closes)
    pub modmenu_open: bool,
    pub modmenu_toggles: u32,
    /// recenter gestures not yet consumed by the comfort rig
    pub recenter_pending: bool,
    pub recenter_requests: u32,
    pub last_source: InputSource,
    /// questvr mapper backend in use: "questvr" (FFI) or "soft"
    pub backend: &'static str,
}

impl VrInputEvents {
    /// The comfort rig takes the pending recenter (true once per request).
    pub fn take_recenter(&mut self) -> bool {
        std::mem::take(&mut self.recenter_pending)
    }
}

/// One frame of input for [`VrInput::step`].
#[derive(Clone, Debug, Default)]
pub struct VrInputFrame {
    /// monotonic seconds
    pub now: f64,
    /// raw Touch state (None = controllers not tracked / no session)
    pub touch: Option<qvr_touch_state>,
    /// connected gamepads, already in the XInput-shaped layout ([`gamepad_to_qvr`])
    pub gamepads: Vec<qvr_pad_state>,
    /// a menu / title / pause screen is up (stick -> d-pad, no turn consumption)
    pub menu: bool,
    /// the comfort rig turns the view with the Touch right stick X: keep it away from the game camera
    pub consume_turn: bool,
    /// the N100F follow rig owns the whole right stick (Touch and gamepad: X orbits, Y zooms) and the game camera gets
    /// none of it (N100F pc_vr_pad zeroes the C-stick while the rig is live)
    pub rig_stick: bool,
    /// headset on (else Touch is ignored: the controllers lie on the desk)
    pub headset_on: bool,
    /// headset-off pause / resume: neutral pad, then wait until every button is released
    pub block: bool,
}

/// Small hold detector for the gamepad gestures (fires once per hold).
#[derive(Clone, Copy, Debug, Default)]
struct HoldTimer {
    since: Option<f64>,
    fired: bool,
}

impl HoldTimer {
    fn step(&mut self, down: bool, now: f64, hold_s: f32) -> bool {
        if !down || hold_s <= 0.0 {
            *self = HoldTimer::default();
            return false;
        }
        let since = *self.since.get_or_insert(now);
        if !self.fired && now - since + 1e-9 >= hold_s as f64 {
            self.fired = true;
            return true;
        }
        false
    }
}

/// The input merger (plain struct, unit tested; the Bevy system wraps it in [`VrInputState`]).
pub struct VrInput {
    pub settings: VrInputSettings,
    mapper: Box<dyn TouchMapper>,
    gp_r3: HoldTimer,
    gp_bumpers: HoldTimer,
    /// buttons pressed since the last take_pad (short pulses survive until the game samples them)
    latch: u16,
    wait_release: bool,
    prev_buttons: u16,
    /// last mapped Touch pad / merged gamepad pad (XInput layout) and the final PS2 pad
    pub touch_pad: qvr_pad_state,
    pub gamepad_pad: qvr_pad_state,
    pub pad: PadState,
    /// Touch right stick X after the deadzone (the comfort rig's turn axis), -1..1, + = right
    pub turn_axis: f32,
    /// right stick Y, raw (the follow rig's zoom; it shapes it), -1..1, + = pushed forward
    pub zoom_axis: f32,
    pub events: VrInputEvents,
    /// the Touch state the mapper saw this frame (neutral while off) and its QVR_MAPPER_EVT_* bits
    pub touch: qvr_touch_state,
    pub mapper_events: u32,
}

impl VrInput {
    pub fn new(settings: VrInputSettings) -> VrInput {
        let mapper = build_mapper(&settings);
        let events = VrInputEvents { backend: mapper.backend(), ..Default::default() };
        VrInput { settings, mapper, gp_r3: HoldTimer::default(), gp_bumpers: HoldTimer::default(), latch: 0, wait_release: false, prev_buttons: 0, touch_pad: qvr_pad_state::default(), gamepad_pad: qvr_pad_state::default(), pad: neutral_pad(), turn_axis: 0.0, zoom_axis: 0.0, events, touch: qvr_touch_state { active: 0, ..Default::default() }, mapper_events: 0 }
    }

    /// Same, with a given mapper backend (tests run both the questvr and the soft mapper).
    pub fn with_mapper(settings: VrInputSettings, mut mapper: Box<dyn TouchMapper>) -> VrInput {
        configure_mapper(mapper.as_mut(), &settings);
        let mut v = VrInput::new(settings);
        v.events.backend = mapper.backend();
        v.mapper = mapper;
        v
    }

    /// Rebuild the mapper after a settings change (VR-B's menu).
    pub fn apply_settings(&mut self, settings: VrInputSettings) {
        self.mapper = build_mapper(&settings);
        self.events.backend = self.mapper.backend();
        self.settings = settings;
    }

    pub fn backend(&self) -> &'static str {
        self.mapper.backend()
    }

    /// One frame: map Touch, read gamepads, merge, -> PS2 pad (also stored in `self.pad`).
    pub fn step(&mut self, f: &VrInputFrame) -> PadState {
        // Touch through the questvr mapper (fed a neutral state while the headset is off, so holds / pulses reset)
        let touch = match f.touch {
            Some(t) if f.headset_on && t.active != 0 => t,
            _ => qvr_touch_state { active: 0, ..Default::default() },
        };
        let (mut tp, tev) = self.mapper.update(&touch, f.now);
        self.touch = touch;
        self.mapper_events = tev;
        let dz = self.settings.mapper.stick_deadzone;
        self.turn_axis = if touch.active != 0 { qvr::stick_deadzone(touch.stick[1][0], 0.0, dz).0 } else { 0.0 };
        self.zoom_axis = if touch.active != 0 { touch.stick[1][1].clamp(-1.0, 1.0) } else { 0.0 };
        if f.menu && self.settings.menu_stick_dpad {
            tp.buttons |= stick_dpad(tp.lx, tp.ly, self.settings.menu_stick_threshold);
        }
        if f.consume_turn && !f.menu {
            tp.rx = 0.0;
        }
        let rig_stick = f.rig_stick && !f.menu;
        if rig_stick {
            tp.ry = 0.0;
        }
        self.touch_pad = tp;

        // gamepads (all connected pads OR-merged, like questvr's merge)
        let mut gp = qvr_pad_state::default();
        for p in &f.gamepads {
            qvr::pad_merge(&mut gp, p);
        }
        if rig_stick {
            // the further-pushed of Touch and gamepad drives the rig; the game camera sees a centred stick
            let gx = qvr::stick_deadzone(gp.rx.clamp(-1.0, 1.0), 0.0, dz).0;
            if gx.abs() > self.turn_axis.abs() {
                self.turn_axis = gx;
            }
            if gp.ry.abs() > self.zoom_axis.abs() {
                self.zoom_axis = gp.ry.clamp(-1.0, 1.0);
            }
            gp.rx = 0.0;
            gp.ry = 0.0;
        }
        self.gamepad_pad = gp;
        let gp_recenter = self.gp_r3.step(gp.buttons & qvr::QVR_PAD_RTHUMB != 0, f.now, self.settings.gamepad_recenter_hold_s);
        let both_bumpers = qvr::QVR_PAD_LB | qvr::QVR_PAD_RB;
        let gp_modmenu = self.gp_bumpers.step(gp.buttons & both_bumpers == both_bumpers, f.now, self.settings.gamepad_modmenu_hold_s);

        // gestures
        if tev & qvr::QVR_MAPPER_EVT_MODMENU != 0 || gp_modmenu {
            self.events.modmenu_open = !self.events.modmenu_open;
            self.events.modmenu_toggles += 1;
        }
        if tev & qvr::QVR_MAPPER_EVT_RECENTER != 0 || gp_recenter {
            self.events.recenter_pending = true;
            self.events.recenter_requests += 1;
        }

        // merge, -> PS2
        let mut merged = tp;
        qvr::pad_merge(&mut merged, &gp);
        let mut out = qvr_to_ps2(&merged, self.settings.trigger_threshold);
        let new = out.buttons & !self.prev_buttons;
        if new != 0 {
            let touch_new = qvr_to_ps2(&tp, self.settings.trigger_threshold).buttons & new;
            self.events.last_source = if touch_new != 0 { InputSource::Touch } else { InputSource::Gamepad };
        }
        self.prev_buttons = out.buttons;

        // headset-off pause / resume: neutral pad, then nothing until every button is released (no stray press)
        if f.block {
            self.wait_release = true;
        }
        if self.wait_release {
            if f.block || out.buttons != 0 {
                out = neutral_pad();
            } else {
                self.wait_release = false;
            }
        }
        self.latch |= out.buttons;
        self.pad = out;
        out
    }

    /// The Touch side of VR-B's menu input for this frame: grips, left stick as d-pad, A = confirm, B = cancel, and one
    /// Back press when the mapper reports a mod-menu hold that did not come from the grips (the left Menu hold; VR-B
    /// counts the both-grips hold itself, so it is not passed twice).
    pub fn menu_input(&self) -> VrMenuInput {
        let t = &self.touch;
        if t.active == 0 {
            return VrMenuInput::default();
        }
        let thr = self.settings.mapper.digital_threshold;
        let (gl, gr) = (t.grip[0] >= thr, t.grip[1] >= thr);
        VrMenuInput {
            grip_left: gl,
            grip_right: gr,
            back: self.mapper_events & qvr::QVR_MAPPER_EVT_MODMENU != 0 && !(gl && gr),
            confirm: t.buttons & qvr::QVR_TOUCH_A != 0,
            cancel: t.buttons & qvr::QVR_TOUCH_B != 0,
            ..Default::default()
        }
        .with_stick(t.stick[0][0], t.stick[0][1])
    }

    /// The pad for the game's next logic step: current buttons plus every press since the last take (a 1-frame pulse
    /// is never lost when the game samples at another rate).
    pub fn take_pad(&mut self) -> PadState {
        let mut p = self.pad;
        crate::engine::input::host::latch_taps(&mut self.latch, &mut p);
        self.latch = self.pad.buttons;
        p
    }
}

fn configure_mapper(m: &mut dyn TouchMapper, s: &VrInputSettings) {
    if s.xy_start {
        let _ = m.set_chord_by_name(0, "x+y", "start");
    }
    if s.grips_modmenu_ms > 0 {
        let _ = m.set_chord_by_name(1, "l_grip+r_grip", "modmenu");
        let _ = m.set_chord_hold(1, s.grips_modmenu_ms.min(qvr::QVR_MAPPER_MAX_CHORD_HOLD_MS));
    }
    m.set_recenter_hold_enabled(s.recenter_hold);
}

fn build_mapper(s: &VrInputSettings) -> Box<dyn TouchMapper> {
    let mut cfg = s.mapper;
    cfg.struct_size = std::mem::size_of::<qvr_mapper_config>() as u32;
    let mut m = qvr::new_mapper(&cfg);
    configure_mapper(m.as_mut(), s);
    m
}

/// Neutral DualShock pad (connected, analog mode, sticks centred).
pub fn neutral_pad() -> PadState {
    PadState::default()
}

fn stick_dpad(x: f32, y: f32, th: f32) -> u32 {
    let mut b = 0;
    if y > th {
        b |= qvr::QVR_PAD_DPAD_UP;
    }
    if y < -th {
        b |= qvr::QVR_PAD_DPAD_DOWN;
    }
    if x < -th {
        b |= qvr::QVR_PAD_DPAD_LEFT;
    }
    if x > th {
        b |= qvr::QVR_PAD_DPAD_RIGHT;
    }
    b
}

/// XInput-shaped pad bit -> PS2 pad bit (the game's default gamepad mapping, `host::Controls::default().gamepad`).
pub const QVR_TO_PS2: [(u32, u16); 14] = [
    (qvr::QVR_PAD_A, pad::CROSS),
    (qvr::QVR_PAD_B, pad::CIRCLE),
    (qvr::QVR_PAD_X, pad::SQUARE),
    (qvr::QVR_PAD_Y, pad::TRIANGLE),
    (qvr::QVR_PAD_LB, pad::L1),
    (qvr::QVR_PAD_RB, pad::R1),
    (qvr::QVR_PAD_LTHUMB, pad::L3),
    (qvr::QVR_PAD_RTHUMB, pad::R3),
    (qvr::QVR_PAD_BACK, pad::SELECT),
    (qvr::QVR_PAD_START, pad::START),
    (qvr::QVR_PAD_DPAD_UP, pad::UP),
    (qvr::QVR_PAD_DPAD_DOWN, pad::DOWN),
    (qvr::QVR_PAD_DPAD_LEFT, pad::LEFT),
    (qvr::QVR_PAD_DPAD_RIGHT, pad::RIGHT),
];

/// XInput-shaped pad -> PS2 pad (bytes + pressure through `HostInput::to_pad`).
pub fn qvr_to_ps2(p: &qvr_pad_state, trigger_threshold: f32) -> PadState {
    let mut h = HostInput::default();
    for (q, ps2) in QVR_TO_PS2 {
        if p.buttons & q != 0 {
            h.buttons |= ps2;
        }
    }
    h.left = (p.lx.clamp(-1.0, 1.0), p.ly.clamp(-1.0, 1.0));
    h.right = (p.rx.clamp(-1.0, 1.0), p.ry.clamp(-1.0, 1.0));
    h.l2 = p.lt.clamp(0.0, 1.0);
    h.r2 = p.rt.clamp(0.0, 1.0);
    h.apply_triggers(trigger_threshold);
    h.to_pad()
}

/// Combine the game's own pad (keyboard + gamepad path) with the VR pad: buttons OR, pressure max, each stick byte the
/// one further from centre. `connected` if either is.
pub fn merge_into(base: PadState, vr: PadState) -> PadState {
    let far = |a: u8, b: u8| if (b as i16 - 128).abs() > (a as i16 - 128).abs() { b } else { a };
    let mut p = base;
    p.connected = base.connected || vr.connected;
    p.buttons |= vr.buttons;
    p.lx = far(base.lx, vr.lx);
    p.ly = far(base.ly, vr.ly);
    p.rx = far(base.rx, vr.rx);
    p.ry = far(base.ry, vr.ry);
    for (d, s) in p.pressure.iter_mut().zip(vr.pressure) {
        *d = (*d).max(s);
    }
    p
}

/// One Bevy (gilrs) gamepad -> XInput-shaped pad (South = A, East = B, West = X, North = Y, LeftTrigger = LB, ...).
pub fn gamepad_to_qvr(gp: &Gamepad, deadzone: f32) -> qvr_pad_state {
    const MAP: [(GamepadButton, u32); 14] = [
        (GamepadButton::South, qvr::QVR_PAD_A),
        (GamepadButton::East, qvr::QVR_PAD_B),
        (GamepadButton::West, qvr::QVR_PAD_X),
        (GamepadButton::North, qvr::QVR_PAD_Y),
        (GamepadButton::LeftTrigger, qvr::QVR_PAD_LB),
        (GamepadButton::RightTrigger, qvr::QVR_PAD_RB),
        (GamepadButton::LeftThumb, qvr::QVR_PAD_LTHUMB),
        (GamepadButton::RightThumb, qvr::QVR_PAD_RTHUMB),
        (GamepadButton::Select, qvr::QVR_PAD_BACK),
        (GamepadButton::Start, qvr::QVR_PAD_START),
        (GamepadButton::DPadUp, qvr::QVR_PAD_DPAD_UP),
        (GamepadButton::DPadDown, qvr::QVR_PAD_DPAD_DOWN),
        (GamepadButton::DPadLeft, qvr::QVR_PAD_DPAD_LEFT),
        (GamepadButton::DPadRight, qvr::QVR_PAD_DPAD_RIGHT),
    ];
    let mut p = qvr_pad_state::default();
    for (b, bit) in MAP {
        if gp.pressed(b) {
            p.buttons |= bit;
        }
    }
    let axis = |a: GamepadAxis| gp.get(a).unwrap_or(0.0);
    let (lx, ly) = crate::engine::input::host::drift_deadzone(axis(GamepadAxis::LeftStickX), axis(GamepadAxis::LeftStickY), deadzone);
    let (rx, ry) = crate::engine::input::host::drift_deadzone(axis(GamepadAxis::RightStickX), axis(GamepadAxis::RightStickY), deadzone);
    (p.lx, p.ly, p.rx, p.ry) = (lx, ly, rx, ry);
    p.lt = gp.get(GamepadButton::LeftTrigger2).unwrap_or(0.0);
    p.rt = gp.get(GamepadButton::RightTrigger2).unwrap_or(0.0);
    p
}

// ------------------------------------------------------------------ Bevy side
/// The merger as a resource.
#[derive(Resource)]
pub struct VrInputState(pub VrInput);

impl Default for VrInputState {
    fn default() -> Self {
        VrInputState(VrInput::new(VrInputSettings::default()))
    }
}

/// Raw Touch state for this frame, written by VR-A's session (`qvr_get_touch` / `qvr_get_input_snapshot`) or a mock.
#[derive(Resource, Clone, Debug, Default)]
pub struct VrTouchFeed {
    pub touch: Option<qvr_touch_state>,
}

/// Frame context for the merger: written by the comfort rig's headset-pause system and the scene context.
#[derive(Resource, Clone, Debug)]
pub struct VrInputContext {
    pub menu: bool,
    pub consume_turn: bool,
    pub rig_stick: bool,
    pub headset_on: bool,
    pub block: bool,
}

impl Default for VrInputContext {
    fn default() -> Self {
        VrInputContext { menu: true, consume_turn: false, rig_stick: false, headset_on: true, block: false }
    }
}

/// The merged PS2 pad of this frame (`take_pad` semantics are on [`VrInputState`]).
#[derive(Resource, Clone, Copy, Debug)]
pub struct VrPad(pub PadState);

impl Default for VrPad {
    fn default() -> Self {
        VrPad(neutral_pad())
    }
}

/// Registers the input resources and [`vr_input_system`] (Update). VR-A's `vr::mod` adds this plugin.
pub struct VrInputPlugin;

impl Plugin for VrInputPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<VrInputSettings>()
            .init_resource::<VrInputState>()
            .init_resource::<VrTouchFeed>()
            .init_resource::<VrInputContext>()
            .init_resource::<VrInputEvents>()
            .init_resource::<VrPad>()
            .init_resource::<VrMenuInput>()
            .init_resource::<VrMenuOpen>()
            .add_systems(Update, (vr_input_system, vr_menu_bridge_system.after(vr_input_system).before(super::menu::vr_menu_system)));
    }
}

/// Touch feed + gilrs gamepads -> [`VrPad`], [`VrInputEvents`].
pub fn vr_input_system(
    time: Res<Time>,
    settings: Res<VrInputSettings>,
    feed: Res<VrTouchFeed>,
    ctx: Res<VrInputContext>,
    gamepads: Query<&Gamepad>,
    menu_open: Res<VrMenuOpen>,
    mut state: ResMut<VrInputState>,
    mut events: ResMut<VrInputEvents>,
    mut out: ResMut<VrPad>,
) {
    if settings.is_changed() && *settings != state.0.settings {
        state.0.apply_settings(settings.clone());
    }
    let dz = state.0.settings.gamepad_deadzone;
    let pads = if state.0.settings.read_gamepads { gamepads.iter().map(|g| gamepad_to_qvr(g, dz)).collect() } else { Vec::new() };
    // VR-B may close the mod menu itself: keep its flag
    state.0.events.modmenu_open = events.modmenu_open;
    state.0.events.recenter_pending = events.recenter_pending;
    // VR-B's menu owns the pad while open: neutral to the game, then wait for every button to be released
    let frame = VrInputFrame { now: time.elapsed_secs_f64(), touch: feed.touch, gamepads: pads, menu: ctx.menu || menu_open.0, consume_turn: ctx.consume_turn && !menu_open.0, rig_stick: ctx.rig_stick && !menu_open.0, headset_on: ctx.headset_on, block: ctx.block || menu_open.0 };
    out.0 = state.0.step(&frame);
    *events = state.0.events.clone();
}

/// Touch -> VR-B's [`VrMenuInput`] (runs before `vr_menu_system`); `VrInputEvents::modmenu_open` mirrors [`VrMenuOpen`].
pub fn vr_menu_bridge_system(state: Res<VrInputState>, open: Res<VrMenuOpen>, mut menu_input: ResMut<VrMenuInput>, mut events: ResMut<VrInputEvents>) {
    *menu_input = state.0.menu_input();
    events.modmenu_open = open.0;
}

// ------------------------------------------------------------------ hidden mock input script
pub mod mock {
    //! Deterministic, hidden input script for tests (no window, no device, no OpenXR runtime, no SteamVR).
    //!
    //! Format = the questvr mock runtime script (INTEGRATION.md 6.1), so the same file can also drive the real mock
    //! runtime: `input <t> /user/hand/<left|right>/input/<trigger/value|squeeze/value|thumbstick/x|thumbstick/y|
    //! thumbstick/click|a/click|b/click|x/click|y/click|menu/click> <v>`, `state <t> synchronized|visible|focused|idle`,
    //! `head <t> x y z [yaw pitch roll]` / `head <t> hold`. Lines the questvr mock ignores (comments) carry the hidden
    //! extensions: `#@pad <t> <south|east|west|north|lb|rb|lthumb|rthumb|back|start|up|down|left|right|lt|rt|lx|ly|rx|ry> <v>`
    //! for an Xbox pad, and `#@ctx <t> title|menu|gameplay|cutscene` for the scene the test expects.
    use super::*;
    use bevy::math::{EulerRot, Quat, Vec3};

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Scene {
        Title,
        Menu,
        Gameplay,
        Cutscene,
    }

    #[derive(Clone, Debug, Default)]
    pub struct MockScript {
        /// (t, key, value) step inputs, Touch paths and `pad:<name>` keys
        inputs: Vec<(f64, String, f32)>,
        states: Vec<(f64, u32)>,
        scenes: Vec<(f64, Scene)>,
        head: Vec<(f64, Vec3, Quat)>,
    }

    /// One sampled instant.
    #[derive(Clone, Debug)]
    pub struct MockFrame {
        pub t: f64,
        pub touch: qvr_touch_state,
        pub gamepad: qvr_pad_state,
        pub session_state: u32,
        pub scene: Scene,
        pub head: Option<(Vec3, Quat)>,
    }

    impl MockScript {
        pub fn parse(text: &str) -> Result<MockScript, String> {
            let mut s = MockScript::default();
            for (n, raw) in text.lines().enumerate() {
                let line = raw.trim();
                let (hidden, body) = match line.strip_prefix("#@") {
                    Some(rest) => (true, rest),
                    None if line.starts_with('#') || line.is_empty() => continue,
                    None => (false, line),
                };
                let body = body.split('#').next().unwrap_or("").trim();
                let w: Vec<&str> = body.split_whitespace().collect();
                let err = |m: &str| format!("line {}: {m}: {raw}", n + 1);
                let t = |i: usize| w.get(i).and_then(|v| v.parse::<f64>().ok()).ok_or_else(|| err("bad time"));
                let f = |i: usize| w.get(i).and_then(|v| v.parse::<f32>().ok()).ok_or_else(|| err("bad value"));
                match (hidden, w.first().copied()) {
                    (false, Some("input")) => s.inputs.push((t(1)?, w.get(2).ok_or_else(|| err("no path"))?.to_string(), f(3)?)),
                    (false, Some("state")) => {
                        let st = match w.get(2).copied() {
                            Some("synchronized") => qvr::QVR_STATE_SYNCHRONIZED,
                            Some("visible") => qvr::QVR_STATE_VISIBLE,
                            Some("focused") => qvr::QVR_STATE_FOCUSED,
                            Some("idle") => qvr::QVR_STATE_IDLE,
                            Some("ready") => qvr::QVR_STATE_READY,
                            Some("stopping") => qvr::QVR_STATE_STOPPING,
                            _ => return Err(err("bad state")),
                        };
                        s.states.push((t(1)?, st));
                    }
                    (false, Some("head")) => {
                        let time = t(1)?;
                        if w.get(2) == Some(&"hold") {
                            if let Some(&(_, p, q)) = s.head.last() {
                                s.head.push((time, p, q));
                            }
                        } else {
                            let p = Vec3::new(f(2)?, f(3)?, f(4)?);
                            let deg = |i: usize| w.get(i).and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0).to_radians();
                            let q = Quat::from_euler(EulerRot::YXZ, deg(5), deg(6), deg(7));
                            s.head.push((time, p, q));
                        }
                    }
                    (false, Some("lhand" | "rhand" | "exit")) => {}
                    (true, Some("pad")) => s.inputs.push((t(1)?, format!("pad:{}", w.get(2).ok_or_else(|| err("no button"))?), f(3)?)),
                    (true, Some("ctx")) => {
                        let sc = match w.get(2).copied() {
                            Some("title") => Scene::Title,
                            Some("menu") => Scene::Menu,
                            Some("gameplay") => Scene::Gameplay,
                            Some("cutscene") => Scene::Cutscene,
                            _ => return Err(err("bad scene")),
                        };
                        s.scenes.push((t(1)?, sc));
                    }
                    (true, _) => {} // other hidden notes
                    _ => return Err(err("unknown line")),
                }
            }
            s.inputs.sort_by(|a, b| a.0.total_cmp(&b.0));
            s.states.sort_by(|a, b| a.0.total_cmp(&b.0));
            s.scenes.sort_by(|a, b| a.0.total_cmp(&b.0));
            s.head.sort_by(|a, b| a.0.total_cmp(&b.0));
            Ok(s)
        }

        fn value(&self, key: &str, t: f64) -> f32 {
            self.inputs.iter().rev().find(|(ti, k, _)| *ti <= t + 1e-9 && k == key).map_or(0.0, |x| x.2)
        }

        /// Pose of the scripted head at `t` (position lerp, rotation nlerp, holds outside the keys).
        pub fn head_at(&self, t: f64) -> Option<(Vec3, Quat)> {
            let first = self.head.first()?;
            if t <= first.0 {
                return Some((first.1, first.2));
            }
            for w in self.head.windows(2) {
                let (a, b) = (&w[0], &w[1]);
                if t <= b.0 {
                    let k = if b.0 > a.0 { ((t - a.0) / (b.0 - a.0)) as f32 } else { 1.0 };
                    return Some((a.1.lerp(b.1, k), a.2.lerp(b.2, k).normalize()));
                }
            }
            self.head.last().map(|l| (l.1, l.2))
        }

        pub fn end_time(&self) -> f64 {
            let last = |v: &[(f64, String, f32)]| v.last().map_or(0.0, |x| x.0);
            last(&self.inputs).max(self.states.last().map_or(0.0, |x| x.0)).max(self.scenes.last().map_or(0.0, |x| x.0)).max(self.head.last().map_or(0.0, |x| x.0))
        }

        pub fn sample(&self, t: f64) -> MockFrame {
            let hand = |h: &str, what: &str| self.value(&format!("/user/hand/{h}/input/{what}"), t);
            let mut touch = qvr_touch_state { active: 1, pose_valid: qvr::QVR_POSE_LEFT_VALID | qvr::QVR_POSE_RIGHT_VALID, ..Default::default() };
            touch.trigger = [hand("left", "trigger/value"), hand("right", "trigger/value")];
            touch.grip = [hand("left", "squeeze/value"), hand("right", "squeeze/value")];
            touch.stick = [[hand("left", "thumbstick/x"), hand("left", "thumbstick/y")], [hand("right", "thumbstick/x"), hand("right", "thumbstick/y")]];
            for (h, what, bit) in [
                ("left", "x/click", qvr::QVR_TOUCH_X),
                ("left", "y/click", qvr::QVR_TOUCH_Y),
                ("left", "thumbstick/click", qvr::QVR_TOUCH_LTHUMB),
                ("left", "menu/click", qvr::QVR_TOUCH_MENU),
                ("right", "a/click", qvr::QVR_TOUCH_A),
                ("right", "b/click", qvr::QVR_TOUCH_B),
                ("right", "thumbstick/click", qvr::QVR_TOUCH_RTHUMB),
            ] {
                if hand(h, what) >= 0.5 {
                    touch.buttons |= bit;
                }
            }
            let pv = |n: &str| self.value(&format!("pad:{n}"), t);
            let mut gp = qvr_pad_state::default();
            for (n, bit) in [
                ("south", qvr::QVR_PAD_A),
                ("east", qvr::QVR_PAD_B),
                ("west", qvr::QVR_PAD_X),
                ("north", qvr::QVR_PAD_Y),
                ("lb", qvr::QVR_PAD_LB),
                ("rb", qvr::QVR_PAD_RB),
                ("lthumb", qvr::QVR_PAD_LTHUMB),
                ("rthumb", qvr::QVR_PAD_RTHUMB),
                ("back", qvr::QVR_PAD_BACK),
                ("start", qvr::QVR_PAD_START),
                ("up", qvr::QVR_PAD_DPAD_UP),
                ("down", qvr::QVR_PAD_DPAD_DOWN),
                ("left", qvr::QVR_PAD_DPAD_LEFT),
                ("right", qvr::QVR_PAD_DPAD_RIGHT),
            ] {
                if pv(n) >= 0.5 {
                    gp.buttons |= bit;
                }
            }
            (gp.lt, gp.rt, gp.lx, gp.ly, gp.rx, gp.ry) = (pv("lt"), pv("rt"), pv("lx"), pv("ly"), pv("rx"), pv("ry"));
            let session_state = self.states.iter().rev().find(|s| s.0 <= t + 1e-9).map_or(qvr::QVR_STATE_FOCUSED, |s| s.1);
            let scene = self.scenes.iter().rev().find(|s| s.0 <= t + 1e-9).map_or(Scene::Title, |s| s.1);
            MockFrame { t, touch, gamepad: gp, session_state, scene, head: self.head_at(t) }
        }
    }

    /// The bundled VR-C script (title -> menus -> gameplay with Touch + gamepad, gestures, headset off / on).
    pub const VRC_SCRIPT: &str = include_str!("../../questvr-sys/scripts/vrc_mock_input.txt");
}

#[cfg(test)]
mod tests {
    use super::mock::{MockScript, Scene, VRC_SCRIPT};
    use super::*;
    use questvr_sys::soft::SoftMapper;

    const HZ: f64 = 90.0;

    fn frame(m: &mock::MockFrame) -> VrInputFrame {
        let menu = matches!(m.scene, Scene::Title | Scene::Menu);
        VrInputFrame { now: m.t, touch: Some(m.touch), gamepads: vec![m.gamepad], menu, consume_turn: m.scene == Scene::Gameplay, rig_stick: false, headset_on: qvr::headset_visible(m.session_state), block: !qvr::headset_visible(m.session_state) }
    }

    /// Runs the script from t0 to t1 at 90 Hz; returns (OR of PS2 buttons, last pad).
    fn run(v: &mut VrInput, s: &MockScript, t0: f64, t1: f64) -> (u16, PadState) {
        let (mut or, mut last) = (0u16, neutral_pad());
        let mut t = t0;
        while t < t1 - 1e-9 {
            let p = v.step(&frame(&s.sample(t)));
            or |= p.buttons;
            last = p;
            t += 1.0 / HZ;
        }
        (or, last)
    }

    fn backends() -> Vec<VrInput> {
        let mut v = vec![VrInput::with_mapper(VrInputSettings::default(), Box::new(SoftMapper::new(&qvr_mapper_config::default())))];
        if qvr::linked() {
            v.push(VrInput::new(VrInputSettings::default()));
        }
        v
    }

    #[test]
    fn default_backend_is_questvr_when_linked() {
        let v = VrInput::new(VrInputSettings::default());
        assert_eq!(v.backend(), if qvr::linked() { "questvr" } else { "soft" });
    }

    #[test]
    fn mapping_to_ps2() {
        let p = qvr_to_ps2(&qvr_pad_state { buttons: qvr::QVR_PAD_A | qvr::QVR_PAD_START | qvr::QVR_PAD_LB, lt: 0.9, lx: 1.0, ly: 1.0, ..Default::default() }, 0.3);
        assert_eq!(p.buttons, pad::CROSS | pad::START | pad::L1 | pad::L2);
        assert_eq!((p.lx, p.ly, p.rx, p.ry), (255, 1, 128, 128), "x right = 255, y up = 1 (libpad y down = 255)");
        assert!(p.pressure[10] >= 229);
    }

    #[test]
    fn merge_into_keeps_both() {
        let base = PadState { buttons: pad::CROSS, lx: 200, ..Default::default() };
        let vr = PadState { buttons: pad::START, lx: 100, ly: 10, ..Default::default() };
        let m = merge_into(base, vr);
        assert_eq!(m.buttons, pad::CROSS | pad::START);
        assert_eq!((m.lx, m.ly), (200, 10));
        assert_eq!(merge_into(m, m), m, "merging twice is harmless");
    }

    #[test]
    fn pulses_survive_until_taken() {
        let mut v = VrInput::with_mapper(VrInputSettings::default(), Box::new(SoftMapper::new(&qvr_mapper_config::default())));
        let gp = qvr_pad_state { buttons: qvr::QVR_PAD_START, ..Default::default() };
        v.step(&VrInputFrame { now: 0.0, gamepads: vec![gp], headset_on: true, ..Default::default() });
        v.step(&VrInputFrame { now: 0.011, headset_on: true, ..Default::default() });
        assert_eq!(v.pad.buttons, 0);
        assert!(v.take_pad().buttons & pad::START != 0, "a one-frame START reaches the next logic step");
        assert_eq!(v.take_pad().buttons, 0);
    }

    #[test]
    fn mock_script_parses() {
        let s = MockScript::parse(VRC_SCRIPT).expect("script");
        assert!(s.end_time() > 15.0);
        assert!(MockScript::parse("bogus 1 2").is_err());
        let f = s.sample(0.0);
        assert_eq!(f.scene, Scene::Title);
        assert_eq!(f.session_state, qvr::QVR_STATE_FOCUSED);
    }

    /// The hidden mock script drives title, menus and gameplay with Touch AND gamepad on every backend.
    #[test]
    fn hidden_mock_script_drives_menus_and_gameplay() {
        let s = MockScript::parse(VRC_SCRIPT).unwrap();
        for mut v in backends() {
            let b = v.backend();
            // title: Touch X+Y -> START
            let (or, _) = run(&mut v, &s, 0.0, 1.0);
            assert_eq!(or, 0, "{b}: idle title");
            let (or, _) = run(&mut v, &s, 1.0, 1.5);
            assert!(or & pad::START != 0, "{b}: Touch X+Y = START on the title");
            assert!(or & (pad::SQUARE | pad::TRIANGLE) == 0, "{b}: chorded X/Y do not leak");
            // title: gamepad START
            let (or, _) = run(&mut v, &s, 1.5, 2.5);
            assert!(or & pad::START != 0, "{b}: gamepad START on the title");
            // menu: Touch stick down -> d-pad down; gamepad d-pad down; Touch A confirms
            let (or, _) = run(&mut v, &s, 2.5, 3.4);
            assert!(or & pad::DOWN != 0, "{b}: Touch stick drives the menu d-pad");
            let (or, _) = run(&mut v, &s, 3.4, 3.9);
            assert!(or & pad::DOWN != 0, "{b}: gamepad d-pad in the menu");
            let (or, _) = run(&mut v, &s, 3.9, 4.5);
            assert!(or & pad::CROSS != 0, "{b}: Touch A = cross");
            assert_eq!(v.events.last_source, InputSource::Touch);
            // gameplay: Touch left stick forward + gamepad South at the same time
            let (or, last) = run(&mut v, &s, 5.0, 5.4);
            assert!(or & pad::CROSS != 0, "{b}: gamepad cross while Touch walks");
            assert!(last.ly < 20, "{b}: Touch stick forward reaches the game (ly {})", last.ly);
            assert!(last.buttons & pad::CROSS != 0);
            // gameplay: gamepad stick left + Touch trigger (R2) at once
            let (or, last) = run(&mut v, &s, 6.0, 6.4);
            assert!(or & pad::R2 != 0, "{b}: Touch trigger = R2 while the gamepad walks");
            assert!(last.lx < 20, "{b}: gamepad stick left (lx {})", last.lx);
            // Start in gameplay: Touch X+Y and gamepad Start
            let (or, _) = run(&mut v, &s, 6.5, 6.9);
            assert!(or & pad::START != 0, "{b}: X+Y = START in gameplay");
            run(&mut v, &s, 6.9, 7.0);
            let (or, _) = run(&mut v, &s, 7.0, 7.4);
            assert!(or & pad::START != 0, "{b}: gamepad START in gameplay");
            // quick grip squeeze = L1+R1, no mod menu
            let (or, _) = run(&mut v, &s, 7.5, 8.0);
            assert_eq!(or & (pad::L1 | pad::R1), pad::L1 | pad::R1, "{b}: quick squeeze = L1+R1");
            assert_eq!(v.events.modmenu_toggles, 0, "{b}: quick squeeze does not open the mod menu");
            // both grips held 0.9 s -> mod menu open; again -> closed
            run(&mut v, &s, 8.0, 9.5);
            assert_eq!((v.events.modmenu_toggles, v.events.modmenu_open), (1, true), "{b}: grips hold opens the mod menu");
            run(&mut v, &s, 9.5, 11.0);
            assert_eq!((v.events.modmenu_toggles, v.events.modmenu_open), (2, false), "{b}: grips hold again closes it");
            // R3 hold 1.3 s -> recenter; gamepad R3 hold -> recenter
            run(&mut v, &s, 11.0, 12.6);
            assert_eq!(v.events.recenter_requests, 1, "{b}: Touch R3 hold recenters");
            assert!(v.events.take_recenter() && !v.events.take_recenter());
            run(&mut v, &s, 12.6, 14.6);
            assert_eq!(v.events.recenter_requests, 2, "{b}: gamepad R3 hold recenters");
            // gamepad LB+RB hold is not a mod-menu gesture by default (VR-B opens its menu with gamepad Back)
            run(&mut v, &s, 14.6, 15.0);
            assert_eq!(v.events.modmenu_toggles, 2, "{b}: gamepad LB+RB stays L1+R1");
            // headset off: pad neutral even though Touch A and gamepad B are pressed
            let (or, _) = run(&mut v, &s, 15.2, 17.0);
            assert_eq!(or, 0, "{b}: nothing reaches the game while the headset is off");
            // back on: the still-held gamepad B stays blocked until released, then input flows again
            let (or, _) = run(&mut v, &s, 17.0, 17.5);
            assert_eq!(or, 0, "{b}: held button after resume is swallowed");
            let (or, _) = run(&mut v, &s, 17.5, 18.5);
            assert!(or & pad::CROSS != 0, "{b}: input resumes after release");
        }
    }

    #[test]
    fn gamepad_bumper_gesture_is_opt_in() {
        let s = VrInputSettings { gamepad_modmenu_hold_s: 0.6, ..Default::default() };
        let mut v = VrInput::with_mapper(s, Box::new(SoftMapper::new(&qvr_mapper_config::default())));
        let gp = qvr_pad_state { buttons: qvr::QVR_PAD_LB | qvr::QVR_PAD_RB, ..Default::default() };
        for i in 0..70 {
            v.step(&VrInputFrame { now: i as f64 / HZ, gamepads: vec![gp], headset_on: true, ..Default::default() });
        }
        assert_eq!(v.events.modmenu_toggles, 1);
    }

    #[test]
    fn vr_b_menu_input_from_touch() {
        let s = MockScript::parse(VRC_SCRIPT).unwrap();
        for mut v in backends() {
            let b = v.backend();
            let mut seen = VrMenuInput::default();
            let mut t = 2.5;
            while t < 4.5 {
                v.step(&frame(&s.sample(t)));
                seen = seen.or(v.menu_input());
                t += 1.0 / HZ;
            }
            assert!(seen.down && seen.confirm && !seen.back, "{b}: stick -> down, A -> confirm: {seen:?}");
            v.step(&frame(&s.sample(8.5)));
            let mi = v.menu_input();
            assert!(mi.grip_left && mi.grip_right && !mi.back, "{b}: grips pass through, no extra Back");
            // a left Menu hold (the mapper's own mod-menu gesture) becomes one Back press for VR-B
            let mut touch = qvr_touch_state::default();
            touch.buttons = qvr::QVR_TOUCH_MENU;
            let mut backs = 0;
            for i in 0..90 {
                v.step(&VrInputFrame { now: 30.0 + i as f64 / HZ, touch: Some(touch), headset_on: true, ..Default::default() });
                backs += v.menu_input().back as u32;
            }
            assert_eq!(backs, 1, "{b}: Menu hold = one Back");
        }
    }

    #[test]
    fn turn_axis_consumed_in_gameplay_only() {
        let mut v = VrInput::with_mapper(VrInputSettings::default(), Box::new(SoftMapper::new(&qvr_mapper_config::default())));
        let mut t = qvr_touch_state::default();
        t.stick[1] = [1.0, 0.0];
        let p = v.step(&VrInputFrame { now: 0.0, touch: Some(t), consume_turn: true, headset_on: true, ..Default::default() });
        assert_eq!(p.rx, 128, "turn stick X does not also spin the game camera");
        assert!(v.turn_axis > 0.99);
        let p = v.step(&VrInputFrame { now: 0.02, touch: Some(t), consume_turn: true, menu: true, headset_on: true, ..Default::default() });
        assert_eq!(p.rx, 255, "menus get the right stick");
        // the gamepad's right stick always reaches the game camera
        let gp = qvr_pad_state { rx: -1.0, ..Default::default() };
        let p = v.step(&VrInputFrame { now: 0.04, gamepads: vec![gp], consume_turn: true, headset_on: true, ..Default::default() });
        assert_eq!(p.rx, 1);
        // N100F follow rig: both pads' right sticks drive the rig (X orbit, Y zoom), the game camera gets none
        let gp = qvr_pad_state { rx: -1.0, ry: 0.8, ..Default::default() };
        let p = v.step(&VrInputFrame { now: 0.06, gamepads: vec![gp], consume_turn: true, rig_stick: true, headset_on: true, ..Default::default() });
        assert_eq!((p.rx, p.ry), (128, 128));
        assert!(v.turn_axis < -0.99 && (v.zoom_axis - 0.8).abs() < 1e-6);
        let mut t2 = qvr_touch_state::default();
        t2.stick[1] = [0.0, -0.9];
        let p = v.step(&VrInputFrame { now: 0.08, touch: Some(t2), consume_turn: true, rig_stick: true, headset_on: true, ..Default::default() });
        assert_eq!(p.ry, 128);
        assert!((v.zoom_axis + 0.9).abs() < 1e-6);
    }
}
