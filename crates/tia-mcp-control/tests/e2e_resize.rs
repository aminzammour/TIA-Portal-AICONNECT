//! T2 (ADR-0024): the window fits its content at the minimum, default and a large size.
//!
//! Bug report: after a resize some parts kept a fixed width and went past the window (clipped on the
//! right), because one row wider than the window widens the whole scroll area in egui. The test starts
//! the real window in screenshot mode (`--screenshot --size WxH`) on a temporary data dir, with a status
//! file of a server with long texts (project path, targets, config error, folders, log file) and the
//! card details open, for each tab and size. The window writes `<png>.layout.txt` next to the picture:
//! how far the content went past the right edge (`overflow_px`) and the size it got. Expected: the
//! picture is written, the window ends by itself, the size is the one asked, nothing goes past the edge.
#![cfg(windows)]

use std::path::Path;
use std::process::Child;
use std::time::{Duration, Instant};

use serde_json::json;
use tia_mcp_control::paths::Paths;

/// Minimum (as in `ViewportBuilder::with_min_inner_size`), default, large.
const SIZES: [(u32, u32); 3] = [(640, 460), (960, 800), (1600, 1000)];
const TABS: [&str; 4] = ["servers", "setup", "log", "settings"];

/// Kills the window if the test fails (only this child, started by the test).
struct Guard(Child);

