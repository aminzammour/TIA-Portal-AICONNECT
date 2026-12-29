//! The window process (eframe / egui): summary bar, server cards, guided setup, log, settings.
//!
//! Look: one accent colour (the blue of the icon), neutral surfaces, state colours that always come
//! with an icon or a word (never colour alone), light and dark palettes (the theme follows Windows
//! unless the user picks one). Text uses the fonts installed with Windows (no font is embedded).

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontFamily, FontId, Layout, Margin, RichText, Sense, Stroke,
    Vec2, pos2, vec2,
};
use tia_mcp::client_config::Scope;
use tia_mcp::discover::RealProbe;
use tia_mcp::setup::{Report, Status};
use tia_mcp_control::i18n::{Lang, S, duration, tr};
use tia_mcp_control::icon::{self, Variant};
use tia_mcp_control::instance::{self, InstanceLock};
use tia_mcp_control::logview::{self, Level};
use tia_mcp_control::paths::{Paths, Settings, Theme, server_exe_next_to};
use tia_mcp_control::policy::{self, Defaults, Pending, PendingState, TargetInput, TargetKind, Want};
use tia_mcp_control::servers::{self, Activity, Badge, Health, Overall, ServerView, Tone};
use tia_mcp_control::wizard::{self, Action, CachedProbe, Choices};
use tia_mcp_control::{VERSION, autostart, open_in_explorer, open_in_notepad, shell};
use tia_policy::{EditStrategy, Mode};

use super::{Args, Tab};

const SCAN_EVERY: Duration = Duration::from_secs(1);
const LOG_EVERY: Duration = Duration::from_secs(2);
const STEPS: usize = 7;
/// Width of the label column of cards.
const LABEL_W: f32 = 96.0;

type Probe = CachedProbe<RealProbe>;

// -------------------------------------------------------------------------------------------------
// Palette and style

/// Colours of one theme.
#[derive(Clone, Copy)]
struct Pal {
    bg: Color32,
    surface: Color32,
    surface2: Color32,
    code_bg: Color32,
    border: Color32,
    text: Color32,
    weak: Color32,
    accent: Color32,
    good: Color32,
    warn: Color32,
    bad: Color32,
    attn: Color32,
    info: Color32,
}

fn rgb(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

fn pal(dark: bool) -> Pal {
    if dark {
        Pal {
            bg: Color32::from_rgb(19, 21, 26),
            surface: Color32::from_rgb(29, 32, 38),
            surface2: Color32::from_rgb(40, 44, 52),
            code_bg: Color32::from_rgb(14, 16, 20),
            border: Color32::from_rgb(52, 57, 66),
            text: Color32::from_rgb(230, 233, 237),
            weak: Color32::from_rgb(152, 160, 172),
            accent: Color32::from_rgb(77, 141, 247),
            good: Color32::from_rgb(74, 214, 120),
            warn: Color32::from_rgb(245, 190, 60),
            bad: Color32::from_rgb(248, 113, 113),
            attn: Color32::from_rgb(251, 146, 60),
            info: Color32::from_rgb(96, 165, 250),
        }
    } else {
        Pal {
            bg: Color32::from_rgb(243, 244, 247),
            surface: Color32::WHITE,
            surface2: Color32::from_rgb(236, 238, 242),
            code_bg: Color32::from_rgb(247, 248, 250),
            border: Color32::from_rgb(218, 222, 228),
            text: Color32::from_rgb(28, 32, 38),
            weak: Color32::from_rgb(90, 99, 112),
            accent: rgb(icon::ACCENT),
            good: Color32::from_rgb(21, 128, 61),
            warn: Color32::from_rgb(161, 98, 7),
            bad: Color32::from_rgb(185, 28, 28),
            attn: Color32::from_rgb(194, 65, 12),
            info: Color32::from_rgb(29, 78, 216),
        }
    }
}

impl Pal {
    fn of(ui: &egui::Ui) -> Pal {
        pal(ui.visuals().dark_mode)
    }

    fn tone(&self, t: Tone) -> Color32 {
        match t {
            Tone::Normal => self.text,
            Tone::Good => self.good,
            Tone::Warn => self.warn,
            Tone::Bad => self.bad,
            Tone::Muted => self.weak,
        }
    }

    fn health(&self, h: Option<Health>) -> Color32 {
        match h {
            None => self.weak,
            Some(Health::Ok) => self.good,
            Some(Health::Working) => self.info,
            Some(Health::Stale) => self.warn,
            Some(Health::Problem) => self.bad,
            Some(Health::Attention) => self.attn,
        }
    }

    /// A light tint of `c` on the card surface.
    fn tint(&self, c: Color32, strength: f32) -> Color32 {
        let s = self.surface;
        let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * strength).round() as u8;
        Color32::from_rgb(mix(s.r(), c.r()), mix(s.g(), c.g()), mix(s.b(), c.b()))
    }
}

const SEMIBOLD: &str = "semibold";

fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
}

fn heading(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).font(semibold(size))
}

fn apply_style(ctx: &egui::Context) {
    for (theme, dark) in [(egui::Theme::Dark, true), (egui::Theme::Light, false)] {
        let p = pal(dark);
        ctx.style_mut_of(theme, |s| {
            use egui::TextStyle as T;
            s.text_styles = [
                (T::Heading, FontId::new(20.0, FontFamily::Name(SEMIBOLD.into()))),
                (T::Body, FontId::proportional(14.0)),
                (T::Button, FontId::proportional(14.0)),
                (T::Small, FontId::proportional(12.0)),
                (T::Monospace, FontId::monospace(13.0)),
            ]
            .into();
            s.spacing.item_spacing = vec2(8.0, 6.0);
            s.spacing.button_padding = vec2(12.0, 5.0);
            s.spacing.interact_size.y = 28.0;
            s.spacing.icon_width = 16.0;
            let v = &mut s.visuals;
            *v = if dark {
                egui::Visuals::dark()
            } else {
                egui::Visuals::light()
            };
            v.panel_fill = p.bg;
            v.window_fill = p.surface;
            v.extreme_bg_color = if dark { p.code_bg } else { p.surface2 };
            v.faint_bg_color = p.surface2;
            v.hyperlink_color = p.accent;
            v.selection.bg_fill = p.accent.gamma_multiply(if dark { 0.45 } else { 0.25 });
            v.selection.stroke = Stroke::new(1.0, p.accent);
            v.window_corner_radius = CornerRadius::same(10);
            v.override_text_color = None;
            let r = CornerRadius::same(7);
            for w in [
                &mut v.widgets.noninteractive,
                &mut v.widgets.inactive,
                &mut v.widgets.hovered,
                &mut v.widgets.active,
                &mut v.widgets.open,
            ] {
                w.corner_radius = r;
            }
            v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
            v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
            v.widgets.inactive.weak_bg_fill = p.surface2;
            v.widgets.inactive.bg_fill = p.surface2;
            v.widgets.inactive.bg_stroke = Stroke::new(1.0, p.border);
            v.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text);
            let hover = p.tint(p.accent, 0.12);
            v.widgets.hovered.weak_bg_fill = hover;
            v.widgets.hovered.bg_fill = hover;
            v.widgets.hovered.bg_stroke = Stroke::new(1.0, p.accent.gamma_multiply(0.7));
            v.widgets.hovered.fg_stroke = Stroke::new(1.5, p.text);
            v.widgets.hovered.expansion = 0.0;
            v.widgets.active.weak_bg_fill = p.tint(p.accent, 0.22);
            v.widgets.active.bg_fill = p.tint(p.accent, 0.22);
            v.widgets.active.fg_stroke = Stroke::new(1.5, p.text);
            v.widgets.active.expansion = 0.0;
        });
    }
}

fn theme_pref(t: Theme) -> egui::ThemePreference {
    match t {
        Theme::System => egui::ThemePreference::System,
        Theme::Light => egui::ThemePreference::Light,
        Theme::Dark => egui::ThemePreference::Dark,
    }
}

// -------------------------------------------------------------------------------------------------
// Small widgets

/// Primary button: accent fill, white text.
fn primary(ui: &mut egui::Ui, enabled: bool, text: &str) -> egui::Response {
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(text).font(semibold(14.0)).color(Color32::WHITE))
            .fill(rgb(icon::ACCENT))
            .stroke(Stroke::NONE)
            .corner_radius(8)
            .min_size(vec2(0.0, 32.0)),
    )
}

/// Secondary button: neutral fill, thin border.
fn secondary(ui: &mut egui::Ui, enabled: bool, text: &str) -> egui::Response {
    let p = Pal::of(ui);
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(text).color(p.text))
            .fill(p.surface)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(8)
            .min_size(vec2(0.0, 30.0)),
    )
}

/// A pill: tinted fill, coloured dot and text in the tone's colour.
fn badge(ui: &mut egui::Ui, b: &Badge) {
    let p = Pal::of(ui);
    let c = p.tone(b.tone);
    let (fill, fg) = match b.tone {
        Tone::Normal | Tone::Muted => (p.surface2, c),
        _ => (p.tint(c, if ui.visuals().dark_mode { 0.18 } else { 0.12 }), c),
    };
    // margins 18 + dot 7 + spacing 6
    wrap_before(ui, text_width(ui, &b.text, FontId::proportional(12.5)) + 31.0);
    let r = egui::Frame::new()
        .fill(fill)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(9, 3))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(7.0, 7.0), Sense::hover());
                ui.painter().circle_filled(r.center(), 3.5, c);
                ui.label(RichText::new(&b.text).size(12.5).color(fg));
            });
        })
        .response;
    if !b.tip.is_empty() {
        r.on_hover_text(&b.tip);
    }
}

/// Shapes painted for states (no font glyph needed).
#[derive(Clone, Copy)]
enum Glyph {
    Check,
    Cross,
    Bang,
    Info,
}

fn glyph_circle(ui: &mut egui::Ui, g: Glyph, color: Color32, size: f32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    let pt = ui.painter();
    let c = rect.center();
    let r = size / 2.0;
    pt.circle_filled(c, r, color);
    let s = Stroke::new((size / 9.0).max(1.6), Color32::WHITE);
    match g {
        Glyph::Check => {
            pt.line_segment([c + vec2(-0.45 * r, 0.02 * r), c + vec2(-0.12 * r, 0.35 * r)], s);
            pt.line_segment([c + vec2(-0.12 * r, 0.35 * r), c + vec2(0.48 * r, -0.33 * r)], s);
        }
        Glyph::Cross => {
            pt.line_segment([c + vec2(-0.38 * r, -0.38 * r), c + vec2(0.38 * r, 0.38 * r)], s);
            pt.line_segment([c + vec2(0.38 * r, -0.38 * r), c + vec2(-0.38 * r, 0.38 * r)], s);
        }
        Glyph::Bang => {
            pt.line_segment([c + vec2(0.0, -0.5 * r), c + vec2(0.0, 0.12 * r)], s);
            pt.circle_filled(c + vec2(0.0, 0.45 * r), s.width * 0.6, Color32::WHITE);
        }
        Glyph::Info => {
            pt.circle_filled(c + vec2(0.0, -0.45 * r), s.width * 0.6, Color32::WHITE);
            pt.line_segment([c + vec2(0.0, -0.12 * r), c + vec2(0.0, 0.5 * r)], s);
        }
    }
    resp
}

/// Warning triangle with "!" (attention banners).
fn warning_triangle(ui: &mut egui::Ui, color: Color32, size: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    let pt = ui.painter();
    let (l, r, t, b) = (rect.left(), rect.right(), rect.top() + 1.0, rect.bottom() - 1.0);
    pt.add(egui::Shape::convex_polygon(
        vec![pos2((l + r) / 2.0, t), pos2(r, b), pos2(l, b)],
        color,
        Stroke::NONE,
    ));
    let cx = (l + r) / 2.0;
    let s = Stroke::new(size / 10.0, Color32::WHITE);
    pt.line_segment([pos2(cx, t + size * 0.33), pos2(cx, t + size * 0.65)], s);
    pt.circle_filled(pos2(cx, t + size * 0.8), size / 16.0, Color32::WHITE);
}

fn status_dot(ui: &mut egui::Ui, color: Color32, size: f32) {
    let (r, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    ui.painter().circle_filled(r.center(), size / 2.0, color);
    ui.painter().circle_stroke(
        r.center(),
        size / 2.0 + 2.5,
        Stroke::new(1.5, color.gamma_multiply(0.35)),
    );
}

/// A card: surface, thin border, rounded corners, generous padding.
fn card(p: &Pal, border: Stroke) -> egui::Frame {
    egui::Frame::new()
        .fill(p.surface)
        .stroke(border)
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(18))
}

/// Segmented control. Returns true when the value changed.
fn segmented<T: PartialEq + Copy>(ui: &mut egui::Ui, value: &mut T, options: &[(T, &str)]) -> bool {
    let p = Pal::of(ui);
    let mut changed = false;
    // margin 6, per option padding 24 and spacing 2
    let w: f32 = options
        .iter()
        .map(|(_, l)| text_width(ui, l, semibold(13.5)) + 26.0)
        .sum();
    wrap_before(ui, w + 6.0);
    egui::Frame::new()
        .fill(p.surface2)
        .corner_radius(CornerRadius::same(9))
        .inner_margin(Margin::same(3))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.horizontal(|ui| {
                for (v, label) in options {
                    let sel = *value == *v;
                    let text = if sel {
                        RichText::new(*label).font(semibold(13.5)).color(p.text)
                    } else {
                        RichText::new(*label).size(13.5).color(p.weak)
                    };
                    let b = egui::Button::new(text)
                        .fill(if sel { p.surface } else { Color32::TRANSPARENT })
                        .stroke(if sel {
                            Stroke::new(1.0, p.border)
                        } else {
                            Stroke::NONE
                        })
                        .corner_radius(7)
                        .min_size(vec2(0.0, 26.0));
                    if ui.add(b).clicked() && !sel {
                        *value = *v;
                        changed = true;
                    }
                }
            });
        });
    changed
}

