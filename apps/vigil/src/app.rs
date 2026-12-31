//! Application runtime: configuration, SQLite cache, refresh worker, UI loop and smoke test.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use craft::egui;
use craft::settings::{Location, OpenOptions, SettingsStore};
use vigil_core::{Asset, DataStatus, INTERVAL_1H, Market, Quote};
use vigil_persistence::config::{Config, StoredConfig, ValidationIssue};
use vigil_persistence::ui_state::UiState as SavedUiState;
use vigil_persistence::{Paths, Store};
use vigil_service::{Event, Notifier, Service};
use vigil_ui::{AssetSummary, DetailData, Screen, UiAction, UiState, ViewModel, show};

use crate::icon;
use crate::notifier::SystemNotifier;
use crate::update;

/// Seconds an in-app alert toast stays visible.
const TOAST_SECONDS: i64 = 8;

/// Hourly closes kept for each dashboard card sparkline.
const CARD_SPARKLINE_POINTS: usize = 64;

/// In-app alert toast state with a manual-clock-friendly expiry.
#[derive(Clone, Debug, PartialEq)]
struct Toast {
    lines: Vec<String>,
    expires_at: i64,
}

impl Toast {
    fn from_events(
        events: &[vigil_core::alerts::AlertEvent],
        now: i64,
        lang: vigil_ui::i18n::Lang,
    ) -> Option<Self> {
        if events.is_empty() {
            return None;
        }
        Some(Self {
            lines: events
                .iter()
                .take(5)
                .map(|event| vigil_ui::i18n::alert_line(lang, event))
                .collect(),
            expires_at: now + TOAST_SECONDS,
        })
    }

    fn visible(&self, now: i64) -> bool {
        now < self.expires_at
    }
}

fn now_ts() -> i64 {
    chrono::Utc::now().timestamp()
}

fn config_label(paths: &Paths) -> String {
    paths
        .config_file
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "config.toml".to_owned())
}

/// Open the craft-settings store at the resolved configuration folder, or in memory when disabled.
fn open_settings(paths: &Paths) -> (SettingsStore<StoredConfig>, Option<String>) {
    let mut warning = None;
    let location = match &paths.config_dir {
        Some(dir) => match std::fs::create_dir_all(dir) {
            Ok(()) => Location::Dir(dir.clone()),
            Err(err) => {
                warning = Some(format!("{}: {err}", dir.display()));
                Location::Memory
            }
        },
        None => Location::Memory,
    };
    let (store, report) = SettingsStore::<StoredConfig>::open(location);
    if warning.is_none() && report.has_problems() {
        let detail = describe_report(&report, paths.config_file.as_deref());
        log::warn!("configuration load report: {}", detail);
        warning = Some(detail);
    }
    (store, warning)
}

fn describe_report(report: &craft::settings::LoadReport, config_file: Option<&Path>) -> String {
    let name = config_file
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "config.toml".to_owned());
    if let Some(moved) = &report.broken_moved_to {
        return format!("{name}: invalid TOML moved aside to {}", moved.display());
    }
    if let Some(damaged) = &report.damaged {
        return format!("{name}: could not be parsed ({})", damaged.display());
    }
    if let Some(warning) = &report.warning {
        return warning.clone();
    }
    format!("{name}: loaded with warnings")
}

/// Load and validate configuration, falling back to defaults at startup.
fn initial_config(
    paths: &Paths,
    store: &mut SettingsStore<StoredConfig>,
    warning: Option<String>,
) -> (Config, Vec<ValidationIssue>, Option<String>) {
    let loaded = store.get().0.clone();
    let issues = loaded.validate();
    if !issues.is_empty() {
        let path = config_label(paths);
        let warning = Some(format!(
            "{path}: {} validation problem(s); using default configuration.",
            issues.len()
        ));
        return (Config::default(), issues, warning);
    }
    let mut warning = warning;
    if paths.config_dir.is_some()
        && let Err(err) = store.flush()
    {
        log::warn!("could not write config.toml: {err}");
        if warning.is_none() {
            warning = Some(format!("config.toml not written: {err}"));
        }
    }
    (loaded, Vec::new(), warning)
}

