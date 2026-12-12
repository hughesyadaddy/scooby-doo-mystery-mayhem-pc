//! VR-C (feature `vr`): Night of 100 Frights-style third-person comfort rig layered on the game's own camera.
//!
//! The PS2 camera stays the third-person camera; the headset only adds head look on top of it:
//! - **Head look**: eye = game camera position + (yaw-only base) * recentred head pose. The base keeps the game camera's
//!   yaw (+ the player's own turn) and drops its pitch / roll by default (horizon stays level; `follow_game_pitch`).
//! - **Recenter** (Touch / gamepad R3 hold, the mod menu, or the first tracked pose): the current head yaw + position
//!   become "looking straight down the game camera"; resets the turn offset.
//! - **Turn**: 45 deg snap (one flick = one snap: fires past `snap_threshold`, re-arms below `snap_rearm`) or 90 deg/s
//!   smooth, from the Touch right stick X; only in gameplay (menus / cutscenes pass the stick through).
//! - **Vignette**: 0..1 tunnel amount from smooth turn, game camera rotation / speed / acceleration and stick motion;
//!   rises fast, falls slower; off at once in menus. VR-A / VR-B draw it (or `qvr_set_artificial_motion`).
//! - **Cutscene comfort**: horizon lock + position / yaw smoothing (`Stabilized`) and a short black blink on hard camera
//!   cuts instead of a teleport-jolt.
//! - **Headset off**: session state not VISIBLE/FOCUSED (questvr 5k) or proximity off for 0.25 s -> pause: in gameplay
//!   one START press opens the game's own pause menu, then the sim is frozen (`VrPause::freeze`) and input is blocked;
//!   back on and FOCUSED for 0.5 s -> unfreeze, input flows again once every button is released.
//!
//! VR-B's menu: [`VrMenuEvent`] Turn / SnapAngle / Vignette / Recenter are applied to [`ComfortSettings`] / the rig;
//! while [`VrMenuOpen`] is true the rig behaves as in a menu (no turn, no vignette).
//!
//! All the math is in plain structs ([`ComfortRig`], [`HeadsetPause`]) with unit tests; [`VrComfortPlugin`] wires them
//! to Bevy resources VR-A's session / stereo code fills ([`ComfortCameraIn`], [`HeadsetSignal`], [`VrSceneContext`]).
use bevy::math::{EulerRot, Quat, Vec3};
use bevy::prelude::*;
use questvr_sys as qvr;

use super::input::{VrInputContext, VrInputEvents, VrInputPlugin, VrInputState, VrPad, vr_input_system};
use super::menu::{TurnMode as MenuTurnMode, VrMenuEvent, VrMenuOpen};
use crate::engine::input::pad;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TurnMode {
    Off,
    #[default]
    Snap,
    Smooth,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CutsceneComfort {
    /// the game camera as is (still yaw-only base unless follow_game_pitch)
    Off,
    /// yaw-only base, blink on hard cuts
    HorizonLock,
    /// horizon lock + smoothed position / yaw + blink on hard cuts
    #[default]
    Stabilized,
}

/// What the game is showing (written by the game / VR-A; drives turn, vignette and pause rules).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SceneKind {
    #[default]
    Title,
    Menu,
    Gameplay,
    Cutscene,
    Loading,
}

impl SceneKind {
    pub fn is_menu(self) -> bool {
        matches!(self, SceneKind::Title | SceneKind::Menu | SceneKind::Loading)
    }
}

#[derive(Resource, Clone, Debug, PartialEq)]
pub struct ComfortSettings {
    pub turn_mode: TurnMode,
    pub snap_degrees: f32,
    pub smooth_degrees_per_s: f32,
    /// stick |x| that fires a snap, and the |x| it must fall under before the next one (hysteresis)
    pub snap_threshold: f32,
    pub snap_rearm: f32,
    /// smooth turn deadzone (rest rescaled to 0..1)
    pub smooth_deadzone: f32,
    /// black blink on each snap, seconds (0 = none)
    pub snap_blink_s: f32,
    pub vignette: bool,
    /// 0..1 maximum tunnel
    pub vignette_strength: f32,
    pub vignette_rise_per_s: f32,
    pub vignette_fall_per_s: f32,
    /// full vignette at this smooth-turn / game-camera yaw rate
    pub vignette_turn_ref_deg_s: f32,
    /// full vignette at this game camera speed (game units / s) and acceleration (units / s^2)
    pub vignette_speed_ref: f32,
    pub vignette_accel_ref: f32,
    /// keep the game camera's pitch in gameplay (default off: level horizon)
    pub follow_game_pitch: bool,
    /// apply head translation (6DoF) on top of the camera
    pub head_position: bool,
    /// game units per meter of head motion
    pub units_per_meter: f32,
    pub cutscene: CutsceneComfort,
    /// cutscene smoothing time constant, seconds
    pub cutscene_smoothing_s: f32,
    /// a camera jump larger than this (units in one frame) or `cut_angle_deg` of yaw is a hard cut
    pub cut_distance: f32,
    pub cut_angle_deg: f32,
    pub cut_blink_s: f32,
    pub recenter_resets_turn: bool,
    /// recenter by offsetting the head pose here (default). Set false if VR-A recentres the tracking space itself
    /// (`qvr_recenter`) for the same request, so it is not applied twice; the turn is still reset.
    pub software_recenter: bool,
    pub pause_on_headset_off: bool,
    pub headset_off_debounce_s: f32,
    pub headset_on_grace_s: f32,
    /// press START once when the headset comes off in gameplay (the game's own pause menu)
    pub open_pause_menu: bool,
    /// Night of 100 Frights follow rig (`pc_vr_rig_camera` / `update_mode` in its pc/src/vr.cpp): in gameplay the view
    /// sits on a level boom behind the character and orbits HIM (right stick X turns, Y zooms), never the PS2 camera;
    /// title, cutscenes, movies and loading go to the theater screen. false = the old head look on the game camera.
    pub follow_rig: bool,
    /// boom length (m): N100F rig_distance 3.5 units at 1.45 units/m
    pub rig_distance_m: f32,
    /// eye height above the character's feet (m) at [`Self::rig_distance_m`]; scales with the zoom (same look-down angle)
    pub rig_height_m: f32,
    pub rig_min_height_m: f32,
    /// the character moves this far before the rig follows (m), then at a constant speed (m/s)
    pub rig_deadzone_m: f32,
    pub rig_follow_speed_mps: f32,
    /// farther than this the rig is cut (fade) to the character: warps, doors, respawns (m)
    pub rig_max_lag_m: f32,
    /// right stick Y zoom range (m) and speed (m/s)
    pub zoom_min_m: f32,
    pub zoom_max_m: f32,
    pub zoom_speed_mps: f32,
    /// right stick deadzone for the orbit / zoom shaping
    pub stick_deadzone: f32,
    /// black fade of a cut (mode change world <-> theater, warp), seconds
    pub fade_s: f32,
}