/// A row of a card: the label column, then `add` in the rest of the width. The content wraps onto more
/// lines (aligned after the label column) instead of making the card wider than the window: one row
/// wider than the window widens the whole scroll area, and every card gets clipped on the right.
/// `line_h` is the height of the first line, so the label stays centred on it.
fn labeled_row<R>(ui: &mut egui::Ui, label: &str, line_h: f32, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let p = Pal::of(ui);
    // A wrapping row centres its items on a first line at least `interact_size.y` high.
    let line_h = line_h.max(ui.spacing().interact_size.y);
    ui.horizontal_top(|ui| {
        // A label longer than the column wraps inside it (centred on the first line when it fits).
        ui.allocate_ui_with_layout(
            vec2(LABEL_W, line_h),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.set_min_size(vec2(LABEL_W, line_h));
                ui.set_max_width(LABEL_W);
                ui.add(egui::Label::new(RichText::new(label).size(12.5).color(p.weak)).wrap());
            },
        );
        ui.horizontal_wrapped(add).inner
    })
    .inner
}

/// In a wrapping row, start a new line when a block `w` wide does not fit in what is left of the line.
/// Needed before a `Frame` (badge, chip, option): egui places a frame before knowing its size, so a
/// frame never goes to the next line by itself and stretches the row past the window instead.
fn wrap_before(ui: &mut egui::Ui, w: f32) {
    if ui.layout().main_wrap()
        && ui.layout().is_horizontal()
        && ui.available_size_before_wrap().x < w
        && ui.cursor().left() > ui.max_rect().left() + 0.5
    {
        ui.end_row();
    }
}

/// Room left on the current line. In a wrapping row `available_width()` is the width of a whole line,
/// not what is left of the current one: a width taken from it does not fit and goes to the next line.
fn line_room(ui: &egui::Ui) -> f32 {
    ui.available_size_before_wrap().x
}

/// Width of `text` on one line in `font`.
fn text_width(ui: &egui::Ui, text: &str, font: FontId) -> f32 {
    ui.painter()
        .layout_no_wrap(text.to_owned(), font, Color32::PLACEHOLDER)
        .size()
        .x
}

/// A width for a text field: `want`, less when the line has less room, never below `min`.
fn field_width(available: f32, want: f32, min: f32) -> f32 {
    want.min(available - 8.0).max(min)
}

/// Width of the label column of a two-column list: the widest label, at least [`LABEL_W`] - 20, at most
/// 40 % of the width (a longer label wraps in its column, the values keep most of the room).
fn label_column_width(widest: f32, available: f32) -> f32 {
    widest.ceil().min(available * 0.4).max(LABEL_W - 20.0)
}

/// A path on one line: cut with "…" when it does not fit, the whole path on hover.
fn path_label(ui: &mut egui::Ui, text: RichText, full: &str) -> egui::Response {
    ui.add(egui::Label::new(text).truncate()).on_hover_text(full)
}

/// The "add an online target" form: kind, name or IP + PROFINET name, Add. Returns the validated spec
/// when Add was clicked (ADR-0029).
fn target_form(
    ui: &mut egui::Ui,
    lang: Lang,
    form: &mut TargetInput,
    id: &str,
) -> Option<Result<String, String>> {
    let p = Pal::of(ui);
    segmented(
        ui,
        &mut form.kind,
        &[
            (TargetKind::Plcsim, S::TargetPlcsim.get(lang)),
            (TargetKind::Device, S::TargetDevice.get(lang)),
        ],
    );
    // Called in a wrapping row: a field narrower than wanted when the line is short, on the next line
    // when even the minimum does not fit.
    // The last field leaves room for the Add button, so both stay on the line when they can.
    let add_w = text_width(ui, S::ActAddTarget.get(lang), FontId::proportional(14.0))
        + 2.0 * ui.spacing().button_padding.x
        + ui.spacing().item_spacing.x;
    let edit = |ui: &mut egui::Ui, text: &mut String, hint: &str, w: f32, reserve: f32, salt: &str| {
        ui.add(
            egui::TextEdit::singleline(text)
                .id_salt((id, salt))
                .hint_text(RichText::new(hint).color(p.weak))
                .desired_width(field_width(line_room(ui) - reserve, w, 90.0)),
        );
    };
    match form.kind {
        TargetKind::Plcsim => edit(
            ui,
            &mut form.instance,
            S::TargetInstance.get(lang),
            180.0,
            add_w,
            "inst",
        ),
        TargetKind::Device => {
            edit(ui, &mut form.ip, S::TargetIp.get(lang), 110.0, 0.0, "ip");
            edit(ui, &mut form.pn_name, S::TargetPn.get(lang), 130.0, add_w, "pn");
        }
    }
    let filled = match form.kind {
        TargetKind::Plcsim => !form.instance.trim().is_empty(),
        TargetKind::Device => !form.ip.trim().is_empty() && !form.pn_name.trim().is_empty(),
    };
    secondary(ui, filled, S::ActAddTarget.get(lang))
        .clicked()
        .then(|| form.spec())
}

/// Monospace text in a code box.
fn code_box(ui: &mut egui::Ui, text: &str) {
    let p = Pal::of(ui);
    egui::Frame::new()
        .fill(p.code_bg)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(egui::Label::new(RichText::new(text).monospace().color(p.text)).wrap());
        });
}

// -------------------------------------------------------------------------------------------------
// State

/// A folder dialog running on its own thread.
enum Picked {
    ProjectDir(Option<PathBuf>),
    Roots(Option<Vec<PathBuf>>),
}

struct SetupState {
    step: usize,
    choices: Choices,
    loaded_for: Option<(String, Option<PathBuf>, bool)>,
    preview: Option<Report>,
    previewed: Option<Choices>,
    checks: Option<Report>,
    checks_requested: bool,
    result: Option<(Action, Report)>,
    busy: Option<Action>,
    rx: Option<Receiver<(Action, Report)>>,
    pick_rx: Option<Receiver<Picked>>,
    probe: Arc<Probe>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LevelFilter {
    All,
    Info,
    Warn,
    Error,
}

impl LevelFilter {
    fn min(self) -> Level {
        match self {
            LevelFilter::All => Level::Trace,
            LevelFilter::Info => Level::Info,
            LevelFilter::Warn => Level::Warn,
            LevelFilter::Error => Level::Error,
        }
    }
}

struct LogState {
    selected: Option<PathBuf>,
    text: String,
    auto: bool,
    last: Option<Instant>,
    level: LevelFilter,
    query: String,
}

pub struct ControlApp {
    paths: Paths,
    settings: Settings,
    lang_override: Option<Lang>,
    theme_override: Option<Theme>,
    applied_theme: Option<Theme>,
    tab: Tab,
    views: Vec<ServerView>,
    last_scan: Option<Instant>,
    setup: SetupState,
    log: LogState,
    app_exe: PathBuf,
    server_exe: PathBuf,
    autostart_on: Option<bool>,
    shortcut: Option<bool>,
    shortcut_rx: Option<Receiver<Result<(), String>>>,
    copied: Option<(String, Instant)>,
    error: Option<String>,
    screenshot: Option<(PathBuf, u32)>,
    logo: Option<egui::TextureHandle>,
    _lock: Option<InstanceLock>,
    /// `--minimized`: minimize at the first frame (tests).
    start_minimized: bool,
    /// `--details-open`: the Details of the server cards start open (screenshots).
    details_open: bool,
    /// How far the content of the last frame went past the right edge of the window, in points (0: it
    /// fits). Written next to a `--screenshot` as `<png>.layout.txt` (resize test).
    overflow: f32,
    /// Running processes (orphans, client gone, force stop; ADR-0027), refreshed off the UI thread.
    procs: servers::ProcWatch,
    /// Servers the user asked to stop, and when.
    stops: std::collections::BTreeMap<u32, Instant>,
    /// The last scan had a process list (screenshots wait for it).
    procs_seen: bool,
    /// The password windows open at start were asked to come to the front (once).
    password_focus_done: bool,
    /// The confirmation dialog that is open.
    confirm: Option<Confirm>,
    /// Outcome of the last stop (title, body), shown under the summary.
    notice: Option<(String, String)>,
    /// Mode / target requests sent to servers, followed until their status shows them (ADR-0029).
    pending: std::collections::BTreeMap<u32, Pending>,
    /// The "add target" form of each server card.
    target_forms: std::collections::BTreeMap<u32, TargetInput>,
    /// config.toml as last read (Settings, defaults for the servers).
    defaults: Option<Defaults>,
    /// The defaults being edited (mode, targets) and the add form.
    defaults_edit: Option<(Mode, Vec<String>)>,
    defaults_form: TargetInput,
    /// Toasts can use the app's own AppUserModelID (registered).
    own_app_id: Arc<std::sync::atomic::AtomicBool>,
}

/// A confirmation dialog (ADR-0027).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Confirm {
    Stop(u32),
    StopAll,
    Force(u32),
    /// Change the mode of one server (ADR-0029).
    Mode(u32, Mode),
    /// Replace the online targets of one server.
    Targets(u32, Vec<String>),
    /// Drop the per-server changes of one server.
    Follow(u32),
    /// Write the defaults (mode, targets) into config.toml; the diff to show.
    Defaults(Mode, Vec<String>, Vec<String>),
}

/// After this long without exit, a stop requested by the user can be forced.
const FORCE_AFTER: Duration = Duration::from_secs(30);

/// Red button for stopping (outlined, or filled for the confirming one).
fn danger(ui: &mut egui::Ui, enabled: bool, text: &str, filled: bool) -> egui::Response {
    let p = Pal::of(ui);
    let b = if filled {
        egui::Button::new(RichText::new(text).font(semibold(14.0)).color(Color32::WHITE))
            .fill(p.bad)
            .stroke(Stroke::NONE)
    } else {
        egui::Button::new(RichText::new(text).color(p.bad))
            .fill(p.surface)
            .stroke(Stroke::new(1.0, p.tint(p.bad, 0.6)))
    };
    ui.add_enabled(enabled, b.corner_radius(8).min_size(vec2(0.0, 30.0)))
}

impl ControlApp {
    fn new(args: &Args, paths: &Paths, lock: Option<InstanceLock>) -> ControlApp {
        let app_exe = std::env::current_exe().unwrap_or_default();
        let server_exe = server_exe_next_to(&app_exe);
        let settings = Settings::load(&paths.settings_file());
        let mut choices = Choices::default();
        if let Some(home) = tia_mcp::discover::home_dir() {
            choices.project_dir = Some(home);
        }
        ControlApp {
            paths: paths.clone(),
            settings,
            lang_override: args.lang,
            theme_override: args.theme,
            applied_theme: None,
            tab: args.tab.unwrap_or(Tab::Servers),
            views: Vec::new(),
            last_scan: None,
            setup: SetupState {
                step: args.step.unwrap_or(0).min(STEPS - 1),
                choices,
                loaded_for: None,
                preview: None,
                previewed: None,
                checks: None,
                checks_requested: false,
                result: None,
                busy: None,
                rx: None,
                pick_rx: None,
                probe: Arc::new(CachedProbe::new(RealProbe)),
            },
            log: LogState {
                selected: None,
                text: String::new(),
                auto: true,
                last: None,
                level: LevelFilter::All,
                query: String::new(),
            },
            autostart_on: autostart::is_enabled(&app_exe),
            shortcut: None,
            shortcut_rx: None,
            app_exe,
            server_exe,
            copied: None,
            error: None,
            screenshot: args.screenshot.clone().map(|p| (p, 0)),
            logo: None,
            _lock: lock,
            start_minimized: args.minimized,
            details_open: args.details_open,
            overflow: 0.0,
            procs: servers::ProcWatch::start(Duration::from_secs(3)),
            stops: Default::default(),
            procs_seen: false,
            password_focus_done: false,
            confirm: match args.confirm_stop.as_deref() {
                Some("all") => Some(Confirm::StopAll),
                Some(p) => p.parse().ok().map(Confirm::Stop),
                None => None,
            }
            .or_else(|| {
                let (pid, mode) = args.confirm_mode.as_deref()?.split_once(':')?;
                Some(Confirm::Mode(pid.parse().ok()?, mode.parse().ok()?))
            })
            .or_else(|| {
                // The status is not read yet: the targets of the card are filled in at the first scan.
                let (pid, spec) = args.confirm_target.as_deref()?.split_once(':')?;
                Some(Confirm::Targets(pid.parse().ok()?, vec![format!("+{spec}")]))
            }),
            pending: Default::default(),
            target_forms: Default::default(),
            defaults: None,
            defaults_edit: None,
            defaults_form: TargetInput::default(),
            notice: None,
            own_app_id: {
                let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
                let (f, exe, icons) = (
                    flag.clone(),
                    std::env::current_exe().unwrap_or_default(),
                    shell::icon_dir(),
                );
                std::thread::spawn(move || {
                    f.store(
                        shell::is_registered(&exe, &icons),
                        std::sync::atomic::Ordering::Relaxed,
                    );
                });
                flag
            },
        }
    }

    /// Show an outcome in the window and, if notifications are on, as a toast.
    fn announce(&mut self, title: String, body: String) {
        if self.settings.notifications && self.screenshot.is_none() {
            #[cfg(windows)]
            {
                use tauri_winrt_notification::Toast;
                let app_id = if self.own_app_id.load(std::sync::atomic::Ordering::Relaxed) {
                    shell::AUMID
                } else {
                    Toast::POWERSHELL_APP_ID
                };
                let (t, b) = (title.clone(), body.clone());
                std::thread::spawn(move || {
                    let _ = Toast::new(app_id).title(&t).text1(&b).show();
                });
            }
        }
        self.notice = Some((title, body));
    }

