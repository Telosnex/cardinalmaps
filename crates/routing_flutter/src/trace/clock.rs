//! The local hour of the week of a moment, as rows report it.

use valinor_trace_report::HourOfWeek;
use valinor_trace_report::keys::SECONDS_PER_WEEK;

/// Seconds from the Unix epoch (a Thursday, 00:00) to the Sunday 00:00 after it.
const FIRST_SUNDAY: i64 = 3 * 86_400;

/// The local hour of the week, Sunday 00:00 being hour 0, of the moment `utc_ms`
/// (milliseconds since the Unix epoch) where local time is `utc_offset_seconds` ahead of UTC.
///
/// The phone gives the offset with each fix, from its own time zone, so a session that crosses
/// a time zone (or a change of daylight saving time) takes each moment's own local hour.
/// Moments before the epoch, and weeks wrapping from Saturday to Sunday, wrap as they should.
pub(crate) fn hour_of_week(utc_ms: f64, utc_offset_seconds: i32) -> HourOfWeek {
    // Fix times are milliseconds since the epoch, far within an i64; a float cast saturates.
    let utc_seconds = (utc_ms / 1000.0).floor() as i64;
    let local = utc_seconds.saturating_add(i64::from(utc_offset_seconds));
    let of_week = (local - FIRST_SUNDAY).rem_euclid(i64::from(SECONDS_PER_WEEK));
    // From 0 to a week's seconds, so it fits in a u32.
    HourOfWeek::of_seconds_of_week(u32::try_from(of_week).unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use valinor_trace_report::Weekday;

    fn hour(day: Weekday, h: u8) -> HourOfWeek {
        HourOfWeek::from_day_hour(day, h).unwrap()
    }

    #[test]
    fn hours_are_local_from_sunday() {
        // 2026-11-29 00:00 UTC, a Sunday; then 00:30.
        let sunday = 1_795_910_400_000.0_f64;
        assert_eq!(
            hour_of_week(sunday + 1_800_000.0, 0),
            hour(Weekday::Sunday, 0)
        );
        // Seattle in winter (UTC−8): still Saturday, 16:30.
        assert_eq!(
            hour_of_week(sunday + 1_800_000.0, -8 * 3600),
            hour(Weekday::Saturday, 16)
        );
        // Ahead of UTC.
        assert_eq!(
            hour_of_week(sunday + 1_800_000.0, 5 * 3600 + 1800),
            hour(Weekday::Sunday, 6)
        );
        // Saturday 23:59:59 local, then Sunday 00:00 a second later: the week wraps.
        let late = sunday + 8.0 * 3_600_000.0 - 1000.0;
        assert_eq!(hour_of_week(late, -8 * 3600), hour(Weekday::Saturday, 23));
        assert_eq!(
            hour_of_week(late + 1000.0, -8 * 3600),
            hour(Weekday::Sunday, 0)
        );
        // The epoch was a Thursday, and before it is still a week.
        assert_eq!(hour_of_week(0.0, 0), hour(Weekday::Thursday, 0));
        assert_eq!(hour_of_week(-1.0, 0), hour(Weekday::Wednesday, 23));
    }
}
