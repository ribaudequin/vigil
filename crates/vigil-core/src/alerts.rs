//! Pure alert rules, resolved settings and edge-triggered evaluation.
//!
//! The service supplies a fresh live quote, the 1h RSI (when enough completed
//! bars exist), the current time and the previous state. Stale, cached or
//! failed quotes never reach this module. Nothing here uses the clock, files
//! or the network.

use crate::config::Alerts;
use crate::{AssetKind, Config, normalize_key};

/// The five alert rules in v1 (four families: price, 24h change, RSI).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AlertRule {
    /// Price above the per-asset threshold.
    PriceAbove,
    /// Price below the per-asset threshold.
    PriceBelow,
    /// Absolute 24h change at or above the threshold.
    PercentChangeAbs,
    /// 1h RSI at or above the threshold.
    RsiHigh,
    /// 1h RSI at or below the threshold.
    RsiLow,
}

impl AlertRule {
    /// All rules in storage and display order.
    pub const ALL: [Self; 5] = [
        Self::PriceAbove,
        Self::PriceBelow,
        Self::PercentChangeAbs,
        Self::RsiHigh,
        Self::RsiLow,
    ];

    /// Stable English key stored in SQLite and sent to the UI.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PriceAbove => "price_above",
            Self::PriceBelow => "price_below",
            Self::PercentChangeAbs => "percent_change_abs",
            Self::RsiHigh => "rsi_high",
            Self::RsiLow => "rsi_low",
        }
    }

    /// Parse a stored rule key.
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|rule| rule.as_str() == key)
    }
}

/// Alert defaults for one asset kind and the shared overrides.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResolvedAlertSettings {
    /// Minimum time between firings for the same (asset, rule), in minutes.
    pub cooldown_minutes: u32,
    /// 24h percentage change threshold.
    pub change_threshold_pct: f64,
    /// RSI upper threshold.
    pub rsi_high: f64,
    /// RSI lower threshold.
    pub rsi_low: f64,
    /// Record a baseline on the first cycle and fire nothing.
    pub first_cycle_baseline: bool,
    /// Maximum age of the last snapshot before a new baseline is recorded.
    pub baseline_max_age_hours: u32,
    /// Per-asset price ceiling, when configured.
    pub price_above: Option<f64>,
    /// Per-asset price floor, when configured.
    pub price_below: Option<f64>,
}

impl ResolvedAlertSettings {
    /// Defaults before any config override: crypto 120 min / 10% / RSI 80-20;
    /// stocks and PSI-20 30 min / 5% / RSI 70-30; passwordless baseline on; 24 h.
    pub fn defaults(kind: AssetKind) -> Self {
        match kind {
            AssetKind::Crypto => Self {
                cooldown_minutes: 120,
                change_threshold_pct: 10.0,
                rsi_high: 80.0,
                rsi_low: 20.0,
                first_cycle_baseline: true,
                baseline_max_age_hours: 24,
                price_above: None,
                price_below: None,
            },
            AssetKind::UsStock | AssetKind::Psi20 => Self {
                cooldown_minutes: 30,
                change_threshold_pct: 5.0,
                rsi_high: 70.0,
                rsi_low: 30.0,
                first_cycle_baseline: true,
                baseline_max_age_hours: 24,
                price_above: None,
                price_below: None,
            },
        }
    }

    /// Cooldown in seconds.
    pub const fn cooldown_seconds(&self) -> i64 {
        self.cooldown_minutes as i64 * 60
    }

    /// Baseline maximum age in seconds.
    pub const fn baseline_max_age_seconds(&self) -> i64 {
        self.baseline_max_age_hours as i64 * 3_600
    }
}

