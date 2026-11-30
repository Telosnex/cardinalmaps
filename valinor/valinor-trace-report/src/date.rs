//! Dates: calendar dates, the names of routing releases, and ISO weeks.
//!
//! An upload carries no date. These name what rows were measured against (the routing release
//! whose classes and default speeds they use) and when the server filed them (the week).
//!
//! Only the proleptic Gregorian calendar from 1970 to 9999 is supported:
//! releases and weeks are never earlier, and four digits are enough for a year.

use core::fmt;
use core::num::NonZeroU32;
use core::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;

use crate::keys::Weekday;

/// The earliest year a date may have.
pub const MIN_YEAR: u16 = 1970;
/// The latest year a date may have.
pub const MAX_YEAR: u16 = 9999;

/// A text that isn't the date, release, or week it should be.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum DateError {
    /// Not a calendar date written `YYYY-MM-DD`.
    #[error("read the date {0:?}: it isn't a calendar date written YYYY-MM-DD, from 1970 to 9999")]
    Date(String),
    /// Not a release name.
    #[error(
        "read the release {0:?}: it isn't a release name (YYYY-MM-DD, or YYYY-MM-DD.N for a later \
         release of the day)"
    )]
    RoutingRelease(String),
    /// Not an ISO week written `YYYY-Www`.
    #[error("read the week {0:?}: it isn't an ISO week written YYYY-Www, from 1970 to 9999")]
    IsoWeek(String),
}

/// Whether a year is a leap year.
const fn is_leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

