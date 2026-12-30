//! `config.toml` model and semantic validation. Pure: no files or clock.

use serde::{Deserialize, Serialize};

use crate::{Asset, AssetKind, normalize_key};

/// Root configuration stored in one `config.toml`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    /// General preferences.
    pub general: General,
    /// Crypto watchlist (CoinGecko ids).
    pub crypto: Vec<CryptoItem>,
    /// US stocks.
    pub stock: Vec<StockItem>,
    /// PSI-20 stocks.
    pub psi20: Vec<StockItem>,
    /// Alert defaults and per-asset price thresholds.
    pub alerts: Alerts,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            general: General::default(),
            crypto: vec![
                CryptoItem::new("bitcoin", "BTC", "Bitcoin"),
                CryptoItem::new("ethereum", "ETH", "Ethereum"),
                CryptoItem::new("solana", "SOL", "Solana"),
                CryptoItem::new("zcash", "ZEC", "Zcash"),
            ],
            stock: vec![
                StockItem::new("AMD", "AMD", "AMD"),
                StockItem::new("ANT", "ANT", "Antalpha"),
                StockItem::new("NVDA", "NVDA", "NVIDIA"),
                StockItem::new("TSLA", "TSLA", "Tesla"),
                StockItem::new("META", "META", "Meta"),
                StockItem::new("SPCX", "SPCX", "SpaceX"),
                StockItem::new("AAPL", "AAPL", "Apple"),
                StockItem::new("IBM", "IBM", "IBM"),
                StockItem::new("GOOGL", "GOOGL", "Alphabet"),
                StockItem::new("SNDK", "SNDK", "Sandisk"),
            ],
            psi20: vec![
                StockItem::new("CTT.LS", "CTT", "CTT"),
                StockItem::new("GALP.LS", "GALP", "Galp"),
                StockItem::new("PHR.LS", "PHR", "Pharol"),
                StockItem::new("RENE.LS", "RENE", "REN"),
                StockItem::new("EDP.LS", "EDP", "EDP"),
            ],
            alerts: Alerts::default(),
        }
    }
}

impl Config {
    /// Flattened watchlist in section order.
    pub fn watchlist(&self) -> Vec<Asset> {
        let mut out = Vec::new();
        for c in &self.crypto {
            out.push(Asset {
                key: normalize_key(&c.symbol),
                symbol: c.symbol.clone(),
                name: c.name.clone(),
                kind: AssetKind::Crypto,
                provider_id: c.id.clone(),
            });
        }
        for s in &self.stock {
            out.push(Asset {
                key: normalize_key(&s.key),
                symbol: s.symbol.clone(),
                name: s.name.clone(),
                kind: AssetKind::UsStock,
                provider_id: s.symbol.clone(),
            });
        }
        for s in &self.psi20 {
            out.push(Asset {
                key: normalize_key(&s.key),
                symbol: s.symbol.clone(),
                name: s.name.clone(),
                kind: AssetKind::Psi20,
                provider_id: lisbon_provider_id(s),
            });
        }
        out
    }

