//! The server's clock: the week of arrival, which is the only reading of it that reaches
//! anything stored, and the daily time parts are written at.
//!
//! Rows are filed under the ISO week the server received them in, by its own clock, in UTC.
//! Nothing else about the time of a request is kept: not the day, not the hour, and not the
//! order uploads came in. Handlers ask [`WeekClock::week`] only. The flusher also reads the
//! time of day, to write parts at a fixed time ([`crate::flush`]); that reading is never
//! stored, and depends on no upload.

use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use thiserror::Error;
use valinor_trace_report::{CalendarDate, IsoWeek};

/// Seconds in a day.
pub const DAY: u64 = 86_400;

/// The clock can't say what time it is.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
#[error("read the week from the clock: it is before 1970 or after 9999")]
pub struct ClockError;

/// What time it is, in UTC.
pub trait WeekClock: Send + Sync + 'static {
    /// Seconds since 1970-01-01 00:00 UTC.
    ///
    /// # Errors
    ///
    /// If the clock is before 1970.
    fn unix_seconds(&self) -> Result<u64, ClockError>;

    /// The ISO week now.
    ///
    /// # Errors
    ///
    /// If the clock is outside the years an [`IsoWeek`] can have.
    fn week(&self) -> Result<IsoWeek, ClockError> {
        week_of_unix_seconds(self.unix_seconds()?)
    }
}

/// The system clock.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl WeekClock for SystemClock {
    fn unix_seconds(&self) -> Result<u64, ClockError> {
        Ok(SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| ClockError)?
            .as_secs())
    }
}

/// A clock set by hand, for tests and trials.
#[derive(Debug)]
pub struct ManualClock(Mutex<u64>);

impl ManualClock {
    /// A clock at noon UTC on the Monday of `week`.
    #[must_use]
    pub fn new(week: IsoWeek) -> Self {
        Self(Mutex::new(monday_noon(week)))
    }

    /// Sets the clock to noon UTC on the Monday of `week`.
    pub fn set(&self, week: IsoWeek) {
        self.set_seconds(monday_noon(week));
    }

    /// Sets the clock to seconds since 1970-01-01 00:00 UTC.
    pub fn set_seconds(&self, seconds: u64) {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = seconds;
    }

    /// Moves the clock on.
    pub fn advance(&self, seconds: u64) {
        let mut now = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *now = now.saturating_add(seconds);
    }
}

impl WeekClock for ManualClock {
    fn unix_seconds(&self) -> Result<u64, ClockError> {
        Ok(*self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner))
    }
}

/// Noon UTC on the Monday of an ISO week, in seconds since 1970-01-01.
#[must_use]
pub fn monday_noon(week: IsoWeek) -> u64 {
    let year = i64::from(week.year());
    // 4 January is always in week 1; its week's Monday starts the ISO year.
    let january_4 = days_from_civil(year, 1, 4);
    let weekday = (january_4 + 3).rem_euclid(7); // 0 for Monday: 1970-01-01 was a Thursday.
    let monday = january_4 - weekday + 7 * (i64::from(week.week()) - 1);
    // Weeks start in 1970-W01, which begins on 1969-12-29: clamp to the epoch.
    u64::try_from(monday * 86_400 + 43_200).unwrap_or(0)
}

/// The ISO week of a time, in seconds since 1970-01-01 00:00 UTC.
///
/// # Errors
///
/// If the time is after 9999.
pub fn week_of_unix_seconds(seconds: u64) -> Result<IsoWeek, ClockError> {
    let days = i64::try_from(seconds / DAY).map_err(|_| ClockError)?;
    let (year, month, day) = civil_from_days(days);
    let year = u16::try_from(year).map_err(|_| ClockError)?;
    CalendarDate::new(year, month, day)
        .map(IsoWeek::of_date)
        .ok_or(ClockError)
}

