//! Vigil screens: Dashboard, Detail, Alerts, Settings and About, plus the persistent shell.

use std::path::Path;

use craft::egui::{
    self, Align, Align2, Color32, CornerRadius, Margin, RichText, Sense, Stroke, StrokeKind, Ui,
    Vec2,
};
use vigil_core::analysis::{
    Candle, FactorKey, FactorState, IndicatorSet, SignalLabel, compute_indicators,
};
use vigil_core::config::{AlertKind, Alerts, Config, ValidationIssue};
use vigil_core::{Asset, AssetKind, Bar, DataStatus, Quote, SessionInfo};

use crate::format;
use crate::i18n::{Lang, resolve_language_setting, tr};
use crate::theme::{
    Palette, card_frame, card_frame_compact, mono, mono_medium, sans, sans_medium, sans_semibold,
};

/// Top-level screens reachable from the sidebar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    /// Market overview.
    Dashboard,
    /// One asset.
    Detail,
    /// Alert settings and history placeholder.
    Alerts,
    /// Paths, language and configuration reload.
    Settings,
    /// Version and credits.
    About,
}

impl Screen {
    /// All screens in navigation order.
    pub const ALL: [Screen; 5] = [
        Screen::Dashboard,
        Screen::Detail,
        Screen::Alerts,
        Screen::Settings,
        Screen::About,
    ];

    /// Stable name used in `ui.ron`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dashboard => "dashboard",
            Self::Detail => "detail",
            Self::Alerts => "alerts",
            Self::Settings => "settings",
            Self::About => "about",
        }
    }

    /// Parse a name from `ui.ron`; unknown names fall back to the Dashboard.
    pub fn parse_name(name: &str) -> Self {
        match name {
            "detail" => Self::Detail,
            "alerts" => Self::Alerts,
            "settings" => Self::Settings,
            "about" => Self::About,
            _ => Self::Dashboard,
        }
    }

    /// English catalog source for the navigation label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Dashboard => "Dashboard",
            Self::Detail => "Detail",
            Self::Alerts => "Alerts",
            Self::Settings => "Settings",
            Self::About => "About",
        }
    }
}

/// Dashboard layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// Cards grouped by market section.
    Cards,
    /// One dense table.
    Table,
}

impl Layout {
    /// Stable name used in `ui.ron`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cards => "cards",
            Self::Table => "table",
        }
    }

    /// Toggle between Cards and Table.
    pub const fn toggled(self) -> Self {
        match self {
            Self::Cards => Self::Table,
            Self::Table => Self::Cards,
        }
    }
}

/// Data for the Detail screen: completed 1h closes (oldest first) and the shared indicators.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DetailData {
    /// Completed 1h closes, oldest first.
    pub closes: Vec<f64>,
    /// Shared indicators computed from the same bars.
    pub indicators: IndicatorSet,
}

impl DetailData {
    /// Build from completed bars, oldest first. Uses the split-adjusted close and high/low when present.
    pub fn from_bars(bars: &[Bar]) -> Self {
        let candles: Vec<Candle> = bars
            .iter()
            .map(|bar| match (bar.high, bar.low) {
                (Some(high), Some(low)) => Candle::with_high_low(high, low, bar.adj_close),
                _ => Candle::close_only(bar.adj_close),
            })
            .collect();
        Self {
            closes: candles.iter().map(|candle| candle.close).collect(),
            indicators: compute_indicators(&candles),
        }
    }
}

/// Compact per-asset data for dashboard cards and the table.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct AssetSummary {
    /// Asset key.
    pub key: String,
    /// Recent hourly closes, oldest first, for the card sparkline.
    pub closes: Vec<f64>,
    /// RSI(14) over the cached 1h bars.
    pub rsi: Option<f64>,
    /// Composite signal label over the cached 1h bars.
    pub signal: Option<SignalLabel>,
}

/// UI state that persists to `ui.ron`.
#[derive(Clone, Debug, PartialEq)]
pub struct UiState {
    /// Current screen.
    pub screen: Screen,
    /// Dashboard layout.
    pub layout: Layout,
    /// Asset key opened on the Detail screen.
    pub selected_asset: Option<String>,
    /// Effective language for this frame.
    pub lang: Lang,
    /// Configured language setting: `auto`, `en` or `pt-pt`.
    pub language_setting: String,
}

impl UiState {
    /// Build from persisted `ui.ron` fields and the configured language setting.
    pub fn from_parts(
        screen: &str,
        layout: &str,
        saved_language: &str,
        configured_language: &str,
        selected_asset: Option<String>,
    ) -> Self {
        let language_setting = if configured_language == "auto"
            || configured_language == "en"
            || configured_language == "pt-pt"
        {
            configured_language.to_owned()
        } else if matches!(saved_language, "auto" | "en" | "pt-pt") {
            saved_language.to_owned()
        } else {
            "auto".to_owned()
        };
        let layout = if layout == "table" {
            Layout::Table
        } else {
            Layout::Cards
        };
        Self {
            screen: Screen::parse_name(screen),
            layout,
            selected_asset,
            lang: resolve_language_setting(&language_setting),
            language_setting,
        }
    }
}

/// User intent returned by one rendered frame.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum UiAction {
    /// No action.
    #[default]
    None,
    /// Refresh quotes now.
    Refresh,
    /// Re-read `config.toml` and validate it.
    ReloadConfig,
    /// Persist a new `general.language` value (`auto`, `en`, `pt-pt`).
    SetLanguage(String),
    /// Persist the system notification switch.
    SetNotifications(bool),
    /// Show one system test notification.
    TestNotification,
    /// Check the latest GitHub release.
    CheckForUpdates,
}

/// Read-only data passed into the renderer.
pub struct ViewModel<'a> {
    /// Data freshness.
    pub status: DataStatus,
    /// Quotes loaded from cache and live refreshes.
    pub quotes: &'a [Quote],
    /// Watchlist in section order.
    pub watchlist: &'a [Asset],
    /// Effective configuration.
    pub config: &'a Config,
    /// Resolved `config.toml` path, if persistence is enabled.
    pub config_path: Option<&'a Path>,
    /// Resolved data folder, if enabled.
    pub data_path: Option<&'a Path>,
    /// Resolved log folder, if enabled.
    pub log_path: Option<&'a Path>,
    /// Warning when config loading failed or was moved aside.
    pub config_warning: Option<&'a str>,
    /// Warning when SQLite is unavailable and quotes cannot be cached.
    pub store_warning: Option<&'a str>,
    /// Semantic configuration issues.
    pub validation_issues: &'a [ValidationIssue],
    /// Last refresh error, if any.
    pub last_error: Option<&'a str>,
    /// Timestamp of the last successful load/refresh (Unix seconds).
    pub last_success_ts: Option<i64>,
    /// Application version.
    pub version: &'a str,
    /// Detail screen data for the selected asset, when loaded.
    pub detail: Option<&'a DetailData>,
    /// Per-asset card summaries (sparkline closes, RSI, signal) from cached 1h bars.
    pub summaries: &'a [AssetSummary],
    /// US market session at render time.
    pub us_session: SessionInfo,
    /// Euronext Lisbon session at render time.
    pub lisbon_session: SessionInfo,
    /// Seconds until the next scheduled refresh, if the service is running.
    pub next_refresh_secs: Option<u64>,
    /// Result of the last "Test notification" action, shown in Settings.
    pub notification_status: Option<&'a str>,
    /// Result of the last update check, shown in Settings.
    pub update_status: Option<&'a str>,
}

/// Render one frame inside the root `Ui` and return the user action.
pub fn show(ui: &mut Ui, state: &mut UiState, view: &ViewModel<'_>) -> UiAction {
    let p = Palette::from_craft_theme();
    let lang = state.lang;
    let mut action = UiAction::None;

    // Drop a saved selection whose asset left the watchlist.
    if let Some(key) = state.selected_asset.as_deref()
        && !view.watchlist.iter().any(|asset| asset.key == key)
    {
        state.selected_asset = None;
    }

    // Keyboard shortcuts, ignored while a text field has focus.
    if !ui.ctx().text_edit_focused() {
        let (refresh, layout, screen_key) = ui.ctx().input(|i| {
            let refresh = i.key_pressed(egui::Key::R)
                && !i.modifiers.ctrl
                && !i.modifiers.command
                && !i.modifiers.alt;
            let layout = i.key_pressed(egui::Key::C)
                && !i.modifiers.ctrl
                && !i.modifiers.command
                && !i.modifiers.alt;
            let screen = if i.key_pressed(egui::Key::Num1) {
                Some(Screen::Dashboard)
            } else if i.key_pressed(egui::Key::Num2) {
                Some(Screen::Detail)
            } else if i.key_pressed(egui::Key::Num3) {
                Some(Screen::Alerts)
            } else if i.key_pressed(egui::Key::Num4) {
                Some(Screen::Settings)
            } else if i.key_pressed(egui::Key::Num5) {
                Some(Screen::About)
            } else {
                None
            };
            (refresh, layout, screen)
        });
        if refresh {
            action = UiAction::Refresh;
        }
        if layout && state.screen == Screen::Dashboard {
            state.layout = state.layout.toggled();
        }
        if let Some(screen) = screen_key {
            state.screen = screen;
        }
    }

    sidebar(ui, &p, state, lang, view.version);
    header(ui, &p, state, lang, view, &mut action);
    status_bar(ui, &p, lang, view);

    egui::CentralPanel::default()
        .frame(egui::Frame::new().fill(p.bg).inner_margin(Margin::same(24)))
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| match state.screen {
                    Screen::Dashboard => dashboard(ui, &p, state, view, lang),
                    Screen::Detail => detail(ui, &p, state, view, lang),
                    Screen::Alerts => alerts(ui, &p, view, lang),
                    Screen::Settings => settings(ui, &p, state, view, lang, &mut action),
                    Screen::About => about(ui, &p, view, lang),
                });
        });

    action
}