/// Open SQLite at the resolved data folder, falling back to memory when disabled or unavailable.
fn open_store(paths: &Paths) -> (Store, Option<String>) {
    let Some(db_file) = &paths.db_file else {
        return memory_store(None);
    };
    match Store::open(db_file) {
        Ok(store) => (store, None),
        Err(err) => {
            log::error!("SQLite open failed for {}: {err}", db_file.display());
            memory_store(Some(format!("{}: {err}", db_file.display())))
        }
    }
}

/// Fall back to an in-memory database when the file is unavailable or disabled.
fn memory_store(warning: Option<String>) -> (Store, Option<String>) {
    match Store::open_in_memory() {
        Ok(store) => (store, warning),
        Err(err) => {
            eprintln!("vigil: SQLite could not start: {err}");
            std::process::exit(1);
        }
    }
}

fn load_cached_quotes(store: &Store) -> (Vec<Quote>, Option<i64>) {
    match store.load_quotes() {
        Ok(quotes) => {
            let last = quotes.iter().map(|q| q.quote_ts).filter(|ts| *ts > 0).max();
            (quotes, last)
        }
        Err(err) => {
            log::warn!("loading cached quotes failed: {err}");
            (Vec::new(), None)
        }
    }
}

fn merge_quotes(existing: &mut Vec<Quote>, incoming: Vec<Quote>) {
    for quote in incoming {
        if let Some(slot) = existing.iter_mut().find(|q| q.asset == quote.asset) {
            *slot = quote;
        } else {
            existing.push(quote);
        }
    }
    existing.sort_by(|a, b| a.asset.cmp(&b.asset));
}

/// Headless smoke test: resolve paths, load config/store, render one egui frame without a window or network.
pub fn run_smoke(paths: &Paths) -> Result<String, String> {
    let (mut settings, report_warning) = open_settings(paths);
    let (config, issues, config_warning) = initial_config(paths, &mut settings, report_warning);
    let (_store, store_warning) = open_store(paths);
    let (quotes, last_success_ts) = load_cached_quotes(&_store);
    let saved = SavedUiState::load(paths.ui_state_file.as_deref());
    let mut ui_state = UiState::from_parts(
        &saved.screen,
        &saved.layout,
        &saved.language,
        &config.general.language,
        saved.selected_asset.clone(),
    );
    let watchlist = config.watchlist();
    let status = if quotes.is_empty() {
        DataStatus::Offline
    } else {
        DataStatus::Stale
    };
    let version = env!("CARGO_PKG_VERSION");

    let now = chrono::Utc::now();
    let ctx = egui::Context::default();
    vigil_ui::apply_theme(&ctx);
    let mut rendered = 0usize;
    for screen in vigil_ui::Screen::ALL {
        ui_state.screen = screen;
        let view = ViewModel {
            status,
            quotes: &quotes,
            watchlist: &watchlist,
            config: &config,
            config_path: paths.config_file.as_deref(),
            data_path: paths.data_dir.as_deref(),
            log_path: paths.log_dir.as_deref(),
            config_warning: config_warning.as_deref(),
            store_warning: store_warning.as_deref(),
            validation_issues: &issues,
            last_error: None,
            last_success_ts,
            version,
            detail: None,
            summaries: &[],
            us_session: Market::Us.session_info(now),
            lisbon_session: Market::EuronextLisbon.session_info(now),
            next_refresh_secs: None,
            notification_status: None,
            update_status: None,
        };
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(1280.0, 800.0),
            )),
            ..Default::default()
        };
        let mut output = ctx.run_ui(raw, |root_ui| {
            let _ = show(root_ui, &mut ui_state, &view);
        });
        // Headless: no painter consumes the texture updates, so clear them before dropping.
        output.textures_delta.clear();
        if output.shapes.is_empty() {
            return Err(format!("screen {} rendered no shapes", screen.as_str()));
        }
        rendered += output.shapes.len();
    }
    if !vigil_ui::i18n::catalog_ready() {
        return Err("PT-PT catalog failed its probe".to_owned());
    }
    if let Err(err) = settings.flush() {
        log::warn!("smoke test could not flush settings: {err}");
    }
    Ok(format!(
        "vigil smoke test ok (version {version}, screens 5, shapes {rendered}, config issues {}, data {} quotes)",
        issues.len(),
        quotes.len()
    ))
}

