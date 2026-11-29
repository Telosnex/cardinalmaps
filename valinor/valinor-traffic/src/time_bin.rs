//! Time-of-week bins: weekday, Saturday, or Sunday, by local hour.
//!
//! A deliberately coarse grid: about ten weeks of one agency's buses can't fill Valhalla's
//! 2016 five-minute buckets edge by edge, and a weekday's pattern is shared across Monday to
//! Friday. Expanding to the predicted-speed buckets (and smoothing) comes later.

use jiff::Timestamp;
use jiff::civil::Weekday;
use jiff::tz::TimeZone;

/// The kind of day.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DayType {
    Weekday,
    Saturday,
    Sunday,
}

impl DayType {
    /// The day type [`DayType::as_str`] names, if it is one.
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "weekday" => Some(Self::Weekday),
            "saturday" => Some(Self::Saturday),
            "sunday" => Some(Self::Sunday),
            _ => None,
        }
    }

    /// A short name for outputs.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Weekday => "weekday",
            Self::Saturday => "saturday",
            Self::Sunday => "sunday",
        }
    }
}

/// A day type and local hour, as an index from 0 to [`TimeBin::COUNT`] - 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TimeBin(u8);

impl TimeBin {
    /// How many bins there are.
    pub const COUNT: usize = 3 * 24;

    /// The bin of a Unix timestamp (seconds) in a time zone,
    /// or `None` if the timestamp is out of range.
    pub fn of(timestamp: i64, tz: &TimeZone) -> Option<Self> {
        let local = Timestamp::from_second(timestamp).ok()?.to_zoned(tz.clone());
        let day = match local.weekday() {
            Weekday::Saturday => 1,
            Weekday::Sunday => 2,
            _ => 0,
        };
        let hour = u8::try_from(local.hour()).ok()?;
        Some(Self(day * 24 + hour))
    }

    /// The bin of a day type and local hour, if the hour is below 24.
    #[inline]
    pub const fn from_parts(day: DayType, hour: u8) -> Option<Self> {
        if hour >= 24 {
            return None;
        }
        let d = match day {
            DayType::Weekday => 0,
            DayType::Saturday => 1,
            DayType::Sunday => 2,
        };
        Some(Self(d * 24 + hour))
    }

    /// The bin with this index, if it is one.
    #[inline]
    pub const fn from_index(index: usize) -> Option<Self> {
        if index < Self::COUNT {
            #[expect(clippy::cast_possible_truncation, reason = "checked to be below 72")]
            Some(Self(index as u8))
        } else {
            None
        }
    }

    /// The index, from 0 to [`TimeBin::COUNT`] - 1.
    #[inline]
    pub const fn index(self) -> usize {
        self.0 as usize
    }

    #[inline]
    pub const fn day_type(self) -> DayType {
        match self.0 / 24 {
            0 => DayType::Weekday,
            1 => DayType::Saturday,
            _ => DayType::Sunday,
        }
    }

    /// The local hour, from 0 to 23.
    #[inline]
    pub const fn hour(self) -> u8 {
        self.0 % 24
    }

    /// Every bin, in index order.
    pub fn all() -> impl Iterator<Item = Self> {
        (0..Self::COUNT).filter_map(Self::from_index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seattle() -> TimeZone {
        TimeZone::get("America/Los_Angeles").unwrap()
    }

    #[test]
    fn local_hours_across_daylight_saving() {
        let tz = seattle();
        // Wednesday 2026-11-18 17:30 PST is 2026-11-19 01:30 UTC.
        let pst = TimeBin::of(1_795_051_800, &tz).unwrap();
        assert_eq!((pst.day_type(), pst.hour()), (DayType::Weekday, 17));
        // Wednesday 2026-10-14 17:30 PDT is 00:30 UTC on the 15th.
        let pdt = TimeBin::of(1_792_024_200, &tz).unwrap();
        assert_eq!((pdt.day_type(), pdt.hour()), (DayType::Weekday, 17));
    }

    #[test]
    fn weekends() {
        let tz = seattle();
        // Saturday 2026-11-21 09:00 PST and Sunday 2026-11-22 23:00 PST.
        let sat = TimeBin::of(1_795_280_400, &tz).unwrap();
        let sun = TimeBin::of(1_795_417_200, &tz).unwrap();
        assert_eq!((sat.day_type(), sat.hour()), (DayType::Saturday, 9));
        assert_eq!((sun.day_type(), sun.hour()), (DayType::Sunday, 23));
        assert_eq!(sun.index(), 2 * 24 + 23);
    }

    #[test]
    fn parts_round_trip() {
        for bin in TimeBin::all() {
            assert_eq!(TimeBin::from_parts(bin.day_type(), bin.hour()), Some(bin));
            assert_eq!(
                DayType::parse(bin.day_type().as_str()),
                Some(bin.day_type())
            );
        }
        assert_eq!(TimeBin::from_parts(DayType::Sunday, 24), None);
        assert_eq!(DayType::parse("holiday"), None);
    }

    #[test]
    fn indices_round_trip() {
        assert_eq!(TimeBin::all().count(), TimeBin::COUNT);
        assert!(TimeBin::all().enumerate().all(|(i, b)| b.index() == i));
        assert_eq!(TimeBin::from_index(TimeBin::COUNT), None);
    }
}
