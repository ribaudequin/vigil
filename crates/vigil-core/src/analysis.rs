//! Pure technical indicators and the explainable composite signal.
//!
//! Formulas match the Python reference (`dashboard-crypto-stocks`) on purpose:
//! EMA seeded with the first value, simple-average RSI and ATR (not Wilder),
//! a 21-bar signal window, MACD over the last 34 bars and Bollinger over the
//! last 20 bars. Outputs are finite values or `None`; NaN/Infinity never leaves
//! this module.

use serde::{Deserialize, Serialize};

/// RSI lookback in bars.
pub const RSI_PERIOD: usize = 14;
/// Fast EMA period.
pub const EMA_FAST: usize = 9;
/// Slow EMA period.
pub const EMA_SLOW: usize = 21;
/// Composite signal window in bars.
pub const SIGNAL_WINDOW: usize = EMA_SLOW;
/// Minimum history for the composite signal.
pub const MIN_HISTORY: usize = SIGNAL_WINDOW;
/// RSI oversold threshold.
pub const RSI_OVERSOLD: f64 = 30.0;
/// RSI overbought threshold.
pub const RSI_OVERBOUGHT: f64 = 70.0;
/// Absolute score that turns HOLD into BUY/SELL.
pub const SCORE_THRESHOLD: i8 = 2;
/// MACD fast EMA period.
pub const MACD_FAST: usize = 12;
/// MACD slow EMA period.
pub const MACD_SLOW: usize = 26;
/// MACD signal EMA period.
pub const MACD_SIGNAL: usize = 9;
/// Minimum bars for MACD: slow + signal - 1.
pub const MACD_MIN_HISTORY: usize = MACD_SLOW + MACD_SIGNAL - 1;
/// Bollinger middle band period.
pub const BOLLINGER_PERIOD: usize = 20;
/// Bollinger standard deviation multiplier.
pub const BOLLINGER_STDDEV: f64 = 2.0;
/// Minimum bars for Bollinger bands.
pub const BOLLINGER_MIN_HISTORY: usize = BOLLINGER_PERIOD;
/// ATR lookback in bars (14 true ranges need 15 closes).
pub const ATR_PERIOD: usize = 14;
/// Minimum bars for ATR.
pub const ATR_MIN_HISTORY: usize = ATR_PERIOD + 1;

/// Composite signal label.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SignalLabel {
    /// Score >= +2.
    Buy,
    /// Score <= -2.
    Sell,
    /// Score between -1 and +1.
    Hold,
}

impl SignalLabel {
    /// Stable English label used by the CLI and logs.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Buy => "BUY",
            Self::Sell => "SELL",
            Self::Hold => "HOLD",
        }
    }
}

/// Which factor a [`SignalFactor`] describes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FactorKey {
    /// RSI(14) factor.
    Rsi,
    /// EMA(9) vs EMA(21) factor.
    Ema,
    /// Last 20% of the window momentum factor.
    Momentum,
    /// Last vs first close of the window trend factor.
    Trend,
}

/// Descriptive state of one signal factor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FactorState {
    /// RSI below 30.
    Oversold,
    /// RSI above 70.
    Overbought,
    /// RSI between 30 and 70.
    Neutral,
    /// Positive direction.
    Up,
    /// Negative direction.
    Down,
    /// Zero direction.
    Flat,
}

/// One explainable contribution to the composite signal.
#[derive(Clone, Debug, PartialEq)]
pub struct SignalFactor {
    /// Factor identifier.
    pub key: FactorKey,
    /// Factor value: RSI, EMA gap %, momentum % or trend %.
    pub value: f64,
    /// Contribution to the score: -1, 0 or +1.
    pub contribution: i8,
    /// Descriptive state.
    pub state: FactorState,
    /// Bars used by the factor when it is a lookback (momentum, trend).
    pub bars: Option<usize>,
}

/// Composite technical signal for one asset.
#[derive(Clone, Debug, PartialEq)]
pub struct CompositeSignal {
    /// Buy, sell or hold.
    pub label: SignalLabel,
    /// Sum of the four factor contributions (-4..=+4).
    pub score: i8,
    /// Factor contributions in a fixed order: RSI, EMA, momentum, trend.
    pub factors: [SignalFactor; 4],
    /// Number of factors that agree with the score direction (0 counts neutral).
    pub agreement: u8,
    /// Score that moves BUY/SELL to HOLD; `None` while the label is HOLD.
    pub next_change_score: Option<i8>,
}

