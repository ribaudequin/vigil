//! Descriptive risk and technical levels from selected period bars and indicators.
//!
//! Mirrors the Python reference (`dashboard-risk` context): support and
//! resistance are the lowest and highest finite close in the selected period
//! (not intraday highs/lows), distances are signed percentages from the
//! current price to each level, drawdown is positive and range position is
//! clamped to 0-100. Missing or invalid inputs become `None`.

use crate::analysis::{AtrResult, Bollinger, Candle, IndicatorSet};

/// Period levels, distances, range position, ATR and Bollinger context.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct RiskContext {
    /// Highest finite close in the period (resistance).
    pub high: Option<f64>,
    /// Lowest finite close in the period (support).
    pub low: Option<f64>,
    /// Current positive price used for distances.
    pub price: Option<f64>,
    /// `(high - price) / price * 100` (negative when price is above the high).
    pub distance_to_high_pct: Option<f64>,
    /// `(low - price) / price * 100` (negative when price is above the low).
    pub distance_to_low_pct: Option<f64>,
    /// Positive fall from the period high to the price, clamped at 0.
    pub drawdown_from_high_pct: Option<f64>,
    /// Position of the price in the low-high range, clamped to 0-100.
    pub range_position_pct: Option<f64>,
    /// ATR percent from the shared indicators (true or proxy label kept).
    pub atr: Option<AtrResult>,
    /// Position of the price in the Bollinger bands, 0-100.
    pub bollinger_percent_b: Option<f64>,
    /// Bollinger band width as a percent of the middle band.
    pub bollinger_width_pct: Option<f64>,
}

fn finite(value: f64) -> Option<f64> {
    value.is_finite().then_some(value)
}

/// Build the risk context from period bars, an optional current price and indicators.
pub fn risk_context(
    bars: &[Candle],
    price: Option<f64>,
    indicators: Option<&IndicatorSet>,
) -> RiskContext {
    let closes: Vec<f64> = bars
        .iter()
        .map(|bar| bar.close)
        .filter(|value| value.is_finite())
        .collect();
    let high = closes.iter().copied().reduce(f64::max);
    let low = closes.iter().copied().reduce(f64::min);
    let price = price.and_then(finite).filter(|price| *price > 0.0);
    let mut context = RiskContext {
        high,
        low,
        price,
        ..RiskContext::default()
    };

    if let (Some(price), Some(high), Some(low)) = (price, high, low) {
        context.distance_to_high_pct = finite((high - price) / price * 100.0);
        context.distance_to_low_pct = finite((low - price) / price * 100.0);
        if high > 0.0 {
            context.drawdown_from_high_pct = finite(((high - price) / high * 100.0).max(0.0));
        }
        if high > low {
            let raw = (price - low) / (high - low) * 100.0;
            context.range_position_pct = finite(raw.clamp(0.0, 100.0));
        }
    }

    if let Some(indicators) = indicators {
        context.atr = indicators.atr;
        if let Some(bands) = indicators.bollinger {
            apply_bollinger(&mut context, &bands);
        }
    }
    context
}

