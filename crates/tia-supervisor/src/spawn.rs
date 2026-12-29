//! Child processes that never open a console window.
//!
//! On Windows a console program (powershell, reg, tasklist, taskkill, tia-mcp.exe, the worker) started
//! by a process that has no console of its own (the GUI app `tia-mcp-control`, a server started by a
//! GUI client) gets a NEW console window: it flashes on the screen for the life of the child. The
//! `CREATE_NO_WINDOW` creation flag starts it without one; its standard handles (pipes, null) work
//! as before. GUI programs (explorer, notepad, TIA Portal) ignore the flag, and windows a child opens
//! itself (the password dialog of the worker, ADR-0023) still appear.
//!
//! Every process this workspace starts goes through [`command`] / [`tokio_command`]: `clippy.toml`
//! disallows `std::process::Command::new` and `tokio::process::Command::new` everywhere else.

use std::ffi::OsStr;

/// `CREATE_NO_WINDOW` (WinBase.h): the child console process runs without a console window.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Start without a console window (no-op outside Windows).
pub trait NoWindow {
    fn no_window(&mut self) -> &mut Self;
}

impl NoWindow for std::process::Command {
    fn no_window(&mut self) -> &mut Self {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            self.creation_flags(CREATE_NO_WINDOW);
        }
        self
    }
}

impl NoWindow for tokio::process::Command {
    fn no_window(&mut self) -> &mut Self {
        #[cfg(windows)]
        self.creation_flags(CREATE_NO_WINDOW);
        self
    }
}

/// `std::process::Command::new(program)` that starts without a console window.
#[allow(clippy::disallowed_methods)] // the one place allowed to create a Command
pub fn command(program: impl AsRef<OsStr>) -> std::process::Command {
    let mut c = std::process::Command::new(program);
    c.no_window();
    c
}

/// `tokio::process::Command::new(program)` that starts without a console window.
#[allow(clippy::disallowed_methods)] // the one place allowed to create a Command
pub fn tokio_command(program: impl AsRef<OsStr>) -> tokio::process::Command {
    let mut c = tokio::process::Command::new(program);
    c.no_window();
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The helper keeps the standard handles working: output of a console child is captured.
    #[test]
    fn console_child_output_is_captured() {
        let out = if cfg!(windows) {
            command("cmd").args(["/C", "echo hidden"]).output()
        } else {
            command("sh").args(["-c", "echo hidden"]).output()
        }
        .expect("spawn");
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "hidden");
    }

    #[tokio::test]
    async fn tokio_child_output_is_captured() {
        let out = if cfg!(windows) {
            tokio_command("cmd").args(["/C", "echo hidden"]).output().await
        } else {
            tokio_command("sh").args(["-c", "echo hidden"]).output().await
        }
        .expect("spawn");
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "hidden");
    }

    /// A process without console (GUI parent): `cmd /C` started with the flag gets no console of its
    /// own; it has none to attach to, so `GetConsoleWindow` is 0. Checked through PowerShell, which
    /// reports its own console window handle when started the same way.
    #[cfg(windows)]
    #[test]
    fn flagged_child_has_no_console_window() {
        let script = "Add-Type -Name W -Namespace N -MemberDefinition '[DllImport(\"kernel32.dll\")] public static extern System.IntPtr GetConsoleWindow();'; [N.W]::GetConsoleWindow().ToInt64()";
        let out = command("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .stdin(std::process::Stdio::null())
            .output()
            .expect("powershell");
        let text = String::from_utf8_lossy(&out.stdout);
        assert_eq!(text.trim(), "0", "the child had a console window: {text}");
    }
}
