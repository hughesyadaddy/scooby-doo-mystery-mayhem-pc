//! Wave 0 split of game.rs: J9 stand-ins, the route bot (`--route`), nav / floor-map helpers and the
//! debug dumps (GAME_PROBE / ledges / flood / anims / doors). Moved verbatim from game.rs (zero behavioural change).
#[allow(unused_imports)]
use crate::*;
// ---------------------------------------------------------------------------------------------
// J9: stand-ins for the unported EP1L03A camera module (l03_camera 0df12506) and the unported
// coll_level3a collectable. Active only while those logic codes are unported (decided at load).

/// EP1L03A ids (pack data / l03_camera + VelmaNew constants)
pub(crate) const L03A_CAM: u32 = 0x2a00_004a;
pub(crate) const L03A_VELMA: u32 = 0x2a00_0047;
/// collectable whose coll_level3a SetBit is GB2+0xc bit 0x2000000 (TmpMap entry 25, WP-L6)
pub(crate) const L03A_CLUE: u32 = 0x2a00_0048;

#[derive(Default)]
pub(crate) struct CamStandIn {
    /// l03_camera unported: team set-up, follow camera, clip planes and msg 0x1de stand-ins
    pub(crate) cam_unported: bool,
    pub(crate) cam: Option<DTMatrix>,
    /// GB2+8 seen last frame (VelmaNew cut-scene flags 0x400000 / 0x800000)
    pub(crate) gb2_8: u32,
    /// autoplay bot phase
    pub(crate) phase: u32,
    pub(crate) phase_at: u32,
    /// bot wall-follow: (target, best distance, frame of last progress, detour until, detours)
    pub(crate) nav: (u32, f32, u32, u32, u32),
}

pub(crate) fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

pub(crate) fn norm(v: [f32; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-6);
    [v[0] / l, v[1] / l, v[2] / l]
}

pub(crate) fn look_at(pos: [f32; 3], target: [f32; 3]) -> DTMatrix {
    let at = norm([target[0] - pos[0], target[1] - pos[1], target[2] - pos[2]]);
    let right = norm(cross([0.0, 1.0, 0.0], at));
    DTMatrix { right, up: cross(at, right), at, pos }
}

pub(crate) fn gb(g: &Game, n: u32) -> u32 {
    g.e.rt.game_buffers.get(&n).map(|b| b.0).unwrap_or(0)
}

pub(crate) fn send(g: &mut Game, to: u32, msg: u32, sub: u32) {
    let Game { e, rt, .. } = g;
    rt.particles.lock().unwrap().logic = true;
    e.SendLogicMessageTo(to, msg, sub, 0, 0);
    rt.particles.lock().unwrap().logic = false;
}