fn sidebar(ui: &mut Ui, p: &Palette, state: &mut UiState, lang: Lang, version: &str) {
    egui::Panel::left("vigil-nav")
        .resizable(false)
        .exact_size(216.0)
        .frame(
            egui::Frame::new()
                .fill(p.sidebar)
                .inner_margin(Margin::symmetric(14, 20)),
        )
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                draw_brand_icon(ui, p, 32.0);
                ui.add_space(4.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.label(
                        RichText::new("VIGIL")
                            .font(sans_semibold(18.0))
                            .color(p.text),
                    );
                    ui.label(
                        RichText::new(tr(lang, "MARKET WATCH"))
                            .font(mono_medium(8.5))
                            .color(p.text_muted),
                    );
                });
            });
            ui.add_space(24.0);
            ui.label(
                RichText::new(tr(lang, "Workspace"))
                    .font(mono_medium(9.0))
                    .color(p.text_faint),
            );
            ui.add_space(8.0);
            for screen in Screen::ALL {
                if nav_button(
                    ui,
                    p,
                    screen,
                    tr(lang, screen.label()),
                    state.screen == screen,
                ) {
                    state.screen = screen;
                }
                ui.add_space(4.0);
            }
            ui.add_space(22.0);
            ui.separator();
            ui.add_space(8.0);
            ui.label(
                RichText::new(format!("v{version} · MIT"))
                    .font(mono_medium(10.0))
                    .color(p.text_faint),
            );
            ui.label(
                RichText::new("Marcelo Salvador · Bandua Studio")
                    .font(sans(10.0))
                    .color(p.text_faint),
            );
        });
}

fn nav_button(ui: &mut Ui, p: &Palette, screen: Screen, label: &str, selected: bool) -> bool {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 38.0), Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, label)
    });
    let fill = if selected {
        p.accent.gamma_multiply(0.14)
    } else if response.hovered() {
        p.raised
    } else {
        Color32::TRANSPARENT
    };
    let border = if selected {
        p.accent.gamma_multiply(0.5)
    } else {
        Color32::TRANSPARENT
    };
    if fill != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, CornerRadius::same(10), fill);
    }
    if border != Color32::TRANSPARENT {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(10),
            Stroke::new(1.0, border),
            StrokeKind::Inside,
        );
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(10),
            Stroke::new(2.0, p.accent),
            StrokeKind::Inside,
        );
    }
    let text_color = if selected {
        p.accent
    } else if response.hovered() {
        p.text
    } else {
        p.text_muted
    };
    let icon = egui::Rect::from_min_size(
        rect.left_center() + Vec2::new(12.0, -8.0),
        Vec2::splat(16.0),
    );
    draw_nav_icon(ui.painter(), icon, screen, text_color);
    ui.painter().text(
        rect.left_center() + Vec2::new(38.0, 0.0),
        Align2::LEFT_CENTER,
        label,
        sans_medium(13.0),
        text_color,
    );
    response.clicked()
}

/// Minimal line icons for the five screens, drawn to match the sidebar mockups.
fn draw_nav_icon(painter: &egui::Painter, rect: egui::Rect, screen: Screen, color: Color32) {
    let stroke = Stroke::new(1.5, color);
    let o = rect.min;
    let pt = |x: f32, y: f32| egui::pos2(o.x + x, o.y + y);
    match screen {
        Screen::Dashboard => {
            for (x, y) in [(0.0, 0.0), (9.0, 0.0), (0.0, 9.0), (9.0, 9.0)] {
                let square = egui::Rect::from_min_size(pt(x + 0.5, y + 0.5), Vec2::splat(6.0));
                painter.rect_stroke(square, CornerRadius::same(1), stroke, StrokeKind::Inside);
            }
        }
        Screen::Detail => {
            painter.add(egui::Shape::line(
                vec![pt(1.0, 12.0), pt(5.5, 7.5), pt(9.5, 10.0), pt(15.0, 4.0)],
                stroke,
            ));
        }
        Screen::Alerts => draw_bell_icon(painter, rect, color),
        Screen::Settings => {
            for (y, knob) in [(3.5, 10.5), (8.0, 5.0), (12.5, 11.5)] {
                painter.line_segment([pt(1.0, y), pt(15.0, y)], stroke);
                painter.circle_filled(pt(knob, y), 2.0, color);
            }
        }
        Screen::About => {
            painter.circle_stroke(pt(8.0, 8.0), 6.5, stroke);
            painter.circle_filled(pt(8.0, 4.6), 1.0, color);
            painter.line_segment([pt(8.0, 7.2), pt(8.0, 11.5)], stroke);
        }
    }
}

/// Bell outline used by the Alerts nav item and the header bell button.
fn draw_bell_icon(painter: &egui::Painter, rect: egui::Rect, color: Color32) {
    let stroke = Stroke::new(1.5, color);
    let o = rect.min;
    let scale = rect.width() / 16.0;
    let pt = |x: f32, y: f32| egui::pos2(o.x + x * scale, o.y + y * scale);
    painter.add(egui::Shape::line(
        vec![
            pt(2.5, 12.5),
            pt(4.5, 10.5),
            pt(4.5, 6.0),
            pt(8.0, 2.5),
            pt(11.5, 6.0),
            pt(11.5, 10.5),
            pt(13.5, 12.5),
            pt(2.5, 12.5),
        ],
        stroke,
    ));
    painter.circle_filled(pt(8.0, 14.5), scale, color);
}

/// Two circular arrows for the "Next update" pill.
fn draw_refresh_icon(painter: &egui::Painter, rect: egui::Rect, color: Color32) {
    let c = rect.center();
    let r = 3.8;
    let stroke = Stroke::new(1.4, color);
    let arc = |a0: f32, a1: f32| -> Vec<egui::Pos2> {
        (0..=12)
            .map(|i| {
                let a = a0 + (a1 - a0) * i as f32 / 12.0;
                egui::pos2(c.x + r * a.cos(), c.y + r * a.sin())
            })
            .collect()
    };
    painter.add(egui::Shape::line(arc(-1.2, 1.9), stroke));
    painter.add(egui::Shape::line(
        arc(std::f32::consts::PI - 1.2, std::f32::consts::PI + 1.9),
        stroke,
    ));
    for angle in [1.9_f32, std::f32::consts::PI + 1.9] {
        let tip = egui::pos2(c.x + r * angle.cos(), c.y + r * angle.sin());
        let tx = -angle.sin();
        let ty = angle.cos();
        let back = egui::pos2(tip.x - tx * 3.2, tip.y - ty * 3.2);
        let nx = -ty * 2.2;
        let ny = tx * 2.2;
        painter.line_segment([tip, egui::pos2(back.x + nx, back.y + ny)], stroke);
        painter.line_segment([tip, egui::pos2(back.x - nx, back.y - ny)], stroke);
    }
}

/// Seconds as `MM:SS`, or `HH:MM:SS` when the interval is longer than an hour.
fn format_countdown(secs: u64) -> String {
    let minutes = secs / 60;
    let seconds = secs % 60;
    if minutes >= 60 {
        format!("{:02}:{:02}:{:02}", minutes / 60, minutes % 60, seconds)
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

fn next_update_pill(ui: &mut Ui, p: &Palette, lang: Lang, secs: u64, compact: bool) {
    let response = egui::Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(12, 9))
        .show(ui, |ui| {
            // The header row is right-to-left, so add the contents in reverse
            // to show: refresh icon, "Next update" caption, countdown.
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 7.0;
                ui.label(
                    RichText::new(format_countdown(secs))
                        .font(mono_medium(11.0))
                        .color(p.text),
                );
                if !compact {
                    ui.label(
                        RichText::new(tr(lang, "Next update"))
                            .font(sans(11.0))
                            .color(p.text_muted),
                    );
                }
                let (icon, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                draw_refresh_icon(ui.painter(), icon, p.text_muted);
            });
        })
        .response;
    // The caption is hidden on narrow windows; keep the meaning in a tooltip.
    response.on_hover_text(tr(lang, "Next update"));
}

fn bell_button(ui: &mut Ui, p: &Palette, lang: Lang, active: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(36.0), Sense::click());
    let hovered = response.hovered();
    let radius = CornerRadius::same(10);
    ui.painter()
        .rect_filled(rect, radius, if hovered { p.raised } else { p.surface });
    let focused = response.has_focus();
    let border = if active { p.accent } else { p.border };
    ui.painter()
        .rect_stroke(rect, radius, Stroke::new(1.0, border), StrokeKind::Inside);
    if focused {
        ui.painter()
            .rect_stroke(rect, radius, Stroke::new(2.0, p.accent), StrokeKind::Inside);
    }
    let color = if active {
        p.accent
    } else if hovered {
        p.text
    } else {
        p.text_muted
    };
    draw_bell_icon(
        ui.painter(),
        egui::Rect::from_center_size(rect.center(), Vec2::splat(16.0)),
        color,
    );
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tr(lang, "Alerts")));
    let keyboard = focused
        && ui.input(|input| {
            input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Space)
        });
    let clicked = response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tr(lang, "Alerts"))
        .clicked();
    clicked || keyboard
}

fn header(
    ui: &mut Ui,
    p: &Palette,
    state: &mut UiState,
    lang: Lang,
    view: &ViewModel<'_>,
    action: &mut UiAction,
) {
    egui::Panel::top("vigil-header")
        .exact_size(88.0)
        .frame(
            egui::Frame::new()
                .fill(p.bg)
                .inner_margin(Margin::symmetric(24, 18)),
        )
        .show(ui, |ui| {
            // Hide the "Next update" caption on narrow windows to keep the header on one row.
            let compact = ui.available_width() < 900.0;
            let mut open_alerts = false;
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(
                        RichText::new(tr(lang, state.screen.label()))
                            .font(sans_semibold(28.0))
                            .color(p.text),
                    );
                    ui.label(
                        RichText::new(screen_subtitle(state, lang, view.version))
                            .font(sans(11.5))
                            .color(p.text_muted),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    let refreshing = view.status == DataStatus::Refreshing;
                    let label = if refreshing {
                        tr(lang, "Refreshing")
                    } else {
                        tr(lang, "Refresh")
                    };
                    let button = egui::Button::new(
                        RichText::new(label)
                            .font(sans_medium(12.5))
                            .color(if refreshing { p.text_faint } else { p.bg }),
                    )
                    .fill(if refreshing { p.raised } else { p.accent })
                    .stroke(Stroke::new(
                        1.0,
                        if refreshing { p.border } else { p.accent },
                    ))
                    .corner_radius(10)
                    .min_size(Vec2::new(0.0, 36.0));
                    if ui.add_enabled(!refreshing, button).clicked() {
                        *action = UiAction::Refresh;
                    }
                    ui.add_space(8.0);
                    status_pill(ui, p, lang, view.status);
                    ui.add_space(8.0);
                    if bell_button(ui, p, lang, state.screen == Screen::Alerts) {
                        open_alerts = true;
                    }
                    if let Some(secs) = view.next_refresh_secs {
                        ui.add_space(8.0);
                        next_update_pill(ui, p, lang, secs, compact);
                    }
                });
            });
            if open_alerts {
                state.screen = Screen::Alerts;
            }
        });
}