    /// Ask every open password window of a worker to come to the front (ADR-0023 amendment 2026-12-10).
    fn focus_password_windows(&self) {
        let dir = self.paths.status_dir();
        for v in &self.views {
            if let Ok(s) = &v.status
                && let Some(servers::PasswordAsk::WindowOpen { worker_pid: Some(w) }) =
                    servers::password_ask(s)
            {
                let _ = tia_mcp::status::request_password_focus(&dir, w);
            }
        }
    }

    /// Ask one server to stop (ADR-0027).
    fn request_stop(&mut self, pid: u32) {
        match servers::request_stop(&self.paths.status_dir(), pid) {
            Ok(()) => {
                self.stops.insert(pid, Instant::now());
            }
            Err(e) => {
                self.error = Some(tr(
                    self.lang(),
                    S::StopFailed,
                    &[("pid", &pid.to_string()), ("err", &e)],
                ));
            }
        }
        self.last_scan = None;
    }

    /// End a server and its worker at once (after confirmation; ADR-0027).
    fn force_stop(&mut self, pid: u32) {
        let lang = self.lang();
        let Some(v) = self.views.iter().find(|v| v.pid == pid).cloned() else {
            return;
        };
        let Some(procs) = servers::ProcessTable::snapshot() else {
            self.error = Some(tr(lang, S::ForceFailed, &[("err", "tasklist")]));
            return;
        };
        let targets = servers::force_targets(&v, &procs);
        match servers::force_stop(&targets) {
            Ok(()) => {
                servers::remove_entry(&v);
                self.stops.remove(&pid);
                let what = targets
                    .iter()
                    .map(|(p, n)| format!("{n} (PID {p})"))
                    .collect::<Vec<_>>()
                    .join(", ");
                self.announce(
                    S::ForcedTitle.get(lang).to_owned(),
                    tr(lang, S::ForcedBody, &[("what", &what)]),
                );
            }
            Err(e) => self.error = Some(tr(lang, S::ForceFailed, &[("err", &e)])),
        }
        self.last_scan = None;
    }

    /// Stops the user asked for that have finished: announce them with the server's report.
    fn finish_stops(&mut self) {
        let dir = self.paths.status_dir();
        let done: Vec<u32> = self
            .stops
            .keys()
            .filter(|pid| !self.views.iter().any(|v| v.pid == **pid && !v.gone))
            .copied()
            .collect();
        for pid in done {
            self.stops.remove(&pid);
            let report = tia_mcp::lifetime::read_report(&dir, pid);
            let _ = std::fs::remove_file(tia_mcp::status::stop_report_file(&dir, pid));
            let (t, b) = servers::stopped_text(self.lang(), pid, report.as_ref());
            self.announce(t, b);
        }
    }

    /// Send a mode / target change to one server (ADR-0029) and follow it.
    fn send_policy(&mut self, pid: u32, want: Want) {
        let p = Pending::new(pid, want, tia_mcp::status::now_ms());
        match policy::send(&self.paths.status_dir(), pid, &p.request()) {
            Ok(()) => {
                self.pending.insert(pid, p);
            }
            Err(e) => {
                self.error = Some(tr(
                    self.lang(),
                    S::ReqFailed,
                    &[("pid", &pid.to_string()), ("err", &e)],
                ));
            }
        }
        self.last_scan = None;
    }

    /// Write the defaults into config.toml (ADR-0029).
    fn save_defaults(&mut self, mode: Mode, targets: &[String]) {
        let lang = self.lang();
        match policy::save_defaults(&self.paths.data_dir, mode, targets) {
            Ok(_) => {
                self.notice = Some((
                    S::DefaultsSaved.get(lang).to_owned(),
                    tia_mcp::user_config::config_path(&self.paths.data_dir)
                        .display()
                        .to_string(),
                ));
                self.defaults = None;
                self.defaults_edit = None;
            }
            Err(e) => self.error = Some(tr(lang, S::ConfigError, &[("err", &e)])),
        }
    }

    /// After a scan: finished requests are dropped, a start-argument target confirmation is resolved.
    fn after_scan_policy(&mut self, now: u64) {
        let views = &self.views;
        self.pending.retain(|pid, p| {
            let s = views
                .iter()
                .find(|v| v.pid == *pid)
                .and_then(|v| v.status.as_ref().ok());
            // Keep the "applied" / "not applied" line visible for a while, then drop it.
            s.is_some() && now.saturating_sub(p.sent_ms) < 30_000
        });
        if let Some(Confirm::Targets(pid, list)) = &self.confirm
            && list.iter().any(|t| t.starts_with('+'))
            && let Some(cur) = self
                .views
                .iter()
                .find(|v| v.pid == *pid)
                .and_then(|v| v.status.as_ref().ok())
                .map(|s| s.allowed_targets.clone())
        {
            let mut new = cur;
            for t in list {
                if let Some(spec) = t.strip_prefix('+')
                    && let Ok(v) = policy::add_target(&new, spec)
                {
                    new = v;
                }
            }
            self.confirm = Some(Confirm::Targets(*pid, new));
        }
        if self.tab == Tab::Settings {
            self.defaults = Some(Defaults::load(&self.paths.data_dir));
        }
    }

    fn lang(&self) -> Lang {
        self.lang_override.unwrap_or(self.settings.lang)
    }

