//! The running servers as the app shows them, built from the status files (ADR-0024). No GUI here:
//! the window and the tray only render [`ServerView::fields`] and [`Overall`].

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tia_mcp::lifetime::StopReport;
use tia_mcp::status::{self, Attention, AttentionKind, Liveness, ServerStatus};

use crate::i18n::{Lang, S, duration, plural, tr};

/// How a server is doing, worst last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Health {
    /// Idle and fine.
    Ok,
    /// A call or an export is running.
    Working,
    /// The status file is not refreshed any more.
    Stale,
    /// Worker degraded, dead or missing.
    Problem,
    /// The user must do something (approval, dialog, confirmation, password).
    Attention,
}

/// Colour hint of a field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Normal,
    Good,
    Warn,
    Bad,
    Muted,
}

/// One line of a server card.
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub label: String,
    pub value: String,
    pub tone: Tone,
}

/// One server.
#[derive(Debug, Clone)]
pub struct ServerView {
    pub pid: u32,
    pub path: PathBuf,
    pub status: Result<ServerStatus, String>,
    pub age: Duration,
    pub liveness: Liveness,
    /// The process no longer runs but its status file is still there (crash, killed): an orphan,
    /// shown until the file ages out (ADR-0027).
    pub gone: bool,
    /// The process that started the server (its MCP client) no longer runs.
    pub client_gone: bool,
}

fn ago_s(now_ms: u64, t_ms: u64) -> u64 {
    now_ms.saturating_sub(t_ms) / 1000
}

impl ServerView {
    pub fn health(&self) -> Health {
        if self.gone {
            return Health::Stale;
        }
        let Ok(s) = &self.status else {
            return Health::Problem;
        };
        if self.liveness != Liveness::Live || self.gone {
            return Health::Stale;
        }
        if s.attention.iter().any(|a| !is_quiet(s, a)) {
            return Health::Attention;
        }
        if matches!(s.worker.state.as_str(), "degraded" | "dead" | "unavailable") {
            return Health::Problem;
        }
        if matches!(s.worker.state.as_str(), "working" | "busy")
            || !s.calls.in_flight.is_empty()
            || s.exports.iter().any(|e| e.running)
        {
            return Health::Working;
        }
        Health::Ok
    }

    /// `claude-code` or the localized "unknown client".
    pub fn client(&self, lang: Lang) -> String {
        self.status
            .as_ref()
            .ok()
            .and_then(|s| s.client.as_ref())
            .map(|c| match &c.version {
                Some(v) => format!("{} {v}", c.name),
                None => c.name.clone(),
            })
            .unwrap_or_else(|| S::UnknownClient.get(lang).to_owned())
    }

    pub fn title(&self, lang: Lang) -> String {
        format!(
            "{} - {}",
            tr(lang, S::ServerTitle, &[("pid", &self.pid.to_string())]),
            self.client(lang)
        )
    }

    /// The first allowed root that is a TIA projects folder (not tia-mcp's own data folder).
    pub fn project_root(&self) -> Option<PathBuf> {
        let s = self.status.as_ref().ok()?;
        let data = Path::new(&s.data_dir);
        s.allowed_roots
            .iter()
            .map(PathBuf::from)
            .find(|r| !s.data_dir.is_empty() && !r.starts_with(data))
    }

    pub fn log_file(&self) -> Option<PathBuf> {
        self.status
            .as_ref()
            .ok()
            .and_then(|s| s.log_file.as_ref())
            .map(PathBuf::from)
    }