/// debug (K5): boss fights driven as a player would.
/// GAME_BOOKTGTS="uid,uid,..." (hex): catch the monsters in order (each placed 3 m in front of the leader when the
/// book is closed; next one after a FINALSUCKING -> closed cycle; re-placed after 900 frames without a capture).
/// GAME_WISPGRAB=1: every 20 frames, launched power wisps (logic code name contains "wisp") are moved onto the
/// leader = the player walking over them (the pick-up itself is the wisp's own collision logic).
pub(crate) fn k5_frame(g: &mut Game, f: u32) {
    use scooby_recomp::engine::APIgameobj;
    let lead = leader(g);
    if std::env::var_os("GAME_WISPGRAB").is_some() && f % 20 == 0 {
        if let Some(lp) = pos_of(g, lead) {
            let ids: Vec<u32> = g.e.rt.objects.iter().flatten().filter(|o| o.inst.code.is_some_and(|c| g.e.rt.codes[c].def.name.to_ascii_lowercase().contains("wisp")) && (o.id & 0x0080_0000) != 0).map(|o| o.id).collect();
            for id in ids {
                let a = g.e.mem.alloca(0x10);
                for (i, c) in [lp[0], lp[1] + 0.5, lp[2]].iter().enumerate() {
                    g.e.mem.w32(a + 4 * i as u32, c.to_bits());
                }
                if pos_of(g, id).is_some_and(|p| (p[0] - lp[0]).hypot(p[2] - lp[2]) > 1.0) {
                    APIgameobj::SetTranslation(&mut g.e, id, a);
                    eprintln!("game: K5 wisp {id:#x} -> leader at f{f}");
                }
            }
        }
    }
    // WP-P14: GAME_GBLOG=1 prints GB2 +0..+0x1c and the GB1+4 book power whenever they change (checked every 10 frames)
    if std::env::var_os("GAME_GBLOG").is_some() && f % 10 == 0 && gb(g, 2) != 0 && gb(g, 1) != 0 {
        let b = gb(g, 2);
        let w: Vec<u32> = (0..8).map(|i| g.e.mem.r32(b + 4 * i)).chain([g.e.mem.r32(gb(g, 1) + 4), g.e.mem.r32(gb(g, 1))]).collect();
        if w != g.gblog {
            eprintln!("game: GB2 f{f} {:x?} power {} courage {}", &w[..8], f32::from_bits(w[8]), f32::from_bits(w[9]));
            g.gblog = w;
        }
    }
    // P28 R12 (B10): GAME_COOLLOG=1 prints per frame courage GB1+0, the panel 0x2a100006 cool-meter words
    // (+0x1c cut-scene, +0x30 fader idle, +0x74 meter, +0x45c face, +0x460 target face) and the angle
    // (deg, atan2(right.y, right.x)) of every rotated 0xf.. HUD part frame (P25 R63 r63cool.py layout).
    if std::env::var_os("GAME_COOLLOG").is_some() && gb(g, 1) != 0 {
        let c = f32::from_bits(g.e.mem.r32(gb(g, 1)));
        let l = g.e.get_game_object(0x2a10_0006, 0).map_or(0, |h| g.e.rt.obj(h).inst.local);
        let w = |o: u32| if l == 0 { 0 } else { g.e.mem.r32(l + o) };
        let parts: Vec<String> = {
            let p = g.rt.particles.lock().unwrap();
            let mut v: Vec<(u32, f32)> = p.world.frames.iter().filter(|(u, m)| *u >> 24 == 0xf && (m.right[0] - 1.0).abs() > 1e-4).map(|(u, m)| (*u, m.right[1].atan2(m.right[0]).to_degrees())).collect();
            v.sort_by_key(|x| x.0);
            v.iter().map(|(u, a)| format!("{u:#x} {a:.1}")).collect()
        };
        eprintln!("game: COOL f{f} courage {c:.3} cs {} idle {} meter {:.3} face {} tgt {} parts {parts:?}", w(0x1c), w(0x30), f32::from_bits(w(0x74)), w(0x45c), w(0x460));
    }
    // WP-P14: GAME_LOCWATCH=uid prints the instance's local words 0..0x90 whenever they change (every 10 frames) (GAME_LOCWATCH_BASE=hex: start offset)
    if let (Some(u), 0) = (std::env::var("GAME_LOCWATCH").ok().and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok()), f % 10) {
        let l = g.e.get_game_object(u, 0).map_or(0, |h| g.e.rt.obj(h).inst.local);
        if l != 0 {
            let b0 = std::env::var("GAME_LOCWATCH_BASE").ok().and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok()).unwrap_or(0); let w: Vec<u32> = (0..0x25).map(|i| g.e.mem.r32(l + b0 + 4 * i)).collect();
            if w != g.locwatch {
                eprintln!("game: LOCWATCH f{f} {u:#x} {w:x?}");
                g.locwatch = w;
            }
        }
    }
    // P27 R17: GAME_PHYSNEAR=frame lists the physic objects whose world bsphere is within 4 m (XZ) of the leader
    if std::env::var("GAME_PHYSNEAR").ok().and_then(|v| v.parse::<u32>().ok()) == Some(f) && gb(g, 0) != 0 {
        let lead = g.e.mem.r32(gb(g, 0) + 8);
        if let Some(a) = pos_of(g, lead) {
            let s = scooby_recomp::engine::runtime::J2(&g.rt.particles).physic(|m, _| {
                m.by_owner.iter().filter_map(|(&u, &id)| m.Physic(id).map(|p| (u, p))).filter(|(_, p)| (p.model.bsphere_world[0] - a[0]).powi(2) + (p.model.bsphere_world[2] - a[2]).powi(2) < 16.0).map(|(u, p)| format!("{u:#x}: flags {:#x} ctx {:#x} state {:#x} bs {:?} r {} prims {:?}", p.flags, p.context, p.state, p.model.bsphere_world, p.model.bsphere_radius, p.model.prims)).collect::<Vec<_>>()
            });
            eprintln!("game: physnear f{f} lead {a:?} {s:#?}");
        }
    }
    // P27 R16 (B6): GAME_TILTLOG=1 prints both heroes (GB0+8 leader, +0xc follower) whenever their frame up vector
    // leaves (0,1,0) by > 0.01, plus a heartbeat every 300 frames
    if std::env::var_os("GAME_TILTLOG").is_some() && gb(g, 0) != 0 {
        let g0 = gb(g, 0);
        for (i, u) in [g.e.mem.r32(g0 + 8), g.e.mem.r32(g0 + 0xc)].into_iter().enumerate() {
            let up = g.rt.particles.lock().unwrap().world.frames.get(&u).map(|m| m.up);
            if let Some(up) = up {
                if up[0].abs() > 0.01 || up[2].abs() > 0.01 || up[1] < 0.9999 || f % 300 == 0 {
                    eprintln!("game: TILT f{f} {} {u:#x} pos {:?} up {:.3} {:.3} {:.3}", ["lead", "foll"][i], pos_of(g, u), up[0], up[1], up[2]);
                }
            }
        }
    }
    // GAME_POSLOG="uid,uid,...": positions every 30 frames (e.g. a fire ghost 0x147 vs its inner ghost 0x14d)
    // (WP-P16: GAME_POSLOG_EVERY=n logs every n frames, default 30)
    if let (Ok(v), 0) = (std::env::var("GAME_POSLOG"), f % std::env::var("GAME_POSLOG_EVERY").ok().and_then(|s| s.parse().ok()).unwrap_or(30)) {
        for u in v.split(',').filter_map(|s| u32::from_str_radix(s.trim().trim_start_matches("0x"), 16).ok()) {
            // P27 R5: + facing yaw (deg, atan2(at.x, at.z), P25 R34 convention)
            let yaw = g.rt.particles.lock().unwrap().world.frames.get(&u).map(|m| m.at[0].atan2(m.at[2]).to_degrees());
            // (no brackets/commas: p20_crawl parses the last 3 numbers of the [pos] list)
            let cam = g.rt.gfx.cameras.cameras.iter().flatten().next().map(|c| format!("{:.3} {:.3} {:.3} cyaw {:.1} cpitch {:.1} vw {:.4}", c.ltm.pos[0], c.ltm.pos[1], c.ltm.pos[2], c.ltm.at[0].atan2(c.ltm.at[2]).to_degrees(), c.ltm.at[1].asin().to_degrees(), c.rw.view_window[0])).unwrap_or_default();
            // P27 R16: + up vector (tilt) and the hero locals anim +0x218 / state fn +0x158
            let up = g.rt.particles.lock().unwrap().world.frames.get(&u).map(|m| m.up).unwrap_or_default();
            let loc = g.e.get_game_object(u, 0).map_or(0, |h| g.e.rt.obj(h).inst.local);
            let (an, st) = if loc != 0 { (g.e.mem.r32(loc + 0x218), g.e.mem.r32(loc + 0x158)) } else { (0, 0) };
            let fl = if loc != 0 { format!(" fl {:x} {:x} {:x} g14 {:x}", g.e.mem.r32(loc + 0x16c), g.e.mem.r32(loc + 0x170), g.e.mem.r32(loc + 0x174), if gb(g, 0) != 0 { g.e.mem.r32(gb(g, 0) + 0x14) } else { 0 }) } else { String::new() };
            // P27 R19: + EFPhysic velocity +0x28 / state +0x34 (P25 PINE probe reads the same fields; no brackets/commas, see p20_crawl)
            let pv = scooby_recomp::engine::runtime::J2(&g.rt.particles).physic(|m, _| m.Physic(m.PhysicOf(u)).map(|p| format!("{} {} {} st{}", p.velocity[0], p.velocity[1], p.velocity[2], p.state))).unwrap_or_default();
            eprintln!("game: K5 pos f{f} {u:#x} {:?} state {:#x} yaw {yaw:?} cam {cam} up {:.3} {:.3} {:.3} an {an:#x} st {st:#x}{fl} pv {pv}", pos_of(g, u), GetCurrentStateID(&mut g.e, u), up[0], up[1], up[2]);
        }
    }
    // K8: GAME_K5FLOOR=x,y,z puts the leader back on the arena floor whenever it is >1.5 m above it
    // (EP4L04: each zombie capture returns the team to the raised start platform, out of wisp reach)
    if let (Ok(v), 0) = (std::env::var("GAME_K5FLOOR"), f % 60) {
        let p: Vec<f32> = v.split(',').filter_map(|s| s.parse().ok()).collect();
        if p.len() == 3 && pos_of(g, lead).is_some_and(|lp| lp[1] > p[1] + 1.5) {
            let a = g.e.mem.alloca(0x10);
            for (i, c) in p.iter().enumerate() {
                g.e.mem.w32(a + 4 * i as u32, c.to_bits());
            }
            APIgameobj::SetTranslation(&mut g.e, lead, a);
            eprintln!("game: K8 leader {lead:#x} back to floor at f{f}");
        }
    }
    // P32 R6: GAME_RADARLOG=n lists every n frames the group-0x400 objects within 100 m of the leader (the radar /
    // book candidates) with their offset to the leader and state
    if let Some(n) = std::env::var("GAME_RADARLOG").ok().and_then(|v| v.parse::<u32>().ok()) {
        if f % n == 0 {
            if let Some(lp) = pos_of(g, lead) {
                let ids: Vec<u32> = g.e.rt.objects.iter().flatten().filter(|o| o.group_mask & 0x400 != 0).map(|o| o.id).collect();
                let names: std::collections::HashMap<u32, String> = g.e.rt.objects.iter().flatten().filter_map(|o| o.inst.code.map(|c| (o.id, g.e.rt.codes[c].def.name.to_string()))).collect();
                let mut s = Vec::new();
                for id in ids {
                    if let Some(p) = pos_of(g, id) {
                        let d = [p[0] - lp[0], p[1] - lp[1], p[2] - lp[2]];
                        if d[0].hypot(d[2]) < 100.0 {
                            s.push(format!("{id:#x} {} st {:#x} d {:.1} {:.1} {:.1}", names.get(&id).map_or("", |s| s.as_str()), GetCurrentStateID(&mut g.e, id), d[0], d[1], d[2]));
                        }
                    }
                }
                eprintln!("game: RADAR f{f} lead {lp:.1?} {s:?}");
            }
        }
    }
    // P32 R7 debug: GAME_GHOSTDBG=n,ID[,ID..] dumps every n frames a ghost's state, position and Ghost_Base locals
    // (+0x17c waypoint target, +0x110 noise pos, +0x19c events, +0x174/0x178 path count/index, +0x83c/0x840/0x848)
    if let Ok(v) = std::env::var("GAME_GHOSTDBG") {
        let mut it = v.split(',');
        let n = it.next().and_then(|s| s.parse::<u32>().ok()).unwrap_or(60).max(1);
        if f % n == 0 {
            for id in it.filter_map(|s| u32::from_str_radix(s.trim().trim_start_matches("0x"), 16).ok()) {
                let Some(l) = g.e.rt.objects.iter().flatten().find(|o| o.id == id).map(|o| o.inst.local).filter(|&l| l != 0) else { continue };
                let p = pos_of(g, id).unwrap_or_default();
                let st = GetCurrentStateID(&mut g.e, id);
                let rf = |o: u32| f32::from_bits(g.e.mem.r32(l + o));
                eprintln!(
                    "game: GHOST f{f} {id:#x} st {st:#x} pos {p:.2?} wp [{:.2} {:.2} {:.2}] n {} i {} noise [{:.2} {:.2} {:.2}] ev {:#x} 83c {} 840 {} 844 {} 848 {} 82c {:#x} 828 {:#x}",
                    rf(0x17c), rf(0x180), rf(0x184), g.e.mem.r32(l + 0x174), g.e.mem.r32(l + 0x178), rf(0x110), rf(0x114), rf(0x118),
                    g.e.mem.r32(l + 0x19c), g.e.mem.r32(l + 0x83c), g.e.mem.r32(l + 0x840), rf(0x844), g.e.mem.r32(l + 0x848), g.e.mem.r32(l + 0x82c), g.e.mem.r32(l + 0x828)
                );
            }
        }
    }
    // P32 R6: GAME_FINALDROP=n sends 0xda (drop the book: hero hit) to the book n frames into its first FINALSUCKING (state 4)
    if let Some(n) = std::env::var("GAME_FINALDROP").ok().and_then(|v| v.parse::<u32>().ok()) {
        if GetCurrentStateID(&mut g.e, g.book) == 4 {
            g.finaldrop += 1;
            if n == 0 && gb(g, 0) != 0 {
                eprintln!("game: FINALDROP f{f} book st4 #{} gb0.14 {:#x}", g.finaldrop, g.e.mem.r32(gb(g, 0) + 0x14));
            }
            if g.finaldrop == n {
                eprintln!("game: FINALDROP f{f} 0xda -> book");
                APIgameobj::SendMessageTo(&mut g.e, g.book, 0, 0xda, 0, 0);
            }
        }
    }
    let Ok(v) = std::env::var("GAME_BOOKTGTS") else { return };
    let tg: Vec<u32> = v.split(',').filter_map(|s| u32::from_str_radix(s.trim().trim_start_matches("0x"), 16).ok()).collect();
    let book = GetCurrentStateID(&mut g.e, g.book);
    let l = g.e.get_game_object(g.book, 0).map_or(0, |h| g.e.rt.obj(h).inst.local);
    let gb1 = g.e.rt.game_buffers.get(&1).map_or(0, |b| b.0);
    let (idx, placed, seen4) = g.k5;
    if book == 4 {
        g.k5.2 = true;
    }
    if seen4 && book == 1 {
        eprintln!("game: K5 f{f} target #{idx} {:#x} done (state {:#x})", tg.get(idx).copied().unwrap_or(0), tg.get(idx).map_or(0, |&t| GetCurrentStateID(&mut g.e, t)));
        g.k5 = (idx + 1, None, false);
    }
    let (idx, placed, _) = g.k5;
    let Some(&t) = tg.get(idx) else { return };
    // K8: a target already captured (group mask 0, e.g. a book hooked a neighbour zombie) is skipped
    if book == 1 && g.e.rt.map.find(t).is_some_and(|h| g.e.rt.obj(h).group_mask == 0) {
        eprintln!("game: K8 f{f} skip target #{idx} {t:#x} (group mask 0)");
        g.k5 = (idx + 1, None, false);
        return;
    }
    // keep the autoplay book-open presses going (they stop at r 1200)
    if book == 1 && f.saturating_sub(g.ap_base) >= 1100 {
        g.ap_base = f - 200;
    }
    let hooked = l != 0 && g.e.mem.r32(l + 0x60) != 0;
    // a player waits for wisps before engaging: a link broken at power 0 leaves the target uncaught
    let power = if gb1 != 0 { f32::from_bits(g.e.mem.r32(gb1 + 4)) } else { 0.0 };
    if f >= 150 && book != 4 && !hooked && power >= std::env::var("GAME_K5POWER").ok().and_then(|v| v.parse().ok()).unwrap_or(150.0) && placed.is_none_or(|p| f - p > 900) {
        // 3 m in front of the leader (physic frame `at`, as the K3 set-up): the book scans ahead
        let fr = { let p = g.rt.particles.lock().unwrap(); let ph = p.sub.physic.PhysicOf(lead); p.sub.physic.Physic(ph).map(|x| x.frame) };
        if let Some(fr) = fr {
            let hp = fr.pos;
            let a = g.e.mem.alloca(0x10);
            for (i, c) in [hp[0] + fr.at[0] * 3.0, hp[1] + 1.0, hp[2] + fr.at[2] * 3.0].iter().enumerate() {
                g.e.mem.w32(a + 4 * i as u32, c.to_bits());
            }
            APIgameobj::SetTranslation(&mut g.e, t, a);
            // K8: GAME_K5REFILL tops the book power up (GB1+4 = 180) at each placement (EP4L04 has too
            // few wisps for the harness' unaimed book use; a debug cheat, not game behaviour)
            if std::env::var_os("GAME_K5REFILL").is_some() && gb1 != 0 {
                g.e.mem.w32(gb1 + 4, 180f32.to_bits());
            }
            eprintln!("game: K5 f{f} place target #{idx} {t:#x}");
            g.k5.1 = Some(f);
        }
    }
    if f % 30 == 0 && l != 0 {
        let grp = g.e.rt.map.find(t).map_or(0, |h| g.e.rt.obj(h).group_mask);
        eprintln!("game: K5 f{f} book {book} life {} power {} hooked {:#x} | tgt {t:#x} state {:#x} grp {grp:#x} pos {:?} lead {:?}", f32::from_bits(g.e.mem.r32(l + 0x70)), f32::from_bits(g.e.mem.r32(gb1 + 4)), g.e.mem.r32(l + 0x60), GetCurrentStateID(&mut g.e, t), pos_of(g, t), pos_of(g, lead));
    }
}

pub(crate) fn pos_of(g: &Game, uid: u32) -> Option<[f32; 3]> {
    g.rt.particles.lock().unwrap().world.frames.get(&uid).map(|m| m.pos)
}

/// before Frame: team set-up of Camera_BaseCB_INIT (notify 0x14, first logic update) and the
/// autoplay bot pad.
pub(crate) fn standin_pre_frame(g: &mut Game, pad: PadState) -> PadState {
    let gb0 = gb(g, 0);
    if lvl_steps(g) == 0 && gb0 != 0 && g.cam_standin.as_ref().unwrap().cam_unported {
        // STAND-IN Camera_BaseCB_INIT: GB0+0x30 = 0, zone GB0+0x24 = 1, +0x34 bit 1 off / 0x10 on,
        // then (GB0+8 == 0) Camera_BaseFUNC_MessageHandler(0x47, 2): no goHeroesData entry for 2
        // in l03_camera -> "target not yet supported" default team: +0/+4 = 1, leader 0x2a0000f0,
        // follower 0x2a0000ef, +0x10 = 2; msg 0x7d to the follower, 0x7c to the leader.
        let m = &mut g.e.mem;
        m.w32(gb0 + 0x30, 0);
        m.w32(gb0 + 0x24, 1);
        let v = m.r32(gb0 + 0x34) & !1;
        m.w32(gb0 + 0x34, v | 0x10);
        if m.r32(gb0 + 8) == 0 {
            m.w32(gb0 + 4, 1);
            m.w32(gb0, 1);
            m.w32(gb0 + 8, 0x2a00_00f0);
            m.w32(gb0 + 0xc, 0x2a00_00ef);
            m.w32(gb0 + 0x10, 2);
            send(g, 0x2a00_00ef, 0x7d, 0);
            send(g, 0x2a00_00f0, 0x7c, 0);
        }
    }
    if g.autoplay { bot_pad(g) } else { pad }
}