impl Default for ComfortSettings {
    fn default() -> Self {
        ComfortSettings {
            // VR smoothness: Night of 100 Frights / Duff's live vr.ini: smooth turn 90 deg/s (snap = 90 deg), no vignette
            turn_mode: TurnMode::Smooth,
            snap_degrees: 90.0,
            smooth_degrees_per_s: 90.0,
            snap_threshold: 0.7,
            snap_rearm: 0.3,
            smooth_deadzone: 0.2,
            snap_blink_s: 0.06,
            vignette: false,
            vignette_strength: 0.6,
            vignette_rise_per_s: 8.0,
            vignette_fall_per_s: 3.0,
            vignette_turn_ref_deg_s: 90.0,
            vignette_speed_ref: 6.0,
            vignette_accel_ref: 12.0,
            follow_game_pitch: false,
            head_position: true,
            units_per_meter: 1.0,
            cutscene: CutsceneComfort::Stabilized,
            cutscene_smoothing_s: 0.25,
            cut_distance: 2.0,
            cut_angle_deg: 35.0,
            cut_blink_s: 0.15,
            recenter_resets_turn: true,
            software_recenter: true,
            pause_on_headset_off: true,
            headset_off_debounce_s: 0.25,
            headset_on_grace_s: 0.5,
            open_pause_menu: true,
            // N100F load_cfg() defaults (units at its 1.45 units/m converted to metres; this port's world is 1 unit/m)
            follow_rig: true,
            rig_distance_m: 3.5 / 1.45,
            rig_height_m: 1.8 / 1.45,
            rig_min_height_m: 0.9 / 1.45,
            rig_deadzone_m: 1.0 / 1.45,
            rig_follow_speed_mps: 7.0 / 1.45,
            rig_max_lag_m: 8.0 / 1.45,
            zoom_min_m: 1.0,
            zoom_max_m: 6.0,
            zoom_speed_mps: 2.0,
            stick_deadzone: 0.2,
            fade_s: 0.2,
        }
    }
}

/// One frame for [`ComfortRig::update`].
#[derive(Clone, Copy, Debug)]
pub struct ComfortInput {
    pub dt: f32,
    /// the game's third-person camera (world, Bevy axes: -Z forward)
    pub cam_pos: Vec3,
    pub cam_rot: Quat,
    /// latched head pose in the play space (meters), None = not tracked
    pub hmd: Option<(Vec3, Quat)>,
    /// Touch right stick X (-1..1, + = right)
    pub turn_axis: f32,
    pub recenter: bool,
    pub scene: SceneKind,
    /// stick-driven motion 0..1 (left stick magnitude) for the vignette
    pub move_amount: f32,
    /// the character the follow rig orbits (world, feet), None = no player (title, loading)
    pub player: Option<Vec3>,
    /// right stick Y (-1..1, + = pushed forward): follow rig zoom (push = closer)
    pub zoom_axis: f32,
}

