//! PC-port noclip (not in the original). Opt-in and OFF by default: toggled with F3 (desktop / VR) or the in-VR
//! menu's NOCLIP row (`VrMenuEvent::Noclip`).
//!
//! While it is on, in an episode level:
//! - the leader flies along the view: left stick = forward / back along the look direction (the headset's look in
//!   VR, the game camera otherwise) and strafe; R1 / R2 = up, L1 / L2 = down; L3 held = 3x speed;
//! - the game gets the pad without the left stick, the shoulder buttons and CROSS (no walking / jumping animation
//!   fighting the flight);
//! - after each logic frame the leader (and the partner, at the offset it had) is put back at the noclip position
//!   through `APIgameobj::SetTranslation` with zero velocity: walls and floors never stop it and gravity never
//!   pulls it;
//! - `engine::NOCLIP_GUARD` stays set until the hero has landed after noclip is switched off, so a noclip flight
//!   never ends in a deadly fall;
//! - courage is never read, refilled or locked here.
#[allow(unused_imports)]
use crate::*;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// The toggle (F3 / VR menu).
pub(crate) static NOCLIP: AtomicBool = AtomicBool::new(false);
/// VR: the headset look direction in the game world (engine coordinates = Bevy world); None = the game camera's.
pub(crate) static LOOK: Mutex<Option<[f32; 3]>> = Mutex::new(None);

/// Flight speed in game units (~metres) per second.
pub(crate) const SPEED: f32 = 8.0;
/// L3 held: speed multiplier.
pub(crate) const FAST: f32 = 3.0;
/// Stick deadzone (fraction of full deflection).
pub(crate) const DEADZONE: f32 = 0.2;
/// Frames on the ground (|vy| small) after switching off before the fall guard is released.
pub(crate) const LAND_FRAMES: u32 = 30;
/// The fall guard is released at the latest this many frames after switching off.
pub(crate) const GUARD_MAX_FRAMES: u32 = 600;

pub(crate) fn on() -> bool {
    NOCLIP.load(Ordering::Relaxed)
}

/// Flip the toggle; returns the new state.
pub(crate) fn toggle() -> bool {
    let v = !NOCLIP.load(Ordering::Relaxed);
    set(v);
    v
}

pub(crate) fn set(v: bool) {
    if NOCLIP.swap(v, Ordering::Relaxed) != v {
        eprintln!("game: noclip {}", if v { "ON" } else { "OFF" });
    }
    if v {
        scooby_recomp::engine::NOCLIP_GUARD.store(true, Ordering::Relaxed);
    }
}

/// Per-level flight state (in `Game`).
#[derive(Default, Debug, Clone)]
pub(crate) struct NoclipState {
    /// held leader position (None = take the current one at the next frame)
    pub(crate) pos: Option<[f32; 3]>,
    pub(crate) leader: u32,
    /// partner uid and its offset from the leader when the flight started
    pub(crate) partner: Option<(u32, [f32; 3])>,
    /// frames since switching off (fall guard countdown); None = guard not pending
    pub(crate) off_frames: Option<u32>,
    pub(crate) landed: u32,
}

fn axis(v: u8) -> f32 {
    let a = (v as f32 - 128.0) / 127.0;
    let a = a.clamp(-1.0, 1.0);
    if a.abs() < DEADZONE { 0.0 } else { (a.abs() - DEADZONE) / (1.0 - DEADZONE) * a.signum() }
}

/// Pure: one frame of flight. `look` = view forward in the game world (any length; Y up). Left stick up
/// (ly < 128) = forward along the look (pitch included), left/right = strafe on the horizontal plane;
/// R1/R2 up, L1/L2 down.
pub(crate) fn step(pos: Vec3, look: Vec3, p: &PadState, dt: f32) -> Vec3 {
    let mut f = look.normalize_or_zero();
    if f == Vec3::ZERO {
        f = Vec3::NEG_Z;
    }
    let mut r = f.cross(Vec3::Y).normalize_or_zero();
    if r == Vec3::ZERO {
        r = Vec3::X;
    }
    let fwd = -axis(p.ly);
    let side = axis(p.lx);
    let b = p.buttons;
    let mut up = 0.0;
    if b & (pad::R1 | pad::R2) != 0 {
        up += 1.0;
    }
    if b & (pad::L1 | pad::L2) != 0 {
        up -= 1.0;
    }
    let mut v = f * fwd + r * side + Vec3::Y * up;
    if v.length() > 1.0 {
        v = v.normalize();
    }
    let speed = if b & pad::L3 != 0 { SPEED * FAST } else { SPEED };
    pos + v * speed * dt.clamp(0.0, 0.1)
}

/// Pure: the pad the game sees while flying (no walking, jumping or shoulder actions under the flight).
pub(crate) fn game_pad(p: PadState) -> PadState {
    PadState { lx: 128, ly: 128, buttons: p.buttons & !(pad::L1 | pad::L2 | pad::R1 | pad::R2 | pad::CROSS | pad::L3), ..p }
}

