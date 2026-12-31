//! Alert evaluation on fresh quotes, per-cycle summaries and notification retry.
//!
//! All time comes from the caller as Unix seconds, so tests drive the service
//! with a manual clock and a recording notifier: no sleeps, no network and no
//! D-Bus.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use vigil_core::alerts::{
    AlertEvent, AlertRule, ResolvedAlertSettings, RuleState, evaluate, resolve_all,
};
use vigil_core::analysis::{RSI_PERIOD, ema_gap_percent, rsi, technical_signal};
use vigil_core::{Config, Quote};
use vigil_persistence::Store;

/// Maximum number of event lines in one summary notification.
pub const SUMMARY_MAX_LINES: usize = 5;

/// System notification backend. The app installs `notify-rust`; tests use
/// [`RecordingNotifier`].
pub trait Notifier: Send + Sync {
    /// Show one summary notification. An error is retried once on the next cycle.
    fn notify(&self, summary: &str) -> Result<(), String>;
}

/// Formats one alert event as a user-facing line in the active language.
///
/// The service default uses the stored English `message`; the app injects the
/// localized formatter so system notifications match the UI language.
pub type AlertFormatter = Arc<dyn Fn(&AlertEvent) -> String + Send + Sync>;

/// Test double that records summaries and can simulate failures.
#[derive(Debug, Default)]
pub struct RecordingNotifier {
    sent: Mutex<Vec<String>>,
    failures: Mutex<u32>,
    calls: Mutex<u32>,
}

impl RecordingNotifier {
    /// New fake with no scheduled failures.
    pub fn new() -> Self {
        Self::default()
    }

    /// Fail the next `count` calls with a simulated backend error.
    pub fn fail_next(&self, count: u32) {
        *self.failures.lock().unwrap_or_else(|e| e.into_inner()) = count;
    }

