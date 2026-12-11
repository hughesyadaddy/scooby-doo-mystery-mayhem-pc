//! Wave 2 integration (feature `vr`): the OpenXR side of VR-C's input + comfort, through `bevy_mod_openxr` actions
//! (questvr's own `qvr_get_touch` needs a questvr-owned session, and the game's session is bevy_mod_openxr's).
//!
//! - **Touch** ([`VrTouchFeed`]): one action set (`scooby_touch`) with per-hand trigger / squeeze / thumbstick /
//!   thumbstick click and A / B / X / Y / Menu, suggested for `/interaction_profiles/oculus/touch_controller`
//!   (Quest 3 Touch Plus is served under that profile by SteamVR and the Meta XR Simulator), attached when the
//!   session is created, synced each frame before `OxrActionSetSyncSet`, read right after it into the raw
//!   `qvr_touch_state` VR-C's mapper consumes.
//! - **Headset presence** ([`HeadsetSignal`]): the raw `XrSessionState` (same numbers as `QVR_STATE_*`) from the
//!   OpenXR event stream. It stays `None` (= "no session", never paused) until the session first reached
//!   VISIBLE / FOCUSED, so the 30 s simulator start-up or a slow runtime never pauses the game.
//!
//! Nothing here creates an instance or touches the runtime selection (that is `session::prepare_runtime_env`).
use bevy::prelude::*;
use bevy_mod_openxr::action_binding::{OxrSendActionBindings, OxrSuggestActionBinding};
use bevy_mod_openxr::action_set_attaching::OxrAttachActionSet;
use bevy_mod_openxr::action_set_syncing::{OxrActionSetSyncSet, OxrSyncActionSet};
use bevy_mod_openxr::openxr_session_running;
use bevy_mod_openxr::poll_events::{OxrEventHandlerExt, OxrEventIn};
use bevy_mod_openxr::resources::OxrInstance;
use bevy_mod_openxr::session::OxrSession;
use questvr_sys as qvr;
use std::sync::atomic::{AtomicU32, Ordering};

use super::comfort::HeadsetSignal;
use super::input::VrTouchFeed;

pub const TOUCH_PROFILE: &str = "/interaction_profiles/oculus/touch_controller";

/// last `XrSessionState` (raw), 0 = none yet
static SESSION_STATE: AtomicU32 = AtomicU32::new(0);
/// the session reached VISIBLE / FOCUSED at least once
static SEEN_VISIBLE: AtomicU32 = AtomicU32::new(0);

/// The raw OpenXR session state seen last (0 = none yet).
pub fn session_state() -> u32 {
    SESSION_STATE.load(Ordering::Relaxed)
}

/// Pure: what [`HeadsetSignal::session_state`] should be for a raw state and whether VISIBLE was ever reached.
pub fn headset_state(raw: u32, seen_visible: bool, session_exists: bool) -> Option<u32> {
    if !seen_visible || raw == 0 {
        return None;
    }
    // after the session is gone (exit / loss) the game is no longer in the headset: report the last state
    // only while a session object exists, else "no session" (flat, never paused)
    session_exists.then_some(raw)
}

struct HandActions {
    trigger: openxr::Action<f32>,
    squeeze: openxr::Action<f32>,
    stick: openxr::Action<openxr::Vector2f>,
    click: openxr::Action<bool>,
    /// A / X
    lower: openxr::Action<bool>,
    /// B / Y
    upper: openxr::Action<bool>,
}

/// The Touch action set.
#[derive(Resource)]
pub struct TouchActions {
    set: openxr::ActionSet,
    hands: [HandActions; 2],
    menu: openxr::Action<bool>,
}

/// Touch actions + session-state signal (add after `session::xr_plugins`; no-op without an OpenXR instance).
pub struct VrTouchPlugin;

impl Plugin for VrTouchPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<VrTouchFeed>()
            .init_resource::<HeadsetSignal>()
            .add_oxr_event_handler(track_session_state)
            .add_systems(Startup, create_actions)
            .add_systems(OxrSendActionBindings, suggest_and_attach)
            .add_systems(PreUpdate, (sync_actions.before(OxrActionSetSyncSet).run_if(openxr_session_running), read_touch.after(OxrActionSetSyncSet)))
            .add_systems(PreUpdate, update_headset_signal);
    }
}

fn track_session_state(event: OxrEventIn) {
    if let openxr::Event::SessionStateChanged(s) = *event {
        let raw = s.state().into_raw() as u32;
        SESSION_STATE.store(raw, Ordering::Relaxed);
        if qvr::headset_visible(raw) {
            SEEN_VISIBLE.store(1, Ordering::Relaxed);
        }
    }
}

fn update_headset_signal(session: Option<Res<OxrSession>>, mut sig: ResMut<HeadsetSignal>) {
    let want = HeadsetSignal { session_state: headset_state(session_state(), SEEN_VISIBLE.load(Ordering::Relaxed) != 0, session.is_some()), user_present: None };
    if *sig != want {
        *sig = want;
    }
}

