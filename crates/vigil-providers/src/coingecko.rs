//! CoinGecko keyless crypto lane: one batched `/api/v3/coins/markets` call per cycle.

use std::collections::BTreeMap;
use std::time::Duration;

use serde::Deserialize;
use vigil_core::{Asset, AssetKind, Bar, INTERVAL_1H, Quote};

use crate::FetchError;

/// CoinGecko public API base URL.
const DEFAULT_BASE: &str = "https://api.coingecko.com/api/v3";

/// Result of one batched crypto refresh.
#[derive(Clone, Debug, Default)]
pub struct FetchOutcome {
    /// Quotes for configured assets that the provider returned.
    pub quotes: Vec<Quote>,
    /// Configured assets missing from the answer.
    pub missing: Vec<String>,
}

/// Blocking CoinGecko client built on `ureq` with rustls.
pub struct CoinGeckoClient {
    agent: ureq::Agent,
    api_key: Option<String>,
    base_url: String,
}

impl CoinGeckoClient {
    /// Create a client. `api_key` is optional (keyless lane by default).
    pub fn new(api_key: Option<String>) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(15))
            .user_agent(concat!("Vigil/", env!("CARGO_PKG_VERSION")))
            .build();
        Self {
            agent,
            api_key: api_key.filter(|k| !k.trim().is_empty()),
            base_url: DEFAULT_BASE.to_owned(),
        }
    }

    /// Build the batched markets URL for the configured crypto assets.
    pub fn markets_url(&self, assets: &[Asset]) -> String {
        let ids: Vec<&str> = assets
            .iter()
            .filter(|a| a.kind == AssetKind::Crypto)
            .map(|a| a.provider_id.as_str())
            .collect();
        format!(
            "{}/coins/markets?vs_currency=usd&ids={}&sparkline=true&price_change_percentage=24h",
            self.base_url,
            ids.join(",")
        )
    }

    /// Fetch all configured crypto quotes in one request.
    pub fn fetch(&self, assets: &[Asset]) -> Result<FetchOutcome, FetchError> {
        if !assets.iter().any(|a| a.kind == AssetKind::Crypto) {
            return Ok(FetchOutcome::default());
        }
        let body = self.get(&self.markets_url(assets))?;
        parse_markets(&body, assets)
    }

    /// Build the 7-day hourly history URL for one crypto asset.
    pub fn market_chart_url(&self, asset: &Asset) -> String {
        format!(
            "{}/coins/{}/market_chart?vs_currency=usd&days=7",
            self.base_url, asset.provider_id
        )
    }

    /// Fetch 7 days of hourly close-only bars for one crypto asset.
    pub fn fetch_market_chart(&self, asset: &Asset, now_ts: i64) -> Result<Vec<Bar>, FetchError> {
        if asset.kind != AssetKind::Crypto {
            return Ok(Vec::new());
        }
        let body = self.get(&self.market_chart_url(asset))?;
        parse_market_chart(&body, asset, now_ts)
    }

    fn get(&self, url: &str) -> Result<String, FetchError> {
        let mut request = self.agent.get(url).set("Accept", "application/json");
        if let Some(key) = &self.api_key {
            request = request.set("x-cg-demo-api-key", key);
        }
        let response = match request.call() {
            Ok(resp) => resp,
            Err(ureq::Error::Status(status, resp)) => {
                let retry_after = resp
                    .header("Retry-After")
                    .and_then(|v| v.trim().parse::<u64>().ok());
                let retry_after = if status == 429 {
                    retry_after.map(|v| v.clamp(1, 3600))
                } else {
                    None
                };
                return Err(FetchError {
                    status: Some(status),
                    retry_after_secs: retry_after,
                    message: format!("CoinGecko returned HTTP {status}"),
                });
            }
            Err(ureq::Error::Transport(err)) => {
                return Err(FetchError {
                    status: None,
                    retry_after_secs: None,
                    message: format!("CoinGecko request failed: {err}"),
                });
            }
        };
        response.into_string().map_err(|err| FetchError {
            status: None,
            retry_after_secs: None,
            message: format!("CoinGecko response read failed: {err}"),
        })
    }
}

#[derive(Debug, Deserialize)]
struct MarketCoin {
    id: String,
    current_price: Option<f64>,
    #[serde(default)]
    price_change_24h: Option<f64>,
    #[serde(default)]
    price_change_percentage_24h: Option<f64>,
    #[serde(default)]
    last_updated: Option<String>,
    #[serde(default)]
    total_volume: Option<f64>,
    #[serde(default)]
    high_24h: Option<f64>,
    #[serde(default)]
    low_24h: Option<f64>,
    #[serde(default)]
    sparkline_in_7d: Option<Sparkline>,
}

#[derive(Debug, Deserialize)]
struct Sparkline {
    #[serde(default)]
    price: Vec<f64>,
}