/// Precedence: kind default < shared `[alerts]` < `[alerts.crypto]`/`[alerts.stock]`
/// < per-asset price thresholds.
pub fn resolve_alert_settings(
    alerts: &Alerts,
    asset_key: &str,
    kind: AssetKind,
) -> ResolvedAlertSettings {
    let mut out = ResolvedAlertSettings::defaults(kind);
    let kind_overrides = match kind {
        AssetKind::Crypto => &alerts.crypto,
        AssetKind::UsStock | AssetKind::Psi20 => &alerts.stock,
    };
    out.cooldown_minutes = alerts.cooldown_minutes.unwrap_or(out.cooldown_minutes);
    out.change_threshold_pct = alerts
        .change_threshold_pct
        .unwrap_or(out.change_threshold_pct);
    out.rsi_high = alerts.rsi_high.unwrap_or(out.rsi_high);
    out.rsi_low = alerts.rsi_low.unwrap_or(out.rsi_low);
    out.first_cycle_baseline = alerts
        .first_cycle_baseline
        .unwrap_or(out.first_cycle_baseline);
    out.baseline_max_age_hours = alerts
        .baseline_max_age_hours
        .unwrap_or(out.baseline_max_age_hours);
    if let Some(v) = kind_overrides.cooldown_minutes {
        out.cooldown_minutes = v;
    }
    if let Some(v) = kind_overrides.change_threshold_pct {
        out.change_threshold_pct = v;
    }
    if let Some(v) = kind_overrides.rsi_high {
        out.rsi_high = v;
    }
    if let Some(v) = kind_overrides.rsi_low {
        out.rsi_low = v;
    }
    if let Some(v) = kind_overrides.first_cycle_baseline {
        out.first_cycle_baseline = v;
    }
    if let Some(v) = kind_overrides.baseline_max_age_hours {
        out.baseline_max_age_hours = v;
    }
    let key = normalize_key(asset_key);
    if let Some(asset) = alerts
        .asset
        .iter()
        .find(|asset| normalize_key(&asset.key) == key)
    {
        out.price_above = asset.price_above;
        out.price_below = asset.price_below;
    }
    out
}

/// Resolved settings for every asset in a config, keyed by uppercase key.
pub fn resolve_all(config: &Config) -> std::collections::BTreeMap<String, ResolvedAlertSettings> {
    config
        .watchlist()
        .into_iter()
        .map(|asset| {
            let settings = resolve_alert_settings(&config.alerts, &asset.key, asset.kind);
            (asset.key, settings)
        })
        .collect()
}

/// Stored state of one rule for one asset.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct RuleState {
    /// True while the rule condition holds after the last evaluation.
    pub active: bool,
    /// Time of the last firing, from any previous cycle.
    pub last_fired_at: Option<i64>,
}

/// One fired alert with structured fields and an English fallback message.
#[derive(Clone, Debug, PartialEq)]
pub struct AlertEvent {
    /// Uppercase asset key at firing time.
    pub asset: String,
    /// Fired rule.
    pub rule: AlertRule,
    /// Observed value (price, 24h percentage or RSI), when known.
    pub value: Option<f64>,
    /// Rule threshold at firing time.
    pub threshold: f64,
    /// Firing time (Unix seconds).
    pub fired_at: i64,
    /// English fallback sentence stored with the history row.
    pub message: String,
}

/// Result of evaluating one rule in one cycle.
#[derive(Clone, Debug, PartialEq)]
pub struct RuleOutcome {
    /// Rule evaluated.
    pub rule: AlertRule,
    /// New state to store, or `None` when the data needed is missing.
    pub state: Option<RuleState>,
    /// Event when the rule fired.
    pub event: Option<AlertEvent>,
}

fn message(asset: &str, rule: AlertRule, value: f64, threshold: f64) -> String {
    match rule {
        AlertRule::PriceAbove => format!("{asset} price {value:.2} rose above {threshold:.2}"),
        AlertRule::PriceBelow => format!("{asset} price {value:.2} fell below {threshold:.2}"),
        AlertRule::PercentChangeAbs => {
            format!("{asset} 24h change {value:.2}% reached {threshold:.2}%")
        }
        AlertRule::RsiHigh => format!("{asset} RSI {value:.1} reached {threshold:.1}"),
        AlertRule::RsiLow => format!("{asset} RSI {value:.1} dropped to {threshold:.1}"),
    }
}