impl CompositeSignal {
    /// Look up one factor by key.
    pub fn factor(&self, key: FactorKey) -> Option<&SignalFactor> {
        self.factors.iter().find(|factor| factor.key == key)
    }
}

/// MACD line, signal line and histogram over the last 34 bars.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MacdResult {
    /// EMA(12) minus EMA(26).
    pub macd: f64,
    /// EMA(9) of the MACD line.
    pub signal: f64,
    /// MACD line minus signal line.
    pub histogram: f64,
    /// Histogram as a percent of the latest close, when the close is non-zero.
    pub histogram_pct: Option<f64>,
}

/// Bollinger middle, upper and lower bands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bollinger {
    /// 20-bar simple moving average.
    pub mid: f64,
    /// Middle band plus k population standard deviations.
    pub upper: f64,
    /// Middle band minus k population standard deviations.
    pub lower: f64,
}

/// ATR as a percent of close, with whether OHLC was complete.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AtrResult {
    /// ATR divided by the latest close, in percent.
    pub value_percent: f64,
    /// True when the close-to-close proxy was used.
    pub is_proxy: bool,
}

/// One analysis bar: close used by indicators plus optional high/low.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Candle {
    /// High price; `None` for close-only crypto bars.
    pub high: Option<f64>,
    /// Low price; `None` for close-only crypto bars.
    pub low: Option<f64>,
    /// Close (or split-adjusted close) used by every indicator.
    pub close: f64,
}

impl Candle {
    /// Close-only bar (crypto snapshot bars).
    pub const fn close_only(close: f64) -> Self {
        Self {
            high: None,
            low: None,
            close,
        }
    }

    /// Bar with high and low for a true-range ATR.
    pub const fn with_high_low(high: f64, low: f64, close: f64) -> Self {
        Self {
            high: Some(high),
            low: Some(low),
            close,
        }
    }
}

/// Shared indicator set for the table, cards, detail view and alerts.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct IndicatorSet {
    /// Composite signal over the last 21 bars.
    pub signal: Option<CompositeSignal>,
    /// RSI(14).
    pub rsi: Option<f64>,
    /// `(EMA9 - EMA21) / EMA21 * 100`, requires 21 bars.
    pub ema_gap: Option<f64>,
    /// MACD 12/26/9 over the last 34 bars.
    pub macd: Option<MacdResult>,
    /// Bollinger 20, k = 2.
    pub bollinger: Option<Bollinger>,
    /// ATR(14) percent, true or proxy.
    pub atr: Option<AtrResult>,
}

/// Count the bars that have closed at `now_ts`.
///
/// `timestamps` are ascending bar open times in Unix seconds and all bars have
/// the same `interval_seconds`; a bar closes at `ts + interval_seconds`. The
/// returned length excludes the still-forming bar; use it to slice the bars
/// before calling the indicators.
pub fn completed_len(timestamps: &[i64], interval_seconds: i64, now_ts: i64) -> usize {
    if interval_seconds <= 0 {
        return 0;
    }
    timestamps
        .iter()
        .take_while(|&&ts| ts.saturating_add(interval_seconds) <= now_ts)
        .count()
}

fn ema_series(values: &[f64], period: usize) -> Vec<f64> {
    let multiplier = 2.0 / (period as f64 + 1.0);
    let mut result = values[0];
    let mut series = Vec::with_capacity(values.len());
    series.push(result);
    for &value in &values[1..] {
        result = value * multiplier + result * (1.0 - multiplier);
        series.push(result);
    }
    series
}

/// Latest exponential moving average, seeded with the first value.
pub fn ema(values: &[f64], period: usize) -> Option<f64> {
    if period == 0 || values.is_empty() || values.iter().any(|value| !value.is_finite()) {
        return None;
    }
    ema_series(values, period)
        .last()
        .copied()
        .filter(|value| value.is_finite())
}

fn rsi_from_totals(gains: f64, losses: f64, period: usize) -> Option<f64> {
    let avg_gain = gains / period as f64;
    let avg_loss = losses / period as f64;
    let value = if avg_loss == 0.0 {
        if avg_gain > 0.0 { 100.0 } else { 50.0 }
    } else {
        let rs = avg_gain / avg_loss;
        100.0 - 100.0 / (1.0 + rs)
    };
    value.is_finite().then_some(value)
}