    /// The lines of the server card.
    pub fn fields(&self, lang: Lang, now_ms: u64) -> Vec<Field> {
        let f = |label: S, value: String, tone: Tone| Field {
            label: label.get(lang).to_owned(),
            value,
            tone,
        };
        let s = match &self.status {
            Ok(s) => s,
            Err(e) => {
                return vec![f(
                    S::FieldWorker,
                    tr(lang, S::Unreadable, &[("err", e)]),
                    Tone::Bad,
                )];
            }
        };
        let mut out = Vec::new();
        if self.liveness != Liveness::Live {
            out.push(Field {
                label: String::new(),
                value: tr(lang, S::Stale, &[("t", &duration(lang, self.age.as_secs()))]),
                tone: Tone::Bad,
            });
        }
        out.push(f(
            S::FieldClient,
            format!(
                "{} ({})",
                self.client(lang),
                tr(
                    lang,
                    S::Uptime,
                    &[("t", &duration(lang, ago_s(now_ms, s.started_ms)))]
                )
            ),
            Tone::Normal,
        ));
        let mode = match s.mode.as_str() {
            "readonly" => S::ModeReadonly.get(lang),
            "edit" => S::ModeEdit.get(lang),
            "online" => S::ModeOnline.get(lang),
            other => other,
        };
        out.push(f(S::FieldMode, format!("{} ({mode})", s.mode), Tone::Normal));
        let strategy = match s.edit_strategy.as_str() {
            "direct" => S::StrategyDirect.get(lang),
            "copy" => S::StrategyCopy.get(lang),
            other => other,
        };
        out.push(f(S::FieldStrategy, strategy.to_owned(), Tone::Normal));
        let detail = s.worker.detail.clone().unwrap_or_default();
        let (worker, tone) = match s.worker.state.as_str() {
            "none" => (S::WorkerNone.get(lang).to_owned(), Tone::Muted),
            "starting" => (S::WorkerStarting.get(lang).to_owned(), Tone::Warn),
            "ready" => (S::WorkerReady.get(lang).to_owned(), Tone::Good),
            "working" => (S::WorkerWorking.get(lang).to_owned(), Tone::Good),
            "busy" => (tr(lang, S::WorkerBusy, &[("detail", &detail)]), Tone::Warn),
            "degraded" => (tr(lang, S::WorkerDegraded, &[("detail", &detail)]), Tone::Bad),
            "dead" => (tr(lang, S::WorkerDead, &[("detail", &detail)]), Tone::Bad),
            "unavailable" => (tr(lang, S::WorkerUnavailable, &[("detail", &detail)]), Tone::Bad),
            other => (tr(lang, S::WorkerUnknown, &[("state", other)]), Tone::Warn),
        };
        out.push(f(S::FieldWorker, worker, tone));
        let tia = match &s.tia {
            None => (S::TiaNotConnected.get(lang).to_owned(), Tone::Muted),
            Some(t) => {
                let pid = t.pid.map(|p| p.to_string()).unwrap_or_else(|| "?".into());
                let mut v = if t.connection == "attached" {
                    tr(lang, S::TiaAttached, &[("pid", &pid)])
                } else {
                    tr(lang, S::TiaLaunched, &[("pid", &pid)])
                };
                if let Some(ui) = t.ui {
                    v.push_str(", ");
                    v.push_str(if ui {
                        S::TiaUiYes.get(lang)
                    } else {
                        S::TiaUiNo.get(lang)
                    });
                }
                (v, Tone::Good)
            }
        };
        out.push(f(S::FieldTia, tia.0, tia.1));
        let project = match &s.project {
            None => (S::NoProject.get(lang).to_owned(), Tone::Muted),
            Some(p) if p.unsaved_changes => (format!("{} - {}", p.path, S::Unsaved.get(lang)), Tone::Warn),
            Some(p) => (format!("{} - {}", p.path, S::Saved.get(lang)), Tone::Normal),
        };
        out.push(f(S::FieldProject, project.0, project.1));
        for e in &s.exports {
            let v = if e.running {
                let eta = e
                    .eta_s
                    .map(|t| tr(lang, S::ExportEta, &[("t", &duration(lang, t.max(0.0) as u64))]))
                    .unwrap_or_default();
                tr(
                    lang,
                    S::ExportRunning,
                    &[
                        ("plc", &e.plc),
                        ("done", &e.exported.to_string()),
                        ("total", &e.to_export.to_string()),
                        ("phase", &e.phase),
                        ("eta", &eta),
                    ],
                )
            } else {
                tr(
                    lang,
                    S::ExportDone,
                    &[("plc", &e.plc), ("done", &e.exported.to_string())],
                )
            };
            out.push(f(
                S::FieldExport,
                v,
                if e.running { Tone::Good } else { Tone::Normal },
            ));
        }
        let sims = if s.plcsim.is_empty() {
            S::NoPlcsim.get(lang).to_owned()
        } else {
            s.plcsim
                .iter()
                .map(|p| match &p.state {
                    Some(st) => format!("{} ({st})", p.instance),
                    None => p.instance.clone(),
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        out.push(f(
            S::FieldPlcsim,
            sims,
            if s.plcsim.is_empty() {
                Tone::Muted
            } else {
                Tone::Normal
            },
        ));
        let mut calls = tr(
            lang,
            S::CallsLine,
            &[
                ("total", &s.calls.total.to_string()),
                ("failed", &s.calls.failed.to_string()),
                ("running", &s.calls.in_flight.len().to_string()),
            ],
        );
        if let Some(c) = s.calls.in_flight.first() {
            calls.push_str("; ");
            calls.push_str(&tr(
                lang,
                S::RunningCall,
                &[
                    ("tool", &c.tool),
                    ("action", &c.action),
                    ("t", &duration(lang, ago_s(now_ms, c.since_ms))),
                ],
            ));
        }
        out.push(f(S::FieldCalls, calls, Tone::Normal));
        if let Some(e) = &s.last_error {
            out.push(f(
                S::FieldLastError,
                tr(
                    lang,
                    S::ErrorAgo,
                    &[
                        ("code", &e.code),
                        ("t", &duration(lang, ago_s(now_ms, e.at_ms))),
                        ("msg", &e.message),
                    ],
                ),
                Tone::Warn,
            ));
        }
        out.push(f(S::FieldRoots, s.allowed_roots.join("; "), Tone::Muted));
        out
    }
}

/// A small coloured label of a card header.
#[derive(Debug, Clone, PartialEq)]
pub struct Badge {
    pub text: String,
    pub tone: Tone,
    /// Longer explanation (tooltip).
    pub tip: String,
}

/// What a server is doing right now (the "Now" line of a card).
#[derive(Debug, Clone, PartialEq)]
pub enum Activity {
    Idle,
    /// The status file is not refreshed any more.
    Stale {
        secs: u64,
    },
    /// A tool call is running (the oldest one; `more` others run as well).
    Call {
        tool: String,
        action: String,
        secs: u64,
        more: usize,
    },
    /// An export (ADR-0021) is running.
    Export {
        plc: String,
        phase: String,
        done: u64,
        total: u64,
        eta_s: Option<u64>,
    },
    /// The server is stopping (ADR-0027).
    Stopping {
        phase: String,
        secs: u64,
    },
    /// The process ended but its status file is still there (orphan).
    Gone,
}

impl Activity {
    /// 0..=1 for an export with a known total.
    pub fn fraction(&self) -> Option<f32> {
        match self {
            Activity::Export { done, total, .. } if *total > 0 => {
                Some((*done as f32 / *total as f32).clamp(0.0, 1.0))
            }
            _ => None,
        }
    }

    /// The sentence of the "Now" line.
    pub fn text(&self, lang: Lang) -> String {
        match self {
            Activity::Idle => S::NowIdle.get(lang).to_owned(),
            Activity::Stale { secs } => tr(lang, S::Stale, &[("t", &duration(lang, *secs))]),
            Activity::Call {
                tool,
                action,
                secs,
                more,
            } => {
                let mut s = tr(
                    lang,
                    S::NowCall,
                    &[("tool", tool), ("action", action), ("t", &duration(lang, *secs))],
                );
                if *more > 0 {
                    s.push_str(&tr(lang, S::NowCallMore, &[("n", &more.to_string())]));
                }
                s
            }
            Activity::Stopping { phase, secs } => {
                let phase = match phase.as_str() {
                    "waiting_for_call" => S::PhaseWaiting.get(lang),
                    "closing_worker" => S::PhaseClosing.get(lang),
                    "exiting" => S::PhaseExiting.get(lang),
                    other => other,
                };
                tr(
                    lang,
                    S::NowStopping,
                    &[("phase", phase), ("t", &duration(lang, *secs))],
                )
            }
            Activity::Gone => S::NowGone.get(lang).to_owned(),
            Activity::Export { plc, done, total, .. } => tr(
                lang,
                S::NowExport,
                &[
                    ("plc", plc),
                    ("done", &done.to_string()),
                    ("total", &total.to_string()),
                ],
            ),
        }
    }

    /// Text inside the progress bar of an export: `40% · about 1 min left`.
    pub fn progress_text(&self, lang: Lang) -> Option<String> {
        let pct = (self.fraction()? * 100.0).round() as u32;
        let pct = pct.to_string();
        Some(match self {
            Activity::Export { eta_s: Some(t), .. } => tr(
                lang,
                S::NowExportEta,
                &[("pct", &pct), ("t", &duration(lang, *t))],
            ),
            Activity::Export { done: 0, .. } => tr(lang, S::NowExportEstimating, &[("pct", &pct)]),
            _ => tr(lang, S::NowExportPct, &[("pct", &pct)]),
        })
    }
}

/// The open project of a card.
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectView {
    /// File name without extension (`Plant`).
    pub name: String,
    /// The last folders and the file (`…\Automation\Plant\Plant.ap21`).
    pub short: String,
    pub full: String,
    pub unsaved: bool,
}

/// `C:\Users\u\Documents\Automation\Plant\Plant.ap21` -> `…\Automation\Plant\Plant.ap21` (the last
/// `keep` parts). Paths that are short enough stay as they are. Both separators are understood; the
/// one of the path is kept.
pub fn abbreviate_path(full: &str, keep: usize) -> String {
    let sep = if full.contains('\\') { '\\' } else { '/' };
    let parts: Vec<&str> = full.split(['\\', '/']).filter(|p| !p.is_empty()).collect();
    if parts.len() <= keep.max(1) {
        return full.to_owned();
    }
    let tail = parts[parts.len() - keep.max(1)..].join(&sep.to_string());
    format!("…{sep}{tail}")
}

fn mode_badge(lang: Lang, mode: &str) -> Badge {
    let (text, tone, tip) = match mode {
        "readonly" => (S::BadgeReadonly.get(lang), Tone::Normal, S::ModeReadonlyHelp),
        "edit" => (S::BadgeEdit.get(lang), Tone::Warn, S::ModeEditHelp),
        "online" => (S::BadgeOnline.get(lang), Tone::Bad, S::ModeOnlineHelp),
        other => {
            return Badge {
                text: other.to_owned(),
                tone: Tone::Muted,
                tip: String::new(),
            };
        }
    };
    Badge {
        text: text.to_owned(),
        tone,
        tip: tip.get(lang).to_owned(),
    }
}

impl ServerView {
    /// The agent's name without its version (`claude-code`), or "unknown agent".
    pub fn agent(&self, lang: Lang) -> String {
        self.status
            .as_ref()
            .ok()
            .and_then(|s| s.client.as_ref())
            .map(|c| c.name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| S::UnknownClient.get(lang).to_owned())
    }

    /// `PID 4242 · running for 2 min`.
    pub fn subtitle(&self, lang: Lang, now_ms: u64) -> String {
        let started = self.status.as_ref().map(|s| s.started_ms).unwrap_or(now_ms);
        tr(
            lang,
            S::CardSub,
            &[
                ("pid", &self.pid.to_string()),
                ("t", &duration(lang, ago_s(now_ms, started))),
            ],
        )
    }

    /// Mode, worker and TIA, in this order (plus "not responding" first for a stale server).
    pub fn badges(&self, lang: Lang) -> Vec<Badge> {
        let Ok(s) = &self.status else {
            let (text, tip) = if self.gone {
                (S::BadgeGone, S::BadgeGoneTip.get(lang).to_owned())
            } else {
                (S::BadgeStale, String::new())
            };
            return vec![Badge {
                text: text.get(lang).to_owned(),
                tone: Tone::Bad,
                tip,
            }];
        };
        let mut out = Vec::new();
        if self.gone {
            out.push(Badge {
                text: S::BadgeGone.get(lang).to_owned(),
                tone: Tone::Bad,
                tip: S::BadgeGoneTip.get(lang).to_owned(),
            });
        } else if self.liveness != Liveness::Live {
            out.push(Badge {
                text: S::BadgeStale.get(lang).to_owned(),
                tone: Tone::Bad,
                tip: tr(lang, S::Stale, &[("t", &duration(lang, self.age.as_secs()))]),
            });
        }
        if s.stopping.is_some() && !self.gone {
            out.push(Badge {
                text: S::BadgeStopping.get(lang).to_owned(),
                tone: Tone::Warn,
                tip: String::new(),
            });
        }
        if self.client_gone
            && let Some(p) = &s.parent
        {
            out.push(Badge {
                text: S::BadgeClientGone.get(lang).to_owned(),
                tone: Tone::Warn,
                tip: tr(
                    lang,
                    S::BadgeClientGoneTip,
                    &[("name", &p.name), ("pid", &p.pid.to_string())],
                ),
            });
        }
        out.push(mode_badge(lang, &s.mode));
        let (w, tone) = match s.worker.state.as_str() {
            "none" => (S::WBadgeNone.get(lang).to_owned(), Tone::Muted),
            "starting" => (S::WBadgeStarting.get(lang).to_owned(), Tone::Warn),
            "ready" => (S::WBadgeReady.get(lang).to_owned(), Tone::Good),
            "working" => (S::WBadgeWorking.get(lang).to_owned(), Tone::Good),
            "busy" => (S::WBadgeBusy.get(lang).to_owned(), Tone::Warn),
            "degraded" => (S::WBadgeDegraded.get(lang).to_owned(), Tone::Bad),
            "dead" => (S::WBadgeDead.get(lang).to_owned(), Tone::Bad),
            "unavailable" => (S::WBadgeUnavailable.get(lang).to_owned(), Tone::Bad),
            other => (tr(lang, S::WBadgeUnknown, &[("state", other)]), Tone::Warn),
        };
        out.push(Badge {
            text: w,
            tone,
            tip: self.worker_text(lang),
        });
        out.push(match &s.tia {
            None => Badge {
                text: S::TiaBadgeOff.get(lang).to_owned(),
                tone: Tone::Muted,
                tip: String::new(),
            },
            Some(t) => {
                let pid = t.pid.map(|p| p.to_string()).unwrap_or_else(|| "?".into());
                let key = match t.ui {
                    Some(true) => S::TiaBadgeUi,
                    Some(false) => S::TiaBadgeNoUi,
                    None => S::TiaBadge,
                };
                Badge {
                    text: tr(lang, key, &[("pid", &pid)]),
                    tone: Tone::Good,
                    tip: self.tia_text(lang),
                }
            }
        });
        out
    }

    fn worker_text(&self, lang: Lang) -> String {
        let Ok(s) = &self.status else {
            return String::new();
        };
        let detail = s.worker.detail.clone().unwrap_or_default();
        match s.worker.state.as_str() {
            "none" => S::WorkerNone.get(lang).to_owned(),
            "starting" => S::WorkerStarting.get(lang).to_owned(),
            "ready" => S::WorkerReady.get(lang).to_owned(),
            "working" => S::WorkerWorking.get(lang).to_owned(),
            "busy" => tr(lang, S::WorkerBusy, &[("detail", &detail)]),
            "degraded" => tr(lang, S::WorkerDegraded, &[("detail", &detail)]),
            "dead" => tr(lang, S::WorkerDead, &[("detail", &detail)]),
            "unavailable" => tr(lang, S::WorkerUnavailable, &[("detail", &detail)]),
            other => tr(lang, S::WorkerUnknown, &[("state", other)]),
        }
    }

    fn tia_text(&self, lang: Lang) -> String {
        let Some(t) = self.status.as_ref().ok().and_then(|s| s.tia.as_ref()) else {
            return S::TiaNotConnected.get(lang).to_owned();
        };
        let pid = t.pid.map(|p| p.to_string()).unwrap_or_else(|| "?".into());
        let mut v = if t.connection == "attached" {
            tr(lang, S::TiaAttached, &[("pid", &pid)])
        } else {
            tr(lang, S::TiaLaunched, &[("pid", &pid)])
        };
        if let Some(ui) = t.ui {
            v.push_str(", ");
            v.push_str(if ui {
                S::TiaUiYes.get(lang)
            } else {
                S::TiaUiNo.get(lang)
            });
        }
        v
    }

    /// The "Now" line: a running export first, then a running call, else idle.
    pub fn activity(&self, now_ms: u64) -> Activity {
        if self.gone {
            return Activity::Gone;
        }
        let Ok(s) = &self.status else {
            return Activity::Idle;
        };
        if self.liveness != Liveness::Live {
            return Activity::Stale {
                secs: self.age.as_secs(),
            };
        }
        if let Some(st) = &s.stopping {
            return Activity::Stopping {
                phase: st.phase.clone(),
                secs: ago_s(now_ms, st.since_ms),
            };
        }
        if let Some(e) = s.exports.iter().find(|e| e.running) {
            return Activity::Export {
                plc: e.plc.clone(),
                phase: e.phase.clone(),
                done: e.exported,
                total: e.to_export,
                eta_s: e.eta_s.map(|t| t.max(0.0) as u64),
            };
        }
        if let Some(c) = s.calls.in_flight.iter().min_by_key(|c| c.since_ms) {
            return Activity::Call {
                tool: c.tool.clone(),
                action: c.action.clone(),
                secs: ago_s(now_ms, c.since_ms),
                more: s.calls.in_flight.len() - 1,
            };
        }
        Activity::Idle
    }

    /// The open project, if any.
    pub fn project(&self) -> Option<ProjectView> {
        let p = self.status.as_ref().ok()?.project.as_ref()?;
        let path = Path::new(&p.path);
        let name = path
            .file_stem()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| p.path.clone());
        Some(ProjectView {
            name,
            short: abbreviate_path(&p.path, 3),
            full: p.path.clone(),
            unsaved: p.unsaved_changes,
        })
    }

    /// The secondary lines of a card (the collapsed "Details" section).
    pub fn details(&self, lang: Lang, now_ms: u64) -> Vec<Field> {
        let f = |label: S, value: String, tone: Tone| Field {
            label: label.get(lang).to_owned(),
            value,
            tone,
        };
        let Ok(s) = &self.status else {
            return self.fields(lang, now_ms);
        };
        let mut out = vec![
            f(S::FieldClient, self.client(lang), Tone::Normal),
            f(S::FieldPid, self.pid.to_string(), Tone::Normal),
        ];
        if let Some(p) = &s.parent {
            out.push(f(
                S::FieldParent,
                format!("{} (PID {})", p.name, p.pid),
                if self.client_gone {
                    Tone::Warn
                } else {
                    Tone::Normal
                },
            ));
        }
        if !s.version.is_empty() {
            out.push(f(S::FieldVersion, s.version.clone(), Tone::Normal));
        }
        let mode = match s.mode.as_str() {
            "readonly" => S::ModeReadonly.get(lang),
            "edit" => S::ModeEdit.get(lang),
            "online" => S::ModeOnline.get(lang),
            other => other,
        };
        out.push(f(S::FieldMode, mode.to_owned(), Tone::Normal));
        let strategy = match s.edit_strategy.as_str() {
            "direct" => S::StrategyDirect.get(lang),
            "copy" => S::StrategyCopy.get(lang),
            other => other,
        };
        out.push(f(S::FieldStrategy, strategy.to_owned(), Tone::Normal));
        out.push(f(S::FieldWorker, self.worker_text(lang), Tone::Normal));
        out.push(f(S::FieldTia, self.tia_text(lang), Tone::Normal));
        for e in s.exports.iter().filter(|e| !e.running) {
            out.push(f(
                S::FieldExport,
                tr(
                    lang,
                    S::ExportDone,
                    &[("plc", &e.plc), ("done", &e.exported.to_string())],
                ),
                Tone::Normal,
            ));
        }
        let sims = if s.plcsim.is_empty() {
            S::NoPlcsim.get(lang).to_owned()
        } else {
            s.plcsim
                .iter()
                .map(|p| match &p.state {
                    Some(st) => format!("{} ({st})", p.instance),
                    None => p.instance.clone(),
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        out.push(f(S::FieldPlcsim, sims, Tone::Normal));
        out.push(f(
            S::FieldCalls,
            tr(
                lang,
                S::CallsLine,
                &[
                    ("total", &s.calls.total.to_string()),
                    ("failed", &s.calls.failed.to_string()),
                    ("running", &s.calls.in_flight.len().to_string()),
                ],
            ),
            Tone::Normal,
        ));
        if let Some(e) = &s.last_error {
            out.push(f(
                S::FieldLastError,
                tr(
                    lang,
                    S::ErrorAgo,
                    &[
                        ("code", &e.code),
                        ("t", &duration(lang, ago_s(now_ms, e.at_ms))),
                        ("msg", &e.message),
                    ],
                ),
                Tone::Warn,
            ));
        }
        out.push(f(S::FieldRoots, s.allowed_roots.join("\n"), Tone::Normal));
        if !s.data_dir.is_empty() {
            out.push(f(S::FieldData, s.data_dir.clone(), Tone::Normal));
        }
        out
    }
}

/// Where a server stands with a PLC password (ADR-0023, amendment 2026-12-10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordAsk {
    /// The worker's password window is open now: the user types it there.
    WindowOpen { worker_pid: Option<u32> },
    /// A call with `interactive_password` runs: TIA Portal may ask later. Nothing to do yet.
    MayAsk,
    /// A call ended with `PASSWORD_REQUIRED`: the agent must repeat it with `interactive_password`.
    Required,
}

/// The password state of a server (`None`: no password item).
pub fn password_ask(s: &ServerStatus) -> Option<PasswordAsk> {
    if let Some(w) = &s.password_window {
        return Some(PasswordAsk::WindowOpen {
            worker_pid: w.worker_pid.or(s.worker.pid),
        });
    }
    if !s
        .attention
        .iter()
        .any(|a| a.kind == AttentionKind::PasswordPrompt)
    {
        return None;
    }
    if s.calls.in_flight.iter().any(|c| c.may_ask_password) {
        Some(PasswordAsk::MayAsk)
    } else {
        Some(PasswordAsk::Required)
    }
}

/// An attention item that is only information (shown quietly, no toast, not "needs you").
pub fn is_quiet(s: &ServerStatus, a: &Attention) -> bool {
    a.kind == AttentionKind::PasswordPrompt && password_ask(s) == Some(PasswordAsk::MayAsk)
}

/// Title and body of an attention item of server `s` (the password item depends on its state).
pub fn attention_text_of(lang: Lang, s: &ServerStatus, a: &Attention) -> (&'static str, &'static str) {
    if a.kind == AttentionKind::PasswordPrompt {
        let (t, b) = match password_ask(s) {
            Some(PasswordAsk::MayAsk) => (S::AttnPasswordWaitTitle, S::AttnPasswordWaitBody),
            Some(PasswordAsk::Required) => (S::AttnPasswordRequiredTitle, S::AttnPasswordRequiredBody),
            _ => (S::AttnPasswordTitle, S::AttnPasswordBody),
        };
        return (t.get(lang), b.get(lang));
    }
    attention_text(lang, a.kind)
}

/// Title and body of the notification for an attention kind.
pub fn attention_text(lang: Lang, kind: AttentionKind) -> (&'static str, &'static str) {
    let (t, b) = match kind {
        AttentionKind::OpennessApproval => (S::AttnApprovalTitle, S::AttnApprovalBody),
        AttentionKind::TiaDialog => (S::AttnDialogTitle, S::AttnDialogBody),
        AttentionKind::Confirmation => (S::AttnConfirmTitle, S::AttnConfirmBody),
        AttentionKind::Token => (S::AttnTokenTitle, S::AttnTokenBody),
        AttentionKind::PasswordPrompt => (S::AttnPasswordTitle, S::AttnPasswordBody),
        AttentionKind::Other => (S::AttnOtherTitle, S::AttnOtherBody),
    };
    (t.get(lang), b.get(lang))
}

/// What the tray shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Overall {
    pub servers: usize,
    /// The worst health, `None` without servers.
    pub worst: Option<Health>,
}

impl Overall {
    pub fn of(views: &[ServerView]) -> Overall {
        Overall {
            servers: views.len(),
            worst: views.iter().map(ServerView::health).max(),
        }
    }

    pub fn tooltip(&self, lang: Lang) -> String {
        match self.worst {
            None => S::TrayNone.get(lang).to_owned(),
            Some(Health::Attention) => S::TrayAttention.get(lang).to_owned(),
            Some(_) => tr(lang, S::TrayCount, &[("n", &self.servers.to_string())]),
        }
    }

    /// The headline of the summary bar and the count line under it:
    /// ("1 server needs you", "2 servers running").
    pub fn summary(views: &[ServerView], lang: Lang) -> (String, String) {
        let o = Overall::of(views);
        let count = |h: Health| views.iter().filter(|v| v.health() == h).count();
        let running = views.iter().filter(|v| !v.gone).count();
        let total = plural(lang, running, S::SumCountOne, S::SumCountMany);
        let head = match o.worst {
            None => {
                return (
                    S::SumNone.get(lang).to_owned(),
                    S::SumNoneHint.get(lang).to_owned(),
                );
            }
            Some(Health::Ok) => S::SumOk.get(lang).to_owned(),
            Some(Health::Working) => S::SumWorking.get(lang).to_owned(),
            Some(Health::Stale) if views.iter().all(|v| v.health() != Health::Stale || v.gone) => {
                plural(lang, count(Health::Stale), S::SumGoneOne, S::SumGoneMany)
            }
            Some(Health::Stale) => plural(lang, count(Health::Stale), S::SumStaleOne, S::SumStaleMany),
            Some(Health::Problem) => {
                plural(lang, count(Health::Problem), S::SumProblemOne, S::SumProblemMany)
            }
            Some(Health::Attention) => plural(
                lang,
                count(Health::Attention),
                S::SumAttentionOne,
                S::SumAttentionMany,
            ),
        };
        (head, total)
    }
}

/// Running processes: pid -> image name (`tia-mcp.exe`). One `tasklist` call on Windows (no window,
/// ADR-0027), `/proc` elsewhere.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcessTable(BTreeMap<u32, String>);

impl ProcessTable {
    /// The processes running now (`None`: cannot tell).
    pub fn snapshot() -> Option<ProcessTable> {
        if cfg!(windows) {
            let out = tia_mcp::spawn::command("tasklist")
                .args(["/FO", "CSV", "/NH"])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .ok()?;
            out.status
                .success()
                .then(|| ProcessTable::parse_tasklist(&String::from_utf8_lossy(&out.stdout)))
        } else {
            let mut t = BTreeMap::new();
            for e in std::fs::read_dir("/proc").ok()?.flatten() {
                if let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) {
                    let name = std::fs::read_to_string(e.path().join("comm")).unwrap_or_default();
                    t.insert(pid, name.trim().to_owned());
                }
            }
            Some(ProcessTable(t))
        }
    }

    /// `tasklist /FO CSV /NH` rows (`"image","pid",...`). The "no task" message is localized and has no
    /// CSV row, so only rows are looked at.
    pub fn parse_tasklist(text: &str) -> ProcessTable {
        ProcessTable(
            text.lines()
                .filter_map(|l| {
                    let cols: Vec<&str> = l.trim().split("\",\"").map(|c| c.trim_matches('"')).collect();
                    (cols.len() >= 2).then_some(())?;
                    Some((cols[1].parse::<u32>().ok()?, cols[0].to_owned()))
                })
                .collect(),
        )
    }

    pub fn from_pairs<'a>(pairs: impl IntoIterator<Item = (u32, &'a str)>) -> ProcessTable {
        ProcessTable(pairs.into_iter().map(|(p, n)| (p, n.to_owned())).collect())
    }