fn create_actions(instance: Option<Res<OxrInstance>>, mut commands: Commands) {
    let Some(instance) = instance else { return };
    let make = || -> openxr::Result<TouchActions> {
        let set = instance.create_action_set("scooby_touch", "Scooby-Doo Touch", 0)?;
        let hand = |h: &str, lower: &str, upper: &str| -> openxr::Result<HandActions> {
            Ok(HandActions {
                trigger: set.create_action(&format!("{h}_trigger"), &format!("{h} trigger"), &[])?,
                squeeze: set.create_action(&format!("{h}_squeeze"), &format!("{h} grip"), &[])?,
                stick: set.create_action(&format!("{h}_stick"), &format!("{h} thumbstick"), &[])?,
                click: set.create_action(&format!("{h}_stick_click"), &format!("{h} thumbstick click"), &[])?,
                lower: set.create_action(&format!("{h}_{lower}"), &format!("{h} {lower}"), &[])?,
                upper: set.create_action(&format!("{h}_{upper}"), &format!("{h} {upper}"), &[])?,
            })
        };
        let hands = [hand("left", "x", "y")?, hand("right", "a", "b")?];
        let menu = set.create_action("menu", "menu", &[])?;
        Ok(TouchActions { set, hands, menu })
    };
    match make() {
        Ok(a) => {
            info!("vr: Touch action set created");
            commands.insert_resource(a);
        }
        Err(e) => warn!("vr: Touch actions unavailable ({e}); gamepad only"),
    }
}

fn suggest_and_attach(actions: Option<Res<TouchActions>>, mut bind: MessageWriter<OxrSuggestActionBinding>, mut attach: MessageWriter<OxrAttachActionSet>) {
    let Some(a) = actions else { return };
    let mut b = |raw: openxr::sys::Action, path: String| {
        bind.write(OxrSuggestActionBinding { action: raw, interaction_profile: TOUCH_PROFILE.into(), bindings: vec![path.into()] });
    };
    for (i, (h, lower, upper)) in [("left", "x", "y"), ("right", "a", "b")].into_iter().enumerate() {
        let p = |s: &str| format!("/user/hand/{h}/input/{s}");
        let x = &a.hands[i];
        b(x.trigger.as_raw(), p("trigger/value"));
        b(x.squeeze.as_raw(), p("squeeze/value"));
        b(x.stick.as_raw(), p("thumbstick"));
        b(x.click.as_raw(), p("thumbstick/click"));
        b(x.lower.as_raw(), p(&format!("{lower}/click")));
        b(x.upper.as_raw(), p(&format!("{upper}/click")));
    }
    b(a.menu.as_raw(), "/user/hand/left/input/menu/click".to_string());
    attach.write(OxrAttachActionSet(a.set.clone()));
}

fn sync_actions(actions: Option<Res<TouchActions>>, mut sync: MessageWriter<OxrSyncActionSet>) {
    if let Some(a) = actions {
        sync.write(OxrSyncActionSet(a.set.clone()));
    }
}

fn read_touch(actions: Option<Res<TouchActions>>, session: Option<Res<OxrSession>>, mut feed: ResMut<VrTouchFeed>, mut warned: Local<bool>) {
    let (Some(a), Some(session)) = (actions, session) else {
        if feed.touch.is_some() {
            feed.touch = None;
        }
        return;
    };
    let s: &openxr::Session<openxr::AnyGraphics> = &session;
    let mut t = qvr::qvr_touch_state { active: 0, ..Default::default() };
    let mut any_active = false;
    let mut err = None;
    {
        let mut f32_of = |act: &openxr::Action<f32>| match act.state(s, openxr::Path::NULL) {
            Ok(v) => {
                any_active |= v.is_active;
                v.current_state
            }
            Err(e) => {
                err = Some(e);
                0.0
            }
        };
        for i in 0..2 {
            t.trigger[i] = f32_of(&a.hands[i].trigger);
            t.grip[i] = f32_of(&a.hands[i].squeeze);
        }
    }
    for i in 0..2 {
        match a.hands[i].stick.state(s, openxr::Path::NULL) {
            Ok(v) => {
                any_active |= v.is_active;
                t.stick[i] = [v.current_state.x, v.current_state.y];
            }
            Err(e) => err = Some(e),
        }
    }
    let mut btn = |act: &openxr::Action<bool>, bit: u32| match act.state(s, openxr::Path::NULL) {
        Ok(v) => {
            any_active |= v.is_active;
            if v.current_state {
                t.buttons |= bit;
            }
        }
        Err(e) => err = Some(e),
    };
    btn(&a.hands[0].lower, qvr::QVR_TOUCH_X);
    btn(&a.hands[0].upper, qvr::QVR_TOUCH_Y);
    btn(&a.hands[0].click, qvr::QVR_TOUCH_LTHUMB);
    btn(&a.hands[1].lower, qvr::QVR_TOUCH_A);
    btn(&a.hands[1].upper, qvr::QVR_TOUCH_B);
    btn(&a.hands[1].click, qvr::QVR_TOUCH_RTHUMB);
    btn(&a.menu, qvr::QVR_TOUCH_MENU);
    if let Some(e) = err {
        // before the set is attached / the session is focused the runtime may refuse: no Touch this frame
        if !*warned {
            debug!("vr: Touch action read failed ({e})");
            *warned = true;
        }
        if feed.touch.is_some() {
            feed.touch = None;
        }
        return;
    }
    t.active = any_active as i32;
    feed.touch = Some(t);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headset_state_waits_for_first_visible() {
        // start-up (IDLE / READY / SYNCHRONIZED before the first VISIBLE) never reports "headset off"
        assert_eq!(headset_state(qvr::QVR_STATE_READY, false, true), None);
        assert_eq!(headset_state(qvr::QVR_STATE_SYNCHRONIZED, false, true), None);
        assert_eq!(headset_state(qvr::QVR_STATE_FOCUSED, true, true), Some(qvr::QVR_STATE_FOCUSED));
        // headset taken off after it was on: SYNCHRONIZED / IDLE is reported (the comfort rig pauses)
        assert_eq!(headset_state(qvr::QVR_STATE_IDLE, true, true), Some(qvr::QVR_STATE_IDLE));
        // session destroyed: flat, never paused
        assert_eq!(headset_state(qvr::QVR_STATE_EXITING, true, false), None);
        assert_eq!(headset_state(0, true, true), None);
    }
}
