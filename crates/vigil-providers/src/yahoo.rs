//! Yahoo Finance chart client for US and PSI-20 stocks.
//!
//! One request serves one symbol; callers issue requests sequentially and pace
//! them (1 s gap) so one symbol failure stays isolated.

use std::collections::BTreeMap;
use std::time::Duration;

use serde::Deserialize;
use vigil_core::{Asset, AssetKind, Bar, INTERVAL_1D, INTERVAL_1H, INTERVAL_15M, Quote};

use crate::FetchError;

/// Yahoo Finance chart endpoint base URL.
const DEFAULT_BASE: &str = "https://query1.finance.yahoo.com/v8/finance/chart";

const SOURCE: &str = "yahoo";

/// Chart request shapes from `PLAN.md` §3.4.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum YahooRequest {
    /// First stock cycle: `range=5d&interval=15m`; returns 15m bars and the quote.
    Seed,
    /// Regular quote refresh: `range=1d&interval=5m`; quote only, no bars.
    Quote,
    /// Daily chart backfill: `range=1y&interval=1d`.
    DailyBackfill,
    /// 1h signal and backtest backfill: `range=1y&interval=60m`.
    HourlyBackfill,
}

impl YahooRequest {
    fn range(self) -> &'static str {
        match self {
            Self::Seed => "5d",
            Self::Quote => "1d",
            Self::DailyBackfill | Self::HourlyBackfill => "1y",
        }
    }

    fn interval(self) -> &'static str {
        match self {
            Self::Seed => "15m",
            Self::Quote => "5m",
            Self::DailyBackfill => "1d",
            Self::HourlyBackfill => "60m",
        }
    }

    fn interval_seconds(self) -> Option<i64> {
        match self {
            Self::Seed => Some(INTERVAL_15M),
            Self::Quote => None,
            Self::DailyBackfill => Some(INTERVAL_1D),
            Self::HourlyBackfill => Some(INTERVAL_1H),
        }
    }
}

/// Result of one Yahoo chart request for one stock.
#[derive(Clone, Debug)]
pub struct YahooOutcome {
    /// Latest quote when the response meta has a valid price.
    pub quote: Option<Quote>,
    /// Completed bars for the requested interval; empty for quote-only requests.
    pub bars: Vec<Bar>,
}

/// Blocking Yahoo client built on `ureq` with rustls and a 10 s timeout.
pub struct YahooClient {
    agent: ureq::Agent,
    base_url: String,
}

impl Default for YahooClient {
    fn default() -> Self {
        Self::new()
    }
}

impl YahooClient {
    /// Create a client with the plan's 10 s timeout.
    pub fn new() -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(10))
            .user_agent(concat!("Vigil/", env!("CARGO_PKG_VERSION")))
            .build();
        Self {
            agent,
            base_url: DEFAULT_BASE.to_owned(),
        }
    }

    /// Build the chart URL for one stock and request mode.
    pub fn chart_url(&self, asset: &Asset, request: YahooRequest) -> String {
        format!(
            "{}/{}?range={}&interval={}&includePrePost=false&events=split",
            self.base_url,
            asset.provider_id,
            request.range(),
            request.interval()
        )
    }

    /// Fetch and parse one symbol's chart response.
    pub fn fetch(&self, asset: &Asset, request: YahooRequest) -> Result<YahooOutcome, FetchError> {
        let url = self.chart_url(asset, request);
        let response = match self
            .agent
            .get(&url)
            .set("Accept", "application/json")
            .call()
        {
            Ok(resp) => resp,
            Err(ureq::Error::Status(status, resp)) => {
                let retry_after = resp
                    .header("Retry-After")
                    .and_then(|value| value.trim().parse::<u64>().ok());
                let retry_after = if status == 429 {
                    retry_after.map(|value| value.clamp(1, 3600))
                } else {
                    None
                };
                return Err(FetchError {
                    status: Some(status),
                    retry_after_secs: retry_after,
                    message: format!("Yahoo returned HTTP {status}"),
                });
            }
            Err(ureq::Error::Transport(err)) => {
                return Err(FetchError {
                    status: None,
                    retry_after_secs: None,
                    message: format!("Yahoo request failed: {err}"),
                });
            }
        };
        let body = response.into_string().map_err(|err| FetchError {
            status: None,
            retry_after_secs: None,
            message: format!("Yahoo response read failed: {err}"),
        })?;
        parse_chart(&body, asset, request)
    }
}