impl Default for ComfortInput {
    fn default() -> Self {
        ComfortInput { dt: 1.0 / 90.0, cam_pos: Vec3::ZERO, cam_rot: Quat::IDENTITY, hmd: None, turn_axis: 0.0, recenter: false, scene: SceneKind::Gameplay, move_amount: 0.0, player: None, zoom_axis: 0.0 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ComfortOutput {
    /// rig base (game camera position, yaw-only rotation incl. the player's turn)
    pub base_pos: Vec3,
    pub base_rot: Quat,
    /// final head / eye-centre transform for VR-A's views
    pub eye_pos: Vec3,
    pub eye_rot: Quat,
    pub vignette: f32,
    /// turn applied this frame, radians (+ = left / CCW from above, questvr's sign)
    pub turn_delta: f32,
    /// a black blink of this many seconds should start now (snap, hard cut, recenter)
    pub blink: Option<f32>,
    pub cut: bool,
    pub recentered: bool,
    /// the Touch right stick X drives the turn: keep it from the game camera
    pub consume_turn: bool,
    /// N100F theater: the game's own picture on the room screen (title, cutscenes, movies, loading), no 3D world
    pub theater: bool,
    /// the follow rig owns the view (gameplay / pause on the boom): culling from the head, left stick head-relative
    pub follow: bool,
    /// yaw (+ = left) the left stick is relative to: the head's (N100F move_ref = head)
    pub move_yaw: f32,
}

impl Default for ComfortOutput {
    fn default() -> Self {
        ComfortOutput { base_pos: Vec3::ZERO, base_rot: Quat::IDENTITY, eye_pos: Vec3::ZERO, eye_rot: Quat::IDENTITY, vignette: 0.0, turn_delta: 0.0, blink: None, cut: false, recentered: false, consume_turn: false, theater: false, follow: false, move_yaw: 0.0 }
    }
}

/// Yaw of a camera rotation (Bevy -Z forward), radians, + = left (CCW from above).
pub fn yaw_of(q: Quat) -> f32 {
    let f = q * Vec3::NEG_Z;
    (-f.x).atan2(-f.z)
}

/// Pitch of a camera rotation, radians, + = up.
pub fn pitch_of(q: Quat) -> f32 {
    (q * Vec3::NEG_Z).y.clamp(-1.0, 1.0).asin()
}

/// Wrap an angle to -pi..pi.
pub fn wrap_angle(a: f32) -> f32 {
    let t = std::f32::consts::TAU;
    let mut r = (a + std::f32::consts::PI).rem_euclid(t) - std::f32::consts::PI;
    if r <= -std::f32::consts::PI {
        r += t;
    }
    r
}

#[derive(Clone, Copy, Debug)]
struct CamSample {
    raw_pos: Vec3,
    raw_yaw: f32,
    base_pos: Vec3,
    base_yaw: f32,
    vel: Vec3,
}

/// The comfort rig state.
#[derive(Clone, Debug)]
pub struct ComfortRig {
    /// accumulated player turn, radians (+ = left)
    pub turn_yaw: f32,
    pub snap_count: u32,
    pub vignette: f32,
    snap_armed: bool,
    recenter_yaw: f32,
    recenter_pos: Vec3,
    has_recentered: bool,
    prev: Option<CamSample>,
    smooth_pos: Vec3,
    smooth_yaw: f32,
    prev_scene: Option<SceneKind>,
    /// N100F follow rig: boom yaw (+ = left; None = take the game camera's at the next gameplay frame), focus point
    /// (lags the character), following flag, boom length (units, <= 0 = not set), mode drawn last frame, last base
    pub rig_yaw: Option<f32>,
    pub focus: Option<Vec3>,
    following: bool,
    pub zoom: f32,
    pub theater: bool,
    last_base: Option<(Vec3, Quat)>,
    pub cuts: u32,
}

impl Default for ComfortRig {
    fn default() -> Self {
        ComfortRig {
            turn_yaw: 0.0,
            snap_count: 0,
            vignette: 0.0,
            snap_armed: true,
            recenter_yaw: 0.0,
            recenter_pos: Vec3::ZERO,
            has_recentered: false,
            prev: None,
            smooth_pos: Vec3::ZERO,
            smooth_yaw: 0.0,
            prev_scene: None,
            rig_yaw: None,
            focus: None,
            following: false,
            zoom: -1.0,
            theater: true,
            last_base: None,
            cuts: 0,
        }
    }
}

/// N100F `pc_vr_pad` stick shaping: deadzone, then k * (0.35 + 0.65 k) (fine control near the centre, full speed at
/// full tilt), sign kept.
pub fn shape_stick(v: f32, dead: f32) -> f32 {
    let a = v.abs();
    if a <= dead {
        return 0.0;
    }
    let k = ((a - dead) / (1.0 - dead).max(1e-3)).clamp(0.0, 1.0);
    let k = k * (0.35 + 0.65 * k);
    if v < 0.0 { -k } else { k }
}

impl ComfortRig {
    /// Make the current head pose "straight ahead at the camera".
    pub fn recenter_to(&mut self, hmd_pos: Vec3, hmd_rot: Quat) {
        self.recenter_yaw = yaw_of(hmd_rot);
        self.recenter_pos = hmd_pos;
        self.has_recentered = true;
    }

    /// The recentred head yaw (rad) and position (meters): the tracking-space recenter VR-A's eyes apply
    /// (`stereo::VrRigPose::recenter_from`).
    pub fn recenter_pose(&self) -> (f32, Vec3) {
        (self.recenter_yaw, self.recenter_pos)
    }

    /// Head pose relative to the recentred origin (rotation, offset in meters).
    pub fn head_local(&self, hmd_pos: Vec3, hmd_rot: Quat) -> (Vec3, Quat) {
        let inv = Quat::from_rotation_y(-self.recenter_yaw);
        (inv * (hmd_pos - self.recenter_pos), (inv * hmd_rot).normalize())
    }

    /// N100F `pc_vr_rig_camera`: the focus lags the character (deadzone, then a constant speed; a jump past max lag is
    /// a cut), the boom hangs behind the focus along the rig yaw at the zoom distance and a height that keeps the same
    /// look-down angle, level (no pitch / roll ever). Returns the rig base (position, yaw-only rotation).
    fn follow_rig(&mut self, s: &ComfortSettings, inp: &ComfortInput, scene: SceneKind, dt: f32, add_blink: &mut impl FnMut(f32), out: &mut ComfortOutput) -> (Vec3, Quat) {
        let ws = s.units_per_meter.max(1e-3);
        let target = inp.player.unwrap_or(inp.cam_pos);
        // start facing where the game's camera faced (level)
        let yaw = *self.rig_yaw.get_or_insert_with(|| yaw_of(inp.cam_rot));
        let focus = *self.focus.get_or_insert(target);
        let d = target - focus;
        let len = d.length();
        let mut focus = focus;
        if len > s.rig_max_lag_m * ws {
            // a warp, a door, a respawn: cut there under a fade (never a glide)
            focus = target;
            self.following = false;
            add_blink(s.fade_s);
            self.cuts += 1;
            out.cut = true;
        } else if scene == SceneKind::Gameplay {
            let dz = s.rig_deadzone_m * ws;
            if len > dz {
                self.following = true;
            }
            if self.following {
                let mut step = s.rig_follow_speed_mps * ws * dt;
                let stop_at = dz * 0.25;
                if len - step <= stop_at {
                    step = (len - stop_at).max(0.0);
                    self.following = false;
                }
                if len > 1e-6 {
                    focus += d / len * step;
                }
            }
        }
        self.focus = Some(focus);
        let (lo, hi) = (s.zoom_min_m * ws, s.zoom_max_m.max(s.zoom_min_m) * ws);
        if self.zoom <= 0.0 {
            self.zoom = (s.rig_distance_m * ws).clamp(lo, hi);
        }
        if scene == SceneKind::Gameplay {
            let ry = shape_stick(inp.zoom_axis, s.stick_deadzone);
            if ry != 0.0 {
                self.zoom = (self.zoom - ry * s.zoom_speed_mps * ws * dt).clamp(lo, hi); // push = closer
            }
        }
        let dist = self.zoom;
        let rig_h = (s.rig_height_m * ws * dist / (s.rig_distance_m * ws).max(0.1)).max(s.rig_min_height_m * ws);
        let fwd = Quat::from_rotation_y(yaw) * Vec3::NEG_Z;
        let pos = Vec3::new(focus.x - fwd.x * dist, focus.y + rig_h, focus.z - fwd.z * dist);
        (pos, Quat::from_rotation_y(yaw))
    }

    pub fn update(&mut self, s: &ComfortSettings, inp: &ComfortInput) -> ComfortOutput {
        let dt = inp.dt.max(0.0);
        let scene = inp.scene;
        let entering = self.prev_scene != Some(scene);
        self.prev_scene = Some(scene);
        let mut out = ComfortOutput::default();
        let mut blink: Option<f32> = None;
        let mut add_blink = |b: f32| {
            if b > 0.0 {
                blink = Some(blink.map_or(b, |x: f32| x.max(b)));
            }
        };

        // recenter (explicit, or implicitly on the first tracked pose)
        if let Some((hp, hq)) = inp.hmd.filter(|_| s.software_recenter) {
            if inp.recenter || !self.has_recentered {
                self.recenter_to(hp, hq);
                out.recentered = true;
            }
        }
        if inp.recenter && s.recenter_resets_turn {
            self.turn_yaw = 0.0;
            // follow rig: the boom swings back behind the character along the game camera's heading
            self.rig_yaw = None;
            out.recentered = true;
        }
        // N100F update_mode(): the world (rig) in play and under the pause menu, the theater for the rest; a change is a
        // cut under a fade
        let follow = s.follow_rig && matches!(scene, SceneKind::Gameplay | SceneKind::Menu) && inp.player.is_some_and(|p| p.is_finite());
        let theater = s.follow_rig && !follow;
        if theater != self.theater {
            if s.follow_rig && self.prev.is_some() {
                add_blink(s.fade_s);
                self.cuts += 1;
            }
            self.theater = theater;
        }
        out.theater = theater;
        out.follow = follow;

        // turn (gameplay only; elsewhere the stick must come back to centre before the next snap)
        let a = inp.turn_axis.clamp(-1.0, 1.0);
        let mut delta = 0.0f32;
        let mut turn_rate_deg = 0.0f32;
        if scene == SceneKind::Gameplay {
            match s.turn_mode {
                TurnMode::Snap => {
                    if self.snap_armed && a.abs() >= s.snap_threshold {
                        delta = -a.signum() * s.snap_degrees.to_radians();
                        self.snap_armed = false;
                        self.snap_count += 1;
                        add_blink(s.snap_blink_s);
                    } else if a.abs() < s.snap_rearm {
                        self.snap_armed = true;
                    }
                }
                TurnMode::Smooth => {
                    if a.abs() > s.smooth_deadzone {
                        let k = ((a.abs() - s.smooth_deadzone) / (1.0 - s.smooth_deadzone)).min(1.0);
                        // N100F: k * (0.35 + 0.65 k) on the orbit stick
                        let k = if s.follow_rig { k * (0.35 + 0.65 * k) } else { k };
                        turn_rate_deg = s.smooth_degrees_per_s * k;
                        delta = -a.signum() * turn_rate_deg.to_radians() * dt;
                    }
                }
                TurnMode::Off => {}
            }
            out.consume_turn = s.turn_mode != TurnMode::Off;
        } else if a.abs() < s.snap_rearm {
            self.snap_armed = true;
        } else {
            self.snap_armed = false;
        }
        if s.follow_rig {
            // the right stick orbits the boom around the character (N100F s_rigYaw), it never turns the PS2 camera
            if let Some(y) = self.rig_yaw.as_mut() {
                *y = wrap_angle(*y + delta);
            }
        } else {
            self.turn_yaw = wrap_angle(self.turn_yaw + delta);
        }
        out.turn_delta = delta;

        // game camera: cut detection + cutscene stabilisation
        let cam_yaw = yaw_of(inp.cam_rot);
        let cut = self.prev.is_some_and(|p| (inp.cam_pos - p.raw_pos).length() > s.cut_distance || wrap_angle(cam_yaw - p.raw_yaw).abs() > s.cut_angle_deg.to_radians());
        out.cut = cut;
        let (mut base_pos, mut base_yaw) = (inp.cam_pos, cam_yaw);
        let cutscene = scene == SceneKind::Cutscene && s.cutscene != CutsceneComfort::Off;
        if cutscene {
            if entering || cut || self.prev.is_none() || s.cutscene == CutsceneComfort::HorizonLock {
                self.smooth_pos = inp.cam_pos;
                self.smooth_yaw = cam_yaw;
                if cut {
                    add_blink(s.cut_blink_s);
                }
            } else {
                let k = if s.cutscene_smoothing_s > 0.0 { 1.0 - (-dt / s.cutscene_smoothing_s).exp() } else { 1.0 };
                self.smooth_pos = self.smooth_pos.lerp(inp.cam_pos, k);
                self.smooth_yaw = wrap_angle(self.smooth_yaw + wrap_angle(cam_yaw - self.smooth_yaw) * k);
            }
            base_pos = self.smooth_pos;
            base_yaw = self.smooth_yaw;
        }

        // motion the player sees (for the vignette)
        let (vel, ang_rate, accel) = match self.prev {
            Some(p) if dt > 0.0 && !cut && !entering => {
                let v = (base_pos - p.base_pos) / dt;
                (v, wrap_angle(base_yaw - p.base_yaw) / dt, (v - p.vel) / dt)
            }
            _ => (Vec3::ZERO, 0.0, Vec3::ZERO),
        };
        self.prev = Some(CamSample { raw_pos: inp.cam_pos, raw_yaw: cam_yaw, base_pos, base_yaw, vel });

        // compose
        let yaw_q = Quat::from_rotation_y(base_yaw + self.turn_yaw);
        let mut base_rot = if s.follow_game_pitch && scene == SceneKind::Gameplay { yaw_q * Quat::from_rotation_x(pitch_of(inp.cam_rot)) } else { yaw_q };
        if follow {
            out.cut = false; // the PS2 camera's own jumps do not matter on the boom
            (base_pos, base_rot) = self.follow_rig(s, inp, scene, dt, &mut add_blink, &mut out);
        } else if theater {
            // the world is not drawn: keep the tracking space where it was (the theater screen hangs in it)
            if let Some((p, r)) = self.last_base {
                (base_pos, base_rot) = (p, r);
            }
        }
        if s.follow_rig {
            self.last_base = Some((base_pos, base_rot));
        }
        let (head_pos, head_rot) = match inp.hmd {
            Some((hp, hq)) => {
                let (p, q) = self.head_local(hp, hq);
                (if s.head_position { p * s.units_per_meter } else { Vec3::ZERO }, q)
            }
            None => (Vec3::ZERO, Quat::IDENTITY),
        };
        out.base_pos = base_pos;
        out.base_rot = base_rot;
        out.eye_rot = (base_rot * head_rot).normalize();
        out.eye_pos = base_pos + base_rot * head_pos;
        out.move_yaw = yaw_of(out.eye_rot);

        // vignette
        if !s.vignette || scene.is_menu() {
            self.vignette = 0.0;
        } else {
            let turn_ref = s.vignette_turn_ref_deg_s.max(1.0);
            let k = [
                turn_rate_deg / turn_ref,
                ang_rate.abs().to_degrees() / (turn_ref * 1.5),
                vel.length() / s.vignette_speed_ref.max(1e-3),
                accel.length() / s.vignette_accel_ref.max(1e-3),
                inp.move_amount,
            ]
            .into_iter()
            .fold(0.0f32, f32::max)
            .clamp(0.0, 1.0);
            let target = k * s.vignette_strength.clamp(0.0, 1.0);
            self.vignette = if target > self.vignette { (self.vignette + s.vignette_rise_per_s * dt).min(target) } else { (self.vignette - s.vignette_fall_per_s * dt).max(target) };
        }
        out.vignette = self.vignette;
        out.blink = blink;
        out
    }
}

/// Headset presence as VR-A's session sees it.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq)]
pub struct HeadsetSignal {
    /// questvr / OpenXR session state (`qvr_get_session_state`), None = no session (flat / not started)
    pub session_state: Option<u32>,
    /// proximity sensor, if the runtime reports it separately
    pub user_present: Option<bool>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PauseOutput {
    pub headset_on: bool,
    /// paused because the headset is off
    pub paused: bool,
    /// freeze the game's logic steps (after the START press went through)
    pub freeze: bool,
    /// hold START this frame (opens the game's pause menu once)
    pub press_start: bool,
    pub block_input: bool,
    pub just_paused: bool,
    pub just_resumed: bool,
}

/// Headset-off pause / resume state machine.
#[derive(Clone, Debug, Default)]
pub struct HeadsetPause {
    off_for: f32,
    on_for: f32,
    start_left: f32,
    pub paused: bool,
    pub pauses: u32,
    pub resumes: u32,
}

impl HeadsetPause {
    /// how long the START press is held (several logic steps so the game's edge detection sees one press)
    pub const START_HOLD_S: f32 = 0.1;

    pub fn update(&mut self, s: &ComfortSettings, sig: HeadsetSignal, dt: f32, gameplay: bool) -> PauseOutput {
        let present = sig.user_present.unwrap_or(true);
        let visible = present && sig.session_state.is_none_or(qvr::headset_visible);
        let focused = present && sig.session_state.is_none_or(qvr::headset_focused);
        let mut o = PauseOutput { headset_on: visible, ..Default::default() };
        if !s.pause_on_headset_off {
            *self = HeadsetPause { pauses: self.pauses, resumes: self.resumes, ..Default::default() };
            return o;
        }
        if !visible {
            self.on_for = 0.0;
            self.off_for += dt;
            if !self.paused && self.off_for + 1e-6 >= s.headset_off_debounce_s {
                self.paused = true;
                self.pauses += 1;
                o.just_paused = true;
                if gameplay && s.open_pause_menu {
                    self.start_left = Self::START_HOLD_S;
                }
            }
        } else {
            self.off_for = 0.0;
            if self.paused {
                self.on_for = if focused { self.on_for + dt } else { 0.0 };
                if self.on_for + 1e-6 >= s.headset_on_grace_s {
                    self.paused = false;
                    self.resumes += 1;
                    self.start_left = 0.0;
                    o.just_resumed = true;
                }
            }
        }
        o.press_start = self.start_left > 0.0;
        self.start_left = (self.start_left - dt).max(0.0);
        o.paused = self.paused;
        o.freeze = self.paused && !o.press_start;
        o.block_input = self.paused;
        o
    }
}

// ------------------------------------------------------------------ Bevy side
/// Scene context, written by the game / VR-A (title, menu, gameplay, cutscene, loading).
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq)]
pub struct VrSceneContext {
    pub scene: SceneKind,
}

/// Camera inputs for this frame, written by VR-A's stereo code (game camera + latched head pose).
#[derive(Resource, Clone, Copy, Debug, Default)]
pub struct ComfortCameraIn {
    pub cam_pos: Vec3,
    pub cam_rot: Quat,
    pub hmd: Option<(Vec3, Quat)>,
    pub move_amount: f32,
    /// the character the follow rig orbits (None outside a playable level)
    pub player: Option<Vec3>,
}

#[derive(Resource, Clone, Debug, Default)]
pub struct ComfortRigState(pub ComfortRig);

#[derive(Resource, Clone, Debug, Default)]
pub struct HeadsetPauseState(pub HeadsetPause);

/// Rig output for VR-A (views) and VR-B (vignette layer).
#[derive(Resource, Clone, Copy, Debug, Default)]
pub struct ComfortView(pub ComfortOutput);

/// Pause state for the game binary: skip logic steps while `freeze`; telemetry markers "pause" / "resume".
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq)]
pub struct VrPause(pub PauseOutput);