/// Windowed application state.
pub struct VigilApp {
    paths: Paths,
    settings: SettingsStore<StoredConfig>,
    config: Config,
    watchlist: Vec<Asset>,
    validation_issues: Vec<ValidationIssue>,
    config_warning: Option<String>,
    store: Arc<Mutex<Store>>,
    store_warning: Option<String>,
    quotes: Vec<Quote>,
    status: DataStatus,
    last_error: Option<String>,
    last_success_ts: Option<i64>,
    service: Option<Service>,
    ui: UiState,
    persisted_ui: SavedUiState,
    /// Cached Detail data: asset key, bars generation and computed data.
    detail: Option<(String, u64, DetailData)>,
    /// Bumped when stored bars may have changed (bar events and config reload).
    bars_generation: u64,
    /// Per-asset card summaries (sparkline closes, RSI, signal) from cached 1h bars.
    summaries: Vec<AssetSummary>,
    /// Bars generation the summaries were built from.
    summaries_generation: Option<u64>,
    /// When the current refresh cycle started, for the header countdown.
    refresh_started: Option<Instant>,
    window_size: egui::Vec2,
    last_window_save: Instant,
    notifier: Arc<dyn Notifier>,
    /// Shared with the service so system notifications follow the UI language.
    lang_pt: Arc<AtomicBool>,
    toast: Option<Toast>,
    notification_status: Option<String>,
    update_status: Option<String>,
    update_rx: Option<Receiver<Result<String, String>>>,
}

impl VigilApp {
    fn new(cc: &eframe::CreationContext<'_>, paths: Paths) -> Self {
        let (mut settings, report_warning) = open_settings(&paths);
        let (config, validation_issues, config_warning) =
            initial_config(&paths, &mut settings, report_warning);
        let (store, store_warning) = open_store(&paths);
        let (quotes, last_success_ts) = load_cached_quotes(&store);
        let saved = SavedUiState::load(paths.ui_state_file.as_deref());
        let window_size = egui::vec2(saved.window_width, saved.window_height);
        let ui = UiState::from_parts(
            &saved.screen,
            &saved.layout,
            &saved.language,
            &config.general.language,
            saved.selected_asset.clone(),
        );
        let status = if quotes.is_empty() {
            DataStatus::Idle
        } else {
            DataStatus::Stale
        };
        vigil_ui::apply_theme(&cc.egui_ctx);
        let watchlist = config.watchlist();
        let lang_pt = Arc::new(AtomicBool::new(ui.lang == vigil_ui::i18n::Lang::PtPt));
        let mut app = Self {
            paths,
            settings,
            config,
            watchlist,
            validation_issues,
            config_warning,
            store: Arc::new(Mutex::new(store)),
            store_warning,
            quotes,
            status,
            last_error: None,
            last_success_ts,
            service: None,
            ui,
            persisted_ui: saved,
            detail: None,
            bars_generation: 0,
            summaries: Vec::new(),
            summaries_generation: None,
            refresh_started: None,
            window_size,
            last_window_save: Instant::now(),
            notifier: Arc::new(SystemNotifier),
            lang_pt,
            toast: None,
            notification_status: None,
            update_status: None,
            update_rx: None,
        };
        app.start_service();
        app
    }

    fn start_service(&mut self) {
        self.service = None;
        // A new service applies the current config: dropped assets lose alert
        // state, snapshots and cached quotes; alert history keeps their key.
        let keys: Vec<String> = self
            .watchlist
            .iter()
            .map(|asset| asset.key.clone())
            .collect();
        {
            let mut store = self.store.lock().unwrap_or_else(|err| err.into_inner());
            if let Err(err) = store.remove_assets_not_in_watchlist(&keys) {
                log::warn!("removing state for dropped assets failed: {err}");
            }
        }
        let assets = self.watchlist.clone();
        let refresh = self.config.general.refresh_seconds;
        let api_key = std::env::var("COINGECKO_API_KEY")
            .ok()
            .filter(|k| !k.trim().is_empty());
        let store = Arc::clone(&self.store);
        let lang_pt = Arc::clone(&self.lang_pt);
        let formatter: vigil_service::AlertFormatter = Arc::new(move |event| {
            let lang = if lang_pt.load(Ordering::Relaxed) {
                vigil_ui::i18n::Lang::PtPt
            } else {
                vigil_ui::i18n::Lang::En
            };
            vigil_ui::i18n::alert_line(lang, event)
        });
        self.service = Some(Service::start(
            assets,
            refresh,
            api_key,
            store,
            self.config.clone(),
            Some(Arc::clone(&self.notifier)),
            Some(formatter),
        ));
        self.refresh_started = Some(Instant::now());
    }