#[derive(Debug, Deserialize)]
struct ChartResponse {
    chart: Chart,
}

#[derive(Debug, Deserialize)]
struct Chart {
    #[serde(default)]
    result: Option<Vec<ChartResult>>,
    #[serde(default)]
    error: Option<ChartError>,
}

#[derive(Debug, Deserialize)]
struct ChartError {
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    description: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct ChartResult {
    #[serde(default)]
    meta: ChartMeta,
    #[serde(default)]
    timestamp: Option<Vec<i64>>,
    #[serde(default)]
    indicators: Option<Indicators>,
    #[serde(default)]
    events: Option<Events>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChartMeta {
    #[serde(default)]
    currency: Option<String>,
    #[serde(default)]
    regular_market_price: Option<f64>,
    #[serde(default)]
    regular_market_time: Option<i64>,
    #[serde(default)]
    regular_market_change: Option<f64>,
    #[serde(default)]
    regular_market_change_percent: Option<f64>,
    #[serde(default)]
    previous_close: Option<f64>,
    #[serde(default)]
    chart_previous_close: Option<f64>,
    #[serde(default)]
    regular_market_day_high: Option<f64>,
    #[serde(default)]
    regular_market_day_low: Option<f64>,
    #[serde(default)]
    regular_market_volume: Option<f64>,
    #[serde(default)]
    exchange_data_delayed_by: Option<i64>,
    #[serde(default)]
    current_trading_period: Option<CurrentTradingPeriod>,
}

#[derive(Debug, Deserialize)]
struct CurrentTradingPeriod {
    #[serde(default)]
    regular: Option<TradingPeriod>,
}

#[derive(Debug, Deserialize)]
struct TradingPeriod {
    #[serde(default)]
    start: i64,
    #[serde(default)]
    end: i64,
}

#[derive(Debug, Default, Deserialize)]
struct Indicators {
    #[serde(default)]
    quote: Option<Vec<QuoteArrays>>,
}

#[derive(Debug, Default, Deserialize)]
struct QuoteArrays {
    #[serde(default)]
    open: Vec<Option<f64>>,
    #[serde(default)]
    high: Vec<Option<f64>>,
    #[serde(default)]
    low: Vec<Option<f64>>,
    #[serde(default)]
    close: Vec<Option<f64>>,
    #[serde(default)]
    volume: Vec<Option<f64>>,
}

#[derive(Debug, Default, Deserialize)]
struct Events {
    #[serde(default)]
    splits: Option<BTreeMap<String, SplitEvent>>,
}

#[derive(Debug, Deserialize)]
struct SplitEvent {
    #[serde(default)]
    date: Option<i64>,
    #[serde(default)]
    numerator: Option<f64>,
    #[serde(default)]
    denominator: Option<f64>,
}

/// Parse one Yahoo chart answer for `asset` and `request`.
///
/// Bars skip null OHLC entries and the still-forming last bar. Yahoo already
/// returns split-adjusted OHLC and close, so `open`/`high`/`low` and `adj_close`
/// use those values as-is; split events only recover the raw `close` for bars
/// before each split. `indicators.adjclose` is ignored so dividends are not
/// subtracted.
pub fn parse_chart(
    body: &str,
    asset: &Asset,
    request: YahooRequest,
) -> Result<YahooOutcome, FetchError> {
    let decoded: ChartResponse = serde_json::from_str(body).map_err(|err| FetchError {
        status: None,
        retry_after_secs: None,
        message: format!("Yahoo JSON decode failed: {err}"),
    })?;
    if let Some(error) = decoded.chart.error {
        let detail = error
            .description
            .or(error.code)
            .unwrap_or_else(|| "unknown chart error".to_owned());
        return Err(FetchError {
            status: None,
            retry_after_secs: None,
            message: format!("Yahoo chart error: {detail}"),
        });
    }
    let Some(result) = decoded
        .chart
        .result
        .and_then(|results| results.into_iter().next())
    else {
        return Err(FetchError {
            status: None,
            retry_after_secs: None,
            message: "Yahoo returned no chart result".to_owned(),
        });
    };

    let meta = &result.meta;
    let currency = resolve_currency(asset, meta.currency.as_deref());
    let quote = parse_quote(asset, meta, &currency);
    let bars = match request.interval_seconds() {
        Some(interval_seconds) => parse_bars(asset, &result, meta, interval_seconds, &currency),
        None => Vec::new(),
    };
    Ok(YahooOutcome { quote, bars })
}

fn resolve_currency(asset: &Asset, meta_currency: Option<&str>) -> String {
    if let Some(currency) = meta_currency
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return currency.to_ascii_uppercase();
    }
    if is_lisbon_asset(asset) {
        "EUR".to_owned()
    } else {
        "USD".to_owned()
    }
}

fn is_lisbon_asset(asset: &Asset) -> bool {
    asset.kind == AssetKind::Psi20
        || asset.symbol.ends_with(".LS")
        || asset.provider_id.ends_with(".LS")
}

fn resolve_delay_minutes(asset: &Asset, meta_delay: Option<i64>) -> Option<i64> {
    let meta_delay = meta_delay.filter(|minutes| *minutes >= 0);
    if is_lisbon_asset(asset) {
        Some(meta_delay.filter(|minutes| *minutes > 0).unwrap_or(15))
    } else {
        meta_delay
    }
}

fn finite(value: Option<f64>) -> Option<f64> {
    value.filter(|value| value.is_finite())
}

fn array_value(values: &[Option<f64>], index: usize) -> Option<f64> {
    finite(values.get(index).copied().flatten())
}

fn parse_quote(asset: &Asset, meta: &ChartMeta, currency: &str) -> Option<Quote> {
    let price = finite(meta.regular_market_price)?;
    let previous_close = finite(meta.previous_close.or(meta.chart_previous_close));
    let change_24h = finite(meta.regular_market_change)
        .or_else(|| finite(previous_close.map(|previous| price - previous)));
    let change_percent_24h = finite(meta.regular_market_change_percent).or_else(|| {
        finite(
            previous_close
                .filter(|previous| *previous > 0.0)
                .map(|previous| (price - previous) / previous * 100.0),
        )
    });
    Some(Quote {
        asset: asset.key.clone(),
        source: SOURCE.to_owned(),
        symbol: asset.symbol.clone(),
        name: asset.name.clone(),
        currency: currency.to_owned(),
        price,
        change_24h,
        change_percent_24h,
        quote_ts: meta.regular_market_time.unwrap_or(0),
        delay_minutes: resolve_delay_minutes(asset, meta.exchange_data_delayed_by),
        volume: finite(meta.regular_market_volume),
        day_high: finite(meta.regular_market_day_high),
        day_low: finite(meta.regular_market_day_low),
        sparkline: Vec::new(),
    })
}

fn parse_bars(
    asset: &Asset,
    result: &ChartResult,
    meta: &ChartMeta,
    interval_seconds: i64,
    currency: &str,
) -> Vec<Bar> {
    let Some(timestamps) = result.timestamp.as_deref() else {
        return Vec::new();
    };
    let Some(arrays) = result
        .indicators
        .as_ref()
        .and_then(|indicators| indicators.quote.as_deref())
        .and_then(|quotes| quotes.first())
    else {
        return Vec::new();
    };
    let splits = split_ratios(result.events.as_ref());
    let mut bars = Vec::new();
    for (index, &ts) in timestamps.iter().enumerate() {
        let (Some(open), Some(high), Some(low), Some(close)) = (
            array_value(&arrays.open, index),
            array_value(&arrays.high, index),
            array_value(&arrays.low, index),
            array_value(&arrays.close, index),
        ) else {
            continue;
        };
        let raw_factor = raw_close_factor(&splits, ts);
        bars.push(Bar {
            asset: asset.key.clone(),
            interval_seconds,
            ts,
            open: Some(open),
            high: Some(high),
            low: Some(low),
            close: close * raw_factor,
            adj_close: close,
            volume: array_value(&arrays.volume, index),
            currency: currency.to_owned(),
            source: SOURCE.to_owned(),
        });
    }
    while bars
        .last()
        .is_some_and(|bar| is_forming_last_bar(bar.ts, interval_seconds, meta))
    {
        bars.pop();
    }
    bars
}

fn is_forming_last_bar(last_ts: i64, interval_seconds: i64, meta: &ChartMeta) -> bool {
    let Some(now) = meta.regular_market_time else {
        return false;
    };
    if interval_seconds == INTERVAL_1D {
        let Some(period) = meta
            .current_trading_period
            .as_ref()
            .and_then(|periods| periods.regular.as_ref())
        else {
            return false;
        };
        now < period.end && last_ts >= period.start
    } else {
        last_ts.saturating_add(interval_seconds) > now
    }
}

fn split_ratios(events: Option<&Events>) -> Vec<(i64, f64)> {
    let Some(splits) = events.and_then(|events| events.splits.as_ref()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for event in splits.values() {
        let (Some(date), Some(numerator), Some(denominator)) =
            (event.date, event.numerator, event.denominator)
        else {
            continue;
        };
        if numerator > 0.0 && denominator > 0.0 && numerator.is_finite() && denominator.is_finite()
        {
            out.push((date, numerator / denominator));
        }
    }
    out
}

fn raw_close_factor(splits: &[(i64, f64)], bar_ts: i64) -> f64 {
    splits
        .iter()
        .filter(|(date, _)| bar_ts < *date)
        .map(|(_, factor)| *factor)
        .product()
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    use super::*;

    fn us_stock(key: &str) -> Asset {
        Asset {
            key: key.to_owned(),
            symbol: key.to_owned(),
            name: format!("{key} Name"),
            kind: AssetKind::UsStock,
            provider_id: key.to_owned(),
        }
    }

    fn lisbon_stock(key: &str, provider_id: &str) -> Asset {
        Asset {
            key: key.to_owned(),
            symbol: key.to_owned(),
            name: format!("{key} Name"),
            kind: AssetKind::Psi20,
            provider_id: provider_id.to_owned(),
        }
    }

    const AAPL_SEED_FIXTURE: &str = r#"{
        "chart": {
            "result": [{
                "meta": {
                    "currency": "USD",
                    "symbol": "AAPL",
                    "regularMarketPrice": 110.0,
                    "regularMarketTime": 1700000500,
                    "previousClose": 100.0,
                    "chartPreviousClose": 98.0,
                    "regularMarketDayHigh": 111.0,
                    "regularMarketDayLow": 99.0,
                    "regularMarketVolume": 12345.0
                },
                "timestamp": [1699998300, 1699999200, 1700000100],
                "indicators": {
                    "quote": [{
                        "open": [105.0, null, 109.0],
                        "high": [107.0, null, 110.0],
                        "low": [104.0, null, 108.0],
                        "close": [106.0, null, 109.5],
                        "volume": [1000, null, 200]
                    }]
                }
            }],
            "error": null
        }
    }"#;

    const EDP_QUOTE_FIXTURE: &str = r#"{
        "chart": {
            "result": [{
                "meta": {
                    "currency": "EUR",
                    "symbol": "EDP.LS",
                    "regularMarketPrice": 5.042,
                    "regularMarketTime": 1798561074,
                    "regularMarketChangePercent": 0.04,
                    "previousClose": 5.04,
                    "regularMarketDayHigh": 5.062,
                    "regularMarketDayLow": 5.006,
                    "regularMarketVolume": 2424604
                },
                "timestamp": [1798560900],
                "indicators": {
                    "quote": [{
                        "open": [5.03],
                        "high": [5.04],
                        "low": [5.02],
                        "close": [5.042],
                        "volume": [100]
                    }]
                }
            }],
            "error": null
        }
    }"#;