/// The set [`comfort_rig_system`] runs in (Wave 2: the game binary orders it after its camera update, so the rig
/// sees this frame's game camera).
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ComfortRigSystems;

/// Comfort rig + headset pause (adds [`VrInputPlugin`] if missing). Order per Update:
/// `headset_pause_system` -> `vr_input_system` -> `comfort_rig_system`.
pub struct VrComfortPlugin;

impl Plugin for VrComfortPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<VrInputPlugin>() {
            app.add_plugins(VrInputPlugin);
        }
        app.add_message::<VrMenuEvent>()
            .init_resource::<VrMenuOpen>()
            .init_resource::<ComfortSettings>()
            .init_resource::<VrSceneContext>()
            .init_resource::<ComfortCameraIn>()
            .init_resource::<HeadsetSignal>()
            .init_resource::<ComfortRigState>()
            .init_resource::<HeadsetPauseState>()
            .init_resource::<ComfortView>()
            .init_resource::<VrPause>()
            .add_systems(Update, (headset_pause_system.before(vr_input_system), comfort_rig_system.after(vr_input_system).in_set(ComfortRigSystems)));
    }
}

/// Headset presence -> [`VrPause`] and the input context of this frame.
pub fn headset_pause_system(time: Res<Time>, settings: Res<ComfortSettings>, scene: Res<VrSceneContext>, signal: Res<HeadsetSignal>, mut state: ResMut<HeadsetPauseState>, mut pause: ResMut<VrPause>, mut ctx: ResMut<VrInputContext>) {
    let o = state.0.update(&settings, *signal, time.delta_secs(), scene.scene == SceneKind::Gameplay);
    pause.0 = o;
    ctx.menu = scene.scene.is_menu();
    ctx.consume_turn = scene.scene == SceneKind::Gameplay && settings.turn_mode != TurnMode::Off;
    ctx.rig_stick = scene.scene == SceneKind::Gameplay && settings.follow_rig;
    ctx.headset_on = o.headset_on;
    ctx.block = o.block_input;
}

