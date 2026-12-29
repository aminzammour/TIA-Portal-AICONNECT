//! Optional start with Windows: one value in the current user's `Run` key, written only when the user
//! switches it on in the app (and removed when switched off). Done with `reg.exe` (no elevation, no
//! unsafe registry API).

use std::path::Path;
use std::process::Stdio;

/// The current user's Run key.
pub const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
/// Name of our value.
pub const VALUE_NAME: &str = "tia-mcp-control";

/// The command stored in the Run value: the app in tray mode.
pub fn command_line(exe: &Path) -> String {
    format!("\"{}\" --tray", exe.display())
}

/// `reg add` arguments that set the value.
pub fn add_args(exe: &Path) -> Vec<String> {
    vec![
        "add".into(),
        RUN_KEY.into(),
        "/v".into(),
        VALUE_NAME.into(),
        "/t".into(),
        "REG_SZ".into(),
        "/d".into(),
        command_line(exe),
        "/f".into(),
    ]
}

/// `reg delete` arguments that remove the value.
pub fn delete_args() -> Vec<String> {
    vec![
        "delete".into(),
        RUN_KEY.into(),
        "/v".into(),
        VALUE_NAME.into(),
        "/f".into(),
    ]
}

/// `reg query` arguments.
pub fn query_args() -> Vec<String> {
    vec!["query".into(), RUN_KEY.into(), "/v".into(), VALUE_NAME.into()]
}

/// The data of our value in `reg query` output (`    tia-mcp-control    REG_SZ    "C:\...\x.exe" --tray`).
pub fn parse_query(text: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let l = l.trim_start();
        let rest = l.strip_prefix(VALUE_NAME)?;
        let rest = rest.trim_start().strip_prefix("REG_SZ")?;
        Some(rest.trim().to_owned())
    })
}

/// Whether the Run value points at `exe` (`None`: cannot tell, e.g. not Windows).
pub fn is_enabled(exe: &Path) -> Option<bool> {
    if !cfg!(windows) {
        return None;
    }
    let out = tia_mcp::spawn::command("reg")
        .args(query_args())
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        // reg query exits 1 when the value does not exist.
        return Some(false);
    }
    let data = parse_query(&String::from_utf8_lossy(&out.stdout));
    Some(data.is_some_and(|d| d.eq_ignore_ascii_case(&command_line(exe))))
}

/// Switch the Run value on (pointing at `exe`) or off.
pub fn set_enabled(exe: &Path, on: bool) -> Result<(), String> {
    if !cfg!(windows) {
        return Err("start with Windows is only available on Windows".into());
    }
    let args = if on { add_args(exe) } else { delete_args() };
    let out = tia_mcp::spawn::command("reg")
        .args(&args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("reg.exe: {e}"))?;
    if out.status.success() || (!on && is_enabled(exe) == Some(false)) {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands() {
        let exe = Path::new(r"C:\Tools\tia-mcp 0.1\tia-mcp-control.exe");
        assert_eq!(
            command_line(exe),
            "\"C:\\Tools\\tia-mcp 0.1\\tia-mcp-control.exe\" --tray"
        );
        let a = add_args(exe);
        assert_eq!(a[0], "add");
        assert!(a.contains(&RUN_KEY.to_owned()) && a.contains(&"/f".to_owned()));
        assert_eq!(a[a.len() - 2], command_line(exe));
        assert!(RUN_KEY.starts_with("HKCU\\"), "only the current user's key");
        assert_eq!(delete_args()[0], "delete");
        let q = "\r\nHKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Run\r\n    tia-mcp-control    REG_SZ    \"C:\\Tools\\tia-mcp-control.exe\" --tray\r\n\r\n";
        assert_eq!(
            parse_query(q).as_deref(),
            Some("\"C:\\Tools\\tia-mcp-control.exe\" --tray")
        );
        assert_eq!(parse_query("nothing"), None);
    }
}
