//! Vigil domain types and pure helpers. No network, files, clock or threads.

pub mod alerts;
pub mod analysis;
pub mod backtest;
pub mod bars;
pub mod config;
pub mod market;
pub mod risk;

use serde::{Deserialize, Serialize};

pub use analysis::{
    AtrResult, Bollinger, Candle, CompositeSignal, FactorKey, FactorState, IndicatorSet,
    MacdResult, SignalFactor, SignalLabel,
};
pub use bars::resample_complete_15m_to_1h;
pub use config::{Config, ValidationIssue};
pub use market::{Market, MarketState, SessionInfo};
pub use risk::RiskContext;

/// Application identifier used for folders, settings and the window.
pub const APP_ID: &str = "vigil";

/// Display name shown in the window title and About screen.
pub const APP_NAME: &str = "Vigil";

/// Which market section an asset belongs to.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum AssetKind {
    /// Cryptocurrency, quoted in USD through CoinGecko.
    Crypto,
    /// US stock, quoted through Yahoo Finance.
    UsStock,
    /// PSI-20 stock (Euronext Lisbon), quoted through Yahoo Finance in EUR.
    Psi20,
}

impl AssetKind {
    /// Provider metadata source for this kind.
    pub const fn source(self) -> &'static str {
        match self {
            Self::Crypto => "coingecko",
            Self::UsStock | Self::Psi20 => "yahoo",
        }
    }
}

/// One asset in the configured watchlist.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Asset {
    /// Uppercase key used in SQLite, UI and alerts (for example `BTC`).
    pub key: String,
    /// Ticker shown in the UI.
    pub symbol: String,
    /// Human-readable name.
    pub name: String,
    /// Market section.
    pub kind: AssetKind,
    /// Provider-side identifier (CoinGecko coin id); the ticker for stocks.
    pub provider_id: String,
}

/// A latest quote for one asset, as stored in SQLite and shown in the dashboard.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct Quote {
    /// Uppercase asset key.
    pub asset: String,
    /// Provider name (`coingecko`, `yahoo`).
    pub source: String,
    /// Ticker.
    pub symbol: String,
    /// Display name.
    pub name: String,
    /// ISO currency code reported by the provider.
    pub currency: String,
    /// Latest price.
    pub price: f64,
    /// Change in currency over 24 hours, when known.
    pub change_24h: Option<f64>,
    /// Change in percent over 24 hours, when known.
    pub change_percent_24h: Option<f64>,
    /// Provider quote timestamp (Unix seconds).
    pub quote_ts: i64,
    /// Known delay in minutes; `Some(0)` for CoinGecko.
    pub delay_minutes: Option<i64>,
    /// Volume over 24 hours, when known.
    pub volume: Option<f64>,
    /// Day high, when known.
    pub day_high: Option<f64>,
    /// Day low, when known.
    pub day_low: Option<f64>,
    /// Sparkline display points; never used by indicators, alerts or the backtest.
    #[serde(default)]
    pub sparkline: Vec<f64>,
}

/// Bar interval in seconds: 15 minutes (stock seed and detail).
pub const INTERVAL_15M: i64 = 900;
/// Bar interval in seconds: 1 hour (live signal, alerts and backtest).
pub const INTERVAL_1H: i64 = 3_600;
/// Bar interval in seconds: 1 day (long charts).
pub const INTERVAL_1D: i64 = 86_400;

/// One price bar stored in SQLite and used by charts, indicators and the backtest.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Bar {
    /// Uppercase asset key.
    pub asset: String,
    /// Bar length in seconds (900, 3600 or 86400).
    pub interval_seconds: i64,
    /// Bar open time (Unix seconds, UTC).
    pub ts: i64,
    /// Open price, split-adjusted for stock bars; `None` for close-only crypto/snapshot bars.
    pub open: Option<f64>,
    /// High price, split-adjusted for stock bars; `None` for close-only crypto/snapshot bars.
    pub high: Option<f64>,
    /// Low price, split-adjusted for stock bars; `None` for close-only crypto/snapshot bars.
    pub low: Option<f64>,
    /// Raw traded close.
    pub close: f64,
    /// Split-adjusted close (equal to `close` for crypto).
    pub adj_close: f64,
    /// Volume when reported.
    pub volume: Option<f64>,
    /// ISO currency code reported by the provider.
    pub currency: String,
    /// Provider source (`coingecko`, `yahoo`, ...).
    pub source: String,
}

/// Freshness of the data shown in the UI.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum DataStatus {
    /// Nothing loaded yet.
    #[default]
    Idle,
    /// A refresh is running.
    Refreshing,
    /// Live quotes arrived during this session.
    Live,
    /// Only cached quotes are available, or the last refresh failed.
    Stale,
    /// No cached or live quotes are available.
    Offline,
}

impl DataStatus {
    /// English source string for the catalog (PT-PT is translated in `locales/pt-pt/vigil.tsv`).
    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Idle => "No data",
            Self::Refreshing => "Refreshing…",
            Self::Live => "Live",
            Self::Stale => "Cached",
            Self::Offline => "Offline",
        }
    }
}

/// Uppercase key for an asset symbol.
pub fn normalize_key(symbol: &str) -> String {
    symbol.trim().to_ascii_uppercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_uppercase_and_trimmed() {
        assert_eq!(normalize_key(" btc "), "BTC");
        assert_eq!(AssetKind::Crypto.source(), "coingecko");
        assert_eq!(AssetKind::UsStock.source(), "yahoo");
    }
}