    fn t(&self, s: S) -> &'static str {
        s.get(self.lang())
    }

    fn theme(&self) -> Theme {
        self.theme_override.unwrap_or(self.settings.theme)
    }

    fn tick(&mut self, ctx: &egui::Context) {
        if std::mem::take(&mut self.start_minimized) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
        if self.applied_theme != Some(self.theme()) {
            self.applied_theme = Some(self.theme());
            ctx.set_theme(theme_pref(self.theme()));
        }
        if self.last_scan.is_none_or(|t| t.elapsed() >= SCAN_EVERY) {
            self.last_scan = Some(Instant::now());
            let procs = self.procs.latest();
            self.views = servers::scan(
                &self.paths.status_dir(),
                tia_mcp::status::now_ms(),
                procs.as_ref(),
            );
            self.procs_seen = procs.is_some();
            self.finish_stops();
            self.after_scan_policy(tia_mcp::status::now_ms());
            if instance::take_show_request(&self.paths.quit_request()) {
                // Quit in the tray menu (ADR-0024): the whole app ends, this window too.
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            let shown_again = instance::take_show_request(&self.paths.show_request());
            // Opened (or shown again) while a password window waits: it comes to the front, so a click on
            // the notification in the notification center (which starts this window) also reaches it.
            if (!self.password_focus_done || shown_again) && self.screenshot.is_none() {
                self.password_focus_done = true;
                self.focus_password_windows();
            }
            if shown_again {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
        }
        if let Some(rx) = &self.setup.rx
            && let Ok((action, report)) = rx.try_recv()
        {
            self.setup.rx = None;
            self.setup.busy = None;
            match action {
                Action::Preview => {
                    if self.setup.checks.is_none() {
                        self.setup.checks = Some(report.clone());
                    }
                    self.setup.preview = Some(report);
                }
                Action::Check => self.setup.checks = Some(report),
                Action::UpdateWorker | Action::WriteConfig => {
                    if action == Action::UpdateWorker {
                        self.setup.checks = Some(report.clone());
                    }
                    self.setup.result = Some((action, report));
                    // Files changed: the preview must be computed again.
                    self.setup.previewed = None;
                }
            }
        }
        if let Some(rx) = &self.setup.pick_rx
            && let Ok(p) = rx.try_recv()
        {
            self.setup.pick_rx = None;
            match p {
                Picked::ProjectDir(Some(d)) => {
                    self.setup.choices.project_dir = Some(d);
                }
                Picked::Roots(Some(v)) => {
                    for r in v {
                        if !self.setup.choices.roots.contains(&r) {
                            self.setup.choices.roots.push(r);
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(rx) = &self.shortcut_rx
            && let Ok(r) = rx.try_recv()
        {
            self.shortcut_rx = None;
            self.shortcut = Some(r.is_ok());
            if let Err(e) = r {
                self.error = Some(e);
            }
        }
        if self.tab == Tab::Setup {
            self.maybe_load_existing();
            if !self.setup.checks_requested && self.setup.busy.is_none() {
                self.setup.checks_requested = true;
                self.run_setup(Action::Check);
            }
            self.maybe_preview();
        }
        if self.tab == Tab::Settings && self.shortcut.is_none() && self.shortcut_rx.is_none() {
            self.shortcut = Some(shell::is_registered(&self.app_exe, &shell::icon_dir()));
        }
        if self.tab == Tab::Log
            && (self.log.last.is_none()
                || (self.log.auto && self.log.last.is_some_and(|t| t.elapsed() >= LOG_EVERY)))
        {
            self.refresh_log();
        }
        ctx.request_repaint_after(Duration::from_millis(500));
    }

    fn run_setup(&mut self, action: Action) {
        if self.setup.busy.is_some() {
            return;
        }
        let (tx, rx) = channel();
        let probe = self.setup.probe.clone();
        let exe = self.server_exe.clone();
        let choices = self.setup.choices.clone();
        let data_dir = self.paths.data_dir.clone();
        std::thread::spawn(move || {
            let mut env = wizard::env(probe.as_ref(), &exe);
            env.data_dir = data_dir;
            let r = wizard::run(&choices, action, &env);
            let _ = tx.send((action, r));
        });
        self.setup.busy = Some(action);
        self.setup.rx = Some(rx);
        if action == Action::Preview {
            self.setup.previewed = Some(self.setup.choices.clone());
        }
    }

    fn maybe_load_existing(&mut self) {
        let c = &self.setup.choices;
        let key = (
            c.client.as_str().to_owned(),
            c.project_dir.clone(),
            c.effective_scope() == Scope::User,
        );
        if self.setup.loaded_for.as_ref() != Some(&key) {
            self.setup.loaded_for = Some(key);
            let home = tia_mcp::discover::home_dir();
            let codex = std::env::var_os("CODEX_HOME").map(PathBuf::from);
            self.setup
                .choices
                .load_existing_in(home.as_deref(), codex.as_deref(), &self.paths.data_dir);
        }
    }

    fn maybe_preview(&mut self) {
        if self.setup.busy.is_none()
            && !self.setup.choices.needs_project_dir()
            && self.setup.previewed.as_ref() != Some(&self.setup.choices)
        {
            self.run_setup(Action::Preview);
        }
    }

    fn log_choices(&self) -> Vec<(PathBuf, String)> {
        let mut v: Vec<(PathBuf, String)> = Vec::new();
        for s in &self.views {
            if let Some(p) = s.log_file() {
                let label = format!("{} · PID {} ({})", s.agent(self.lang()), s.pid, short_name(&p));
                v.push((p, label));
            }
        }
        for p in logview::list(&self.paths.logs_dir(), 30) {
            if !v.iter().any(|(q, _)| q == &p) {
                let n = short_name(&p);
                v.push((p, n));
            }
        }
        v
    }

    fn refresh_log(&mut self) {
        self.log.last = Some(Instant::now());
        if self.log.selected.is_none() {
            self.log.selected = self.log_choices().into_iter().next().map(|(p, _)| p);
        }
        self.log.text = match &self.log.selected {
            Some(p) => {
                logview::tail(p, logview::TAIL_BYTES).unwrap_or_else(|e| format!("{}: {e}", p.display()))
            }
            None => String::new(),
        };
    }

    fn logo(&mut self, ctx: &egui::Context) -> egui::TextureHandle {
        self.logo
            .get_or_insert_with(|| {
                let n = 96;
                let img =
                    egui::ColorImage::from_rgba_unmultiplied([n, n], &icon::rgba(Variant::App, n as u32));
                ctx.load_texture("logo", img, egui::TextureOptions::LINEAR)
            })
            .clone()
    }

    fn copy(&mut self, ui: &egui::Ui, text: &str) {
        ui.ctx().copy_text(text.to_owned());
        self.copied = Some((text.to_owned(), Instant::now()));
    }

    fn just_copied(&self, text: &str) -> bool {
        self.copied
            .as_ref()
            .is_some_and(|(t, at)| t == text && at.elapsed() < Duration::from_secs(2))
    }

    // ---------------------------------------------------------------------------------------------
    // Header and summary

    fn header(&mut self, ui: &mut egui::Ui) {
        let p = Pal::of(ui);
        let lang = self.lang();
        let logo = self.logo(ui.ctx());
        ui.horizontal(|ui| {
            ui.add(egui::Image::new(&logo).fit_to_exact_size(vec2(30.0, 30.0)));
            ui.add_space(2.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.label(heading("tia-mcp", 17.0).color(p.text));
                ui.label(
                    RichText::new(self.t(S::AppTitle).trim_start_matches("tia-mcp - "))
                        .size(11.5)
                        .color(p.weak),
                );
            });
            ui.add_space(18.0);
            for (t, s) in [
                (Tab::Servers, S::TabServers),
                (Tab::Setup, S::TabSetup),
                (Tab::Log, S::TabLog),
                (Tab::Settings, S::TabSettings),
            ] {
                let sel = self.tab == t;
                let mut label = s.get(lang).to_owned();
                if t == Tab::Servers && !self.views.is_empty() {
                    label = format!("{label}  {}", self.views.len());
                }
                let text = if sel {
                    RichText::new(label).font(semibold(14.0)).color(p.accent)
                } else {
                    RichText::new(label).size(14.0).color(p.weak)
                };
                let b = egui::Button::new(text)
                    .fill(if sel {
                        p.tint(p.accent, if ui.visuals().dark_mode { 0.16 } else { 0.10 })
                    } else {
                        Color32::TRANSPARENT
                    })
                    .stroke(Stroke::NONE)
                    .corner_radius(8)
                    .min_size(vec2(0.0, 32.0));
                if ui.add(b).clicked() {
                    self.tab = t;
                }
            }
        });
    }

    /// Servers that can be asked to stop (running, not already asked).
    fn stoppable(&self) -> Vec<u32> {
        self.views
            .iter()
            .filter(|v| !v.gone && v.status.is_ok() && !self.stops.contains_key(&v.pid))
            .map(|v| v.pid)
            .collect()
    }

    /// The open confirmation dialog (ADR-0027).
    fn confirm_dialog(&mut self, ctx: &egui::Context) {
        let Some(c) = self.confirm.clone() else {
            return;
        };
        let lang = self.lang();
        let (title, body, action) = match &c {
            Confirm::Stop(pid) => match self.views.iter().find(|v| v.pid == *pid) {
                Some(v) => {
                    let (t, b) = servers::stop_confirm_text(lang, v);
                    (t, b, S::ActStop)
                }
                None => {
                    self.confirm = None;
                    return;
                }
            },
            Confirm::StopAll => {
                let n = self.stoppable().len();
                if n == 0 {
                    self.confirm = None;
                    return;
                }
                (
                    tr(lang, S::StopAllTitle, &[("n", &n.to_string())]),
                    S::StopBody.get(lang).to_owned(),
                    S::ActStopAll,
                )
            }
            Confirm::Force(pid) => match self.views.iter().find(|v| v.pid == *pid) {
                Some(v) => {
                    let (t, b) = servers::force_confirm_text(lang, v);
                    (t, b, S::ActForceStop)
                }
                None => {
                    self.confirm = None;
                    return;
                }
            },
            Confirm::Mode(pid, to) => match self.views.iter().find(|v| v.pid == *pid) {
                Some(v) => {
                    let (t, b) = policy::mode_confirm_text(lang, v, *to);
                    (t, b, S::ActApply)
                }
                None => {
                    self.confirm = None;
                    return;
                }
            },
            Confirm::Targets(pid, new) => match self.views.iter().find(|v| v.pid == *pid) {
                // `+spec` entries (start argument) are resolved after the first scan.
                Some(_) if new.iter().any(|t| t.starts_with('+')) => return,
                Some(v) => {
                    let old = v
                        .status
                        .as_ref()
                        .map(|s| s.allowed_targets.clone())
                        .unwrap_or_default();
                    let (t, b) = policy::targets_confirm_text(lang, *pid, &old, new);
                    (t, b, S::ActApply)
                }
                None => {
                    self.confirm = None;
                    return;
                }
            },
            Confirm::Follow(pid) => {
                let (t, b) = policy::follow_confirm_text(lang, *pid);
                (t, b, S::ActApply)
            }
            Confirm::Defaults(_, _, diff) => {
                let path = tia_mcp::user_config::config_path(&self.paths.data_dir);
                (
                    S::DefaultsConfirmTitle.get(lang).to_owned(),
                    format!(
                        "{}\n\n{}",
                        tr(lang, S::DefaultsHelp, &[("path", &path.display().to_string())]),
                        diff.join("\n")
                    ),
                    S::ActSave,
                )
            }
        };
        // Stops are red; mode, target and defaults changes are ordinary (accent) confirmations.
        let red = matches!(c, Confirm::Stop(_) | Confirm::StopAll | Confirm::Force(_))
            || matches!(c, Confirm::Mode(_, Mode::Online));
        let diff_text = matches!(c, Confirm::Defaults(..));
        let mut chosen = None;
        let r = egui::Modal::new(egui::Id::unique("confirm-stop")).show(ctx, |ui| {
            let p = Pal::of(ui);
            ui.set_max_width(520.0);
            ui.horizontal(|ui| {
                if red {
                    warning_triangle(ui, p.bad, 24.0);
                } else {
                    glyph_circle(ui, Glyph::Info, p.accent, 22.0);
                }
                ui.add_space(4.0);
                ui.label(heading(&title, 17.0).color(p.text));
            });
            ui.add_space(10.0);
            if diff_text {
                let (help, diff) = body.split_once("\n\n").unwrap_or((body.as_str(), ""));
                ui.add(egui::Label::new(RichText::new(help).size(13.0).color(p.weak)).wrap());
                ui.add_space(8.0);
                // A long diff scrolls inside the dialog instead of pushing the buttons off a small window.
                egui::ScrollArea::vertical()
                    .max_height((ui.ctx().content_rect().height() * 0.45).max(80.0))
                    .show(ui, |ui| code_box(ui, diff));
            } else {
                ui.add(egui::Label::new(RichText::new(&body).size(13.5).color(p.text)).wrap());
            }
            ui.add_space(16.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let clicked = if red {
                    danger(ui, true, action.get(lang), true).clicked()
                } else {
                    primary(ui, true, action.get(lang)).clicked()
                };
                if clicked {
                    chosen = Some(true);
                }
                if secondary(ui, true, S::Cancel.get(lang)).clicked() {
                    chosen = Some(false);
                }
            });
        });
        if r.should_close() && chosen.is_none() {
            chosen = Some(false);
        }
        match chosen {
            Some(true) => {
                self.confirm = None;
                match c {
                    Confirm::Stop(pid) => self.request_stop(pid),
                    Confirm::StopAll => {
                        for pid in self.stoppable() {
                            self.request_stop(pid);
                        }
                    }
                    Confirm::Force(pid) => self.force_stop(pid),
                    Confirm::Mode(pid, to) => self.send_policy(pid, Want::Mode(to)),
                    Confirm::Targets(pid, t) => self.send_policy(pid, Want::Targets(t)),
                    Confirm::Follow(pid) => self.send_policy(pid, Want::Follow),
                    Confirm::Defaults(mode, targets, _) => self.save_defaults(mode, &targets),
                }
            }
            Some(false) => self.confirm = None,
            None => {}
        }
    }

    fn summary_bar(&mut self, ui: &mut egui::Ui) {
        let p = Pal::of(ui);
        let lang = self.lang();
        let worst = Overall::of(&self.views).worst;
        let c = p.health(worst);
        let (head, sub) = Overall::summary(&self.views, lang);
        egui::Frame::new()
            .fill(p.tint(c, if ui.visuals().dark_mode { 0.14 } else { 0.08 }))
            .stroke(Stroke::new(1.0, p.tint(c, 0.45)))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::symmetric(16, 12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                // The button first, from the right edge; the summary then wraps in the width left.
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let stoppable = self.stoppable().len();
                        if (worst == Some(Health::Attention) && self.tab != Tab::Servers)
                            || (self.tab == Tab::Servers && stoppable > 0)
                        {
                            if self.tab != Tab::Servers {
                                if secondary(ui, true, S::TabServers.get(lang)).clicked() {
                                    self.tab = Tab::Servers;
                                }
                            } else if danger(ui, true, S::ActStopAll.get(lang), false).clicked() {
                                self.confirm = Some(Confirm::StopAll);
                            }
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center).with_main_wrap(true), |ui| {
                            let g = match worst {
                                None => Glyph::Info,
                                Some(Health::Ok) | Some(Health::Working) => Glyph::Check,
                                Some(Health::Attention) | Some(Health::Stale) => Glyph::Bang,
                                Some(Health::Problem) => Glyph::Cross,
                            };
                            glyph_circle(ui, g, c, 24.0);
                            ui.add_space(4.0);
                            ui.label(heading(head, 16.5).color(p.text));
                            ui.label(RichText::new("·").size(16.0).color(p.weak));
                            ui.label(RichText::new(sub).size(14.0).color(p.weak));
                        });
                    });
                });
            });
    }

    // ---------------------------------------------------------------------------------------------
    // Servers

    fn servers_tab(&mut self, ui: &mut egui::Ui) {
        if self.views.is_empty() {
            self.empty_state(ui);
            return;
        }
        let now = tia_mcp::status::now_ms();
        let views = self.views.clone();
        for v in &views {
            self.server_card(ui, v, now);
            ui.add_space(14.0);
        }
        let p = Pal::of(ui);
        ui.label(
            RichText::new(tr(
                self.lang(),
                S::StatusFolder,
                &[("path", &self.paths.status_dir().display().to_string())],
            ))
            .size(11.5)
            .color(p.weak),
        );
    }

    fn empty_state(&mut self, ui: &mut egui::Ui) {
        let p = Pal::of(ui);
        let logo = self.logo(ui.ctx());
        ui.add_space(ui.available_height().min(600.0) * 0.12);
        ui.vertical_centered(|ui| {
            ui.set_max_width(520.0);
            ui.add(egui::Image::new(&logo).fit_to_exact_size(vec2(72.0, 72.0)));
            ui.add_space(14.0);
            ui.label(heading(self.t(S::EmptyTitle), 22.0).color(p.text));
            ui.add_space(6.0);
            ui.label(RichText::new(self.t(S::EmptyBody)).size(14.5).color(p.weak));
            ui.add_space(22.0);
            ui.label(RichText::new(self.t(S::EmptyHint)).size(13.5).color(p.text));
            ui.add_space(4.0);
            if primary(ui, true, self.t(S::EmptySetup)).clicked() {
                self.tab = Tab::Setup;
            }
            ui.add_space(28.0);
            ui.label(
                RichText::new(tr(
                    self.lang(),
                    S::StatusFolder,
                    &[("path", &self.paths.status_dir().display().to_string())],
                ))
                .size(11.5)
                .color(p.weak),
            );
        });
    }

    fn server_card(&mut self, ui: &mut egui::Ui, v: &ServerView, now: u64) {
        let p = Pal::of(ui);
        let lang = self.lang();
        let h = v.health();
        let attention = h == Health::Attention;
        let border = if attention {
            Stroke::new(1.5, p.attn)
        } else {
            Stroke::new(1.0, p.border)
        };
        card(&p, border).show(ui, |ui| {
            ui.set_width(ui.available_width());
            // Header: state dot, agent, PID and uptime; badges below.
            ui.horizontal_wrapped(|ui| {
                status_dot(ui, p.health(Some(h)), 11.0);
                ui.add_space(4.0);
                ui.label(heading(v.agent(lang), 21.0).color(p.text));
                ui.add_space(4.0);
                ui.label(RichText::new(v.subtitle(lang, now)).size(12.5).color(p.weak));
            });
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for b in v.badges(lang) {
                    badge(ui, &b);
                }
            });
            ui.add_space(10.0);

            if let Ok(s) = &v.status {
                for a in &s.attention {
                    self.attention_banner(ui, v.pid, s, a);
                    ui.add_space(10.0);
                }
            }

            // Now
            labeled_row(ui, S::NowLabel.get(lang), 20.0, |ui| {
                let act = v.activity(now);
                match &act {
                    Activity::Idle => {
                        ui.label(RichText::new(act.text(lang)).color(p.weak));
                    }
                    Activity::Stale { .. } | Activity::Gone => {
                        glyph_circle(ui, Glyph::Bang, p.warn, 16.0);
                        ui.add(egui::Label::new(RichText::new(act.text(lang)).color(p.warn)).wrap());
                    }
                    Activity::Stopping { .. } => {
                        ui.add(egui::Spinner::new().size(14.0).color(p.warn));
                        ui.label(RichText::new(act.text(lang)).color(p.warn));
                    }
                    Activity::Call { .. } => {
                        ui.add(egui::Spinner::new().size(14.0).color(p.accent));
                        ui.label(RichText::new(act.text(lang)).color(p.text));
                    }
                    Activity::Export { phase, .. } => {
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                ui.add(egui::Spinner::new().size(14.0).color(p.accent));
                                ui.label(RichText::new(act.text(lang)).color(p.text))
                                    .on_hover_text(phase);
                            });
                            if let Some(f) = act.fraction() {
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::ProgressBar::new(f)
                                            .desired_width(ui.available_width().min(360.0))
                                            .desired_height(10.0)
                                            .fill(rgb(icon::ACCENT))
                                            .corner_radius(5),
                                    );
                                    ui.label(
                                        RichText::new(act.progress_text(lang).unwrap_or_default())
                                            .size(12.5)
                                            .color(p.weak),
                                    );
                                });
                            }
                        });
                    }
                }
            });
            ui.add_space(6.0);

            // Project
            labeled_row(ui, S::ProjectLabel.get(lang), 24.0, |ui| {
                match v.project() {
                    None => {
                        ui.label(RichText::new(S::NoProject.get(lang)).color(p.weak));
                    }
                    Some(pr) => {
                        ui.label(heading(&pr.name, 15.0).color(p.text));
                        // The path is cut ("…", whole path on hover) to leave room for the button and the
                        // badge on the same line; on a narrow line it takes the line and they go below.
                        let mut rem = line_room(ui);
                        if rem < 140.0 {
                            ui.end_row(); // a long project name: the path starts the next line
                            rem = line_room(ui);
                        }
                        let w = if rem - 210.0 >= 140.0 { rem - 210.0 } else { rem };
                        ui.scope(|ui| {
                            ui.set_max_width(w);
                            path_label(ui, RichText::new(&pr.short).size(12.5).color(p.weak), &pr.full);
                        });
                        let copied = self.just_copied(&pr.full);
                        let label = if copied { S::Copied } else { S::CopyPath };
                        if ui
                            .add(
                                egui::Button::new(RichText::new(label.get(lang)).size(12.0).color(p.weak))
                                    .fill(Color32::TRANSPARENT)
                                    .stroke(Stroke::new(1.0, p.border))
                                    .corner_radius(6)
                                    .min_size(vec2(0.0, 22.0)),
                            )
                            .on_hover_text(&pr.full)
                            .clicked()
                        {
                            self.copy(ui, &pr.full);
                        }
                        let b = if pr.unsaved {
                            Badge {
                                text: S::BadgeUnsaved.get(lang).to_owned(),
                                tone: Tone::Warn,
                                tip: String::new(),
                            }
                        } else {
                            Badge {
                                text: S::BadgeSaved.get(lang).to_owned(),
                                tone: Tone::Muted,
                                tip: String::new(),
                            }
                        };
                        badge(ui, &b);
                    }
                }
            });
            // Mode and online targets (ADR-0029).
            if let Ok(s) = &v.status
                && !v.gone
            {
                ui.add_space(6.0);
                self.policy_rows(ui, v.pid, s, now);
            }
            ui.add_space(10.0);
            ui.separator();

            // Details (closed) and actions (right).
            let details = v.details(lang, now);
            egui::CollapsingHeader::new(RichText::new(S::Details.get(lang)).size(13.0).color(p.weak))
                .id_salt(("details", v.pid))
                .default_open(self.details_open)
                .show(ui, |ui| {
                    // Two columns without egui::Grid: a Grid sizes its columns from the last frame and
                    // does not wrap a long value at the window edge (it widened the card instead).
                    let font = FontId::proportional(12.5);
                    let widest = details
                        .iter()
                        .map(|f| {
                            ui.painter()
                                .layout_no_wrap(f.label.clone(), font.clone(), p.weak)
                                .size()
                                .x
                        })
                        .fold(0.0, f32::max);
                    let col = label_column_width(widest, ui.available_width());
                    ui.spacing_mut().item_spacing.y = 6.0;
                    for f in &details {
                        ui.horizontal_top(|ui| {
                            ui.allocate_ui_with_layout(vec2(col, 0.0), Layout::top_down(Align::Min), |ui| {
                                ui.set_width(col);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&f.label).font(font.clone()).color(p.weak),
                                    )
                                    .wrap(),
                                );
                            });
                            ui.add_space(14.0 - ui.spacing().item_spacing.x);
                            ui.add(
                                egui::Label::new(RichText::new(&f.value).size(13.0).color(p.tone(f.tone)))
                                    .wrap(),
                            );
                        });
                    }
                });
            ui.add_space(4.0);
            let requested = self.stops.get(&v.pid).map(Instant::elapsed);
            if let Some(t) = requested.filter(|t| *t >= FORCE_AFTER) {
                ui.horizontal(|ui| {
                    glyph_circle(ui, Glyph::Bang, p.warn, 16.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(tr(lang, S::ForceHint, &[("t", &duration(lang, t.as_secs()))]))
                                .color(p.warn),
                        )
                        .wrap(),
                    );
                });
            }
            // Right-aligned buttons that go on a second line (still from the right) when narrow.
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), 32.0),
                Layout::right_to_left(Align::Center).with_main_wrap(true),
                |ui| {
                    // Stop controls (ADR-0027), rightmost.
                    if v.gone {
                        if secondary(ui, true, S::ActRemove.get(lang)).clicked() {
                            servers::remove_entry(v);
                            self.last_scan = None;
                        }
                    } else if let Some(t) = requested {
                        if t >= FORCE_AFTER {
                            if danger(ui, true, S::ActForceStop.get(lang), false).clicked() {
                                self.confirm = Some(Confirm::Force(v.pid));
                            }
                        } else {
                            ui.add(egui::Spinner::new().size(14.0).color(p.warn));
                            ui.label(
                                RichText::new(tr(
                                    lang,
                                    S::BadgeStopRequested,
                                    &[("t", &duration(lang, t.as_secs()))],
                                ))
                                .size(12.5)
                                .color(p.weak),
                            );
                        }
                    } else if v.status.is_ok() && danger(ui, true, S::ActStop.get(lang), false).clicked() {
                        self.confirm = Some(Confirm::Stop(v.pid));
                    }
                    ui.add_space(6.0);
                    if let Ok(s) = &v.status
                        && secondary(ui, true, S::ActOpenData.get(lang)).clicked()
                    {
                        self.open(Path::new(&s.data_dir));
                    }
                    if let Some(r) = v.project_root()
                        && secondary(ui, true, S::ActOpenProjects.get(lang)).clicked()
                    {
                        self.open(&r);
                    }
                    if secondary(ui, v.log_file().is_some(), S::ActShowLog.get(lang)).clicked() {
                        self.log.selected = v.log_file();
                        self.log.last = None;
                        self.tab = Tab::Log;
                    }
                },
            );
        });
    }

    /// Mode selector, online targets and the state of a request sent to this server (ADR-0029).
    fn policy_rows(&mut self, ui: &mut egui::Ui, pid: u32, s: &tia_mcp::status::ServerStatus, now: u64) {
        let p = Pal::of(ui);
        let lang = self.lang();
        let live = policy::supports_live_change(s) && s.stopping.is_none();
        // Mode
        labeled_row(ui, S::ModeLabel.get(lang), 32.0, |ui| {
            let current = policy::mode_of(s);
            let mut sel = current.unwrap_or_default();
            let opts: Vec<(Mode, &str)> = Mode::ALL
                .iter()
                .map(|m| (*m, policy::mode_label(lang, *m)))
                .collect();
            ui.add_enabled_ui(live, |ui| {
                if segmented(ui, &mut sel, &opts) && Some(sel) != current {
                    self.confirm = Some(Confirm::Mode(pid, sel));
                }
            });
            // One piece: goes to the next line whole instead of breaking after "da".
            ui.add(
                egui::Label::new(
                    RichText::new(policy::source_label(lang, &s.mode_source))
                        .size(12.0)
                        .color(p.weak),
                )
                .extend(),
            );
        });
        // Targets
        ui.add_space(4.0);
        labeled_row(ui, S::TargetsLabel.get(lang), 22.0, |ui| {
            if s.allowed_targets.is_empty() {
                ui.label(RichText::new(S::TargetsNone.get(lang)).size(12.5).color(p.weak));
            }
            for t in &s.allowed_targets {
                // A chip is a frame: measured, so it goes to the next line when it does not fit, and
                // its text cut ("…", whole on hover) when it is longer than a whole line.
                let mono = FontId::monospace(12.5);
                let x_w = if live {
                    text_width(ui, "×", FontId::proportional(14.0))
                        + 2.0 * ui.spacing().button_padding.x
                        + ui.spacing().item_spacing.x
                } else {
                    0.0
                };
                wrap_before(ui, text_width(ui, t, mono.clone()) + 18.0 + x_w);
                let text_max = (ui.max_rect().width() - 18.0 - x_w).max(40.0);
                egui::Frame::new()
                    .fill(p.surface2)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(CornerRadius::same(7))
                    .inner_margin(Margin::symmetric(8, 2))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.scope(|ui| {
                                ui.set_max_width(text_max);
                                ui.add(
                                    egui::Label::new(RichText::new(t).font(mono.clone()).color(p.text))
                                        .truncate(),
                                )
                                .on_hover_text(t);
                            });
                            if live
                                && ui
                                    .add(egui::Button::new(RichText::new("×").color(p.bad)).frame(false))
                                    .on_hover_text(tr(lang, S::ActRemoveTarget, &[("t", t)]))
                                    .clicked()
                            {
                                self.confirm = Some(Confirm::Targets(
                                    pid,
                                    policy::remove_target(&s.allowed_targets, t),
                                ));
                            }
                        });
                    });
            }
            if !s.targets_source.is_empty() {
                ui.add(
                    egui::Label::new(
                        RichText::new(policy::source_label(lang, &s.targets_source))
                            .size(12.0)
                            .color(p.weak),
                    )
                    .extend(),
                );
            }
        });
        if live {
            let mut form = self.target_forms.remove(&pid).unwrap_or_default();
            let mut add = None;
            labeled_row(ui, "", 32.0, |ui| {
                add = target_form(ui, lang, &mut form, &format!("srv-{pid}"));
                if policy::has_override(s) && secondary(ui, true, S::ActFollowConfig.get(lang)).clicked() {
                    self.confirm = Some(Confirm::Follow(pid));
                }
            });
            match add {
                Some(Ok(spec)) => match policy::add_target(&s.allowed_targets, &spec) {
                    Ok(new) if new != s.allowed_targets => {
                        self.confirm = Some(Confirm::Targets(pid, new));
                        form = TargetInput {
                            kind: form.kind,
                            ..TargetInput::default()
                        };
                    }
                    Ok(_) => {}
                    Err(e) => self.error = Some(e),
                },
                Some(Err(e)) => self.error = Some(e),
                None => {}
            }
            self.target_forms.insert(pid, form);
        }
        if let Some(e) = &s.config_error {
            labeled_row(ui, "", 20.0, |ui| {
                glyph_circle(ui, Glyph::Bang, p.warn, 16.0);
                ui.add(
                    egui::Label::new(RichText::new(tr(lang, S::ConfigError, &[("err", e)])).color(p.warn))
                        .wrap(),
                );
            });
        }
        if !s.restart_needed.is_empty() {
            labeled_row(ui, "", 20.0, |ui| {
                ui.label(
                    RichText::new(tr(
                        lang,
                        S::RestartNeeded,
                        &[("what", &s.restart_needed.join(", "))],
                    ))
                    .size(12.5)
                    .color(p.weak),
                );
            });
        }
        if let Some(pd) = self.pending.get(&pid) {
            let state = pd.state(Some(s), now);
            let (g, c) = match state {
                PendingState::Sent => (None, p.weak),
                PendingState::Applied => (Some(Glyph::Check), p.good),
                PendingState::NotApplied => (Some(Glyph::Bang), p.warn),
            };
            labeled_row(ui, "", 20.0, |ui| {
                match g {
                    Some(g) => {
                        glyph_circle(ui, g, c, 16.0);
                    }
                    None => {
                        ui.add(egui::Spinner::new().size(14.0).color(p.accent));
                    }
                }
                ui.label(RichText::new(pd.text(lang, state)).size(12.5).color(c));
            });
        }
    }

    fn attention_banner(
        &mut self,
        ui: &mut egui::Ui,
        pid: u32,
        s: &tia_mcp::status::ServerStatus,
        a: &tia_mcp::status::Attention,
    ) {
        let p = Pal::of(ui);
        let lang = self.lang();
        let (title, body) = servers::attention_text_of(lang, s, a);
        // A call that only may ask for a password is information (blue), not "needs you" (orange).
        let quiet = servers::is_quiet(s, a);
        let color = if quiet { p.info } else { p.attn };
        let focus_worker = match servers::password_ask(s) {
            Some(servers::PasswordAsk::WindowOpen { worker_pid })
                if a.kind == tia_mcp::status::AttentionKind::PasswordPrompt =>
            {
                worker_pid
            }
            _ => None,
        };
        let status_dir = self.paths.status_dir();
        let mut focus_error = None;
        egui::Frame::new()
            .fill(p.tint(color, if ui.visuals().dark_mode { 0.16 } else { 0.08 }))
            .stroke(Stroke::new(if quiet { 1.0 } else { 1.5 }, color))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(14, 12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_top(|ui| {
                    if quiet {
                        status_dot(ui, color, 14.0);
                        ui.add_space(4.0);
                    } else {
                        warning_triangle(ui, color, 24.0);
                    }
                    ui.add_space(6.0);
                    ui.vertical(|ui| {
                        ui.label(heading(title, 15.5).color(p.text));
                        ui.add(egui::Label::new(RichText::new(body).size(13.5).color(p.text)).wrap());
                        if let Some(worker) = focus_worker {
                            ui.add_space(6.0);
                            if primary(ui, true, S::BtnShowPasswordWindow.get(lang)).clicked()
                                && let Err(e) = tia_mcp::status::request_password_focus(&status_dir, worker)
                            {
                                focus_error = Some(e.to_string());
                            }
                        }
                        let tech = [a.tool.as_str(), a.action.as_str(), a.message.as_str()]
                            .iter()
                            .filter(|s| !s.is_empty())
                            .copied()
                            .collect::<Vec<_>>()
                            .join(" · ");
                        if !tech.is_empty() {
                            egui::CollapsingHeader::new(
                                RichText::new(S::TechDetails.get(lang)).size(11.5).color(p.weak),
                            )
                            .id_salt(("tech", pid, a.since_ms, a.kind as u8))
                            .default_open(false)
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(tech).monospace().size(11.5).color(p.weak),
                                    )
                                    .wrap(),
                                );
                            });
                        }
                    });
                });
            });
        if let Some(e) = focus_error {
            self.error = Some(e);
        }
    }

    // ---------------------------------------------------------------------------------------------
    // Guided setup

    fn stepper(&mut self, ui: &mut egui::Ui) {
        let p = Pal::of(ui);
        let lang = self.lang();
        let names = [
            S::StepChecks,
            S::StepAgent,
            S::StepFolders,
            S::StepMode,
            S::StepStrategy,
            S::StepReview,
            S::StepFinish,
        ];
        let w = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(vec2(w, 60.0), Sense::hover());
        let gap = w / STEPS as f32;
        let r = 13.0;
        let y = rect.top() + r + 2.0;
        let xs: Vec<f32> = (0..STEPS).map(|i| rect.left() + gap * (i as f32 + 0.5)).collect();
        let cur = self.setup.step;
        for i in 0..STEPS - 1 {
            let c = if i < cur { p.accent } else { p.border };
            ui.painter().line_segment(
                [pos2(xs[i] + r + 4.0, y), pos2(xs[i + 1] - r - 4.0, y)],
                Stroke::new(2.0, c),
            );
        }
        for (i, name) in names.iter().enumerate() {
            let c = pos2(xs[i], y);
            let hit = egui::Rect::from_center_size(pos2(xs[i], rect.top() + 30.0), vec2(gap, 60.0));
            let resp = ui.interact(hit, ui.make_persistent_id(("setup-step", i)), Sense::click());
            let pt = ui.painter();
            if i < cur {
                pt.circle_filled(c, r, p.accent);
                let s = Stroke::new(2.2, Color32::WHITE);
                pt.line_segment([c + vec2(-5.0, 0.0), c + vec2(-1.5, 3.8)], s);
                pt.line_segment([c + vec2(-1.5, 3.8), c + vec2(5.5, -4.0)], s);
            } else if i == cur {
                pt.circle_filled(c, r + 3.0, p.tint(p.accent, 0.25));
                pt.circle_filled(c, r, p.accent);
                pt.text(
                    c,
                    Align2::CENTER_CENTER,
                    (i + 1).to_string(),
                    semibold(13.0),
                    Color32::WHITE,
                );
            } else {
                pt.circle_filled(c, r, if resp.hovered() { p.surface2 } else { p.surface });
                pt.circle_stroke(c, r, Stroke::new(1.5, p.border));
                pt.text(
                    c,
                    Align2::CENTER_CENTER,
                    (i + 1).to_string(),
                    FontId::proportional(13.0),
                    p.weak,
                );
            }
            let (font, col) = if i == cur {
                (semibold(12.5), p.text)
            } else {
                (FontId::proportional(12.5), p.weak)
            };
            // Cut with "…" to the width of its column: at small widths the names overlapped.
            let mut job = egui::text::LayoutJob::simple_singleline(name.get(lang).to_owned(), font, col);
            job.wrap = egui::text::TextWrapping::truncate_at_width((gap - 6.0).max(12.0));
            let galley = pt.layout_job(job);
            let elided = galley.elided;
            let at = pos2(xs[i], y + r + 12.0) - galley.size() / 2.0;
            pt.galley(at, galley, col);
            let resp = if elided {
                resp.on_hover_text(name.get(lang))
            } else {
                resp
            };
            if resp.clicked() {
                self.setup.step = i;
            }
        }
    }

    fn setup_tab(&mut self, ui: &mut egui::Ui) {
        let p = Pal::of(ui);
        let lang = self.lang();
        self.stepper(ui);
        ui.add_space(8.0);
        let step = self.setup.step;
        let (title, desc) = match step {
            0 => (S::Step1Title, Some(S::Step1Desc)),
            1 => (S::Step2Title, Some(S::Step2Desc)),
            2 => (S::Step3Title, Some(S::Step3Desc)),
            3 => (S::Step4Title, Some(S::Step4Desc)),
            4 => (S::Step5Title, Some(S::Step5Desc)),
            5 => (S::Step6Title, Some(S::Step6Desc)),
            _ => (S::Step7Title, None),
        };
        card(&p, Stroke::new(1.0, p.border)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(tr(
                    lang,
                    S::StepOf,
                    &[("n", &(step + 1).to_string()), ("total", &STEPS.to_string())],
                ))
                .size(12.0)
                .color(p.accent),
            );
            ui.label(heading(title.get(lang), 21.0).color(p.text));
            if let Some(d) = desc {
                ui.label(RichText::new(d.get(lang)).color(p.weak));
            }
            ui.add_space(14.0);
            match step {
                0 => self.step_checks(ui),
                1 => self.step_agent(ui),
                2 => self.step_folders(ui),
                3 => self.step_mode(ui),
                4 => self.step_strategy(ui),
                5 => self.step_review(ui),
                _ => self.step_finish(ui),
            }
            ui.add_space(16.0);
            ui.separator();
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if secondary(ui, step > 0, S::Back.get(lang)).clicked() {
                    self.setup.step -= 1;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if step + 1 < STEPS {
                        let ok = step != 1 || !self.setup.choices.needs_project_dir();
                        if primary(ui, ok, S::Next.get(lang)).clicked() {
                            self.setup.step += 1;
                        }
                    } else if primary(ui, true, S::FinalServers.get(lang)).clicked() {
                        self.tab = Tab::Servers;
                    }
                });
            });
        });
    }

    fn step_checks(&mut self, ui: &mut egui::Ui) {
        let p = Pal::of(ui);
        let lang = self.lang();
        let busy = self.setup.busy.is_some();
        match self.setup.checks.clone() {
            None => {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().color(p.accent));
                    ui.label(RichText::new(S::Checking.get(lang)).color(p.weak));
                });
            }
            Some(r) => {
                let n = |s: Status| r.checks.iter().filter(|c| c.status == s).count().to_string();
                ui.label(
                    RichText::new(tr(
                        lang,
                        S::ChecksSummary,
                        &[
                            ("ok", &n(Status::Ok)),
                            ("warn", &n(Status::Warn)),
                            ("fail", &n(Status::Fail)),
                        ],
                    ))
                    .size(13.0)
                    .color(p.weak),
                );
                ui.add_space(6.0);
                for (i, c) in r.checks.iter().enumerate() {
                    if i > 0 {
                        ui.add(egui::Separator::default().spacing(10.0));
                    }
                    let (g, col) = match c.status {
                        Status::Ok => (Glyph::Check, p.good),
                        Status::Warn => (Glyph::Bang, p.warn),
                        Status::Fail => (Glyph::Cross, p.bad),
                        Status::Info => (Glyph::Info, p.info),
                    };
                    ui.horizontal_top(|ui| {
                        glyph_circle(ui, g, col, 20.0);
                        ui.add_space(4.0);
                        ui.vertical(|ui| {
                            ui.add(egui::Label::new(RichText::new(&c.message).color(p.text)).wrap());
                            if let Some(f) = &c.fix {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(tr(lang, S::CheckFix, &[("fix", f)]))
                                            .size(12.5)
                                            .color(p.weak),
                                    )
                                    .wrap(),
                                );
                            }
                        });
                    });
                }
                for l in &r.install {
                    ui.add(egui::Label::new(RichText::new(l).monospace().size(12.0).color(p.weak)).wrap());
                }
            }
        }
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            if secondary(ui, !busy, S::RunChecks.get(lang)).clicked() {
                self.run_setup(Action::Check);
            }
            if secondary(ui, !busy && self.server_exe.is_file(), S::UpdateWorker.get(lang)).clicked() {
                self.run_setup(Action::UpdateWorker);
            }
            if busy {
                ui.add(egui::Spinner::new().color(p.accent));
            }
        });
        ui.checkbox(&mut self.setup.choices.update_host, S::UpdateHost.get(lang));
        if let Some((Action::UpdateWorker, r)) = &self.setup.result {
            for l in &r.install {
                ui.add(egui::Label::new(RichText::new(l).monospace().size(12.0).color(p.weak)).wrap());
            }
        }
        ui.add_space(6.0);
        let (key, col) = if self.server_exe.is_file() {
            (S::SetupServerExe, p.weak)
        } else {
            (S::SetupServerMissing, p.bad)
        };
        ui.label(
            RichText::new(tr(lang, key, &[("path", &self.server_exe.display().to_string())]))
                .size(11.5)
                .color(col),
        );
    }

    /// A large selectable option: radio mark, title, help, optional "Recommended" badge.
    fn option_card(
        ui: &mut egui::Ui,
        selected: bool,
        title: &str,
        help: &str,
        recommended: Option<&str>,
    ) -> bool {
        let p = Pal::of(ui);
        let fill = if selected {
            p.tint(p.accent, if ui.visuals().dark_mode { 0.14 } else { 0.06 })
        } else {
            p.surface
        };
        let stroke = if selected {
            Stroke::new(1.5, p.accent)
        } else {
            Stroke::new(1.0, p.border)
        };
        let resp = egui::Frame::new()
            .fill(fill)
            .stroke(stroke)
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(14, 11))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                    let c = r.center();
                    if selected {
                        ui.painter().circle_filled(c, 9.0, p.accent);
                        ui.painter().circle_filled(c, 3.5, Color32::WHITE);
                    } else {
                        ui.painter().circle_stroke(c, 8.0, Stroke::new(1.5, p.weak));
                    }
                    ui.add_space(4.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.horizontal(|ui| {
                            ui.label(heading(title, 15.0).color(p.text));
                            if let Some(r) = recommended {
                                badge(
                                    ui,
                                    &Badge {
                                        text: r.to_owned(),
                                        tone: Tone::Good,
                                        tip: String::new(),
                                    },
                                );
                            }
                        });
                        ui.add(egui::Label::new(RichText::new(help).size(13.0).color(p.weak)).wrap());
                    });
                });
            })
            .response;
        ui.add_space(6.0);
        resp.interact(Sense::click()).clicked()
    }

    fn step_agent(&mut self, ui: &mut egui::Ui) {
        let p = Pal::of(ui);
        let lang = self.lang();
        let c = &mut self.setup.choices;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
            for cl in wizard::CLIENTS {
                let sel = c.client == cl;
                // margins 32 + stroke 3; at least 120 wide (below)
                wrap_before(
                    ui,
                    text_width(ui, wizard::client_label(cl), semibold(14.5)).max(120.0) + 35.0,
                );
                let resp = egui::Frame::new()
                    .fill(if sel {
                        p.tint(p.accent, if ui.visuals().dark_mode { 0.14 } else { 0.06 })
                    } else {
                        p.surface
                    })
                    .stroke(if sel {
                        Stroke::new(1.5, p.accent)
                    } else {
                        Stroke::new(1.0, p.border)
                    })
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::symmetric(16, 12))
                    .show(ui, |ui| {
                        ui.set_min_width(120.0);
                        ui.label(heading(wizard::client_label(cl), 14.5).color(if sel {
                            p.accent
                        } else {
                            p.text
                        }));
                    })
                    .response;
                if resp.interact(Sense::click()).clicked() {
                    c.client = cl;
                }
            }
        });
        let mut pick_project = false;
        if wizard::has_project_scope(c.client) {
            ui.add_space(14.0);
            ui.label(RichText::new(S::ScopeLabel.get(lang)).size(12.5).color(p.weak));
            segmented(
                ui,
                &mut c.scope,
                &[
                    (Scope::Project, S::ScopeProject.get(lang)),
                    (Scope::User, S::ScopeUser.get(lang)),
                ],
            );
        }
        if c.effective_scope() == Scope::Project {
            ui.add_space(10.0);
            ui.label(RichText::new(S::ProjectDir.get(lang)).size(12.5).color(p.weak));
            ui.horizontal_wrapped(|ui| {
                let d = c
                    .project_dir
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                ui.add(egui::Label::new(RichText::new(d).monospace().color(p.text)).wrap());
                pick_project = secondary(ui, true, S::Choose.get(lang)).clicked();
            });
        }
        if pick_project {
            self.pick_folder(true);
        }
    }

    fn step_folders(&mut self, ui: &mut egui::Ui) {
        let p = Pal::of(ui);
        let lang = self.lang();
        let c = &mut self.setup.choices;
        if c.roots.is_empty() {
            ui.horizontal(|ui| {
                glyph_circle(ui, Glyph::Info, p.info, 18.0);
                ui.add(egui::Label::new(RichText::new(S::RootsDefault.get(lang)).color(p.weak)).wrap());
            });
        }
        let mut remove = None;
        for (i, r) in c.roots.iter().enumerate() {
            egui::Frame::new()
                .fill(p.surface2)
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(12, 6))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    // Remove first from the right; the path is cut ("…", whole path on hover) to the
                    // width left instead of pushing the button out of the window.
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(egui::Button::new(RichText::new(S::Remove.get(lang)).size(12.5)).small())
                                .clicked()
                            {
                                remove = Some(i);
                            }
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                let full = r.display().to_string();
                                path_label(ui, RichText::new(&full).monospace().color(p.text), &full);
                            });
                        });
                    });
                });
            ui.add_space(4.0);
        }
        if let Some(i) = remove {
            c.roots.remove(i);
        }
        ui.add_space(8.0);
        if secondary(ui, true, S::AddFolders.get(lang)).clicked() {
            self.pick_folder(false);
        }
    }

    fn step_mode(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang();
        for (m, title, help, rec) in [
            (Mode::Readonly, S::ModeReadonlyTitle, S::ModeReadonlyHelp, true),
            (Mode::Edit, S::ModeEditTitle, S::ModeEditHelp, false),
            (Mode::Online, S::ModeOnlineTitle, S::ModeOnlineHelp, false),
        ] {
            let sel = self.setup.choices.mode == m;
            if Self::option_card(
                ui,
                sel,
                title.get(lang),
                help.get(lang),
                rec.then(|| S::Recommended.get(lang)),
            ) {
                self.setup.choices.mode = m;
            }
        }
    }

    fn step_strategy(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang();
        for (s, title, help, rec) in [
            (
                EditStrategy::Direct,
                S::StrategyDirectTitle,
                S::StrategyDirectHelp,
                true,
            ),
            (
                EditStrategy::Copy,
                S::StrategyCopyTitle,
                S::StrategyCopyHelp,
                false,
            ),
        ] {
            let sel = self.setup.choices.strategy == s;
            if Self::option_card(
                ui,
                sel,
                title.get(lang),
                help.get(lang),
                rec.then(|| S::Recommended.get(lang)),
            ) {
                self.setup.choices.strategy = s;
            }
        }
    }

    fn step_review(&mut self, ui: &mut egui::Ui) {
        let p = Pal::of(ui);
        let lang = self.lang();
        let busy = self.setup.busy.is_some();
        match self.setup.preview.clone() {
            None => {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().color(p.accent));
                    ui.label(RichText::new(S::PreviewWaiting.get(lang)).color(p.weak));
                });
            }
            Some(r) => {
                if let Some(c) = &r.client {
                    match c["file"].as_str() {
                        Some(f) => {
                            labeled_row(ui, S::PreviewFile.get(lang), 22.0, |ui| {
                                ui.add(egui::Label::new(RichText::new(f).monospace().color(p.text)).wrap());
                                if let Some(a) = c["action"].as_str() {
                                    badge(
                                        ui,
                                        &Badge {
                                            text: a.to_owned(),
                                            tone: Tone::Normal,
                                            tip: tr(lang, S::PreviewAction, &[("action", a)]),
                                        },
                                    );
                                }
                            });
                        }
                        None => {
                            ui.label(RichText::new(S::PreviewNoFile.get(lang)).color(p.weak));
                        }
                    }
                    if let Some(sn) = c["snippet"].as_str() {
                        ui.add_space(4.0);
                        code_box(ui, sn);
                    }
                    let cmds: Vec<String> = c["commands"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect();
                    if !cmds.is_empty() {
                        ui.add_space(8.0);
                        ui.label(RichText::new(S::PreviewRun.get(lang)).size(12.5).color(p.weak));
                        for cmd in cmds {
                            ui.horizontal_wrapped(|ui| {
                                ui.add(
                                    egui::Label::new(RichText::new(&cmd).monospace().color(p.text)).wrap(),
                                );
                                let label = if self.just_copied(&cmd) {
                                    S::Copied
                                } else {
                                    S::Copy
                                };
                                if ui.small_button(label.get(lang)).clicked() {
                                    self.copy(ui, &cmd);
                                }
                            });
                        }
                    }
                }
                ui.add_space(8.0);
                ui.label(
                    RichText::new(S::PreviewCommand.get(lang))
                        .size(12.5)
                        .color(p.weak),
                );
                code_box(ui, &r.command.display_line());
            }
        }
        ui.add_space(12.0);
        let can_write = !busy && !self.setup.choices.needs_project_dir() && self.server_exe.is_file();
        ui.horizontal(|ui| {
            if primary(ui, can_write, S::WriteConfig.get(lang)).clicked() {
                self.run_setup(Action::WriteConfig);
            }
            if self.setup.busy == Some(Action::WriteConfig) {
                ui.add(egui::Spinner::new().color(p.accent));
            }
        });
        if let Some((Action::WriteConfig, r)) = self.setup.result.clone()
            && let Some(c) = &r.client
        {
            ui.add_space(8.0);
            let file = c["file"].as_str().unwrap_or("");
            let action = c["action"].as_str().unwrap_or("");
            match c["error"].as_str() {
                Some(e) => {
                    ui.horizontal(|ui| {
                        glyph_circle(ui, Glyph::Cross, p.bad, 18.0);
                        ui.add(egui::Label::new(RichText::new(e).color(p.bad)).wrap());
                    });
                }
                None => {
                    ui.horizontal(|ui| {
                        glyph_circle(ui, Glyph::Check, p.good, 18.0);
                        ui.add(
                            egui::Label::new(RichText::new(format!("{action}: {file}")).color(p.text)).wrap(),
                        );
                    });
                    if let Some(b) = c["backup"].as_str() {
                        ui.add(
                            egui::Label::new(RichText::new(format!("backup: {b}")).size(12.0).color(p.weak))
                                .wrap(),
                        );
                    }
                }
            }
        }
    }

    fn step_finish(&mut self, ui: &mut egui::Ui) {
        let p = Pal::of(ui);
        let lang = self.lang();
        let hint = self.setup.choices.client.timeout_hint();
        let items = [
            S::FinalRestart.get(lang).to_owned(),
            S::FinalApproval.get(lang).to_owned(),
            tr(lang, S::FinalTimeout, &[("hint", hint)]),
            S::FinalTry.get(lang).to_owned(),
        ];
        for (i, t) in items.iter().enumerate() {
            ui.horizontal_top(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::hover());
                ui.painter()
                    .circle_filled(r.center(), 12.0, p.tint(p.accent, 0.2));
                ui.painter().text(
                    r.center(),
                    Align2::CENTER_CENTER,
                    (i + 1).to_string(),
                    semibold(13.0),
                    p.accent,
                );
                ui.add_space(4.0);
                ui.add(egui::Label::new(RichText::new(t).size(14.0).color(p.text)).wrap());
            });
            ui.add_space(8.0);
        }
    }

    fn pick_folder(&mut self, single: bool) {
        if self.setup.pick_rx.is_some() {
            return;
        }
        let (tx, rx) = channel();
        let lang = self.lang();
        let initial = if single {
            self.setup.choices.project_dir.clone()
        } else {
            self.setup.choices.roots.first().cloned().or_else(|| {
                tia_mcp::discover::default_project_roots(tia_mcp::discover::home_dir().as_deref())
                    .into_iter()
                    .next()
            })
        };
        std::thread::spawn(move || {
            let mut d = rfd::FileDialog::new();
            if let Some(i) = initial.filter(|i| i.is_dir()) {
                d = d.set_directory(i);
            }
            let p = if single {
                Picked::ProjectDir(d.set_title(S::ProjectDir.get(lang)).pick_folder())
            } else {
                Picked::Roots(d.set_title(tia_mcp::setup::PICKER_TITLE).pick_folders())
            };
            let _ = tx.send(p);
        });
        self.setup.pick_rx = Some(rx);
    }

    // ---------------------------------------------------------------------------------------------
    // Log

    fn log_tab(&mut self, ui: &mut egui::Ui) {
        let p = Pal::of(ui);
        let lang = self.lang();
        let choices = self.log_choices();
        if choices.is_empty() {
            card(&p, Stroke::new(1.0, p.border)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    glyph_circle(ui, Glyph::Info, p.info, 20.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(tr(
                                lang,
                                S::LogNone,
                                &[("path", &self.paths.logs_dir().display().to_string())],
                            ))
                            .color(p.text),
                        )
                        .wrap(),
                    );
                });
                ui.add_space(8.0);
                if secondary(ui, true, S::LogOpenFolder.get(lang)).clicked() {
                    let d = self.paths.logs_dir();
                    self.open(&d);
                }
            });
            return;
        }
        let text = self.log.text.clone();
        let lines = logview::filter(&text, self.log.level.min(), &self.log.query);
        let total = text.lines().count();
        card(&p, Stroke::new(1.0, p.border))
            .inner_margin(Margin::symmetric(14, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                // The right-aligned parts first, then the rest in the width left, wrapping: the fixed
                // 330 px list and 220 px search pushed the buttons over the list at small widths.
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if secondary(ui, true, S::LogOpenFolder.get(lang)).clicked() {
                            let d = self.paths.logs_dir();
                            self.open(&d);
                        }
                        if let Some(path) = self.log.selected.clone()
                            && secondary(ui, true, S::LogOpenFile.get(lang)).clicked()
                        {
                            let _ = open_in_notepad(&path);
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center).with_main_wrap(true), |ui| {
                            ui.label(RichText::new(S::LogSource.get(lang)).size(12.5).color(p.weak));
                            let current = self
                                .log
                                .selected
                                .as_ref()
                                .and_then(|s| choices.iter().find(|(q, _)| q == s).map(|(_, l)| l.clone()))
                                .unwrap_or_default();
                            // The list takes the room left (up to 330), its text cut with "…": the
                            // width of a ComboBox is a minimum, its text alone sets how wide it gets
                            // unless the room it is given is bounded.
                            let w = field_width(line_room(ui), 330.0, 140.0);
                            wrap_before(ui, w);
                            ui.scope(|ui| {
                                ui.set_max_width(w);
                                egui::ComboBox::from_id_salt("logsel")
                                    .selected_text(current)
                                    .truncate()
                                    .width(w)
                                    .show_ui(ui, |ui| {
                                        for (path, label) in &choices {
                                            if ui
                                                .selectable_label(
                                                    self.log.selected.as_ref() == Some(path),
                                                    label,
                                                )
                                                .clicked()
                                            {
                                                self.log.selected = Some(path.clone());
                                                self.log.last = None;
                                            }
                                        }
                                    });
                            });
                        });
                    });
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(tr(
                                lang,
                                S::LogShown,
                                &[("shown", &lines.len().to_string()), ("total", &total.to_string())],
                            ))
                            .size(12.0)
                            .color(p.weak),
                        );
                        ui.with_layout(Layout::left_to_right(Align::Center).with_main_wrap(true), |ui| {
                            segmented(
                                ui,
                                &mut self.log.level,
                                &[
                                    (LevelFilter::All, S::LvAll.get(lang)),
                                    (LevelFilter::Info, S::LvInfo.get(lang)),
                                    (LevelFilter::Warn, S::LvWarn.get(lang)),
                                    (LevelFilter::Error, S::LvError.get(lang)),
                                ],
                            );
                            ui.add_space(6.0);
                            let auto = S::LogAuto.get(lang);
                            let check_w = text_width(ui, auto, egui::TextStyle::Body.resolve(ui.style()))
                                + ui.spacing().icon_width
                                + ui.spacing().icon_spacing
                                + ui.spacing().item_spacing.x;
                            ui.add(
                                egui::TextEdit::singleline(&mut self.log.query)
                                    .hint_text(S::LogSearch.get(lang))
                                    .desired_width(field_width(line_room(ui) - check_w - 16.0, 220.0, 100.0))
                                    .margin(Margin::symmetric(8, 5)),
                            );
                            ui.checkbox(&mut self.log.auto, auto);
                        });
                    });
                });
            });
        ui.add_space(10.0);
        let mono = FontId::monospace(12.5);
        let row_h = ui.fonts_mut(|f| f.row_height(&mono)) + 2.0;
        egui::Frame::new()
            .fill(p.code_bg)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.set_height(ui.available_height());
                egui::ScrollArea::both()
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show_rows(ui, row_h, lines.len(), |ui, range| {
                        for (lv, line) in &lines[range] {
                            ui.add(egui::Label::new(log_line(&p, *lv, line, &mono)).extend());
                        }
                    });
            });
    }

    // ---------------------------------------------------------------------------------------------
    // Settings

    fn settings_tab(&mut self, ui: &mut egui::Ui) {
        let p = Pal::of(ui);
        let lang = self.lang();
        let section = |ui: &mut egui::Ui, title: &str, body: &mut dyn FnMut(&mut egui::Ui)| {
            card(&p, Stroke::new(1.0, p.border)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(heading(title, 16.0).color(p.text));
                ui.add_space(8.0);
                body(ui);
            });
            ui.add_space(12.0);
        };

        let mut autostart_change = None;
        let mut notif_changed = false;
        let mut register = false;
        section(ui, S::SecGeneral.get(lang), &mut |ui| {
            let mut on = self.autostart_on.unwrap_or(false);
            if ui
                .add_enabled(
                    self.autostart_on.is_some(),
                    egui::Checkbox::new(&mut on, S::SetAutostart.get(lang)),
                )
                .changed()
            {
                autostart_change = Some(on);
            }
            notif_changed = ui
                .checkbox(&mut self.settings.notifications, S::SetNotifications.get(lang))
                .changed();
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                let (state, tone) = match self.shortcut {
                    Some(true) => (S::ShortcutOk, Tone::Good),
                    _ => (S::ShortcutMissing, Tone::Muted),
                };
                ui.label(RichText::new(S::SetShortcut.get(lang)).color(p.text));
                badge(
                    ui,
                    &Badge {
                        text: state.get(lang).to_owned(),
                        tone,
                        tip: shell::AUMID.to_owned(),
                    },
                );
                if self.shortcut_rx.is_some() {
                    ui.add(egui::Spinner::new().color(p.accent));
                } else if self.shortcut == Some(false) {
                    register = secondary(ui, true, S::ShortcutCreate.get(lang)).clicked();
                }
            });
        });
        if let Some(on) = autostart_change {
            match autostart::set_enabled(&self.app_exe, on) {
                Ok(()) => self.autostart_on = autostart::is_enabled(&self.app_exe),
                Err(e) => self.error = Some(e),
            }
        }
        if notif_changed {
            self.save_settings();
        }
        if register {
            let (tx, rx) = channel();
            let exe = self.app_exe.clone();
            let dir = shell::icon_dir();
            std::thread::spawn(move || {
                let _ = tx.send(shell::register(&exe, &dir));
            });
            self.shortcut_rx = Some(rx);
        }

        let mut theme = self.settings.theme;
        let mut lang_sel = self.settings.lang;
        section(ui, S::SecAppearance.get(lang), &mut |ui| {
            egui::Grid::new("appearance")
                .num_columns(2)
                .spacing([16.0, 10.0])
                .show(ui, |ui| {
                    ui.label(RichText::new(S::SetTheme.get(lang)).color(p.weak));
                    segmented(
                        ui,
                        &mut theme,
                        &[
                            (Theme::System, S::ThemeSystem.get(lang)),
                            (Theme::Light, S::ThemeLight.get(lang)),
                            (Theme::Dark, S::ThemeDark.get(lang)),
                        ],
                    );
                    ui.end_row();
                    ui.label(RichText::new(S::SetLanguage.get(lang)).color(p.weak));
                    let opts: Vec<(Lang, &str)> = Lang::ALL.iter().map(|l| (*l, l.label())).collect();
                    segmented(ui, &mut lang_sel, &opts);
                    ui.end_row();
                });
        });
        if theme != self.settings.theme {
            self.settings.theme = theme;
            self.theme_override = None;
            self.save_settings();
        }
        if lang_sel != self.settings.lang {
            self.settings.lang = lang_sel;
            self.lang_override = None;
            self.save_settings();
        }

        // Defaults for the servers: config.toml (ADR-0029).
        let cfg_path = tia_mcp::user_config::config_path(&self.paths.data_dir);
        let mut save = None;
        if self.defaults.is_none() {
            self.defaults = Some(Defaults::load(&self.paths.data_dir));
        }
        let defaults = self.defaults.clone().unwrap_or_default();
        let (mut mode, mut targets) = self
            .defaults_edit
            .clone()
            .unwrap_or_else(|| (defaults.effective_mode(), defaults.targets.clone()));
        let mut form = std::mem::take(&mut self.defaults_form);
        let mut form_error = None;
        section(ui, S::SecDefaults.get(lang), &mut |ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(tr(
                        lang,
                        S::DefaultsHelp,
                        &[("path", &cfg_path.display().to_string())],
                    ))
                    .size(12.5)
                    .color(p.weak),
                )
                .wrap(),
            );
            ui.add_space(8.0);
            if let Some(e) = &defaults.error {
                ui.horizontal(|ui| {
                    glyph_circle(ui, Glyph::Bang, p.warn, 16.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(tr(lang, S::ConfigError, &[("err", e)])).color(p.warn),
                        )
                        .wrap(),
                    );
                });
                ui.add_space(6.0);
            }
            labeled_row(ui, S::ModeLabel.get(lang), 32.0, |ui| {
                let opts: Vec<(Mode, &str)> = Mode::ALL
                    .iter()
                    .map(|m| (*m, policy::mode_label(lang, *m)))
                    .collect();
                segmented(ui, &mut mode, &opts);
            });
            ui.add_space(4.0);
            labeled_row(ui, S::TargetsLabel.get(lang), 22.0, |ui| {
                if targets.is_empty() {
                    ui.label(RichText::new(S::TargetsNone.get(lang)).size(12.5).color(p.weak));
                }
                let mut remove = None;
                for t in &targets {
                    ui.label(RichText::new(t).monospace().size(12.5).color(p.text));
                    if ui
                        .add(egui::Button::new(RichText::new("×").color(p.bad)).frame(false))
                        .on_hover_text(tr(lang, S::ActRemoveTarget, &[("t", t)]))
                        .clicked()
                    {
                        remove = Some(t.clone());
                    }
                }
                if let Some(r) = remove {
                    targets = policy::remove_target(&targets, &r);
                }
            });
            labeled_row(ui, "", 32.0, |ui| {
                match target_form(ui, lang, &mut form, "defaults") {
                    Some(Ok(spec)) => match policy::add_target(&targets, &spec) {
                        Ok(v) => {
                            targets = v;
                            form = TargetInput {
                                kind: form.kind,
                                ..TargetInput::default()
                            };
                        }
                        Err(e) => form_error = Some(e),
                    },
                    Some(Err(e)) => form_error = Some(e),
                    None => {}
                }
            });
            ui.add_space(8.0);
            let changed = defaults.mode.unwrap_or_default() != mode
                || defaults.targets != targets
                || defaults.mode.is_none();
            if primary(ui, changed && defaults.error.is_none(), S::ActSave.get(lang)).clicked() {
                save = Some((mode, targets.clone()));
            }
        });
        self.defaults_form = form;
        self.defaults_edit = Some((mode, targets));
        if let Some(e) = form_error {
            self.error = Some(e);
        }
        if let Some((mode, targets)) = save {
            match policy::preview_defaults(&self.paths.data_dir, mode, &targets) {
                Ok(diff) if diff.is_empty() => {
                    self.notice = Some((S::DefaultsUnchanged.get(lang).to_owned(), String::new()));
                }
                Ok(diff) => self.confirm = Some(Confirm::Defaults(mode, targets, diff)),
                Err(e) => self.error = Some(tr(lang, S::ConfigError, &[("err", &e)])),
            }
        }

        let data_dir = self.paths.data_dir.clone();
        let mut open_data = false;
        section(ui, S::SecAbout.get(lang), &mut |ui| {
            ui.label(RichText::new(tr(lang, S::SetVersion, &[("v", VERSION)])).color(p.text));
            ui.add(
                egui::Label::new(
                    RichText::new(tr(
                        lang,
                        S::SetDataDir,
                        &[("path", &data_dir.display().to_string())],
                    ))
                    .color(p.text),
                )
                .wrap(),
            );
            open_data = secondary(ui, true, S::ActOpenData.get(lang)).clicked();
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                glyph_circle(ui, Glyph::Info, p.info, 16.0);
                ui.add(
                    egui::Label::new(RichText::new(S::SetPrivacy.get(lang)).size(12.5).color(p.weak)).wrap(),
                );
            });
        });
        if open_data {
            self.open(&data_dir);
        }
    }

    fn save_settings(&mut self) {
        if let Err(e) = self.settings.save(&self.paths.settings_file()) {
            self.error = Some(e.to_string());
        }
    }

    fn open(&mut self, p: &Path) {
        if let Err(e) = open_in_explorer(p) {
            self.error = Some(format!("{}: {e}", p.display()));
        }
    }

    fn screenshot_step(&mut self, ctx: &egui::Context) {
        let Some((path, frames)) = self.screenshot.as_mut() else {
            return;
        };
        if *frames == u32::MAX {
            return; // requested already
        }
        *frames += 1;
        // Let the first scans, the checks and the preview settle (a few frames, ~20 s at most).
        let settled = self.setup.busy.is_none() && *frames > 8 && self.procs_seen;
        if !(settled || *frames > 400) {
            ctx.request_repaint_after(Duration::from_millis(50));
            return;
        }
        let path = path.clone();
        *frames = u32::MAX;
        // Layout facts of the frame shot, next to the picture (written first: the PNG marks the end).
        if let Some(d) = path.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let mut side = path.clone().into_os_string();
        side.push(".layout.txt");
        let _ = std::fs::write(
            side,
            format!(
                "overflow_px={:.1}\nwidth_pt={:.1}\nheight_pt={:.1}\nservers={}\n",
                self.overflow,
                ctx.content_rect().width(),
                ctx.content_rect().height(),
                self.views.iter().filter(|v| !v.gone).count()
            ),
        );
        let ctx2 = ctx.clone();
        ctx.request_screenshot(move |img| {
            let rgba: Vec<u8> = img.pixels().iter().flat_map(|p| p.to_array()).collect();
            let w = u32::try_from(img.resolution()[0]).unwrap_or(0);
            let h = u32::try_from(img.resolution()[1]).unwrap_or(0);
            if let Ok(png) = tia_mcp_control::png::encode_rgba(w, h, &rgba) {
                if let Some(d) = path.parent() {
                    let _ = std::fs::create_dir_all(d);
                }
                let _ = std::fs::write(&path, png);
            }
            ctx2.send_viewport_cmd(egui::ViewportCommand::Close);
            ctx2.request_repaint();
        });
        ctx.request_repaint();
    }
}