    /// Validate semantics that TOML parsing cannot check. An empty list means valid.
    pub fn validate(&self) -> Vec<ValidationIssue> {
        let mut issues = Vec::new();
        if !(60..=600).contains(&self.general.refresh_seconds) {
            issues.push(issue(
                "general.refresh_seconds",
                "refresh interval must be between 60 and 600 seconds",
            ));
        }
        if !matches!(self.general.language.as_str(), "auto" | "en" | "pt-pt") {
            issues.push(issue(
                "general.language",
                "language must be auto, en or pt-pt",
            ));
        }
        if self.crypto.is_empty() && self.stock.is_empty() && self.psi20.is_empty() {
            issues.push(issue("watchlist", "watchlist must not be empty"));
        }
        let mut seen = std::collections::BTreeSet::new();
        let mut keys = std::collections::BTreeSet::new();
        for c in &self.crypto {
            check_symbol(&mut issues, &format!("crypto[{}].symbol", c.id), &c.symbol);
            check_name(&mut issues, &format!("crypto[{}].name", c.id), &c.name);
            check_provider_id(&mut issues, &format!("crypto[{}].id", c.id), &c.id);
            let key = normalize_key(&c.symbol);
            if !seen.insert(key.clone()) {
                issues.push(issue(&format!("crypto[{key}]"), "duplicate asset key"));
            }
            keys.insert(key);
        }
        for (section, list) in [("stock", &self.stock), ("psi20", &self.psi20)] {
            for s in list {
                check_symbol(&mut issues, &format!("{section}[{}].key", s.key), &s.key);
                check_symbol(
                    &mut issues,
                    &format!("{section}[{}].symbol", s.key),
                    &s.symbol,
                );
                check_name(&mut issues, &format!("{section}[{}].name", s.key), &s.name);
                let key = normalize_key(&s.key);
                if !seen.insert(key.clone()) {
                    issues.push(issue(
                        &format!("{section}[{}]", s.key),
                        "duplicate asset key",
                    ));
                }
                keys.insert(key);
            }
        }
        for a in &self.alerts.asset {
            let key = normalize_key(&a.key);
            if !keys.contains(&key) {
                issues.push(issue(
                    &format!("alerts.asset[{}]", a.key),
                    "alert asset is not in the watchlist",
                ));
            }
            if let (Some(above), Some(below)) = (a.price_above, a.price_below)
                && above <= below
            {
                issues.push(issue(
                    &format!("alerts.asset[{}]", a.key),
                    "price_above must be greater than price_below",
                ));
            }
            for value in [a.price_above, a.price_below].into_iter().flatten() {
                if !value.is_finite() {
                    issues.push(issue(
                        &format!("alerts.asset[{}]", a.key),
                        "price thresholds must be finite",
                    ));
                }
            }
        }
        for (name, list) in [
            ("alerts.crypto", &self.alerts.crypto),
            ("alerts.stock", &self.alerts.stock),
        ] {
            if let (Some(high), Some(low)) = (list.rsi_high, list.rsi_low)
                && high <= low
            {
                issues.push(issue(name, "rsi_high must be greater than rsi_low"));
            }
            if let Some(v) = list.change_threshold_pct
                && (!v.is_finite() || v <= 0.0)
            {
                issues.push(issue(
                    name,
                    "change_threshold_pct must be a positive finite number",
                ));
            }
            for value in [list.rsi_high, list.rsi_low].into_iter().flatten() {
                if !(0.0..=100.0).contains(&value) {
                    issues.push(issue(name, "RSI thresholds must be between 0 and 100"));
                }
            }
            if list.cooldown_minutes == Some(0) {
                issues.push(issue(name, "cooldown_minutes must be at least 1"));
            }
            if list.baseline_max_age_hours == Some(0) {
                issues.push(issue(name, "baseline_max_age_hours must be at least 1"));
            }
        }
        if self.alerts.cooldown_minutes == Some(0) {
            issues.push(issue(
                "alerts.cooldown_minutes",
                "cooldown_minutes must be at least 1",
            ));
        }
        if self.alerts.baseline_max_age_hours == Some(0) {
            issues.push(issue(
                "alerts.baseline_max_age_hours",
                "baseline_max_age_hours must be at least 1",
            ));
        }
        if let Some(v) = self.alerts.change_threshold_pct
            && (!v.is_finite() || v <= 0.0)
        {
            issues.push(issue(
                "alerts.change_threshold_pct",
                "change_threshold_pct must be a positive finite number",
            ));
        }
        if let (Some(high), Some(low)) = (self.alerts.rsi_high, self.alerts.rsi_low)
            && high <= low
        {
            issues.push(issue("alerts", "rsi_high must be greater than rsi_low"));
        }
        for value in [self.alerts.rsi_high, self.alerts.rsi_low]
            .into_iter()
            .flatten()
        {
            if !(0.0..=100.0).contains(&value) {
                issues.push(issue("alerts", "RSI thresholds must be between 0 and 100"));
            }
        }
        // Shared and kind overrides can combine into an invalid pair even when
        // each layer looks valid alone; check the effective pair per kind.
        for (name, list, default_high, default_low) in [
            ("alerts.crypto", &self.alerts.crypto, 80.0, 20.0),
            ("alerts.stock", &self.alerts.stock, 70.0, 30.0),
        ] {
            let high = list
                .rsi_high
                .or(self.alerts.rsi_high)
                .unwrap_or(default_high);
            let low = list.rsi_low.or(self.alerts.rsi_low).unwrap_or(default_low);
            if high <= low {
                issues.push(issue(name, "rsi_high must be greater than rsi_low"));
            }
        }
        issues
    }
}

/// Yahoo ticker for a PSI-20 stock: always the Euronext Lisbon symbol with `.LS`.
///
/// Older configs stored the Yahoo ticker in `key` and the short display ticker in
/// `symbol`; accept both layouts and fall back to adding the suffix.
fn lisbon_provider_id(item: &StockItem) -> String {
    for ticker in [&item.symbol, &item.key] {
        if ticker.to_ascii_uppercase().ends_with(".LS") {
            return ticker.clone();
        }
    }
    format!("{}.LS", item.symbol)
}

fn issue(field: &str, message: &str) -> ValidationIssue {
    ValidationIssue {
        field: field.to_owned(),
        message: message.to_owned(),
    }
}

