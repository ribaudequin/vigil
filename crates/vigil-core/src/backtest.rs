//! Pure backtest engine and output formatters.
//!
//! Implements the contract in `PLAN.md` §3.7: completed 1h bars only, fixed
//! step grid, composite signal on the last 21 bars, one to three horizons,
//! flat band from ATR(14), thresholds 1/2/3, chronological 70/30 split per
//! asset without crossing outcome windows, minimum 20 directional points per
//! sample and a pooled `ALL` row from valid out-of-sample rows. No clock,
//! files, network or threads live here.

use std::fmt;

use crate::analysis::{ATR_PERIOD, Candle, SIGNAL_WINDOW, atr_percent, technical_signal};
use crate::{Bar, INTERVAL_1H};

/// Schema version for CSV and JSON output.
pub const SCHEMA_VERSION: u32 = 1;
/// Bar interval used by the engine (1 hour).
pub const BACKTEST_BAR_INTERVAL_SECONDS: i64 = INTERVAL_1H;
/// Default grid step in hours.
pub const DEFAULT_STEP_HOURS: i64 = 24;
/// Default horizon in hours.
pub const DEFAULT_HORIZON_HOURS: i64 = 24;
/// Smallest allowed grid step in hours.
pub const MIN_STEP_HOURS: i64 = 1;
/// Largest allowed grid step in hours.
pub const MAX_STEP_HOURS: i64 = 168;
/// Smallest allowed horizon in hours.
pub const MIN_HORIZON_HOURS: i64 = 1;
/// Largest allowed horizon in hours.
pub const MAX_HORIZON_HOURS: i64 = 168;
/// Maximum number of horizons in one run.
pub const MAX_HORIZONS: usize = 3;
/// Thresholds evaluated for every sample, horizon and asset.
pub const THRESHOLDS: [i8; 3] = [1, 2, 3];
/// Minimum directional points needed for a valid row.
pub const MIN_DIRECTIONAL_POINTS: usize = 20;
/// In-sample share of the time range, as a fraction of 10 (70%).
pub const SPLIT_IN_SAMPLE_TENTHS: i64 = 7;
/// Flat band multiplier applied to ATR percent.
pub const FLAT_BAND_ATR_MULTIPLIER: f64 = 0.25;
/// Minimum flat band in percent.
pub const FLAT_BAND_FLOOR_PCT: f64 = 0.10;
/// Flat band in percent when ATR is unavailable.
pub const FLAT_BAND_FALLBACK_PCT: f64 = 0.25;
/// Two-sided 95% normal quantile used by the Wilson interval.
const WILSON_Z: f64 = 1.96;

/// Invalid backtest configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BacktestConfigError {
    /// `--step-hours` outside 1..=168.
    StepOutOfRange(i64),
    /// Wrong number of horizons (must be 1 to 3).
    HorizonCount(usize),
    /// One horizon outside 1..=168.
    HorizonOutOfRange(i64),
}

impl fmt::Display for BacktestConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StepOutOfRange(value) => write!(
                f,
                "step hours {value} is outside {MIN_STEP_HOURS}..={MAX_STEP_HOURS}"
            ),
            Self::HorizonCount(count) => {
                write!(f, "expected 1 to {MAX_HORIZONS} horizons, got {count}")
            }
            Self::HorizonOutOfRange(value) => write!(
                f,
                "horizon hours {value} is outside {MIN_HORIZON_HOURS}..={MAX_HORIZON_HOURS}"
            ),
        }
    }
}

impl std::error::Error for BacktestConfigError {}

/// Validated run configuration. Horizons are sorted ascending and deduplicated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BacktestConfig {
    /// Grid step in hours, 1..=168.
    pub step_hours: i64,
    /// One to three horizons in hours, each 1..=168, ascending.
    pub horizon_hours: Vec<i64>,
}

impl Default for BacktestConfig {
    fn default() -> Self {
        Self {
            step_hours: DEFAULT_STEP_HOURS,
            horizon_hours: vec![DEFAULT_HORIZON_HOURS],
        }
    }
}

impl BacktestConfig {
    /// Validate the step and horizons and normalize the horizon list.
    pub fn new(step_hours: i64, horizon_hours: &[i64]) -> Result<Self, BacktestConfigError> {
        if !(MIN_STEP_HOURS..=MAX_STEP_HOURS).contains(&step_hours) {
            return Err(BacktestConfigError::StepOutOfRange(step_hours));
        }
        if horizon_hours.is_empty() || horizon_hours.len() > MAX_HORIZONS {
            return Err(BacktestConfigError::HorizonCount(horizon_hours.len()));
        }
        let mut horizons = Vec::with_capacity(horizon_hours.len());
        for &horizon in horizon_hours {
            if !(MIN_HORIZON_HOURS..=MAX_HORIZON_HOURS).contains(&horizon) {
                return Err(BacktestConfigError::HorizonOutOfRange(horizon));
            }
            horizons.push(horizon);
        }
        horizons.sort_unstable();
        horizons.dedup();
        Ok(Self {
            step_hours,
            horizon_hours: horizons,
        })
    }
}

/// One asset and its stored bars. Non-1h bars are ignored by the engine.
#[derive(Clone, Debug, Default)]
pub struct AssetSeries {
    /// Uppercase asset key.
    pub asset: String,
    /// Stored bars for the asset; the engine keeps completed 1h bars only.
    pub bars: Vec<Bar>,
}

/// Which split half a row or point belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Sample {
    /// Entries with the horizon exit at or before the split time.
    InSample,
    /// Entries that start at or after the split time.
    OutOfSample,
}

impl Sample {
    /// Stable English key used in CSV and JSON.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InSample => "in_sample",
            Self::OutOfSample => "out_of_sample",
        }
    }
}

/// Row status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowStatus {
    /// At least 20 directional points; metrics are present.
    Ok,
    /// Fewer than 20 directional points; derived metrics are null.
    InsufficientSample,
}

