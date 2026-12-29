//! `tia-mcp-control.exe` (ADR-0024).
//!
//! * no argument: the tray icon (unless one is running) and the window;
//! * `--tray`: only the tray icon (the start-with-Windows entry uses this);
//! * `--window`: only the window (the tray starts it like this);
//! * `--data-dir <DIR>`: the tia-mcp data dir to watch (default as the server: `TIA_MCP_DATA_DIR`, else
//!   `%LOCALAPPDATA%\tia-mcp`);
//! * `--tab servers|setup|log|settings`, `--lang it|en`: start the window on a tab / in a language;
//! * `--screenshot <FILE.png>`: render the window once, save it as PNG and exit (documentation);
//! * `--no-register`: never write the Start menu entry / notification name (tests);
//! * `--minimized`: the window minimizes itself at its first frame (tests).
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod gui;

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    gui::main()
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!(
        "tia-mcp-control is a Windows application (tray icon, TIA Portal runs on Windows only); \
         the status files of the servers are in <data dir>/status/<pid>.json"
    );
    std::process::ExitCode::FAILURE
}