/// Simple-average RSI over the last `period` price changes.
///
/// Returns `None` with fewer than `period + 1` values. A window without losses
/// gives 100 when there are gains and 50 when flat.
pub fn rsi(values: &[f64], period: usize) -> Option<f64> {
    if period == 0 || values.len() < period + 1 {
        return None;
    }
    let window = &values[values.len() - period - 1..];
    if window.iter().any(|value| !value.is_finite()) {
        return None;
    }
    let mut gains = 0.0;
    let mut losses = 0.0;
    for pair in window.windows(2) {
        let delta = pair[1] - pair[0];
        if delta > 0.0 {
            gains += delta;
        } else if delta < 0.0 {
            losses -= delta;
        }
    }
    rsi_from_totals(gains, losses, period)
}

fn direction(value: f64) -> i8 {
    if value > 0.0 {
        1
    } else if value < 0.0 {
        -1
    } else {
        0
    }
}

fn direction_state(contribution: i8) -> FactorState {
    match contribution {
        1 => FactorState::Up,
        -1 => FactorState::Down,
        _ => FactorState::Flat,
    }
}

/// Percent distance of EMA(9) above/below EMA(21); requires 21 values.
pub fn ema_gap_percent(history: &[f64]) -> Option<f64> {
    if history.len() < MIN_HISTORY {
        return None;
    }
    let slow = ema(history, EMA_SLOW)?;
    if slow == 0.0 {
        return None;
    }
    let fast = ema(history, EMA_FAST)?;
    let gap = (fast - slow) / slow * 100.0;
    gap.is_finite().then_some(gap)
}

/// Count factors that agree with the score direction (0 counts neutral).
fn signal_agreement(factors: &[SignalFactor], score: i8) -> u8 {
    let count = if score > 0 {
        factors
            .iter()
            .filter(|factor| factor.contribution > 0)
            .count()
    } else if score < 0 {
        factors
            .iter()
            .filter(|factor| factor.contribution < 0)
            .count()
    } else {
        factors
            .iter()
            .filter(|factor| factor.contribution == 0)
            .count()
    };
    count as u8
}

/// Score that moves BUY/SELL to HOLD; `None` while the label is HOLD.
fn next_signal_change(score: i8) -> Option<i8> {
    if score >= SCORE_THRESHOLD {
        Some(SCORE_THRESHOLD - 1)
    } else if score <= -SCORE_THRESHOLD {
        Some(-(SCORE_THRESHOLD - 1))
    } else {
        None
    }
}

/// Composite signal over the last 21 bars, or `None` with too little data.
///
/// Only the last [`SIGNAL_WINDOW`] closes are used so the score is stable across
/// the table, cards, detail view, alerts and backtest.
pub fn technical_signal(history: &[f64]) -> Option<CompositeSignal> {
    if history.len() < MIN_HISTORY {
        return None;
    }
    let window = &history[history.len() - SIGNAL_WINDOW..];
    if window.iter().any(|value| !value.is_finite()) {
        return None;
    }
    let rsi_value = rsi(window, RSI_PERIOD)?;
    let (rsi_contribution, rsi_state) = if rsi_value < RSI_OVERSOLD {
        (1, FactorState::Oversold)
    } else if rsi_value > RSI_OVERBOUGHT {
        (-1, FactorState::Overbought)
    } else {
        (0, FactorState::Neutral)
    };

    let fast_ema = ema(window, EMA_FAST)?;
    let slow_ema = ema(window, EMA_SLOW)?;
    let ema_contribution = direction(fast_ema - slow_ema);
    let ema_gap = if slow_ema == 0.0 {
        0.0
    } else {
        (fast_ema - slow_ema) / slow_ema * 100.0
    };
    if !ema_gap.is_finite() {
        return None;
    }

    let lookback = (window.len() / 5).max(1);
    let last = window[window.len() - 1];
    let base = window[window.len() - 1 - lookback];
    let momentum_change = if base == 0.0 {
        0.0
    } else {
        (last - base) / base
    };
    let momentum_contribution = direction(momentum_change);
    let momentum_value = momentum_change * 100.0;

    let trend_contribution = direction(last - window[0]);
    let trend_change = if window[0] == 0.0 {
        0.0
    } else {
        (last - window[0]) / window[0]
    };
    let trend_value = trend_change * 100.0;
    if !momentum_value.is_finite() || !trend_value.is_finite() {
        return None;
    }

    let factors = [
        SignalFactor {
            key: FactorKey::Rsi,
            value: rsi_value,
            contribution: rsi_contribution,
            state: rsi_state,
            bars: None,
        },
        SignalFactor {
            key: FactorKey::Ema,
            value: ema_gap,
            contribution: ema_contribution,
            state: direction_state(ema_contribution),
            bars: None,
        },
        SignalFactor {
            key: FactorKey::Momentum,
            value: momentum_value,
            contribution: momentum_contribution,
            state: direction_state(momentum_contribution),
            bars: Some(lookback),
        },
        SignalFactor {
            key: FactorKey::Trend,
            value: trend_value,
            contribution: trend_contribution,
            state: direction_state(trend_contribution),
            bars: Some(window.len()),
        },
    ];
    let score: i8 = factors.iter().map(|factor| factor.contribution).sum();
    let label = if score >= SCORE_THRESHOLD {
        SignalLabel::Buy
    } else if score <= -SCORE_THRESHOLD {
        SignalLabel::Sell
    } else {
        SignalLabel::Hold
    };
    Some(CompositeSignal {
        label,
        score,
        agreement: signal_agreement(&factors, score),
        next_change_score: next_signal_change(score),
        factors,
    })
}