/// Apply one VR-B menu change to the comfort settings; true for a recenter request.
pub fn apply_menu_event(s: &mut ComfortSettings, e: &VrMenuEvent) -> bool {
    match e {
        VrMenuEvent::Turn(MenuTurnMode::Snap) => s.turn_mode = TurnMode::Snap,
        VrMenuEvent::Turn(MenuTurnMode::Smooth) => s.turn_mode = TurnMode::Smooth,
        VrMenuEvent::SnapAngle(d) => s.snap_degrees = *d as f32,
        VrMenuEvent::Vignette(on) => s.vignette = *on,
        VrMenuEvent::Recenter => return true,
        _ => {}
    }
    false
}

/// Camera + head + turn -> [`ComfortView`]; applies VR-B's comfort changes; adds the pause START press to [`VrPad`].
pub fn comfort_rig_system(
    time: Res<Time>,
    mut settings: ResMut<ComfortSettings>,
    mut menu_events: MessageReader<VrMenuEvent>,
    menu_open: Res<VrMenuOpen>,
    scene: Res<VrSceneContext>,
    cam: Res<ComfortCameraIn>,
    input: Res<VrInputState>,
    pause: Res<VrPause>,
    mut events: ResMut<VrInputEvents>,
    mut rig: ResMut<ComfortRigState>,
    mut view: ResMut<ComfortView>,
    mut vr_pad: ResMut<VrPad>,
) {
    let mut recenter = events.take_recenter();
    for e in menu_events.read() {
        recenter |= apply_menu_event(&mut settings, e);
    }
    let scene = if menu_open.0 { SceneKind::Menu } else { scene.scene };
    let inp = ComfortInput { dt: time.delta_secs(), cam_pos: cam.cam_pos, cam_rot: cam.cam_rot, hmd: cam.hmd, turn_axis: if pause.0.paused { 0.0 } else { input.0.turn_axis }, recenter, scene, move_amount: cam.move_amount, player: cam.player, zoom_axis: if pause.0.paused { 0.0 } else { input.0.zoom_axis } };
    view.0 = rig.0.update(&settings, &inp);
    if pause.0.press_start {
        vr_pad.0.buttons |= pad::START; // START has no pressure slot
    }
}

/// Euler helper for VR-A / debugging: (yaw, pitch, roll) in degrees of a rotation.
pub fn euler_deg(q: Quat) -> (f32, f32, f32) {
    let (y, x, z) = q.to_euler(EulerRot::YXZ);
    (y.to_degrees(), x.to_degrees(), z.to_degrees())
}

#[cfg(test)]
mod tests {
    use super::super::input::mock::{MockScript, Scene, VRC_SCRIPT};
    use super::*;

    const DT: f32 = 1.0 / 90.0;

    fn yaw_deg(q: Quat) -> f32 {
        yaw_of(q).to_degrees()
    }

    fn near(a: f32, b: f32, eps: f32) -> bool {
        (a - b).abs() <= eps
    }

    /// the old head look on the game camera (these tests predate the N100F follow rig)
    fn legacy() -> ComfortSettings {
        ComfortSettings { follow_rig: false, ..ComfortSettings::default() }
    }

    #[test]
    fn follow_rig_matches_n100f_boom() {
        // N100F pc_vr_rig_camera: level boom behind the character along the game camera's start heading, 3.5/1.45 m
        // back and 1.8/1.45 m up; the PS2 camera swinging afterwards does not move the view
        let s = ComfortSettings::default();
        let mut rig = ComfortRig::default();
        let player = Vec3::new(10.0, 1.0, -4.0);
        let cam_rot = Quat::from_rotation_y(90f32.to_radians()) * Quat::from_rotation_x(-0.4);
        let o = rig.update(&s, &ComfortInput { player: Some(player), cam_rot, hmd: Some((Vec3::ZERO, Quat::IDENTITY)), ..Default::default() });
        assert!(o.follow && !o.theater);
        assert!(near(yaw_deg(o.base_rot), 90.0, 1e-3));
        assert!(near(pitch_of(o.base_rot), 0.0, 1e-5), "level");
        let fwd = Quat::from_rotation_y(90f32.to_radians()) * Vec3::NEG_Z;
        let want = player - fwd * (3.5 / 1.45) + Vec3::Y * (1.8 / 1.45);
        assert!(o.base_pos.distance(want) < 1e-4, "{:?} vs {want:?}", o.base_pos);
        // the game camera swings and auto-rotates: the boom stays
        let o2 = rig.update(&s, &ComfortInput { player: Some(player), cam_rot: Quat::from_rotation_y(2.5), cam_pos: Vec3::splat(40.0), hmd: Some((Vec3::ZERO, Quat::IDENTITY)), ..Default::default() });
        assert!(o2.base_pos.distance(want) < 1e-4 && near(yaw_deg(o2.base_rot), 90.0, 1e-3));
        assert!(o2.blink.is_none() && !o2.cut);
    }

    #[test]
    fn follow_rig_deadzone_constant_speed_and_lag_cut() {
        let s = ComfortSettings::default();
        let mut rig = ComfortRig::default();
        let inp = |p: Vec3| ComfortInput { player: Some(p), ..Default::default() };
        rig.update(&s, &inp(Vec3::ZERO));
        // inside the deadzone: no follow
        rig.update(&s, &inp(Vec3::new(0.5, 0.0, 0.0)));
        assert_eq!(rig.focus, Some(Vec3::ZERO));
        // past it: constant speed (7/1.45 m/s), until within a quarter of the deadzone
        let p = Vec3::new(3.0, 0.0, 0.0);
        rig.update(&s, &inp(p));
        assert!(near(rig.focus.unwrap().x, s.rig_follow_speed_mps * DT, 1e-4));
        for _ in 0..200 {
            rig.update(&s, &inp(p));
        }
        assert!(near(p.x - rig.focus.unwrap().x, s.rig_deadzone_m * 0.25, 1e-3));
        // a warp beyond max lag: a cut under a fade, no glide
        let o = rig.update(&s, &inp(Vec3::new(50.0, 0.0, 0.0)));
        assert!(o.cut && o.blink == Some(s.fade_s));
        assert_eq!(rig.focus, Some(Vec3::new(50.0, 0.0, 0.0)));
    }