/// after Frame: follow camera + l03_camera SetClipPlane table, VelmaNew msg 0x1de cut-scenes,
/// coll_level3a clue pick-up.
pub(crate) fn standin_post_frame(g: &mut Game) {
    use scooby_recomp::engine::runtime::CutSceneReq;
    let (gb0, gb2) = (gb(g, 0), gb(g, 2));
    if gb0 == 0 || gb2 == 0 {
        return;
    }
    // STAND-IN l03_camera msg 0x1de handler: PlugNPlayCutScene(arg, *data = sound, camera).
    // VelmaNew sends it to 0x2a00004a (no logic here) with (0, 0x80000002) on the first talk
    // (GB2+8 |= 0x400000) and (1, 0x80000003) at the hand-over (GB2+8 |= 0x800000).
    let cam_unported = g.cam_standin.as_ref().unwrap().cam_unported;
    let f8 = g.e.mem.r32(gb2 + 8);
    let old = std::mem::replace(&mut g.cam_standin.as_mut().unwrap().gb2_8, f8);
    for (bit, id, snd) in [(0x40_0000, 0, 0x8000_0002), (0x80_0000, 1, 0x8000_0003)] {
        if cam_unported && f8 & bit != 0 && old & bit == 0 {
            eprintln!("game: J9 stand-in camera msg 0x1de: cut-scene {id} sound {snd:#x} at frame {}", g.steps);
            g.rt.particles.lock().unwrap().cutscene_req.push(CutSceneReq::Play(id, snd, L03A_CAM));
        }
    }
    // STAND-IN coll_level3a: the clue collectable sets GB2+0xc bit 0x2000000 when the leader takes it
    let lead = g.e.mem.r32(gb0 + 8);
    if g.rt.report.unported.iter().any(|u| u.name == "coll_level3a.op2") && g.e.mem.r32(gb2 + 0xc) & 0x200_0000 == 0 {
        if let (Some(a), Some(b)) = (pos_of(g, lead), pos_of(g, L03A_CLUE)) {
            let d = ((a[0] - b[0]).powi(2) + (a[2] - b[2]).powi(2)).sqrt();
            if d < 1.2 && (a[1] - b[1]).abs() < 3.5 {
                let v = g.e.mem.r32(gb2 + 0xc) | 0x200_0000;
                g.e.mem.w32(gb2 + 0xc, v);
                g.rt.particles.lock().unwrap().world.hidden.insert(L03A_CLUE);
                eprintln!("game: J9 stand-in coll_level3a: clue {L03A_CLUE:#x} taken at frame {}", g.steps);
            }
        }
    }
    // STAND-IN camera (as EP1L01 had before l01_camera): behind/above the leader, written into
    // the camera owner's frame; the cut-scene animates the camera object itself while it plays.
    if !cam_unported {
        return;
    }
    let playing = g.rt.particles.lock().unwrap().cutscene.as_ref().is_some_and(|c| c.flags & 1 != 0);
    let zone = g.e.mem.r32(gb0 + 0x24);
    let Some(h) = g.rt.particles.lock().unwrap().world.frames.get(&lead).copied() else { return };
    let st = g.cam_standin.as_mut().unwrap();
    if !playing {
        let at = norm([h.at[0], 0.0, h.at[2]]);
        let want = [h.pos[0] - at[0] * 4.5, h.pos[1] + 2.2, h.pos[2] - at[2] * 4.5];
        let cur = st.cam.map(|c| c.pos).unwrap_or(want);
        let k = 0.08;
        let pos = [cur[0] + (want[0] - cur[0]) * k, cur[1] + (want[1] - cur[1]) * k, cur[2] + (want[2] - cur[2]) * k];
        let m = look_at(pos, [h.pos[0], h.pos[1] + 1.0, h.pos[2]]);
        st.cam = Some(m);
        g.rt.particles.lock().unwrap().world.frames.insert(L03A_CAM, m);
    } else {
        st.cam = None;
    }
    // l03_camera Camera_BaseFUNC_SetClipPlane (zone = GB0+0x24, "#ROOM_nn")
    let (near, far) = match zone {
        2 | 7 => (0.025, 25.0),
        3 | 5 => (0.02, 20.0),
        _ => (0.045, 45.0),
    };
    for c in g.rt.gfx.cameras.cameras.iter_mut().flatten() {
        if c.frame_owner == L03A_CAM {
            c.rw.near = near;
            c.rw.far = far;
        }
    }
}

/// --autoplay in EP1L03A: walk to Velma (first talk), take the clue, walk back (hand-over), open
/// the book (SQUARE). Stick is camera-relative (heroes read the camera frame).
pub(crate) fn bot_pad(g: &mut Game) -> PadState {
    let mut p = idle_pad();
    let (gb0, gb2) = (gb(g, 0), gb(g, 2));
    if gb0 == 0 || lvl_steps(g) < 30 {
        return p;
    }
    let lead = g.e.mem.r32(gb0 + 8);
    let (f8, fc) = (g.e.mem.r32(gb2 + 8), g.e.mem.r32(gb2 + 0xc));
    let playing = g.rt.particles.lock().unwrap().cutscene.as_ref().is_some_and(|c| c.flags & 1 != 0);
    let steps = lvl_steps(g);
    let cam = g.rt.gfx.cameras.cameras.iter().flatten().find(|c| c.frame_owner == L03A_CAM).map(|c| c.ltm);
    let target = if f8 & 0x40_0000 == 0 {
        Some(L03A_VELMA)
    } else if fc & 0x200_0000 == 0 {
        Some(L03A_CLUE)
    } else if f8 & 0x80_0000 == 0 {
        Some(L03A_VELMA)
    } else {
        None
    };
    if playing {
        // cut-scene: X skips the text, like a player would
        return p;
    }
    if !g.route.is_empty() {
        if let Some(p) = route_pad(g, lead, cam) {
            return p;
        }
    }
    let st = g.cam_standin.as_mut().unwrap();
    let target = if g.route.is_empty() { target } else { None };
    let Some(t) = target else {
        if st.phase == 0 {
            st.phase = 1;
            st.phase_at = steps;
        }
        let k = steps - st.phase_at;
        if (60..70).contains(&k) {
            p.buttons = pad::SQUARE;
        }
        return p;
    };
    if steps == 40 {
        if let Ok(v) = std::env::var("GAME_MAP") {
            floor_map(g, &v);
        }
    }
    if std::env::var_os("GAME_TP").is_some() && steps == 40 {
        if let Some(d) = pos_of(g, 0x2a00_001f) {
            if let Some(m) = g.rt.particles.lock().unwrap().world.frames.get_mut(&lead) { m.pos = d; }
        }
    }
    if std::env::var_os("GAME_DEBUG").is_some() && (steps == 30 || (1125..1150).contains(&steps)) {
        let s = scooby_recomp::engine::runtime::J2(&g.rt.particles).physic(|m, _| {
            [lead ^ 0x1f].map(|u| m.Physic(m.PhysicOf(u)).map(|p| (p.flags, p.context, p.state, p.model.prims.len(), p.model.prims.iter().flatten().count(), p.model.bsphere_world, p.model.bsphere_radius, p.velocity, p.frame, p.falling_speed, p.pre_list.clone(), p.all_list.clone())))
        });
        eprintln!("game: physic door/lead {s:?}");
        {
            let p = g.rt.particles.lock().unwrap();
            let o = p.sub.obj3d.get(&0x2a00_001f).copied();
            eprintln!("game: door obj3d {o:x?} col {:?}", o.map(|o| p.sub.res_collision.contains_key(&o.0)));
        }
        for u in (0x2a00_0015..=0x2a00_0020).chain([0x2a00_011e, 0x2a00_011f, L03A_CLUE]) {
            eprintln!("game: pos {u:#x} {:?}", pos_of(g, u));
        }
    }
    if std::env::var_os("GAME_DEBUG").is_some() && steps % 30 == 0 {
        let n: Vec<_> = g.rt.particles.lock().unwrap().sub.log.notifications.iter().filter(|n| (0x2a00_0015..=0x2a00_0020).contains(&n.1) || n.1 == lead).cloned().collect();
        eprintln!("game: notes {n:x?}");
        eprintln!("game: bot f{steps} lead {lead:#x} {:?} -> {t:#x} {:?} gb2+8 {f8:#x} +c {fc:#x} other {:?}", pos_of(g, lead), pos_of(g, t), pos_of(g, lead ^ 0x1f));
    }
    let (Some(a), Some(b), Some(c)) = (pos_of(g, lead), pos_of(g, t), cam) else { return p };
    // the target lies in another room: head for the hot-spot door nearest to it first (doors
    // within 40 m, not the one just arrived through)
    static ARRIVE: std::sync::Mutex<Option<([f32; 3], [f32; 3])>> = std::sync::Mutex::new(None);
    let d2 = |p: [f32; 3], q: [f32; 3]| (p[0] - q[0]).powi(2) + (p[2] - q[2]).powi(2);
    let arrive = {
        let mut ar = ARRIVE.lock().unwrap();
        let (last, mut arr) = ar.unwrap_or((a, a));
        if d2(last, a) > 20.0 * 20.0 {
            arr = a;
        }
        *ar = Some((a, arr));
        arr
    };
    let way = (0x2a00_0015..=0x2a00_0020u32)
        .filter_map(|u| pos_of(g, u))
        .filter(|&w| d2(w, a) < 40.0 * 40.0 && d2(w, arrive) > 4.0 * 4.0 && d2(w, b) < d2(a, b))
        .min_by(|&p, &q| (d2(a, p).sqrt() + d2(p, b).sqrt()).total_cmp(&(d2(a, q).sqrt() + d2(q, b).sqrt())));
    let b = if d2(a, b) > 6.0 * 6.0 { way.unwrap_or(b) } else { b };
    let b = path_step(g, a, b, steps).unwrap_or(b);
    let mut d = norm([b[0] - a[0], 0.0, b[2] - a[2]]);
    // bug-algorithm detour: no progress for 40 frames -> walk sideways (alternating) for 50
    {
        let st = g.cam_standin.as_mut().unwrap();
        let dist = ((b[0] - a[0]).powi(2) + (b[2] - a[2]).powi(2)).sqrt();
        if st.nav.0 != t {
            st.nav = (t, dist, steps, 0, 0);
        }
        if dist < st.nav.1 - 0.3 {
            st.nav.1 = dist;
            st.nav.2 = steps;
        } else if steps > st.nav.2 + 40 && steps > st.nav.3 {
            st.nav.3 = steps + 50 + 25 * (st.nav.4 % 3);
            st.nav.4 += 1;
            st.nav.2 = steps + 50;
        }
        if steps < st.nav.3 {
            let r = st.nav.4 as f32 * 2.399_963; // golden-angle random walk out of dead ends
            d = [r.cos(), 0.0, r.sin()];
        }
    }
    let fwd = norm([c.at[0], 0.0, c.at[2]]);
    let right = norm(cross([0.0, 1.0, 0.0], fwd));
    // camera right = +x on screen? RW: right vector of a look-at built with up x at points screen-left
    let x = -(d[0] * right[0] + d[2] * right[2]);
    let y = d[0] * fwd[0] + d[2] * fwd[2];
    p.lx = stick(x);
    p.ly = stick(-y);
    // hs_door_l03 hot-spots: in collision, X (action 0x39) takes the door; a player presses X
    // stuck (dialogue text waiting for X, or a hot-spot): X like a player would
    let stuck = g.cam_standin.as_ref().unwrap().nav.2 + 40 < steps && std::env::var_os("GAME_NOX").is_none();
    if (way.is_some_and(|w| d2(a, w) < 2.5 * 2.5) || stuck) && steps % 20 < 2 {
        p.buttons = pad::CROSS;
    }
    p
}