    fn process_events(&mut self) {
        let mut events = Vec::new();
        if let Some(service) = &self.service {
            while let Some(event) = service.try_recv() {
                events.push(event);
                if events.len() >= 64 {
                    break;
                }
            }
        }
        for event in events {
            match event {
                Event::RefreshStarted => {
                    self.status = DataStatus::Refreshing;
                    self.refresh_started = Some(Instant::now());
                }
                Event::Quotes(quotes) => {
                    let last = quotes
                        .iter()
                        .map(|q| q.quote_ts)
                        .filter(|ts| *ts > 0)
                        .max()
                        .unwrap_or_else(now_ts);
                    merge_quotes(&mut self.quotes, quotes);
                    self.status = DataStatus::Live;
                    self.last_error = None;
                    self.last_success_ts = Some(last);
                }
                Event::BarsUpdated { asset } => {
                    log::info!("bars updated for {asset}");
                    self.bars_generation = self.bars_generation.wrapping_add(1);
                }
                Event::BackfillFinished { asset, result } => {
                    log::info!("backfill for {asset}: {}", result.message());
                    self.bars_generation = self.bars_generation.wrapping_add(1);
                }
                Event::RefreshFailed(message) => {
                    log::warn!("refresh failed: {message}");
                    self.last_error = Some(message);
                    self.status = if self.quotes.is_empty() {
                        DataStatus::Offline
                    } else {
                        DataStatus::Stale
                    };
                }
                Event::RefreshFinished => {
                    if self.status == DataStatus::Refreshing {
                        self.status = if self.quotes.is_empty() {
                            DataStatus::Offline
                        } else {
                            DataStatus::Stale
                        };
                    }
                }
                Event::Alerts(events) => {
                    if let Some(toast) = Toast::from_events(&events, now_ts(), self.ui.lang) {
                        self.toast = Some(toast);
                    }
                }
            }
        }
        if let Some(rx) = &self.update_rx {
            match rx.try_recv() {
                Ok(Ok(tag)) => {
                    self.update_rx = None;
                    self.update_status = Some(
                        match update::check_version(env!("CARGO_PKG_VERSION"), &tag) {
                            Ok(Some(tag)) => format!(
                                "{}: {tag}",
                                vigil_ui::i18n::tr(self.ui.lang, "Update available")
                            ),
                            Ok(None) => vigil_ui::i18n::tr(self.ui.lang, "Up to date").to_owned(),
                            Err(err) => self.update_error(&err),
                        },
                    );
                }
                Ok(Err(err)) => {
                    self.update_rx = None;
                    self.update_status = Some(self.update_error(&err));
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => self.update_rx = None,
            }
        }
    }

    fn handle_action(&mut self, action: UiAction) {
        match action {
            UiAction::None => {}
            UiAction::Refresh => {
                if let Some(service) = &self.service {
                    service.refresh_now();
                }
            }
            UiAction::ReloadConfig => self.reload_config(),
            UiAction::SetLanguage(code) => {
                self.config.general.language = code.clone();
                self.settings.update(|c| c.0.general.language = code);
                if let Err(err) = self.settings.flush() {
                    log::warn!("could not save language preference: {err}");
                }
                self.ui.lang =
                    vigil_ui::i18n::resolve_language_setting(&self.config.general.language);
                self.lang_pt.store(
                    self.ui.lang == vigil_ui::i18n::Lang::PtPt,
                    Ordering::Relaxed,
                );
            }
            UiAction::SetNotifications(enabled) => {
                self.config.general.notifications = enabled;
                self.settings
                    .update(|c| c.0.general.notifications = enabled);
                if let Err(err) = self.settings.flush() {
                    log::warn!("could not save notification preference: {err}");
                }
                self.notification_status = None;
                self.start_service();
            }
            UiAction::TestNotification => {
                self.notification_status =
                    Some(match self.notifier.notify("Vigil test notification") {
                        Ok(()) => {
                            vigil_ui::i18n::tr(self.ui.lang, "Test notification sent").to_owned()
                        }
                        Err(err) => format!(
                            "{}: {err}",
                            vigil_ui::i18n::tr(self.ui.lang, "Notification test failed")
                        ),
                    });
            }
            UiAction::CheckForUpdates => {
                if self.update_rx.is_none() {
                    let (tx, rx) = mpsc::channel();
                    std::thread::spawn(move || {
                        let _ = tx.send(update::fetch_latest());
                    });
                    self.update_rx = Some(rx);
                    self.update_status =
                        Some(vigil_ui::i18n::tr(self.ui.lang, "Checking for updates…").to_owned());
                }
            }
        }
    }

    fn update_error(&self, err: &str) -> String {
        let detail = if err == "no published release found" {
            vigil_ui::i18n::tr(self.ui.lang, "No published release found")
        } else {
            err
        };
        format!(
            "{}: {detail}",
            vigil_ui::i18n::tr(self.ui.lang, "Update check failed")
        )
    }

    #[allow(deprecated)]
    fn render_toast(&mut self, ctx: &egui::Context) {
        let now = now_ts();
        let Some(toast) = self.toast.clone() else {
            return;
        };
        if !toast.visible(now) {
            self.toast = None;
            return;
        }
        let lang = self.ui.lang;
        let mut dismiss = false;
        egui::Area::new(egui::Id::new("vigil-alert-toast"))
            .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-16.0, -16.0))
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_max_width(420.0);
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(vigil_ui::i18n::tr(lang, "Alerts")).strong());
                        if ui.button(vigil_ui::i18n::tr(lang, "Dismiss")).clicked() {
                            dismiss = true;
                        }
                    });
                    for line in &toast.lines {
                        ui.label(line);
                    }
                });
            });
        if dismiss || now >= toast.expires_at {
            self.toast = None;
        }
    }

    fn reload_config(&mut self) {
        let Some(dir) = self.paths.config_dir.clone() else {
            return;
        };
        let options = OpenOptions::<StoredConfig>::new(Location::Dir(dir));
        let (loaded, report) = SettingsStore::<StoredConfig>::read(&options);
        let loaded = loaded.0;
        if report.has_problems() {
            let detail = describe_report(&report, self.paths.config_file.as_deref());
            log::warn!("configuration reload failed: {detail}");
            self.validation_issues = loaded.validate();
            self.config_warning = Some(format!("{detail}; keeping the last valid configuration."));
            return;
        }
        let issues = loaded.validate();
        if !issues.is_empty() {
            let path = config_label(&self.paths);
            self.validation_issues = issues;
            self.config_warning = Some(format!(
                "{path} has validation problems; keeping the last valid configuration."
            ));
            return;
        }
        let changed = loaded != self.config;
        self.config = loaded;
        self.watchlist = self.config.watchlist();
        self.validation_issues.clear();
        self.config_warning = None;
        self.settings.set(StoredConfig(self.config.clone()));
        if let Err(err) = self.settings.flush() {
            log::warn!("could not write config.toml: {err}");
            self.config_warning = Some(format!("config.toml not written: {err}"));
        }
        self.bars_generation = self.bars_generation.wrapping_add(1);
        if changed {
            self.start_service();
        }
        log::info!("configuration reloaded");
    }

    /// Rebuild the per-asset card summaries when the watchlist or stored bars change.
    fn ensure_summaries(&mut self) {
        if self.summaries_generation == Some(self.bars_generation) {
            return;
        }
        let store = self.store.lock().unwrap_or_else(|err| err.into_inner());
        let mut summaries = Vec::with_capacity(self.watchlist.len());
        for asset in &self.watchlist {
            let bars = match store.load_bars(&asset.key, INTERVAL_1H) {
                Ok(bars) => bars,
                Err(err) => {
                    log::warn!("loading 1h bars for {} failed: {err}", asset.key);
                    Vec::new()
                }
            };
            let data = DetailData::from_bars(&bars);
            // Drop non-finite closes so a bad bar cannot break the sparkline.
            let closes: Vec<f64> = data
                .closes
                .iter()
                .copied()
                .filter(|value| value.is_finite())
                .collect();
            let skip = closes.len().saturating_sub(CARD_SPARKLINE_POINTS);
            summaries.push(AssetSummary {
                key: asset.key.clone(),
                closes: closes[skip..].to_vec(),
                rsi: data.indicators.rsi.filter(|value| value.is_finite()),
                signal: data.indicators.signal.map(|signal| signal.label),
            });
        }
        drop(store);
        self.summaries = summaries;
        self.summaries_generation = Some(self.bars_generation);
    }

    /// Load the completed 1h bars of the selected Detail asset when missing or stale.
    fn ensure_detail(&mut self) {
        if self.ui.screen != Screen::Detail {
            return;
        }
        let Some(asset) = self.ui.selected_asset.as_deref() else {
            return;
        };
        if let Some((key, generation, _)) = &self.detail
            && key == asset
            && *generation == self.bars_generation
        {
            return;
        }
        let bars = {
            let store = self.store.lock().unwrap_or_else(|err| err.into_inner());
            match store.load_bars(asset, INTERVAL_1H) {
                Ok(bars) => bars,
                Err(err) => {
                    log::warn!("loading 1h bars for {asset} failed: {err}");
                    Vec::new()
                }
            }
        };
        self.detail = Some((
            asset.to_owned(),
            self.bars_generation,
            DetailData::from_bars(&bars),
        ));
    }

    fn persist_ui(&mut self, include_window: bool) {
        let next = SavedUiState {
            window_width: if include_window {
                self.window_size.x
            } else {
                self.persisted_ui.window_width
            },
            window_height: if include_window {
                self.window_size.y
            } else {
                self.persisted_ui.window_height
            },
            screen: self.ui.screen.as_str().to_owned(),
            layout: self.ui.layout.as_str().to_owned(),
            language: self.ui.language_setting.clone(),
            selected_asset: self.ui.selected_asset.clone(),
        };
        if next != self.persisted_ui {
            if let Err(err) = next.save(self.paths.ui_state_file.as_deref()) {
                log::warn!("could not save ui.ron: {err}");
            }
            self.persisted_ui = next;
        }
    }
}

