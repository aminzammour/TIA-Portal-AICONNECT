//! The app's identity in the Windows shell, so notifications say "tia-mcp" instead of "Windows
//! PowerShell": an AppUserModelID registered for the current user (`HKCU\Software\Classes\
//! AppUserModelId\<id>` with display name and icon) and a Start menu shortcut carrying the same id.
//! Both are per user, need no administrator rights and are created by the app at its first start
//! (tray) or from the settings page. `unsafe` is forbidden in the workspace, so the shortcut property
//! (System.AppUserModel.ID) is written by a short Windows PowerShell script (COM through .NET).

use std::path::{Path, PathBuf};
use std::process::Stdio;

use crate::icon::{self, Variant};
use crate::png;

/// The AppUserModelID of the app (notifications, Start menu shortcut).
pub const AUMID: &str = "tia-mcp.ControlPanel";
/// The name Windows shows for the notifications and the Start menu entry.
pub const DISPLAY_NAME: &str = "tia-mcp";
const AUMID_KEY: &str = r"HKCU\Software\Classes\AppUserModelId\tia-mcp.ControlPanel";

/// `reg.exe` argument lists that register the AppUserModelID (display name, icon).
pub fn registry_commands(icon_png: &Path) -> Vec<Vec<String>> {
    let add = |name: &str, value: &str| {
        vec![
            "add".to_owned(),
            AUMID_KEY.to_owned(),
            "/v".to_owned(),
            name.to_owned(),
            "/t".to_owned(),
            "REG_SZ".to_owned(),
            "/d".to_owned(),
            value.to_owned(),
            "/f".to_owned(),
        ]
    };
    vec![
        add("DisplayName", DISPLAY_NAME),
        add("IconUri", &icon_png.display().to_string()),
    ]
}

/// Where the icons of the shortcut and the notifications live: the control folder of the default data
/// dir (per user, like the registration; not a `--data-dir` that may be temporary).
pub fn icon_dir() -> PathBuf {
    tia_mcp::config::default_data_dir().join("control")
}

/// `%APPDATA%\Microsoft\Windows\Start Menu\Programs\tia-mcp.lnk`.
pub fn shortcut_path() -> Option<PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    Some(
        PathBuf::from(appdata)
            .join(r"Microsoft\Windows\Start Menu\Programs")
            .join(format!("{DISPLAY_NAME}.lnk")),
    )
}

/// The PowerShell script that writes the shortcut. Inputs come from environment variables
/// (`TIA_LNK_*`), so no value is ever pasted into the script text.
pub const SHORTCUT_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Runtime.InteropServices.ComTypes;
namespace TiaMcpShell {
  [ComImport, Guid("00021401-0000-0000-C000-000000000046")] class CShellLink {}
  [ComImport, InterfaceType(ComInterfaceType.InterfaceIsIUnknown), Guid("000214F9-0000-0000-C000-000000000046")]
  interface IShellLinkW {
    void GetPath(IntPtr a, int b, IntPtr c, int d); void GetIDList(out IntPtr a); void SetIDList(IntPtr a);
    void GetDescription(IntPtr a, int b); void SetDescription([MarshalAs(UnmanagedType.LPWStr)] string a);
    void GetWorkingDirectory(IntPtr a, int b); void SetWorkingDirectory([MarshalAs(UnmanagedType.LPWStr)] string a);
    void GetArguments(IntPtr a, int b); void SetArguments([MarshalAs(UnmanagedType.LPWStr)] string a);
    void GetHotkey(out short a); void SetHotkey(short a); void GetShowCmd(out int a); void SetShowCmd(int a);
    void GetIconLocation(IntPtr a, int b, out int c); void SetIconLocation([MarshalAs(UnmanagedType.LPWStr)] string a, int b);
    void SetRelativePath([MarshalAs(UnmanagedType.LPWStr)] string a, int b); void Resolve(IntPtr a, int b);
    void SetPath([MarshalAs(UnmanagedType.LPWStr)] string a);
  }
  [StructLayout(LayoutKind.Sequential, Pack = 4)] struct PropertyKey { public Guid fmtid; public uint pid; }
  [StructLayout(LayoutKind.Sequential)] struct PropVariant { public ushort vt; public ushort r1; public ushort r2; public ushort r3; public IntPtr p; public IntPtr p2; }
  [ComImport, InterfaceType(ComInterfaceType.InterfaceIsIUnknown), Guid("886D8EEB-8CF2-4446-8D02-CDBA1DBDCF99")]
  interface IPropertyStore {
    void GetCount(out uint a); void GetAt(uint a, out PropertyKey b); void GetValue(ref PropertyKey a, out PropVariant b);
    void SetValue(ref PropertyKey a, ref PropVariant b); void Commit();
  }
  public static class Lnk {
    public static void Write(string lnk, string target, string args, string icon, string aumid, string desc) {
      var link = (IShellLinkW)new CShellLink();
      link.SetPath(target); link.SetArguments(args); link.SetIconLocation(icon, 0); link.SetDescription(desc);
      link.SetWorkingDirectory(System.IO.Path.GetDirectoryName(target));
      var store = (IPropertyStore)link;
      var key = new PropertyKey { fmtid = new Guid("9F4C2855-9F79-4B39-A8D0-E1D42DE1D5F3"), pid = 5 };
      var v = new PropVariant { vt = 31, p = Marshal.StringToCoTaskMemUni(aumid) };
      try { store.SetValue(ref key, ref v); store.Commit(); } finally { Marshal.FreeCoTaskMem(v.p); }
      ((IPersistFile)link).Save(lnk, true);
    }
  }
}
'@
[TiaMcpShell.Lnk]::Write($env:TIA_LNK_PATH, $env:TIA_LNK_TARGET, $env:TIA_LNK_ARGS, $env:TIA_LNK_ICON, $env:TIA_LNK_AUMID, $env:TIA_LNK_DESC)
"#;