impl RowStatus {
    /// Stable English key used in CSV and JSON.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::InsufficientSample => "insufficient_sample",
        }
    }
}

/// One result row for (asset, sample, horizon, threshold).
#[derive(Clone, Debug, PartialEq)]
pub struct BacktestRow {
    /// Horizon in hours.
    pub horizon_hours: i64,
    /// Score threshold (1, 2 or 3).
    pub threshold: i8,
    /// Asset key, or `ALL` for the pooled row.
    pub asset: String,
    /// Split half.
    pub sample: Sample,
    /// Directional points (hits plus misses).
    pub n: usize,
    /// Hits among the directional points.
    pub hits: usize,
    /// Hit rate in percent when the row is valid.
    pub hit_rate_pct: Option<f64>,
    /// Wilson 95% lower bound in percent when the row is valid.
    pub wilson_low_pct: Option<f64>,
    /// Wilson 95% upper bound in percent when the row is valid.
    pub wilson_high_pct: Option<f64>,
    /// Mean forward return in percent when the row is valid.
    pub avg_return_pct: Option<f64>,
    /// Median forward return in percent when the row is valid.
    pub median_return_pct: Option<f64>,
    /// Best forward return in percent when the row is valid.
    pub best_return_pct: Option<f64>,
    /// Worst forward return in percent when the row is valid.
    pub worst_return_pct: Option<f64>,
    /// Mean adverse close excursion in percent when the row is valid.
    pub mae_pct: Option<f64>,
    /// Row validity.
    pub status: RowStatus,
}

/// Complete run report with the fields shared by all rows.
#[derive(Clone, Debug, PartialEq)]
pub struct BacktestReport {
    /// UTC timestamp set by the caller (`YYYY-MM-DDTHH:MM:SSZ`); the only
    /// non-deterministic field.
    pub generated_at: String,
    /// Bar interval in seconds (always 3600).
    pub bar_interval_seconds: i64,
    /// Grid step in hours.
    pub step_hours: i64,
    /// Horizons in hours, ascending.
    pub horizon_hours: Vec<i64>,
    /// Result rows in stable order.
    pub rows: Vec<BacktestRow>,
}

#[derive(Clone, Debug)]
struct Point {
    #[cfg(test)]
    entry_ts: i64,
    #[cfg(test)]
    exit_ts: i64,
    return_pct: f64,
    adverse_pct: f64,
    score: i8,
    band_pct: f64,
    sample: Option<Sample>,
}

impl Point {
    fn directional(&self, threshold: i8) -> bool {
        self.score >= threshold || self.score <= -threshold
    }