/// MACD 12/26/9 over the last 34 bars, or `None` below that minimum.
///
/// EMA fast/slow are seeded with the first close of the 34-bar window; the
/// signal line is EMA(9) over the MACD values, seeded with the first one.
pub fn macd(closes: &[f64], fast: usize, slow: usize, signal: usize) -> Option<MacdResult> {
    if fast == 0 || slow == 0 || signal == 0 {
        return None;
    }
    let required = slow.checked_add(signal)? - 1;
    if closes.len() < required {
        return None;
    }
    let window = &closes[closes.len() - required..];
    if window.iter().any(|value| !value.is_finite()) {
        return None;
    }
    let fast_values = ema_series(window, fast);
    let slow_values = ema_series(window, slow);
    let macd_values: Vec<f64> = fast_values
        .iter()
        .zip(&slow_values)
        .map(|(fast_value, slow_value)| fast_value - slow_value)
        .collect();
    let signal_values = ema_series(&macd_values, signal);
    let line = *macd_values.last()?;
    let signal_line = *signal_values.last()?;
    let histogram = line - signal_line;
    if !line.is_finite() || !signal_line.is_finite() || !histogram.is_finite() {
        return None;
    }
    let last_close = *window.last()?;
    let histogram_pct = if last_close == 0.0 {
        None
    } else {
        let pct = histogram / last_close * 100.0;
        pct.is_finite().then_some(pct)
    };
    Some(MacdResult {
        macd: line,
        signal: signal_line,
        histogram,
        histogram_pct,
    })
}

/// Bollinger bands over the last `period` closes using population standard deviation.
pub fn bollinger(closes: &[f64], period: usize, k: f64) -> Option<Bollinger> {
    if period == 0 || closes.len() < period || !k.is_finite() {
        return None;
    }
    let window = &closes[closes.len() - period..];
    if window.iter().any(|value| !value.is_finite()) {
        return None;
    }
    let mid = window.iter().sum::<f64>() / period as f64;
    let variance = window
        .iter()
        .map(|value| {
            let delta = value - mid;
            delta * delta
        })
        .sum::<f64>()
        / period as f64;
    let deviation = variance.sqrt();
    let upper = mid + k * deviation;
    let lower = mid - k * deviation;
    if !mid.is_finite() || !upper.is_finite() || !lower.is_finite() {
        return None;
    }
    Some(Bollinger { mid, upper, lower })
}

fn has_true_range(bar: &Candle) -> bool {
    matches!((bar.high, bar.low), (Some(high), Some(low)) if high.is_finite() && low.is_finite())
}

/// ATR(14) as a percent of close, or `None` with fewer than 15 bars.
///
/// With high and low present in all 15 bars, it is the simple average of the
/// last 14 true ranges. Otherwise it is the simple average of the absolute
/// close changes and is flagged as a proxy.
pub fn atr_percent(bars: &[Candle], period: usize) -> Option<AtrResult> {
    if period == 0 {
        return None;
    }
    let required = period.checked_add(1)?;
    if bars.len() < required {
        return None;
    }
    let window = &bars[bars.len() - required..];
    let closes: Vec<f64> = window.iter().map(|bar| bar.close).collect();
    if closes.iter().any(|value| !value.is_finite()) {
        return None;
    }
    let last_close = *closes.last()?;
    if last_close == 0.0 {
        return None;
    }
    let complete_ohlc = window.iter().all(has_true_range);
    let average = if complete_ohlc {
        let mut total = 0.0;
        for (previous_close, bar) in closes.iter().zip(window.iter().skip(1)) {
            let high = bar.high?;
            let low = bar.low?;
            let range = (high - low)
                .max((high - previous_close).abs())
                .max((low - previous_close).abs());
            if !range.is_finite() {
                return None;
            }
            total += range;
        }
        total / period as f64
    } else {
        let mut total = 0.0;
        for pair in closes.windows(2) {
            total += (pair[1] - pair[0]).abs();
        }
        if !total.is_finite() {
            return None;
        }
        total / period as f64
    };
    let value_percent = average / last_close * 100.0;
    value_percent.is_finite().then_some(AtrResult {
        value_percent,
        is_proxy: !complete_ohlc,
    })
}