fn screen_subtitle(state: &UiState, lang: Lang, version: &str) -> String {
    match state.screen {
        Screen::Dashboard => tr(lang, "Watchlist prices, freshness and 24h change.").to_owned(),
        Screen::Detail => tr(lang, "Asset detail").to_owned(),
        Screen::Alerts => tr(lang, "Last 30 days history · rules edited in config.toml").to_owned(),
        Screen::Settings => tr(lang, "Local preferences · nothing leaves your computer").to_owned(),
        Screen::About => format!("VIGIL {version} · Marcelo Salvador · Bandua Studio · MIT"),
    }
}

fn status_pill(ui: &mut Ui, p: &Palette, lang: Lang, status: DataStatus) {
    let color = match status {
        DataStatus::Live => p.positive,
        DataStatus::Refreshing => p.accent,
        DataStatus::Stale => p.warning,
        DataStatus::Offline => p.negative,
        DataStatus::Idle => p.text_muted,
    };
    egui::Frame::new()
        .fill(color.gamma_multiply(0.14))
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.45)))
        .corner_radius(CornerRadius::same(20))
        .inner_margin(Margin::symmetric(12, 5))
        .show(ui, |ui| {
            // Draw the dot with the painter: the default egui font has no
            // U+25CF glyph, so a text bullet renders as a missing-glyph box.
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                let (dot, _) = ui.allocate_exact_size(Vec2::splat(6.0), Sense::hover());
                ui.painter().circle_filled(dot.center(), 3.0, color);
                ui.label(
                    RichText::new(tr(lang, status.label_key()))
                        .font(mono_medium(10.5))
                        .color(color),
                );
            });
        });
}

fn status_bar(ui: &mut Ui, p: &Palette, lang: Lang, view: &ViewModel<'_>) {
    egui::Panel::bottom("vigil-status")
        .resizable(false)
        .frame(
            egui::Frame::new()
                .fill(p.bg)
                .inner_margin(Margin::symmetric(24, 10)),
        )
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr(
                        lang,
                        "Data provided by CoinGecko · Yahoo Finance (15 min delay in Lisbon)",
                    ))
                    .font(sans(10.0))
                    .color(p.text_muted),
                );
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(tr(lang, "Not financial advice"))
                            .font(sans(10.0))
                            .color(p.text_faint),
                    );
                    if let Some(err) = view.last_error {
                        ui.label(
                            RichText::new(tr(lang, err))
                                .font(sans(10.0))
                                .color(p.warning),
                        );
                    }
                    ui.label(
                        RichText::new(format!(
                            "{} {}",
                            tr(lang, "Last update:"),
                            format::time_utc(view.last_success_ts)
                        ))
                        .font(sans(10.0))
                        .color(p.text_muted),
                    );
                });
            });
        });
}

fn banner(ui: &mut Ui, p: &Palette, color: Color32, title: &str, body: Option<&str>) {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.10))
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.45)))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.label(RichText::new(title).color(color).strong());
            if let Some(body) = body {
                ui.label(RichText::new(body).size(12.0).color(p.text_muted));
            }
        });
}

fn dashboard(ui: &mut Ui, p: &Palette, state: &mut UiState, view: &ViewModel<'_>, lang: Lang) {
    market_bar(ui, p, view, lang);
    ui.add_space(16.0);
    watchlist_header(ui, p, state, view, lang);
    ui.add_space(12.0);
    if let Some(warning) = view.config_warning {
        banner(
            ui,
            p,
            p.warning,
            tr(
                lang,
                "Configuration could not be loaded; using the last valid configuration.",
            ),
            Some(warning),
        );
        ui.add_space(10.0);
    }
    if let Some(warning) = view.store_warning {
        banner(
            ui,
            p,
            p.warning,
            tr(lang, "Data store unavailable; quotes will not be cached."),
            Some(warning),
        );
        ui.add_space(10.0);
    }
    if let Some(err) = view.last_error {
        banner(
            ui,
            p,
            p.negative,
            tr(lang, "The last refresh failed."),
            Some(tr(lang, err)),
        );
        ui.add_space(10.0);
    }
    let has_any_quote = view
        .watchlist
        .iter()
        .any(|a| view.quotes.iter().any(|q| q.asset == a.key));
    if !has_any_quote {
        let message = match view.status {
            DataStatus::Refreshing => tr(lang, "Waiting for the first refresh."),
            _ => tr(lang, "No cached data. Check the connection and refresh."),
        };
        card_frame(p).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(
                RichText::new(tr(lang, "No quotes yet."))
                    .size(16.0)
                    .strong()
                    .color(p.text),
            );
            ui.label(RichText::new(message).size(12.5).color(p.text_muted));
        });
        return;
    }

    match state.layout {
        Layout::Cards => {
            let spacing = 16.0;
            let avail = ui.available_width();
            let columns = if avail >= 1080.0 {
                4
            } else if avail >= 760.0 {
                3
            } else if avail >= 520.0 {
                2
            } else {
                1
            };
            // Reserve one gap after every column, including the trailing one,
            // so the row never overflows the scroll area width.
            let card_width = ((avail - spacing * (columns + 1) as f32) / columns as f32).max(200.0);
            // The last slot holds the "Edit watchlist" info card, like the mockup.
            let entries: Vec<Option<&Asset>> = view
                .watchlist
                .iter()
                .map(Some)
                .chain(std::iter::once(None))
                .collect();
            let rows = entries.chunks(columns).len();
            for (row_index, row) in entries.chunks(columns).enumerate() {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = spacing;
                    for entry in row {
                        match entry {
                            Some(asset) => {
                                asset_card(ui, p, state, lang, view, asset, card_width);
                            }
                            None => watchlist_edit_card(ui, p, lang, card_width),
                        }
                    }
                });
                if row_index + 1 < rows {
                    ui.add_space(12.0);
                }
            }
        }
        Layout::Table => watchlist_table(ui, p, state, view, lang),
    }
}

fn summary_for<'a>(view: &'a ViewModel<'_>, key: &str) -> Option<&'a AssetSummary> {
    view.summaries.iter().find(|summary| summary.key == key)
}

/// Market bar with New York, Lisbon, crypto and watchlist cells.
fn market_bar(ui: &mut Ui, p: &Palette, view: &ViewModel<'_>, lang: Lang) {
    let width = ui.available_width();
    let height = 62.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let radius = CornerRadius::same(14);
    let painter = ui.painter();
    painter.rect_filled(rect, radius, p.surface);
    painter.rect_stroke(rect, radius, Stroke::new(1.0, p.border), StrokeKind::Inside);

    let crypto_count = view
        .watchlist
        .iter()
        .filter(|asset| asset.kind == AssetKind::Crypto)
        .count();
    let stock_count = view.watchlist.len().saturating_sub(crypto_count);
    let refresh = view.config.general.refresh_seconds;
    let us = &view.us_session;
    let lisbon = &view.lisbon_session;
    let change_word = |open: bool| {
        if open {
            tr(lang, "closes")
        } else {
            tr(lang, "opens")
        }
    };
    let status_word = |open: bool| {
        if open {
            tr(lang, "Open")
        } else {
            tr(lang, "Closed")
        }
    };
    // (label, status, dot color, full info, compact info used on narrow windows)
    let cells: [(String, String, Color32, String, Option<String>); 4] = [
        (
            tr(lang, "NEW YORK").to_owned(),
            status_word(us.is_open).to_owned(),
            if us.is_open { p.positive } else { p.text_muted },
            format!(
                "{} {} {}",
                change_word(us.is_open),
                us.change_local,
                us.zone
            ),
            Some(format!("{} {}", change_word(us.is_open), us.change_local)),
        ),
        (
            tr(lang, "LISBON").to_owned(),
            status_word(lisbon.is_open).to_owned(),
            if lisbon.is_open {
                p.positive
            } else {
                p.text_muted
            },
            format!(
                "{} {} {}",
                change_word(lisbon.is_open),
                lisbon.change_local,
                lisbon.zone
            ),
            Some(format!(
                "{} {}",
                change_word(lisbon.is_open),
                lisbon.change_local
            )),
        ),
        (
            tr(lang, "CRYPTO").to_owned(),
            "24/7".to_owned(),
            p.accent,
            format!("CoinGecko · {refresh} s"),
            Some(format!("{refresh} s")),
        ),
        (
            tr(lang, "WATCHLIST").to_owned(),
            format!("{} {}", view.watchlist.len(), tr(lang, "assets")),
            p.accent,
            format!(
                "{crypto_count} {} · {stock_count} {}",
                tr(lang, "crypto"),
                tr(lang, "stocks")
            ),
            None,
        ),
    ];
    let cell_w = width / cells.len() as f32;
    let label_font = mono_medium(8.5);
    let status_font = sans_medium(11.5);
    let info_font = mono(9.5);
    // Left dot and text need 31 px; the info is right-aligned with 18 px padding.
    let fits = |status: &str, info: &str| {
        let status_w = painter
            .layout_no_wrap(status.to_owned(), status_font.clone(), p.text)
            .size()
            .x;
        let info_w = painter
            .layout_no_wrap(info.to_owned(), info_font.clone(), p.text_muted)
            .size()
            .x;
        31.0 + status_w + 12.0 + info_w + 18.0 <= cell_w
    };
    for (index, (label, status, dot_color, info, compact)) in cells.iter().enumerate() {
        let left = rect.left() + cell_w * index as f32;
        let right = left + cell_w;
        if index > 0 {
            painter.line_segment(
                [
                    egui::pos2(left, rect.top() + 13.0),
                    egui::pos2(left, rect.bottom() - 13.0),
                ],
                Stroke::new(1.0, p.border_soft),
            );
        }
        let label_pos = egui::pos2(left + 18.0, rect.top() + 17.0);
        painter.text(
            label_pos,
            Align2::LEFT_CENTER,
            label,
            label_font.clone(),
            p.text_faint,
        );
        if index == 1 {
            let label_w = painter
                .layout_no_wrap(label.clone(), label_font.clone(), p.text_faint)
                .size()
                .x;
            painter.text(
                egui::pos2(label_pos.x + label_w + 8.0, label_pos.y),
                Align2::LEFT_CENTER,
                tr(lang, "15 MIN DELAY"),
                mono_medium(8.0),
                p.warning,
            );
        }
        let row_y = rect.bottom() - 17.0;
        painter.circle_filled(egui::pos2(left + 21.0, row_y), 3.0, *dot_color);
        painter.text(
            egui::pos2(left + 31.0, row_y),
            Align2::LEFT_CENTER,
            status,
            status_font.clone(),
            p.text,
        );
        let info = if fits(status, info) {
            Some(info.as_str())
        } else {
            compact.as_deref().filter(|compact| fits(status, compact))
        };
        if let Some(info) = info {
            painter.text(
                egui::pos2(right - 18.0, row_y),
                Align2::RIGHT_CENTER,
                info,
                info_font.clone(),
                p.text_muted,
            );
        }
    }
}