    fn hit(&self) -> bool {
        if self.score > 0 {
            self.return_pct > self.band_pct
        } else {
            self.return_pct < -self.band_pct
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Metrics {
    n: usize,
    hits: usize,
    hit_rate_pct: f64,
    wilson_low_pct: f64,
    wilson_high_pct: f64,
    avg_return_pct: f64,
    median_return_pct: f64,
    best_return_pct: f64,
    worst_return_pct: f64,
    mae_pct: f64,
}

impl Metrics {
    fn from_points(points: &[&Point]) -> Option<Self> {
        let n = points.len();
        if n == 0 {
            return None;
        }
        let hits = points.iter().filter(|point| point.hit()).count();
        let mut returns: Vec<f64> = points.iter().map(|point| point.return_pct).collect();
        returns.sort_by(f64::total_cmp);
        let median = if n % 2 == 1 {
            returns[n / 2]
        } else {
            (returns[n / 2 - 1] + returns[n / 2]) / 2.0
        };
        let avg = returns.iter().sum::<f64>() / n as f64;
        let adverse = points.iter().map(|point| point.adverse_pct).sum::<f64>() / n as f64;
        let (wilson_low_pct, wilson_high_pct) = wilson_interval(hits, n);
        Some(Self {
            n,
            hits,
            hit_rate_pct: hits as f64 / n as f64 * 100.0,
            wilson_low_pct,
            wilson_high_pct,
            avg_return_pct: avg,
            median_return_pct: median,
            best_return_pct: *returns.last().unwrap_or(&0.0),
            worst_return_pct: *returns.first().unwrap_or(&0.0),
            mae_pct: adverse,
        })
    }
}

/// Wilson 95% score interval for `hits` out of `n`, in percent.
fn wilson_interval(hits: usize, n: usize) -> (f64, f64) {
    if n == 0 {
        return (0.0, 0.0);
    }
    let n = n as f64;
    let p = hits as f64 / n;
    let z2 = WILSON_Z * WILSON_Z;
    let denominator = 1.0 + z2 / n;
    let center = (p + z2 / (2.0 * n)) / denominator;
    let spread = WILSON_Z * (p * (1.0 - p) / n + z2 / (4.0 * n * n)).sqrt() / denominator;
    (
        (center - spread).max(0.0) * 100.0,
        (center + spread).min(1.0) * 100.0,
    )
}

fn close_price(bar: &Bar) -> Option<f64> {
    if bar.adj_close.is_finite() && bar.adj_close > 0.0 {
        Some(bar.adj_close)
    } else if bar.close.is_finite() && bar.close > 0.0 {
        Some(bar.close)
    } else {
        None
    }
}

fn candle(bar: &Bar, price: f64) -> Candle {
    match (bar.high, bar.low) {
        (Some(high), Some(low)) if high.is_finite() && low.is_finite() => {
            Candle::with_high_low(high, low, price)
        }
        _ => Candle::close_only(price),
    }
}

/// Completed 1h bars sorted by time, with duplicate timestamps counted once.
fn cleaned_bars(bars: &[Bar]) -> Vec<&Bar> {
    let mut kept: Vec<&Bar> = bars
        .iter()
        .filter(|bar| bar.interval_seconds == INTERVAL_1H)
        .collect();
    kept.sort_by_key(|bar| bar.ts);
    kept.dedup_by_key(|bar| bar.ts);
    kept
}

/// Flat band in percent for the `bars[..=entry_index]` prefix.
fn flat_band_pct(bars: &[&Bar], prices: &[f64], entry_index: usize) -> f64 {
    let start = entry_index.saturating_sub(ATR_PERIOD);
    let candles: Vec<Candle> = (start..=entry_index)
        .map(|index| candle(bars[index], prices[index]))
        .collect();
    match atr_percent(&candles, ATR_PERIOD) {
        Some(atr) if atr.value_percent.is_finite() => {
            (FLAT_BAND_ATR_MULTIPLIER * atr.value_percent).max(FLAT_BAND_FLOOR_PCT)
        }
        _ => FLAT_BAND_FALLBACK_PCT,
    }
}

/// Build the entry grid points for one asset and one horizon.
fn asset_points(bars: &[Bar], config: &BacktestConfig, horizon_hours: i64) -> Vec<Point> {
    let bars = cleaned_bars(bars);
    if bars.len() < SIGNAL_WINDOW {
        return Vec::new();
    }
    let Some(prices) = bars
        .iter()
        .map(|bar| close_price(bar))
        .collect::<Option<Vec<f64>>>()
    else {
        return Vec::new();
    };
    let first_ts = bars[0].ts;
    let last_ts = bars[bars.len() - 1].ts;
    let split_ts = first_ts + (last_ts - first_ts) * SPLIT_IN_SAMPLE_TENTHS / 10;
    let step_seconds = config.step_hours * INTERVAL_1H;
    let horizon_seconds = horizon_hours * INTERVAL_1H;

    let mut points = Vec::new();
    let mut grid_time = first_ts.saturating_add(step_seconds);
    let mut search_from = 1usize;
    while grid_time <= last_ts {
        let Some(entry_index) = bars[search_from..]
            .iter()
            .position(|bar| bar.ts >= grid_time)
            .map(|offset| search_from + offset)
        else {
            break;
        };
        grid_time = grid_time.saturating_add(step_seconds);
        search_from = entry_index + 1;
        if entry_index + 1 < SIGNAL_WINDOW {
            continue;
        }
        let window = &prices[entry_index + 1 - SIGNAL_WINDOW..=entry_index];
        let Some(signal) = technical_signal(window) else {
            continue;
        };
        let entry_ts = bars[entry_index].ts;
        let exit_target = entry_ts.saturating_add(horizon_seconds);
        let Some(exit_index) = bars[entry_index + 1..]
            .iter()
            .position(|bar| bar.ts >= exit_target)
            .map(|offset| entry_index + 1 + offset)
        else {
            continue;
        };
        let exit_ts = bars[exit_index].ts;
        let sample = if exit_ts <= split_ts {
            Some(Sample::InSample)
        } else if entry_ts >= split_ts {
            Some(Sample::OutOfSample)
        } else {
            None
        };
        let entry_price = prices[entry_index];
        let return_pct = (prices[exit_index] / entry_price - 1.0) * 100.0;
        let path = &prices[entry_index..=exit_index];
        let adverse_pct = if signal.score > 0 {
            path.iter()
                .map(|price| ((price / entry_price - 1.0) * 100.0).min(0.0))
                .fold(0.0f64, f64::min)
                .abs()
        } else if signal.score < 0 {
            path.iter()
                .map(|price| ((price / entry_price - 1.0) * 100.0).max(0.0))
                .fold(0.0f64, f64::max)
        } else {
            0.0
        };
        points.push(Point {
            #[cfg(test)]
            entry_ts,
            #[cfg(test)]
            exit_ts,
            return_pct,
            adverse_pct,
            score: signal.score,
            band_pct: flat_band_pct(&bars, &prices, entry_index),
            sample,
        });
    }
    points
}

fn row_from_points(
    horizon_hours: i64,
    threshold: i8,
    asset: &str,
    sample: Sample,
    points: &[&Point],
) -> BacktestRow {
    let metrics = Metrics::from_points(points);
    let (n, hits) = metrics.map(|m| (m.n, m.hits)).unwrap_or((0, 0));
    let valid = metrics.filter(|m| m.n >= MIN_DIRECTIONAL_POINTS);
    BacktestRow {
        horizon_hours,
        threshold,
        asset: asset.to_owned(),
        sample,
        n,
        hits,
        hit_rate_pct: valid.map(|m| m.hit_rate_pct),
        wilson_low_pct: valid.map(|m| m.wilson_low_pct),
        wilson_high_pct: valid.map(|m| m.wilson_high_pct),
        avg_return_pct: valid.map(|m| m.avg_return_pct),
        median_return_pct: valid.map(|m| m.median_return_pct),
        best_return_pct: valid.map(|m| m.best_return_pct),
        worst_return_pct: valid.map(|m| m.worst_return_pct),
        mae_pct: valid.map(|m| m.mae_pct),
        status: if valid.is_some() {
            RowStatus::Ok
        } else {
            RowStatus::InsufficientSample
        },
    }
}

/// Entry points grouped by horizon, in config order.
type HorizonPoints = Vec<(i64, Vec<Point>)>;

/// Run the backtest for all assets and add the pooled `ALL` out-of-sample rows.
///
/// Rows are ordered by asset key, then sample (in-sample first), horizon
/// (ascending) and threshold (1, 2, 3). Pooled `ALL` rows come last.
pub fn run(series: &[AssetSeries], config: &BacktestConfig) -> Vec<BacktestRow> {
    let mut sorted: Vec<&AssetSeries> = series.iter().collect();
    sorted.sort_by(|a, b| a.asset.cmp(&b.asset));

    let mut rows = Vec::new();
    let mut pool: Vec<(i64, i8, Vec<&Point>)> = Vec::new();
    for &horizon in &config.horizon_hours {
        for &threshold in &THRESHOLDS {
            pool.push((horizon, threshold, Vec::new()));
        }
    }

    let per_asset: Vec<(&AssetSeries, HorizonPoints)> = sorted
        .iter()
        .map(|asset| {
            let points = config
                .horizon_hours
                .iter()
                .map(|&horizon| (horizon, asset_points(&asset.bars, config, horizon)))
                .collect();
            (*asset, points)
        })
        .collect();

    for (asset, points_by_horizon) in &per_asset {
        for sample in [Sample::InSample, Sample::OutOfSample] {
            for (horizon, points) in points_by_horizon {
                for &threshold in &THRESHOLDS {
                    let directional: Vec<&Point> = points
                        .iter()
                        .filter(|p| p.sample == Some(sample) && p.directional(threshold))
                        .collect();
                    let row =
                        row_from_points(*horizon, threshold, &asset.asset, sample, &directional);
                    if sample == Sample::OutOfSample
                        && row.status == RowStatus::Ok
                        && let Some((_, _, bucket)) = pool
                            .iter_mut()
                            .find(|(h, t, _)| h == horizon && *t == threshold)
                    {
                        bucket.extend(directional);
                    }
                    rows.push(row);
                }
            }
        }
    }

    for (horizon, threshold, points) in &pool {
        rows.push(row_from_points(
            *horizon,
            *threshold,
            "ALL",
            Sample::OutOfSample,
            points,
        ));
    }
    rows
}

/// Language for the localized text output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BacktestLanguage {
    /// English.
    En,
    /// European Portuguese.
    PtPt,
}

impl BacktestReport {
    /// Build a report from validated config, rows and the caller's timestamp.
    pub fn new(config: &BacktestConfig, rows: Vec<BacktestRow>, generated_at: String) -> Self {
        Self {
            generated_at,
            bar_interval_seconds: BACKTEST_BAR_INTERVAL_SECONDS,
            step_hours: config.step_hours,
            horizon_hours: config.horizon_hours.clone(),
            rows,
        }
    }

    /// English-key CSV with a header row and one line per result row.
    pub fn to_csv(&self) -> String {
        let mut out = String::from(
            "schema_version,generated_at,bar_interval_seconds,step_hours,horizon_hours,threshold,asset,sample,n,hits,hit_rate_pct,wilson_low_pct,wilson_high_pct,avg_return_pct,median_return_pct,best_return_pct,worst_return_pct,mae_pct,status\n",
        );
        for row in &self.rows {
            out.push_str(&format!(
                "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}\n",
                SCHEMA_VERSION,
                csv_field(&self.generated_at),
                self.bar_interval_seconds,
                self.step_hours,
                row.horizon_hours,
                row.threshold,
                csv_field(&row.asset),
                row.sample.as_str(),
                row.n,
                row.hits,
                csv_number(row.hit_rate_pct),
                csv_number(row.wilson_low_pct),
                csv_number(row.wilson_high_pct),
                csv_number(row.avg_return_pct),
                csv_number(row.median_return_pct),
                csv_number(row.best_return_pct),
                csv_number(row.worst_return_pct),
                csv_number(row.mae_pct),
                row.status.as_str(),
            ));
        }
        out
    }

    /// Pretty-printed JSON with a stable field order and English keys.
    pub fn to_json(&self) -> String {
        let horizons: Vec<String> = self.horizon_hours.iter().map(|h| h.to_string()).collect();
        let mut out = String::new();
        out.push_str("{\n");
        out.push_str(&format!("  \"schema_version\": {},\n", SCHEMA_VERSION));
        out.push_str(&format!(
            "  \"generated_at\": {},\n",
            json_string(&self.generated_at)
        ));
        out.push_str(&format!(
            "  \"bar_interval_seconds\": {},\n",
            self.bar_interval_seconds
        ));
        out.push_str(&format!("  \"step_hours\": {},\n", self.step_hours));
        out.push_str(&format!(
            "  \"horizon_hours\": [{}],\n",
            horizons.join(", ")
        ));
        if self.rows.is_empty() {
            out.push_str("  \"rows\": []\n");
        } else {
            out.push_str("  \"rows\": [\n");
            for (index, row) in self.rows.iter().enumerate() {
                out.push_str("    {\n");
                out.push_str(&format!(
                    "      \"horizon_hours\": {},\n",
                    row.horizon_hours
                ));
                out.push_str(&format!("      \"threshold\": {},\n", row.threshold));
                out.push_str(&format!("      \"asset\": {},\n", json_string(&row.asset)));
                out.push_str(&format!(
                    "      \"sample\": {},\n",
                    json_string(row.sample.as_str())
                ));
                out.push_str(&format!("      \"n\": {},\n", row.n));
                out.push_str(&format!("      \"hits\": {},\n", row.hits));
                for (key, value) in [
                    ("hit_rate_pct", row.hit_rate_pct),
                    ("wilson_low_pct", row.wilson_low_pct),
                    ("wilson_high_pct", row.wilson_high_pct),
                    ("avg_return_pct", row.avg_return_pct),
                    ("median_return_pct", row.median_return_pct),
                    ("best_return_pct", row.best_return_pct),
                    ("worst_return_pct", row.worst_return_pct),
                    ("mae_pct", row.mae_pct),
                ] {
                    out.push_str(&format!("      \"{key}\": {},\n", json_number(value)));
                }
                out.push_str(&format!(
                    "      \"status\": {}\n",
                    json_string(row.status.as_str())
                ));
                if index + 1 < self.rows.len() {
                    out.push_str("    },\n");
                } else {
                    out.push_str("    }\n");
                }
            }
            out.push_str("  ]\n");
        }
        out.push_str("}\n");
        out
    }

    /// Localized human-readable text table.
    pub fn to_text(&self, lang: BacktestLanguage) -> String {
        let labels = Labels::for_lang(lang);
        let horizons: Vec<String> = self.horizon_hours.iter().map(|h| h.to_string()).collect();
        let mut out = String::new();
        out.push_str(&format!("{}: {}\n", labels.generated_at, self.generated_at));
        out.push_str(&format!("{}: {}\n", labels.schema_version, SCHEMA_VERSION));
        out.push_str(&format!(
            "{}: {} s\n",
            labels.bar_interval, self.bar_interval_seconds
        ));
        out.push_str(&format!("{}: {} h\n", labels.step, self.step_hours));
        out.push_str(&format!("{}: {} h\n", labels.horizons, horizons.join(", ")));
        out.push('\n');
        if self.rows.is_empty() {
            out.push_str(labels.no_rows);
            out.push('\n');
            return out;
        }
        let header = format!(
            "{} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {}",
            labels.asset,
            labels.sample,
            labels.horizon,
            labels.threshold,
            labels.n,
            labels.hits,
            labels.hit_rate,
            labels.wilson,
            labels.returns,
            labels.median,
            labels.best,
            labels.worst,
            labels.mae,
            labels.status,
        );
        out.push_str(&header);
        out.push('\n');
        out.push_str(&"-".repeat(header.chars().count()));
        out.push('\n');
        for row in &self.rows {
            let sample = match (row.sample, lang) {
                (Sample::InSample, BacktestLanguage::En) => "in_sample",
                (Sample::OutOfSample, BacktestLanguage::En) => "out_of_sample",
                (Sample::InSample, BacktestLanguage::PtPt) => "amostra interna",
                (Sample::OutOfSample, BacktestLanguage::PtPt) => "amostra externa",
            };
            let status = match (row.status, lang) {
                (RowStatus::Ok, _) => "ok",
                (RowStatus::InsufficientSample, BacktestLanguage::En) => "insufficient_sample",
                (RowStatus::InsufficientSample, BacktestLanguage::PtPt) => "amostra insuficiente",
            };
            let pct = |value: Option<f64>| match value {
                Some(value) => format!("{value:.2}%"),
                None => "-".to_owned(),
            };
            let wilson = match (row.wilson_low_pct, row.wilson_high_pct) {
                (Some(low), Some(high)) => format!("{low:.2}-{high:.2}%"),
                _ => "-".to_owned(),
            };
            out.push_str(&format!(
                "{} | {} | {} h | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {}\n",
                row.asset,
                sample,
                row.horizon_hours,
                row.threshold,
                row.n,
                row.hits,
                pct(row.hit_rate_pct),
                wilson,
                pct(row.avg_return_pct),
                pct(row.median_return_pct),
                pct(row.best_return_pct),
                pct(row.worst_return_pct),
                pct(row.mae_pct),
                status,
            ));
        }
        out
    }
}

struct Labels {
    generated_at: &'static str,
    schema_version: &'static str,
    bar_interval: &'static str,
    step: &'static str,
    horizons: &'static str,
    no_rows: &'static str,
    asset: &'static str,
    sample: &'static str,
    horizon: &'static str,
    threshold: &'static str,
    n: &'static str,
    hits: &'static str,
    hit_rate: &'static str,
    wilson: &'static str,
    returns: &'static str,
    median: &'static str,
    best: &'static str,
    worst: &'static str,
    mae: &'static str,
    status: &'static str,
}

impl Labels {
    fn for_lang(lang: BacktestLanguage) -> Self {
        match lang {
            BacktestLanguage::En => Self {
                generated_at: "Generated at",
                schema_version: "Schema version",
                bar_interval: "Bar interval",
                step: "Step",
                horizons: "Horizons",
                no_rows: "No rows.",
                asset: "Asset",
                sample: "Sample",
                horizon: "Horizon",
                threshold: "Threshold",
                n: "n",
                hits: "Hits",
                hit_rate: "Hit rate",
                wilson: "Wilson 95%",
                returns: "Avg return",
                median: "Median",
                best: "Best",
                worst: "Worst",
                mae: "MAE",
                status: "Status",
            },
            BacktestLanguage::PtPt => Self {
                generated_at: "Gerado em",
                schema_version: "Versão do esquema",
                bar_interval: "Intervalo da barra",
                step: "Passo",
                horizons: "Horizontes",
                no_rows: "Sem linhas.",
                asset: "Ativo",
                sample: "Amostra",
                horizon: "Horizonte",
                threshold: "Limiar",
                n: "n",
                hits: "Acertos",
                hit_rate: "Taxa de acerto",
                wilson: "Wilson 95%",
                returns: "Retorno médio",
                median: "Mediana",
                best: "Melhor",
                worst: "Pior",
                mae: "MAE",
                status: "Estado",
            },
        }
    }
}

fn csv_number(value: Option<f64>) -> String {
    match value {
        Some(value) if value.is_finite() => format!("{value:.2}"),
        _ => String::new(),
    }
}

fn json_number(value: Option<f64>) -> String {
    match value {
        Some(value) if value.is_finite() => format!("{value:.2}"),
        _ => "null".to_owned(),
    }
}

fn csv_field(value: &str) -> String {
    if value.contains(['"', ',', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_owned()
    }
}

fn json_string(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            other => escaped.push(other),
        }
    }
    format!("\"{escaped}\"")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(asset: &str, ts: i64, close: f64) -> Bar {
        let spread = close * 0.001;
        Bar {
            asset: asset.to_owned(),
            interval_seconds: INTERVAL_1H,
            ts,
            open: Some(close - spread),
            high: Some(close + spread),
            low: Some(close - spread),
            close,
            adj_close: close,
            volume: Some(1000.0),
            currency: "USD".to_owned(),
            source: "test".to_owned(),
        }
    }

    /// Deterministic wave with an upward drift and hourly noise so both BUY
    /// and SELL signals appear and outcomes mix hits and misses.
    fn wave_series(asset: &str, count: usize, start_ts: i64) -> Vec<Bar> {
        let mut bars = Vec::with_capacity(count);
        let mut price = 100.0f64;
        for index in 0..count {
            let i = index as f64;
            let trend = (i * 0.42).sin() * 0.035 + (i * 0.11).cos() * 0.02 + 0.0007;
            price *= 1.0 + trend;
            bars.push(bar(asset, start_ts + index as i64 * INTERVAL_1H, price));
        }
        bars
    }

    fn series(asset: &str, bars: Vec<Bar>) -> AssetSeries {
        AssetSeries {
            asset: asset.to_owned(),
            bars,
        }
    }

    #[test]
    fn config_validates_step_and_horizons() {
        assert_eq!(BacktestConfig::default().step_hours, 24);
        assert_eq!(BacktestConfig::default().horizon_hours, vec![24]);
        assert_eq!(
            BacktestConfig::new(0, &[24]),
            Err(BacktestConfigError::StepOutOfRange(0))
        );
        assert_eq!(
            BacktestConfig::new(169, &[24]),
            Err(BacktestConfigError::StepOutOfRange(169))
        );
        assert_eq!(
            BacktestConfig::new(24, &[]),
            Err(BacktestConfigError::HorizonCount(0))
        );
        assert_eq!(
            BacktestConfig::new(24, &[1, 2, 3, 4]),
            Err(BacktestConfigError::HorizonCount(4))
        );
        assert_eq!(
            BacktestConfig::new(24, &[0]),
            Err(BacktestConfigError::HorizonOutOfRange(0))
        );
        assert_eq!(
            BacktestConfig::new(24, &[169]),
            Err(BacktestConfigError::HorizonOutOfRange(169))
        );
        let config = BacktestConfig::new(12, &[48, 4, 48]).unwrap();
        assert_eq!(config.horizon_hours, vec![4, 48]);
        assert_eq!(
            BacktestConfig::new(12, &[48, 4, 48, 24]),
            Err(BacktestConfigError::HorizonCount(4))
        );
        assert_eq!(BacktestConfig::new(168, &[168]).unwrap().step_hours, 168);
    }

    #[test]
    fn wilson_interval_matches_reference_values() {
        let (low, high) = wilson_interval(50, 100);
        assert!((low - 40.38).abs() < 0.05, "low {low}");
        assert!((high - 59.62).abs() < 0.05, "high {high}");
        let (low, high) = wilson_interval(0, 20);
        assert!((low - 0.0).abs() < 1e-9);
        assert!((high - 16.11).abs() < 0.1, "high {high}");
        assert_eq!(wilson_interval(0, 0), (0.0, 0.0));
    }

    #[test]
    fn flat_band_uses_atr_floor_and_fallback() {
        // Two candles: not enough for ATR -> fallback 0.25%.
        let bars = [bar("X", 0, 100.0), bar("X", 3600, 101.0)];
        let refs: Vec<&Bar> = bars.iter().collect();
        let prices = [100.0, 101.0];
        assert_eq!(flat_band_pct(&refs, &prices, 1), FLAT_BAND_FALLBACK_PCT);

        // Flat closes: ATR is 0, so the floor 0.10% applies.
        let flat: Vec<Bar> = (0..20).map(|i| bar("X", i * 3600, 100.0)).collect();
        let refs: Vec<&Bar> = flat.iter().collect();
        let prices = vec![100.0; 20];
        assert_eq!(flat_band_pct(&refs, &prices, 19), FLAT_BAND_FLOOR_PCT);

        // Wide ranges: 0.25 × ATR% above the floor.
        let wide: Vec<Bar> = (0..20)
            .map(|i| bar("X", i * 3600, 100.0 + i as f64))
            .collect();
        let refs: Vec<&Bar> = wide.iter().collect();
        let prices: Vec<f64> = wide.iter().map(|b| b.close).collect();
        let band = flat_band_pct(&refs, &prices, 19);
        assert!(band > FLAT_BAND_FLOOR_PCT, "band {band}");
        assert!(band < 1.0, "band {band}");
    }

    #[test]
    fn threshold_and_hit_rules() {
        let buy = Point {
            entry_ts: 0,
            exit_ts: 3600,
            return_pct: 0.5,
            adverse_pct: 0.0,
            score: 2,
            band_pct: 0.25,
            sample: Some(Sample::InSample),
        };
        let sell = Point {
            score: -3,
            return_pct: -0.2,
            ..buy.clone()
        };
        let hold = Point {
            score: 0,
            return_pct: 1.0,
            ..buy.clone()
        };
        assert!(buy.directional(1) && buy.directional(2) && !buy.directional(3));
        assert!(sell.directional(3));
        assert!(!hold.directional(1));
        assert!(buy.hit());
        assert!(!sell.hit(), "SELL with -0.2% is inside the 0.25% band");
        let edge = Point {
            return_pct: 0.25,
            ..buy.clone()
        };
        assert!(!edge.hit(), "equal to the band is not a hit");
        let deep = Point {
            return_pct: -0.26,
            ..sell.clone()
        };
        assert!(deep.hit());
    }

    #[test]
    fn grid_skips_until_signal_history_and_dedupes_bars() {
        let mut bars = wave_series("W", 40, 0);
        // Duplicate an existing timestamp: it must count once.
        bars.insert(10, bars[10].clone());
        // Non-1h bars must be ignored.
        let mut daily = bar("W", 50 * 3600, 999.0);
        daily.interval_seconds = crate::INTERVAL_1D;
        bars.push(daily);
        let config = BacktestConfig::new(1, &[1]).unwrap();
        let points = asset_points(&bars, &config, 1);
        // Entry grid starts at first_ts + 1h = 3600 (index 1), but the first
        // 20 entries do not yet have 21 bars of history.
        assert!(!points.is_empty());
        assert_eq!(points[0].entry_ts, 20 * INTERVAL_1H);
        for pair in points.windows(2) {
            assert!(pair[1].entry_ts > pair[0].entry_ts);
        }
        assert_eq!(points.len(), 40 - 20 - 1);
        assert!(points.iter().all(|p| p.exit_ts == p.entry_ts + INTERVAL_1H));
    }

    #[test]
    fn split_never_crosses_outcome_windows() {
        let bars = wave_series("W", 600, 7 * INTERVAL_1H);
        let config = BacktestConfig::new(1, &[24]).unwrap();
        let points = asset_points(&bars, &config, 24);
        let first_ts = bars[0].ts;
        let last_ts = bars[bars.len() - 1].ts;
        let split_ts = first_ts + (last_ts - first_ts) * SPLIT_IN_SAMPLE_TENTHS / 10;
        let mut crossed = 0;
        for point in &points {
            match point.sample {
                Some(Sample::InSample) => assert!(point.exit_ts <= split_ts),
                Some(Sample::OutOfSample) => assert!(point.entry_ts >= split_ts),
                None => {
                    assert!(point.entry_ts < split_ts && point.exit_ts > split_ts);
                    crossed += 1;
                }
            }
        }
        // With a 1 h grid and a 24 h horizon, at most 24 windows can straddle
        // the split; those points are dropped from every row.
        assert!((1..=24).contains(&crossed), "crossed {crossed}");
        assert!(points.iter().any(|p| p.sample == Some(Sample::InSample)));
        assert!(points.iter().any(|p| p.sample == Some(Sample::OutOfSample)));
    }

    #[test]
    fn short_series_yields_insufficient_rows_with_null_metrics() {
        let sparse = series("S", wave_series("S", 80, 0));
        let config = BacktestConfig::new(1, &[24]).unwrap();
        let rows = run(&[sparse], &config);
        // 80 bars -> ~57 entries; out-of-sample has too few directional points.
        let out_row = rows
            .iter()
            .find(|r| r.asset == "S" && r.sample == Sample::OutOfSample && r.threshold == 1)
            .expect("out-of-sample row");
        assert_eq!(out_row.status, RowStatus::InsufficientSample);
        assert!(out_row.n < MIN_DIRECTIONAL_POINTS);
        assert!(out_row.hit_rate_pct.is_none());
        assert!(out_row.avg_return_pct.is_none());
        assert!(out_row.mae_pct.is_none());
        assert!(out_row.wilson_low_pct.is_none());
        let all = rows
            .iter()
            .find(|r| r.asset == "ALL" && r.threshold == 1)
            .expect("ALL row");
        assert_eq!(all.status, RowStatus::InsufficientSample);
        assert_eq!(all.n, 0);
        assert_eq!(rows.iter().filter(|r| r.asset == "ALL").count(), 3);
        assert!(
            rows.iter()
                .filter(|r| r.asset == "ALL")
                .all(|r| r.sample == Sample::OutOfSample)
        );
    }

    #[test]
    fn long_series_metrics_and_all_pool_are_consistent() {
        let a = series("AAA", wave_series("AAA", 600, 0));
        let b = series("BBB", wave_series("BBB", 500, 0));
        let short = series("CCC", wave_series("CCC", 60, 0));
        let config = BacktestConfig::new(1, &[4, 1]).unwrap();
        let rows = run(&[b.clone(), short, a], &config);

        // Order: asset key, sample (in-sample first), horizon ascending, threshold.
        let keys: Vec<(String, Sample, i64, i8)> = rows
            .iter()
            .filter(|r| r.asset != "ALL")
            .map(|r| (r.asset.clone(), r.sample, r.horizon_hours, r.threshold))
            .collect();
        let mut sorted = keys.clone();
        sorted.sort();
        assert_eq!(keys, sorted);
        assert_eq!(rows.last().map(|r| r.asset.as_str()), Some("ALL"));

        let valid: Vec<&BacktestRow> = rows
            .iter()
            .filter(|r| r.asset != "ALL" && r.sample == Sample::OutOfSample)
            .filter(|r| r.status == RowStatus::Ok)
            .collect();
        assert!(!valid.is_empty());
        for (horizon, threshold) in [(1, 1i8), (1, 2), (1, 3), (4, 1), (4, 2), (4, 3)] {
            let all = rows
                .iter()
                .find(|r| {
                    r.asset == "ALL" && r.horizon_hours == horizon && r.threshold == threshold
                })
                .expect("ALL row");
            let members: Vec<&&BacktestRow> = valid
                .iter()
                .filter(|r| r.horizon_hours == horizon && r.threshold == threshold)
                .collect();
            assert_eq!(
                all.n,
                members.iter().map(|r| r.n).sum::<usize>(),
                "ALL pools only valid out-of-sample rows"
            );
            assert_eq!(all.hits, members.iter().map(|r| r.hits).sum::<usize>());
            let avg: f64 = members
                .iter()
                .map(|r| r.avg_return_pct.unwrap() * r.n as f64)
                .sum::<f64>()
                / all.n as f64;
            assert!((all.avg_return_pct.unwrap() - avg).abs() < 1e-9);
        }

        let row = rows
            .iter()
            .find(|r| r.asset == "AAA" && r.sample == Sample::InSample && r.threshold == 1)
            .expect("AAA in-sample row");
        if row.status == RowStatus::Ok {
            let pct = row.hit_rate_pct.unwrap();
            assert!((pct - row.hits as f64 / row.n as f64 * 100.0).abs() < 1e-9);
            assert!(row.wilson_low_pct.unwrap() <= pct);
            assert!(pct <= row.wilson_high_pct.unwrap());
            assert!(row.worst_return_pct.unwrap() <= row.best_return_pct.unwrap());
            assert!(row.avg_return_pct.unwrap() >= row.worst_return_pct.unwrap());
            assert!(row.avg_return_pct.unwrap() <= row.best_return_pct.unwrap());
            assert!(row.mae_pct.unwrap() >= 0.0);
        }
        // CCC has too few out-of-sample points and is never pooled.
        assert!(rows.iter().all(|r| {
            !(r.asset == "CCC" && r.sample == Sample::OutOfSample && r.status == RowStatus::Ok)
        }));
    }

    #[test]
    fn median_uses_middle_or_mean_of_two_and_mae_averages() {
        let make = |ret: f64, adverse: f64| Point {
            entry_ts: 0,
            exit_ts: 0,
            return_pct: ret,
            adverse_pct: adverse,
            score: 1,
            band_pct: 0.1,
            sample: Some(Sample::InSample),
        };
        let points = [
            make(-1.0, 2.0),
            make(0.5, 0.0),
            make(3.0, 0.5),
            make(1.0, 1.5),
        ];
        let refs: Vec<&Point> = points.iter().collect();
        let metrics = Metrics::from_points(&refs).unwrap();
        assert_eq!(metrics.n, 4);
        assert_eq!(metrics.hits, 3);
        assert!((metrics.median_return_pct - 0.75).abs() < 1e-9);
        assert!((metrics.avg_return_pct - 0.875).abs() < 1e-9);
        assert!((metrics.best_return_pct - 3.0).abs() < 1e-9);
        assert!((metrics.worst_return_pct + 1.0).abs() < 1e-9);
        assert!((metrics.mae_pct - 1.0).abs() < 1e-9);
    }

    #[test]
    fn csv_and_json_are_stable_and_cover_all_fields() {
        let rows = vec![
            BacktestRow {
                horizon_hours: 24,
                threshold: 1,
                asset: "BTC".to_owned(),
                sample: Sample::InSample,
                n: 25,
                hits: 13,
                hit_rate_pct: Some(52.0),
                wilson_low_pct: Some(33.45),
                wilson_high_pct: Some(69.96),
                avg_return_pct: Some(0.123456),
                median_return_pct: Some(0.2),
                best_return_pct: Some(3.4),
                worst_return_pct: Some(-2.1),
                mae_pct: Some(0.98),
                status: RowStatus::Ok,
            },
            BacktestRow {
                horizon_hours: 24,
                threshold: 2,
                asset: "ALL".to_owned(),
                sample: Sample::OutOfSample,
                n: 7,
                hits: 2,
                hit_rate_pct: None,
                wilson_low_pct: None,
                wilson_high_pct: None,
                avg_return_pct: None,
                median_return_pct: None,
                best_return_pct: None,
                worst_return_pct: None,
                mae_pct: None,
                status: RowStatus::InsufficientSample,
            },
        ];
        let config = BacktestConfig::new(24, &[24]).unwrap();
        let report = BacktestReport::new(&config, rows, "2026-12-30T12:00:00Z".to_owned());
        let csv = report.to_csv();
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].starts_with("schema_version,generated_at,bar_interval_seconds,"));
        assert!(
            lines[1].starts_with("1,2026-12-30T12:00:00Z,3600,24,24,1,BTC,in_sample,25,13,52.00,")
        );
        assert!(lines[1].ends_with(",0.12,0.20,3.40,-2.10,0.98,ok"));
        assert!(lines[2].contains(",ALL,out_of_sample,7,2,,,,,,,,,insufficient_sample"));