/// Parse one `/coins/markets` answer for the configured crypto assets.
pub fn parse_markets(body: &str, assets: &[Asset]) -> Result<FetchOutcome, FetchError> {
    let coins: Vec<MarketCoin> = serde_json::from_str(body).map_err(|err| FetchError {
        status: None,
        retry_after_secs: None,
        message: format!("CoinGecko JSON decode failed: {err}"),
    })?;
    let mut out = FetchOutcome::default();
    for asset in assets.iter().filter(|a| a.kind == AssetKind::Crypto) {
        match coins.iter().find(|c| c.id == asset.provider_id) {
            None => out.missing.push(asset.symbol.clone()),
            Some(coin) => {
                let Some(price) = coin.current_price.filter(|p| p.is_finite()) else {
                    out.missing.push(asset.symbol.clone());
                    continue;
                };
                let sparkline: Vec<f64> = coin
                    .sparkline_in_7d
                    .as_ref()
                    .map(|s| s.price.iter().copied().filter(|v| v.is_finite()).collect())
                    .unwrap_or_default();
                out.quotes.push(Quote {
                    asset: asset.key.clone(),
                    source: AssetKind::Crypto.source().to_owned(),
                    symbol: asset.symbol.clone(),
                    name: asset.name.clone(),
                    currency: "USD".to_owned(),
                    price,
                    change_24h: coin.price_change_24h.filter(|v| v.is_finite()),
                    change_percent_24h: coin.price_change_percentage_24h.filter(|v| v.is_finite()),
                    quote_ts: coin
                        .last_updated
                        .as_deref()
                        .and_then(parse_timestamp)
                        .unwrap_or(0),
                    delay_minutes: Some(0),
                    volume: coin.total_volume.filter(|v| v.is_finite()),
                    day_high: coin.high_24h.filter(|v| v.is_finite()),
                    day_low: coin.low_24h.filter(|v| v.is_finite()),
                    sparkline,
                });
            }
        }
    }
    Ok(out)
}

#[derive(Debug, Deserialize)]
struct MarketChart {
    #[serde(default)]
    prices: Vec<(f64, f64)>,
}

/// Parse a `/coins/{id}/market_chart` answer into completed UTC-hour close-only bars.
///
/// Multiple points inside one hour use the latest point as the close. The forming UTC
/// hour (`hour + 3600 > now_ts`) is not written. Non-finite points are ignored.
pub fn parse_market_chart(body: &str, asset: &Asset, now_ts: i64) -> Result<Vec<Bar>, FetchError> {
    let chart: MarketChart = serde_json::from_str(body).map_err(|err| FetchError {
        status: None,
        retry_after_secs: None,
        message: format!("CoinGecko JSON decode failed: {err}"),
    })?;
    let mut by_hour: BTreeMap<i64, (f64, f64)> = BTreeMap::new();
    for (ms, price) in chart.prices {
        if !ms.is_finite() || !price.is_finite() || price <= 0.0 {
            continue;
        }
        let seconds = (ms / 1000.0).floor() as i64;
        let hour = seconds.div_euclid(INTERVAL_1H) * INTERVAL_1H;
        if hour + INTERVAL_1H > now_ts {
            continue;
        }
        by_hour
            .entry(hour)
            .and_modify(|entry| {
                if ms >= entry.0 {
                    *entry = (ms, price);
                }
            })
            .or_insert((ms, price));
    }
    Ok(by_hour
        .into_iter()
        .map(|(hour, (_, close))| Bar {
            asset: asset.key.clone(),
            interval_seconds: INTERVAL_1H,
            ts: hour,
            open: None,
            high: None,
            low: None,
            close,
            adj_close: close,
            volume: None,
            currency: "USD".to_owned(),
            source: "coingecko".to_owned(),
        })
        .collect())
}