/// One log line: time dimmed, level coloured, message in the text colour.
fn log_line(p: &Pal, lv: Option<Level>, line: &str, font: &FontId) -> egui::text::LayoutJob {
    use egui::text::{LayoutJob, TextFormat};
    let mut job = LayoutJob::default();
    let fmt = |c: Color32| TextFormat {
        font_id: font.clone(),
        color: c,
        ..TextFormat::default()
    };
    let Some(lv) = lv else {
        job.append(line, 0.0, fmt(p.weak));
        return job;
    };
    let (name, c) = match lv {
        Level::Trace => ("TRACE", p.weak),
        Level::Debug => ("DEBUG", p.weak),
        Level::Info => ("INFO", p.info),
        Level::Warn => ("WARN", p.warn),
        Level::Error => ("ERROR", p.bad),
    };
    match line.find(name) {
        Some(i) => {
            job.append(&line[..i], 0.0, fmt(p.weak));
            job.append(name, 0.0, fmt(c));
            let rest = &line[i + name.len()..];
            let body = if matches!(lv, Level::Warn | Level::Error) {
                c
            } else {
                p.text
            };
            job.append(rest, 0.0, fmt(body));
        }
        None => job.append(line, 0.0, fmt(p.text)),
    }
    job
}

fn short_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

