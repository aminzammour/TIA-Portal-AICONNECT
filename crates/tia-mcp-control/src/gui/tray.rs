//! The tray process: icon + menu, polls the status folder every [`POLL`], shows a notification for
//! every new situation that needs the user. Runs a winit event loop (needed by the tray icon on
//! Windows) without any window.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tauri_winrt_notification::{Duration as ToastDuration, Toast};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use winit::application::ApplicationHandler;
use winit::event::{StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::WindowId;

use tia_mcp_control::i18n::{Lang, S};
use tia_mcp_control::icon::{self, Variant};
use tia_mcp_control::instance::InstanceLock;
use tia_mcp_control::notify::Notifier;
use tia_mcp_control::paths::{Paths, Settings};
use tia_mcp_control::servers::{self, Overall};
use tia_mcp_control::{autostart, open_in_explorer, shell};

use super::{Args, Tab, spawn_window};

/// How often the status folder is read.
/// 500 ms: a password window of the worker must be announced at once (ADR-0023 amendment 2026-12-10);
/// a scan reads a few small JSON files.
const POLL: Duration = Duration::from_millis(500);
/// How often the event loop wakes up to look at menu / icon events.
const TICK: Duration = Duration::from_millis(100);

struct Items {
    menu: Menu,
    open: MenuItem,
    setup: MenuItem,
    log: MenuItem,
    projects: MenuItem,
    autostart: CheckMenuItem,
    notifications: CheckMenuItem,
    quit: MenuItem,
}

impl Items {
    fn new(lang: Lang, settings: &Settings, autostart_on: bool) -> Items {
        let i = Items {
            menu: Menu::new(),
            open: MenuItem::new(S::TrayOpen.get(lang), true, None),
            setup: MenuItem::new(S::TraySetup.get(lang), true, None),
            log: MenuItem::new(S::TrayShowLog.get(lang), true, None),
            projects: MenuItem::new(S::TrayOpenProjects.get(lang), true, None),
            autostart: CheckMenuItem::new(S::TrayAutostart.get(lang), true, autostart_on, None),
            notifications: CheckMenuItem::new(
                S::TrayNotifications.get(lang),
                true,
                settings.notifications,
                None,
            ),
            quit: MenuItem::new(S::TrayQuit.get(lang), true, None),
        };
        let _ = i.menu.append_items(&[
            &i.open,
            &i.setup,
            &i.log,
            &i.projects,
            &PredefinedMenuItem::separator(),
            &i.autostart,
            &i.notifications,
            &PredefinedMenuItem::separator(),
            &i.quit,
        ]);
        i
    }
}

struct TrayApp {
    paths: Paths,
    explicit_data_dir: Option<PathBuf>,
    settings: Settings,
    lang_override: Option<Lang>,
    app_exe: PathBuf,
    tray: Option<TrayIcon>,
    items: Option<Items>,
    built_lang: Option<Lang>,
    notifier: Notifier,
    /// Running processes (orphans, client gone; ADR-0027), refreshed off the event loop.
    procs: servers::ProcWatch,
    last_poll: Option<Instant>,
    overall: Option<Overall>,
    first_root: Option<PathBuf>,
    /// The app has its own AppUserModelID (notifications show "tia-mcp", not "Windows PowerShell").
    own_app_id: Arc<AtomicBool>,
    _lock: InstanceLock,
}

/// The tray icon for the worst state (`None`: no server).
fn tray_icon(worst: Option<tia_mcp_control::servers::Health>) -> Option<Icon> {
    Icon::from_rgba(
        icon::rgba(Variant::Tray(worst), icon::TRAY_SIZE),
        icon::TRAY_SIZE,
        icon::TRAY_SIZE,
    )
    .ok()
}

impl TrayApp {
    fn lang(&self) -> Lang {
        self.lang_override.unwrap_or(self.settings.lang)
    }

    fn build_tray(&mut self) {
        let lang = self.lang();
        let on = autostart::is_enabled(&self.app_exe).unwrap_or(false);
        let items = Items::new(lang, &self.settings, on);
        let icon = tray_icon(None);
        let mut b = TrayIconBuilder::new()
            .with_menu(Box::new(items.menu.clone()))
            .with_menu_on_left_click(false)
            .with_tooltip(S::TrayNone.get(lang));
        if let Some(i) = icon {
            b = b.with_icon(i);
        }
        match b.build() {
            Ok(t) => self.tray = Some(t),
            Err(e) => eprintln!("tray icon: {e}"),
        }
        self.items = Some(items);
        self.built_lang = Some(lang);
        self.overall = None;
    }

    fn poll(&mut self) {
        self.settings = Settings::load(&self.paths.settings_file());
        if self.built_lang != Some(self.lang()) {
            // Language changed in the window: rebuild the menu.
            self.tray = None;
            self.build_tray();
        }
        if let Some(i) = &self.items {
            i.notifications.set_checked(self.settings.notifications);
        }
        let procs = self.procs.latest();
        let views = servers::scan(
            &self.paths.status_dir(),
            tia_mcp::status::now_ms(),
            procs.as_ref(),
        );
        self.first_root = views.iter().find_map(|v| v.project_root());
        let overall = Overall::of(&views);
        if self.overall != Some(overall) {
            if let Some(t) = &self.tray {
                if let Some(i) = tray_icon(overall.worst) {
                    let _ = t.set_icon(Some(i));
                }
                let _ = t.set_tooltip(Some(overall.tooltip(self.lang())));
            }
            self.overall = Some(overall);
        }
        let toasts = self.notifier.update(&views, self.lang(), false);
        if self.settings.notifications {
            for t in toasts {
                // Showing a toast talks to the Windows notification platform: off the event loop.
                let app_id = if self.own_app_id.load(Ordering::Relaxed) {
                    shell::AUMID
                } else {
                    Toast::POWERSHELL_APP_ID
                };
                let status_dir = self.paths.status_dir();
                let data_dir = self.explicit_data_dir.clone();
                let button = S::BtnShowPasswordWindow.get(self.lang());
                std::thread::spawn(move || {
                    let focus = t.focus_worker;
                    let mut toast = Toast::new(app_id).title(&t.title).text1(&t.body);
                    if focus.is_some() {
                        // 25 s on screen, then in the notification center. Not the "reminder" scenario: it
                        // stays on screen until dismissed, also after the password window has closed.
                        toast = toast.duration(ToastDuration::Long).add_button(button, "focus");
                    }
                    // A click (body or button) while the tray runs: the worker's password window comes to the
                    // front (it polls the focus request file, ADR-0023 amendment 2026-12-10); other toasts open
                    // the window of this app.
                    toast = toast.on_activated(move |_action| {
                        match focus {
                            Some(worker) => {
                                let _ = tia_mcp::status::request_password_focus(&status_dir, worker);
                            }
                            None => spawn_window(data_dir.as_ref(), None),
                        }
                        Ok(())
                    });
                    let _ = toast.show();
                });
            }
        }
    }

    fn on_menu(&mut self, ev: &MenuEvent, el: &ActiveEventLoop) {
        let Some(i) = &self.items else { return };
        let id = &ev.id;
        let dd = self.explicit_data_dir.as_ref();
        if id == i.open.id() {
            spawn_window(dd, None);
        } else if id == i.setup.id() {
            spawn_window(dd, Some(Tab::Setup));
        } else if id == i.log.id() {
            spawn_window(dd, Some(Tab::Log));
        } else if id == i.projects.id() {
            let root = self.first_root.clone().or_else(|| {
                tia_mcp::discover::default_project_roots(tia_mcp::discover::home_dir().as_deref())
                    .into_iter()
                    .next()
            });
            if let Some(r) = root {
                let _ = open_in_explorer(&r);
            }
        } else if id == i.autostart.id() {
            let want = i.autostart.is_checked();
            if autostart::set_enabled(&self.app_exe, want).is_err() {
                i.autostart.set_checked(!want);
            }
        } else if id == i.notifications.id() {
            self.settings.notifications = i.notifications.is_checked();
            let _ = self.settings.save(&self.paths.settings_file());
        } else if id == i.quit.id() {
            // The window is its own process: ask it to close too.
            let _ = tia_mcp_control::instance::request_show(&self.paths.quit_request());
            self.tray = None;
            el.exit();
        }
    }
}

impl ApplicationHandler for TrayApp {
    fn new_events(&mut self, el: &ActiveEventLoop, cause: StartCause) {
        if cause == StartCause::Init && self.tray.is_none() {
            self.build_tray();
        }
        el.set_control_flow(ControlFlow::WaitUntil(Instant::now() + TICK));
    }

    fn resumed(&mut self, _el: &ActiveEventLoop) {
        if self.tray.is_none() {
            self.build_tray();
        }
    }

    fn window_event(&mut self, _el: &ActiveEventLoop, _id: WindowId, _event: WindowEvent) {}

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            self.on_menu(&ev, el);
        }
        while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            let open = matches!(
                ev,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } | TrayIconEvent::DoubleClick {
                    button: MouseButton::Left,
                    ..
                }
            );
            if open {
                spawn_window(self.explicit_data_dir.as_ref(), None);
            }
        }
        if self.last_poll.is_none_or(|t| t.elapsed() >= POLL) {
            self.last_poll = Some(Instant::now());
            self.poll();
        }
        el.set_control_flow(ControlFlow::WaitUntil(Instant::now() + TICK));
    }
}