fn apply_bollinger(context: &mut RiskContext, bands: &Bollinger) {
    let (Some(mid), Some(upper), Some(lower)) =
        (finite(bands.mid), finite(bands.upper), finite(bands.lower))
    else {
        return;
    };
    if mid > 0.0 {
        context.bollinger_width_pct = finite((upper - lower) / mid * 100.0);
    }
    if let Some(price) = context.price
        && upper > lower
    {
        context.bollinger_percent_b = finite((price - lower) / (upper - lower) * 100.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::compute_indicators;

    fn assert_close(actual: Option<f64>, expected: f64) {
        let actual = actual.expect("value");
        let tolerance = 1e-9 * expected.abs().max(1.0);
        assert!(
            (actual - expected).abs() <= tolerance,
            "actual {actual} expected {expected}"
        );
    }

    fn candles(closes: &[f64]) -> Vec<Candle> {
        closes
            .iter()
            .map(|&close| Candle::close_only(close))
            .collect()
    }

    #[test]
    fn levels_distances_drawdown_and_position_match_reference() {
        let bars = candles(&[100.0, 120.0, 110.0, 150.0, 130.0]);
        let risk = risk_context(&bars, Some(120.0), None);
        assert_eq!(risk.high, Some(150.0));
        assert_eq!(risk.low, Some(100.0));
        assert_eq!(risk.price, Some(120.0));
        assert_close(risk.distance_to_high_pct, 25.0);
        assert_close(risk.distance_to_low_pct, -100.0 / 6.0);
        assert_close(risk.drawdown_from_high_pct, 20.0);
        assert_close(risk.range_position_pct, 40.0);
        assert_eq!(risk.atr, None);
        assert_eq!(risk.bollinger_percent_b, None);
        assert_eq!(risk.bollinger_width_pct, None);
    }

    #[test]
    fn position_boundaries_and_clamping_match_reference() {
        for (price, position, drawdown) in [
            (100.0, 0.0, 100.0 / 3.0),
            (125.0, 50.0, 50.0 / 3.0),
            (150.0, 100.0, 0.0),
        ] {
            let risk = risk_context(&candles(&[100.0, 150.0]), Some(price), None);
            assert_close(risk.range_position_pct, position);
            assert_close(risk.drawdown_from_high_pct, drawdown);
        }

        let above = risk_context(&candles(&[100.0, 150.0]), Some(160.0), None);
        assert_close(above.range_position_pct, 100.0);
        assert_close(above.drawdown_from_high_pct, 0.0);
        assert_close(above.distance_to_high_pct, -10.0 / 1.6);

        let below = risk_context(&candles(&[100.0, 150.0]), Some(90.0), None);
        assert_close(below.range_position_pct, 0.0);
        assert_close(below.distance_to_low_pct, 10.0 / 0.9);
    }

    #[test]
    fn flat_range_zero_prices_and_missing_data_are_handled() {
        let flat = risk_context(&candles(&[100.0, 100.0, 100.0]), Some(100.0), None);
        assert_eq!(flat.high, Some(100.0));
        assert_eq!(flat.low, Some(100.0));
        assert_eq!(flat.range_position_pct, None);
        assert_eq!(flat.drawdown_from_high_pct, Some(0.0));
        assert_eq!(flat.distance_to_high_pct, Some(0.0));

        let zero = risk_context(&candles(&[0.0, 0.0]), Some(0.0), None);
        assert_eq!(zero.price, None);
        assert_eq!(zero.distance_to_high_pct, None);
        assert_eq!(zero.drawdown_from_high_pct, None);
        assert_eq!(zero.range_position_pct, None);

        let no_bars = risk_context(&[], Some(120.0), None);
        assert_eq!(no_bars.high, None);
        assert_eq!(no_bars.low, None);
        assert_eq!(no_bars.distance_to_high_pct, None);
        assert_eq!(no_bars.range_position_pct, None);

        let invalid = risk_context(
            &candles(&[f64::NAN, f64::INFINITY, 100.0]),
            Some(110.0),
            None,
        );
        assert_eq!(invalid.high, Some(100.0));
        assert_eq!(invalid.low, Some(100.0));

        let no_price = risk_context(&candles(&[100.0, 150.0]), None, None);
        assert_eq!(no_price.price, None);
        assert_eq!(no_price.high, Some(150.0));
        assert_eq!(no_price.low, Some(100.0));
        assert_eq!(no_price.distance_to_high_pct, None);
        assert_eq!(no_price.range_position_pct, None);

        let negative = risk_context(&candles(&[100.0, 150.0]), Some(-5.0), None);
        assert_eq!(negative.price, None);
        assert_eq!(negative.distance_to_high_pct, None);
    }

    #[test]
    fn bollinger_and_atr_come_from_shared_indicators() {
        let closes: Vec<f64> = (0..20).map(|i| 100.0 + f64::from(i)).collect();
        let bars = candles(&closes);
        let indicators = compute_indicators(&bars);
        let risk = risk_context(&bars, Some(115.0), Some(&indicators));
        let bands = indicators.bollinger.expect("bands");
        assert_close(
            risk.bollinger_percent_b,
            (115.0 - bands.lower) / (bands.upper - bands.lower) * 100.0,
        );
        assert_close(
            risk.bollinger_width_pct,
            (bands.upper - bands.lower) / bands.mid * 100.0,
        );
        let atr = risk.atr.expect("atr");
        assert!(atr.is_proxy);
        assert_eq!(
            indicators.atr,
            Some(crate::analysis::AtrResult {
                value_percent: atr.value_percent,
                is_proxy: true,
            })
        );

        let true_indicators = IndicatorSet {
            atr: Some(AtrResult {
                value_percent: 2.5,
                is_proxy: false,
            }),
            bollinger: Some(Bollinger {
                mid: 100.0,
                upper: 100.0,
                lower: 100.0,
            }),
            ..IndicatorSet::default()
        };
        let flat = risk_context(&bars, Some(100.0), Some(&true_indicators));
        assert_eq!(flat.atr, true_indicators.atr);
        assert_eq!(flat.bollinger_percent_b, None);
        assert_eq!(flat.bollinger_width_pct, Some(0.0));

        let missing = risk_context(&bars, Some(115.0), None);
        assert_eq!(missing.atr, None);
        assert_eq!(missing.bollinger_percent_b, None);
        assert_eq!(missing.bollinger_width_pct, None);
    }

    #[test]
    fn invalid_bollinger_bands_are_ignored() {
        let indicators = IndicatorSet {
            atr: Some(AtrResult {
                value_percent: 1.0,
                is_proxy: true,
            }),
            bollinger: Some(Bollinger {
                mid: f64::NAN,
                upper: 10.0,
                lower: 5.0,
            }),
            ..IndicatorSet::default()
        };
        let risk = risk_context(&candles(&[10.0]), Some(10.0), Some(&indicators));
        assert_eq!(risk.atr, indicators.atr);
        assert_eq!(risk.bollinger_percent_b, None);
        assert_eq!(risk.bollinger_width_pct, None);
    }
}