/// Evaluate all rules for one asset using fresh data.
///
/// `baseline` is true on the first cycle (when the setting is on) and when the
/// last snapshot is older than the maximum age: the state is recorded and no
/// rule fires. Missing change or RSI data leaves that rule untouched.
#[allow(clippy::too_many_arguments)]
pub fn evaluate(
    asset: &str,
    price: f64,
    change_percent_24h: Option<f64>,
    rsi: Option<f64>,
    settings: &ResolvedAlertSettings,
    now: i64,
    baseline: bool,
    prior: &[(AlertRule, RuleState)],
) -> Vec<RuleOutcome> {
    let prior_state = |rule: AlertRule| -> RuleState {
        prior
            .iter()
            .find(|(r, _)| *r == rule)
            .map(|(_, state)| *state)
            .unwrap_or_default()
    };
    let mut out = Vec::with_capacity(AlertRule::ALL.len());
    for rule in AlertRule::ALL {
        let observed: Option<(f64, f64, bool)> = match rule {
            AlertRule::PriceAbove => settings
                .price_above
                .map(|threshold| (price, threshold, price > threshold)),
            AlertRule::PriceBelow => settings
                .price_below
                .map(|threshold| (price, threshold, price < threshold)),
            AlertRule::PercentChangeAbs => change_percent_24h.map(|change| {
                (
                    change,
                    settings.change_threshold_pct,
                    change.abs() >= settings.change_threshold_pct,
                )
            }),
            AlertRule::RsiHigh => {
                rsi.map(|value| (value, settings.rsi_high, value >= settings.rsi_high))
            }
            AlertRule::RsiLow => {
                rsi.map(|value| (value, settings.rsi_low, value <= settings.rsi_low))
            }
        };
        let Some((value, threshold, active_now)) = observed else {
            out.push(RuleOutcome {
                rule,
                state: None,
                event: None,
            });
            continue;
        };
        let previous = prior_state(rule);
        if baseline {
            out.push(RuleOutcome {
                rule,
                state: Some(RuleState {
                    active: active_now,
                    last_fired_at: previous.last_fired_at,
                }),
                event: None,
            });
            continue;
        }
        if !active_now {
            out.push(RuleOutcome {
                rule,
                state: Some(RuleState {
                    active: false,
                    last_fired_at: previous.last_fired_at,
                }),
                event: None,
            });
            continue;
        }
        let cooldown_ok = previous
            .last_fired_at
            .is_none_or(|last| now.saturating_sub(last) >= settings.cooldown_seconds());
        if !previous.active && cooldown_ok {
            out.push(RuleOutcome {
                rule,
                state: Some(RuleState {
                    active: true,
                    last_fired_at: Some(now),
                }),
                event: Some(AlertEvent {
                    asset: asset.to_owned(),
                    rule,
                    value: Some(value),
                    threshold,
                    fired_at: now,
                    message: message(asset, rule, value, threshold),
                }),
            });
        } else {
            out.push(RuleOutcome {
                rule,
                state: Some(RuleState {
                    active: true,
                    last_fired_at: previous.last_fired_at,
                }),
                event: None,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AssetAlert;

    fn crypto_settings() -> ResolvedAlertSettings {
        ResolvedAlertSettings::defaults(AssetKind::Crypto)
    }

    #[test]
    fn kind_defaults_match_plan() {
        let crypto = ResolvedAlertSettings::defaults(AssetKind::Crypto);
        assert_eq!(crypto.cooldown_minutes, 120);
        assert_eq!(crypto.change_threshold_pct, 10.0);
        assert_eq!((crypto.rsi_high, crypto.rsi_low), (80.0, 20.0));
        assert!(crypto.first_cycle_baseline);
        assert_eq!(crypto.baseline_max_age_hours, 24);
        for kind in [AssetKind::UsStock, AssetKind::Psi20] {
            let stock = ResolvedAlertSettings::defaults(kind);
            assert_eq!(stock.cooldown_minutes, 30);
            assert_eq!(stock.change_threshold_pct, 5.0);
            assert_eq!((stock.rsi_high, stock.rsi_low), (70.0, 30.0));
        }
    }

    #[test]
    fn resolution_precedence_shared_kind_asset() {
        let mut config = Config::default();
        let resolved = resolve_alert_settings(&config.alerts, "BTC", AssetKind::Crypto);
        assert_eq!(resolved.cooldown_minutes, 120);
        let resolved = resolve_alert_settings(&config.alerts, "AAPL", AssetKind::UsStock);
        assert_eq!(resolved.cooldown_minutes, 30);
        assert_eq!(resolved.change_threshold_pct, 5.0);
        let resolved = resolve_alert_settings(&config.alerts, "CTT.LS", AssetKind::Psi20);
        assert_eq!((resolved.rsi_high, resolved.rsi_low), (70.0, 30.0));

        config.alerts.cooldown_minutes = Some(45);
        config.alerts.rsi_high = Some(85.0);
        config.alerts.stock.cooldown_minutes = Some(15);
        config.alerts.crypto.change_threshold_pct = Some(7.5);
        config.alerts.asset.push(AssetAlert {
            key: "btc".to_owned(),
            price_above: Some(120_000.0),
            price_below: Some(40_000.0),
        });
        let crypto = resolve_alert_settings(&config.alerts, "BTC", AssetKind::Crypto);
        assert_eq!(crypto.cooldown_minutes, 45, "shared beats kind default");
        assert_eq!(crypto.rsi_high, 85.0);
        assert_eq!(crypto.change_threshold_pct, 7.5, "kind beats shared");
        assert_eq!(crypto.price_above, Some(120_000.0));
        assert_eq!(crypto.price_below, Some(40_000.0));
        let stock = resolve_alert_settings(&config.alerts, "AAPL", AssetKind::UsStock);
        assert_eq!(stock.cooldown_minutes, 15, "kind beats shared");
        assert_eq!(stock.rsi_high, 85.0);
        assert_eq!(stock.price_above, None);

        let all = resolve_all(&config);
        assert_eq!(all.len(), 19);
        assert_eq!(all["BTC"].change_threshold_pct, 7.5);
        assert_eq!(all["AAPL"].cooldown_minutes, 15);
    }

    #[test]
    fn omitted_stock_overrides_keep_stock_defaults_not_crypto() {
        // A config with only [alerts] set still gives stocks 30/5/70-30.
        let mut config = Config::default();
        let stock = resolve_alert_settings(&config.alerts, "NVDA", AssetKind::UsStock);
        assert_eq!(stock.cooldown_minutes, 30);
        assert_eq!(stock.change_threshold_pct, 5.0);
        assert_eq!((stock.rsi_high, stock.rsi_low), (70.0, 30.0));
        let crypto = resolve_alert_settings(&config.alerts, "ETH", AssetKind::Crypto);
        assert_eq!(crypto.cooldown_minutes, 120);
        // An explicit kind value wins.
        config.alerts.stock.cooldown_minutes = Some(120);
        let stock = resolve_alert_settings(&config.alerts, "NVDA", AssetKind::UsStock);
        assert_eq!(stock.cooldown_minutes, 120);
        assert_eq!(stock.change_threshold_pct, 5.0);
    }

    #[test]
    fn price_rules_use_strict_comparisons() {
        let mut settings = crypto_settings();
        settings.price_above = Some(100.0);
        settings.price_below = Some(90.0);
        let at = evaluate("BTC", 100.0, None, None, &settings, 1_000, true, &[]);
        let above = at.iter().find(|o| o.rule == AlertRule::PriceAbove).unwrap();
        assert!(!above.state.unwrap().active, "equal is not above");
        // Baseline records, never fires.
        assert!(at.iter().all(|o| o.event.is_none()));

        let below = evaluate("BTC", 90.0, None, None, &settings, 1_000, true, &[])
            .into_iter()
            .find(|o| o.rule == AlertRule::PriceBelow)
            .unwrap();
        assert!(!below.state.unwrap().active, "equal is not below");
    }

    #[test]
    fn baseline_records_state_and_edge_trigger_fires() {
        let mut settings = crypto_settings();
        settings.price_above = Some(100.0);
        let first = evaluate("BTC", 101.0, None, None, &settings, 1_000, true, &[]);
        let above = first
            .iter()
            .find(|o| o.rule == AlertRule::PriceAbove)
            .unwrap();
        assert_eq!(
            above.state,
            Some(RuleState {
                active: true,
                last_fired_at: None
            })
        );
        assert!(above.event.is_none());

        let prior = vec![(AlertRule::PriceAbove, above.state.unwrap())];
        // Still active: no second firing.
        let again = evaluate("BTC", 102.0, None, None, &settings, 2_000, false, &prior);
        let above = again
            .iter()
            .find(|o| o.rule == AlertRule::PriceAbove)
            .unwrap();
        assert!(above.event.is_none());
        assert_eq!(above.state.unwrap().last_fired_at, None);

        // Drops inactive, then rises again: fires once.
        let down = evaluate("BTC", 99.0, None, None, &settings, 3_000, false, &prior);
        let down_state = down
            .iter()
            .find(|o| o.rule == AlertRule::PriceAbove)
            .unwrap()
            .state
            .unwrap();
        assert!(!down_state.active);
        let prior = vec![(AlertRule::PriceAbove, down_state)];
        let up = evaluate("BTC", 101.0, None, None, &settings, 4_000, false, &prior);
        let event = up
            .iter()
            .find(|o| o.rule == AlertRule::PriceAbove)
            .unwrap()
            .event
            .clone()
            .expect("fires");
        assert_eq!(event.rule, AlertRule::PriceAbove);
        assert_eq!(event.value, Some(101.0));
        assert_eq!(event.threshold, 100.0);
        assert_eq!(event.fired_at, 4_000);
        assert_eq!(event.message, "BTC price 101.00 rose above 100.00");
    }

    #[test]
    fn cooldown_uses_last_fired_time_not_quote_time() {
        let mut settings = crypto_settings();
        settings.price_above = Some(100.0);
        settings.cooldown_minutes = 30;
        let prior = vec![(
            AlertRule::PriceAbove,
            RuleState {
                active: false,
                last_fired_at: Some(1_000),
            },
        )];
        // 29 minutes later: inside cooldown, no fire, state becomes active.
        let cooling = evaluate(
            "BTC",
            101.0,
            None,
            None,
            &settings,
            1_000 + 29 * 60,
            false,
            &prior,
        );
        let outcome = cooling
            .iter()
            .find(|o| o.rule == AlertRule::PriceAbove)
            .unwrap();
        assert!(outcome.event.is_none());
        assert_eq!(
            outcome.state,
            Some(RuleState {
                active: true,
                last_fired_at: Some(1_000)
            })
        );
        // 30 minutes later: cooldown over, fires.
        let ready = evaluate(
            "BTC",
            101.0,
            None,
            None,
            &settings,
            1_000 + 30 * 60,
            false,
            &prior,
        );
        let outcome = ready
            .iter()
            .find(|o| o.rule == AlertRule::PriceAbove)
            .unwrap();
        assert!(outcome.event.is_some());
        assert_eq!(outcome.state.unwrap().last_fired_at, Some(1_000 + 30 * 60));
    }

    #[test]
    fn change_and_rsi_rules_and_missing_data() {
        let settings = crypto_settings();
        // Equal to the threshold counts as reached.
        let at = evaluate(
            "BTC",
            100.0,
            Some(-10.0),
            Some(80.0),
            &settings,
            1_000,
            false,
            &[],
        );
        let change = at
            .iter()
            .find(|o| o.rule == AlertRule::PercentChangeAbs)
            .unwrap();
        assert_eq!(
            change.event.as_ref().map(|e| e.rule),
            Some(AlertRule::PercentChangeAbs)
        );
        let rsi_high = at.iter().find(|o| o.rule == AlertRule::RsiHigh).unwrap();
        assert!(rsi_high.event.is_some());
        let rsi_low = at.iter().find(|o| o.rule == AlertRule::RsiLow).unwrap();
        assert!(rsi_low.event.is_none());
        assert!(!rsi_low.state.unwrap().active);

        let low = evaluate(
            "ETH",
            100.0,
            Some(5.0),
            Some(20.0),
            &settings,
            1_000,
            false,
            &[],
        );
        assert!(
            low.iter()
                .find(|o| o.rule == AlertRule::RsiLow)
                .unwrap()
                .event
                .is_some()
        );
        assert!(
            low.iter()
                .find(|o| o.rule == AlertRule::PercentChangeAbs)
                .unwrap()
                .event
                .is_none()
        );

        // Missing change or RSI leaves the rule untouched.
        let missing = evaluate("BTC", 100.0, None, None, &settings, 1_000, false, &[]);
        for rule in [
            AlertRule::PercentChangeAbs,
            AlertRule::RsiHigh,
            AlertRule::RsiLow,
        ] {
            let outcome = missing.iter().find(|o| o.rule == rule).unwrap();
            assert_eq!(outcome.state, None);
            assert!(outcome.event.is_none());
        }
    }

    #[test]
    fn baseline_flag_off_fires_on_first_cycle() {
        let mut settings = crypto_settings();
        settings.price_above = Some(100.0);
        let out = evaluate("BTC", 150.0, None, None, &settings, 500, false, &[]);
        let event = out
            .iter()
            .find(|o| o.rule == AlertRule::PriceAbove)
            .unwrap()
            .event
            .as_ref()
            .expect("fires without baseline");
        assert_eq!(event.asset, "BTC");
    }

    #[test]
    fn rule_keys_roundtrip_and_config_validation_new_bounds() {
        for rule in AlertRule::ALL {
            assert_eq!(AlertRule::from_key(rule.as_str()), Some(rule));
        }
        assert_eq!(AlertRule::from_key("nope"), None);
        let mut config = Config::default();
        config.alerts.cooldown_minutes = Some(0);
        config.alerts.baseline_max_age_hours = Some(0);
        config.alerts.stock.cooldown_minutes = Some(0);
        config.alerts.crypto.baseline_max_age_hours = Some(0);
        let fields: Vec<String> = config.validate().into_iter().map(|i| i.field).collect();
        for field in [
            "alerts.cooldown_minutes",
            "alerts.baseline_max_age_hours",
            "alerts.stock",
            "alerts.crypto",
        ] {
            assert!(
                fields.iter().any(|f| f == field),
                "missing {field}: {fields:?}"
            );
        }
    }
}