/// An ICO file holding PNG images (Windows Vista and later read PNG entries).
pub fn ico_from_pngs(images: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&[0, 0, 1, 0]);
    out.extend_from_slice(&(images.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * images.len() as u32;
    for (size, data) in images {
        let dim = if *size >= 256 { 0 } else { *size as u8 };
        out.extend_from_slice(&[dim, dim, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes()); // planes
        out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += data.len() as u32;
    }
    for (_, data) in images {
        out.extend_from_slice(data);
    }
    out
}

/// Write `tia-mcp.png` (256 px, for the notifications) and `tia-mcp.ico` (shortcut) into `dir`.
pub fn write_icons(dir: &Path) -> std::io::Result<(PathBuf, PathBuf)> {
    std::fs::create_dir_all(dir)?;
    let png_of = |size: u32| {
        png::encode_rgba(size, size, &icon::rgba(Variant::App, size)).map_err(std::io::Error::other)
    };
    let big = png_of(256)?;
    let png_path = dir.join("tia-mcp.png");
    std::fs::write(&png_path, &big)?;
    let ico = ico_from_pngs(&[
        (16, png_of(16)?),
        (32, png_of(32)?),
        (48, png_of(48)?),
        (256, big),
    ]);
    let ico_path = dir.join("tia-mcp.ico");
    std::fs::write(&ico_path, ico)?;
    Ok((png_path, ico_path))
}

/// The file that records which exe the shortcut was written for (moving the app folder re-registers).
pub fn marker_file(icon_dir: &Path) -> PathBuf {
    icon_dir.join("shortcut-target.txt")
}

/// Whether the AppUserModelID is registered for this user (by any copy of the app).
pub fn aumid_known() -> bool {
    cfg!(windows)
        && tia_mcp::spawn::command("reg.exe")
            .args(["query", AUMID_KEY, "/v", "DisplayName"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
}

/// Whether the AppUserModelID is registered and the Start menu shortcut exists for `exe`.
pub fn is_registered(exe: &Path, icon_dir: &Path) -> bool {
    if !cfg!(windows) {
        return false;
    }
    let reg = aumid_known();
    let same_exe = std::fs::read_to_string(marker_file(icon_dir)).is_ok_and(|t| Path::new(t.trim()) == exe);
    reg && same_exe && shortcut_path().is_some_and(|p| p.is_file())
}

/// Register the AppUserModelID and write the Start menu shortcut to `exe` (started with `--window`).
/// Icons go to `icon_dir`. Windows only.
pub fn register(exe: &Path, icon_dir: &Path) -> Result<(), String> {
    if !cfg!(windows) {
        return Err("only on Windows".into());
    }
    let (png_path, ico_path) = write_icons(icon_dir).map_err(|e| e.to_string())?;
    for args in registry_commands(&png_path) {
        let ok = tia_mcp::spawn::command("reg.exe")
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|e| e.to_string())?
            .success();
        if !ok {
            return Err(format!("reg.exe {} failed", args.join(" ")));
        }
    }
    let lnk = shortcut_path().ok_or("APPDATA is not set")?;
    if let Some(d) = lnk.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    // A script file, not -Command: quotes inside a command line are mangled by powershell.exe.
    let script = icon_dir.join("make-shortcut.ps1");
    std::fs::write(&script, SHORTCUT_SCRIPT).map_err(|e| e.to_string())?;
    let out = tia_mcp::spawn::command("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(&script)
        .env("TIA_LNK_PATH", &lnk)
        .env("TIA_LNK_TARGET", exe)
        .env("TIA_LNK_ARGS", "--window")
        .env("TIA_LNK_ICON", &ico_path)
        .env("TIA_LNK_AUMID", AUMID)
        .env("TIA_LNK_DESC", "tia-mcp control panel")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&script);
    if !out.status.success() || !lnk.is_file() {
        return Err(format!(
            "shortcut not written: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    std::fs::write(marker_file(icon_dir), exe.display().to_string()).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_and_icons() {
        let cmds = registry_commands(Path::new(r"C:\d\tia-mcp.png"));
        assert_eq!(cmds.len(), 2);
        assert!(cmds[0].iter().any(|a| a == "DisplayName"));
        assert!(cmds[0].iter().any(|a| a == "tia-mcp"));
        assert!(cmds[1].iter().any(|a| a == r"C:\d\tia-mcp.png"));
        assert!(
            cmds.iter()
                .all(|c| c[1].starts_with(r"HKCU\") && c.last().unwrap() == "/f")
        );
        // Values reach the script only through the environment.
        for v in [
            "$env:TIA_LNK_PATH",
            "$env:TIA_LNK_AUMID",
            "9F4C2855-9F79-4B39-A8D0-E1D42DE1D5F3",
        ] {
            assert!(SHORTCUT_SCRIPT.contains(v), "{v}");
        }
        let t = tempfile::tempdir().unwrap();
        let (p, i) = write_icons(t.path()).unwrap();
        assert!(std::fs::read(&p).unwrap().starts_with(b"\x89PNG"));
        let ico = std::fs::read(&i).unwrap();
        assert_eq!(&ico[..6], &[0, 0, 1, 0, 4, 0]);
        // First entry: 16 px, data right after the 4 directory entries.
        assert_eq!(ico[6], 16);
        assert_eq!(u32::from_le_bytes(ico[18..22].try_into().unwrap()), 6 + 16 * 4);
        assert_eq!(&ico[70..74], b"\x89PNG");
    }
}