    /// Summaries that were delivered, in order.
    pub fn sent(&self) -> Vec<String> {
        self.sent.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Total `notify` calls, including failed attempts.
    pub fn calls(&self) -> u32 {
        *self.calls.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Notifier for RecordingNotifier {
    fn notify(&self, summary: &str) -> Result<(), String> {
        *self.calls.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        let mut failures = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        if *failures > 0 {
            *failures -= 1;
            return Err("simulated notification failure".to_owned());
        }
        drop(failures);
        self.sent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(summary.to_owned());
        Ok(())
    }
}

#[derive(Clone, Debug)]
struct Pending {
    lines: Vec<String>,
    attempts: u8,
}

/// Per-lane alert state: resolved settings, cycle buffer and pending retry.
pub(crate) struct AlertEngine {
    settings: BTreeMap<String, ResolvedAlertSettings>,
    notifications: bool,
    notifier: Option<Arc<dyn Notifier>>,
    formatter: AlertFormatter,
    pending: Option<Pending>,
    cycle_events: Vec<AlertEvent>,
}

impl AlertEngine {
    /// Engine with no watchlist settings and notifications off.
    pub(crate) fn disabled() -> Self {
        Self {
            settings: BTreeMap::new(),
            notifications: false,
            pending: None,
            notifier: None,
            formatter: Arc::new(|event| event.message.clone()),
            cycle_events: Vec::new(),
        }
    }

    /// Build from the validated configuration and an optional notifier backend.
    pub(crate) fn new(config: &Config, notifier: Option<Arc<dyn Notifier>>) -> Self {
        Self {
            settings: resolve_all(config),
            notifications: config.general.notifications,
            pending: None,
            notifier,
            formatter: Arc::new(|event| event.message.clone()),
            cycle_events: Vec::new(),
        }
    }

    /// Replace the default English line formatter with a localized one.
    pub(crate) fn with_formatter(mut self, formatter: AlertFormatter) -> Self {
        self.formatter = formatter;
        self
    }

    /// Evaluate one fresh live quote and persist state, history and snapshot.
    ///
    /// The caller only passes quotes that were just fetched. Missing 1h history
    /// or missing change/RSI values skip the dependent rules without touching
    /// their stored state.
    pub(crate) fn evaluate_quote(&mut self, store: &mut Store, quote: &Quote, now: i64) {
        let Some(settings) = self.settings.get(&quote.asset).copied() else {
            return;
        };
        let closes: Vec<f64> = match store.load_completed_hourly_bars(&quote.asset, None, None) {
            Ok(bars) => bars.into_iter().map(|bar| bar.adj_close).collect(),
            Err(err) => {
                log::warn!(
                    "loading 1h bars for alerts on {} failed: {err}",
                    quote.asset
                );
                Vec::new()
            }
        };
        let rsi_value = rsi(&closes, RSI_PERIOD);
        let signal = technical_signal(&closes);
        let (signal_label, score) = match &signal {
            Some(signal) => (signal.label.as_str(), i64::from(signal.score)),
            None => ("HOLD", 0),
        };
        let ema_gap = ema_gap_percent(&closes);

        let last_snapshot = match store.latest_snapshot_ts(&quote.asset) {
            Ok(ts) => ts,
            Err(err) => {
                log::warn!("reading latest snapshot for {} failed: {err}", quote.asset);
                return;
            }
        };
        let baseline = match last_snapshot {
            Some(ts) => now.saturating_sub(ts) > settings.baseline_max_age_seconds(),
            None => settings.first_cycle_baseline,
        };
        let prior: Vec<(AlertRule, RuleState)> = match store.load_alert_state(&quote.asset) {
            Ok(rows) => rows
                .into_iter()
                .filter_map(|(kind, active, last_fired_at)| {
                    AlertRule::from_key(&kind).map(|rule| {
                        (
                            rule,
                            RuleState {
                                active,
                                last_fired_at,
                            },
                        )
                    })
                })
                .collect(),
            Err(err) => {
                log::warn!("reading alert state for {} failed: {err}", quote.asset);
                return;
            }
        };

        let outcomes = evaluate(
            &quote.asset,
            quote.price,
            quote.change_percent_24h,
            rsi_value,
            &settings,
            now,
            baseline,
            &prior,
        );
        let mut fired = Vec::new();
        for outcome in outcomes {
            let Some(state) = outcome.state else {
                continue;
            };
            if let Err(err) = store.save_alert_state(
                &quote.asset,
                outcome.rule.as_str(),
                state.active,
                state.last_fired_at,
            ) {
                log::warn!(
                    "saving alert state {}/{} failed: {err}",
                    quote.asset,
                    outcome.rule.as_str()
                );
            }
            if let Some(event) = outcome.event {
                fired.push(event);
            }
        }
        if !fired.is_empty() {
            if let Err(err) = store.insert_alerts(&fired) {
                log::warn!("saving alert history for {} failed: {err}", quote.asset);
            }
            self.cycle_events.extend(fired);
        }
        if let Err(err) = store.save_snapshot(
            &quote.asset,
            now,
            signal_label,
            score,
            quote.price,
            rsi_value,
            ema_gap,
        ) {
            log::warn!("saving snapshot for {} failed: {err}", quote.asset);
        }
    }

    /// End of one refresh cycle: optionally send one summary (retrying a failed
    /// one once) and return the cycle's alert events for the in-app toast.
    pub(crate) fn finish_cycle(&mut self) -> Vec<AlertEvent> {
        let events = std::mem::take(&mut self.cycle_events);
        // With notifications off (or no backend) a pending retry stays queued
        // for when notifications are enabled again; new events still reach the
        // toast and history.
        if !self.notifications {
            return events;
        }
        let Some(notifier) = self.notifier.clone() else {
            return events;
        };
        let formatter = Arc::clone(&self.formatter);
        let new_lines: Vec<String> = events.iter().map(|event| formatter(event)).collect();
        let (mut lines, prior_attempts) = match self.pending.take() {
            Some(pending) => (pending.lines, pending.attempts),
            None => (Vec::new(), 0),
        };
        lines.extend(new_lines);
        if lines.is_empty() {
            return events;
        }
        if lines.len() > SUMMARY_MAX_LINES {
            log::info!(
                "alert summary truncated: {} more event(s) only in history",
                lines.len() - SUMMARY_MAX_LINES
            );
            lines.truncate(SUMMARY_MAX_LINES);
        }
        if let Err(err) = notifier.notify(&lines.join("\n")) {
            if prior_attempts == 0 {
                log::warn!("alert notification failed (will retry once): {err}");
                self.pending = Some(Pending { lines, attempts: 1 });
            } else {
                log::warn!("alert notification failed after retry; marked failed: {err}");
            }
        }
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vigil_core::{AssetKind, Bar, INTERVAL_1H, config::AssetAlert};

    fn quote(asset: &str, price: f64, change: Option<f64>) -> Quote {
        Quote {
            asset: asset.to_owned(),
            symbol: asset.to_owned(),
            name: asset.to_owned(),
            price,
            change_percent_24h: change,
            ..Quote::default()
        }
    }

    fn config_with_btc_threshold(notifications: bool) -> Config {
        let mut config = Config::default();
        config.general.notifications = notifications;
        config.alerts.asset.push(AssetAlert {
            key: "BTC".to_owned(),
            price_above: Some(100.0),
            price_below: None,
        });
        config
    }

    fn seed_hourly_bars(store: &mut Store, asset: &str, last_ts: i64, count: usize) {
        let bars: Vec<Bar> = (0..count)
            .map(|i| {
                let close = 100.0 + i as f64;
                Bar {
                    asset: asset.to_owned(),
                    interval_seconds: INTERVAL_1H,
                    ts: last_ts - ((count - 1 - i) as i64) * 3_600,
                    open: None,
                    high: None,
                    low: None,
                    close,
                    adj_close: close,
                    volume: None,
                    currency: "EUR".to_owned(),
                    source: "coingecko".to_owned(),
                }
            })
            .collect();
        store.save_bars(&bars).expect("bars");
    }

    fn engine(config: &Config, notifier: Arc<dyn Notifier>) -> AlertEngine {
        AlertEngine::new(config, Some(notifier))
    }

    #[test]
    fn baseline_then_edge_trigger_with_manual_clock() {
        let mut store = Store::open_in_memory().expect("store");
        let config = config_with_btc_threshold(false);
        let notifier = Arc::new(RecordingNotifier::new());
        let mut engine = engine(&config, Arc::clone(&notifier) as Arc<dyn Notifier>);

        // First fresh quote above the threshold: baseline only, no event.
        engine.evaluate_quote(&mut store, &quote("BTC", 150.0, None), 1_000);
        assert!(engine.finish_cycle().is_empty());
        assert!(store.load_alert_history(50).expect("history").is_empty());
        let state = store.load_alert_state("BTC").expect("state");
        assert!(
            state
                .iter()
                .any(|(k, active, fired)| k == "price_above" && *active && fired.is_none())
        );
        assert_eq!(store.latest_snapshot_ts("BTC").expect("snap"), Some(1_000));

        // Still above: active stays, no firing.
        engine.evaluate_quote(&mut store, &quote("BTC", 160.0, None), 2_000);
        assert!(engine.finish_cycle().is_empty());

        // Drop below, then rise again: fires once.
        engine.evaluate_quote(&mut store, &quote("BTC", 90.0, None), 3_000);
        assert!(engine.finish_cycle().is_empty());
        engine.evaluate_quote(&mut store, &quote("BTC", 120.0, None), 4_000);
        let events = engine.finish_cycle();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].asset, "BTC");
        assert_eq!(events[0].fired_at, 4_000);
        let history = store.load_alert_history(50).expect("history");
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].kind, "price_above");
        assert_eq!(history[0].ts, 4_000);
        assert!(notifier.sent().is_empty(), "notifications off");
        assert_eq!(notifier.calls(), 0);
        // Snapshot moved forward to the firing cycle time.
        assert_eq!(store.latest_snapshot_ts("BTC").expect("snap"), Some(4_000));
    }