fn check_symbol(issues: &mut Vec<ValidationIssue>, field: &str, symbol: &str) {
    let ok = !symbol.is_empty()
        && symbol.len() <= 10
        && symbol
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
    if !ok {
        issues.push(issue(
            field,
            "ticker must be 1-10 characters: letters, digits, dot or dash",
        ));
    }
}

/// CoinGecko ids go into the request path and query, so keep them to the slugs the API uses.
fn check_provider_id(issues: &mut Vec<ValidationIssue>, field: &str, id: &str) {
    let ok = !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !ok {
        issues.push(issue(
            field,
            "provider id must be 1-64 characters: lowercase letters, digits or dash",
        ));
    }
}

fn check_name(issues: &mut Vec<ValidationIssue>, field: &str, name: &str) {
    if name.trim().is_empty() || name.chars().count() > 30 {
        issues.push(issue(field, "name must be 1-30 characters"));
    }
}

/// An invalid configuration field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidationIssue {
    /// Field path shown to the user.
    pub field: String,
    /// Human-readable explanation (English diagnostic; UI localizes the heading).
    pub message: String,
}

/// General preferences.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct General {
    /// `auto`, `en` or `pt-pt`.
    pub language: String,
    /// System notifications (off by default; wired in Phase 6).
    pub notifications: bool,
    /// Refresh interval in seconds, 60-600.
    pub refresh_seconds: u64,
}

impl Default for General {
    fn default() -> Self {
        Self {
            language: "auto".to_owned(),
            notifications: false,
            refresh_seconds: 60,
        }
    }
}

/// One crypto watchlist entry.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct CryptoItem {
    /// CoinGecko coin id (`bitcoin`).
    pub id: String,
    /// Ticker (`BTC`).
    pub symbol: String,
    /// Display name.
    pub name: String,
}

impl CryptoItem {
    fn new(id: &str, symbol: &str, name: &str) -> Self {
        Self {
            id: id.to_owned(),
            symbol: symbol.to_owned(),
            name: name.to_owned(),
        }
    }
}

impl Default for CryptoItem {
    fn default() -> Self {
        Self::new("", "", "")
    }
}

/// One stock watchlist entry (US or PSI-20).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct StockItem {
    /// Uppercase asset key.
    pub key: String,
    /// Provider ticker (`NVDA`, `EDP.LS`).
    pub symbol: String,
    /// Display name.
    pub name: String,
}

impl StockItem {
    fn new(key: &str, symbol: &str, name: &str) -> Self {
        Self {
            key: key.to_owned(),
            symbol: symbol.to_owned(),
            name: name.to_owned(),
        }
    }
}

impl Default for StockItem {
    fn default() -> Self {
        Self::new("", "", "")
    }
}

/// Alert defaults and overrides (rules are evaluated from Phase 6).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct Alerts {
    /// Shared overrides applied to both kinds.
    pub cooldown_minutes: Option<u32>,
    /// Shared 24h percentage threshold.
    pub change_threshold_pct: Option<f64>,
    /// Shared RSI upper threshold.
    pub rsi_high: Option<f64>,
    /// Shared RSI lower threshold.
    pub rsi_low: Option<f64>,
    /// Shared first-cycle baseline switch.
    pub first_cycle_baseline: Option<bool>,
    /// Shared baseline maximum age in hours.
    pub baseline_max_age_hours: Option<u32>,
    /// Crypto defaults and overrides.
    pub crypto: AlertKind,
    /// Stock and PSI-20 defaults and overrides.
    pub stock: AlertKind,
    /// Per-asset price thresholds.
    pub asset: Vec<AssetAlert>,
}

/// Alert defaults for one asset kind.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AlertKind {
    /// Cooldown between firings for the same asset and rule.
    pub cooldown_minutes: Option<u32>,
    /// 24h percentage change threshold.
    pub change_threshold_pct: Option<f64>,
    /// RSI upper threshold.
    pub rsi_high: Option<f64>,
    /// RSI lower threshold.
    pub rsi_low: Option<f64>,
    /// Record state on the first cycle and fire nothing.
    pub first_cycle_baseline: Option<bool>,
    /// Maximum age of the baseline snapshot before it is reset.
    pub baseline_max_age_hours: Option<u32>,
}