/// --route: "x,z[,A];..." or "l03a" (built-in EP1L03A hand-over route, positions from the pack:
/// door 0x2a00001f (551.7, 0.07) -> arrival near 0x2a00001e, VelmaNew 0x2a000047 (438.7, -2.4),
/// clue 0x2a000048 (413.5, 3.0, -18.0) on its 2 m table, back to VelmaNew).
/// --route bot outside EP1L03A: leader = GB0+8, stick relative to the active camera. During a
/// cut-scene the pad stays idle (the cut-scene plays out like for a player who does not skip).
/// WP-P20: runtime frames since the level's first frame (route bot clock)
pub(crate) fn lvl_steps(g: &Game) -> u32 {
    g.steps.saturating_sub(g.lvl_f0)
}

pub(crate) fn route_any(g: &mut Game) -> Option<PadState> {
    let gb0 = gb(g, 0);
    if gb0 == 0 || lvl_steps(g) < 30 {
        return None;
    }
    if g.rt.particles.lock().unwrap().cutscene.as_ref().is_some_and(|c| c.flags & 1 != 0) {
        return Some(idle_pad());
    }
    // GB0+0x14 bit 0x1000000: a tutorial text holds the team until X (like a player reading it)
    if g.e.mem.r32(gb0 + 0x14) & 0x100_0000 != 0 {
        return Some(PadState { buttons: if lvl_steps(g) % 40 < 2 { pad::CROSS } else { 0 }, ..idle_pad() });
    }
    let lead = g.e.mem.r32(gb0 + 8);
    let cam = g.rt.gfx.cameras.cameras.iter().flatten().next().map(|c| c.ltm);
    route_pad(g, lead, cam)
}

/// P20 R121: ANIMSND is on in game.exe (P22 R12's `--route ep1` exception dropped in P20 R126: the EP1/L04 route
/// is retuned under it). GAME_ANIMSND=0 turns it off.
/// P22 R43: emitter AddChild (gas/glow emitted at their monsters; EP4/L04 boss gas scares) is on in game.exe
/// (C behaviour). GAME_EMCHILD=0 turns it off. P20 R172: also on for `--route` bot runs (P23 R62's `--route ep1`
/// exception dropped: the EP1/L03B route waits for the third west ghost to idle, 'A' step, before its capture).
pub(crate) fn em_child_on(_route: Option<&str>) -> bool {
    std::env::var("GAME_EMCHILD").as_deref() != Ok("0")
}

pub(crate) fn anim_sound_on(_route: Option<&str>) -> bool {
    std::env::var("GAME_ANIMSND").as_deref() != Ok("0")
}

/// P8: `--route ep1` = the built-in route of every Episode 1 level, chained through the level loads
/// (L01 -> L02 -> L03A -> ... -> L04); `--route l02` etc. = one level's route
pub(crate) fn level_route<'a>(r: Option<&'a str>, level: &str) -> Option<&'a str> {
    match (r, level.to_ascii_uppercase().as_str()) {
        (Some("ep1"), "EP1/L01") => Some("l01"),
        (Some("ep1"), "EP1/L02") => Some("l02"),
        (Some("ep1"), "EP1/L03A") => Some("l03a"),
        (Some("ep1"), "EP1/L03B") => Some("l03b"),
        (Some("ep1"), "EP1/L04") => Some("l04"),
        (Some("ep1"), _) => None,
        (Some("ep3"), "EP3/L01") => Some("e3l01"),
        (Some("ep3"), _) => None,
        (Some("ep2"), "EP2/L01A") => Some("ep2l01a"),
        (Some("ep2"), "EP2/L01B") => Some("ep2l01b"),
        (Some("ep2"), _) => None,
        _ => r,
    }
}

pub(crate) fn parse_route(r: Option<&str>) -> Vec<(f32, f32, char)> {
    let r = match r {
        None => return Vec::new(),
        Some("l03a") => routes_ep1b::L03A_ROUTE,
        Some("l03b") => routes_ep1b::L03B_ROUTE,
        Some("l04") => routes_ep1b::L04_ROUTE,
        Some("e3l01") => routes_ep3b::L01_ROUTE,
        Some("ep2l01a") => routes_ep1b::EP2_L01A_ROUTE,
        Some("ep2l01b") => routes_ep1b::EP2_L01B_ROUTE,
        Some("l01") => L01_ROUTE,
        Some("l01cart") => L01CART_ROUTE,
        Some("l02") => L02_ROUTE,
        Some(r) => r,
    };
    // P32 R30: a waypoint written `!x,z[,A]` is a GAME_LOGICCLIP=1-only step (as `iflc` in the p17 routes);
    // without logic clipping it is dropped, so routes without `!` parse exactly as before
    let clip = std::env::var("GAME_LOGICCLIP").is_ok_and(|v| v.trim() == "1");
    r.split(';')
        .filter_map(|w| {
            let w = match w.trim_start().strip_prefix('!') { Some(_) if !clip => return None, Some(c) => c, None => w };
            let mut it = w.split(',');
            let x = it.next()?.trim().parse().ok()?;
            let z = it.next()?.trim().parse().ok()?;
            Some((x, z, it.next().and_then(|a| a.trim().chars().next()).unwrap_or(' ')))
        })
        .collect()
}

// J16: ledge climb onto the clue block (EdgeUp moves the collision prim), clue, back via x 442 to Velma (0x70 handover)
pub(crate) const L03A_TOME: u32 = 0x2a00_00ee;
/// P7: EP1L01 start -> EP1\L02 without GAME_WARP: crate step J (34.75,4) into the north attic, button P,
/// rolling ladder P, map on the 6 m ledge; X door 0x2e to the cart room; Scooby crawls under the table (Y,
/// door 0x31: only the leader warps, hero_misc NextMove needs gb0+0x34&0x10), pushes cart 0x51 east and cart
/// 0x52 (P), walks back west via the lane to within 7.5 m of Shaggy (ST_Unhook_Loop reconnect: needs a clear
/// line, the table blocks it), then doors 0x30 -> 0x32 -> 0x34 (X; 0x34 loads EP1\L02)
pub(crate) const L01_ROUTE: &str = "-153,-2;-146,-1.5;-142.5,0,X;-60,0;-54,3;-54,9,D;-49,9,D;-48,6,D;-48,2,D;-46.5,2,X;47,-2,D;34.5,-2,D;34.6,2.3,D;34.75,4,J;34.75,6.5,D;40,7,D;49.3,7.98,D;49.3,7.98,P;40.3,9.6,D;40.3,9.6,P;38.2,13.5,D;35.75,15.65,D;38.3,11.6,D;38.3,11.6,P;40.5,8.5,D;45,7,D;49.3,5.72,X;-48,2,D;-48,6,D;-49,9,D;-54,9,D;-54,3,D;-56,0,D;-51.5,0,X;121.5,0,D;121.5,2.5,D;123.5,5,D;124,8.3,D;125.7,8.2,Y;131,4.2,D;133,3.75,D;133,3.75,P;133,3.75,P;133,3.75,P;133,4.2,D;138,3.7,D;138,1,D;138,-3,D;127,-4.8,D;125.1,-4.6,D;125.1,-4.6,P;125.1,-4.6,P;125.1,-4.6,P;127,-3.2,D;123,-3,D;121.5,0,D;121.5,2.5,D;123,5,D;121.5,2.5,D;121.5,0,D;123,-3,D;127,-3.2,D;130,-1;141,-1.5;143.1,-1.57,X;232.5,3.25;234.25,3.25,X;312.5,1.7;314.7,1.7,X";
/// P6: EP1L01 cart room -> EP1\L02 (needs GAME_WARP=125.1,0.2,-5.2:1750): X at the cart's push
/// sphere (south side) pushes it 3 loops, then doors 0x30 -> 0x32 -> 0x34 (X; 0x34 loads EP1\L02)
pub(crate) const L01CART_ROUTE: &str = "-153,-2;-146,-1.5;125.1,-4.6;125.1,-4.6,P;125.1,-4.6,P;125.1,-4.6,P;130,-1;141,-1.5;143.1,-1.57,X;232.5,3.25;234.25,3.25,X;312.5,1.7;314.7,1.7,X";
/// P8: EP1L02 (see ENGINE_PORT P8)
// WP-P9/P12: first room (no book: power 0) -> doors 0x14, 0x16, 0x1e -> cupboard 0x2a00011c (X: launches key
// 0x2a0000ab = GB2+0xc 0x40000) -> door 0x19 back -> door 0x18 (lock 0x40000) -> exit 0x1c (EP1L03A, f~5960)
// P32 R42: clip-only `!288,12.8;!283,12.8` on the way back west: under GAME_LOGICCLIP=1 the team reaches the snacks
// (GB2+0x18 0x100/0x200) east of the 209.3,18.26 door at courage 1.0 and Coll_BaseFUNC_CheckEvents refuses them
// (C: `1.0 <= courage` -> state 3), so they are picked up after the 290-330 shadow hits (L03A entry courage 0.2 -> 0.5)
pub(crate) const L02_ROUTE: &str = "33.69,-6.84;37.31,-8.19;38,-9;38,-12,J;38,-14;37,-17.5;28,-17.8;23,-17.5;13,-17.5;8,-15;7.5,-8;6,-7.8,X;112,-5;108,-4.2;108,-3.2,X;207,-12;207,18.26;209.3,18.26,X;290,12;330,11;336.5,10.9,X;336,11.3;290,11;!288,12.8;!283,12.8;282,10.6;281.1,10.6,X;207,10;207,7.26;209,7.26,X;420,-7.75;439,-3;439,-0.6,X";

/// P8: the level's book (code tomedoom; EP1L03A 0x2a0000ee)
pub(crate) fn tome_id(g: &Game) -> u32 {
    g.e.rt.objects.iter().flatten().find(|o| o.inst.code.is_some_and(|c| g.e.rt.codes[c].def.name == "tomedoom")).map_or(L03A_TOME, |o| o.id)
}

/// P8: the level's book targets for the 'B' route action: monster instances (ghost / shadows codes;
/// override GAME_ROUTE_MONSTERS="hex,..") that are not captured (state 0xb)
pub(crate) fn monsters(g: &mut Game) -> Vec<u32> {
    let ids: Vec<u32> = if let Ok(v) = std::env::var("GAME_ROUTE_MONSTERS") {
        v.split(',').filter_map(|s| u32::from_str_radix(s.trim().trim_start_matches("0x"), 16).ok()).collect()
    } else {
        g.e.rt.objects.iter().flatten().filter(|o| o.inst.code.is_some_and(|c| { let n = g.e.rt.codes[c].def.name; n == "ghost" || n == "shadows" || n == "poltergeist" || n.ends_with("ghost") && !n.starts_with("scooby") && !n.starts_with("shaggy") })).map(|o| o.id).collect()
    };
    ids.into_iter().filter(|&u| GetCurrentStateID(&mut g.e, u) != 0xb).collect()
}

