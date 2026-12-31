//! Market sessions for US and Euronext Lisbon: weekends, holidays, early closes and DST.
//! Pure: every function takes the instant or date from the caller.

use chrono::{DateTime, Datelike, Duration, NaiveDate, NaiveTime, TimeZone, Utc, Weekday};
use chrono_tz::Tz;

use crate::AssetKind;

const OPEN_US: NaiveTime = NaiveTime::from_hms_opt(9, 30, 0).unwrap();
const CLOSE_US: NaiveTime = NaiveTime::from_hms_opt(16, 0, 0).unwrap();
const EARLY_CLOSE_US: NaiveTime = NaiveTime::from_hms_opt(13, 0, 0).unwrap();
const OPEN_LISBON: NaiveTime = NaiveTime::from_hms_opt(8, 0, 0).unwrap();
const CLOSE_LISBON: NaiveTime = NaiveTime::from_hms_opt(16, 30, 0).unwrap();
const EARLY_CLOSE_LISBON: NaiveTime = NaiveTime::from_hms_opt(14, 5, 0).unwrap();

/// Cash equity markets covered by the watchlist.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Market {
    /// US equities (NYSE hours, `America/New_York`).
    Us,
    /// Euronext Lisbon (`Europe/Lisbon`).
    EuronextLisbon,
}

/// Session state at one instant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarketState {
    /// Whether the market is in its regular session now.
    pub is_open: bool,
    /// First session open strictly after now.
    pub next_open: DateTime<Utc>,
    /// First session close strictly after now.
    pub next_close: DateTime<Utc>,
}

/// Display-ready session state for the market bar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionInfo {
    /// Whether the market is in its regular session now.
    pub is_open: bool,
    /// Next open (when closed) or next close (when open), exchange local time as `HH:MM`.
    pub change_local: String,
    /// Short zone label: `ET` for US, `WET` or `WEST` for Lisbon.
    pub zone: String,
}

impl Market {
    /// Market for an asset kind; crypto trades continuously and has no session.
    pub const fn for_kind(kind: AssetKind) -> Option<Self> {
        match kind {
            AssetKind::UsStock => Some(Self::Us),
            AssetKind::Psi20 => Some(Self::EuronextLisbon),
            AssetKind::Crypto => None,
        }
    }

    /// Exchange time zone.
    pub const fn timezone(self) -> Tz {
        match self {
            Self::Us => chrono_tz::America::New_York,
            Self::EuronextLisbon => chrono_tz::Europe::Lisbon,
        }
    }

    /// Whether `date` is a trading day (a weekday that is not an exchange holiday).
    pub fn is_trading_day(self, date: NaiveDate) -> bool {
        if matches!(date.weekday(), Weekday::Sat | Weekday::Sun) {
            return false;
        }
        match self {
            Self::Us => !is_us_holiday(date),
            Self::EuronextLisbon => !is_lisbon_holiday(date),
        }
    }

    /// Regular session hours in exchange local time, or `None` on a non-trading day.
    pub fn session_hours(self, date: NaiveDate) -> Option<(NaiveTime, NaiveTime)> {
        if !self.is_trading_day(date) {
            return None;
        }
        match self {
            Self::Us => {
                let close = if is_us_early_close(date) {
                    EARLY_CLOSE_US
                } else {
                    CLOSE_US
                };
                Some((OPEN_US, close))
            }
            Self::EuronextLisbon => {
                let close = if is_lisbon_early_close(date) {
                    EARLY_CLOSE_LISBON
                } else {
                    CLOSE_LISBON
                };
                Some((OPEN_LISBON, close))
            }
        }
    }