/// Per-asset price alert thresholds.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct AssetAlert {
    /// Asset key.
    pub key: String,
    /// Fire when the price rises above this value.
    pub price_above: Option<f64>,
    /// Fire when the price falls below this value.
    pub price_below: Option<f64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_is_valid_and_has_expected_watchlist() {
        let config = Config::default();
        assert!(config.validate().is_empty());
        let watchlist = config.watchlist();
        assert_eq!(watchlist.len(), 19);
        assert_eq!(
            watchlist
                .iter()
                .filter(|a| a.kind == AssetKind::Crypto)
                .count(),
            4
        );
        assert_eq!(
            watchlist
                .iter()
                .filter(|a| a.kind == AssetKind::UsStock)
                .count(),
            10
        );
        assert_eq!(
            watchlist
                .iter()
                .filter(|a| a.kind == AssetKind::Psi20)
                .count(),
            5
        );
        assert_eq!(watchlist[0].key, "BTC");
        assert_eq!(watchlist[0].provider_id, "bitcoin");
    }

    #[test]
    fn psi20_watchlist_uses_yahoo_lisbon_tickers() {
        let watchlist = Config::default().watchlist();
        let psi20: Vec<_> = watchlist
            .iter()
            .filter(|a| a.kind == AssetKind::Psi20)
            .collect();
        assert_eq!(
            psi20
                .iter()
                .map(|a| a.provider_id.as_str())
                .collect::<Vec<_>>(),
            ["CTT.LS", "GALP.LS", "PHR.LS", "RENE.LS", "EDP.LS"]
        );
        assert_eq!(psi20[0].symbol, "CTT");

        let mut config = Config::default();
        config.psi20[0].key = "CTT".to_owned();
        config.psi20[0].symbol = "ctt.ls".to_owned();
        let watchlist = config.watchlist();
        let ct = watchlist
            .iter()
            .find(|a| a.key == "CTT")
            .expect("CTT in watchlist");
        assert_eq!(ct.provider_id, "ctt.ls");

        config.psi20[0].symbol = "CTT".to_owned();
        let watchlist = config.watchlist();
        let ct = watchlist
            .iter()
            .find(|a| a.key == "CTT")
            .expect("CTT in watchlist");
        assert_eq!(ct.provider_id, "CTT.LS");
    }

    #[test]
    fn validation_rejects_duplicates_bad_tags_and_range_errors() {
        let mut config = Config::default();
        config
            .crypto
            .push(CryptoItem::new("bitcoin", "btc", "Bitcoin again"));
        config.general.refresh_seconds = 30;
        config.stock[0].symbol = "TOO-LONG-SYMBOL".to_owned();
        config.alerts.crypto.rsi_high = Some(10.0);
        config.alerts.crypto.rsi_low = Some(20.0);
        config.alerts.asset.push(AssetAlert {
            key: "NOPE".to_owned(),
            price_above: Some(1.0),
            price_below: Some(2.0),
        });
        let issues = config.validate();
        let fields: Vec<&str> = issues.iter().map(|i| i.field.as_str()).collect();
        assert!(
            fields.iter().any(|f| f.contains("crypto[BTC]")),
            "{fields:?}"
        );
        assert!(fields.contains(&"general.refresh_seconds"), "{fields:?}");
        assert!(
            fields.iter().any(|f| f.contains("stock[AMD].symbol")),
            "{fields:?}"
        );
        assert!(fields.contains(&"alerts.crypto"), "{fields:?}");
        assert!(fields.contains(&"alerts.asset[NOPE]"), "{fields:?}");
    }

    #[test]
    fn crypto_provider_ids_must_be_coingecko_slugs() {
        let mut config = Config::default();
        config.crypto[0].id = "bitcoin&vs_currency=eur".to_owned();
        let fields: Vec<String> = config
            .validate()
            .into_iter()
            .map(|issue| issue.field)
            .collect();
        assert!(
            fields.contains(&"crypto[bitcoin&vs_currency=eur].id".to_owned()),
            "{fields:?}"
        );

        config.crypto[0].id = "bit-coin".to_owned();
        assert!(config.validate().is_empty());
    }

    #[test]
    fn merged_shared_and_kind_rsi_thresholds_must_be_valid() {
        let mut config = Config::default();
        config.alerts.rsi_high = Some(80.0);
        config.alerts.crypto.rsi_low = Some(90.0);
        let fields: Vec<String> = config.validate().into_iter().map(|i| i.field).collect();
        assert!(fields.iter().any(|f| f == "alerts.crypto"), "{fields:?}");
        // The stock kind keeps its own default pair and stays valid.
        assert!(!fields.iter().any(|f| f == "alerts.stock"), "{fields:?}");

        config.alerts.crypto.rsi_low = Some(20.0);
        config.alerts.stock.rsi_high = Some(25.0);
        let fields: Vec<String> = config.validate().into_iter().map(|i| i.field).collect();
        assert!(fields.iter().any(|f| f == "alerts.stock"), "{fields:?}");
    }

    #[test]
    fn empty_watchlist_is_rejected() {
        let mut config = Config::default();
        config.crypto.clear();
        config.stock.clear();
        config.psi20.clear();
        assert!(config.validate().iter().any(|i| i.field == "watchlist"));
    }
}