impl Drop for Guard {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

/// A status file of a running server: this test process stands for it (its pid runs with its image
/// name, so the card is not shown as an orphan). Long texts everywhere a row could go past the edge.
fn write_status(paths: &Paths) {
    let pid = std::process::id();
    let exe = std::env::current_exe().unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let logs = paths.logs_dir();
    std::fs::create_dir_all(&logs).unwrap();
    let log = logs.join(format!("tia-mcp-{pid}.log"));
    let lines: Vec<String> = (0..200)
        .map(|i| {
            format!(
                "2026-12-15T10:00:00Z  INFO tia_mcp::core: call {i} tia_code action=read \
                 target=PLC_1/Program blocks/Very/Deep/Folder/FB_Something_with_a_long_name result=ok"
            )
        })
        .collect();
    std::fs::write(&log, lines.join("\n")).unwrap();
    let long = r"C:\Users\someone\Documents\Automation\Very long customer folder name\Line 4 - Packaging";
    let status = json!({
        "schema": 1,
        "pid": pid,
        "session_id": "s1",
        "version": "0.1.0",
        "exe": exe.display().to_string(),
        "started_ms": now - 3_725_000,
        "updated_ms": now,
        "client": {"name": "claude-code", "version": "2.1.40"},
        "mode": "edit",
        "mode_source": "config",
        "allowed_targets": [
            "plcsim:PLCSIM_Instance_Long_Name_1",
            "device:192.168.100.200/plc-line4-packaging-cpu1516-with-an-even-longer-profinet-name"
        ],
        "targets_source": "config",
        "edit_strategy": "direct",
        "tia_version": "V21",
        "allowed_roots": [long, paths.data_dir.display().to_string()],
        "data_dir": paths.data_dir.display().to_string(),
        "log_file": log.display().to_string(),
        "restart_needed": ["edit_strategy", "allowed_roots"],
        "config_error": "TOML parse error at line 3, column 9: invalid value for key 'mode', expected one of readonly, edit, online",
        "worker": {"state": "ready", "program": "Worker.V21.exe", "pid": 1},
        "tia": {"connection": "launched", "pid": 2, "ui": true},
        "project": {"path": format!(r"{long}\Plant_with_a_long_name_V21.ap21"), "unsaved_changes": true},
        "attention": [{
            "kind": "openness_approval",
            "message": "TIA Portal shows the Openness access prompt: allow the access to continue the session",
            "since_ms": now - 5_000,
            "tool": "tia_project",
            "action": "open"
        }]
    });
    let dir = paths.status_dir();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{pid}.json")), status.to_string()).unwrap();
}

/// Width and height of a PNG (IHDR).
fn png_size(path: &Path) -> (u32, u32) {
    let b = std::fs::read(path).unwrap();
    assert!(
        b.len() > 24 && &b[1..4] == b"PNG",
        "not a PNG: {}",
        path.display()
    );
    let be = |i: usize| u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    (be(16), be(20))
}

fn layout_value(text: &str, key: &str) -> f32 {
    text.lines()
        .find_map(|l| l.strip_prefix(&format!("{key}=")))
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or_else(|| panic!("{key} missing in layout facts:\n{text}"))
}

#[test]
fn the_window_fits_its_content_at_small_default_and_large_sizes() {
    let t = tempfile::tempdir().unwrap();
    let paths = Paths::resolve(Some(t.path().to_path_buf()));
    let shots = t.path().join("shots");
    let exe = env!("CARGO_BIN_EXE_tia-mcp-control");
    let mut failures = Vec::new();
    for (w, h) in SIZES {
        for tab in TABS {
            // Fresh heartbeat for each window (a status older than 15 s reads as "not responding").
            write_status(&paths);
            let png = shots.join(format!("{tab}-{w}x{h}.png"));
            let child = tia_mcp::spawn::command(exe)
                .args(["--screenshot"])
                .arg(&png)
                .args(["--size", &format!("{w}x{h}"), "--tab", tab, "--lang", "it"])
                .args([
                    "--theme",
                    "light",
                    "--details-open",
                    "--no-register",
                    "--data-dir",
                ])
                .arg(t.path())
                .spawn()
                .expect("start the window");
            let mut g = Guard(child);
            let deadline = Instant::now() + Duration::from_secs(90);
            let status = loop {
                if let Some(s) = g.0.try_wait().unwrap() {
                    break s;
                }
                assert!(
                    Instant::now() < deadline,
                    "{tab} {w}x{h}: the window did not end within 90 s"
                );
                std::thread::sleep(Duration::from_millis(200));
            };
            assert!(status.success(), "{tab} {w}x{h}: exit status {status:?}");
            assert!(png.is_file(), "{tab} {w}x{h}: no screenshot written");
            let mut side = png.clone().into_os_string();
            side.push(".layout.txt");
            let facts = std::fs::read_to_string(&side).expect("layout facts next to the screenshot");
            // The card of the server was laid out (else nothing long was drawn and the check below
            // would pass for nothing: status file not read, or shown as an orphan).
            assert_eq!(
                layout_value(&facts, "servers"),
                1.0,
                "{tab} {w}x{h}: the running server is not shown:\n{facts}"
            );
            // The window got the size asked (in points; the picture is in pixels, scaled by the display).
            // A screen smaller than the large size may give less: then the content must fit what it got.
            let (wp, hp) = (
                layout_value(&facts, "width_pt"),
                layout_value(&facts, "height_pt"),
            );
            if (w, h) == SIZES[2] {
                assert!(
                    wp <= w as f32 + 1.0 && hp <= h as f32 + 1.0 && wp >= SIZES[0].0 as f32 - 1.0,
                    "{tab} {w}x{h}: window content is {wp}x{hp}"
                );
            } else {
                assert!(
                    (wp - w as f32).abs() <= 1.0 && (hp - h as f32).abs() <= 1.0,
                    "{tab} {w}x{h}: window content is {wp}x{hp}"
                );
            }
            let (pw, ph) = png_size(&png);
            assert!(
                pw as f32 >= wp - 1.0 && ph as f32 >= hp - 1.0,
                "{tab} {w}x{h}: screenshot is {pw}x{ph} px for {wp}x{hp} pt"
            );
            let over = layout_value(&facts, "overflow_px");
            if over > 0.5 {
                failures.push(format!(
                    "{tab} {w}x{h}: content goes {over} pt past the right edge"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "layout overflow:\n{}", failures.join("\n"));
}
