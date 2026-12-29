//! CoinGecko keyless crypto lane: one batched `/api/v3/coins/markets` call per cycle.

use std::time::Duration;

use serde::Deserialize;
use vigil_core::{Asset, AssetKind, Quote};

/// CoinGecko public API base URL.
const DEFAULT_BASE: &str = "https://api.coingecko.com/api/v3";

/// A failed provider fetch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FetchError {
    /// HTTP status when the server answered.
    pub status: Option<u16>,
    /// Server requested retry delay in seconds (only for 429).
    pub retry_after_secs: Option<u64>,
    /// Safe diagnostic message (never contains request headers or API keys).
    pub message: String,
}

impl FetchError {
    /// Whether this failure came from rate limiting.
    pub fn is_rate_limited(&self) -> bool {
        self.status == Some(429)
    }
}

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
        let url = self.markets_url(assets);
        let mut request = self.agent.get(&url).set("Accept", "application/json");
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
        let body = response.into_string().map_err(|err| FetchError {
            status: None,
            retry_after_secs: None,
            message: format!("CoinGecko response read failed: {err}"),
        })?;
        parse_markets(&body, assets)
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