/// Pure: fall-guard bookkeeping after switching off. Returns true while the guard must stay set.
pub(crate) fn guard_after_off(st: &mut NoclipState, vy: Option<f32>) -> bool {
    let Some(n) = st.off_frames.as_mut() else { return false };
    *n += 1;
    if vy.is_some_and(|v| v.abs() < 0.05) {
        st.landed += 1;
    } else {
        st.landed = 0;
    }
    if st.landed >= LAND_FRAMES || *n >= GUARD_MAX_FRAMES {
        st.off_frames = None;
        st.landed = 0;
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pad_with(lx: u8, ly: u8, buttons: u16) -> PadState {
        PadState { connected: true, mode: 7, lx, ly, rx: 128, ry: 128, buttons, ..Default::default() }
    }

    #[test]
    fn off_by_default_and_toggles() {
        // the only test touching the global toggle
        assert!(!on(), "noclip must be opt-in");
        assert!(toggle());
        assert!(on());
        assert!(scooby_recomp::engine::noclip_guard(), "the fall guard is armed with noclip");
        assert!(!toggle());
        assert!(!on());
        scooby_recomp::engine::NOCLIP_GUARD.store(false, Ordering::Relaxed);
    }

    #[test]
    fn flies_along_the_look() {
        let p0 = Vec3::new(1.0, 2.0, 3.0);
        // stick fully up, looking down -Z and 45 deg up
        let look = Vec3::new(0.0, 1.0, -1.0);
        let p = step(p0, look, &pad_with(128, 0, 0), 0.05);
        let d = p - p0;
        assert!((d.length() - SPEED * 0.05).abs() < 1e-3, "{d:?}");
        assert!(d.y > 0.0 && d.z < 0.0 && d.x.abs() < 1e-4, "pitch included: {d:?}");
        // centred stick, no buttons: stays put (gravity never applies)
        assert_eq!(step(p0, look, &pad_with(128, 128, 0), 0.5), p0);
        // inside the deadzone: still put
        assert_eq!(step(p0, look, &pad_with(140, 118, 0), 0.5), p0);
    }

    #[test]
    fn strafe_up_down_and_fast() {
        let p0 = Vec3::ZERO;
        let look = Vec3::NEG_Z;
        // dt 0.1 = the clamp: one frame moves at most SPEED * 0.1
        let right = step(p0, look, &pad_with(255, 128, 0), 0.1);
        assert!(right.x > 0.79 && right.y.abs() < 1e-4 && right.z.abs() < 1e-4, "{right:?}");
        let up = step(p0, look, &pad_with(128, 128, pad::R1), 0.1);
        assert!((up - Vec3::new(0.0, SPEED * 0.1, 0.0)).length() < 1e-4);
        let down = step(p0, look, &pad_with(128, 128, pad::L2), 0.1);
        assert!((down - Vec3::new(0.0, -SPEED * 0.1, 0.0)).length() < 1e-4);
        let fast = step(p0, look, &pad_with(128, 128, pad::R2 | pad::L3), 0.1);
        assert!((fast.y - SPEED * FAST * 0.1).abs() < 1e-3);
        // diagonal input is not faster than straight
        let diag = step(p0, look, &pad_with(255, 0, pad::R1), 0.1);
        assert!(diag.length() <= SPEED * 0.1 + 1e-3);
        // a huge dt (hitch) is clamped
        assert!(step(p0, look, &pad_with(128, 0, 0), 5.0).length() <= SPEED * 0.1 + 1e-3);
    }

    #[test]
    fn game_never_sees_the_flight_controls() {
        let p = game_pad(pad_with(0, 0, pad::CROSS | pad::R1 | pad::L2 | pad::SQUARE | pad::START | pad::L3));
        assert_eq!((p.lx, p.ly), (128, 128));
        assert_eq!(p.buttons, pad::SQUARE | pad::START, "book / pause still reach the game");
    }

    #[test]
    fn fall_guard_holds_until_landed() {
        let mut st = NoclipState { off_frames: Some(0), ..Default::default() };
        // falling: guard stays
        for _ in 0..100 {
            assert!(guard_after_off(&mut st, Some(-12.0)));
        }
        // standing for LAND_FRAMES frames releases it
        let mut released = false;
        for _ in 0..LAND_FRAMES {
            if !guard_after_off(&mut st, Some(0.0)) {
                released = true;
            }
        }
        assert!(released);
        assert!(st.off_frames.is_none());
        // never-landing still releases at GUARD_MAX_FRAMES
        let mut st = NoclipState { off_frames: Some(0), ..Default::default() };
        let n = (0..GUARD_MAX_FRAMES + 5).take_while(|_| guard_after_off(&mut st, None)).count() as u32;
        assert_eq!(n + 1, GUARD_MAX_FRAMES);
    }
}