    /// Image name of `pid`, if it runs.
    pub fn image(&self, pid: u32) -> Option<&str> {
        self.0.get(&pid).map(String::as_str)
    }

    /// `pid` runs and its image is `expected` (a pid reused by another program does not count).
    pub fn runs_as(&self, pid: u32, expected: &str) -> bool {
        self.image(pid).is_some_and(|n| same_image(n, expected))
    }
}

/// The process list, refreshed by a background thread: the GUI never waits for `tasklist`.
#[derive(Debug, Clone)]
pub struct ProcWatch {
    latest: std::sync::Arc<std::sync::Mutex<Option<ProcessTable>>>,
}

impl ProcWatch {
    /// Start refreshing every `every` (the thread ends with the process).
    pub fn start(every: Duration) -> ProcWatch {
        let latest = std::sync::Arc::new(std::sync::Mutex::new(None));
        let w = std::sync::Arc::downgrade(&latest);
        std::thread::spawn(move || {
            loop {
                let t = ProcessTable::snapshot();
                let Some(l) = w.upgrade() else { break };
                *l.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = t;
                drop(l);
                std::thread::sleep(every);
            }
        });
        ProcWatch { latest }
    }

    /// The last list (`None` before the first one, or when it cannot be read).
    pub fn latest(&self) -> Option<ProcessTable> {
        self.latest
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

/// `Tia-MCP.exe` == `tia-mcp`; `/proc/<pid>/comm` is cut to 15 characters.
fn same_image(actual: &str, expected: &str) -> bool {
    let norm = |s: &str| {
        let s = s.trim().to_ascii_lowercase();
        s.strip_suffix(".exe").map(str::to_owned).unwrap_or(s)
    };
    let (a, e) = (norm(actual), norm(expected));
    !a.is_empty() && (a == e || (a.len() == 15 && e.starts_with(&a)))
}

/// File name of a path written by a server (`C:\x\tia-mcp.exe` -> `tia-mcp.exe`), on any platform.
fn file_name_of(path: &str) -> Option<&str> {
    path.rsplit(['\\', '/']).next().filter(|n| !n.is_empty())
}

/// Read the status folder (ADR-0024, ADR-0027). Files whose heartbeat is older than
/// [`status::ORPHAN_AFTER`] are removed (with a stop request left for them). A file whose process no
/// longer runs (`procs` says so) is kept and shown as an orphan ([`ServerView::gone`]) until it ages
/// out; `procs = None` (process list unavailable) only uses the heartbeat age.
pub fn scan(dir: &Path, now_ms: u64, procs: Option<&ProcessTable>) -> Vec<ServerView> {
    let mut out = Vec::new();
    for e in status::read_all(dir, now_ms) {
        if e.liveness == Liveness::Orphan {
            let _ = std::fs::remove_file(&e.path);
            let _ = std::fs::remove_file(status::stop_request_file(dir, e.pid));
            continue;
        }
        let s = e.status.as_ref().ok();
        let exe = s.and_then(|s| file_name_of(&s.exe)).unwrap_or("tia-mcp.exe");
        let gone = procs.is_some_and(|t| !t.runs_as(e.pid, exe));
        let client_gone = !gone
            && s.and_then(|s| s.parent.as_ref())
                .zip(procs)
                .is_some_and(|(p, t)| !t.runs_as(p.pid, &p.name));
        out.push(ServerView {
            pid: e.pid,
            path: e.path,
            status: e.status,
            age: e.age,
            liveness: e.liveness,
            gone,
            client_gone,
        });
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Stopping servers (ADR-0027)

/// Ask server `pid` to stop: a request file in the status folder that the server takes within 1 s.
pub fn request_stop(dir: &Path, pid: u32) -> Result<(), String> {
    status::request_stop(dir, pid).map_err(|e| e.to_string())
}

/// What a force stop of `v` may end: the server (its image is its own exe) and its worker (its image
/// is the worker program), checked against the running processes. Never a TIA Portal, never anything
/// else: a TIA Portal the server launched ends with its worker (the worker's job object).
pub fn force_targets(v: &ServerView, procs: &ProcessTable) -> Vec<(u32, String)> {
    let Ok(s) = &v.status else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let exe = file_name_of(&s.exe).unwrap_or("tia-mcp.exe");
    if procs.runs_as(v.pid, exe) {
        out.push((v.pid, exe.to_owned()));
    }
    if let (Some(pid), Some(program)) = (s.worker.pid, s.worker.program.as_deref().and_then(file_name_of))
        && procs.runs_as(pid, program)
    {
        out.push((pid, program.to_owned()));
    }
    out
}

/// End exactly `targets` (pid, image) at once: `taskkill /F /PID .. /PID ..` (no `/T`: no process
/// tree, only these pids).
pub fn force_stop(targets: &[(u32, String)]) -> Result<(), String> {
    if targets.is_empty() {
        return Ok(());
    }
    let mut c = if cfg!(windows) {
        let mut c = tia_mcp::spawn::command("taskkill");
        c.arg("/F");
        for (pid, _) in targets {
            c.arg("/PID").arg(pid.to_string());
        }
        c
    } else {
        let mut c = tia_mcp::spawn::command("kill");
        c.arg("-9").args(targets.iter().map(|(p, _)| p.to_string()));
        c
    };
    let out = c.stdin(Stdio::null()).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

/// Remove an orphan's files (status file and a pending stop request).
pub fn remove_entry(v: &ServerView) {
    let _ = std::fs::remove_file(&v.path);
    if let Some(dir) = v.path.parent() {
        let _ = std::fs::remove_file(status::stop_request_file(dir, v.pid));
    }
}

/// Title and body of the confirmation of a stop.
pub fn stop_confirm_text(lang: Lang, v: &ServerView) -> (String, String) {
    let title = tr(lang, S::StopTitle, &[("pid", &v.pid.to_string())]);
    let mut body = S::StopBody.get(lang).to_owned();
    if let Ok(s) = &v.status {
        let launched = s.tia.as_ref().is_some_and(|t| t.connection == "launched");
        if let Some(p) = s.project.as_ref().filter(|p| p.unsaved_changes && launched) {
            // ADR-0027: a headless TIA Portal does not outlive the server: say before the stop that the changes go.
            let headless = s.tia.as_ref().is_some_and(|t| t.ui == Some(false));
            let text = if headless {
                S::StopBodyUnsavedLost
            } else {
                S::StopBodyUnsaved
            };
            body.push_str("\n\n");
            body.push_str(&tr(lang, text, &[("project", &p.path)]));
        } else if launched && s.tia.as_ref().is_some_and(|t| t.ui != Some(false)) {
            // ADR-0027 amendment 2026-12-10: a TIA Portal with user interface is never closed by the server.
            body.push_str("\n\n");
            body.push_str(S::StopBodyUiOpen.get(lang));
        }
        if let Some(c) = s.calls.in_flight.first() {
            body.push_str("\n\n");
            body.push_str(&tr(
                lang,
                S::StopBodyBusy,
                &[("tool", &c.tool), ("action", &c.action)],
            ));
        }
    }
    (title, body)
}

/// Title and body of the confirmation of a force stop.
pub fn force_confirm_text(lang: Lang, v: &ServerView) -> (String, String) {
    let worker = v
        .status
        .as_ref()
        .ok()
        .and_then(|s| {
            let pid = s.worker.pid?;
            let name = s
                .worker
                .program
                .as_deref()
                .and_then(file_name_of)
                .unwrap_or("worker");
            Some(format!("{name}, PID {pid}"))
        })
        .unwrap_or_else(|| S::ForceNoWorker.get(lang).to_owned());
    let pid = v.pid.to_string();
    (
        tr(lang, S::ForceTitle, &[("pid", &pid)]),
        tr(lang, S::ForceBody, &[("pid", &pid), ("worker", &worker)]),
    )
}

/// Title and body of the notification when a stop the user asked for has finished (`report`: the
/// server's `<pid>.stopped.json`, if it wrote one).
pub fn stopped_text(lang: Lang, pid: u32, report: Option<&StopReport>) -> (String, String) {
    let mut body = tr(lang, S::StoppedBody, &[("pid", &pid.to_string())]);
    if let Some(r) = report {
        if r.busy_timeout {
            body.push(' ');
            body.push_str(S::StoppedBusy.get(lang));
        }
        if let Some(t) = &r.tia {
            let tia = t.pid.map_or_else(|| "?".to_owned(), |p| p.to_string());
            let project = t.project.as_deref().unwrap_or("-");
            let v = [("tia", tia.as_str()), ("project", project)];
            body.push(' ');
            body.push_str(&match t.left.as_str() {
                "kept_open" if t.unsaved_unknown => tr(lang, S::StoppedKeptOpenUnknown, &v),
                tia_mcp::lifetime::LEFT_UNSAVED_LOST if t.unsaved_unknown => {
                    tr(lang, S::StoppedUnsavedUnknownLost, &v)
                }
                "kept_open" if t.unsaved_changes => tr(lang, S::StoppedKeptOpen, &v),
                "kept_open" => tr(lang, S::StoppedKeptOpenClean, &v),
                tia_mcp::lifetime::LEFT_UNSAVED_LOST => tr(lang, S::StoppedUnsavedLost, &v),
                "closed" | "exited" => tr(lang, S::StoppedClosed, &v),
                "detached" => tr(lang, S::StoppedDetached, &v),
                _ => tr(lang, S::StoppedTiaUnknown, &v),
            });
        }
    }
    (S::StoppedTitle.get(lang).to_owned(), body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tia_mcp::status::{
        Attention, CallStats, ClientInfo, ExportStatus, InFlight, LastError, PlcsimStatus, ProjectStatus,
        TiaStatus, WorkerStatus, write_status,
    };

    fn sample(now: u64) -> ServerStatus {
        ServerStatus {
            schema: 1,
            pid: 4242,
            started_ms: now - 125_000,
            updated_ms: now,
            client: Some(ClientInfo {
                name: "claude-code".into(),
                version: Some("2.1".into()),
            }),
            mode: "edit".into(),
            edit_strategy: "direct".into(),
            data_dir: "C:/Users/u/AppData/Local/tia-mcp".into(),
            allowed_roots: vec![
                "C:/Users/u/Documents/Automation".into(),
                "C:/Users/u/AppData/Local/tia-mcp".into(),
            ],
            worker: WorkerStatus {
                state: "ready".into(),
                detail: None,
                program: Some("Worker.V21.exe".into()),
                pid: Some(5150),
            },
            tia: Some(TiaStatus {
                connection: "launched".into(),
                pid: Some(777),
                ui: Some(true),
            }),
            project: Some(ProjectStatus {
                path: "C:/p/Plant.ap21".into(),
                unsaved_changes: true,
            }),
            exports: vec![ExportStatus {
                plc: "PLC_1".into(),
                phase: "exporting".into(),
                exported: 40,
                to_export: 100,
                eta_s: Some(90.0),
                running: true,
                ..ExportStatus::default()
            }],
            plcsim: vec![PlcsimStatus {
                instance: "sim1".into(),
                state: Some("run".into()),
            }],
            calls: CallStats {
                total: 7,
                failed: 1,
                in_flight: vec![InFlight {
                    tool: "tia_code".into(),
                    action: "export".into(),
                    since_ms: now - 5_000,
                    may_ask_password: false,
                }],
            },
            last_error: Some(LastError {
                at_ms: now - 60_000,
                tool: "tia_blocks".into(),
                action: "compile".into(),
                code: "COMPILE_FAILED".into(),
                message: "2 errors".into(),
            }),
            ..ServerStatus::default()
        }
    }

    fn view(s: ServerStatus, liveness: Liveness) -> ServerView {
        ServerView {
            pid: s.pid,
            path: PathBuf::from("x.json"),
            status: Ok(s),
            age: Duration::from_secs(20),
            liveness,
            gone: false,
            client_gone: false,
        }
    }

    #[test]
    fn card_shows_everything_the_user_asked_for() {
        let now = 10_000_000;
        let v = view(sample(now), Liveness::Live);
        assert_eq!(v.health(), Health::Working);
        assert_eq!(v.title(Lang::En), "Server PID 4242 - claude-code 2.1");
        let text: Vec<String> = v
            .fields(Lang::En, now)
            .iter()
            .map(|f| format!("{}: {}", f.label, f.value))
            .collect();
        let all = text.join("\n");
        for want in [
            "Coding agent: claude-code 2.1 (running for 2 min)",
            "Mode: edit (edit)",
            "Worker: ready",
            "TIA Portal: launched by the server, PID 777, with user interface",
            "Project: C:/p/Plant.ap21 - UNSAVED changes",
            "Export: PLC_1: 40/100 blocks (exporting), about 1 min left",
            "PLCSIM: sim1 (run)",
            "Calls: 7 total, 1 failed, 1 running; running: tia_code export (for 5 s)",
            "Last error: COMPILE_FAILED (1 min ago): 2 errors",
        ] {
            assert!(all.contains(want), "missing {want:?} in\n{all}");
        }
        assert_eq!(
            v.project_root(),
            Some(PathBuf::from("C:/Users/u/Documents/Automation"))
        );
        // Italian stays selectable.
        let it = v.fields(Lang::It, now);
        assert!(it.iter().any(|f| f.value.contains("modifiche NON salvate")));
    }

    #[test]
    fn health_order_and_tray() {
        let now = 10_000_000;
        let mut idle = sample(now);
        idle.calls.in_flight.clear();
        idle.exports.clear();
        let idle = view(idle, Liveness::Live);
        assert_eq!(idle.health(), Health::Ok);
        let mut att = sample(now);
        att.attention.push(Attention {
            kind: AttentionKind::OpennessApproval,
            message: "m".into(),
            since_ms: now,
            ..Attention::default()
        });
        let att = view(att, Liveness::Live);
        assert_eq!(att.health(), Health::Attention);
        let mut bad = sample(now);
        bad.worker.state = "degraded".into();
        bad.calls.in_flight.clear();
        assert_eq!(view(bad, Liveness::Live).health(), Health::Problem);
        let stale = view(sample(now), Liveness::Stale);
        assert_eq!(stale.health(), Health::Stale);
        assert!(stale.fields(Lang::En, now)[0].value.contains("has not updated"));
        let o = Overall::of(&[idle.clone(), att]);
        assert_eq!(o.worst, Some(Health::Attention));
        assert_eq!(o.tooltip(Lang::En), "tia-mcp: your action is needed");
        assert_eq!(o.tooltip(Lang::It), "tia-mcp: serve il tuo intervento");
        assert_eq!(
            Overall::of(&[idle]).tooltip(Lang::En),
            "tia-mcp: 1 server(s) running"
        );
        assert_eq!(Overall::of(&[]).tooltip(Lang::En), "tia-mcp: no server running");
        for k in [
            AttentionKind::OpennessApproval,
            AttentionKind::TiaDialog,
            AttentionKind::Confirmation,
            AttentionKind::Token,
            AttentionKind::PasswordPrompt,
            AttentionKind::Other,
        ] {
            let (t, b) = attention_text(Lang::En, k);
            assert!(!t.is_empty() && !b.is_empty());
        }
        assert!(
            attention_text(Lang::En, AttentionKind::PasswordPrompt)
                .0
                .contains("password")
        );
    }

    /// ADR-0023 amendment 2026-12-10: a call that only MAY ask for a password is work in progress
    /// (no "needs you", no toast); an open window needs the user; after PASSWORD_REQUIRED the user
    /// must tell the agent.
    #[test]
    fn password_states_drive_health_and_texts() {
        let now = 10_000_000;
        let mut s = sample(now);
        s.attention.push(Attention {
            kind: AttentionKind::PasswordPrompt,
            since_ms: now - 5000,
            ..Attention::default()
        });
        s.calls.in_flight[0].may_ask_password = true;
        let v = view(s.clone(), Liveness::Live);
        assert_eq!(password_ask(&s), Some(PasswordAsk::MayAsk));
        assert_eq!(v.health(), Health::Working);
        assert!(
            attention_text_of(Lang::En, &s, &s.attention[0])
                .0
                .contains("may ask")
        );
        s.password_window = Some(tia_mcp::status::PasswordWindow {
            since_ms: now - 1000,
            worker_pid: Some(77),
        });
        assert_eq!(
            password_ask(&s),
            Some(PasswordAsk::WindowOpen { worker_pid: Some(77) })
        );
        assert_eq!(view(s.clone(), Liveness::Live).health(), Health::Attention);
        assert!(
            attention_text_of(Lang::En, &s, &s.attention[0])
                .1
                .contains("password window")
        );
        s.password_window = None;
        s.calls.in_flight.clear();
        assert_eq!(password_ask(&s), Some(PasswordAsk::Required));
        assert_eq!(view(s.clone(), Liveness::Live).health(), Health::Attention);
        assert!(
            attention_text_of(Lang::En, &s, &s.attention[0])
                .1
                .contains("interactive_password")
        );
        s.attention.clear();
        assert_eq!(password_ask(&s), None);
    }

    /// ADR-0027 (request D): a status file whose process is gone is shown as an orphan until its
    /// heartbeat ages out, then removed automatically; a pid reused by another program counts as gone.
    #[test]
    fn scan_shows_orphans_until_they_age_out() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path();
        let now = status::now_ms();
        let mut live = sample(now);
        live.pid = 1;
        live.parent = Some(tia_mcp::status::ParentInfo {
            pid: 900,
            name: "claude.exe".into(),
        });
        let mut stale_alive = sample(now - 30_000);
        stale_alive.pid = 2;
        let mut dead = sample(now - 5_000);
        dead.pid = 3;
        let mut reused = sample(now);
        reused.pid = 5;
        let mut orphan = sample(now - 600_000);
        orphan.pid = 4;
        for s in [&live, &stale_alive, &dead, &reused, &orphan] {
            write_status(dir, s).unwrap();
        }
        status::request_stop(dir, 4).unwrap();
        let procs = ProcessTable::from_pairs([
            (1, "tia-mcp.exe"),
            (2, "TIA-MCP.EXE"),
            (5, "notepad.exe"),
            (900, "claude.exe"),
        ]);
        let views = scan(dir, now, Some(&procs));
        let pids: Vec<(u32, bool)> = views.iter().map(|v| (v.pid, v.gone)).collect();
        assert_eq!(pids, [(1, false), (2, false), (3, true), (5, true)]);
        assert!(!dir.join("4.json").exists(), "aged out: removed");
        assert!(!status::stop_request_file(dir, 4).exists());
        assert!(dir.join("3.json").exists(), "the orphan stays visible for now");
        let orphan_view = &views[2];
        assert_eq!(orphan_view.health(), Health::Stale);
        assert_eq!(orphan_view.activity(now), Activity::Gone);
        assert_eq!(orphan_view.badges(Lang::En)[0].text, "Ended (orphan)");
        assert!(!views[0].client_gone);
        // The client of server 1 is gone.
        let procs = ProcessTable::from_pairs([(1, "tia-mcp.exe"), (900, "other.exe")]);
        let views = scan(dir, now, Some(&procs));
        assert!(views[0].client_gone);
        assert!(views[0].badges(Lang::En).iter().any(|b| b.text == "Client gone"));
        assert!(
            views[0]
                .details(Lang::En, now)
                .iter()
                .any(|f| f.value == "claude.exe (PID 900)")
        );
        // Process list unavailable: only the heartbeat counts.
        assert!(scan(dir, now, None).iter().all(|v| !v.gone));
        // Removing an orphan by hand.
        remove_entry(&scan(dir, now, Some(&procs))[2]);
        assert!(!dir.join("3.json").exists());
        // Missing folder: nothing.
        assert!(scan(&dir.join("nope"), now, None).is_empty());
    }

    #[test]
    fn tasklist_rows() {
        let text = "\"tia-mcp.exe\",\"4242\",\"Console\",\"1\",\"12.345 K\"\r\n\"Worker.V21.exe\",\"77\",\"Console\",\"1\",\"9 K\"\r\nINFORMAZIONI: nessuna attività";
        let t = ProcessTable::parse_tasklist(text);
        assert_eq!(t.image(4242), Some("tia-mcp.exe"));
        assert!(t.runs_as(77, "worker.v21.exe") && t.runs_as(4242, "tia-mcp"));
        assert!(!t.runs_as(42, "tia-mcp.exe"));
        assert!(!t.runs_as(77, "tia-mcp.exe"));
        assert!(same_image("tia-mcp-control", "tia-mcp-control.exe"));
        assert!(same_image("Worker.V21.exe", "Worker.V21.exe"));
        let own = std::env::current_exe().unwrap();
        let own = own.file_name().unwrap().to_str().unwrap();
        let snap = ProcessTable::snapshot().expect("process list");
        assert!(snap.runs_as(std::process::id(), own), "{own}");
    }

    /// Force stop ends exactly the server and its worker, checked by image name; the confirmation
    /// and the outcome say what happens to TIA Portal.
    #[test]
    fn stop_and_force_stop_texts_and_targets() {
        let now = 10_000_000;
        let mut s = sample(now);
        s.exe = r"C:\Tools\tia-mcp\tia-mcp.exe".into();
        s.worker.program = Some(r"C:\Users\u\AppData\Local\tia-mcp\workers\V21\Worker.V21.exe".into());
        let v = view(s, Liveness::Live);
        let procs = ProcessTable::from_pairs([
            (4242, "tia-mcp.exe"),
            (5150, "Worker.V21.exe"),
            (777, "Siemens.Automation.Portal.exe"),
        ]);
        assert_eq!(
            force_targets(&v, &procs),
            [
                (4242, "tia-mcp.exe".to_owned()),
                (5150, "Worker.V21.exe".to_owned())
            ]
        );
        // A reused worker pid is not ended; TIA Portal (777) never is.
        let procs = ProcessTable::from_pairs([(4242, "tia-mcp.exe"), (5150, "chrome.exe")]);
        assert_eq!(force_targets(&v, &procs), [(4242, "tia-mcp.exe".to_owned())]);
        assert!(force_stop(&[]).is_ok());

        let (title, body) = stop_confirm_text(Lang::En, &v);
        assert_eq!(title, "Stop server PID 4242?");
        assert!(body.contains("C:/p/Plant.ap21 has unsaved changes"), "{body}");
        assert!(
            body.contains("will stay open") && !body.contains("LOST"),
            "{body}"
        );
        assert!(body.contains("tia_code · export"), "{body}");
        // Headless + unsaved: the confirmation says the changes will be lost, before the stop.
        let mut headless = v.clone();
        if let Ok(s) = headless.status.as_mut() {
            s.tia.as_mut().unwrap().ui = Some(false);
        }
        let (_, body) = stop_confirm_text(Lang::En, &headless);
        assert!(
            body.contains("WITHOUT user interface") && body.contains("LOST"),
            "{body}"
        );
        assert!(!body.contains("will stay open"), "{body}");
        let (title, body) = force_confirm_text(Lang::En, &v);
        assert!(
            title.contains("4242") && body.contains("Worker.V21.exe, PID 5150"),
            "{body}"
        );
        assert!(body.contains("LOST"), "{body}");
        let (_, it) = force_confirm_text(Lang::It, &v);
        assert!(it.contains("PERSE"), "{it}");

        let report = StopReport {
            pid: 4242,
            reason: tia_mcp::lifetime::StopReason::StopRequest,
            tia: Some(tia_mcp::lifetime::TiaLeft {
                pid: Some(777),
                connection: "launched".into(),
                project: Some("C:/p/Plant.ap21".into()),
                left: "kept_open".into(),
                unsaved_changes: true,
                unsaved_unknown: false,
            }),
            ..StopReport::default()
        };
        let (title, body) = stopped_text(Lang::En, 4242, Some(&report));
        assert_eq!(title, "tia-mcp server stopped");
        assert!(
            body.contains("still OPEN") && body.contains("Plant.ap21"),
            "{body}"
        );
        // ADR-0027: a headless TIA Portal with unsaved changes is closed and the changes are lost; the app says so.
        let mut lost = report.clone();
        lost.tia.as_mut().unwrap().left = tia_mcp::lifetime::LEFT_UNSAVED_LOST.into();
        let (_, body) = stopped_text(Lang::En, 4242, Some(&lost));
        assert!(
            body.contains("LOST") && body.contains("Plant.ap21") && !body.contains("OPEN"),
            "{body}"
        );
        let (_, body) = stopped_text(Lang::It, 4242, Some(&lost));
        assert!(body.contains("PERSE"), "{body}");
        // ADR-0027 amendment 2026-12-10: a UI TIA Portal without unsaved changes stays open too, and the app says why.
        let mut clean = report.clone();
        clean.tia.as_mut().unwrap().unsaved_changes = false;
        let (_, body) = stopped_text(Lang::En, 4242, Some(&clean));
        assert!(
            body.contains("still OPEN") && body.contains("never closes") && !body.contains("unsaved"),
            "{body}"
        );
        let (_, body) = stopped_text(Lang::It, 4242, Some(&clean));
        assert!(body.contains("non chiude mai"), "{body}");
        // Field log 2026-12-15: the modified state could not be read (disposed project): unknown, never "has unsaved changes".
        let mut unknown = report.clone();
        let t = unknown.tia.as_mut().unwrap();
        t.unsaved_changes = false;
        t.unsaved_unknown = true;
        let (_, body) = stopped_text(Lang::En, 4242, Some(&unknown));
        assert!(
            body.contains("still OPEN")
                && body.contains("is unknown")
                && !body.contains("OPEN: C:/p/Plant.ap21 has unsaved changes")
                && !body.contains("Save it in TIA Portal"),
            "{body}"
        );
        let (_, body) = stopped_text(Lang::It, 4242, Some(&unknown));
        assert!(body.contains("non è noto"), "{body}");
        unknown.tia.as_mut().unwrap().left = tia_mcp::lifetime::LEFT_UNSAVED_LOST.into();
        let (_, body) = stopped_text(Lang::En, 4242, Some(&unknown));
        assert!(body.contains("unknown") && body.contains("if any"), "{body}");
        let mut saved = v.clone();
        if let Ok(s) = saved.status.as_mut() {
            s.project.as_mut().unwrap().unsaved_changes = false;
        }
        let (_, body) = stop_confirm_text(Lang::En, &saved);
        assert!(
            body.contains("(with user interface) will stay open") && body.contains("always stays open"),
            "{body}"
        );
        let (_, body) = stopped_text(Lang::En, 4242, None);
        assert_eq!(body, "Server PID 4242 has stopped.");

        // Stopping: badge and "Now" line.
        let mut s = sample(now);
        s.stopping = Some(tia_mcp::status::Stopping {
            since_ms: now - 3_000,
            reason: "stop_request".into(),
            phase: "waiting_for_call".into(),
        });
        let v = view(s, Liveness::Live);
        assert!(v.badges(Lang::En).iter().any(|b| b.text == "Stopping"));
        assert_eq!(
            v.activity(now).text(Lang::En),
            "Stopping: waiting for the running call to end (3 s)"
        );
    }

    #[test]
    fn card_model_for_the_redesigned_window() {
        let now = 10_000_000;
        let v = view(sample(now), Liveness::Live);
        assert_eq!(v.agent(Lang::En), "claude-code");
        assert_eq!(v.subtitle(Lang::En, now), "PID 4242 · running for 2 min");
        let badges: Vec<(String, Tone)> = v.badges(Lang::En).into_iter().map(|b| (b.text, b.tone)).collect();
        assert_eq!(
            badges,
            [
                ("Edit".to_owned(), Tone::Warn),
                ("Worker ready".to_owned(), Tone::Good),
                ("TIA 777 · UI".to_owned(), Tone::Good),
            ]
        );
        // The export wins over the running call.
        let a = v.activity(now);
        assert_eq!(a.text(Lang::En), "Exporting PLC_1 · 40 of 100 blocks");
        assert_eq!(a.fraction(), Some(0.4));
        assert_eq!(a.progress_text(Lang::En).unwrap(), "40% · about 1 min left");
        let start = Activity::Export {
            plc: "PLC_1".into(),
            phase: "exporting".into(),
            done: 0,
            total: 5,
            eta_s: None,
        };
        assert_eq!(
            start.progress_text(Lang::En).unwrap(),
            "0% · estimating the time left"
        );
        let p = v.project().unwrap();
        assert_eq!((p.name.as_str(), p.unsaved), ("Plant", true));
        // Details: secondary facts, no project / export-in-progress duplicates.
        let d: Vec<String> = v.details(Lang::En, now).iter().map(|f| f.label.clone()).collect();
        for want in [
            "Process",
            "Strategy",
            "PLCSIM",
            "Calls",
            "Last error",
            "Allowed folders",
        ] {
            assert!(d.iter().any(|l| l == want), "{want} in {d:?}");
        }
        let mut s = sample(now);
        s.exports.clear();
        let call = view(s.clone(), Liveness::Live).activity(now);
        assert_eq!(call.text(Lang::En), "Running tia_code · export (5 s)");
        assert_eq!(call.fraction(), None);
        s.calls.in_flight.clear();
        s.tia = None;
        s.mode = "readonly".into();
        let idle = view(s, Liveness::Live);
        assert_eq!(idle.activity(now), Activity::Idle);
        assert_eq!(idle.activity(now).text(Lang::En), "Idle · waiting for the agent");
        let b = idle.badges(Lang::En);
        assert_eq!(b[0].text, "Read only");
        assert_eq!(b[2].text, "TIA not connected");
        let stale = view(sample(now), Liveness::Stale);
        assert_eq!(stale.badges(Lang::En)[0].text, "Not responding");
        assert!(matches!(stale.activity(now), Activity::Stale { secs: 20 }));
        // Italian on request.
        assert_eq!(v.badges(Lang::It)[0].text, "Modifica");
    }

    #[test]
    fn paths_are_abbreviated_from_the_left() {
        assert_eq!(
            abbreviate_path(r"C:\Users\u\Documents\Automation\Plant\Plant.ap21", 3),
            r"…\Automation\Plant\Plant.ap21"
        );
        assert_eq!(abbreviate_path("/home/u/a/b/P.ap21", 2), "…/b/P.ap21");
        assert_eq!(abbreviate_path("C:/p/Plant.ap21", 3), "C:/p/Plant.ap21");
        assert_eq!(abbreviate_path("", 3), "");
    }

    #[test]
    fn summary_sentence() {
        let now = 10_000_000;
        let mut idle = sample(now);
        idle.calls.in_flight.clear();
        idle.exports.clear();
        let idle = view(idle, Liveness::Live);
        let busy = view(sample(now), Liveness::Live);
        let mut att = sample(now);
        att.attention.push(Attention {
            kind: AttentionKind::TiaDialog,
            ..Attention::default()
        });
        let att = view(att, Liveness::Live);
        assert_eq!(Overall::summary(&[], Lang::En).0, "No server running");
        assert_eq!(
            Overall::summary(std::slice::from_ref(&idle), Lang::En),
            ("All good".to_owned(), "1 server running".to_owned())
        );
        assert_eq!(
            Overall::summary(&[idle.clone(), busy.clone()], Lang::En),
            ("Working".to_owned(), "2 servers running".to_owned())
        );
        assert_eq!(
            Overall::summary(&[idle, busy, att], Lang::En).0,
            "1 server needs you"
        );
    }
}