fn parse_timestamp(text: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|dt| dt.timestamp())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crypto_assets() -> Vec<Asset> {
        vec![
            Asset {
                key: "BTC".into(),
                symbol: "BTC".into(),
                name: "Bitcoin".into(),
                kind: AssetKind::Crypto,
                provider_id: "bitcoin".into(),
            },
            Asset {
                key: "ETH".into(),
                symbol: "ETH".into(),
                name: "Ethereum".into(),
                kind: AssetKind::Crypto,
                provider_id: "ethereum".into(),
            },
            Asset {
                key: "SOL".into(),
                symbol: "SOL".into(),
                name: "Solana".into(),
                kind: AssetKind::Crypto,
                provider_id: "solana".into(),
            },
            Asset {
                key: "AMD".into(),
                symbol: "AMD".into(),
                name: "AMD".into(),
                kind: AssetKind::UsStock,
                provider_id: "AMD".into(),
            },
        ]
    }

    const FIXTURE: &str = r#"[
        {
            "id": "bitcoin", "symbol": "btc", "name": "Bitcoin", "current_price": 95123.45,
            "price_change_24h": 1234.5, "price_change_percentage_24h": 1.31,
            "last_updated": "2026-12-28T10:15:30.000Z", "total_volume": 42000000000.0,
            "high_24h": 96000.0, "low_24h": 93000.0,
            "sparkline_in_7d": {"price": [91000.0, 92500.5, 95123.45]}
        },
        {
            "id": "ethereum", "symbol": "eth", "name": "Ethereum", "current_price": 3123.5,
            "price_change_24h": -45.0, "price_change_percentage_24h": -1.42,
            "last_updated": "2026-12-28T10:15:31.000Z", "total_volume": 12000000000.0,
            "high_24h": 3200.0, "low_24h": 3100.0, "sparkline_in_7d": {"price": [3200.0, 3123.5]}
        }
    ]"#;

    #[test]
    fn markets_url_is_one_batched_request_without_stocks() {
        let client = CoinGeckoClient::new(None);
        let url = client.markets_url(&crypto_assets());
        assert_eq!(
            url,
            "https://api.coingecko.com/api/v3/coins/markets?vs_currency=usd&ids=bitcoin,ethereum,solana&sparkline=true&price_change_percentage=24h"
        );
        assert!(!url.contains("AMD"));
    }

    #[test]
    fn fixture_parses_quotes_and_reports_missing_ids() {
        let outcome = parse_markets(FIXTURE, &crypto_assets()).expect("parse");
        assert_eq!(outcome.quotes.len(), 2);
        assert_eq!(outcome.missing, vec!["SOL"]);
        let btc = &outcome.quotes[0];
        assert_eq!(btc.asset, "BTC");
        assert_eq!(btc.source, "coingecko");
        assert_eq!(btc.currency, "USD");
        assert_eq!(btc.price, 95123.45);
        assert_eq!(btc.change_percent_24h, Some(1.31));
        assert_eq!(btc.delay_minutes, Some(0));
        assert_eq!(btc.quote_ts, 1_798_452_930);
        assert_eq!(btc.sparkline, vec![91000.0, 92500.5, 95123.45]);
    }

    #[test]
    fn market_chart_url_and_parser_use_completed_utc_hours() {
        let client = CoinGeckoClient::new(None);
        let btc = &crypto_assets()[0];
        assert_eq!(
            client.market_chart_url(btc),
            "https://api.coingecko.com/api/v3/coins/bitcoin/market_chart?vs_currency=usd&days=7"
        );
        let fixture = r#"{
            "prices": [
                [1700000400000, 100.0],
                [1700001000000, 102.0],
                [1700003400000, 101.0],
                [1700006400000, 105.0],
                [1700010000000, 106.0]
            ]
        }"#;
        // now=1700007000 is 12:10 UTC: 10:00 and 11:00 are complete, 12:00 is forming.
        let bars = parse_market_chart(fixture, btc, 1_700_007_000).expect("parse");
        assert_eq!(bars.len(), 2);
        assert_eq!(bars[0].ts, 1_699_999_200);
        assert_eq!(bars[0].interval_seconds, INTERVAL_1H);
        assert_eq!(bars[0].asset, "BTC");
        assert_eq!(bars[0].close, 102.0);
        assert_eq!(bars[0].adj_close, 102.0);
        assert_eq!(bars[0].open, None);
        assert_eq!(bars[0].high, None);
        assert_eq!(bars[0].low, None);
        assert_eq!(bars[0].volume, None);
        assert_eq!(bars[0].currency, "USD");
        assert_eq!(bars[0].source, "coingecko");
        assert_eq!(bars[1].ts, 1_699_999_200 + INTERVAL_1H);
        assert_eq!(bars[1].close, 101.0);
    }

    #[test]
    fn market_chart_ignores_forming_and_non_finite_points() {
        let btc = &crypto_assets()[0];
        let fixture = r#"{"prices": [[1700003400000, 105.0]]}"#;
        // 11:10 UTC: the 11:00 hour ends at 12:00, so it is still forming.
        assert!(
            parse_market_chart(fixture, btc, 1_700_003_400)
                .expect("parse")
                .is_empty()
        );
        let bad = r#"{"prices": [[1700000400000, 0.0]]}"#;
        assert!(
            parse_market_chart(bad, btc, 1_700_007_000)
                .expect("parse")
                .is_empty()
        );
        let err = parse_market_chart("{not json", btc, 1_700_007_000).expect_err("fail");
        assert!(err.message.contains("JSON decode failed"));
    }

    #[test]
    fn malformed_json_is_a_safe_error() {
        let err = parse_markets("{not json", &crypto_assets()).expect_err("must fail");
        assert!(err.status.is_none());
        assert!(err.message.contains("JSON decode failed"));
    }

    #[test]
    fn empty_crypto_list_skips_network() {
        let client = CoinGeckoClient::new(None);
        let stocks = vec![Asset {
            key: "AMD".into(),
            symbol: "AMD".into(),
            name: "AMD".into(),
            kind: AssetKind::UsStock,
            provider_id: "AMD".into(),
        }];
        assert_eq!(client.fetch(&stocks).expect("no network").quotes.len(), 0);
    }
}