impl eframe::App for VigilApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.process_events();
        self.ensure_summaries();
        self.ensure_detail();
        let now = chrono::Utc::now();
        let interval = self.config.general.refresh_seconds;
        let next_refresh_secs = self.service.as_ref().and_then(|_| {
            self.refresh_started
                .map(|started| interval.saturating_sub(started.elapsed().as_secs()))
        });
        let size = ctx.content_rect().size();
        if size.x >= 1.0 && size.y >= 1.0 {
            self.window_size = size;
        }
        let version = env!("CARGO_PKG_VERSION");
        let action = {
            let view = ViewModel {
                status: self.status,
                quotes: &self.quotes,
                watchlist: &self.watchlist,
                config: &self.config,
                config_path: self.paths.config_file.as_deref(),
                data_path: self.paths.data_dir.as_deref(),
                log_path: self.paths.log_dir.as_deref(),
                config_warning: self.config_warning.as_deref(),
                store_warning: self.store_warning.as_deref(),
                validation_issues: &self.validation_issues,
                last_error: self.last_error.as_deref(),
                last_success_ts: self.last_success_ts,
                version,
                detail: self.detail.as_ref().and_then(|(key, _, data)| {
                    (self.ui.screen == Screen::Detail
                        && self.ui.selected_asset.as_deref() == Some(key.as_str()))
                    .then_some(data)
                }),
                summaries: &self.summaries,
                us_session: Market::Us.session_info(now),
                lisbon_session: Market::EuronextLisbon.session_info(now),
                next_refresh_secs,
                notification_status: self.notification_status.as_deref(),
                update_status: self.update_status.as_deref(),
            };
            show(ui, &mut self.ui, &view)
        };
        // Keep craft-settings' debounced save running.
        let _ = self.settings.tick(web_time::Instant::now());
        self.handle_action(action);
        self.render_toast(&ctx);
        self.persist_ui(false);
        let now = Instant::now();
        if now.duration_since(self.last_window_save) >= Duration::from_secs(1) {
            self.persist_ui(true);
            self.last_window_save = now;
        }
        // Poll the worker channel without blocking; 250 ms is responsive enough for a 60 s feed.
        ctx.request_repaint_after(Duration::from_millis(250));
    }
}

