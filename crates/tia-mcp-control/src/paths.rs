//! Where the app looks and keeps its own few files.
//!
//! Everything lives under the tia-mcp data dir (default `%LOCALAPPDATA%\tia-mcp`, or `--data-dir` /
//! `TIA_MCP_DATA_DIR`, the same rule as the server): `status\` and `logs\` are written by the servers,
//! `control\` by this app (settings, single-instance locks, the "show the window" request).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::i18n::Lang;

/// The folders of one data dir.
#[derive(Debug, Clone, PartialEq)]
pub struct Paths {
    pub data_dir: PathBuf,
}

impl Paths {
    /// `explicit` (`--data-dir`), else `TIA_MCP_DATA_DIR`, else the server's default data dir.
    pub fn resolve(explicit: Option<PathBuf>) -> Paths {
        let data_dir = explicit
            .or_else(|| std::env::var_os("TIA_MCP_DATA_DIR").map(PathBuf::from))
            .unwrap_or_else(tia_mcp::config::default_data_dir);
        Paths { data_dir }
    }

    pub fn new(data_dir: &Path) -> Paths {
        Paths {
            data_dir: data_dir.to_path_buf(),
        }
    }

    pub fn status_dir(&self) -> PathBuf {
        tia_mcp::status::status_dir(&self.data_dir)
    }

    pub fn logs_dir(&self) -> PathBuf {
        tia_mcp::logfile::logs_dir(&self.data_dir)
    }

    pub fn control_dir(&self) -> PathBuf {
        self.data_dir.join("control")
    }

    pub fn settings_file(&self) -> PathBuf {
        self.control_dir().join("settings.json")
    }

    pub fn tray_lock(&self) -> PathBuf {
        self.control_dir().join("tray.lock")
    }

    pub fn window_lock(&self) -> PathBuf {
        self.control_dir().join("window.lock")
    }

    /// Created by a second start of the window; the running window comes to the front and deletes it.
    pub fn show_request(&self) -> PathBuf {
        self.control_dir().join("show-window.request")
    }

    /// Created by Quit in the tray menu; the running window closes and deletes it (the window is its own
    /// process, so quitting the tray alone left it open).
    pub fn quit_request(&self) -> PathBuf {
        self.control_dir().join("quit.request")
    }
}

/// Light or dark window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    /// Follow the Windows app mode.
    #[default]
    System,
    Light,
    Dark,
}

impl Theme {
    pub const ALL: [Theme; 3] = [Theme::System, Theme::Light, Theme::Dark];

    pub fn parse(s: &str) -> Option<Theme> {
        match s.trim().to_ascii_lowercase().as_str() {
            "system" | "auto" => Some(Theme::System),
            "light" => Some(Theme::Light),
            "dark" => Some(Theme::Dark),
            _ => None,
        }
    }
}

/// Settings of the app (`control\settings.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub lang: Lang,
    pub notifications: bool,
    pub theme: Theme,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            lang: Lang::En,
            notifications: true,
            theme: Theme::System,
        }
    }
}

impl Settings {
    /// The saved settings, or the defaults (a missing or broken file is not an error).
    pub fn load(path: &Path) -> Settings {
        std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(
            &tmp,
            serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?,
        )?;
        std::fs::rename(&tmp, path)
    }
}

/// `tia-mcp.exe` next to this app (the portable folder).
pub fn server_exe_next_to(app_exe: &Path) -> PathBuf {
    let name = format!("tia-mcp{}", std::env::consts::EXE_SUFFIX);
    app_exe
        .parent()
        .map_or_else(|| PathBuf::from(&name), |d| d.join(&name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_and_settings() {
        let t = tempfile::tempdir().unwrap();
        let p = Paths::new(t.path());
        assert_eq!(p.status_dir(), t.path().join("status"));
        assert_eq!(p.logs_dir(), t.path().join("logs"));
        assert!(p.tray_lock().starts_with(p.control_dir()));
        assert_eq!(Settings::load(&p.settings_file()), Settings::default());
        let s = Settings {
            lang: Lang::It,
            notifications: false,
            theme: Theme::Dark,
        };
        s.save(&p.settings_file()).unwrap();
        assert_eq!(Settings::load(&p.settings_file()), s);
        std::fs::write(p.settings_file(), b"{broken").unwrap();
        assert_eq!(Settings::load(&p.settings_file()), Settings::default());
        let exe = server_exe_next_to(Path::new("C:/pkg/tia-mcp-control.exe"));
        assert_eq!(exe.parent().unwrap(), Path::new("C:/pkg"));
        assert!(exe.file_name().unwrap().to_str().unwrap().starts_with("tia-mcp"));
        assert_eq!(Paths::resolve(Some(t.path().to_path_buf())).data_dir, t.path());
        // Old settings files (no theme) still load, the theme follows Windows.
        std::fs::write(p.settings_file(), br#"{"lang":"it","notifications":true}"#).unwrap();
        let old = Settings::load(&p.settings_file());
        assert_eq!((old.lang, old.theme), (Lang::It, Theme::System));
        assert_eq!(Theme::parse("Dark"), Some(Theme::Dark));
        assert_eq!(Theme::parse("x"), None);
    }
}

#[cfg(test)]
mod quit_request_tests {
    use super::*;

    #[test]
    fn quit_request_lives_in_the_control_folder_next_to_the_show_request() {
        let p = Paths::new(std::path::Path::new("C:/data"));
        assert!(p.quit_request().starts_with(p.control_dir()));
        assert_ne!(p.quit_request(), p.show_request());
    }
}