    #[test]
    fn stale_baseline_after_24h_resets_and_does_not_fire() {
        let mut store = Store::open_in_memory().expect("store");
        let config = config_with_btc_threshold(false);
        let notifier = Arc::new(RecordingNotifier::new());
        let mut engine = engine(&config, Arc::clone(&notifier) as Arc<dyn Notifier>);
        // Baseline snapshot far in the past and inactive state.
        store
            .save_snapshot("BTC", 1_000, "HOLD", 0, 90.0, None, None)
            .expect("snap");
        store
            .save_alert_state("BTC", "price_above", false, None)
            .expect("state");
        // Just over 24 h later: baseline again, condition above but no firing.
        let now = 1_000 + 24 * 3_600 + 1;
        engine.evaluate_quote(&mut store, &quote("BTC", 150.0, None), now);
        assert!(engine.finish_cycle().is_empty());
        let history = store.load_alert_history(50).expect("history");
        assert!(history.is_empty());
        assert_eq!(store.latest_snapshot_ts("BTC").expect("snap"), Some(now));
        let state = store.load_alert_state("BTC").expect("state");
        assert!(
            state
                .iter()
                .any(|(k, active, _)| k == "price_above" && *active)
        );
    }

    #[test]
    fn missing_bars_skip_rsi_rules_without_state_and_no_bars_still_price_rules() {
        let mut store = Store::open_in_memory().expect("store");
        let config = config_with_btc_threshold(false);
        let notifier = Arc::new(RecordingNotifier::new());
        let mut engine = engine(&config, Arc::clone(&notifier) as Arc<dyn Notifier>);
        // Baseline with 5 hourly bars: RSI (needs 15) and signal (needs 21) are missing.
        seed_hourly_bars(&mut store, "BTC", 3_000, 5);
        engine.evaluate_quote(&mut store, &quote("BTC", 150.0, Some(12.0)), 4_000);
        let state = store.load_alert_state("BTC").expect("state");
        let kinds: Vec<&str> = state.iter().map(|(k, _, _)| k.as_str()).collect();
        assert!(kinds.contains(&"price_above"));
        assert!(kinds.contains(&"percent_change_abs"));
        assert!(!kinds.contains(&"rsi_high"));
        assert!(!kinds.contains(&"rsi_low"));
    }