/// --route bot: steer to the current waypoint (camera-relative stick); None when the route is done.
pub(crate) fn route_pad(g: &mut Game, lead: u32, cam: Option<DTMatrix>) -> Option<PadState> {
    let tome = tome_id(g);
    let mut p = idle_pad();
    let steps = lvl_steps(g);
    let a = pos_of(g, lead)?;
    let c = cam?;
    // P27 R8: the stick below is aimed with `c` (last frame's camera); the physics converts it back with the
    // same matrix (EngineRuntime::stick_cam) so the autopilot's world-space steering is exact
    g.rt.stick_cam = Some(c);
    let playing = g.rt.particles.lock().unwrap().cutscene.as_ref().is_some_and(|c| c.flags & 1 != 0);
    if std::env::var_os("GAME_DEBUG").is_some() && steps % 30 == 0 {
        { let b2 = gb(g, 2); let b0 = gb(g, 0); let b14 = if b0 == 0 { 0 } else { g.e.mem.r32(b0 + 0x14) }; let b34 = if b0 == 0 { 0 } else { g.e.mem.r32(b0 + 0x34) }; eprintln!("game: route f{steps} gb0.14 {b14:#x} .34 {b34:#x} lead {lead:#x} {a:?} other {:?} gb2 {:#x} {:#x}", pos_of(g, g.e.mem.r32(b0 + 0xc)), g.e.mem.r32(b2 + 8), g.e.mem.r32(b2 + 0xc)); }
        // WP-P9: GAME_WATCH="hex,.." prints state + position of the listed instances
        if let Ok(v) = std::env::var("GAME_WATCH") {
            for u in v.split(',').filter_map(|s| u32::from_str_radix(s.trim().trim_start_matches("0x"), 16).ok()) {
                eprintln!("game: watch f{steps} {u:#x} state {:#x} {:?}", GetCurrentStateID(&mut g.e, u), pos_of(g, u));
                // WP-P21 R29: GAME_WATCHL=n also prints the first n local-data words
                if let Some(n) = std::env::var("GAME_WATCHL").ok().and_then(|v| v.parse::<u32>().ok()) {
                    let l = g.e.get_game_object(u, 0).map_or(0, |h| g.e.rt.obj(h).inst.local);
                    if l != 0 { let (fl, sl, inl) = g.e.get_game_object(u, 0).map_or((0, 0.0, false), |h| (g.e.rt.obj(h).inst.flags, g.e.rt.obj(h).inst.sleep, g.e.rt.logic_list.contains(&h))); eprintln!("game: watchl {u:#x} flags {fl:#x} sleep {sl} listed {inl} {:x?}", (0..n).map(|k| g.e.mem.r32(l + 4 * k)).collect::<Vec<_>>()); }
                }
                // GAME_WATCHSND=hexid: is sound event `id` playing on the watched instance
                if let Some(id) = std::env::var("GAME_WATCHSND").ok().and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok()) {
                    let pl = scooby_recomp::engine::runtime::J2(&g.rt.particles).sound(|s| s.ObjIsSoundPlaying(u, id));
                    eprintln!("game: watchsnd {u:#x} {id:#x} {pl:?}");
                }
            }
        }
        if steps == std::env::var("GAME_PHYSDUMP").ok().and_then(|v| v.parse().ok()).unwrap_or(1200) {
            let s = scooby_recomp::engine::runtime::J2(&g.rt.particles).physic(|m, _| {
                m.by_owner.iter().filter_map(|(&u, &id)| m.Physic(id).map(|p| (u, p))).filter(|(_, p)| (p.model.bsphere_world[0] - a[0]).powi(2) + (p.model.bsphere_world[2] - a[2]).powi(2) < 100.0).map(|(u, p)| format!("{u:#x}: flags {:#x} ctx {:#x} state {:#x} prims {} bs {:?} r {} {:?}", p.flags, p.context, p.state, p.model.prims.len(), p.model.bsphere_world, p.model.bsphere_radius, if u == lead || u == 0x2a00_0052 || std::env::var("GAME_PHYSDUMP_UID").ok().and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok()) == Some(u) { format!("{:?}", p.model.prims) } else { String::new() })).collect::<Vec<_>>()
            });
            eprintln!("game: physic {s:#?}");
            { let p = g.rt.particles.lock().unwrap(); eprintln!("game: world frame 52 {:?} 51 {:?}", p.world.frames.get(&0x2a00_0052), p.world.frames.get(&0x2a00_0051)); }
        }
    }
    // 'B': chase the nearest ghost (they flee the book)
    // WP-P14 'G' = 'B' but the target is the uncaptured monster nearest to the waypoint (x,z), within 25 m
    // (B picks the one nearest to the leader, which can be in another room)
    let (rx, rz, rmax) = match g.route.get(g.route_st.0) {
        Some(&(x, z, 'G')) => (x, z, 25.0f32 * 25.0),
        _ => (a[0], a[2], f32::MAX),
    };
    // WP-P14: a 'B'/'G' waypoint is also done once a monster was captured since the waypoint began
    // (L03B: the tome goes 3 -> 5 on a successful capture, state 4 is never seen)
    let nm = monsters(g).len();
    if g.route_nm.0 != g.route_st.0 {
        g.route_nm = (g.route_st.0, nm);
    }
    let captured = nm < g.route_nm.1;
    let ghost = {
        monsters(g)
            .iter()
            .filter_map(|&u| pos_of(g, u))
            .filter(|p| (p[0] - rx).powi(2) + (p[2] - rz).powi(2) < rmax)
            .min_by(|p, q| ((p[0] - rx).powi(2) + (p[2] - rz).powi(2)).total_cmp(&((q[0] - rx).powi(2) + (q[2] - rz).powi(2))))
            .map(|q| (q[0], q[2]))
    };
    // J19: book state / power trace
    {
        static LAST: std::sync::Mutex<(u32, u32, u32)> = std::sync::Mutex::new((u32::MAX, u32::MAX, 0));
        let l = g.e.get_game_object(tome, 0).map_or(0, |h| g.e.rt.obj(h).inst.local);
        let st = GetCurrentStateID(&mut g.e, tome);
        let sub = if l == 0 { 0 } else { g.e.mem.r32(l + 0x58) };
        let mut last = LAST.lock().unwrap();
        let b1 = gb(g, 1);
        let pw = if b1 == 0 { 0.0 } else { f32::from_bits(g.e.mem.r32(b1 + 4)) };
        if *last != (st, sub, pw.to_bits()) {
            *last = (st, sub, pw.to_bits());
            eprintln!("game: tome f{steps} state {st} sub {sub:#x} power {pw}");
        }
    }
    // WP-P14 'Z' (FAKE, harness teleport): put the leader at (x, y, z) through APIgameobj::SetTranslation (as
    // GAME_WARP) and go on. Used where the headless port blocks a real move (EP1L03B rotating door 0x7f).
    if let Some(&(x, z, 'Z')) = g.route.get(g.route_st.0) {
        let w = g.e.mem.alloca(0x10);
        for (k, c) in [x, a[1] + 0.2, z].iter().enumerate() {
            g.e.mem.w32(w + 4 * k as u32, c.to_bits());
        }
        scooby_recomp::engine::APIgameobj::SetTranslation(&mut g.e, lead, w);
        // R43: warp the follower too (a follower left behind, e.g. on the EP2L01A siege tower, breaks captures)
        let other = { let b0 = gb(g, 0); if b0 == 0 { 0 } else { g.e.mem.r32(b0 + 0xc) } };
        if other != 0 && other != lead {
            g.e.mem.w32(w, (x - 1.0).to_bits());
            scooby_recomp::engine::APIgameobj::SetTranslation(&mut g.e, other, w);
        }
        eprintln!("game: route FAKE warp leader {lead:#x} to ({x},{z}) at frame {steps}");
    }
    // WP-P14 'K' (FAKE progression bits): "mask,0,K" ORs the decimal mask into GB2+0xc (door lock word)
    if let Some(&(m, _, 'K')) = g.route.get(g.route_st.0) {
        let b = gb(g, 2) + 0xc;
        let v = g.e.mem.r32(b) | m as u32;
        g.e.mem.w32(b, v);
        eprintln!("game: route FAKE GB2+0xc |= {:#x} -> {v:#x} at frame {steps}", m as u32);
    }
    // WP-P21 R28 'Q' (FAKE episode-start carry): "mask,off,Q" ORs the decimal mask into GB2+off (EP3/L01
    // `31,0,Q` = TITLE EP3 select GB2+0 0x1f, until a real EP2-end carry exists)
    if let Some(&(m, o, 'Q')) = g.route.get(g.route_st.0) {
        let b = gb(g, 2) + o as u32;
        let v = g.e.mem.r32(b) | m as u32;
        g.e.mem.w32(b, v);
        eprintln!("game: route FAKE GB2+{:#x} |= {:#x} -> {v:#x} at frame {steps}", o as u32, m as u32);
    }
    // WP-P20 'F': "id,power,F" chase instance 0x2a000000+id (EP1L04 fakeghost 0x33: surprised within 1 m it
    // drops wisps, FakeGhostFUNC_DropWisp) until the tome power reaches `power`
    // P20 R172 'A': "uid,dist,A" = walk under monster 0x2a000000+uid (live position) while it idles (state 0xf);
    // done within `dist` m (2D); while it is not idle the bot stands still (state-based wait, as the step-script
    // `until`). The next 'G' then opens the book with the monster in front and in range (EP1/L03B GAME_EMCHILD:
    // opening at 5 m under a ghost hovering 4 m up = no target in range, the ghost flees)
    let atgt = match g.route.get(g.route_st.0) {
        Some(&(id, _, 'A')) => {
            let u = 0x2a00_0000 + id as u32;
            pos_of(g, u).map(|q| (q[0], q[2], GetCurrentStateID(&mut g.e, u) == 0xf))
        }
        _ => None,
    };
    let (ftgt, fpow) = match g.route.get(g.route_st.0) {
        Some(&(id, _, 'F')) => {
            let b1 = gb(g, 1);
            (pos_of(g, 0x2a00_0000 + id as u32), if b1 == 0 { 0.0 } else { f32::from_bits(g.e.mem.r32(b1 + 4)) })
        }
        _ => (None, 0.0),
    };
    // route state: (index, last pos, best dist, frame of progress, cut-scene seen)
    // (P20 R136: GAME_FLOG also lists the monsters within 8 m of the leader: id@distance/state)
    let flog_ms: Vec<String> = if steps % 60 == 0 && std::env::var_os("GAME_FLOG").is_some() {
        let near: Vec<(u32, f32)> = monsters(g).into_iter().filter_map(|u| pos_of(g, u).map(|p| (u, ((p[0] - a[0]).powi(2) + (p[2] - a[2]).powi(2)).sqrt()))).filter(|&(_, d)| d < 8.0).collect();
        near.into_iter().map(|(u, d)| format!("{:#x}@{d:.1}/{:#x}", u, GetCurrentStateID(&mut g.e, u))).collect()
    } else { Vec::new() };
    let (i, last, best, at, seen) = &mut g.route_st;
    if *at == 0 {
        (*last, *best, *at) = (a, f32::MAX, steps);
    }
    let jumped = (a[0] - last[0]).powi(2) + (a[2] - last[2]).powi(2) > 100.0;
    *last = a;
    let &(x, z, act) = g.route.get(*i)?;
    // P20 R142 'H': "N,0,H" = idle N frames (step-script `f N`), "N,1,H" = hold X N frames (`x N`).
    // 'V': "uid,off,V" = press X (30 on / 40 off) until local+off of 0x2a000000+uid is 0 (step-script `until`)
    if act == 'H' || act == 'V' {
        let done = if act == 'H' {
            steps >= *at + x as u32
        } else {
            let l = g.e.get_game_object(0x2a00_0000 + x as u32, 0).map_or(0, |h| g.e.rt.obj(h).inst.local);
            l != 0 && g.e.mem.r32(l + z as u32) == 0
        };
        if done || act == 'V' && steps > *at + 600 {
            eprintln!("game: route wp {i} ({x},{z},{act}) {} at frame {steps}, leader {a:?}", if done { "reached" } else { "STUCK, skipped" });
            *i += 1;
            (*best, *at, *seen) = (f32::MAX, steps, false);
        } else if act == 'H' && z == 1.0 || act == 'V' && (steps - *at) % 70 < 30 {
            p.buttons = pad::CROSS;
        }
        return Some(p);
    }
    let act = if act == 'G' { 'B' } else { act };
    let (x, z) = if act == 'B' { ghost.unwrap_or((x, z)) } else { (x, z) };
    // WP-P20 R10: 'F' chases only while the target is within 10 m of the anchor (the leader position when
    // the F waypoint began: reachable by construction; the fakeghost also roams into rooms the leader cannot reach) and the leader is not stuck
    // (moved < 0.5 m over 240 frames -> 240 frames back to the anchor); otherwise wait at the anchor
    let (x, z) = match (act, ftgt) {
        ('F', Some(q)) => {
            static FST: std::sync::Mutex<(u32, [f32; 3], u32, usize, (f32, f32))> = std::sync::Mutex::new((0, [0.0; 3], 0, usize::MAX, (0.0, 0.0)));
            let mut f = FST.lock().unwrap();
            if f.3 != *i || steps < f.0 {
                (f.3, f.4) = (*i, (a[0], a[2]));
            }
            let anc = f.4;
            if steps < f.0 || steps >= f.0 + 240 {
                let moved = (a[0] - f.1[0]).powi(2) + (a[2] - f.1[2]).powi(2);
                if steps >= f.0 + 240 && steps < f.0 + 480 && moved < 0.25 && steps >= f.2 {
                    f.2 = steps + 240;
                }
                (f.0, f.1) = (steps, a);
            }
            let near = (q[0] - anc.0).powi(2) + (q[2] - anc.1).powi(2) < 100.0;
            // debug (P22 R12): GAME_FLOG=1 traces the 'F' chase every 60 frames
            if steps % 60 == 0 && std::env::var("GAME_FLOG").is_ok() {
                eprintln!("game: F f{steps} leader {:.1},{:.1} tgt {:.1},{:.1} anchor {:.1},{:.1} near {near} pow {fpow} m {flog_ms:?}", a[0], a[2], q[0], q[2], anc.0, anc.1);
            }
            if near && steps >= f.2 { (q[0], q[2]) } else { anc }
        }
        ('A', _) => atgt.map_or((a[0], a[2]), |q| (q.0, q.1)),
        _ => (x, z),
    };
    let d = ((x - a[0]).powi(2) + (z - a[2]).powi(2)).sqrt();
    *seen |= playing;
    // the bot is not run during a cut-scene: a gap in the calls = a cut-scene played meanwhile
    {
        static LASTCALL: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let lc = LASTCALL.swap(steps, std::sync::atomic::Ordering::Relaxed);
        if lc != 0 && steps > lc + 30 {
            *seen = true;
            *at = steps;
        }
    }
    let done = match act {
        'X' => jumped,
        // WP-P20 R28: a 'J' press that ends in a door teleport (EP2/L01A crawl into door 0x125) is done too
        'J' => jumped || d < 0.6,
        // P7 'Y': X at a hot-spot that moves the team a short way (crawl): done once the leader,
        // after having been within 2.5, is 2.8 away again
        'Y' => *best < 2.5 && d > 2.8,
        'W' => *seen && !playing,
        // 'P': press X once at a hot-spot (a button toggles on every press)
        'P' => d < 1.0 && steps % 20 == 2,
        // P7 'O': press circle once wherever the leader is (switch leader, heroCB_INPUT_Switch_Leader)
        'O' => steps % 20 == 2,
        'B' => captured || GetCurrentStateID(&mut g.e, tome) == 4,
        'Z' | 'K' | 'Q' => true,
        'F' => fpow >= g.route[*i].1,
        'A' => atgt.is_some_and(|q| q.2) && d < g.route[*i].1,
        // 'R' (race food): the food collision is ~1 m wide
        'R' => d < 1.0,
        _ => d < 0.6,
    };
    if d < *best - 0.2 || playing {
        // (a cut-scene freezes the team: not stuck)
        (*best, *at) = (d.min(*best), steps);
    }
    let stuck = steps > *at + match act { 'B' => 1800, 'F' | 'A' => 3000, 'P' => 240, _ => 600 };
    if done || stuck {
        eprintln!("game: route wp {i} ({x},{z},{act}) {} at frame {steps}, leader {a:?}", if done { "reached" } else { "STUCK, skipped" });
        *i += 1;
        (*best, *at, *seen) = (f32::MAX, steps, false);
        return Some(p);
    }
    if act == 'A' && !atgt.is_some_and(|q| q.2) {
        return Some(p);
    }
    // plain waypoints: steer along the collision-map BFS path (walls between waypoints)
    // P20 R142 'N': nav-mesh goto (engine::nav::nav_path, as the step-script `goto`)
    let t = if act == 'N' && d > 1.0 {
        nav_step(g, a, [x, a[1], z], steps)
    } else if (act == ' ' || act == 'R' || act == 'B' || act == 'F' || act == 'A') && d > 1.0 { path_step(g, a, [x, a[1], z], steps).unwrap_or([x, 0.0, z]) } else { [x, 0.0, z] };
    let dir = norm([t[0] - a[0], 0.0, t[2] - a[2]]);
    let fwd = norm([c.at[0], 0.0, c.at[2]]);
    let right = norm(cross([0.0, 1.0, 0.0], fwd));
    if d > 0.3 {
        p.lx = stick(-(dir[0] * right[0] + dir[2] * right[2]));
        p.ly = stick(-(dir[0] * fwd[0] + dir[2] * fwd[2]));
    }
    // WP-P21 R31 'R': plain waypoint + X pulses (EP3/L01 food race: X = burp, heroCB_INPUT_Burp, restores speed)
    if ((act == 'X' || act == 'Y') && d < 2.5 || act == 'P' && d < 1.0 || act == 'J' || act == 'R') && steps % 20 < 2 {
        p.buttons = pad::CROSS;
    }
    // 'T' / 'C' / 'S': hold triangle / circle / square while walking
    match act {
        'T' => p.buttons = pad::TRIANGLE,
        'C' => p.buttons = pad::CIRCLE,
        'O' if steps % 20 < 2 => p.buttons = pad::CIRCLE,
        'S' => p.buttons = pad::SQUARE,
        // 'B': book capture: hold square towards (x,z); while the tome is in capture mode
        // (TomeDoom local +0x58 == 0x53) mash the requested button (local +0x1e8: 2 X, 4 O, 8 T)
        'B' => {
            // open the book only when a ghost is close (an open book makes the ghosts flee)
            let near = monsters(g)
                .iter()
                .filter_map(|&u| pos_of(g, u))
                .map(|q| ((q[0] - a[0]).powi(2) + (q[2] - a[2]).powi(2)).sqrt())
                .fold(f32::MAX, f32::min);
            let l = g.e.get_game_object(tome, 0).map_or(0, |h| g.e.rt.obj(h).inst.local);
            // WP-P16: with the book closed (state 1) pulse square: holding it through a give-up
            // (book back to state 1) never re-opens it (the press is edge-triggered)
            let closed = GetCurrentStateID(&mut g.e, tome) == 1;
            // WP-P18: TomeDoomST_OPEN sub 0x54 = open, no monster within 5.7 m in front (ScanForMonster); the
            // monster can flee out of range and the hero cannot walk with the book open (it stays open ~30 s):
            // after 2 s pulse square (heroCB_INPUT_Tome toggles) to close it, walk closer, re-open
            let scanning = GetCurrentStateID(&mut g.e, tome) == 3 && l != 0 && g.e.mem.r32(l + 0x58) == 0x54;
            g.route_scan = if !scanning { 0 } else if g.route_scan == 0 { steps } else { g.route_scan };
            // WP-P20: sub 0x53 (capture) stays set after the capture with the book back in state 1: capture
            // mode only while the tome is open (state 3), else the bot froze the stick and held square
            let capturing = l != 0 && g.e.mem.r32(l + 0x58) == 0x53 && GetCurrentStateID(&mut g.e, tome) == 3;
            if scanning && steps > g.route_scan + 120 {
                p.buttons = if steps % 20 < 10 { pad::SQUARE } else { 0 };
            } else if (near < 5.0 && (!closed || steps % 20 < 10)) || capturing {
                p.buttons = pad::SQUARE;
            }
            let _ = 0;
            let l = g.e.get_game_object(tome, 0).map_or(0, |h| g.e.rt.obj(h).inst.local);
            if std::env::var_os("GAME_DEBUG").is_some() && steps % 30 == 0 && l != 0 {
                eprintln!("game: tome near {near} f{steps} state {} sub {:#x} btn {:#x} life {} power {} target {:#x} ghosts {:?}", GetCurrentStateID(&mut g.e, tome), g.e.mem.r32(l + 0x58), g.e.mem.r32(l + 0x1e8), f32::from_bits(g.e.mem.r32(l + 0x70)), f32::from_bits(g.e.mem.r32(gb(g, 1) + 4)), g.e.mem.r32(l + 0x60), [0x2a00_0029u32, 0x2a00_002c].map(|u| { let gl = g.e.get_game_object(u, 0).map_or(0, |h| g.e.rt.obj(h).inst.local); (GetCurrentStateID(&mut g.e, u), pos_of(g, u), if gl == 0 { [0.0; 6] } else { [0x17c, 0x180, 0x184].map(|o| f32::from_bits(g.e.mem.r32(gl + o))).into_iter().chain([0x178, 0x174, 0x188].map(|o| g.e.mem.r32(gl + o) as f32)).collect::<Vec<_>>().try_into().unwrap() }) }));
            }
            if capturing {
                // GAME_MASH=none (no press) / wrong (always a wrong button): the failure paths
                let mode = std::env::var("GAME_MASH").unwrap_or_default();
                if steps % 4 < 2 && mode != "none" {
                    let want = g.e.mem.r32(l + 0x1e8);
                    let want = if mode == "wrong" { if want == 2 { 4 } else { 2 } } else { want };
                    p.buttons |= match want {
                        2 => pad::CROSS,
                        4 => pad::CIRCLE,
                        8 => pad::TRIANGLE,
                        _ => 0,
                    };
                }
                p.lx = 0x80;
                p.ly = 0x80;
            }
        }
        _ => {}
    }
    Some(p)
}

