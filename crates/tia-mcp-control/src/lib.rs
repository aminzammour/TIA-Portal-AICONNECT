//! tia-mcp-control: the control app of tia-mcp (ADR-0024). A tray icon with the state of every running
//! tia-mcp server, notifications when a server needs the user, a window with the live status, the
//! guided setup and the server logs.
//!
//! This library holds everything that is not drawing, so it is tested on every platform:
//! * [`servers`]: the status files of the servers turned into cards and a tray summary;
//! * [`notify`]: which notifications to show;
//! * [`wizard`]: the guided setup on top of `tia_mcp::setup` (same code as `tia-mcp setup`);
//! * [`policy`]: mode and online targets changed by the person (per-server requests, config.toml defaults);
//! * [`icon`]: the app and tray icons, drawn in code; [`shell`]: Start menu entry and notification name;
//! * [`autostart`], [`instance`], [`logview`], [`paths`], [`png`], [`i18n`].
//!
//! The app only reads local files and runs `reg.exe`, `tasklist.exe`, `explorer.exe` and (once, for the
//! Start menu shortcut) `powershell.exe`; it opens no network connection and never handles a password.

pub mod autostart;
pub mod i18n;
pub mod icon;
pub mod instance;
pub mod logview;
pub mod notify;
pub mod paths;
pub mod png;
pub mod policy;
pub mod servers;
pub mod shell;
pub mod wizard;

use std::path::Path;

/// Open a folder (or a file with its default program) in Explorer.
pub fn open_in_explorer(path: &Path) -> std::io::Result<()> {
    if cfg!(windows) {
        tia_mcp::spawn::command("explorer.exe")
            .arg(path)
            .spawn()
            .map(|_| ())
    } else {
        tia_mcp::spawn::command("xdg-open").arg(path).spawn().map(|_| ())
    }
}

/// Open a text file in Notepad.
pub fn open_in_notepad(path: &Path) -> std::io::Result<()> {
    if cfg!(windows) {
        tia_mcp::spawn::command("notepad.exe")
            .arg(path)
            .spawn()
            .map(|_| ())
    } else {
        open_in_explorer(path)
    }
}

/// Version of the app (same as tia-mcp).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
