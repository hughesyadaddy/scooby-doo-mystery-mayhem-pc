//! WP-P18: Episode 1 end to end. Runs the game binary (`--route ep1`: the built-in per-level routes
//! chained through the real level loads) from EP1/L01 and asserts every level switch, in order; the
//! game is killed once the expected switches were seen.
//! Ignored (long). `cargo test --release --features game --test all ep1_chain -- --ignored`.
//! EP1_CHAIN_UPTO=<n> asserts only the first n switches (default all).
//! G1 (Wave 1): zero fakes = any `route FAKE` line (harness warp 'Z', lock bits 'K', carry bits 'Q') fails.
//! Segments (the whole episode runs ~14 min headless, longer than one < 5 min GPU-lock hold):
//!   EP1_CHAIN_FROM=EP1/L03B + EP1_CHAIN_CARRY=<file> boots that level with the game buffers a real chained
//!   run carried into it (GAME_CARRY_DUMP of the previous segment) and asserts the switches after it;
//!   EP1_CHAIN_DUMP=<prefix> writes this segment's carries (GAME_CARRY_DUMP) for the next one.
//! The disc: SCOOBY_ISO / GAME_ISO, else the worktree-root hard link (common::ISO). EP1_CHAIN_GAME=<exe> pins game.exe.
#![cfg(feature = "game")]

use std::io::BufRead;

/// WP-P20 R12: + the real EP1 end menus (STATUS cross presses, game.rs menu_cross) into EP2/L01A
const CHAIN: [&str; 10] = ["EP1/L02", "EP1/L03A", "EP1/L03B", "EP1/L04", "LOADER", "STATUS", "SPLASH", "LOADER", "LOADER", "EP2/L01A"];
const LEVELS: [&str; 5] = ["EP1/L01", "EP1/L02", "EP1/L03A", "EP1/L03B", "EP1/L04"];

#[test]
#[ignore]
fn ep1_chain() {
    let Some(iso) = scooby_recomp::engine::gamedata::find_test_iso().or_else(|| std::path::Path::new(crate::common::ISO).exists().then(|| crate::common::ISO.into())) else {
        eprintln!("SKIP ep1_chain: ISO not found (set SCOOBY_ISO)");
        return;
    };
    let from = std::env::var("EP1_CHAIN_FROM").unwrap_or_else(|_| "EP1/L01".into()).to_ascii_uppercase();
    let skip = LEVELS.iter().position(|&l| l == from).unwrap_or_else(|| panic!("EP1_CHAIN_FROM {from}: not an EP1 route level"));
    let chain = &CHAIN[skip..];
    let n = std::env::var("EP1_CHAIN_UPTO").ok().and_then(|v| v.parse().ok()).unwrap_or(chain.len()).min(chain.len());
    // P20 R127: fresh memory card (a save left by an earlier run changes the STATUS save menu: the X-only
    // menu_cross presses then never reach SPLASH)
    let card = std::env::temp_dir().join(format!("scooby_ep1_card_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&card);
    // EP1_CHAIN_GAME=<game.exe>: a pinned build (the shared CARGO_TARGET_DIR's release game.exe is rebuilt by every shard)
    let exe = std::env::var("EP1_CHAIN_GAME").unwrap_or_else(|_| env!("CARGO_BIN_EXE_game").into());
    let mut cmd = std::process::Command::new(&exe);
    cmd.env("GAME_SAVEDIR", &card).env_remove("GAME_CARRY").env_remove("GAME_CARRY_DUMP");
    if skip > 0 {
        let c = std::env::var("EP1_CHAIN_CARRY").expect("EP1_CHAIN_FROM needs EP1_CHAIN_CARRY (the carry dumped by the previous segment)");
        cmd.env("GAME_CARRY", c);
    }
    if let Ok(d) = std::env::var("EP1_CHAIN_DUMP") {
        cmd.env("GAME_CARRY_DUMP", d);
    }
    // EP1_CHAIN_SHOTS=<dir>: headless screenshots of the run (GAME_SHOT_AT=name:frame,.. adds timed ones).
    // GAME_BOOKTGT names no monster: the built-in ghost_captured shot (0x2a000008) would end the run at the L03B
    // capture. Not from EP1/L01: game.rs implies --give-book (a debug book at f10) for EP1/L01 + --shots.
    if let Ok(dir) = std::env::var("EP1_CHAIN_SHOTS") {
        if skip == 0 {
            eprintln!("ep1_chain: EP1_CHAIN_SHOTS ignored from EP1/L01 (--shots there implies the debug --give-book)");
        } else {
            let _ = std::fs::create_dir_all(&dir);
            cmd.arg("--shots").arg(dir);
            if std::env::var_os("GAME_BOOKTGT").is_none() {
                cmd.env("GAME_BOOKTGT", "2a0fffff");
            }
        }
    }
    let mut child = cmd
        .args([from.as_str(), "--headless", "--autoplay", "--route", "ep1", "--frames", "120000", "--iso"])
        .arg(&iso)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("run game");
    let dump = std::env::var_os("EP1_CHAIN_DUMP").is_some();
    let (mut got, mut fakes, mut stuck) = (Vec::new(), Vec::new(), 0);
    for l in std::io::BufReader::new(child.stderr.take().unwrap()).lines().map_while(Result::ok) {
        if got.len() >= n {
            // the last switch's carry is written right after its "level switch" line: keep it for the next segment
            if l.starts_with("game: carried buffers dumped to") {
                eprintln!("{l}");
                break;
            }
            continue;
        }
        if l.contains("route FAKE") {
            eprintln!("{l}");
            fakes.push(l);
        } else if l.contains("STUCK, skipped") {
            eprintln!("{l}");
            stuck += 1;
        } else if let Some(d) = l.strip_prefix("game: level switch -> ") {
            eprintln!("{l}");
            got.push(d.split(' ').next().unwrap().to_string());
            if got.len() >= n && !dump {
                break;
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    eprintln!("ep1_chain from {from}: switches {got:?}, {} fakes, {stuck} skipped (stuck) waypoints", fakes.len());
    assert!(fakes.is_empty(), "ep1 chain used route fakes: {fakes:?}");
    assert!(got.len() >= n && got[..n] == chain[..n], "ep1 chain from {from}: {got:?}, expected {:?}", &chain[..n]);
}