impl eframe::App for ControlApp {
    /// eframe calls `logic` on every pass, also while the window is minimized, hidden or occluded (then
    /// `ui` is skipped): the scans and the requests of the tray (Quit, show) are handled here, so Quit
    /// closes a window that is not in the foreground too.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.tick(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let p = Pal::of(ui);
        egui::Panel::top("header")
            .frame(
                egui::Frame::new()
                    .fill(p.surface)
                    .stroke(Stroke::new(1.0, p.border))
                    .inner_margin(Margin::symmetric(18, 10)),
            )
            .show(ui, |ui| self.header(ui));
        if let Some(e) = self.error.clone() {
            egui::Panel::bottom("error")
                .frame(
                    egui::Frame::new()
                        .fill(p.tint(p.bad, 0.15))
                        .stroke(Stroke::new(1.0, p.bad))
                        .inner_margin(Margin::symmetric(18, 8)),
                )
                .show(ui, |ui| {
                    // OK first from the right; the message wraps in the width left.
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                            if ui.small_button("OK").clicked() {
                                self.error = None;
                            }
                            ui.with_layout(Layout::left_to_right(Align::Min), |ui| {
                                glyph_circle(ui, Glyph::Cross, p.bad, 18.0);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!("{}: {e}", self.t(S::ErrorTitle)))
                                            .color(p.text),
                                    )
                                    .wrap(),
                                );
                            });
                        });
                    });
                });
        }
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(p.bg)
                    .inner_margin(Margin::symmetric(20, 16)),
            )
            .show(ui, |ui| {
                // The right edge of the window content, before anything is laid out: egui widens `max_rect`
                // to include whatever goes past it.
                let right = ui.max_rect().right();
                self.summary_bar(ui);
                if let Some((t, b)) = self.notice.clone() {
                    ui.add_space(10.0);
                    let p = Pal::of(ui);
                    egui::Frame::new()
                        .fill(p.tint(p.info, if ui.visuals().dark_mode { 0.14 } else { 0.08 }))
                        .stroke(Stroke::new(1.0, p.tint(p.info, 0.5)))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::symmetric(14, 10))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            // OK first from the right: the text, laid out first, took the whole width
                            // and pushed the button out of the window.
                            ui.horizontal_top(|ui| {
                                ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                                    if ui.small_button("OK").clicked() {
                                        self.notice = None;
                                    }
                                    ui.with_layout(Layout::left_to_right(Align::Min), |ui| {
                                        glyph_circle(ui, Glyph::Info, p.info, 18.0);
                                        ui.vertical(|ui| {
                                            ui.label(heading(&t, 14.5).color(p.text));
                                            ui.add(
                                                egui::Label::new(RichText::new(&b).size(13.0).color(p.text))
                                                    .wrap(),
                                            );
                                        });
                                    });
                                });
                            });
                        });
                }
                ui.add_space(14.0);
                match self.tab {
                    Tab::Log => self.log_tab(ui),
                    tab => {
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| match tab {
                                Tab::Servers => self.servers_tab(ui),
                                Tab::Setup => self.setup_tab(ui),
                                _ => self.settings_tab(ui),
                            });
                    }
                }
                // A row wider than the window widens the scroll area (egui grows it to its content in
                // the direction that does not scroll) and the panel with it: measured for the resize test.
                self.overflow = (ui.min_rect().right() - right).max(0.0);
            });
        self.confirm_dialog(&ctx);
        self.screenshot_step(&ctx);
    }
}