    #[test]
    fn follow_rig_stick_orbits_and_zooms() {
        let s = ComfortSettings { turn_mode: TurnMode::Smooth, ..ComfortSettings::default() };
        let mut rig = ComfortRig::default();
        let player = Vec3::new(0.0, 0.0, 0.0);
        rig.update(&s, &ComfortInput { player: Some(player), ..Default::default() });
        // right stick right: clockwise orbit (yaw goes negative) at 90 deg/s full tilt, still pivoting on the character
        let mut o = ComfortOutput::default();
        for _ in 0..90 {
            o = rig.update(&s, &ComfortInput { player: Some(player), turn_axis: 1.0, ..Default::default() });
        }
        assert!(near(yaw_deg(o.base_rot), -90.0, 1.5), "{}", yaw_deg(o.base_rot));
        let flat = Vec3::new(o.base_pos.x, 0.0, o.base_pos.z);
        assert!(near(flat.length(), 3.5 / 1.45, 1e-3), "orbit radius");
        assert!(o.consume_turn);
        // push forward: closer, clamped at 1 m; the height keeps the look-down angle (floor 0.9/1.45 m)
        for _ in 0..400 {
            o = rig.update(&s, &ComfortInput { player: Some(player), zoom_axis: 1.0, ..Default::default() });
        }
        assert!(near(rig.zoom, 1.0, 1e-4));
        assert!(near(o.base_pos.y, 0.9 / 1.45, 1e-4));
        for _ in 0..400 {
            rig.update(&s, &ComfortInput { player: Some(player), zoom_axis: -1.0, ..Default::default() });
        }
        assert!(near(rig.zoom, 6.0, 1e-4));
        // shaping: half tilt past the deadzone is slower than linear
        assert!(shape_stick(0.6, 0.2) < 0.5 && shape_stick(-1.0, 0.2) == -1.0 && shape_stick(0.1, 0.2) == 0.0);
    }

    #[test]
    fn theater_for_cutscenes_title_and_loading_with_fades() {
        let s = ComfortSettings::default();
        let mut rig = ComfortRig::default();
        let player = Some(Vec3::new(1.0, 0.0, 1.0));
        let o = rig.update(&s, &ComfortInput { player, ..Default::default() });
        assert!(!o.theater && o.blink.is_none());
        let base = o.base_pos;
        for scene in [SceneKind::Cutscene, SceneKind::Title, SceneKind::Loading] {
            let o = rig.update(&s, &ComfortInput { player, scene, cam_pos: Vec3::splat(30.0), cam_rot: Quat::from_rotation_y(1.0), ..Default::default() });
            assert!(o.theater && !o.follow, "{scene:?}");
            assert!(o.base_pos.distance(base) < 1e-5, "the tracking space holds still in the theater");
        }
        // back to play: one fade; the pause menu keeps the world
        let o = rig.update(&s, &ComfortInput { player, ..Default::default() });
        assert!(!o.theater && o.blink == Some(s.fade_s));
        let o = rig.update(&s, &ComfortInput { player, scene: SceneKind::Menu, ..Default::default() });
        assert!(!o.theater && o.blink.is_none());
        // no player (front end) = theater
        let o = rig.update(&s, &ComfortInput { player: None, ..Default::default() });
        assert!(o.theater);
    }

    #[test]
    fn move_yaw_follows_the_head() {
        let s = ComfortSettings::default();
        let mut rig = ComfortRig::default();
        let player = Some(Vec3::ZERO);
        rig.update(&s, &ComfortInput { player, hmd: Some((Vec3::ZERO, Quat::IDENTITY)), ..Default::default() });
        let o = rig.update(&s, &ComfortInput { player, hmd: Some((Vec3::ZERO, Quat::from_rotation_y(0.7))), ..Default::default() });
        assert!(near(o.move_yaw, 0.7, 1e-4));
    }

    #[test]
    fn angle_helpers() {
        assert!(near(yaw_deg(Quat::from_rotation_y(0.5)), 0.5f32.to_degrees(), 1e-3));
        assert!(near(pitch_of(Quat::from_rotation_x(0.3)), 0.3, 1e-4));
        assert!(near(wrap_angle(3.5 * std::f32::consts::PI), -0.5 * std::f32::consts::PI, 1e-4));
    }

    #[test]
    fn head_look_composes_on_the_game_camera() {
        let s = legacy();
        let mut rig = ComfortRig::default();
        let cam_pos = Vec3::new(10.0, 2.0, 5.0);
        let cam_rot = Quat::from_rotation_y(90f32.to_radians()) * Quat::from_rotation_x(-20f32.to_radians());
        // first tracked pose recentres
        let o = rig.update(&s, &ComfortInput { cam_pos, cam_rot, hmd: Some((Vec3::new(0.0, 1.2, 0.0), Quat::IDENTITY)), ..Default::default() });
        assert!(o.recentered);
        assert!(o.eye_pos.distance(cam_pos) < 1e-4, "recentred head sits on the camera");
        assert!(near(yaw_deg(o.eye_rot), 90.0, 0.01));
        assert!(near(pitch_of(o.eye_rot), 0.0, 1e-4), "level horizon: the game camera's pitch is dropped");
        // look 20 deg left and 10 deg up, lean 10 cm right
        let hq = Quat::from_euler(EulerRot::YXZ, 20f32.to_radians(), 10f32.to_radians(), 0.0);
        let o = rig.update(&s, &ComfortInput { cam_pos, cam_rot, hmd: Some((Vec3::new(0.1, 1.2, 0.0), hq)), ..Default::default() });
        let (y, p, _) = euler_deg(o.eye_rot);
        assert!(near(y, 110.0, 0.05) && near(p, 10.0, 0.05), "yaw {y} pitch {p}");
        // camera yaw 90 deg: local +X (right) maps to world -Z
        assert!(o.eye_pos.distance(cam_pos + Vec3::new(0.0, 0.0, -0.1)) < 1e-4, "{:?}", o.eye_pos);
        // follow_game_pitch keeps the camera pitch
        let s2 = ComfortSettings { follow_game_pitch: true, ..s.clone() };
        let o = rig.update(&s2, &ComfortInput { cam_pos, cam_rot, hmd: Some((Vec3::new(0.0, 1.2, 0.0), Quat::IDENTITY)), ..Default::default() });
        assert!(near(pitch_of(o.eye_rot).to_degrees(), -20.0, 0.05));
    }

    #[test]
    fn recenter_resets_yaw_position_and_turn() {
        let s = ComfortSettings { turn_mode: TurnMode::Snap, snap_degrees: 45.0, ..legacy() };
        let mut rig = ComfortRig::default();
        let base = ComfortInput { hmd: Some((Vec3::new(0.0, 1.2, 0.0), Quat::IDENTITY)), ..Default::default() };
        rig.update(&s, &base);
        rig.update(&s, &ComfortInput { turn_axis: 1.0, ..base });
        assert!(near(rig.turn_yaw.to_degrees(), -45.0, 0.01));
        let hp = Vec3::new(0.1, 1.25, 0.05);
        let hq = Quat::from_rotation_y(30f32.to_radians());
        let o = rig.update(&s, &ComfortInput { hmd: Some((hp, hq)), ..base });
        assert!(near(yaw_deg(o.eye_rot), -15.0, 0.05), "before recenter: turn -45 + head 30");
        let o = rig.update(&s, &ComfortInput { hmd: Some((hp, hq)), recenter: true, ..base });
        assert!(o.recentered);
        assert!(near(yaw_deg(o.eye_rot), 0.0, 0.01) && o.eye_pos.length() < 1e-4, "after recenter: straight down the camera");
        assert_eq!(rig.turn_yaw, 0.0);
    }