/// --autoplay harness: grid BFS (0.5 m) over the stage collision map (APIphysic ray tests) from
/// the leader to `goal`; returns the next path point to steer to. Recomputed every 120 frames.
/// P20 R142: next nav_path point >= 1 m ahead of the nearest one (replanned every 240 frames, on a new goal or
/// when the leader moved < 0.5 m in 90 frames), as the P17 step-script `goto`
pub(crate) fn nav_step(g: &mut Game, a: [f32; 3], goal: [f32; 3], steps: u32) -> [f32; 3] {
    static NAV: std::sync::Mutex<(u32, [f32; 3], Vec<[f32; 3]>, u32, [f32; 3])> = std::sync::Mutex::new((0, [0.0; 3], Vec::new(), 0, [0.0; 3]));
    let d2 = |p: [f32; 3], q: [f32; 3]| (p[0] - q[0]).powi(2) + (p[2] - q[2]).powi(2);
    let mut n = NAV.lock().unwrap();
    let mut replan = steps >= n.0 + 240 || steps < n.0 || d2(n.1, goal) > 0.01 || n.2.is_empty();
    if steps >= n.3 + 90 || steps < n.3 {
        replan |= d2(n.4, a) < 0.25;
        (n.3, n.4) = (steps, a);
    }
    if replan {
        if g.path_scr == 0 {
            g.path_scr = g.e.mem.malloc(0x80);
        }
        let j2 = scooby_recomp::engine::runtime::J2(&g.rt.particles);
        n.2 = scooby_recomp::engine::nav::nav_path(&mut g.e.mem, &j2, g.path_scr, a, goal, 15.0);
        (n.0, n.1) = (steps, goal);
    }
    let k = (0..n.2.len()).min_by(|&u, &v| d2(n.2[u], a).total_cmp(&d2(n.2[v], a)));
    k.and_then(|k| n.2[k..].iter().find(|&&q| d2(q, a) > 1.0).copied()).unwrap_or(goal)
}