impl Drop for VigilApp {
    fn drop(&mut self) {
        self.process_events();
        self.service = None;
        if let Err(err) = self.settings.flush() {
            log::warn!("could not flush config on exit: {err}");
        }
        self.persist_ui(true);
    }
}

/// Open the window and run the app until the user closes it.
pub fn run(paths: Paths) -> Result<(), String> {
    let saved = SavedUiState::load(paths.ui_state_file.as_deref());
    let icon = icon::viewport_icon(std::env::current_exe().ok().as_deref());
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Vigil")
            .with_app_id("vigil")
            .with_inner_size([saved.window_width, saved.window_height])
            .with_min_inner_size([960.0, 640.0])
            .with_icon(icon),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(
        "Vigil",
        options,
        Box::new(move |cc| Ok(Box::new(VigilApp::new(cc, paths)))),
    )
    .map_err(|err| format!("windowed startup failed: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merging_quotes_replaces_and_sorts() {
        let q = |asset: &str, price: f64| Quote {
            asset: asset.to_owned(),
            price,
            ..Quote::default()
        };
        let mut existing = vec![q("BTC", 1.0), q("ETH", 2.0)];
        merge_quotes(&mut existing, vec![q("BTC", 3.0), q("AAPL", 4.0)]);
        let assets: Vec<&str> = existing.iter().map(|q| q.asset.as_str()).collect();
        assert_eq!(assets, vec!["AAPL", "BTC", "ETH"]);
        assert_eq!(
            existing.iter().find(|q| q.asset == "BTC").map(|q| q.price),
            Some(3.0)
        );
    }

    #[test]
    fn startup_with_invalid_config_uses_defaults_with_default_message() {
        let paths = Paths::disabled();
        let (mut settings, _) = open_settings(&paths);
        let mut invalid = Config::default();
        invalid.general.refresh_seconds = 1;
        settings.set(StoredConfig(invalid));
        let (config, issues, warning) = initial_config(&paths, &mut settings, None);
        assert_eq!(config, Config::default());
        assert!(!issues.is_empty());
        let warning = warning.expect("warning");
        assert!(
            warning.ends_with("validation problem(s); using default configuration."),
            "{warning}"
        );
        assert!(!warning.contains("last valid"));
    }

    #[test]
    fn startup_with_valid_config_keeps_loaded_config() {
        let paths = Paths::disabled();
        let (mut settings, _) = open_settings(&paths);
        let (config, issues, warning) = initial_config(&paths, &mut settings, None);
        assert_eq!(config, Config::default());
        assert!(issues.is_empty());
        assert!(warning.is_none(), "{warning:?}");
    }

    #[test]
    fn isolated_smoke_test_passes() {
        let paths = Paths::disabled();
        let summary = run_smoke(&paths).expect("smoke");
        assert!(summary.contains("vigil smoke test ok"));
        assert!(summary.contains("screens 5"));
    }

    #[test]
    fn toast_uses_manual_clock_and_caps_lines() {
        use vigil_core::alerts::{AlertEvent, AlertRule};
        let events: Vec<AlertEvent> = (0..7)
            .map(|i| AlertEvent {
                asset: format!("A{i}"),
                rule: AlertRule::PriceAbove,
                value: Some(1.0),
                threshold: 0.0,
                fired_at: 100,
                message: format!("line {i}"),
            })
            .collect();
        let toast = Toast::from_events(&events, 1_000, vigil_ui::i18n::Lang::En).expect("toast");
        assert_eq!(toast.lines.len(), 5);
        assert_eq!(toast.lines[0], "A0 price 1.00 rose above 0.00");
        let pt = Toast::from_events(&events, 1_000, vigil_ui::i18n::Lang::PtPt).expect("pt toast");
        assert_eq!(pt.lines[0], "A0 preço 1.00 subiu acima de 0.00");
        assert!(toast.visible(1_000 + TOAST_SECONDS - 1));
        assert!(!toast.visible(1_000 + TOAST_SECONDS));
        assert!(Toast::from_events(&[], 1_000, vigil_ui::i18n::Lang::En).is_none());
    }
}