/// Watchlist heading with asset count, status legend and cards/table toggle.
fn watchlist_header(
    ui: &mut Ui,
    p: &Palette,
    state: &mut UiState,
    view: &ViewModel<'_>,
    lang: Lang,
) {
    let mut chosen: Option<Layout> = None;
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(tr(lang, "Watchlist"))
                .font(sans_semibold(17.0))
                .color(p.text),
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new(format!("{} {}", view.watchlist.len(), tr(lang, "assets")))
                .font(mono(9.5))
                .color(p.text_faint),
        );
        ui.add_space(12.0);
        for (color, key) in [
            (p.positive, "Updated"),
            (p.warning, "Cached"),
            (p.negative, "Stale"),
            (p.text_muted, "Offline"),
        ] {
            let (dot, _) = ui.allocate_exact_size(Vec2::splat(6.0), Sense::hover());
            ui.painter().circle_filled(dot.center(), 2.5, color);
            ui.add_space(3.0);
            ui.label(
                RichText::new(tr(lang, key))
                    .font(mono(9.0))
                    .color(p.text_faint),
            );
            ui.add_space(6.0);
        }
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            egui::Frame::new()
                .fill(p.raised)
                .stroke(Stroke::new(1.0, p.border))
                .corner_radius(10)
                .inner_margin(Margin::same(3))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        for (layout, key) in [(Layout::Cards, "Cards"), (Layout::Table, "Table")] {
                            let selected = state.layout == layout;
                            let button = egui::Button::new(
                                RichText::new(tr(lang, key))
                                    .font(sans_medium(11.0))
                                    .color(if selected { p.text } else { p.text_muted }),
                            )
                            .fill(if selected {
                                p.accent.gamma_multiply(0.22)
                            } else {
                                Color32::TRANSPARENT
                            })
                            .stroke(if selected {
                                Stroke::new(1.0, p.accent.gamma_multiply(0.55))
                            } else {
                                Stroke::NONE
                            })
                            .corner_radius(8)
                            .min_size(Vec2::new(58.0, 26.0));
                            if ui.add(button).clicked() {
                                chosen = Some(layout);
                            }
                        }
                    });
                });
        });
    });
    if let Some(layout) = chosen {
        state.layout = layout;
    }
}

fn watchlist_edit_card(ui: &mut Ui, p: &Palette, lang: Lang, width: f32) {
    ui.allocate_ui_with_layout(
        Vec2::new(width, 112.0),
        egui::Layout::top_down(Align::LEFT),
        |ui| {
            ui.set_min_width(width);
            ui.set_max_width(width);
            card_frame_compact(p).show(ui, |ui| {
                ui.set_min_width(width - 32.0);
                ui.spacing_mut().item_spacing.y = 4.0;
                ui.label(
                    RichText::new(tr(lang, "Edit watchlist"))
                        .font(sans_semibold(13.0))
                        .color(p.text),
                );
                ui.label(
                    RichText::new(tr(
                        lang,
                        "A watchlist lives in config.toml. Reload it in Settings.",
                    ))
                    .font(sans(10.5))
                    .color(p.text_muted),
                );
                ui.label(
                    RichText::new(tr(lang, "No visual editor in this version."))
                        .font(sans(10.0))
                        .color(p.text_faint),
                );
            });
        },
    );
}

/// Draw a small sparkline in the space available on the right of a card row.
fn kind_section_label(kind: AssetKind) -> &'static str {
    match kind {
        AssetKind::Crypto => "Crypto",
        AssetKind::UsStock => "US stocks",
        AssetKind::Psi20 => "PSI-20",
    }
}

fn card_sparkline(ui: &mut Ui, points: &[f64], color: Color32) {
    let width = ui.available_width().clamp(0.0, 66.0);
    let points: Vec<f64> = points
        .iter()
        .copied()
        .filter(|value| value.is_finite())
        .collect();
    if points.len() < 2 || width < 16.0 {
        return;
    }
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 20.0), Sense::hover());
    let min = points.iter().copied().fold(f64::INFINITY, f64::min);
    let max = points.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let span = (max - min).max(f64::EPSILON);
    let path: Vec<egui::Pos2> = points
        .iter()
        .enumerate()
        .map(|(index, value)| {
            let x = rect.left() + rect.width() * (index as f32 / (points.len() - 1) as f32);
            let y = rect.bottom() - 2.0 - (rect.height() - 4.0) * ((value - min) / span) as f32;
            egui::pos2(x, y)
        })
        .collect();
    ui.painter()
        .add(egui::Shape::line(path, Stroke::new(1.4, color)));
}

fn signal_badge(ui: &mut Ui, p: &Palette, lang: Lang, signal: SignalLabel) {
    let (key, color) = match signal {
        SignalLabel::Buy => ("BUY", p.positive),
        SignalLabel::Sell => ("SELL", p.negative),
        SignalLabel::Hold => ("HOLD", p.text_muted),
    };
    egui::Frame::new()
        .fill(color.gamma_multiply(0.16))
        .corner_radius(6)
        .inner_margin(Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(
                RichText::new(tr(lang, key))
                    .font(mono_medium(8.5))
                    .color(color),
            );
        });
}

/// Draw a rounded asset logo from `assets/logos/`, or a letter badge if missing.
fn asset_logo(ui: &mut Ui, p: &Palette, symbol: &str, size: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let radius = CornerRadius::same((size * 0.28).round() as u8);
    if let Some(texture) = crate::logos::texture(ui.ctx(), symbol) {
        egui::Image::new(egui::load::SizedTexture::new(texture, rect.size()))
            .corner_radius(radius)
            .paint_at(ui, rect);
    } else {
        let painter = ui.painter();
        painter.rect_filled(rect, radius, p.raised);
        painter.rect_stroke(rect, radius, Stroke::new(1.0, p.border), StrokeKind::Inside);
        let initial = symbol
            .chars()
            .next()
            .map(|c| c.to_ascii_uppercase().to_string())
            .unwrap_or_else(|| "?".to_owned());
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            initial,
            mono_medium((size * 0.5).max(9.0)),
            p.text_muted,
        );
    }
}

fn asset_card(
    ui: &mut Ui,
    p: &Palette,
    state: &mut UiState,
    lang: Lang,
    view: &ViewModel<'_>,
    asset: &Asset,
    width: f32,
) {
    let quote = view.quotes.iter().find(|q| q.asset == asset.key);
    let summary = summary_for(view, &asset.key);
    let response = ui
        .allocate_ui_with_layout(
            Vec2::new(width, 112.0),
            egui::Layout::top_down(Align::LEFT),
            |ui| {
                ui.set_min_width(width);
                ui.set_max_width(width);
                card_frame_compact(p).show(ui, |ui| {
                    ui.set_min_width(width - 32.0);
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        asset_logo(ui, p, &asset.symbol, 18.0);
                        ui.label(
                            RichText::new(&asset.symbol)
                                .font(sans_semibold(13.0))
                                .color(p.text),
                        );
                        let (category, category_color) = match asset.kind {
                            AssetKind::Crypto => ("CRYPTO", p.sand),
                            AssetKind::UsStock => ("US", p.accent),
                            AssetKind::Psi20 => ("PSI-20", p.accent),
                        };
                        ui.label(
                            RichText::new(tr(lang, category))
                                .font(mono_medium(8.0))
                                .color(category_color),
                        );
                        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                            if let Some(signal) = summary.and_then(|summary| summary.signal) {
                                signal_badge(ui, p, lang, signal);
                            }
                        });
                    });
                    ui.label(
                        RichText::new(&asset.name)
                            .font(sans(10.5))
                            .color(p.text_muted),
                    );
                    let rsi_text = || {
                        summary
                            .and_then(|summary| summary.rsi)
                            .map(|value| format!("RSI {value:.0}"))
                            .unwrap_or_else(|| "RSI —".to_owned())
                    };
                    match quote.filter(|q| q.price.is_finite()) {
                        Some(q) => {
                            let change = q.change_percent_24h;
                            let color = match change {
                                Some(v) if v > 0.0 => p.positive,
                                Some(v) if v < 0.0 => p.negative,
                                _ => p.text_muted,
                            };
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format::price(q.price, &q.currency, lang))
                                        .font(mono_medium(19.0))
                                        .color(p.text),
                                );
                                let points: &[f64] = summary
                                    .map(|summary| summary.closes.as_slice())
                                    .filter(|points| points.len() >= 2)
                                    .unwrap_or(&q.sparkline);
                                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                                    card_sparkline(ui, points, color);
                                });
                            });
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format::percent(change, lang))
                                        .font(sans_semibold(11.5))
                                        .color(color),
                                );
                                ui.label(
                                    RichText::new(tr(lang, "24h"))
                                        .font(mono(9.0))
                                        .color(p.text_faint),
                                );
                                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                                    ui.label(
                                        RichText::new(rsi_text())
                                            .font(mono(9.5))
                                            .color(p.text_faint),
                                    );
                                });
                            });
                        }
                        None => {
                            ui.label(
                                RichText::new("—")
                                    .font(mono_medium(19.0))
                                    .color(p.text_faint),
                            );
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(tr(lang, "No data"))
                                        .font(sans(10.5))
                                        .color(p.text_faint),
                                );
                                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                                    ui.label(
                                        RichText::new(rsi_text())
                                            .font(mono(9.5))
                                            .color(p.text_faint),
                                    );
                                });
                            });
                        }
                    }
                });
            },
        )
        .response;
    let click = ui
        .interact(
            response.rect,
            ui.make_persistent_id(("vigil-card", &asset.key)),
            Sense::click(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if click.clicked() {
        state.selected_asset = Some(asset.key.clone());
        state.screen = Screen::Detail;
    }
}

fn table_cell(ui: &mut Ui, width: f32, height: f32, right: bool, add: impl FnOnce(&mut Ui)) {
    let layout = if right {
        egui::Layout::right_to_left(Align::Center)
    } else {
        egui::Layout::left_to_right(Align::Center)
    };
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let mut cell = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(layout));
    add(&mut cell);
}