    /// Session bounds in UTC, or `None` on a non-trading day.
    pub fn session_bounds(self, date: NaiveDate) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
        let (open, close) = self.session_hours(date)?;
        let tz = self.timezone();
        let open = tz.from_local_datetime(&date.and_time(open)).earliest()?;
        let close = tz.from_local_datetime(&date.and_time(close)).earliest()?;
        Some((open.with_timezone(&Utc), close.with_timezone(&Utc)))
    }

    /// Whether the market is in its regular session at `now`.
    pub fn is_open(self, now: DateTime<Utc>) -> bool {
        let local_date = now.with_timezone(&self.timezone()).date_naive();
        self.session_bounds(local_date)
            .is_some_and(|(open, close)| open <= now && now < close)
    }

    /// Session state with the next transition formatted in exchange local time.
    pub fn session_info(self, now: DateTime<Utc>) -> SessionInfo {
        let state = self.state(now);
        let at = if state.is_open {
            state.next_close
        } else {
            state.next_open
        };
        let local = at.with_timezone(&self.timezone());
        let zone = match self {
            Self::Us => "ET".to_owned(),
            Self::EuronextLisbon => local.format("%Z").to_string(),
        };
        SessionInfo {
            is_open: state.is_open,
            change_local: local.format("%H:%M").to_string(),
            zone,
        }
    }

    /// Session state and next transitions at `now`.
    pub fn state(self, now: DateTime<Utc>) -> MarketState {
        let local_date = now.with_timezone(&self.timezone()).date_naive();
        let mut next_open = None;
        let mut next_close = None;
        for offset in 0..=31 {
            let Some(date) = local_date.checked_add_signed(Duration::days(offset)) else {
                break;
            };
            let Some((open, close)) = self.session_bounds(date) else {
                continue;
            };
            if next_open.is_none() && open > now {
                next_open = Some(open);
            }
            if next_close.is_none() && close > now {
                next_close = Some(close);
            }
            if next_open.is_some() && next_close.is_some() {
                break;
            }
        }
        // A 31-day window always contains a trading day; fall back to `now` to stay total.
        MarketState {
            is_open: self.is_open(now),
            next_open: next_open.unwrap_or(now),
            next_close: next_close.unwrap_or(now),
        }
    }
}

fn nth_weekday(year: i32, month: u32, weekday: Weekday, n: u32) -> Option<NaiveDate> {
    let first = NaiveDate::from_ymd_opt(year, month, 1)?;
    let offset = (weekday.num_days_from_monday() + 7 - first.weekday().num_days_from_monday()) % 7;
    first.checked_add_signed(Duration::days(i64::from(offset + 7 * (n - 1))))
}

fn last_weekday(year: i32, month: u32, weekday: Weekday) -> Option<NaiveDate> {
    let next_month = if month == 12 {
        NaiveDate::from_ymd_opt(year + 1, 1, 1)?
    } else {
        NaiveDate::from_ymd_opt(year, month + 1, 1)?
    };
    let last = next_month.checked_sub_signed(Duration::days(1))?;
    let back = (last.weekday().num_days_from_monday() + 7 - weekday.num_days_from_monday()) % 7;
    last.checked_sub_signed(Duration::days(i64::from(back)))
}

/// Gregorian Easter Sunday (anonymous computus).
fn easter_sunday(year: i32) -> Option<NaiveDate> {
    let a = year % 19;
    let b = year / 100;
    let c = year % 100;
    let d = b / 4;
    let e = b % 4;
    let f = (b + 8) / 25;
    let g = (b - f + 1) / 3;
    let h = (19 * a + b - d - g + 15) % 30;
    let i = c / 4;
    let k = c % 4;
    let l = (32 + 2 * e + 2 * i - h - k) % 7;
    let m = (a + 11 * h + 22 * l) / 451;
    let month = (h + l - 7 * m + 114) / 31;
    let day = ((h + l - 7 * m + 114) % 31) + 1;
    NaiveDate::from_ymd_opt(year, month as u32, day as u32)
}

fn shift(date: NaiveDate, days: i64) -> Option<NaiveDate> {
    date.checked_add_signed(Duration::days(days))
}

/// US rule: a Saturday holiday moves to Friday, a Sunday holiday to Monday.
fn observed(date: NaiveDate) -> NaiveDate {
    match date.weekday() {
        Weekday::Sat => shift(date, -1).unwrap_or(date),
        Weekday::Sun => shift(date, 1).unwrap_or(date),
        _ => date,
    }
}

fn us_thanksgiving(year: i32) -> Option<NaiveDate> {
    nth_weekday(year, 11, Weekday::Thu, 4)
}

