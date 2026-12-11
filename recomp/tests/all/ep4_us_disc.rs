//! Shard G4 (Episode 4) on the US disc (SLUS-207.01, read in place through `SCOOBY_ISO`).
//! - `ep4_routes_have_no_fakes`: no harness fake step (warp / wxyz / press / m / g / gor / put / farm / c / cw /
//!   book / play, the P17_SWEEP fake classes) in any routes_ep4 level or in the ANIMSND variants the chain uses
//!   (`route_steps`): the L02B race start comes from the mercenary alert (Mercenary_Base_FuncAlertAllMercenaries ->
//!   inv_race 0xde), the L04 boss end from five walked captures + the book binding (zombieboss 0xd6/0x68), never
//!   from a sent message.
//! - `ep4_track_rides_real` (ignored, ISO): the L03A and L03B trail-bike rides reach their real hs_changetrack
//!   LoadLevel (L03A -> L03B, L03B -> L04) from a cold level load, past the jump-back drop where WP-V2 saw the
//!   ~frame-1300 freeze (fixed WP-V4: the anim last-frame notify passes the anim id, so trailBikeST_Accident_Execute
//!   and RestartRide run).
use scooby_recomp::engine::iso::IsoFs;

use crate::common::{load_carried, ISO};
use crate::engine_p17::{route_steps, routes_ep4, run, CARD};

/// first words of the P17 fake step classes (tests/all/engine_p17.rs P17_SWEEP variants)
const FAKE: &[&str] = &["warp", "wxyz", "press", "m", "g", "gor", "put", "farm", "c", "cw", "book", "play"];

/// steps of a route whose command (after `iflc` / `ifnlc` clip guards) is a fake class; `until*` / `ifx` bodies too
fn fakes(steps: &str) -> Vec<String> {
    steps
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .filter(|s| {
            let w: Vec<&str> = s.split_whitespace().skip_while(|w| *w == "iflc" || *w == "ifnlc").collect();
            let Some(cmd) = w.first() else { return false };
            FAKE.contains(cmd) || ((cmd.starts_with("until") || *cmd == "ifx") && w[1..].iter().any(|t| FAKE.contains(t) && *t != "c"))
        })
        .map(str::to_string)
        .collect()
}

#[test]
fn ep4_routes_have_no_fakes() {
    assert_eq!(routes_ep4::EP4_ROUTE.iter().map(|r| r.0).collect::<Vec<_>>(), ["EP4/L01", "LOADER", "EP4/L02A", "EP4/L02B", "EP4/L03A", "EP4/L03B", "EP4/L04"]);
    for (lvl, steps, _) in routes_ep4::EP4_ROUTE {
        for (k, s) in [("default", steps.to_string()), ("animsnd", route_steps(lvl, steps))] {
            let f = fakes(&s);
            assert!(f.is_empty(), "{lvl} ({k}): fake steps {f:?}");
        }
    }
    assert!(!fakes("f 60; m 2a0000bc d6 68; f 10").is_empty() && !fakes("iflc warp 2a000121").is_empty(), "fake detector");
}

#[test]
#[ignore]
fn ep4_track_rides_real() {
    if !crate::common::iso_or_skip("ep4_track_rides_real") {
        return;
    }
    let fs = IsoFs::open(ISO).expect("ISO");
    let _card = CARD.lock().unwrap_or_else(|e| e.into_inner());
    for lvl in ["EP4/L03A", "EP4/L03B"] {
        let (_, steps, want) = routes_ep4::EP4_ROUTE.iter().find(|r| r.0 == lvl).unwrap();
        let (mut e, mut rt) = load_carried(&fs, lvl, &[]).unwrap();
        let r = run(&mut e, &mut rt, &route_steps(lvl, steps));
        println!("G4 {lvl} -> {r:?}");
        assert!(matches!(&r, Some((l, _)) if l.eq_ignore_ascii_case(want)), "{lvl}: {r:?} (want {want})");
    }
}