fn watchlist_table(
    ui: &mut Ui,
    p: &Palette,
    state: &mut UiState,
    view: &ViewModel<'_>,
    lang: Lang,
) {
    card_frame(p).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        let avail = ui.available_width();
        // Shrink the fixed columns on narrow windows so the name column keeps room.
        let (asset_w, price_w, change_w, updated_w, source_w) = if avail >= 860.0 {
            (170.0, 150.0, 90.0, 110.0, 80.0)
        } else if avail >= 700.0 {
            (140.0, 125.0, 80.0, 95.0, 75.0)
        } else {
            (120.0, 115.0, 72.0, 85.0, 70.0)
        };
        let fixed = asset_w + price_w + change_w + updated_w + source_w;
        let name_w = (avail - fixed).max(80.0);
        let widths = [asset_w, name_w, price_w, change_w, updated_w, source_w];
        let headers = ["Asset", "Name", "Price", "24h", "Updated", "Source"];
        let aligns = [false, false, true, true, true, true];
        let row_height = 44.0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            for ((width, header), right) in widths.iter().zip(headers).zip(aligns) {
                table_cell(ui, *width, 24.0, right, |ui| {
                    ui.label(
                        RichText::new(tr(lang, header))
                            .font(mono_medium(9.0))
                            .color(p.text_faint),
                    );
                });
            }
        });
        ui.add_space(6.0);
        let mut clicked: Option<String> = None;
        for (index, asset) in view.watchlist.iter().enumerate() {
            let quote = view.quotes.iter().find(|q| q.asset == asset.key);
            let price = quote.filter(|q| q.price.is_finite());
            let row = ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                table_cell(ui, widths[0], row_height, false, |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    asset_logo(ui, p, &asset.symbol, 18.0);
                    ui.label(
                        RichText::new(&asset.symbol)
                            .font(sans_semibold(12.5))
                            .color(p.accent),
                    );
                });
                table_cell(ui, widths[1], row_height, false, |ui| {
                    ui.label(
                        RichText::new(&asset.name)
                            .font(sans(12.0))
                            .color(p.text_muted),
                    );
                });
                let change = quote.and_then(|q| q.change_percent_24h);
                let change_color = match change {
                    Some(v) if v > 0.0 => p.positive,
                    Some(v) if v < 0.0 => p.negative,
                    _ => p.text_muted,
                };
                table_cell(ui, widths[2], row_height, true, |ui| {
                    let text = price
                        .map(|q| format::price(q.price, &q.currency, lang))
                        .unwrap_or_else(|| "—".to_owned());
                    ui.label(
                        RichText::new(text)
                            .font(mono(12.0))
                            .color(if price.is_some() {
                                p.text
                            } else {
                                p.text_faint
                            }),
                    );
                });
                table_cell(ui, widths[3], row_height, true, |ui| {
                    let text = quote
                        .map(|q| format::percent(q.change_percent_24h, lang))
                        .unwrap_or_else(|| "—".to_owned());
                    ui.label(RichText::new(text).font(mono(12.0)).color(change_color));
                });
                table_cell(ui, widths[4], row_height, true, |ui| {
                    let text = quote
                        .map(|q| format::time_utc(Some(q.quote_ts)))
                        .unwrap_or_else(|| "—".to_owned());
                    ui.label(RichText::new(text).font(mono(10.0)).color(p.text_muted));
                });
                table_cell(ui, widths[5], row_height, true, |ui| {
                    let text = quote
                        .map(|q| q.source.clone())
                        .unwrap_or_else(|| tr(lang, "No data").to_owned());
                    ui.label(RichText::new(text).font(mono(10.0)).color(p.text_faint));
                });
            });
            let click = ui
                .interact(
                    row.response.rect,
                    ui.make_persistent_id(("vigil-table-row", &asset.key)),
                    Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if click.clicked() {
                clicked = Some(asset.key.clone());
            }
            if index + 1 < view.watchlist.len() {
                let (line, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
                ui.painter()
                    .rect_filled(line, CornerRadius::ZERO, p.border_soft);
            }
        }
        if let Some(key) = clicked {
            state.selected_asset = Some(key);
            state.screen = Screen::Detail;
        }
    });
}

fn detail(ui: &mut Ui, p: &Palette, state: &mut UiState, view: &ViewModel<'_>, lang: Lang) {
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            if ui
                .add(
                    egui::Button::new(
                        RichText::new(tr(lang, "Back to Dashboard"))
                            .font(sans_medium(12.0))
                            .color(p.text),
                    )
                    .fill(p.surface)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(10),
                )
                .clicked()
            {
                state.screen = Screen::Dashboard;
            }
        });
    });
    ui.add_space(12.0);
    let selected = state
        .selected_asset
        .as_deref()
        .and_then(|key| view.watchlist.iter().find(|a| a.key == key));
    let Some(asset) = selected else {
        card_frame(p).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(
                RichText::new(tr(lang, "Select an asset on the Dashboard."))
                    .size(14.0)
                    .color(p.text_muted),
            );
        });
        return;
    };
    let quote = view.quotes.iter().find(|q| q.asset == asset.key);
    card_frame(p).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    asset_logo(ui, p, &asset.symbol, 30.0);
                    ui.label(
                        RichText::new(&asset.symbol)
                            .size(28.0)
                            .strong()
                            .color(p.text),
                    );
                    ui.label(RichText::new(&asset.name).size(14.0).color(p.text_muted));
                });
                ui.label(
                    RichText::new(tr(lang, kind_section_label(asset.kind)))
                        .size(11.0)
                        .color(p.accent),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                if let Some(q) = quote {
                    let color = match q.change_percent_24h {
                        Some(v) if v > 0.0 => p.positive,
                        Some(v) if v < 0.0 => p.negative,
                        _ => p.text_muted,
                    };
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new(format::price(q.price, &q.currency, lang))
                                .size(26.0)
                                .strong()
                                .monospace()
                                .color(p.text),
                        );
                        ui.label(
                            RichText::new(format!(
                                "{} 24h",
                                format::percent(q.change_percent_24h, lang)
                            ))
                            .size(13.0)
                            .color(color),
                        );
                    });
                } else {
                    ui.label(
                        RichText::new("—")
                            .size(26.0)
                            .monospace()
                            .color(p.text_faint),
                    );
                }
            });
        });
        ui.add_space(12.0);
        ui.separator();
        ui.add_space(8.0);
        match quote {
            Some(q) => {
                let delay = match q.delay_minutes {
                    Some(0) => tr(lang, "Immediate").to_owned(),
                    Some(minutes) => format!("{minutes} {}", tr(lang, "minutes")),
                    None => "—".to_owned(),
                };
                egui::Grid::new("vigil-detail-stats")
                    .num_columns(4)
                    .min_col_width(160.0)
                    .spacing([28.0, 6.0])
                    .show(ui, |ui| {
                        stat(
                            ui,
                            p,
                            lang,
                            "Day high",
                            &q.day_high
                                .map(|v| format::price(v, &q.currency, lang))
                                .unwrap_or_else(|| "—".to_owned()),
                        );
                        stat(
                            ui,
                            p,
                            lang,
                            "Day low",
                            &q.day_low
                                .map(|v| format::price(v, &q.currency, lang))
                                .unwrap_or_else(|| "—".to_owned()),
                        );
                        ui.end_row();
                        stat(
                            ui,
                            p,
                            lang,
                            "Volume (24h)",
                            &q.volume
                                .map(|v| {
                                    format!("{} {}", format::volume(Some(v), lang), q.currency)
                                })
                                .unwrap_or_else(|| "—".to_owned()),
                        );
                        stat(ui, p, lang, "Provider delay", &delay);
                        ui.end_row();
                        stat(ui, p, lang, "Updated", &format::time_utc(Some(q.quote_ts)));
                        stat(ui, p, lang, "Source", &q.source);
                        ui.end_row();
                    });
            }
            None => {
                ui.label(RichText::new(tr(lang, "No quotes yet.")).color(p.text_muted));
            }
        }
    });
    ui.add_space(12.0);
    card_frame(p).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.label(
            RichText::new(tr(lang, "Sparkline (illustrative, 7 days)"))
                .size(13.0)
                .color(p.text_muted),
        );
        ui.add_space(6.0);
        let points: &[f64] = quote.map(|q| q.sparkline.as_slice()).unwrap_or(&[]);
        if !line_chart(ui, p, points, 180.0) {
            ui.label(
                RichText::new(tr(lang, "No sparkline cached for this asset."))
                    .size(12.0)
                    .color(p.text_faint),
            );
        }
    });
    ui.add_space(12.0);
    card_frame(p).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.label(
            RichText::new(tr(lang, "Price chart (1h)"))
                .size(13.0)
                .color(p.text_muted),
        );
        ui.add_space(6.0);
        let closes: &[f64] = view
            .detail
            .map(|detail| detail.closes.as_slice())
            .unwrap_or(&[]);
        if !line_chart(ui, p, closes, 220.0) {
            ui.label(
                RichText::new(tr(lang, "No 1h bars cached for this asset."))
                    .size(12.0)
                    .color(p.text_faint),
            );
        }
    });
    ui.add_space(12.0);
    detail_signal_card(ui, p, lang, view.detail);
}