fn is_us_holiday(date: NaiveDate) -> bool {
    let year = date.year();
    // New Year's Day is not observed on the preceding Friday when it falls on a Saturday.
    let new_year = (date.month() == 1 && date.day() == 1 && date.weekday() != Weekday::Sat)
        || (date.month() == 1
            && date.day() == 2
            && NaiveDate::from_ymd_opt(year, 1, 1).is_some_and(|d| d.weekday() == Weekday::Sun));
    new_year
        || nth_weekday(year, 1, Weekday::Mon, 3) == Some(date) // Martin Luther King Jr. Day
        || nth_weekday(year, 2, Weekday::Mon, 3) == Some(date) // Washington's Birthday
        || easter_sunday(year).and_then(|e| shift(e, -2)) == Some(date) // Good Friday
        || last_weekday(year, 5, Weekday::Mon) == Some(date) // Memorial Day
        || NaiveDate::from_ymd_opt(year, 6, 19).map(observed) == Some(date) // Juneteenth
        || NaiveDate::from_ymd_opt(year, 7, 4).map(observed) == Some(date) // Independence Day
        || nth_weekday(year, 9, Weekday::Mon, 1) == Some(date) // Labor Day
        || us_thanksgiving(year) == Some(date)
        || NaiveDate::from_ymd_opt(year, 12, 25).map(observed) == Some(date) // Christmas
}

fn is_us_early_close(date: NaiveDate) -> bool {
    let after_thanksgiving = us_thanksgiving(date.year())
        .and_then(|t| shift(t, 1))
        .is_some_and(|d| d == date);
    after_thanksgiving
        || (date.month() == 7 && date.day() == 3)
        || (date.month() == 12 && date.day() == 24)
}

fn is_lisbon_holiday(date: NaiveDate) -> bool {
    let year = date.year();
    let simple = matches!(
        (date.month(), date.day()),
        (1, 1) | (5, 1) | (6, 10) | (8, 15) | (12, 25)
    );
    let easter = easter_sunday(year);
    simple
        || easter.and_then(|e| shift(e, -2)) == Some(date) // Good Friday
        || easter.and_then(|e| shift(e, 1)) == Some(date) // Easter Monday
        || easter.and_then(|e| shift(e, 60)) == Some(date) // Corpus Christi
}