pub(crate) fn path_step(g: &mut Game, a: [f32; 3], goal: [f32; 3], steps: u32) -> Option<[f32; 3]> {
    static PATH: std::sync::Mutex<(u32, [f32; 3], Vec<[f32; 3]>)> = std::sync::Mutex::new((0, [0.0; 3], Vec::new()));
    let d2 = |p: [f32; 3], q: [f32; 3]| (p[0] - q[0]).powi(2) + (p[2] - q[2]).powi(2);
    let mut pg = PATH.lock().unwrap();
    if steps >= pg.0 + 120 || steps < pg.0 || d2(pg.1, goal) > 1.0 {
        if g.path_scr == 0 {
            g.path_scr = g.e.mem.malloc(0x80);
        }
        let scr = g.path_scr;
        let j2 = scooby_recomp::engine::runtime::J2(&g.rt.particles);
        let mem = &mut g.e.mem;
        let mut hit = |o: [f32; 3], dv: [f32; 3]| {
            let w = [o[0], o[1], o[2], dv[0], dv[1], dv[2]].map(f32::to_bits);
            for (i, v) in w.iter().chain(&[0, 0, 3, 0, 0]).enumerate() {
                mem.w32(scr + 4 * i as u32, *v);
            }
            j2.ray_intersect(mem, scr, scr + 0x30) != 0
        };
        const S: f32 = 0.5;
        const N: i32 = 120; // +-60 m
        let y = a[1] + 0.6;
        let cell = |i: i32, j: i32| [a[0] + (i - N / 2) as f32 * S, y, a[2] + (j - N / 2) as f32 * S];
        let gi = (((goal[0] - a[0]) / S).round() as i32 + N / 2).clamp(0, N - 1);
        let gj = (((goal[2] - a[2]) / S).round() as i32 + N / 2).clamp(0, N - 1);
        let mut prev = vec![-2i32; (N * N) as usize];
        let mut q = std::collections::VecDeque::new();
        let s0 = N / 2 * N + N / 2;
        prev[s0 as usize] = -1;
        q.push_back(s0);
        let mut found = None;
        let mut best = (f32::MAX, s0);
        while let Some(c) = q.pop_front() {
            let (i, j) = (c / N, c % N);
            let p = cell(i, j);
            if d2(p, goal) < best.0 {
                best = (d2(p, goal), c);
            }
            if i == gi && j == gj {
                found = Some(c);
                break;
            }
            for (di, dj) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let (ni, nj) = (i + di, j + dj);
                if ni < 0 || nj < 0 || ni >= N || nj >= N || prev[(ni * N + nj) as usize] != -2 {
                    continue;
                }
                let np = cell(ni, nj);
                // blocked sideways (with a body-width margin) or no floor below
                let dv = [(np[0] - p[0]) * 1.8, 0.0, (np[2] - p[2]) * 1.8];
                if hit(p, dv) || !hit(np, [0.0, -1.6, 0.0]) {
                    prev[(ni * N + nj) as usize] = -3;
                    continue;
                }
                prev[(ni * N + nj) as usize] = c;
                q.push_back(ni * N + nj);
            }
        }
        let mut c = found.unwrap_or(best.1);
        let mut path = Vec::new();
        while c >= 0 {
            path.push(cell(c / N, c % N));
            c = prev[c as usize];
        }
        path.reverse();
        *pg = (steps, goal, path);
    }
    // next point >= 1 m ahead of the nearest path point
    let k = (0..pg.2.len()).min_by(|&x, &y| d2(pg.2[x], a).total_cmp(&d2(pg.2[y], a)))?;
    pg.2[k..].iter().find(|&&p| d2(p, a) > 1.0).copied().or(Some(goal))
}

/// debug: GAME_MAP="x0,z0,x1,z1" prints a floor-height map (0.5 m cells, down rays from y=12):
/// '.' no floor, digit = floor height in m (rounded), '|'/'-' wall (x/z ray) at body height above the floor.
pub(crate) fn floor_map(g: &mut Game, v: &str) {
    let n: Vec<f32> = v.split(',').filter_map(|s| s.parse().ok()).collect();
    let [x0, z0, x1, z1] = n[..4] else { return };
    for (u, m) in g.rt.particles.lock().unwrap().world.frames.iter() {
        if (x0..=x1).contains(&m.pos[0]) && (z0..=z1).contains(&m.pos[2]) {
            eprintln!("game: map obj {u:#x} at {:?}", m.pos);
        }
    }
    let scr = g.e.mem.malloc(0x80);
    let j2 = scooby_recomp::engine::runtime::J2(&g.rt.particles);
    let mem = &mut g.e.mem;
    let mut ray = |o: [f32; 3], dv: [f32; 3]| -> Option<f32> {
        let w = [o[0], o[1], o[2], dv[0], dv[1], dv[2]].map(f32::to_bits);
        for (i, v) in w.iter().chain(&map_mask()).enumerate() {
            mem.w32(scr + 4 * i as u32, *v);
        }
        (j2.ray_intersect(mem, scr, scr + 0x30) != 0).then(|| f32::from_bits(mem.r32(scr + 0x34)))
    };
    let mut z = z0;
    while z <= z1 {
        let mut line = format!("{z:7.1} ");
        let mut x = x0;
        while x <= x1 {
            line.push(match ray([x, 12.0, z], [0.0, -14.0, 0.0]) {
                None => '.',
                Some(y) if ray([x - 0.3, y + map_h(), z], [0.6, 0.0, 0.0]).is_some() => '|',
                Some(y) if ray([x, y + map_h(), z - 0.3], [0.0, 0.0, 0.6]).is_some() => '-',
                Some(y) if ray([x + 0.3, y + map_h(), z], [-0.6, 0.0, 0.0]).is_some() => '!',
                Some(y) if ray([x, y + map_h(), z + 0.3], [0.0, 0.0, -0.6]).is_some() => '=',
                Some(y) => char::from_digit(y.round().clamp(0.0, 9.0) as u32, 10).unwrap(),
            });
            x += 0.5;
        }
        eprintln!("game: map {line}");
        z += 0.5;
    }
}

/// debug: GAME_SHOT_AT="name:frame,..." takes extra screenshots at the given runtime frames
/// debug (WP-P1): GAME_PADSCRIPT="down@400,cross@460,start@900:20" holds the named pad button
/// (cross circle square triangle start select up down left right l1 r1 l2 r2) from frame for N frames (default 6).
pub(crate) fn padscript(f: u32, mut p: PadState) -> PadState {
    let Ok(v) = std::env::var("GAME_PADSCRIPT") else { return p };
    for it in v.split(',') {
        let Some((name, at)) = it.trim().split_once('@') else { continue };
        let (at, dur) = at.split_once(':').map(|(a, d)| (a, d.parse().unwrap_or(6))).unwrap_or((at, 6));
        let Ok(at) = at.parse::<u32>() else { continue };
        let bit = match name {
            "cross" => pad::CROSS, "circle" => pad::CIRCLE, "square" => pad::SQUARE, "triangle" => pad::TRIANGLE,
            "start" => pad::START, "select" => pad::SELECT, "up" => pad::UP, "down" => pad::DOWN,
            "left" => pad::LEFT, "right" => pad::RIGHT, "l1" => pad::L1, "r1" => pad::R1, "l2" => pad::L2, "r2" => pad::R2,
            _ => 0,
        };
        if f >= at && f < at + dur {
            p.buttons |= bit;
            // P24: lup/ldown/lleft/lright = left stick full deflection (menu navigation by stick)
            match name {
                "lup" => p.ly = 0,
                "ldown" => p.ly = 0xff,
                "lleft" => p.lx = 0,
                "lright" => p.lx = 0xff,
                _ => {}
            }
        }
    }
    p
}

