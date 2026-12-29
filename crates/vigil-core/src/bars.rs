//! Pure bar resampling helpers. No network, files or clock.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};

use crate::{Bar, INTERVAL_1H, INTERVAL_15M, Market};

/// Resample complete 15-minute stock bars into 1-hour bars aligned to the market session open.
///
/// Input may contain bars for one asset from any interval; only 15-minute bars inside a
/// regular session are used. A 1-hour bar is emitted only when all four 15-minute slots
/// (`bucket + 0/900/1800/2700` seconds) exist. Partial buckets, out-of-session bars and
/// other intervals are ignored. Output is sorted by timestamp.
///
/// The input OHLC is already split-adjusted while `close` is the raw price, so the 1-hour
/// bar is built in the adjusted basis: `close` equals `adj_close` and never mixes the two.
/// A raw 1-hour close cannot be recovered from the adjusted open/high/low.
pub fn resample_complete_15m_to_1h(market: Market, bars: &[Bar]) -> Vec<Bar> {
    let tz = market.timezone();
    let mut buckets: BTreeMap<i64, [Option<&Bar>; 4]> = BTreeMap::new();
    for bar in bars
        .iter()
        .filter(|bar| bar.interval_seconds == INTERVAL_15M)
    {
        if bar.ts.rem_euclid(INTERVAL_15M) != 0 {
            continue;
        }
        let Some(date) =
            DateTime::<Utc>::from_timestamp(bar.ts, 0).map(|dt| dt.with_timezone(&tz).date_naive())
        else {
            continue;
        };
        let Some((open, close)) = market.session_bounds(date) else {
            continue;
        };
        let (open_ts, close_ts) = (open.timestamp(), close.timestamp());
        if bar.ts < open_ts || bar.ts >= close_ts {
            continue;
        }
        let bucket = open_ts + ((bar.ts - open_ts) / INTERVAL_1H) * INTERVAL_1H;
        let offset = bar.ts - bucket;
        if offset % INTERVAL_15M != 0 {
            continue;
        }
        let slot = (offset / INTERVAL_15M) as usize;
        if slot >= 4 {
            continue;
        }
        buckets.entry(bucket).or_insert([None; 4])[slot] = Some(bar);
    }

    let mut out = Vec::new();
    for (bucket, slots) in buckets {
        let [Some(first), Some(second), Some(third), Some(last)] = slots else {
            continue;
        };
        let parts = [first, second, third, last];
        let high = parts
            .iter()
            .filter_map(|bar| bar.high)
            .filter(|value| value.is_finite())
            .reduce(f64::max);
        let low = parts
            .iter()
            .filter_map(|bar| bar.low)
            .filter(|value| value.is_finite())
            .reduce(f64::min);
        let volume = parts
            .iter()
            .map(|bar| bar.volume.filter(|value| value.is_finite()))
            .sum::<Option<f64>>();
        out.push(Bar {
            asset: first.asset.clone(),
            interval_seconds: INTERVAL_1H,
            ts: bucket,
            open: first.open.filter(|value| value.is_finite()),
            high,
            low,
            close: last.adj_close,
            adj_close: last.adj_close,
            volume,
            currency: first.currency.clone(),
            source: first.source.clone(),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{INTERVAL_15M, Market};
    use chrono::NaiveDate;

    fn bar(ts: i64, close: f64) -> Bar {
        Bar {
            asset: "AAPL".into(),
            interval_seconds: INTERVAL_15M,
            ts,
            open: Some(close - 0.5),
            high: Some(close + 1.0),
            low: Some(close - 1.0),
            close,
            adj_close: close * 0.5,
            volume: Some(10.0),
            currency: "USD".into(),
            source: "yahoo".into(),
        }
    }

    #[test]
    fn complete_session_hour_resamples_ohlcv_and_adjusted_close() {
        let date = NaiveDate::from_ymd_opt(2026, 1, 5).expect("date");
        let (open, _) = Market::Us.session_bounds(date).expect("session");
        let start = open.timestamp();
        let bars: Vec<Bar> = (0..4)
            .map(|slot| bar(start + slot * INTERVAL_15M, 100.0 + slot as f64))
            .collect();
        let resampled = resample_complete_15m_to_1h(Market::Us, &bars);
        assert_eq!(resampled.len(), 1);
        let hour = &resampled[0];
        assert_eq!(hour.asset, "AAPL");
        assert_eq!(hour.interval_seconds, INTERVAL_1H);
        assert_eq!(hour.ts, start);
        assert_eq!(hour.open, Some(99.5));
        assert_eq!(hour.high, Some(104.0));
        assert_eq!(hour.low, Some(99.0));
        // Same adjusted basis as the OHLC: the raw close is not recoverable here.
        assert_eq!(hour.close, 51.5);
        assert_eq!(hour.adj_close, 51.5);
        assert_eq!(hour.volume, Some(40.0));
        assert_eq!(hour.currency, "USD");
        assert_eq!(hour.source, "yahoo");
    }

    #[test]
    fn incomplete_buckets_and_out_of_session_bars_are_dropped() {
        let date = NaiveDate::from_ymd_opt(2026, 1, 5).expect("date");
        let (open, close) = Market::Us.session_bounds(date).expect("session");
        let start = open.timestamp();
        // Three of four slots in the first hour.
        let mut bars: Vec<Bar> = (0..3)
            .map(|slot| bar(start + slot * INTERVAL_15M, 100.0))
            .collect();
        // Bars outside the session and another interval must not create hours.
        bars.push(bar(start - INTERVAL_15M, 100.0));
        bars.push(bar(close.timestamp(), 100.0));
        let mut daily = bar(start, 100.0);
        daily.interval_seconds = crate::INTERVAL_1D;
        bars.push(daily);
        assert!(resample_complete_15m_to_1h(Market::Us, &bars).is_empty());

        // A bucket crossing an early close can never be complete.
        let early = NaiveDate::from_ymd_opt(2026, 11, 27).expect("early close");
        let (open, close) = Market::Us.session_bounds(early).expect("session");
        let start = open.timestamp();
        let mut bars = Vec::new();
        for offset in 0..((close.timestamp() - start) / INTERVAL_15M) {
            bars.push(bar(start + offset * INTERVAL_15M, 100.0));
        }
        let resampled = resample_complete_15m_to_1h(Market::Us, &bars);
        assert_eq!(resampled.len(), 3);
        assert!(
            resampled
                .iter()
                .all(|bar| bar.ts + INTERVAL_1H <= close.timestamp())
        );
    }
}