fn is_lisbon_early_close(date: NaiveDate) -> bool {
    matches!((date.month(), date.day()), (12, 24) | (12, 31))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).expect("valid date")
    }

    fn utc(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(year, month, day, hour, minute, 0)
            .single()
            .expect("valid instant")
    }

    #[test]
    fn asset_kinds_map_to_markets() {
        assert_eq!(Market::for_kind(AssetKind::UsStock), Some(Market::Us));
        assert_eq!(
            Market::for_kind(AssetKind::Psi20),
            Some(Market::EuronextLisbon)
        );
        assert_eq!(Market::for_kind(AssetKind::Crypto), None);
    }

    #[test]
    fn us_holidays_and_early_closes_2025_to_2027() {
        let closed = [
            (2025, 1, 1),
            (2025, 1, 20),
            (2025, 2, 17),
            (2025, 4, 18),
            (2025, 5, 26),
            (2025, 6, 19),
            (2025, 7, 4),
            (2025, 9, 1),
            (2025, 11, 27),
            (2025, 12, 25),
            (2026, 1, 1),
            (2026, 1, 19),
            (2026, 2, 16),
            (2026, 4, 3),
            (2026, 5, 25),
            (2026, 6, 19),
            (2026, 7, 3),
            (2026, 9, 7),
            (2026, 11, 26),
            (2026, 12, 25),
            (2027, 1, 1),
            (2027, 1, 18),
            (2027, 2, 15),
            (2027, 3, 26),
            (2027, 5, 31),
            (2027, 6, 18),
            (2027, 7, 5),
            (2027, 9, 6),
            (2027, 11, 25),
            (2027, 12, 24),
        ];
        for (y, m, d) in closed {
            let day = date(y, m, d);
            assert!(!Market::Us.is_trading_day(day), "US holiday {day}");
        }
        // Normal weekdays around the holidays stay open.
        for (y, m, d) in [(2025, 1, 2), (2025, 4, 17), (2025, 11, 28), (2027, 6, 21)] {
            assert!(Market::Us.is_trading_day(date(y, m, d)));
        }
        // Early close at 13:00 local.
        for (y, m, d) in [
            (2025, 7, 3),
            (2025, 11, 28),
            (2025, 12, 24),
            (2026, 11, 27),
            (2026, 12, 24),
        ] {
            let day = date(y, m, d);
            assert_eq!(
                Market::Us.session_hours(day).map(|(_, close)| close),
                Some(EARLY_CLOSE_US),
                "US early close {day}"
            );
        }
        assert_eq!(
            Market::Us
                .session_hours(date(2025, 7, 2))
                .map(|(_, close)| close),
            Some(CLOSE_US)
        );
    }

    #[test]
    fn lisbon_holidays_and_early_closes_2025_to_2027() {
        let closed = [
            (2025, 1, 1),
            (2025, 4, 18),
            (2025, 4, 21),
            (2025, 5, 1),
            (2025, 6, 10),
            (2025, 6, 19),
            (2025, 8, 15),
            (2025, 12, 25),
            (2026, 1, 1),
            (2026, 4, 3),
            (2026, 4, 6),
            (2026, 5, 1),
            (2026, 6, 4),
            (2026, 6, 10),
            (2026, 8, 15),
            (2026, 12, 25),
            (2027, 1, 1),
            (2027, 3, 26),
            (2027, 3, 29),
            (2027, 5, 1),
            (2027, 5, 27),
            (2027, 6, 10),
            (2027, 8, 15),
            (2027, 12, 25),
        ];
        for (y, m, d) in closed {
            let day = date(y, m, d);
            assert!(
                !Market::EuronextLisbon.is_trading_day(day),
                "Lisbon holiday {day}"
            );
        }
        for (y, m, d) in [(2025, 4, 17), (2025, 6, 20), (2026, 6, 5), (2027, 5, 28)] {
            assert!(Market::EuronextLisbon.is_trading_day(date(y, m, d)));
        }
        for (y, m, d) in [
            (2025, 12, 24),
            (2025, 12, 31),
            (2027, 12, 24),
            (2027, 12, 31),
        ] {
            let day = date(y, m, d);
            assert_eq!(
                Market::EuronextLisbon
                    .session_hours(day)
                    .map(|(_, close)| close),
                Some(EARLY_CLOSE_LISBON),
                "Lisbon early close {day}"
            );
        }
        assert_eq!(
            Market::EuronextLisbon
                .session_hours(date(2025, 12, 23))
                .map(|(_, close)| close),
            Some(CLOSE_LISBON)
        );
    }

    #[test]
    fn session_bounds_follow_dst_and_early_closes() {
        let us_winter = Market::Us.session_bounds(date(2025, 1, 15)).expect("open");
        assert_eq!(
            us_winter,
            (utc(2025, 1, 15, 14, 30), utc(2025, 1, 15, 21, 0))
        );
        // DST starts on 2025-03-09; the Monday after opens in EDT.
        let us_summer = Market::Us.session_bounds(date(2025, 7, 15)).expect("open");
        assert_eq!(
            us_summer,
            (utc(2025, 7, 15, 13, 30), utc(2025, 7, 15, 20, 0))
        );
        assert_eq!(
            Market::Us.session_bounds(date(2025, 3, 10)),
            Some((utc(2025, 3, 10, 13, 30), utc(2025, 3, 10, 20, 0)))
        );
        let us_early = Market::Us.session_bounds(date(2025, 11, 28)).expect("open");
        assert_eq!(
            us_early,
            (utc(2025, 11, 28, 14, 30), utc(2025, 11, 28, 18, 0))
        );

        let lisbon_winter = Market::EuronextLisbon
            .session_bounds(date(2025, 1, 15))
            .expect("open");
        assert_eq!(
            lisbon_winter,
            (utc(2025, 1, 15, 8, 0), utc(2025, 1, 15, 16, 30))
        );
        // Lisbon DST starts on 2025-03-30; the Monday after opens at 08:00 WEST = 07:00 UTC.
        assert_eq!(
            Market::EuronextLisbon.session_bounds(date(2025, 3, 31)),
            Some((utc(2025, 3, 31, 7, 0), utc(2025, 3, 31, 15, 30)))
        );
        let lisbon_early = Market::EuronextLisbon
            .session_bounds(date(2025, 12, 24))
            .expect("open");
        assert_eq!(
            lisbon_early,
            (utc(2025, 12, 24, 8, 0), utc(2025, 12, 24, 14, 5))
        );
    }

    #[test]
    fn weekend_and_holiday_days_have_no_session() {
        assert_eq!(Market::Us.session_bounds(date(2025, 12, 6)), None);
        assert_eq!(Market::Us.session_bounds(date(2025, 12, 25)), None);
        assert_eq!(
            Market::EuronextLisbon.session_bounds(date(2025, 4, 18)),
            None
        );
        assert_eq!(
            Market::EuronextLisbon.session_bounds(date(2025, 4, 19)),
            None
        );
    }

    #[test]
    fn state_reports_open_and_next_transitions() {
        // Pre-open on a normal Monday: 09:00 EST.
        let state = Market::Us.state(utc(2025, 12, 1, 14, 0));
        assert!(!state.is_open);
        assert_eq!(state.next_open, utc(2025, 12, 1, 14, 30));
        assert_eq!(state.next_close, utc(2025, 12, 1, 21, 0));

        // Open during an early-close Friday: 12:00 EST.
        let state = Market::Us.state(utc(2025, 11, 28, 17, 0));
        assert!(state.is_open);
        assert_eq!(state.next_open, utc(2025, 12, 1, 14, 30));
        assert_eq!(state.next_close, utc(2025, 11, 28, 18, 0));

        // After the early close: next session is Monday.
        let state = Market::Us.state(utc(2025, 11, 28, 18, 30));
        assert!(!state.is_open);
        assert_eq!(state.next_open, utc(2025, 12, 1, 14, 30));
        assert_eq!(state.next_close, utc(2025, 12, 1, 21, 0));

        // Christmas Day: next session is Boxing Day.
        let state = Market::Us.state(utc(2025, 12, 25, 12, 0));
        assert!(!state.is_open);
        assert_eq!(state.next_open, utc(2025, 12, 26, 14, 30));
        assert_eq!(state.next_close, utc(2025, 12, 26, 21, 0));

        // Lisbon closes at 14:05 UTC on 24 December; 25 December is a holiday.
        let state = Market::EuronextLisbon.state(utc(2025, 12, 24, 14, 5));
        assert!(!state.is_open);
        assert_eq!(state.next_open, utc(2025, 12, 26, 8, 0));
        assert_eq!(state.next_close, utc(2025, 12, 26, 16, 30));
        assert!(Market::EuronextLisbon.is_open(utc(2025, 12, 24, 14, 4)));
    }

    #[test]
    fn session_info_formats_local_transition() {
        // US open at 12:00 EST on a regular Monday: closes at 16:00 ET.
        let info = Market::Us.session_info(utc(2025, 12, 1, 17, 0));
        assert!(info.is_open);
        assert_eq!(info.change_local, "16:00");
        assert_eq!(info.zone, "ET");
        // US closed on Saturday: next open is Monday 09:30 ET.
        let info = Market::Us.session_info(utc(2025, 12, 6, 12, 0));
        assert!(!info.is_open);
        assert_eq!(info.change_local, "09:30");
        assert_eq!(info.zone, "ET");
        // Lisbon open in winter (WET) closes at 16:30; in summer (WEST) also 16:30 local.
        let info = Market::EuronextLisbon.session_info(utc(2025, 12, 1, 10, 0));
        assert!(info.is_open);
        assert_eq!(info.change_local, "16:30");
        assert_eq!(info.zone, "WET");
        let info = Market::EuronextLisbon.session_info(utc(2025, 7, 1, 10, 0));
        assert!(info.is_open);
        assert_eq!(info.change_local, "16:30");
        assert_eq!(info.zone, "WEST");
    }
}