/// Draw a line chart from `points` at `height`; returns false when fewer than 2 points exist.
fn line_chart(ui: &mut Ui, p: &Palette, points: &[f64], height: f32) -> bool {
    if points.len() < 2 {
        return false;
    }
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(8), p.bg);
    let min = points.iter().copied().fold(f64::INFINITY, f64::min);
    let max = points.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let span = (max - min).max(f64::EPSILON);
    let pts: Vec<egui::Pos2> = points
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let x =
                rect.left() + 10.0 + (rect.width() - 20.0) * (i as f32 / (points.len() - 1) as f32);
            let y = rect.bottom() - 12.0 - (rect.height() - 24.0) * ((*v - min) / span) as f32;
            egui::pos2(x, y)
        })
        .collect();
    ui.painter()
        .add(egui::Shape::line(pts, Stroke::new(2.0, p.accent)));
    true
}

fn detail_signal_card(ui: &mut Ui, p: &Palette, lang: Lang, detail: Option<&DetailData>) {
    let indicators = detail.map(|detail| &detail.indicators);
    card_frame(p).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.label(
            RichText::new(tr(lang, "Signal"))
                .size(13.0)
                .color(p.text_muted),
        );
        ui.add_space(6.0);
        match indicators.and_then(|set| set.signal.as_ref()) {
            Some(signal) => {
                let color = match signal.label {
                    SignalLabel::Buy => p.positive,
                    SignalLabel::Sell => p.negative,
                    SignalLabel::Hold => p.text_muted,
                };
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(signal.label.as_str())
                            .size(22.0)
                            .strong()
                            .color(color),
                    );
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(format!("{} {:+}", tr(lang, "Score"), signal.score))
                            .size(13.0)
                            .color(p.text_muted),
                    );
                });
                ui.add_space(8.0);
                egui::Grid::new("vigil-detail-signal-factors")
                    .num_columns(3)
                    .spacing([24.0, 6.0])
                    .show(ui, |ui| {
                        for header in ["Factor", "Value", "Contribution"] {
                            ui.label(
                                RichText::new(tr(lang, header))
                                    .size(10.5)
                                    .color(p.text_muted)
                                    .strong(),
                            );
                        }
                        ui.end_row();
                        for factor in &signal.factors {
                            let name = format!(
                                "{} · {}",
                                tr(lang, factor_name(factor.key)),
                                tr(lang, state_name(factor.state))
                            );
                            ui.label(RichText::new(name).size(12.0).color(p.text));
                            ui.label(
                                RichText::new(factor_value(factor.key, factor.value, lang))
                                    .size(12.0)
                                    .monospace()
                                    .color(p.text),
                            );
                            ui.label(
                                RichText::new(format!("{:+}", factor.contribution))
                                    .size(12.0)
                                    .monospace()
                                    .color(p.text_muted),
                            );
                            ui.end_row();
                        }
                    });
            }
            None => {
                ui.label(
                    RichText::new(tr(lang, "Not enough bars yet."))
                        .size(12.0)
                        .color(p.text_faint),
                );
            }
        }
        ui.add_space(10.0);
        ui.separator();
        ui.add_space(8.0);
        let rsi = or_dash(indicators.and_then(|set| set.rsi), |value| {
            format::percent_plain(value, lang)
        });
        let ema_gap = or_dash(indicators.and_then(|set| set.ema_gap), |value| {
            format::percent(Some(value), lang)
        });
        let macd = or_dash(
            indicators
                .and_then(|set| set.macd)
                .and_then(|macd| macd.histogram_pct),
            |value| format::percent(Some(value), lang),
        );
        let atr = or_dash(
            indicators
                .and_then(|set| set.atr)
                .map(|atr| atr.value_percent),
            |value| format::percent(Some(value), lang),
        );
        egui::Grid::new("vigil-detail-signal-stats")
            .num_columns(4)
            .min_col_width(160.0)
            .spacing([28.0, 6.0])
            .show(ui, |ui| {
                stat(ui, p, lang, "RSI", &rsi);
                stat(ui, p, lang, "EMA gap", &ema_gap);
                stat(ui, p, lang, "MACD", &macd);
                stat(ui, p, lang, "ATR", &atr);
                ui.end_row();
            });
    });
}

/// Format a value, or an em dash when it needs more bars.
fn or_dash(value: Option<f64>, format: impl Fn(f64) -> String) -> String {
    value.map(format).unwrap_or_else(|| "—".to_owned())
}

fn factor_name(key: FactorKey) -> &'static str {
    match key {
        FactorKey::Rsi => "RSI",
        FactorKey::Ema => "EMA gap",
        FactorKey::Momentum => "Momentum",
        FactorKey::Trend => "Trend",
    }
}

fn state_name(state: FactorState) -> &'static str {
    match state {
        FactorState::Oversold => "Oversold",
        FactorState::Overbought => "Overbought",
        FactorState::Neutral => "Neutral",
        FactorState::Up => "Up",
        FactorState::Down => "Down",
        FactorState::Flat => "Flat",
    }
}

fn factor_value(key: FactorKey, value: f64, lang: Lang) -> String {
    match key {
        FactorKey::Rsi => format::percent_plain(value, lang),
        FactorKey::Ema | FactorKey::Momentum | FactorKey::Trend => {
            format::percent(Some(value), lang)
        }
    }
}

fn stat(ui: &mut Ui, p: &Palette, lang: Lang, label: &str, value: &str) {
    ui.vertical(|ui| {
        ui.label(
            RichText::new(tr(lang, label))
                .size(10.5)
                .color(p.text_faint),
        );
        ui.label(RichText::new(value).size(12.5).color(p.text));
    });
}

fn alerts(ui: &mut Ui, p: &Palette, view: &ViewModel<'_>, lang: Lang) {
    ui.add_space(4.0);
    card_frame(p).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.label(
            RichText::new(tr(lang, "No alerts yet."))
                .size(14.0)
                .strong()
                .color(p.text),
        );
        ui.add_space(10.0);
        alert_defaults(
            ui,
            p,
            lang,
            &view.config.alerts,
            "Crypto defaults:",
            &view.config.alerts.crypto,
        );
        ui.add_space(6.0);
        alert_defaults(
            ui,
            p,
            lang,
            &view.config.alerts,
            "Stock defaults:",
            &view.config.alerts.stock,
        );
        ui.add_space(12.0);
        ui.separator();
        ui.add_space(8.0);
        egui::Grid::new("vigil-alert-assets")
            .num_columns(3)
            .spacing([24.0, 6.0])
            .show(ui, |ui| {
                for header in ["Asset", "Price above", "Price below"] {
                    ui.label(
                        RichText::new(tr(lang, header))
                            .size(10.5)
                            .color(p.text_muted)
                            .strong(),
                    );
                }
                ui.end_row();
                if view.config.alerts.asset.is_empty() {
                    ui.label(
                        RichText::new(tr(lang, "Not configured"))
                            .size(12.0)
                            .color(p.text_faint),
                    );
                    ui.label("—");
                    ui.label("—");
                    ui.end_row();
                }
                for rule in &view.config.alerts.asset {
                    ui.horizontal(|ui| {
                        asset_logo(ui, p, &rule.key, 18.0);
                        ui.label(RichText::new(&rule.key).strong().color(p.text));
                    });
                    ui.label(
                        RichText::new(
                            rule.price_above
                                .map(|v| plain_number(v, lang))
                                .unwrap_or_else(|| "—".to_owned()),
                        )
                        .monospace(),
                    );
                    ui.label(
                        RichText::new(
                            rule.price_below
                                .map(|v| plain_number(v, lang))
                                .unwrap_or_else(|| "—".to_owned()),
                        )
                        .monospace(),
                    );
                    ui.end_row();
                }
            });
    });
}

fn alert_defaults(
    ui: &mut Ui,
    p: &Palette,
    lang: Lang,
    alerts: &Alerts,
    heading: &str,
    kind: &AlertKind,
) {
    let cooldown = alerts
        .cooldown_minutes
        .or(kind.cooldown_minutes)
        .unwrap_or(120);
    let change = alerts
        .change_threshold_pct
        .or(kind.change_threshold_pct)
        .unwrap_or(10.0);
    let rsi_high = alerts.rsi_high.or(kind.rsi_high).unwrap_or(80.0);
    let rsi_low = alerts.rsi_low.or(kind.rsi_low).unwrap_or(20.0);
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(tr(lang, heading))
                .size(12.0)
                .strong()
                .color(p.text),
        );
        ui.label(
            RichText::new(format!(
                "{}: {cooldown} {}",
                tr(lang, "Cooldown"),
                tr(lang, "minutes")
            ))
            .size(12.0)
            .color(p.text_muted),
        );
        ui.label(
            RichText::new(format!(
                "{}: ±{}%",
                tr(lang, "Change threshold"),
                format::percent_plain(change, lang)
            ))
            .size(12.0)
            .color(p.text_muted),
        );
        ui.label(
            RichText::new(format!(
                "{}: {} / {}",
                tr(lang, "RSI band"),
                format::percent_plain(rsi_high, lang),
                format::percent_plain(rsi_low, lang)
            ))
            .size(12.0)
            .color(p.text_muted),
        );
    });
}

fn plain_number(value: f64, lang: Lang) -> String {
    let sep: &str = if lang == Lang::PtPt { "," } else { "." };
    format!("{value:.2}").replace('.', sep)
}