    const SPLIT_FIXTURE: &str = r#"{
        "chart": {
            "result": [{
                "meta": {
                    "currency": "USD",
                    "symbol": "NVDA",
                    "regularMarketPrice": 103.0,
                    "regularMarketTime": 1700100100,
                    "regularMarketChangePercent": 1.0,
                    "previousClose": 102.0,
                    "currentTradingPeriod": {
                        "regular": {"start": 1700086400, "end": 1700100000}
                    }
                },
                "timestamp": [1700000000, 1700086400],
                "indicators": {
                    "quote": [{
                        "open": [100.0, 102.0],
                        "high": [105.0, 104.0],
                        "low": [97.5, 100.0],
                        "close": [102.5, 103.0],
                        "volume": [1000, 2000]
                    }]
                },
                "events": {
                    "splits": {
                        "1700086400": {
                            "date": 1700086400,
                            "numerator": 4.0,
                            "denominator": 1.0,
                            "splitRatio": "4:1"
                        }
                    }
                }
            }],
            "error": null
        }
    }"#;

    fn serve_once(
        status: &'static str,
        body: &'static str,
    ) -> (String, thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut request = Vec::new();
            let mut buf = [0u8; 1024];
            loop {
                let read = stream.read(&mut buf).expect("read");
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..read]);
                if request.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            let request_line = String::from_utf8_lossy(&request)
                .lines()
                .next()
                .unwrap_or("")
                .to_owned();
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .expect("write");
            request_line
        });
        (format!("http://{addr}/v8/finance/chart"), handle)
    }

    #[test]
    fn chart_urls_match_plan_modes() {
        let client = YahooClient::new();
        let aapl = us_stock("AAPL");
        let edp = lisbon_stock("EDP", "EDP.LS");
        assert_eq!(
            client.chart_url(&aapl, YahooRequest::Seed),
            "https://query1.finance.yahoo.com/v8/finance/chart/AAPL?range=5d&interval=15m&includePrePost=false&events=split"
        );
        assert_eq!(
            client.chart_url(&aapl, YahooRequest::Quote),
            "https://query1.finance.yahoo.com/v8/finance/chart/AAPL?range=1d&interval=5m&includePrePost=false&events=split"
        );
        assert_eq!(
            client.chart_url(&aapl, YahooRequest::DailyBackfill),
            "https://query1.finance.yahoo.com/v8/finance/chart/AAPL?range=1y&interval=1d&includePrePost=false&events=split"
        );
        assert_eq!(
            client.chart_url(&edp, YahooRequest::HourlyBackfill),
            "https://query1.finance.yahoo.com/v8/finance/chart/EDP.LS?range=1y&interval=60m&includePrePost=false&events=split"
        );
    }

    #[test]
    fn seed_parses_quote_fallback_change_and_skips_null_and_forming_bars() {
        let asset = us_stock("AAPL");
        let outcome = parse_chart(AAPL_SEED_FIXTURE, &asset, YahooRequest::Seed).expect("parse");
        let quote = outcome.quote.expect("quote");
        assert_eq!(quote.asset, "AAPL");
        assert_eq!(quote.source, "yahoo");
        assert_eq!(quote.currency, "USD");
        assert_eq!(quote.price, 110.0);
        assert_eq!(quote.change_24h, Some(10.0));
        assert_eq!(quote.change_percent_24h, Some(10.0));
        assert_eq!(quote.quote_ts, 1_700_000_500);
        assert_eq!(quote.delay_minutes, None);
        assert_eq!(quote.day_high, Some(111.0));
        assert_eq!(quote.day_low, Some(99.0));
        assert_eq!(quote.volume, Some(12_345.0));
        assert!(quote.sparkline.is_empty());

        assert_eq!(outcome.bars.len(), 1);
        let bar = &outcome.bars[0];
        assert_eq!(bar.asset, "AAPL");
        assert_eq!(bar.interval_seconds, INTERVAL_15M);
        assert_eq!(bar.ts, 1_699_998_300);
        assert_eq!(bar.open, Some(105.0));
        assert_eq!(bar.high, Some(107.0));
        assert_eq!(bar.low, Some(104.0));
        assert_eq!(bar.close, 106.0);
        assert_eq!(bar.adj_close, 106.0);
        assert_eq!(bar.volume, Some(1_000.0));
        assert_eq!(bar.currency, "USD");
        assert_eq!(bar.source, "yahoo");
    }

    #[test]
    fn lisbon_quote_uses_eur_and_fifteen_minute_delay() {
        let asset = lisbon_stock("EDP", "EDP.LS");
        let outcome = parse_chart(EDP_QUOTE_FIXTURE, &asset, YahooRequest::Quote).expect("parse");
        let quote = outcome.quote.expect("quote");
        assert_eq!(quote.asset, "EDP");
        assert_eq!(quote.symbol, "EDP");
        assert_eq!(quote.currency, "EUR");
        assert_eq!(quote.price, 5.042);
        assert_eq!(quote.change_percent_24h, Some(0.04));
        assert!((quote.change_24h.expect("change") - 0.002).abs() < 1e-9);
        assert_eq!(quote.quote_ts, 1_798_561_074);
        assert_eq!(quote.delay_minutes, Some(15));
        assert_eq!(quote.day_high, Some(5.062));
        assert_eq!(quote.day_low, Some(5.006));
        assert_eq!(quote.volume, Some(2_424_604.0));
        assert!(outcome.bars.is_empty());
    }

    #[test]
    fn metadata_delay_is_used_and_currency_falls_back_by_market() {
        let us = us_stock("AMD");
        let edp = lisbon_stock("EDP", "EDP.LS");
        assert_eq!(resolve_delay_minutes(&us, Some(5)), Some(5));
        assert_eq!(resolve_delay_minutes(&us, Some(0)), Some(0));
        assert_eq!(resolve_delay_minutes(&us, None), None);
        assert_eq!(resolve_delay_minutes(&edp, Some(0)), Some(15));
        assert_eq!(resolve_delay_minutes(&edp, Some(10)), Some(10));
        assert_eq!(resolve_currency(&us, None), "USD");
        assert_eq!(resolve_currency(&edp, None), "EUR");
        assert_eq!(resolve_currency(&edp, Some("usd")), "USD");
    }

    #[test]
    fn missing_change_uses_chart_previous_close_or_stays_null() {
        let asset = us_stock("AAPL");
        let chart_previous = AAPL_SEED_FIXTURE.replace("\"previousClose\": 100.0,", "");
        let quote = parse_chart(&chart_previous, &asset, YahooRequest::Quote)
            .expect("parse")
            .quote
            .expect("quote");
        assert_eq!(quote.change_24h, Some(12.0));
        assert!((quote.change_percent_24h.expect("percent") - 12.244_897_959_183_673).abs() < 1e-9);

        let no_previous = chart_previous.replace("\"chartPreviousClose\": 98.0,", "");
        let quote = parse_chart(&no_previous, &asset, YahooRequest::Quote)
            .expect("parse")
            .quote
            .expect("quote");
        assert_eq!(quote.change_24h, None);
        assert_eq!(quote.change_percent_24h, None);
    }

    #[test]
    fn split_events_recover_raw_close_without_double_adjusting() {
        let asset = us_stock("NVDA");
        let outcome =
            parse_chart(SPLIT_FIXTURE, &asset, YahooRequest::DailyBackfill).expect("parse");
        assert_eq!(outcome.bars.len(), 2);
        let pre = &outcome.bars[0];
        assert_eq!(pre.interval_seconds, INTERVAL_1D);
        assert_eq!(pre.ts, 1_700_000_000);
        // Yahoo returns split-adjusted OHLC; the split event only restores raw close.
        assert_eq!(pre.open, Some(100.0));
        assert_eq!(pre.high, Some(105.0));
        assert_eq!(pre.low, Some(97.5));
        assert_eq!(pre.close, 410.0);
        assert_eq!(pre.adj_close, 102.5);
        assert_eq!(pre.volume, Some(1_000.0));
        let post = &outcome.bars[1];
        assert_eq!(post.ts, 1_700_086_400);
        assert_eq!(post.open, Some(102.0));
        assert_eq!(post.high, Some(104.0));
        assert_eq!(post.low, Some(100.0));
        assert_eq!(post.close, 103.0);
        assert_eq!(post.adj_close, 103.0);

        let hourly =
            parse_chart(SPLIT_FIXTURE, &asset, YahooRequest::HourlyBackfill).expect("hourly");
        assert_eq!(hourly.bars.len(), 2);
        assert!(
            hourly
                .bars
                .iter()
                .all(|bar| bar.interval_seconds == INTERVAL_1H)
        );
        assert_eq!(hourly.bars[0].open, Some(100.0));
        assert_eq!(hourly.bars[0].close, 410.0);
        assert_eq!(hourly.bars[0].adj_close, 102.5);
        assert_eq!(hourly.bars[1].adj_close, 103.0);
    }

    #[test]
    fn daily_forming_last_bar_is_skipped_while_session_is_open() {
        let asset = us_stock("NVDA");
        let body = SPLIT_FIXTURE.replace("1700100100", "1700087000");
        let outcome = parse_chart(&body, &asset, YahooRequest::DailyBackfill).expect("parse");
        assert_eq!(outcome.bars.len(), 1);
        assert_eq!(outcome.bars[0].ts, 1_700_000_000);
    }

    #[test]
    fn malformed_json_and_chart_errors_are_safe_errors() {
        let asset = us_stock("AAPL");
        let err = parse_chart("{not json", &asset, YahooRequest::Quote).expect_err("must fail");
        assert!(err.status.is_none());
        assert!(err.message.contains("JSON decode failed"));

        let err = parse_chart(
            r#"{"chart":{"result":null,"error":{"code":"Not Found","description":"No data found"}}}"#,
            &asset,
            YahooRequest::Quote,
        )
        .expect_err("chart error");
        assert!(err.status.is_none());
        assert!(err.message.contains("No data found"));

        let err = parse_chart(
            r#"{"chart":{"result":[],"error":null}}"#,
            &asset,
            YahooRequest::Quote,
        )
        .expect_err("empty result");
        assert!(err.message.contains("no chart result"));
    }

    #[test]
    fn local_server_fetch_uses_chart_url_and_parses_fixture() {
        let (base_url, server) = serve_once("200 OK", AAPL_SEED_FIXTURE);
        let mut client = YahooClient::new();
        client.base_url = base_url;
        let asset = us_stock("AAPL");
        let outcome = client.fetch(&asset, YahooRequest::Seed).expect("fetch");
        assert_eq!(outcome.quote.expect("quote").price, 110.0);
        assert_eq!(outcome.bars.len(), 1);
        let request_line = server.join().expect("server");
        assert_eq!(
            request_line,
            "GET /v8/finance/chart/AAPL?range=5d&interval=15m&includePrePost=false&events=split HTTP/1.1"
        );
    }

    #[test]
    fn local_server_http_error_is_reported() {
        let (base_url, server) = serve_once("503 Service Unavailable", "unavailable");
        let mut client = YahooClient::new();
        client.base_url = base_url;
        let err = client
            .fetch(&us_stock("AAPL"), YahooRequest::Quote)
            .expect_err("must fail");
        assert_eq!(err.status, Some(503));
        assert!(err.message.contains("HTTP 503"));
        server.join().expect("server");
    }
}