/// The days in a month of a year.
const fn days_in_month(year: i64, month: u8) -> u8 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days from 1970-01-01 to a date (Howard Hinnant's `days_from_civil`).
const fn days_from_civil(year: i64, month: u8, day: u8) -> i64 {
    let (month, day) = (month as i64, day as i64);
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let year_of_era = y - era * 400;
    let month_from_march = (month + 9) % 12;
    let day_of_year = (153 * month_from_march + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The ISO day of the week, Monday 1 to Sunday 7, of a day counted from 1970-01-01 (a Thursday).
const fn iso_weekday(days: i64) -> i64 {
    (days + 3).rem_euclid(7) + 1
}

/// The number of ISO weeks in an ISO year: 53 when it starts on a Thursday,
/// or on a Wednesday in a leap year; otherwise 52.
const fn iso_weeks_in_year(year: i64) -> u8 {
    let january_1 = iso_weekday(days_from_civil(year, 1, 1));
    if january_1 == 4 || (january_1 == 3 && is_leap(year)) {
        53
    } else {
        52
    }
}

/// Parses exactly `digits` ASCII digits.
fn digits(text: &str, digits: usize) -> Option<u32> {
    (text.len() == digits && text.bytes().all(|b| b.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

/// A calendar date, from 1970-01-01 to 9999-12-31.
///
/// In JSON, a string `YYYY-MM-DD`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CalendarDate {
    year: u16,
    month: u8,
    day: u8,
}

impl CalendarDate {
    /// The date, if it is a real one in the supported years.
    #[must_use]
    pub const fn new(year: u16, month: u8, day: u8) -> Option<Self> {
        if year < MIN_YEAR || year > MAX_YEAR || month < 1 || month > 12 {
            return None;
        }
        if day < 1 || day > days_in_month(year as i64, month) {
            return None;
        }
        Some(Self { year, month, day })
    }

    /// The year.
    #[inline]
    #[must_use]
    pub const fn year(self) -> u16 {
        self.year
    }

    /// The month, 1 to 12.
    #[inline]
    #[must_use]
    pub const fn month(self) -> u8 {
        self.month
    }

    /// The day of the month, from 1.
    #[inline]
    #[must_use]
    pub const fn day(self) -> u8 {
        self.day
    }

    /// Days since 1970-01-01.
    #[inline]
    const fn days_since_epoch(self) -> i64 {
        days_from_civil(self.year as i64, self.month, self.day)
    }

    /// The day of the week.
    #[must_use]
    pub const fn weekday(self) -> Weekday {
        // 1970-01-01 was a Thursday, day 4 from Sunday.
        #[expect(clippy::cast_possible_truncation, reason = "from 0 to 6")]
        let day = (self.days_since_epoch() + 4).rem_euclid(7) as usize;
        Weekday::ALL[day]
    }

    /// The ISO week the date is in.
    #[must_use]
    pub const fn iso_week(self) -> IsoWeek {
        let year = self.year as i64;
        let days = self.days_since_epoch();
        let ordinal = days - days_from_civil(year, 1, 1) + 1;
        let week = (ordinal - iso_weekday(days) + 10) / 7;
        // Dates from 1970-01-01 (in 1970-W01) to 9999-12-31 (in 9999-W52) keep the ISO year in
        // range, so these narrowings are exact.
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "in range"
        )]
        let (year, week) = if week < 1 {
            ((year - 1) as u16, iso_weeks_in_year(year - 1))
        } else if week > iso_weeks_in_year(year) as i64 {
            ((year + 1) as u16, 1)
        } else {
            (year as u16, week as u8)
        };
        IsoWeek { year, week }
    }
}

impl fmt::Display for CalendarDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

impl FromStr for CalendarDate {
    type Err = DateError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let error = || DateError::Date(text.to_owned());
        let mut parts = text.split('-');
        let (Some(y), Some(m), Some(d), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(error());
        };
        let (Some(y), Some(m), Some(d)) = (digits(y, 4), digits(m, 2), digits(d, 2)) else {
            return Err(error());
        };
        let (Ok(y), Ok(m), Ok(d)) = (u16::try_from(y), u8::try_from(m), u8::try_from(d)) else {
            return Err(error());
        };
        Self::new(y, m, d).ok_or_else(error)
    }
}

/// The name of a routing release (`releases/routing/<name>/` in the releases bucket): its date,
/// and for a later release of the same day, `.1`, `.2`, and so on
/// (as `cardinal-publish` names releases, see `publish/src/cardinal_publish/common.py`).
///
/// An upload names the routing release its rows were measured against, because road class and
/// default speed are taken from that release's tiles. In JSON, a string such as `2026-11-11` or
/// `2026-11-11.1`. Releases sort by date, then the day's first release before its later ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RoutingRelease {
    date: CalendarDate,
    sequence: Option<NonZeroU32>,
}

impl RoutingRelease {
    /// The release of a date, and its sequence number for a later release that day.
    #[inline]
    #[must_use]
    pub const fn new(date: CalendarDate, sequence: Option<NonZeroU32>) -> Self {
        Self { date, sequence }
    }

    /// The release's date.
    #[inline]
    #[must_use]
    pub const fn date(self) -> CalendarDate {
        self.date
    }

    /// The release's number within its day, if it isn't the day's first.
    #[inline]
    #[must_use]
    pub const fn sequence(self) -> Option<NonZeroU32> {
        self.sequence
    }
}

impl fmt::Display for RoutingRelease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.sequence {
            None => write!(f, "{}", self.date),
            Some(n) => write!(f, "{}.{n}", self.date),
        }
    }
}

impl FromStr for RoutingRelease {
    type Err = DateError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let error = || DateError::RoutingRelease(text.to_owned());
        let (date, sequence) = match text.split_once('.') {
            None => (text, None),
            Some((date, n)) => {
                // `[1-9][0-9]*`, as `cardinal-publish` allows: no leading zero, no sign.
                if n.is_empty() || n.starts_with('0') || !n.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(error());
                }
                let n: NonZeroU32 = n.parse().map_err(|_| error())?;
                (date, Some(n))
            }
        };
        let date = date.parse().map_err(|_| error())?;
        Ok(Self { date, sequence })
    }
}

/// An ISO 8601 week: the only time information stored with a row (the week the server filed it).
///
/// In text, `YYYY-Www`, such as `2026-W48`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct IsoWeek {
    year: u16,
    week: u8,
}

impl IsoWeek {
    /// The week, if the ISO year has it (every year has 52; some have 53).
    #[must_use]
    pub const fn new(year: u16, week: u8) -> Option<Self> {
        if year < MIN_YEAR || year > MAX_YEAR || week < 1 || week > iso_weeks_in_year(year as i64) {
            return None;
        }
        Some(Self { year, week })
    }