fn settings(
    ui: &mut Ui,
    p: &Palette,
    state: &mut UiState,
    view: &ViewModel<'_>,
    lang: Lang,
    action: &mut UiAction,
) {
    ui.add_space(4.0);
    if let Some(warning) = view.config_warning {
        banner(
            ui,
            p,
            p.warning,
            tr(
                lang,
                "Configuration could not be loaded; using the last valid configuration.",
            ),
            Some(warning),
        );
        ui.add_space(10.0);
    }
    if let Some(warning) = view.store_warning {
        banner(
            ui,
            p,
            p.warning,
            tr(lang, "Data store unavailable; quotes will not be cached."),
            Some(warning),
        );
        ui.add_space(10.0);
    }
    if !view.validation_issues.is_empty() {
        card_frame(p).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(
                RichText::new(tr(lang, "Configuration problems"))
                    .strong()
                    .color(p.warning),
            );
            for issue in view.validation_issues {
                ui.label(
                    RichText::new(format!("{}: {}", issue.field, issue.message))
                        .size(12.0)
                        .color(p.text_muted),
                );
            }
        });
        ui.add_space(10.0);
    }
    card_frame(p).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.label(
            RichText::new(tr(lang, "Active paths"))
                .strong()
                .color(p.text),
        );
        ui.add_space(6.0);
        path_row(ui, p, lang, "Configuration", view.config_path);
        path_row(ui, p, lang, "Data", view.data_path);
        path_row(ui, p, lang, "Logs", view.log_path);
    });
    ui.add_space(10.0);
    card_frame(p).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.label(RichText::new(tr(lang, "Language")).strong().color(p.text));
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            for (code, label) in [
                ("auto", "Auto"),
                ("en", "English"),
                ("pt-pt", "Português (PT)"),
            ] {
                let selected = state.language_setting == code;
                let fill = if selected {
                    p.accent.gamma_multiply(0.20)
                } else {
                    p.raised
                };
                let stroke = if selected { p.accent } else { p.border };
                let text_color = if selected { p.accent } else { p.text };
                if ui
                    .add(
                        egui::Button::new(RichText::new(tr(lang, label)).color(text_color))
                            .fill(fill)
                            .stroke(Stroke::new(1.0, stroke))
                            .corner_radius(8),
                    )
                    .clicked()
                {
                    state.language_setting = code.to_owned();
                    state.lang = resolve_language_setting(code);
                    *action = UiAction::SetLanguage(code.to_owned());
                }
            }
        });
    });
    ui.add_space(10.0);
    card_frame(p).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(tr(lang, "Refresh interval"))
                    .strong()
                    .color(p.text),
            );
            ui.label(
                RichText::new(format!(
                    "{} {}",
                    view.config.general.refresh_seconds,
                    tr(lang, "seconds")
                ))
                .monospace()
                .color(p.text_muted),
            );
        });
        ui.add_space(4.0);
        ui.label(
            RichText::new(tr(
                lang,
                "Configuration is read from config.toml. Edit it and reload.",
            ))
            .size(12.0)
            .color(p.text_muted),
        );
        ui.add_space(8.0);
        if ui
            .add(
                egui::Button::new(RichText::new(tr(lang, "Reload config")).color(p.text))
                    .fill(p.raised)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(8),
            )
            .clicked()
        {
            *action = UiAction::ReloadConfig;
        }
    });
    ui.add_space(10.0);
    card_frame(p).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.label(
            RichText::new(tr(lang, "System notifications"))
                .strong()
                .color(p.text),
        );
        ui.add_space(6.0);
        let mut enabled = view.config.general.notifications;
        let label = tr(lang, "Enable system notifications");
        if ui
            .checkbox(&mut enabled, RichText::new(label).color(p.text))
            .clicked()
        {
            *action = UiAction::SetNotifications(enabled);
        }
        ui.add_space(4.0);
        if ui
            .add(
                egui::Button::new(RichText::new(tr(lang, "Test notification")).color(p.text))
                    .fill(p.raised)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(8),
            )
            .clicked()
        {
            *action = UiAction::TestNotification;
        }
        ui.add_space(4.0);
        ui.label(
            RichText::new(tr(
                lang,
                "System notifications need a D-Bus service on Linux, a Start menu shortcut on Windows, or Notification Center on macOS. In-app toasts and alert history always work.",
            ))
            .size(12.0)
            .color(p.text_muted),
        );
        if let Some(message) = view.notification_status {
            ui.add_space(4.0);
            ui.label(RichText::new(message).size(12.0).color(p.text_muted));
        }
    });
    ui.add_space(10.0);
    card_frame(p).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr(lang, "Updates")).strong().color(p.text));
            if ui
                .add(
                    egui::Button::new(RichText::new(tr(lang, "Check for updates")).color(p.text))
                        .fill(p.raised)
                        .stroke(Stroke::new(1.0, p.border))
                        .corner_radius(8),
                )
                .clicked()
            {
                *action = UiAction::CheckForUpdates;
            }
        });
        if let Some(message) = view.update_status {
            ui.add_space(4.0);
            ui.label(RichText::new(message).size(12.0).color(p.text_muted));
        }
    });
}

fn path_row(ui: &mut Ui, p: &Palette, lang: Lang, label: &str, path: Option<&Path>) {
    ui.horizontal(|ui| {
        ui.add_sized(
            [120.0, 18.0],
            egui::Label::new(
                RichText::new(tr(lang, label))
                    .size(12.0)
                    .color(p.text_muted),
            ),
        );
        let value = path
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| tr(lang, "(disabled)").to_owned());
        ui.label(RichText::new(value).size(12.0).monospace().color(p.text));
    });
}

fn about(ui: &mut Ui, p: &Palette, view: &ViewModel<'_>, lang: Lang) {
    ui.add_space(4.0);
    card_frame(p).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal(|ui| {
            draw_brand_icon(ui, p, 64.0);
            ui.add_space(8.0);
            ui.vertical(|ui| {
                ui.label(RichText::new("Vigil").size(26.0).strong().color(p.text));
                ui.label(
                    RichText::new(tr(lang, "Local-first market watch for crypto and stocks."))
                        .size(13.0)
                        .color(p.text_muted),
                );
            });
        });
        ui.add_space(14.0);
        ui.separator();
        ui.add_space(8.0);
        egui::Grid::new("vigil-about-grid")
            .num_columns(2)
            .spacing([24.0, 8.0])
            .show(ui, |ui| {
                about_row(ui, p, lang, "Version", view.version);
                about_row(
                    ui,
                    p,
                    lang,
                    "Stack",
                    tr(lang, "Rust · egui via Craft · SQLite"),
                );
                about_row(
                    ui,
                    p,
                    lang,
                    "Data sources",
                    tr(
                        lang,
                        "CoinGecko (crypto, keyless) and Yahoo Finance (stocks).",
                    ),
                );
                about_row(
                    ui,
                    p,
                    lang,
                    "Fonts",
                    tr(lang, "IBM Plex Sans & Mono · SIL Open Font License 1.1"),
                );
                about_row(ui, p, lang, "License", tr(lang, "MIT"));
            });
        ui.add_space(12.0);
        ui.label(
            RichText::new(tr(lang, "© 2026 Marcelo Salvador"))
                .size(11.0)
                .color(p.text_faint),
        );
    });
}

fn about_row(ui: &mut Ui, p: &Palette, lang: Lang, label: &str, value: &str) {
    ui.label(
        RichText::new(tr(lang, label))
            .size(11.5)
            .color(p.text_faint),
    );
    ui.label(RichText::new(value).size(12.5).color(p.text));
    ui.end_row();
}