/// Compute the shared indicator set from completed bars without panicking.
pub fn compute_indicators(bars: &[Candle]) -> IndicatorSet {
    let closes: Vec<f64> = bars.iter().map(|bar| bar.close).collect();
    IndicatorSet {
        signal: technical_signal(&closes),
        rsi: rsi(&closes, RSI_PERIOD),
        ema_gap: ema_gap_percent(&closes),
        macd: macd(&closes, MACD_FAST, MACD_SLOW, MACD_SIGNAL),
        bollinger: bollinger(&closes, BOLLINGER_PERIOD, BOLLINGER_STDDEV),
        atr: atr_percent(bars, ATR_PERIOD),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(actual: f64, expected: f64) {
        let tolerance = 1e-9 * expected.abs().max(1.0);
        assert!(
            (actual - expected).abs() <= tolerance,
            "actual {actual} expected {expected}"
        );
    }

    fn close_only_candles(closes: &[f64]) -> Vec<Candle> {
        closes
            .iter()
            .map(|&close| Candle::close_only(close))
            .collect()
    }

    fn ohlc_spread_candles(closes: &[f64]) -> Vec<Candle> {
        closes
            .iter()
            .map(|&close| Candle::with_high_low(close + 2.0, close - 1.0, close))
            .collect()
    }

    #[test]
    fn ema_matches_reference_vectors() {
        assert_close(ema(&[5.0; 10], 9).expect("ema"), 5.0);
        let rising: Vec<f64> = (0..30).map(|i| 100.0 + f64::from(i) * 2.0).collect();
        assert_close(ema(&rising, 9).expect("ema9"), 150.01237940039286);
        assert_close(ema(&rising, 21).expect("ema21"), 139.26078817262567);
        let mixed = [
            10.0, 11.0, 10.5, 11.5, 12.0, 11.5, 12.5, 13.0, 12.5, 13.5, 14.0, 13.5, 14.5, 15.0,
            14.5,
        ];
        assert_close(ema(&mixed, 9).expect("ema mixed"), 13.659095059087365);
        assert_eq!(ema(&[], 9), None);
        assert_eq!(ema(&rising, 0), None);
        assert_eq!(ema(&[1.0, f64::NAN], 9), None);
    }

    #[test]
    fn rsi_matches_reference_vectors() {
        let rising: Vec<f64> = (1..20).map(f64::from).collect();
        let falling: Vec<f64> = (2..21).rev().map(f64::from).collect();
        assert_close(rsi(&rising, 14).expect("rsi rising"), 100.0);
        assert_close(rsi(&falling, 14).expect("rsi falling"), 0.0);
        assert_close(rsi(&[10.0; 20], 14).expect("rsi flat"), 50.0);
        let mixed = [
            10.0, 11.0, 10.5, 11.5, 12.0, 11.5, 12.5, 13.0, 12.5, 13.5, 14.0, 13.5, 14.5, 15.0,
            14.5,
        ];
        assert_close(rsi(&mixed, 14).expect("rsi mixed"), 73.68421052631578);
        assert_eq!(rsi(&[1.0; 14], 14), None);
        assert_eq!(rsi(&[], 14), None);
        assert_eq!(rsi(&rising, 0), None);
        assert_eq!(rsi(&[1.0, 2.0, f64::NAN], 1), None);
    }

    #[test]
    fn ema_gap_percent_matches_reference() {
        let rising: Vec<f64> = (0..30).map(|i| 100.0 + f64::from(i) * 2.0).collect();
        let falling: Vec<f64> = (0..30).map(|i| 200.0 - f64::from(i) * 2.0).collect();
        assert_close(
            ema_gap_percent(&rising).expect("rising gap"),
            7.7204727682854095,
        );
        assert_close(
            ema_gap_percent(&falling).expect("falling gap"),
            -6.688841574832229,
        );
        assert_close(ema_gap_percent(&[100.0; 25]).expect("flat gap"), 0.0);
        assert_eq!(ema_gap_percent(&[100.0; 20]), None);
        assert_eq!(ema_gap_percent(&[0.0; 25]), None);
        assert_eq!(ema_gap_percent(&[f64::NAN; 21]), None);
    }

    #[test]
    fn signal_matches_reference_vectors() {
        let rising: Vec<f64> = (0..30).map(|i| 100.0 + f64::from(i) * 2.0).collect();
        let signal = technical_signal(&rising).expect("rising signal");
        assert_eq!(signal.label, SignalLabel::Buy);
        assert_eq!(signal.label.as_str(), "BUY");
        assert_eq!(signal.score, 2);
        assert_eq!(signal.agreement, 3);
        assert_eq!(signal.next_change_score, Some(1));
        assert_eq!(signal.factors.len(), 4);
        let rsi_factor = signal.factor(FactorKey::Rsi).expect("rsi factor");
        assert_close(rsi_factor.value, 100.0);
        assert_eq!(rsi_factor.contribution, -1);
        assert_eq!(rsi_factor.state, FactorState::Overbought);
        assert_eq!(rsi_factor.bars, None);
        let ema_factor = signal.factor(FactorKey::Ema).expect("ema factor");
        assert_close(ema_factor.value, 6.468876596079248);
        assert_eq!(ema_factor.contribution, 1);
        assert_eq!(ema_factor.state, FactorState::Up);
        let momentum_factor = signal.factor(FactorKey::Momentum).expect("momentum");
        assert_close(momentum_factor.value, 5.333333333333334);
        assert_eq!(momentum_factor.contribution, 1);
        assert_eq!(momentum_factor.bars, Some(4));
        let trend_factor = signal.factor(FactorKey::Trend).expect("trend");
        assert_close(trend_factor.value, 33.89830508474576);
        assert_eq!(trend_factor.contribution, 1);
        assert_eq!(trend_factor.bars, Some(21));

        let falling: Vec<f64> = (0..30).map(|i| 200.0 - f64::from(i) * 2.0).collect();
        let signal = technical_signal(&falling).expect("falling signal");
        assert_eq!(signal.label, SignalLabel::Sell);
        assert_eq!(signal.score, -2);
        assert_eq!(signal.agreement, 3);
        assert_eq!(signal.next_change_score, Some(-1));
        let rsi_factor = signal.factor(FactorKey::Rsi).expect("rsi factor");
        assert_close(rsi_factor.value, 0.0);
        assert_eq!(rsi_factor.contribution, 1);
        assert_eq!(rsi_factor.state, FactorState::Oversold);
        let ema_factor = signal.factor(FactorKey::Ema).expect("ema factor");
        assert_close(ema_factor.value, -5.7344688964176616);
        assert_eq!(ema_factor.contribution, -1);
        let momentum_factor = signal.factor(FactorKey::Momentum).expect("momentum");
        assert_close(momentum_factor.value, -5.333333333333334);
        assert_eq!(momentum_factor.contribution, -1);
        let trend_factor = signal.factor(FactorKey::Trend).expect("trend");
        assert_close(trend_factor.value, -21.978021978021978);
        assert_eq!(trend_factor.contribution, -1);

        let signal = technical_signal(&[100.0; 25]).expect("flat signal");
        assert_eq!(signal.label, SignalLabel::Hold);
        assert_eq!(signal.score, 0);
        assert_eq!(signal.agreement, 4);
        assert_eq!(signal.next_change_score, None);
        assert!(signal.factors.iter().all(|factor| factor.contribution == 0));
        assert_eq!(
            signal.factor(FactorKey::Rsi).expect("rsi").state,
            FactorState::Neutral
        );
        assert_eq!(
            signal.factor(FactorKey::Trend).expect("trend").state,
            FactorState::Flat
        );
    }

    #[test]
    fn signal_guards_short_and_invalid_history() {
        assert_eq!(MIN_HISTORY, 21);
        assert_eq!(technical_signal(&[]), None);
        let twenty: Vec<f64> = (0..20).map(|i| 100.0 + f64::from(i)).collect();
        assert_eq!(technical_signal(&twenty), None);
        let mut invalid: Vec<f64> = (0..21).map(|i| 100.0 + f64::from(i)).collect();
        invalid[10] = f64::NAN;
        assert_eq!(technical_signal(&invalid), None);
    }

    #[test]
    fn macd_matches_reference_vectors() {
        assert_eq!(macd(&[100.0; 33], MACD_FAST, MACD_SLOW, MACD_SIGNAL), None);
        let flat = macd(&[100.0; 34], MACD_FAST, MACD_SLOW, MACD_SIGNAL).expect("flat macd");
        assert_eq!(flat.macd, 0.0);
        assert_eq!(flat.signal, 0.0);
        assert_eq!(flat.histogram, 0.0);
        assert_eq!(flat.histogram_pct, Some(0.0));

        let rising: Vec<f64> = (0..34).map(|i| 100.0 + f64::from(i)).collect();
        let result = macd(&rising, MACD_FAST, MACD_SLOW, MACD_SIGNAL).expect("rising macd");
        assert_close(result.macd, 6.036080072596107);
        assert_close(result.signal, 5.625637699754544);
        assert_close(result.histogram, 0.4104423728415627);
        assert_close(result.histogram_pct.expect("pct"), 0.308603287850799);

        let crossing: Vec<f64> = (0..20)
            .map(|i| 100.0 + f64::from(i))
            .chain((0..14).map(|i| 119.0 - f64::from(i)))
            .collect();
        let result = macd(&crossing, MACD_FAST, MACD_SLOW, MACD_SIGNAL).expect("crossing macd");
        assert_close(result.macd, -0.2693020126927195);
        assert_close(result.signal, 1.2688397866838312);
        assert_close(result.histogram, -1.5381417993765507);
        assert_close(result.histogram_pct.expect("pct"), -1.451077169223161);
        assert!(result.histogram < 0.0);

        let custom: Vec<f64> = (0..34).map(|i| 100.0 + f64::from(i)).collect();
        assert!(macd(&custom, 5, 10, 3).is_some());
        assert_eq!(macd(&custom, 0, MACD_SLOW, MACD_SIGNAL), None);
        assert_eq!(
            macd(&[f64::NAN; 34], MACD_FAST, MACD_SLOW, MACD_SIGNAL),
            None
        );
        assert_eq!(
            macd(&[0.0; 34], MACD_FAST, MACD_SLOW, MACD_SIGNAL)
                .expect("zero")
                .histogram_pct,
            None
        );
    }

    #[test]
    fn bollinger_matches_reference_vectors() {
        let values: Vec<f64> = (1..=20).map(f64::from).collect();
        let bands = bollinger(&values, BOLLINGER_PERIOD, BOLLINGER_STDDEV).expect("bands");
        assert_close(bands.mid, 10.5);
        assert_close(bands.upper, 22.032562594670797);
        assert_close(bands.lower, -1.0325625946707966);

        let hundred: Vec<f64> = (0..20).map(|i| 100.0 + f64::from(i)).collect();
        let bands = bollinger(&hundred, BOLLINGER_PERIOD, BOLLINGER_STDDEV).expect("bands");
        assert_close(bands.mid, 109.5);
        assert_close(bands.upper, 121.0325625946708);
        assert_close(bands.lower, 97.9674374053292);

        assert_eq!(
            bollinger(&values[..19], BOLLINGER_PERIOD, BOLLINGER_STDDEV),
            None
        );
        let flat = bollinger(&[10.0; 20], BOLLINGER_PERIOD, BOLLINGER_STDDEV).expect("flat");
        assert_eq!(flat.mid, 10.0);
        assert_eq!(flat.upper, 10.0);
        assert_eq!(flat.lower, 10.0);
        assert_eq!(bollinger(&values, 0, BOLLINGER_STDDEV), None);
        assert_eq!(bollinger(&values, BOLLINGER_PERIOD, f64::NAN), None);
        let mut invalid = values.clone();
        invalid[19] = f64::INFINITY;
        assert_eq!(
            bollinger(&invalid, BOLLINGER_PERIOD, BOLLINGER_STDDEV),
            None
        );
    }

    #[test]
    fn atr_matches_reference_vectors() {
        let true_ohlc = ohlc_spread_candles(&[100.0; 15]);
        let result = atr_percent(&true_ohlc, ATR_PERIOD).expect("true atr");
        assert!(!result.is_proxy);
        assert_close(result.value_percent, 3.0);

        let rising: Vec<f64> = (0..15).map(|i| 100.0 + f64::from(i)).collect();
        let result = atr_percent(&close_only_candles(&rising), ATR_PERIOD).expect("proxy atr");
        assert!(result.is_proxy);
        assert_close(result.value_percent, 0.8771929824561403);

        let mut mixed = ohlc_spread_candles(&[100.0; 15]);
        mixed[14] = Candle::close_only(100.0);
        let result = atr_percent(&mixed, ATR_PERIOD).expect("mixed atr");
        assert!(result.is_proxy);
        assert_eq!(result.value_percent, 0.0);

        let varied: Vec<Candle> = (0..15)
            .map(|i| {
                let step = f64::from(i);
                Candle::with_high_low(101.0 + step, 99.5 + step, 100.0 + step)
            })
            .collect();
        let result = atr_percent(&varied, ATR_PERIOD).expect("varied atr");
        assert!(!result.is_proxy);
        assert_close(result.value_percent, 1.7543859649122806);

        assert_eq!(atr_percent(&true_ohlc[..14], ATR_PERIOD), None);
        assert_eq!(
            atr_percent(&[Candle::close_only(0.0); 15], ATR_PERIOD),
            None
        );
        assert_eq!(atr_percent(&true_ohlc, 0), None);
        assert_eq!(
            atr_percent(&[Candle::close_only(f64::NAN); 15], ATR_PERIOD),
            None
        );
    }

    #[test]
    fn compute_indicators_returns_all_values_or_none() {
        let empty = compute_indicators(&[]);
        assert_eq!(
            empty,
            IndicatorSet {
                signal: None,
                rsi: None,
                ema_gap: None,
                macd: None,
                bollinger: None,
                atr: None,
            }
        );

        let closes: Vec<f64> = (0..34).map(|i| 100.0 + f64::from(i)).collect();
        let close_set = compute_indicators(&close_only_candles(&closes));
        assert!(close_set.signal.is_some());
        assert!(close_set.rsi.is_some());
        assert!(close_set.ema_gap.is_some());
        assert!(close_set.macd.is_some());
        assert!(close_set.bollinger.is_some());
        assert!(close_set.atr.expect("atr").is_proxy);
        for value in [close_set.rsi, close_set.ema_gap].into_iter().flatten() {
            assert!(value.is_finite());
        }

        let ohlc_set = compute_indicators(&ohlc_spread_candles(&closes));
        assert!(!ohlc_set.atr.expect("atr").is_proxy);
        assert_eq!(close_set.rsi, ohlc_set.rsi);
        assert_eq!(close_set.signal, ohlc_set.signal);

        let invalid = compute_indicators(&close_only_candles(&[f64::NAN; 34]));
        assert!(invalid.signal.is_none());
        assert!(invalid.rsi.is_none());
        assert!(invalid.ema_gap.is_none());
        assert!(invalid.macd.is_none());
        assert!(invalid.bollinger.is_none());
        assert!(invalid.atr.is_none());
    }

    #[test]
    fn completed_len_excludes_forming_bars_for_hours_and_days() {
        let hourly = [0_i64, 3_600, 7_200];
        assert_eq!(completed_len(&hourly, 3_600, 3_599), 0);
        assert_eq!(completed_len(&hourly, 3_600, 3_600), 1);
        assert_eq!(completed_len(&hourly, 3_600, 7_199), 1);
        assert_eq!(completed_len(&hourly, 3_600, 7_200), 2);
        assert_eq!(completed_len(&hourly, 3_600, 10_800), 3);

        let daily = [0_i64, 86_400];
        assert_eq!(completed_len(&daily, 86_400, 86_399), 0);
        assert_eq!(completed_len(&daily, 86_400, 86_400), 1);
        assert_eq!(completed_len(&daily, 86_400, 172_800), 2);

        assert_eq!(completed_len(&hourly, 0, 99_999), 0);
        assert_eq!(completed_len(&[], 3_600, 99_999), 0);

        // A forming 22nd bar is excluded; the last 21 completed bars give the
        // same signal on 1h and 1d series.
        let closes: Vec<f64> = (0..22).map(|i| 100.0 + f64::from(i)).collect();
        let hourly_ts: Vec<i64> = (0..22).map(|i| i * 3_600).collect();
        let daily_ts: Vec<i64> = (0..22).map(|i| i * 86_400).collect();
        let hourly_done = completed_len(&hourly_ts, 3_600, 21 * 3_600);
        let daily_done = completed_len(&daily_ts, 86_400, 21 * 86_400);
        assert_eq!(hourly_done, 21);
        assert_eq!(daily_done, 21);
        let hourly_signal = technical_signal(&closes[..hourly_done]).expect("hourly signal");
        let daily_signal = technical_signal(&closes[..daily_done]).expect("daily signal");
        assert_eq!(hourly_signal, daily_signal);
        assert_ne!(technical_signal(&closes[..21]), technical_signal(&closes));
    }
}