    /// The week a date is in.
    #[inline]
    #[must_use]
    pub const fn of_date(date: CalendarDate) -> Self {
        date.iso_week()
    }

    /// The ISO year, which differs from the calendar year for some days around New Year.
    #[inline]
    #[must_use]
    pub const fn year(self) -> u16 {
        self.year
    }

    /// The week of the ISO year, from 1.
    #[inline]
    #[must_use]
    pub const fn week(self) -> u8 {
        self.week
    }
}

impl fmt::Display for IsoWeek {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-W{:02}", self.year, self.week)
    }
}

impl FromStr for IsoWeek {
    type Err = DateError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let error = || DateError::IsoWeek(text.to_owned());
        let Some((year, week)) = text.split_once("-W") else {
            return Err(error());
        };
        let (Some(year), Some(week)) = (digits(year, 4), digits(week, 2)) else {
            return Err(error());
        };
        let (Ok(year), Ok(week)) = (u16::try_from(year), u8::try_from(week)) else {
            return Err(error());
        };
        Self::new(year, week).ok_or_else(error)
    }
}

/// Serde through the text form, for the types above.
macro_rules! serde_as_text {
    ($t:ty) => {
        impl Serialize for $t {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_str(self)
            }
        }

        impl<'de> Deserialize<'de> for $t {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                // Owned, so an escaped JSON string reads too; these are a few bytes.
                let text = String::deserialize(deserializer)?;
                text.parse().map_err(serde::de::Error::custom)
            }
        }
    };
}