    #[test]
    fn snap_turn_is_one_45_per_flick() {
        let s = ComfortSettings { turn_mode: TurnMode::Snap, snap_degrees: 45.0, ..legacy() };
        let mut rig = ComfortRig::default();
        let mut snaps = 0;
        // hold full right for 1 s: exactly one snap
        for _ in 0..90 {
            let o = rig.update(&s, &ComfortInput { turn_axis: 1.0, ..Default::default() });
            snaps += (o.turn_delta != 0.0) as u32;
        }
        assert_eq!(snaps, 1);
        assert!(near(rig.turn_yaw.to_degrees(), -45.0, 1e-3), "right = clockwise = negative yaw");
        // jitter between 0.75 and 0.35 never re-arms (hysteresis)
        for i in 0..90 {
            rig.update(&s, &ComfortInput { turn_axis: if i % 2 == 0 { 0.35 } else { 0.75 }, ..Default::default() });
        }
        assert_eq!(rig.snap_count, 1);
        // back to centre, flick left twice: +90 total
        for a in [0.0, -1.0, 0.0, -1.0, 0.0] {
            for _ in 0..5 {
                rig.update(&s, &ComfortInput { turn_axis: a, ..Default::default() });
            }
        }
        assert_eq!(rig.snap_count, 3);
        assert!(near(rig.turn_yaw.to_degrees(), 45.0, 1e-3));
        // no turn in menus / cutscenes, and the stick held through a menu does not snap when gameplay resumes
        for _ in 0..10 {
            rig.update(&s, &ComfortInput { turn_axis: 1.0, scene: SceneKind::Menu, ..Default::default() });
        }
        let o = rig.update(&s, &ComfortInput { turn_axis: 1.0, ..Default::default() });
        assert_eq!((rig.snap_count, o.turn_delta), (3, 0.0));
    }

    #[test]
    fn smooth_turn_90_deg_per_s() {
        let s = ComfortSettings { turn_mode: TurnMode::Smooth, ..legacy() };
        let mut rig = ComfortRig::default();
        for _ in 0..90 {
            let o = rig.update(&s, &ComfortInput { turn_axis: 1.0, ..Default::default() });
            assert!(o.consume_turn);
        }
        assert!(near(rig.turn_yaw.to_degrees(), -90.0, 0.5), "{}", rig.turn_yaw.to_degrees());
        // inside the deadzone nothing turns; half deflection is slower
        let before = rig.turn_yaw;
        for _ in 0..90 {
            rig.update(&s, &ComfortInput { turn_axis: 0.15, ..Default::default() });
        }
        assert_eq!(rig.turn_yaw, before);
        for _ in 0..90 {
            rig.update(&s, &ComfortInput { turn_axis: -0.6, ..Default::default() });
        }
        assert!(near((rig.turn_yaw - before).to_degrees(), 45.0, 0.5));
    }

    #[test]
    fn vignette_ramps_with_motion_and_clears_in_menus() {
        let s = ComfortSettings { turn_mode: TurnMode::Smooth, vignette: true, ..legacy() };
        let mut rig = ComfortRig::default();
        let mut v = vec![];
        for _ in 0..45 {
            v.push(rig.update(&s, &ComfortInput { turn_axis: 1.0, ..Default::default() }).vignette);
        }
        assert!(v[2] > 0.0 && v[2] < v[10], "ramps up: {} {}", v[2], v[10]);
        assert!(near(*v.last().unwrap(), 0.6, 1e-3), "reaches vignette_strength");
        // stop: falls back to 0 within ~0.3 s
        let mut last = 1.0;
        for _ in 0..30 {
            last = rig.update(&s, &ComfortInput::default()).vignette;
        }
        assert!(last < 0.6 && last >= 0.0);
        for _ in 0..30 {
            last = rig.update(&s, &ComfortInput::default()).vignette;
        }
        assert_eq!(last, 0.0);
        // a fast moving game camera also tunnels; a menu clears it at once
        let mut pos = Vec3::ZERO;
        for _ in 0..30 {
            pos.z -= 8.0 * DT;
            last = rig.update(&s, &ComfortInput { cam_pos: pos, ..Default::default() }).vignette;
        }
        assert!(last > 0.5, "camera motion vignette {last}");
        assert_eq!(rig.update(&s, &ComfortInput { cam_pos: pos, scene: SceneKind::Menu, ..Default::default() }).vignette, 0.0);
        // disabled
        let off = ComfortSettings { vignette: false, ..s };
        assert_eq!(rig.update(&off, &ComfortInput { turn_axis: 1.0, ..Default::default() }).vignette, 0.0);
    }

    #[test]
    fn cutscene_comfort_levels_smooths_and_blinks_on_cuts() {
        let s = legacy();
        let mut rig = ComfortRig::default();
        let hmd = Some((Vec3::new(0.0, 1.2, 0.0), Quat::IDENTITY));
        rig.update(&s, &ComfortInput { hmd, cam_pos: Vec3::new(0.0, 1.0, 3.0), cam_rot: Quat::from_rotation_y(0.2), ..Default::default() });
        // shaky handheld cutscene camera: roll / pitch wobble + position jitter
        let mut max_roll = 0.0f32;
        let mut max_pitch = 0.0f32;
        let mut raw_jit = 0.0f32;
        let mut out_jit = 0.0f32;
        let mut prev_out: Option<Vec3> = None;
        for i in 0..180 {
            let t = i as f32 * DT;
            let wob = (t * 37.0).sin();
            let cam_rot = Quat::from_euler(EulerRot::YXZ, 0.2, 0.15 * wob, 0.2 * wob);
            let cam_pos = Vec3::new(0.05 * wob, 1.0, 3.0 - t);
            let o = rig.update(&s, &ComfortInput { cam_pos, cam_rot, hmd, scene: SceneKind::Cutscene, ..Default::default() });
            let (_, p, r) = euler_deg(o.eye_rot);
            max_roll = max_roll.max(r.abs());
            max_pitch = max_pitch.max(p.abs());
            if let Some(po) = prev_out {
                out_jit = out_jit.max((o.eye_pos.x - po.x).abs());
            }
            raw_jit = raw_jit.max((0.05 * ((t + DT) * 37.0).sin() - 0.05 * wob).abs());
            prev_out = Some(o.eye_pos);
            assert!(!o.cut);
        }
        assert!(max_roll < 0.01 && max_pitch < 0.01, "horizon locked: roll {max_roll} pitch {max_pitch}");
        assert!(out_jit < raw_jit * 0.5, "stabilised: {out_jit} vs raw {raw_jit}");
        // hard cut to another shot: no smoothing lag, a short blink
        let o = rig.update(&s, &ComfortInput { cam_pos: Vec3::new(40.0, 5.0, -20.0), cam_rot: Quat::from_rotation_y(2.5), hmd, scene: SceneKind::Cutscene, ..Default::default() });
        assert!(o.cut);
        assert_eq!(o.blink, Some(s.cut_blink_s));
        assert!(o.eye_pos.distance(Vec3::new(40.0, 5.0, -20.0)) < 1e-4);
        assert_eq!(o.vignette, rig.vignette);
    }