    #[test]
    fn notifications_disabled_never_call_notifier() {
        let mut store = Store::open_in_memory().expect("store");
        let mut config = config_with_btc_threshold(false);
        config.alerts.first_cycle_baseline = Some(false);
        let notifier = Arc::new(RecordingNotifier::new());
        let mut engine = engine(&config, Arc::clone(&notifier) as Arc<dyn Notifier>);
        engine.evaluate_quote(&mut store, &quote("BTC", 150.0, None), 1_000);
        let events = engine.finish_cycle();
        assert_eq!(events.len(), 1, "toast events still returned");
        assert_eq!(notifier.calls(), 0);
        assert!(notifier.sent().is_empty());
    }

    #[test]
    fn notification_failure_retries_once_on_next_cycle_then_marks_failed() {
        let mut store = Store::open_in_memory().expect("store");
        let mut config = config_with_btc_threshold(true);
        config.alerts.first_cycle_baseline = Some(false);
        let notifier = Arc::new(RecordingNotifier::new());
        notifier.fail_next(2);
        let mut engine = engine(&config, Arc::clone(&notifier) as Arc<dyn Notifier>);

        engine.evaluate_quote(&mut store, &quote("BTC", 150.0, None), 1_000);
        let events = engine.finish_cycle();
        assert_eq!(events.len(), 1, "persistence and toast are not blocked");
        assert_eq!(notifier.calls(), 1);
        assert_eq!(store.load_alert_history(50).expect("history").len(), 1);

        // Next cycle with no new alerts retries the pending summary once.
        assert!(engine.finish_cycle().is_empty());
        assert_eq!(notifier.calls(), 2);
        assert!(notifier.sent().is_empty());
        // Marked failed: no third attempt on later cycles.
        assert!(engine.finish_cycle().is_empty());
        assert_eq!(notifier.calls(), 2);
    }

