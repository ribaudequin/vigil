//! Number, price, percentage and time formatting for the interface. Pure functions only.

use crate::i18n::Lang;

/// Format a price with currency code, grouped digits and locale decimal separator.
pub fn price(value: f64, currency: &str, lang: Lang) -> String {
    let decimals = if value.abs() > 0.0 && value.abs() < 1.0 {
        4
    } else {
        2
    };
    let body = grouped(value, decimals, lang);
    format!("{body} {currency}")
}

/// Format a signed percentage, for example `+1,31 %`.
pub fn percent(value: Option<f64>, lang: Lang) -> String {
    let Some(value) = value.filter(|v| v.is_finite()) else {
        return "—".to_owned();
    };
    let sep: &str = if lang == Lang::PtPt { "," } else { "." };
    format!("{}%", format!("{:+.2}", value).replace('.', sep))
}

/// Format an unsigned percentage, for example `10,0 %`.
pub fn percent_plain(value: f64, lang: Lang) -> String {
    let sep: &str = if lang == Lang::PtPt { "," } else { "." };
    format!("{value:.1}").replace('.', sep)
}

/// Compact volume, for example `42,00B` (PT-PT) or `42.00B` (EN).
pub fn volume(value: Option<f64>, lang: Lang) -> String {
    let Some(value) = value.filter(|v| v.is_finite()) else {
        return "—".to_owned();
    };
    let sep: &str = if lang == Lang::PtPt { "," } else { "." };
    let (scaled, suffix) = if value.abs() >= 1e12 {
        (value / 1e12, "T")
    } else if value.abs() >= 1e9 {
        (value / 1e9, "B")
    } else if value.abs() >= 1e6 {
        (value / 1e6, "M")
    } else if value.abs() >= 1e3 {
        (value / 1e3, "K")
    } else {
        (value, "")
    };
    format!("{}{suffix}", format!("{scaled:.2}").replace('.', sep))
}

/// UTC time `HH:MM UTC` from Unix seconds; `—` when missing. Pure arithmetic, no clock.
pub fn time_utc(ts: Option<i64>) -> String {
    match ts.filter(|t| *t > 0) {
        Some(ts) => {
            let seconds_of_day = ts.rem_euclid(86_400);
            format!(
                "{:02}:{:02} UTC",
                seconds_of_day / 3600,
                (seconds_of_day % 3600) / 60
            )
        }
        None => "—".to_owned(),
    }
}

fn grouped(value: f64, decimals: usize, lang: Lang) -> String {
    let sep = if lang == Lang::PtPt { ',' } else { '.' };
    let group = if lang == Lang::PtPt { ' ' } else { ',' };
    let raw = format!("{:.*}", decimals, value.abs());
    let (int_part, frac) = raw.split_once('.').unwrap_or((&raw, ""));
    let mut grouped = String::new();
    for (i, ch) in int_part.chars().enumerate() {
        if i > 0 && (int_part.len() - i).is_multiple_of(3) {
            grouped.push(group);
        }
        grouped.push(ch);
    }
    let sign = if value.is_sign_negative() && value != 0.0 {
        "-"
    } else {
        ""
    };
    format!("{sign}{grouped}{sep}{frac}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prices_use_locale_separators() {
        assert_eq!(price(95123.456, "USD", Lang::En), "95,123.46 USD");
        assert_eq!(price(95123.456, "USD", Lang::PtPt), "95 123,46 USD");
        assert_eq!(price(0.12345, "EUR", Lang::En), "0.1235 EUR");
    }

    #[test]
    fn percentages_and_volume() {
        assert_eq!(percent(Some(1.31), Lang::PtPt), "+1,31%");
        assert_eq!(percent(Some(-0.5), Lang::En), "-0.50%");
        assert_eq!(percent(None, Lang::En), "—");
        assert_eq!(volume(Some(42_000_000_000.0), Lang::En), "42.00B");
        assert_eq!(volume(None, Lang::En), "—");
    }

    #[test]
    fn utc_time_format() {
        assert_eq!(time_utc(Some(0)), "—");
        assert_eq!(time_utc(Some(1_700_000_000)), "22:13 UTC");
    }
}
