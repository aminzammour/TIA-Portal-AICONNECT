//! The Windows GUI: the tray process ([`tray`]) and the window process ([`window`]). Two processes on
//! purpose: the tray stays small and always responsive, and closing the window really ends it (no
//! hidden OpenGL window kept around).

mod tray;
mod window;

use std::path::PathBuf;
use std::process::ExitCode;

use tia_mcp_control::i18n::Lang;
use tia_mcp_control::instance::InstanceLock;
use tia_mcp_control::paths::{Paths, Theme};

/// Tabs of the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Servers,
    Setup,
    Log,
    Settings,
}

impl Tab {
    fn parse(s: &str) -> Option<Tab> {
        match s {
            "servers" => Some(Tab::Servers),
            "setup" => Some(Tab::Setup),
            "log" => Some(Tab::Log),
            "settings" => Some(Tab::Settings),
            _ => None,
        }
    }

    fn arg(self) -> &'static str {
        match self {
            Tab::Servers => "servers",
            Tab::Setup => "setup",
            Tab::Log => "log",
            Tab::Settings => "settings",
        }
    }
}

/// Command line of the app.
#[derive(Debug, Clone, Default)]
pub struct Args {
    pub tray: bool,
    pub window: bool,
    pub data_dir: Option<PathBuf>,
    pub tab: Option<Tab>,
    pub lang: Option<Lang>,
    pub screenshot: Option<PathBuf>,
    /// `--theme system|light|dark` (this run only; the settings keep their value).
    pub theme: Option<Theme>,
    /// `--step N`: guided setup step (1..7) to show first.
    pub step: Option<usize>,
    /// `--size WxH`: window size (screenshots).
    pub size: Option<eframe::egui::Vec2>,
    /// `--confirm-stop <pid>|all`: open the stop confirmation at start (screenshots, ADR-0027).
    pub confirm_stop: Option<String>,
    /// `--confirm-mode <pid>:<mode>`: open the mode change confirmation at start (screenshots, ADR-0029).
    pub confirm_mode: Option<String>,
    /// `--confirm-target <pid>:<spec>`: open the confirmation of adding a target at start (screenshots).
    pub confirm_target: Option<String>,
    /// `--no-register`: do not (re)write the Start menu entry / AppUserModelID (tests run a second tray
    /// from a build folder and must not point the user's entry at it).
    pub no_register: bool,
    /// `--minimized`: the window minimizes itself at its first frame (tests: Quit in the tray must close
    /// a window that is not shown).
    pub minimized: bool,
    /// `--details-open`: the Details of the server cards start open (screenshots).
    pub details_open: bool,
}

fn parse_args() -> Args {
    let mut a = Args::default();
    let mut it = std::env::args().skip(1);
    while let Some(x) = it.next() {
        match x.as_str() {
            "--tray" => a.tray = true,
            "--window" => a.window = true,
            "--data-dir" => a.data_dir = it.next().map(PathBuf::from),
            "--tab" => a.tab = it.next().as_deref().and_then(Tab::parse),
            "--lang" => a.lang = it.next().as_deref().and_then(Lang::parse),
            "--screenshot" => a.screenshot = it.next().map(PathBuf::from),
            "--theme" => a.theme = it.next().as_deref().and_then(Theme::parse),
            "--confirm-stop" => a.confirm_stop = it.next(),
            "--confirm-mode" => a.confirm_mode = it.next(),
            "--confirm-target" => a.confirm_target = it.next(),
            "--no-register" => a.no_register = true,
            "--minimized" => a.minimized = true,
            "--details-open" => a.details_open = true,
            "--step" => {
                a.step = it
                    .next()
                    .and_then(|s| s.parse::<usize>().ok())
                    .map(|n| n.saturating_sub(1))
            }
            "--size" => {
                a.size = it.next().and_then(|s| {
                    let (w, h) = s.split_once(['x', 'X'])?;
                    Some(eframe::egui::vec2(w.parse().ok()?, h.parse().ok()?))
                })
            }
            _ => {}
        }
    }
    a
}

/// Start the window as its own process (it handles its single instance itself).
pub fn spawn_window(data_dir: Option<&PathBuf>, tab: Option<Tab>) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut c = tia_mcp::spawn::command(exe);
    c.arg("--window");
    if let Some(d) = data_dir {
        c.arg("--data-dir").arg(d);
    }
    if let Some(t) = tab {
        c.arg("--tab").arg(t.arg());
    }
    let _ = c.spawn();
}

pub fn main() -> ExitCode {
    let args = parse_args();
    let paths = Paths::resolve(args.data_dir.clone());
    if args.window || args.screenshot.is_some() {
        return window::run(&args, &paths);
    }
    match InstanceLock::try_acquire(&paths.tray_lock()) {
        Some(lock) => {
            if !args.tray {
                spawn_window(args.data_dir.as_ref(), args.tab);
            }
            tray::run(&args, &paths, lock)
        }
        // The tray already runs: a start without --tray opens the window.
        None if args.tray => ExitCode::SUCCESS,
        None => window::run(&args, &paths),
    }
}