        let json = report.to_json();
        assert!(json.starts_with("{\n  \"schema_version\": 1,\n"));
        assert!(json.contains("\"generated_at\": \"2026-12-30T12:00:00Z\""));
        assert!(json.contains("\"bar_interval_seconds\": 3600"));
        assert!(json.contains("\"step_hours\": 24"));
        assert!(json.contains("\"horizon_hours\": [24]"));
        for key in [
            "horizon_hours",
            "threshold",
            "asset",
            "sample",
            "n",
            "hits",
            "hit_rate_pct",
            "wilson_low_pct",
            "wilson_high_pct",
            "avg_return_pct",
            "median_return_pct",
            "best_return_pct",
            "worst_return_pct",
            "mae_pct",
            "status",
        ] {
            assert!(json.contains(&format!("\"{key}\":")), "missing {key}");
        }
        assert!(json.contains("\"hit_rate_pct\": null"));
        assert_eq!(json, report.to_json());
        assert_eq!(csv, report.to_csv());

        let text_en = report.to_text(BacktestLanguage::En);
        assert!(text_en.contains("Asset | Sample | Horizon"));
        assert!(text_en.contains("BTC | in_sample | 24 h | 1 | 25 | 13 | 52.00% | 33.45-69.96%"));
        assert!(text_en.contains("insufficient_sample"));
        let text_pt = report.to_text(BacktestLanguage::PtPt);
        assert!(text_pt.contains("Ativo | Amostra | Horizonte"));
        assert!(text_pt.contains("amostra interna"));
        assert!(text_pt.contains("amostra insuficiente"));
    }

    #[test]
    fn empty_report_has_valid_output() {
        let config = BacktestConfig::default();
        let report = BacktestReport::new(&config, Vec::new(), "2026-12-30T12:00:00Z".to_owned());
        assert_eq!(report.to_csv().lines().count(), 1);
        assert!(report.to_json().contains("\"rows\": []"));
        assert!(report.to_text(BacktestLanguage::En).contains("No rows."));
        assert!(
            report
                .to_text(BacktestLanguage::PtPt)
                .contains("Sem linhas.")
        );
    }

    #[test]
    fn adj_close_wins_over_close_and_bad_bars_are_skipped() {
        let mut bars = wave_series("W", 40, 0);
        bars[0].adj_close = 0.0;
        bars[5].close = f64::NAN;
        bars[5].adj_close = f64::NAN;
        let config = BacktestConfig::new(1, &[1]).unwrap();
        // A non-positive adjusted close falls back to close; a NaN bar drops
        // the whole series rather than mixing prices.
        assert!(asset_points(&bars, &config, 1).is_empty());
        bars[5] = bar("W", 5 * INTERVAL_1H, 100.0);
        bars[5].adj_close = 50.0;
        let points = asset_points(&bars, &config, 1);
        assert!(!points.is_empty());
    }
}