serde_as_text!(CalendarDate);
serde_as_text!(RoutingRelease);
serde_as_text!(IsoWeek);

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn date(y: u16, m: u8, d: u8) -> CalendarDate {
        CalendarDate::new(y, m, d).expect("a date")
    }

    #[test]
    fn calendar_dates() {
        assert!(CalendarDate::new(2026, 2, 29).is_none());
        assert!(CalendarDate::new(2028, 2, 29).is_some());
        assert!(CalendarDate::new(2100, 2, 29).is_none());
        assert!(CalendarDate::new(2000, 2, 29).is_some());
        assert!(CalendarDate::new(2026, 4, 31).is_none());
        assert!(CalendarDate::new(2026, 13, 1).is_none());
        assert!(CalendarDate::new(2026, 0, 1).is_none());
        assert!(CalendarDate::new(2026, 1, 0).is_none());
        assert!(CalendarDate::new(1969, 12, 31).is_none());
        assert!(CalendarDate::new(10_000, 1, 1).is_none());
        assert_eq!("2026-11-29".parse(), Ok(date(2026, 11, 29)));
        assert_eq!(date(2026, 1, 5).to_string(), "2026-01-05");
        for bad in [
            "2026-11-9",
            "2026-1-09",
            "26-11-29",
            "2026-11-29 ",
            "2026-11-29-1",
            "2026/11/29",
            "+026-11-29",
            "2026-02-30",
            "",
            "２０２６-11-29",
        ] {
            assert_eq!(
                bad.parse::<CalendarDate>(),
                Err(DateError::Date(bad.to_owned())),
                "{bad}"
            );
        }
        assert_eq!(date(1970, 1, 1).weekday(), Weekday::Thursday);
        assert_eq!(date(2026, 11, 29).weekday(), Weekday::Sunday);
        assert_eq!(date(2000, 2, 29).weekday(), Weekday::Tuesday);
    }

    #[test]
    fn iso_weeks() {
        // The brief's example: today, a Sunday, ends 2026-W48.
        assert_eq!(date(2026, 11, 29).iso_week().to_string(), "2026-W48");
        assert_eq!(date(2026, 11, 30).iso_week().to_string(), "2026-W49");
        // 2026 starts on a Thursday, so it has 53 weeks, and 2027-01-03 is in its last.
        assert_eq!(date(2026, 1, 1).iso_week().to_string(), "2026-W01");
        assert_eq!(date(2026, 12, 31).iso_week().to_string(), "2026-W53");
        assert_eq!(date(2027, 1, 3).iso_week().to_string(), "2026-W53");
        assert_eq!(date(2027, 1, 4).iso_week().to_string(), "2027-W01");
        // 2024-12-30 is a Monday in 2025-W01.
        assert_eq!(date(2024, 12, 30).iso_week().to_string(), "2025-W01");
        assert_eq!(date(1970, 1, 1).iso_week().to_string(), "1970-W01");
        assert_eq!(date(9999, 12, 31).iso_week().to_string(), "9999-W52");
        assert!(IsoWeek::new(2026, 53).is_some());
        assert!(IsoWeek::new(2025, 53).is_none());
        assert!(
            IsoWeek::new(2020, 53).is_some(),
            "a leap year from a Wednesday"
        );
        assert!(IsoWeek::new(2026, 0).is_none());
        assert_eq!(
            "2026-W48".parse(),
            Ok(IsoWeek::new(2026, 48).expect("week"))
        );
        for bad in [
            "2026-W8",
            "2026-w48",
            "2026W48",
            "2025-W53",
            "2026-W00",
            "2026-W48x",
        ] {
            assert_eq!(
                bad.parse::<IsoWeek>(),
                Err(DateError::IsoWeek(bad.to_owned())),
                "{bad}"
            );
        }
    }

    #[test]
    fn release_names() {
        let r: RoutingRelease = "2026-11-11".parse().expect("a release");
        assert_eq!((r.date(), r.sequence()), (date(2026, 11, 11), None));
        let r1: RoutingRelease = "2026-11-11.1".parse().expect("a release");
        assert_eq!(r1.sequence().map(NonZeroU32::get), Some(1));
        assert_eq!(r1.to_string(), "2026-11-11.1");
        assert!(r < r1);
        assert!(r1 < "2026-11-11.2".parse().expect("a release"));
        assert!(
            "2026-11-11.10"
                .parse::<RoutingRelease>()
                .expect("a release")
                > r1
        );
        for bad in [
            "2026-11-11.0",
            "2026-11-11.01",
            "2026-11-11.",
            "2026-11-11.-1",
            "2026-11-11.+1",
            "2026-11-11.1.1",
            "2026-11-11.99999999999",
            "routing/2026-11-11",
            "latest",
        ] {
            assert_eq!(
                bad.parse::<RoutingRelease>(),
                Err(DateError::RoutingRelease(bad.to_owned())),
                "{bad}"
            );
        }
        // JSON is the text, escaped or not.
        assert_eq!(
            serde_json::to_string(&r1).expect("serializes"),
            "\"2026-11-11.1\""
        );
        assert_eq!(
            serde_json::from_str::<RoutingRelease>("\"2026\\u002d11-11\"").expect("valid"),
            r
        );
        assert!(serde_json::from_str::<RoutingRelease>("20261111").is_err());
    }

    proptest! {
        #[test]
        fn dates_round_trip_and_count_days(days in 0i64..2_932_896) {
            // From 1970-01-01 to 9999-12-31, by counting forward.
            let (mut y, mut d) = (1970i64, days);
            loop {
                let len = if is_leap(y) { 366 } else { 365 };
                if d < len { break; }
                d -= len;
                y += 1;
            }
            let mut m = 1u8;
            while d >= i64::from(days_in_month(y, m)) {
                d -= i64::from(days_in_month(y, m));
                m += 1;
            }
            let date = CalendarDate::new(
                u16::try_from(y).expect("year"),
                m,
                u8::try_from(d + 1).expect("day"),
            ).expect("a date");
            prop_assert_eq!(date.days_since_epoch(), days);
            prop_assert_eq!(date.to_string().parse::<CalendarDate>(), Ok(date));
            let week = date.iso_week();
            prop_assert_eq!(week.to_string().parse::<IsoWeek>(), Ok(week));
            prop_assert_eq!(IsoWeek::new(week.year(), week.week()), Some(week));
            // An ISO week's Thursday is in the week's own year.
            let thursday = days - iso_weekday(days) + 4;
            let mut ty = 1970i64;
            while days_from_civil(ty + 1, 1, 1) <= thursday { ty += 1; }
            prop_assert_eq!(i64::from(week.year()), ty);
            prop_assert_eq!(i64::from(week.week()), (thursday - days_from_civil(ty, 1, 1)) / 7 + 1);
        }
    }
}