pub fn run(args: &Args, paths: &Paths) -> ExitCode {
    // One window: a second start asks the first one to come to the front.
    let lock = if args.screenshot.is_some() {
        None
    } else {
        match InstanceLock::try_acquire(&paths.window_lock()) {
            Some(l) => Some(l),
            None => {
                let _ = instance::request_show(&paths.show_request());
                return ExitCode::SUCCESS;
            }
        }
    };
    let _ = std::fs::remove_file(paths.show_request());
    // A Quit of an earlier tray with no window running must not close this new window.
    let _ = std::fs::remove_file(paths.quit_request());
    let lang = args.lang.unwrap_or(Settings::load(&paths.settings_file()).lang);
    let size = 64;
    let icon = egui::IconData {
        rgba: icon::rgba(Variant::App, size),
        width: size,
        height: size,
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(S::AppTitle.get(lang))
            .with_inner_size(args.size.unwrap_or(Vec2::new(960.0, 800.0)))
            .with_min_inner_size([640.0, 460.0])
            .with_icon(icon),
        ..Default::default()
    };
    let app = ControlApp::new(args, paths, lock);
    let run = eframe::run_native(
        "tia-mcp-control",
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_fonts(system_fonts());
            apply_style(&cc.egui_ctx);
            Ok(Box::new(app))
        }),
    );
    match run {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

/// The fonts installed with Windows (no font is embedded in the exe, ADR-0024): the first readable one
/// of each list. Segoe UI Semibold for headings; Segoe UI Symbol as a fallback for a few symbols.
fn system_fonts() -> egui::FontDefinitions {
    let dir = std::env::var_os("WINDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
        .join("Fonts");
    let mut defs = egui::FontDefinitions::empty();
    let mut add = |family: FontFamily, files: &[&str]| {
        for f in files {
            if let Ok(bytes) = std::fs::read(dir.join(f)) {
                let name = (*f).to_owned();
                defs.font_data
                    .entry(name.clone())
                    .or_insert_with(|| Arc::new(egui::FontData::from_owned(bytes)));
                defs.families.entry(family.clone()).or_default().push(name);
            }
        }
    };
    add(
        FontFamily::Proportional,
        &["segoeui.ttf", "arial.ttf", "seguisym.ttf"],
    );
    add(
        FontFamily::Monospace,
        &["consola.ttf", "cour.ttf", "seguisym.ttf"],
    );
    add(
        FontFamily::Name(SEMIBOLD.into()),
        &["seguisb.ttf", "segoeui.ttf", "arial.ttf", "seguisym.ttf"],
    );
    defs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_field_shrinks_with_the_line_but_not_below_its_minimum() {
        assert_eq!(field_width(1000.0, 220.0, 110.0), 220.0);
        assert_eq!(field_width(200.0, 220.0, 110.0), 192.0);
        assert_eq!(field_width(50.0, 220.0, 110.0), 110.0);
        // A negative room (the reserve took it all) still gives the minimum.
        assert_eq!(field_width(-40.0, 180.0, 90.0), 90.0);
    }

    #[test]
    fn the_label_column_follows_the_widest_label_within_bounds() {
        // Short labels: the minimum column.
        assert_eq!(label_column_width(40.0, 800.0), LABEL_W - 20.0);
        // The widest label sets the column (rounded up).
        assert_eq!(label_column_width(110.2, 800.0), 111.0);
        // Never more than 40 % of the width: the values keep most of the room.
        assert_eq!(label_column_width(300.0, 500.0), 200.0);
        // On a very narrow line the minimum still holds.
        assert_eq!(label_column_width(300.0, 100.0), LABEL_W - 20.0);
    }
}
