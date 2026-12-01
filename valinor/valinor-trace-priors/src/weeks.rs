//! Weeks as numbers: how old a stored week is on the run date, and how much it counts.
//!
//! Rows carry the ISO week they were filed in and nothing finer (see "Part 2" of the design),
//! so age is counted in whole weeks: the run date's own week is age 0.

use valinor_trace_report::{CalendarDate, HourOfWeek, IsoWeek, Weekday};

/// Days from 1970-01-01 to a date of the proleptic Gregorian calendar
/// (Howard Hinnant's `days_from_civil`, as `valinor_trace_report::date` computes it privately).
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

/// Days from 1970-01-01 to a date.
#[inline]
pub const fn days_since_epoch(date: CalendarDate) -> i64 {
    days_from_civil(date.year() as i64, date.month(), date.day())
}

/// The ISO weekday of a day number, 1 (Monday) to 7 (Sunday); 1970-01-01 was a Thursday.
#[inline]
const fn iso_weekday(days: i64) -> i64 {
    (days + 3).rem_euclid(7) + 1
}

/// A week's number: weeks since the ISO week holding 1970-01-01 (1970-W01, which starts on
/// Monday 1969-12-29), so consecutive weeks have consecutive numbers across years.
#[inline]
#[must_use]
pub const fn week_number(week: IsoWeek) -> i64 {
    // Week 1 is the week holding 4 January.
    let january_4 = days_from_civil(week.year() as i64, 1, 4);
    let monday_of_week_1 = january_4 - (iso_weekday(january_4) - 1);
    let monday = monday_of_week_1 + (week.week() as i64 - 1) * 7;
    (monday + 3).div_euclid(7)
}

/// How many weeks before the run's week a week is: 0 for the run's own week, negative for a
/// week after it.
#[inline]
#[must_use]
pub const fn age(run: IsoWeek, week: IsoWeek) -> i64 {
    week_number(run) - week_number(week)
}

/// How much a week's rows count, by age: `0.5 ^ (age / half_life)`.
///
/// The half-life is in weeks; the run's own week counts 1.
#[inline]
#[must_use]
pub fn decay_weight(age: i64, half_life_weeks: f64) -> f64 {
    #[expect(
        clippy::cast_precision_loss,
        reason = "an age is at most a few hundred weeks, exact in f64"
    )]
    let age = age as f64;
    (-age / half_life_weeks).exp2()
}

/// The local hour a day of the check before publishing starts at: held-out days run from 04:00
/// to 04:00, not midnight to midnight, because few drives are under way at 04:00, so few
/// sessions are split between a held-out day and a learned one. Provisional.
pub const CHECK_DAY_START_HOUR: u8 = 4;

/// The day of the check an hour of the week belongs to: the day whose 04:00 to 04:00 holds it
/// (see [`CHECK_DAY_START_HOUR`]), so Monday 02:00 is Sunday's.
#[inline]
#[must_use]
pub const fn check_day(hour: HourOfWeek) -> Weekday {
    let h = (hour.into_inner() as usize + HOURS - CHECK_DAY_START_HOUR as usize) % HOURS;
    Weekday::ALL[h / 24]
}

/// Hours in a week.
const HOURS: usize = 168;

/// The day of the week a week holds out for the check before publishing: it turns from week to
/// week, so over seven weeks every day is checked (see "The check before publishing" in
/// `job`).
#[inline]
#[must_use]
pub const fn holdout_day(week: IsoWeek) -> Weekday {
    #[expect(clippy::cast_possible_truncation, reason = "from 0 to 6")]
    let day = week_number(week).rem_euclid(7) as usize;
    Weekday::ALL[day]
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn date(text: &str) -> CalendarDate {
        text.parse().expect("a date")
    }

    fn week(text: &str) -> IsoWeek {
        text.parse().expect("a week")
    }

    #[test]
    fn weeks_count_across_years() {
        assert_eq!(week_number(week("1970-W01")), 0);
        assert_eq!(week_number(week("1970-W02")), 1);
        // 2020 has 53 ISO weeks; 2020-W53 is followed by 2021-W01.
        assert_eq!(
            week_number(week("2021-W01")) - week_number(week("2020-W53")),
            1
        );
        assert_eq!(
            week_number(week("2026-W01")) - week_number(week("2025-W52")),
            1
        );
        assert_eq!(age(week("2026-W48"), week("2026-W48")), 0);
        assert_eq!(age(week("2026-W48"), week("2025-W48")), 52);
        assert_eq!(age(week("2026-W48"), week("2026-W49")), -1);
    }

    #[test]
    fn decay_halves_every_half_life() {
        assert!((decay_weight(0, 12.0) - 1.0).abs() < 1e-15);
        assert!((decay_weight(12, 12.0) - 0.5).abs() < 1e-15);
        assert!((decay_weight(24, 12.0) - 0.25).abs() < 1e-15);
        assert!(decay_weight(52, 12.0) < 0.06);
    }

    #[test]
    fn check_days_run_from_four_to_four() {
        let at = |day, hour| check_day(HourOfWeek::from_day_hour(day, hour).expect("an hour"));
        assert_eq!(at(Weekday::Monday, 4), Weekday::Monday);
        assert_eq!(at(Weekday::Monday, 3), Weekday::Sunday);
        assert_eq!(at(Weekday::Tuesday, 2), Weekday::Monday);
        assert_eq!(at(Weekday::Saturday, 23), Weekday::Saturday);
        // The week wraps: Sunday 00:00 to 03:59 is Saturday night's.
        assert_eq!(at(Weekday::Sunday, 0), Weekday::Saturday);
        assert_eq!(at(Weekday::Sunday, 4), Weekday::Sunday);
        // Every day holds 24 hours.
        for day in Weekday::ALL {
            assert_eq!(
                HourOfWeek::all().filter(|&h| check_day(h) == day).count(),
                24
            );
        }
    }

    #[test]
    fn holdout_days_turn() {
        let days: Vec<_> = (40..47)
            .map(|w| holdout_day(IsoWeek::new(2026, w).expect("week")))
            .collect();
        for day in Weekday::ALL {
            assert_eq!(days.iter().filter(|&&d| d == day).count(), 1, "{day:?}");
        }
    }

    proptest! {
        #[test]
        fn a_date_is_in_the_week_its_number_says(days in 0i64..2_900_000) {
            // Every date from 1970 to 9909 or so.
            let (y, m, d) = civil_from_days(days);
            let Some(date) = CalendarDate::new(y, m, d) else {
                return Ok(());
            };
            prop_assert_eq!(days_since_epoch(date), days);
            prop_assert_eq!(week_number(date.iso_week()), (days + 3).div_euclid(7));
        }
    }

    /// The inverse of `days_from_civil`, for the test.
    fn civil_from_days(z: i64) -> (u16, u8, u8) {
        let z = z + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let y = if m <= 2 { y + 1 } else { y };
        (
            u16::try_from(y).expect("a year"),
            u8::try_from(m).expect("a month"),
            u8::try_from(d).expect("a day"),
        )
    }

    #[test]
    fn known_dates() {
        assert_eq!(date("2026-11-29").iso_week(), week("2026-W48"));
        assert_eq!(days_since_epoch(date("1970-01-01")), 0);
        assert_eq!(days_since_epoch(date("2026-09-07")) % 7, 4);
    }
}