    #[test]
    fn pending_retry_survives_notifications_being_disabled() {
        let mut store = Store::open_in_memory().expect("store");
        let mut config = config_with_btc_threshold(true);
        config.alerts.first_cycle_baseline = Some(false);
        let notifier = Arc::new(RecordingNotifier::new());
        notifier.fail_next(1);
        let mut engine = engine(&config, Arc::clone(&notifier) as Arc<dyn Notifier>);

        engine.evaluate_quote(&mut store, &quote("BTC", 150.0, None), 1_000);
        assert_eq!(engine.finish_cycle().len(), 1);
        assert_eq!(notifier.calls(), 1, "first attempt fails");

        // Turning notifications off keeps the pending retry instead of dropping it.
        engine.notifications = false;
        assert!(engine.finish_cycle().is_empty());
        assert_eq!(notifier.calls(), 1, "no attempt while off");

        // Turning them back on retries and delivers the saved summary.
        engine.notifications = true;
        assert!(engine.finish_cycle().is_empty());
        assert_eq!(notifier.calls(), 2);
        let sent = notifier.sent();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0], "BTC price 150.00 rose above 100.00");
        assert!(engine.pending.is_none());
    }

    #[test]
    fn summary_lines_use_the_injected_formatter() {
        let mut store = Store::open_in_memory().expect("store");
        let mut config = config_with_btc_threshold(true);
        config.alerts.first_cycle_baseline = Some(false);
        let notifier = Arc::new(RecordingNotifier::new());
        let engine = AlertEngine::new(&config, Some(Arc::clone(&notifier) as Arc<dyn Notifier>))
            .with_formatter(Arc::new(|event| {
                format!(
                    "{} PT {} {:.2}",
                    event.asset,
                    event.rule.as_str(),
                    event.threshold
                )
            }));
        let mut engine = engine;
        engine.evaluate_quote(&mut store, &quote("BTC", 150.0, None), 1_000);
        assert_eq!(engine.finish_cycle().len(), 1);
        let sent = notifier.sent();
        assert_eq!(sent, vec!["BTC PT price_above 100.00".to_owned()]);
    }

    #[test]
    fn summary_has_at_most_five_lines_and_success_clears_pending() {
        let mut store = Store::open_in_memory().expect("store");
        let mut config = Config::default();
        config.general.notifications = true;
        config.alerts.first_cycle_baseline = Some(false);
        let notifier = Arc::new(RecordingNotifier::new());
        let mut engine = engine(&config, Arc::clone(&notifier) as Arc<dyn Notifier>);
        // Six crypto assets with 24h change over 10% fire six events in one cycle.
        let symbols = ["BTC", "ETH", "SOL", "ZEC", "ADA", "DOT"];
        for symbol in symbols {
            config.crypto.push(vigil_core::config::CryptoItem {
                id: symbol.to_lowercase(),
                symbol: symbol.to_owned(),
                name: symbol.to_owned(),
            });
        }
        let mut engine2 =
            AlertEngine::new(&config, Some(Arc::clone(&notifier) as Arc<dyn Notifier>));
        for symbol in symbols {
            engine2.evaluate_quote(&mut store, &quote(symbol, 100.0, Some(11.0)), 5_000);
        }
        let events = engine2.finish_cycle();
        assert_eq!(events.len(), 6);
        let sent = notifier.sent();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].lines().count(), 5);
        // A successful send leaves no pending retry.
        assert!(engine2.finish_cycle().is_empty());
        assert_eq!(notifier.calls(), 1);
        let _ = &mut engine;
    }

    #[test]
    fn stock_defaults_apply_in_engine_and_wrong_assets_are_ignored() {
        let mut store = Store::open_in_memory().expect("store");
        let mut config = Config::default();
        config.alerts.first_cycle_baseline = Some(false);
        let notifier = Arc::new(RecordingNotifier::new());
        let mut engine = engine(&config, Arc::clone(&notifier) as Arc<dyn Notifier>);
        // 6% change fires for a stock (threshold 5%) but not for crypto (10%).
        engine.evaluate_quote(&mut store, &quote("AAPL", 100.0, Some(6.0)), 1_000);
        engine.evaluate_quote(&mut store, &quote("BTC", 100.0, Some(6.0)), 1_000);
        // Asset not in the watchlist is ignored.
        engine.evaluate_quote(&mut store, &quote("NOPE", 100.0, Some(50.0)), 1_000);
        let events = engine.finish_cycle();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].asset, "AAPL");
        assert_eq!(events[0].rule, AlertRule::PercentChangeAbs);
        assert_eq!(events[0].threshold, 5.0);
        assert!(store.load_alert_state("NOPE").expect("state").is_empty());
        // Alert kind resolution uses stock defaults even though config Alerts default is None.
        assert_eq!(
            ResolvedAlertSettings::defaults(AssetKind::UsStock).cooldown_minutes,
            30
        );
    }
}
