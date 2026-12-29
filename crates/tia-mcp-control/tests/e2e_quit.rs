//! T2 (ADR-0024): Quit in the tray menu closes the window process also when the window is not shown.
//!
//! eframe runs `App::ui` only for a window that is shown; for a minimized or occluded one it runs
//! `App::logic` alone. The quit request must therefore be handled outside `ui`, or a Quit chosen while the
//! window is minimized / behind other windows left it running. The test starts the real window minimized
//! on a temporary data dir (never the person's: a quit request there would close the installed app),
//! leaves the quit request the tray writes, and expects the process to end by itself.
#![cfg(windows)]

use std::path::Path;
use std::process::Child;
use std::time::{Duration, Instant};

use tia_mcp_control::paths::Paths;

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

fn start_window(data_dir: &Path) -> Guard {
    let exe = env!("CARGO_BIN_EXE_tia-mcp-control");
    // No console window for the child (ADR-0027).
    let child = tia_mcp::spawn::command(exe)
        .args(["--window", "--minimized", "--no-register", "--lang", "en"])
        .arg("--data-dir")
        .arg(data_dir)
        .spawn()
        .expect("start the window");
    Guard(child)
}

#[test]
fn quit_request_closes_a_minimized_window() {
    let t = tempfile::tempdir().unwrap();
    let paths = Paths::resolve(Some(t.path().to_path_buf()));
    let mut w = start_window(t.path());

    // The window deletes a stale quit request at start, and minimizes itself at its first frame: give
    // it time to be minimized before the tray "quits".
    std::thread::sleep(Duration::from_secs(4));
    assert!(
        w.0.try_wait().unwrap().is_none(),
        "the window ended before any quit request"
    );

    // As the tray does on Quit.
    tia_mcp_control::instance::request_show(&paths.quit_request()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(s) = w.0.try_wait().unwrap() {
            break s;
        }
        assert!(
            Instant::now() < deadline,
            "a minimized window ignored Quit from the tray for 20 s"
        );
        std::thread::sleep(Duration::from_millis(200));
    };
    assert!(status.success(), "window exit status {status:?}");
    assert!(
        !paths.quit_request().exists(),
        "the window consumes the quit request"
    );
}