    #[test]
    fn headset_off_pauses_and_resumes_cleanly() {
        let s = legacy();
        let script = MockScript::parse(VRC_SCRIPT).unwrap();
        let mut hp = HeadsetPause::default();
        let (mut start_frames, mut first_pause, mut first_resume) = (0, None, None);
        let mut freeze_during_start = false;
        let mut t = 14.0f64;
        while t < 19.0 {
            let f = script.sample(t);
            let o = hp.update(&s, HeadsetSignal { session_state: Some(f.session_state), user_present: None }, DT, f.scene == Scene::Gameplay);
            if o.just_paused {
                first_pause = Some(t);
            }
            if o.just_resumed {
                first_resume = Some(t);
            }
            if o.press_start {
                start_frames += 1;
                freeze_during_start |= o.freeze;
            }
            if t > 15.7 && t < 17.0 {
                assert!(o.paused && o.block_input && !o.headset_on);
            }
            t += DT as f64;
        }
        let p = first_pause.expect("paused");
        let r = first_resume.expect("resumed");
        assert!(p > 15.3 + 0.2 && p < 15.3 + 0.3, "debounced pause at {p}");
        assert!(r > 17.05 + 0.45 && r < 17.05 + 0.6, "resume once FOCUSED for the grace time: {r}");
        assert_eq!((hp.pauses, hp.resumes), (1, 1));
        assert!((8..=10).contains(&start_frames), "one START press of ~0.1 s in gameplay: {start_frames}");
        assert!(!freeze_during_start, "the sim keeps running until the START press went through");
        assert!(!hp.paused);
    }

    #[test]
    fn headset_blip_and_menu_rules() {
        let s = legacy();
        let mut hp = HeadsetPause::default();
        let off = HeadsetSignal { session_state: Some(qvr::QVR_STATE_SYNCHRONIZED), user_present: None };
        let on = HeadsetSignal { session_state: Some(qvr::QVR_STATE_FOCUSED), user_present: None };
        // a 0.1 s proximity blip does not pause
        for _ in 0..9 {
            assert!(!hp.update(&s, off, DT, true).paused);
        }
        hp.update(&s, on, DT, true);
        assert_eq!(hp.pauses, 0);
        // in a menu: pause without a START press
        let mut starts = 0;
        for _ in 0..60 {
            starts += hp.update(&s, off, DT, false).press_start as u32;
        }
        assert!(hp.paused && starts == 0);
        // VISIBLE only (dashboard open) does not resume
        for _ in 0..90 {
            hp.update(&s, HeadsetSignal { session_state: Some(qvr::QVR_STATE_VISIBLE), user_present: None }, DT, false);
        }
        assert!(hp.paused);
        for _ in 0..50 {
            hp.update(&s, on, DT, false);
        }
        assert!(!hp.paused);
        // proximity flag alone, and no session at all (flat mode) never pauses
        let mut hp = HeadsetPause::default();
        for _ in 0..60 {
            hp.update(&s, HeadsetSignal { session_state: None, user_present: None }, DT, true);
        }
        assert!(!hp.paused);
        for _ in 0..60 {
            hp.update(&s, HeadsetSignal { session_state: Some(qvr::QVR_STATE_FOCUSED), user_present: Some(false) }, DT, true);
        }
        assert!(hp.paused);
        // disabled setting
        let s2 = ComfortSettings { pause_on_headset_off: false, ..s };
        assert!(!hp.update(&s2, off, DT, true).paused);
    }

    #[test]
    fn mock_script_head_drives_recenter() {
        // R3 hold in the script happens after the head turned 30 deg: recentring brings the view back to the camera
        let s = legacy();
        let script = MockScript::parse(VRC_SCRIPT).unwrap();
        let mut rig = ComfortRig::default();
        let at = |t: f64| script.head_at(t).unwrap();
        rig.update(&s, &ComfortInput { hmd: Some(at(0.0)), ..Default::default() });
        let o = rig.update(&s, &ComfortInput { hmd: Some(at(12.0)), ..Default::default() });
        assert!(near(yaw_deg(o.eye_rot), 30.0, 0.1));
        let o = rig.update(&s, &ComfortInput { hmd: Some(at(12.1)), recenter: true, ..Default::default() });
        assert!(near(yaw_deg(o.eye_rot), 0.0, 0.01));
    }

    #[test]
    fn plugins_run_headless() {
        // the Bevy wiring runs with no window, no GPU, no OpenXR: X+Y on the Touch feed reaches VrPad as START
        let mut app = App::new();
        app.add_plugins(bevy::time::TimePlugin).add_plugins(VrComfortPlugin);
        app.insert_resource(VrSceneContext { scene: SceneKind::Gameplay });
        app.insert_resource(HeadsetSignal { session_state: Some(qvr::QVR_STATE_FOCUSED), user_present: None });
        let mut t = qvr::qvr_touch_state::default();
        t.buttons = qvr::QVR_TOUCH_X | qvr::QVR_TOUCH_Y;
        app.insert_resource(super::super::input::VrTouchFeed { touch: Some(t) });
        app.insert_resource(ComfortCameraIn { cam_pos: Vec3::new(1.0, 2.0, 3.0), cam_rot: Quat::IDENTITY, hmd: Some((Vec3::ZERO, Quat::IDENTITY)), move_amount: 0.0, player: None });
        for _ in 0..3 {
            app.update();
        }
        let pad = app.world().resource::<VrPad>().0;
        assert!(pad.buttons & pad::START != 0, "X+Y -> START through the plugin");
        let view = app.world().resource::<ComfortView>().0;
        assert!(view.eye_pos.distance(Vec3::new(1.0, 2.0, 3.0)) < 1e-4);
        assert!(app.world().resource::<VrInputContext>().consume_turn);
        assert!(!app.world().resource::<VrPause>().0.paused);

        // VR-B's menu events reach the comfort settings; an open menu takes the pad away from the game
        {
            let mut m = app.world_mut().resource_mut::<bevy::ecs::message::Messages<VrMenuEvent>>();
            m.write(VrMenuEvent::Turn(MenuTurnMode::Smooth));
            m.write(VrMenuEvent::SnapAngle(30));
            m.write(VrMenuEvent::Vignette(false));
        }
        app.world_mut().insert_resource(VrMenuOpen(true));
        app.update();
        let s = app.world().resource::<ComfortSettings>();
        assert_eq!((s.turn_mode, s.snap_degrees, s.vignette), (TurnMode::Smooth, 30.0, false));
        assert_eq!(app.world().resource::<VrPad>().0.buttons, 0, "menu open: neutral pad to the game");
        assert!(app.world().resource::<VrInputEvents>().modmenu_open);
        let mi = *app.world().resource::<crate::vr::menu::VrMenuInput>();
        assert!(!mi.grip_left && !mi.confirm, "Touch side of VR-B's menu input written");
        // closed again, X+Y still held: swallowed until released
        app.world_mut().insert_resource(VrMenuOpen(false));
        app.update();
        assert_eq!(app.world().resource::<VrPad>().0.buttons, 0, "no stray press after the menu closes");
        app.world_mut().insert_resource(super::super::input::VrTouchFeed { touch: Some(qvr::qvr_touch_state::default()) });
        app.update();
        app.world_mut().insert_resource(super::super::input::VrTouchFeed { touch: Some(t) });
        for _ in 0..2 {
            app.update();
        }
        assert!(app.world().resource::<VrPad>().0.buttons & pad::START != 0, "input flows again after release");
    }

    #[test]
    fn menu_events_map_to_settings() {
        let mut s = legacy();
        assert!(!apply_menu_event(&mut s, &VrMenuEvent::Turn(MenuTurnMode::Smooth)));
        assert!(!apply_menu_event(&mut s, &VrMenuEvent::SnapAngle(90)));
        assert!(apply_menu_event(&mut s, &VrMenuEvent::Recenter));
        assert_eq!((s.turn_mode, s.snap_degrees), (TurnMode::Smooth, 90.0));
        // VR-A recentring the tracking space itself: the rig only resets the turn
        let s2 = ComfortSettings { software_recenter: false, ..legacy() };
        let mut rig = ComfortRig::default();
        let hq = Quat::from_rotation_y(0.5);
        let o = rig.update(&s2, &ComfortInput { hmd: Some((Vec3::ZERO, hq)), recenter: true, ..Default::default() });
        assert!(near(yaw_of(o.eye_rot), 0.5, 1e-4));
    }
}