pub fn run(args: &Args, paths: &Paths, lock: InstanceLock) -> ExitCode {
    let Ok(el) = EventLoop::new() else {
        return ExitCode::FAILURE;
    };
    let mut app = TrayApp {
        paths: paths.clone(),
        explicit_data_dir: args.data_dir.clone(),
        settings: Settings::load(&paths.settings_file()),
        lang_override: args.lang,
        app_exe: std::env::current_exe().unwrap_or_default(),
        tray: None,
        items: None,
        built_lang: None,
        notifier: Notifier::default(),
        procs: servers::ProcWatch::start(std::time::Duration::from_secs(3)),
        last_poll: None,
        overall: None,
        first_root: None,
        own_app_id: Arc::new(AtomicBool::new(false)),
        _lock: lock,
    };
    // Start menu entry + AppUserModelID, once per user (a few seconds of PowerShell the first time).
    let flag = app.own_app_id.clone();
    let exe = app.app_exe.clone();
    let icons = shell::icon_dir();
    let no_register = args.no_register;
    std::thread::spawn(move || {
        let ok = if no_register {
            shell::aumid_known()
        } else {
            shell::is_registered(&exe, &icons) || shell::register(&exe, &icons).is_ok()
        };
        flag.store(ok, Ordering::Relaxed);
    });
    match el.run_app(&mut app) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}