/// Days from 1970-01-01 to a proleptic Gregorian date (Howard Hinnant's `days_from_civil`).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year.rem_euclid(400);
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The proleptic Gregorian date of a day counted from 1970-01-01
/// (Howard Hinnant's `civil_from_days`, the inverse of the one in `valinor_trace_report::date`).
fn civil_from_days(days: i64) -> (i64, u8, u8) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    // The day is from 1 to 31 and the month from 1 to 12, by construction.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "in range"
    )]
    (year, month as u8, day as u8)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn week(text: &str) -> IsoWeek {
        text.parse().expect("week")
    }

    #[test]
    fn known_days() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
        assert_eq!(civil_from_days(20_786), (2026, 11, 29));
        assert_eq!(civil_from_days(2_932_896), (9999, 12, 31));
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
        assert_eq!(days_from_civil(2026, 11, 29), 20_786);
        assert_eq!(days_from_civil(2000, 2, 29), 11_016);
    }

    #[test]
    fn weeks_of_times() {
        assert_eq!(week_of_unix_seconds(0), Ok(week("1970-W01")));
        // Sunday 2026-11-29, its first and last second, then Monday.
        assert_eq!(week_of_unix_seconds(20_786 * DAY), Ok(week("2026-W48")));
        assert_eq!(week_of_unix_seconds(20_787 * DAY - 1), Ok(week("2026-W48")));
        assert_eq!(week_of_unix_seconds(20_787 * DAY), Ok(week("2026-W49")));
        // 2027-01-03 is in 2026's 53rd week; 2027-01-04 starts 2027.
        assert_eq!(
            week_of_unix_seconds(20_821 * DAY + 3600),
            Ok(week("2026-W53"))
        );
        assert_eq!(week_of_unix_seconds(20_822 * DAY), Ok(week("2027-W01")));
        assert_eq!(week_of_unix_seconds(2_932_896 * DAY), Ok(week("9999-W52")));
        assert_eq!(week_of_unix_seconds(2_932_897 * DAY), Err(ClockError));
        assert_eq!(week_of_unix_seconds(u64::MAX), Err(ClockError));
    }

    #[test]
    fn mondays_of_weeks() {
        // Monday 2026-11-23 is the start of 2026-W48.
        assert_eq!(monday_noon(week("2026-W48")), 20_780 * DAY + 43_200);
        assert_eq!(monday_noon(week("2027-W01")), 20_822 * DAY + 43_200);
        assert_eq!(monday_noon(week("2026-W53")), 20_815 * DAY + 43_200);
        for text in ["1971-W01", "2026-W01", "2026-W48", "2026-W53", "2027-W52"] {
            assert_eq!(
                week_of_unix_seconds(monday_noon(week(text))),
                Ok(week(text))
            );
        }
    }

    #[test]
    fn the_system_clock_reads() {
        assert!(SystemClock.week().is_ok());
        assert!(SystemClock.unix_seconds().is_ok());
    }

    #[test]
    fn a_manual_clock() {
        let clock = ManualClock::new(week("2026-W48"));
        assert_eq!(clock.week(), Ok(week("2026-W48")));
        clock.set(week("2026-W49"));
        assert_eq!(clock.week(), Ok(week("2026-W49")));
        clock.advance(7 * DAY);
        assert_eq!(clock.week(), Ok(week("2026-W50")));
        clock.set_seconds(0);
        assert_eq!(clock.unix_seconds(), Ok(0));
    }

    proptest! {
        /// Consecutive days are consecutive dates, and each is a real one.
        #[test]
        fn days_follow_each_other(days in 0i64..2_932_896) {
            let (y, m, d) = civil_from_days(days);
            let (ny, nm, nd) = civil_from_days(days + 1);
            let year = u16::try_from(y).expect("year");
            prop_assert!(CalendarDate::new(year, m, d).is_some());
            prop_assert_eq!(days_from_civil(y, i64::from(m), i64::from(d)), days);
            let next_day = (ny, nm, nd) == (y, m, d + 1);
            let last_of_month = CalendarDate::new(year, m, d + 1).is_none();
            let next_month = last_of_month
                && nd == 1
                && ((ny, nm) == (y, m + 1) || (ny, nm, m) == (y + 1, 1, 12));
            prop_assert!(next_day || next_month, "{y}-{m}-{d} then {ny}-{nm}-{nd}");
        }
    }
}