fn draw_brand_icon(ui: &mut Ui, p: &Palette, size: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let painter = ui.painter();
    let radius = size * 0.22;
    painter.rect_filled(rect, CornerRadius::same(radius as u8), p.surface);
    painter.rect_stroke(
        rect,
        CornerRadius::same(radius as u8),
        Stroke::new(1.0, p.border),
        StrokeKind::Inside,
    );
    let center = rect.center();
    let r = size * 0.32;
    let diamond = vec![
        egui::pos2(center.x, center.y - r),
        egui::pos2(center.x + r, center.y),
        egui::pos2(center.x, center.y + r),
        egui::pos2(center.x - r, center.y),
        egui::pos2(center.x, center.y - r),
    ];
    painter.add(egui::Shape::line(
        diamond,
        Stroke::new((size * 0.045).max(1.5), p.accent),
    ));
    painter.circle_filled(center, size * 0.115, p.accent);
    painter.circle_filled(center, size * 0.05, p.sand);
    let glint = egui::pos2(center.x - size * 0.19, center.y - size * 0.17);
    painter.circle_filled(glint, size * 0.035, p.accent);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close_only(closes: Vec<f64>) -> DetailData {
        let candles: Vec<Candle> = closes
            .iter()
            .map(|&close| Candle::close_only(close))
            .collect();
        DetailData {
            closes,
            indicators: compute_indicators(&candles),
        }
    }

    fn collect_shape(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(text) => out.push(text.galley.text().to_owned()),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect_shape(shape, out);
                }
            }
            _ => {}
        }
    }

    fn render(state: &mut UiState, view: &ViewModel<'_>) -> Vec<String> {
        let ctx = egui::Context::default();
        crate::theme::apply_theme(&ctx);
        run_frame(&ctx, state, view, Vec::new())
    }

    fn run_frame(
        ctx: &egui::Context,
        state: &mut UiState,
        view: &ViewModel<'_>,
        events: Vec<egui::Event>,
    ) -> Vec<String> {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(1280.0, 2600.0),
            )),
            events,
            ..Default::default()
        };
        let mut output = ctx.run_ui(raw, |ui| {
            let _ = show(ui, state, view);
        });
        output.textures_delta.clear();
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_shape(&clipped.shape, &mut texts);
        }
        texts
    }

    fn key_event(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn detail_view<'a>(
        config: &'a Config,
        watchlist: &'a [Asset],
        detail: Option<&'a DetailData>,
    ) -> ViewModel<'a> {
        ViewModel {
            status: DataStatus::Stale,
            quotes: &[],
            watchlist,
            config,
            config_path: None,
            data_path: None,
            log_path: None,
            config_warning: None,
            store_warning: None,
            validation_issues: &[],
            last_error: None,
            last_success_ts: None,
            version: "0.1.0",
            detail,
            summaries: &[],
            us_session: SessionInfo {
                is_open: true,
                change_local: "16:00".to_owned(),
                zone: "ET".to_owned(),
            },
            lisbon_session: SessionInfo {
                is_open: true,
                change_local: "16:30".to_owned(),
                zone: "WET".to_owned(),
            },
            next_refresh_secs: None,
            notification_status: None,
            update_status: None,
        }
    }

    #[test]
    fn detail_restores_saved_selection_and_clears_unknown_key() {
        let config = Config::default();
        let watchlist = config.watchlist();
        let mut state = UiState::from_parts("detail", "cards", "en", "en", Some("BTC".to_owned()));
        assert_eq!(state.screen, Screen::Detail);
        assert_eq!(state.selected_asset.as_deref(), Some("BTC"));
        let texts = render(&mut state, &detail_view(&config, &watchlist, None));
        assert_eq!(state.selected_asset.as_deref(), Some("BTC"));
        assert!(texts.iter().any(|text| text == "Asset detail"));

        let mut unknown =
            UiState::from_parts("detail", "cards", "en", "en", Some("NOPE".to_owned()));
        let texts = render(&mut unknown, &detail_view(&config, &watchlist, None));
        assert_eq!(unknown.selected_asset, None);
        assert!(
            texts
                .iter()
                .any(|text| text == "Select an asset on the Dashboard.")
        );
    }

    #[test]
    fn detail_shows_1h_chart_and_signal_card() {
        let config = Config::default();
        let watchlist = config.watchlist();
        let closes: Vec<f64> = (0..30).map(|i| 100.0 + f64::from(i) * 2.0).collect();
        let data = close_only(closes);
        assert_eq!(
            data.indicators.signal.as_ref().map(|s| s.label),
            Some(SignalLabel::Buy)
        );
        let mut state = UiState::from_parts("detail", "cards", "en", "en", Some("BTC".to_owned()));
        let texts = render(&mut state, &detail_view(&config, &watchlist, Some(&data)));
        let joined = texts.join("\n");
        assert!(joined.contains("Price chart (1h)"), "{joined}");
        assert!(joined.contains("Signal"), "{joined}");
        assert!(joined.contains("BUY"), "{joined}");
        assert!(joined.contains("Score +2"), "{joined}");
        assert!(joined.contains("Momentum"), "{joined}");
        assert!(joined.contains("ATR"), "{joined}");
        assert!(
            !joined.contains("No 1h bars cached for this asset."),
            "{joined}"
        );
        assert!(!joined.contains("Not enough bars yet."), "{joined}");
    }

    #[test]
    fn detail_shows_empty_states_without_bars() {
        let config = Config::default();
        let watchlist = config.watchlist();
        let mut state = UiState::from_parts("detail", "cards", "en", "en", Some("BTC".to_owned()));
        let texts = render(&mut state, &detail_view(&config, &watchlist, None));
        let joined = texts.join("\n");
        assert!(
            joined.contains("No 1h bars cached for this asset."),
            "{joined}"
        );
        assert!(joined.contains("Not enough bars yet."), "{joined}");

        let one = close_only(vec![100.0]);
        let texts = render(&mut state, &detail_view(&config, &watchlist, Some(&one)));
        let joined = texts.join("\n");
        assert!(
            joined.contains("No 1h bars cached for this asset."),
            "{joined}"
        );
        assert!(joined.contains("Not enough bars yet."), "{joined}");
    }

    #[test]
    fn dashboard_shows_market_bar_cards_and_summaries() {
        let config = Config::default();
        let watchlist = config.watchlist();
        let quotes = vec![Quote {
            asset: "BTC".to_owned(),
            symbol: "BTC".to_owned(),
            currency: "USD".to_owned(),
            price: 94_812.4,
            change_percent_24h: Some(2.84),
            quote_ts: 1_767_216_720,
            sparkline: vec![1.0, 2.0, 1.5],
            ..Quote::default()
        }];
        let summaries = vec![AssetSummary {
            key: "BTC".to_owned(),
            closes: vec![90_000.0, 92_000.0, 94_812.4],
            rsi: Some(58.4),
            signal: Some(SignalLabel::Buy),
        }];
        let view = ViewModel {
            quotes: &quotes,
            summaries: &summaries,
            ..detail_view(&config, &watchlist, None)
        };
        let mut state = UiState::from_parts("dashboard", "cards", "en", "en", None);
        let texts = render(&mut state, &view);
        let joined = texts.join("\n");
        assert!(joined.contains("NEW YORK"), "{joined}");
        assert!(joined.contains("Open"), "{joined}");
        assert!(joined.contains("closes 16:00 ET"), "{joined}");
        assert!(joined.contains("closes 16:30 WET"), "{joined}");
        assert!(joined.contains("15 MIN DELAY"), "{joined}");
        assert!(joined.contains("24/7"), "{joined}");
        assert!(joined.contains("CoinGecko · 60 s"), "{joined}");
        assert!(joined.contains("19 assets"), "{joined}");
        assert!(joined.contains("4 crypto · 15 stocks"), "{joined}");
        assert!(joined.contains("Watchlist"), "{joined}");
        assert!(joined.contains("Cards"), "{joined}");
        assert!(joined.contains("Table"), "{joined}");
        assert!(joined.contains("BUY"), "{joined}");
        assert!(joined.contains("RSI 58"), "{joined}");
        assert!(joined.contains("Edit watchlist"), "{joined}");
        assert!(joined.contains("+2.84%"), "{joined}");
        assert!(!joined.contains("Next update"), "{joined}");
    }

    #[test]
    fn header_shows_next_update_countdown_and_bell() {
        let config = Config::default();
        let watchlist = config.watchlist();
        let view = ViewModel {
            next_refresh_secs: Some(42),
            ..detail_view(&config, &watchlist, None)
        };
        let mut state = UiState::from_parts("dashboard", "cards", "en", "en", None);
        let texts = render(&mut state, &view);
        let joined = texts.join("\n");
        assert!(joined.contains("Next update"), "{joined}");
        assert!(joined.contains("00:42"), "{joined}");
        let mut state = UiState::from_parts("dashboard", "cards", "pt-pt", "pt-pt", None);
        let texts = render(&mut state, &view);
        let joined = texts.join("\n");
        assert!(joined.contains("Próxima atualização"), "{joined}");
        assert!(joined.contains("00:42"), "{joined}");
        assert_eq!(format_countdown(0), "00:00");
        assert_eq!(format_countdown(59), "00:59");
        assert_eq!(format_countdown(600), "10:00");
        assert_eq!(format_countdown(3_600), "01:00:00");
    }

    #[test]
    fn dashboard_table_lists_quotes_and_missing_assets() {
        let config = Config::default();
        let watchlist = config.watchlist();
        let quotes = vec![Quote {
            asset: "BTC".to_owned(),
            symbol: "BTC".to_owned(),
            currency: "USD".to_owned(),
            price: 94_812.4,
            change_percent_24h: Some(2.84),
            quote_ts: 1_767_216_720,
            source: "coingecko".to_owned(),
            sparkline: vec![1.0, 2.0, 1.5],
            ..Quote::default()
        }];
        let view = ViewModel {
            quotes: &quotes,
            ..detail_view(&config, &watchlist, None)
        };
        let mut state = UiState::from_parts("dashboard", "table", "en", "en", None);
        let texts = render(&mut state, &view);
        let joined = texts.join("\n");
        for header in ["Asset", "Name", "Price", "24h", "Updated", "Source"] {
            assert!(joined.contains(header), "{header}: {joined}");
        }
        assert!(joined.contains("Bitcoin"), "{joined}");
        assert!(joined.contains("94,812.40 USD"), "{joined}");
        assert!(joined.contains("+2.84%"), "{joined}");
        assert!(joined.contains("coingecko"), "{joined}");
        assert!(joined.contains("No data"), "{joined}");
        assert!(joined.contains("Ethereum"), "{joined}");
        assert_eq!(state.layout, Layout::Table);
    }

    #[test]
    fn sidebar_label_shows_version_and_about_names_both_providers() {
        let config = Config::default();
        let watchlist = config.watchlist();
        let mut state = UiState::from_parts("about", "cards", "en", "en", None);
        let texts = render(&mut state, &detail_view(&config, &watchlist, None));
        let joined = texts.join("\n");
        assert!(joined.contains("v0.1.0 · MIT"), "{joined}");
        assert!(
            joined.contains("Marcelo Salvador · Bandua Studio"),
            "{joined}"
        );
        assert!(!joined.contains("Phase 4"), "{joined}");
        assert!(
            joined.contains("Data provided by CoinGecko · Yahoo Finance (15 min delay in Lisbon)"),
            "{joined}"
        );
        assert!(joined.contains("Not financial advice"), "{joined}");
        assert!(joined.contains("Fonts"), "{joined}");
        assert!(
            joined.contains("IBM Plex Sans & Mono · SIL Open Font License 1.1"),
            "{joined}"
        );
        assert!(
            joined.contains("CoinGecko (crypto, keyless) and Yahoo Finance (stocks)."),
            "{joined}"
        );
        assert!(!joined.contains("arrive in Phase 5"), "{joined}");
    }

    #[test]
    fn sidebar_buttons_take_keyboard_focus_and_activate() {
        let config = Config::default();
        let watchlist = config.watchlist();
        let view = detail_view(&config, &watchlist, None);
        let mut state = UiState::from_parts("about", "cards", "en", "en", None);
        // One context keeps focus memory across frames.
        let ctx = egui::Context::default();
        crate::theme::apply_theme(&ctx);
        // Tab focuses the first sidebar entry (Dashboard); Enter activates it.
        run_frame(&ctx, &mut state, &view, vec![key_event(egui::Key::Tab)]);
        run_frame(&ctx, &mut state, &view, vec![key_event(egui::Key::Enter)]);
        assert_eq!(state.screen, Screen::Dashboard);
        // Tab moves to Detail; Space also activates a focused entry.
        run_frame(&ctx, &mut state, &view, vec![key_event(egui::Key::Tab)]);
        run_frame(&ctx, &mut state, &view, vec![key_event(egui::Key::Space)]);
        assert_eq!(state.screen, Screen::Detail);
        // The 1–5 shortcuts keep working.
        run_frame(&ctx, &mut state, &view, vec![key_event(egui::Key::Num3)]);
        assert_eq!(state.screen, Screen::Alerts);
    }
}