pub(crate) fn shot_at(steps: u32, done: &std::collections::HashSet<&'static str>) -> Option<&'static str> {
    let v = std::env::var("GAME_SHOT_AT").ok()?;
    for it in v.split(',') {
        let (n, f) = it.split_once(':')?;
        if f.parse::<u32>().ok()? <= steps && !done.contains(n) {
            return Some(Box::leak(n.to_string().into_boxed_str()));
        }
    }
    None
}

/// debug: GAME_POSEDUMP="a-b" dumps poses / node frames for runtime frames a..=b
pub(crate) fn posedump(steps: u32) -> bool {
    let Ok(v) = std::env::var("GAME_POSEDUMP") else { return false };
    let (a, b) = v.split_once('-').unwrap_or((&v, &v));
    a.parse::<u32>().is_ok_and(|a| a <= steps) && b.parse::<u32>().is_ok_and(|b| steps <= b)
}

/// debug: GAME_MAP_MASK="om1,om2,m1,m2" ray masks for GAME_MAP (default 0,0,3,0)
pub(crate) fn map_mask() -> [u32; 5] {
    let v: Vec<u32> = std::env::var("GAME_MAP_MASK").unwrap_or_default().split(',').filter_map(|s| u32::from_str_radix(s.trim_start_matches("0x"), 16).ok()).collect();
    if v.len() == 4 { [v[0], v[1], v[2], v[3], 0] } else { [0, 0, 3, 0, 0] }
}

/// debug: GAME_MAP_H = wall-test height above the floor for GAME_MAP (default 0.8)
pub(crate) fn map_h() -> f32 {
    std::env::var("GAME_MAP_H").ok().and_then(|v| v.parse().ok()).unwrap_or(0.8)
}


/// debug (WP-P4): GAME_PROBE="x0,z0,x1,z1" prints the collision floor height (ray down from y+20)
/// on a 1 m grid: rows = z, columns = x, one char per cell ('.' none, digit = height/1 m, '+' > 9).
pub(crate) fn probe_heights(g: &mut Game, v: &str) {
    let n: Vec<f32> = v.split(',').filter_map(|x| x.trim().parse().ok()).collect();
    let (x0, z0, x1, z1) = match n[..] { [a, b, c, d, ..] => (a, b, c, d), _ => return };
    // optional 5th/6th values: grid step (default 1 m) and ray start height (default 20)
    let (step, top) = (n.get(4).copied().unwrap_or(1.0), n.get(5).copied().unwrap_or(20.0));
    // optional 7th value: horizontal ray length along +z from (x, top, z) (wall probe: prints hit dz)
    let horiz = n.get(6).copied();
    let scr = g.e.mem.malloc(0x80);
    let j2 = scooby_recomp::engine::runtime::J2(&g.rt.particles);
    let mem = &mut g.e.mem;
    let mut first = true;
    let mut z = z0;
    while z <= z1 {
        let mut row = String::new();
        let mut x = x0;
        while x <= x1 {
            let w = if let Some(l) = horiz { [x, top, z, 0.0, 0.0, l] } else { [x, top, z, 0.0, -40.0, 0.0] }.map(f32::to_bits);
            for (i, v) in w.iter().chain(&[0, 0, 3, 0, 0]).enumerate() {
                mem.w32(scr + 4 * i as u32, *v);
            }
            if j2.ray_intersect(mem, scr, scr + 0x30) != 0 {
                if first {
                    first = false;
                    eprintln!("probe out {:?}", (0..8).map(|i| f32::from_bits(mem.r32(scr + 0x30 + 4 * i))).collect::<Vec<_>>());
                }
                let y = if horiz.is_some() { f32::from_bits(mem.r32(scr + 0x38)) - z } else { f32::from_bits(mem.r32(scr + 0x34)) };
                row.push(if y > 9.5 { '+' } else if y < -0.5 { '-' } else { char::from(b'0' + y.round() as u8) });
            } else {
                row.push('.');
            }
            x += step;
        }
        eprintln!("probe z {z:6.1} {row}");
        z += step;
    }
}

/// WP-P20 R36 debug: GAME_LEDGES=x0,z0,x1,z1 lists the collision-map polygons with material word +4 bit
/// 0x8000000 (the ledge mask EFDMEdgeDetect tests against the hero edge prim, tag 0x66) inside the box:
/// edge mask (prim short +4), normal and the vertex bounds.
/// WP-P20 R37: GAME_POLYS=x0,z0,x1,z1 = the same dump for every polygon (all material words).
pub(crate) fn ledges_dump(g: &mut Game, v: &str, ledges: bool) {
    use scooby_recomp::engine::physic::collision_map::EFGetPrimitivesInSphereData;
    use scooby_recomp::engine::physic::objcoll_check::EnvPrim;
    let n: Vec<f32> = v.split(',').filter_map(|x| x.trim().parse().ok()).collect();
    let &[x0, z0, x1, z1] = &n[..] else { return };
    let (cx, cz) = ((x0 + x1) / 2.0, (z0 + z1) / 2.0);
    let r = ((x1 - x0).powi(2) + (z1 - z0).powi(2)).sqrt() / 2.0 + 50.0;
    let out = scooby_recomp::engine::runtime::J2(&g.rt.particles).physic(|m, _| {
        let mut d = EFGetPrimitivesInSphereData { center: [cx, 0.0, cz], radius: r, mask1: 0xffff_ffff, mask2: 0xffff_ffff, out: Vec::new(), capacity: 1_000_000 };
        m.query_stamp = m.query_stamp.wrapping_add(1);
        let st = m.query_stamp;
        let mut v = Vec::new();
        for (mi, map) in m.maps.iter_mut().enumerate() {
            d.out.clear();
            map.GetPrimitivesInSphere(&mut d, st);
            for &p in &d.out {
                let e = EnvPrim::from_map(map, p);
                if (ledges && e.mat[1] & 0x800_0000 == 0) || e.verts.is_empty() {
                    continue;
                }
                let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
                for q in &e.verts {
                    for k in 0..3 {
                        lo[k] = lo[k].min(q[k]);
                        hi[k] = hi[k].max(q[k]);
                    }
                }
                if hi[0] < x0 || lo[0] > x1 || hi[2] < z0 || lo[2] > z1 {
                    continue;
                }
                v.push(format!("game: map{mi} {} x {:.1}..{:.1} y {:.1}..{:.1} z {:.1}..{:.1} edgemask {:#x} n [{:.2},{:.2},{:.2}] mat {:x?}", if ledges { "ledge" } else { "poly" }, lo[0], hi[0], lo[1], hi[1], lo[2], hi[2], e.w4, e.normal[0], e.normal[1], e.normal[2], e.mat));
            }
        }
        v
    });
    for l in &out {
        eprintln!("{l}");
    }
    eprintln!("game: GAME_LEDGES {} polys in {x0},{z0}..{x1},{z1}", out.len());
}

/// WP-P20 R29 debug: GAME_FLOOD=x0,z0,x1,z1,step,file dumps the walkable surface layers of every grid cell
/// (down rays from y 30, re-cast below each hit; up to 4 layers) with wall flags towards +x / +z (horizontal
/// rays 0.4 m above the surface, length = step) as lines "x z y wx wz [y wx wz ..]" for tools/p20_flood.py.
pub(crate) fn flood_dump(g: &mut Game, v: &str) {
    let it: Vec<&str> = v.split(',').collect();
    let n: Vec<f32> = it.iter().take(5).filter_map(|x| x.trim().parse().ok()).collect();
    let (Some(file), &[x0, z0, x1, z1, step]) = (it.get(5), &n[..]) else { return };
    let scr = g.e.mem.malloc(0x80);
    let j2 = scooby_recomp::engine::runtime::J2(&g.rt.particles);
    let mem = &mut g.e.mem;
    let mut ray = |o: [f32; 3], d: [f32; 3]| -> Option<f32> {
        let w = [o[0], o[1], o[2], d[0], d[1], d[2]].map(f32::to_bits);
        for (i, v) in w.iter().chain(&[0, 0, 3, 0, 0]).enumerate() {
            mem.w32(scr + 4 * i as u32, *v);
        }
        (j2.ray_intersect(mem, scr, scr + 0x30) != 0).then(|| f32::from_bits(mem.r32(scr + 0x34)))
    };
    let mut out = String::new();
    let mut z = z0;
    while z <= z1 {
        let mut x = x0;
        while x <= x1 {
            let mut line = format!("{x} {z}");
            let mut top = 30.0f32;
            for _ in 0..4 {
                let Some(y) = ray([x, top, z], [0.0, -(top + 20.0), 0.0]) else { break };
                let wx = ray([x, y + 0.4, z], [step, 0.0, 0.0]).is_some() as u8;
                let wz = ray([x, y + 0.4, z], [0.0, 0.0, step]).is_some() as u8;
                line += &format!(" {y:.2} {wx} {wz}");
                top = y - 0.3;
                if top < -20.0 {
                    break;
                }
            }
            out += &line;
            out.push(char::from(10u8));
            x += step;
        }
        z += step;
    }
    let _ = std::fs::write(file, out);
    eprintln!("game: GAME_FLOOD written to {file}");
}

/// debug (P32 R79): one line per skinned object (anim_bind): code name, uid, visible frame pos,
/// pose present, connected HAnim ids (none + no pose = bind/T-pose).
pub(crate) fn dump_anims(g: &Game, f: u32) {
    let p = g.rt.particles.lock().unwrap();
    let mut uids: Vec<u32> = p.sub.anim_bind.keys().copied().collect();
    uids.sort();
    for uid in uids {
        let b = &p.sub.anim_bind[&uid];
        let Some(m) = p.sub.anim.get(&uid) else { continue };
        let on: Vec<String> = (0..m.anims.len() as u32).filter_map(|k| m.anims[k as usize].filter(|&n| m.node(n).parent.is_some() && matches!(m.node(n).kind, scooby_recomp::engine::anim::mgr::NodeKind::HAnim(_))).map(|_| format!("{:#x}", m.base + k))).collect();
        let pose = m.GetPose(b.obj3d).is_some();
        // tree shape: live nodes / (type, state, parent?) of every node connected to anything
        let tree: String = if std::env::var_os("GAME_DUMP_ANIM_TREE").is_some() { m.nodes.iter().enumerate().filter_map(|(i, n)| n.as_ref().filter(|n| n.parent.is_some()).map(|n| format!(" n{i}:t{}s{:x}p{}", n.ty(), n.state(), n.parent.unwrap()))).collect() } else { String::new() };
        let o = g.e.rt.objects.iter().flatten().find(|o| o.id == uid);
        let name = o.and_then(|o| o.inst.code).map(|c| g.e.rt.codes[c].def.name.clone()).unwrap_or_default();
        let (st, sl) = o.map_or((u32::MAX, 0.0), |o| (o.inst.state, o.inst.sleep));
        // GAME_DUMP_ANIM_LOC=hex,hex..: + those local-data words (inside the local block)
        let loc: String = std::env::var("GAME_DUMP_ANIM_LOC").ok().into_iter().flat_map(|v| v.split(',').filter_map(|k| u32::from_str_radix(k, 16).ok()).collect::<Vec<_>>()).filter_map(|k| o.filter(|o| o.inst.local != 0 && k + 4 <= o.inst.local_size).map(|o| format!(" +{k:x}={:#x}", g.e.mem.r32(o.inst.local + k)))).collect();
        let pos = p.world.frames.get(&uid).map(|m| m.pos);
        eprintln!("anim f{f} {name} {uid:#x} pos {pos:?} hid {} st {st:#x} sl {sl} pose {pose} play [{}]{loc}{tree}", p.world.hidden.contains(&uid), on.join(","));
    }
}

/// debug (WP-P4): GAME_DUMP_DOORS=frame lists hs_door* instances: id, pos, lock mask +8, bits +0xc,
/// level name +0x18 (local data after FIRSTMOVE), plus GB2 +8/+0xc.
pub(crate) fn dump_doors(g: &Game) {
    let m = &g.e.mem;
    for o in g.e.rt.objects.iter().flatten() {
        let Some(c) = o.inst.code else { continue };
        let name = &g.e.rt.codes[c].def.name;
        if !name.starts_with("hs_") && !name.starts_with("chkpnt") && std::env::var_os("GAME_DUMP_ALL").is_none() {
            continue;
        }
        let l = o.inst.local;
        let lvl = if name.starts_with("hs_door") && l != 0 && o.inst.local_size >= 0x1c && m.r32(l + 0x18) != 0 { m.cstr_at(m.r32(l + 0x18)) } else { String::new() };
        // P32 R78: only within the local block (EP6L04B fireballbig_expl: 16-byte local at the heap top -> +0x10 read panicked)
        let w = |k: u32| if l != 0 && k + 4 <= o.inst.local_size { m.r32(l + k) } else { 0 };
        eprintln!("door {name} {:#x} pos {:?} tgt {:?} +0 {:#x} +4 {:#x} +8 {:#x} +c {:#x} +10 {:#x} lvl {lvl:?}", o.id, pos_of(g, o.id), pos_of(g, w(0)), w(0), w(4), w(8), w(0xc), w(0x10));
    }
    eprintln!("leaders {:?} {:?}", pos_of(g, 0x2a000092), pos_of(g, 0x2a000091));
    let b2 = gb(g, 2);
    if b2 != 0 {
        eprintln!("GB2 +8 {:#x} +c {:#x}", m.r32(b2 + 8), m.r32(b2 + 0xc));
    }
}
