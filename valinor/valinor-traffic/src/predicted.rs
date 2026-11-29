//! Predicted speeds for routing tiles: each edge's car speed scaled by its congestion ratio,
//! as Valhalla's 2016 five-minute buckets per week.
//!
//! An edge's ratio by time bin comes from what buses saw on it ([`crate::ratios`]), and where
//! they saw nothing (most edges: no bus runs there, or not at that hour), from its road class's
//! ratio for that bin. A class with no ratio for a bin leaves the speed as it is (ratio 1).
//! Smarter filling, using the graph's connectivity, comes later.
//!
//! An edge approaching a traffic signal can also carry a fixed delay at free flow: base speeds
//! (OSM defaults) assume an empty junction, while even at night a light costs a few seconds.
//! The delay goes into the free-flow time, and the ratio scales that whole time, as the ratios
//! were measured on bus times that include signals ([`free_flow_kph`]).
//!
//! The bins are hours; the buckets interpolate linearly between hour centers (hour `h` is at
//! `h:30`), across midnight and the week's wrap, so speeds don't step on the hour.

use std::collections::HashMap;

use valhalla_graphtile::graph_tile::predicted_speeds::BUCKETS_PER_WEEK;

use crate::time_bin::{DayType, TimeBin};

/// Hours in a week.
const HOURS_PER_WEEK: usize = 7 * 24;
/// Hours in a week, as a float.
const HOURS_PER_WEEK_F64: f64 = 168.0;
/// Minutes in a bucket.
const BUCKET_MINUTES: f64 = 5.0;

/// Where an edge's ratio for a bin came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    /// Buses on this edge.
    Observed,
    /// Its road class's ratio for the bin.
    ClassPrior,
    /// Nothing known: unchanged.
    None,
}

/// Ratios by time bin: observed per directed edge, and priors per road class.
#[derive(Clone, Debug, Default)]
pub struct RatioTable {
    pub observed: HashMap<u64, [Option<f64>; TimeBin::COUNT]>,
    pub priors: HashMap<String, [Option<f64>; TimeBin::COUNT]>,
}

impl RatioTable {
    /// An edge's ratio per bin, and where each came from.
    pub fn ratios(
        &self,
        edge_id: u64,
        road_class: &str,
    ) -> ([f64; TimeBin::COUNT], [Source; TimeBin::COUNT]) {
        let observed = self.observed.get(&edge_id);
        let prior = self.priors.get(road_class);
        let mut ratios = [1.0; TimeBin::COUNT];
        let mut sources = [Source::None; TimeBin::COUNT];
        for bin in 0..TimeBin::COUNT {
            if let Some(r) = observed.and_then(|o| o[bin]) {
                ratios[bin] = r;
                sources[bin] = Source::Observed;
            } else if let Some(r) = prior.and_then(|p| p[bin]) {
                ratios[bin] = r;
                sources[bin] = Source::ClassPrior;
            }
        }
        (ratios, sources)
    }
}

/// The time bin of an hour of the week, counted from Sunday 00:00 as Valhalla's buckets are.
fn bin_of_hour(hour_of_week: usize) -> TimeBin {
    let h = hour_of_week % HOURS_PER_WEEK;
    let day = match h / 24 {
        0 => DayType::Sunday,
        6 => DayType::Saturday,
        _ => DayType::Weekday,
    };
    #[expect(
        clippy::cast_possible_truncation,
        reason = "an hour of the day, below 24"
    )]
    let hour = (h % 24) as u8;
    // Every day type and hour below 24 is a bin.
    TimeBin::from_parts(day, hour).unwrap_or_else(|| unreachable!("hour {hour} is below 24"))
}

/// A ratio per Valhalla bucket (five minutes, from Sunday 00:00), interpolated between hour
/// centers.
pub fn bucket_ratios(ratios: &[f64; TimeBin::COUNT]) -> [f64; BUCKETS_PER_WEEK] {
    let mut out = [1.0; BUCKETS_PER_WEEK];
    for (k, r) in out.iter_mut().enumerate() {
        #[expect(clippy::cast_precision_loss, reason = "a bucket index below 2016")]
        let minute = (k as f64 + 0.5) * BUCKET_MINUTES;
        // Hours since the first hour center, Sunday 00:30.
        let x = (minute / 60.0 - 0.5).rem_euclid(HOURS_PER_WEEK_F64);
        let below = x.floor();
        let t = x - below;
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a whole hour of the week, 0 to 167"
        )]
        let h0 = below as usize;
        let r0 = ratios[bin_of_hour(h0).index()];
        let r1 = ratios[bin_of_hour(h0 + 1).index()];
        *r = r0 + (r1 - r0) * t;
    }
    out
}

/// The mean weekday ratio over Valhalla's daytime (07:00 to 19:00), for the constrained-flow
/// speed routing uses when a request has no time.
pub fn daytime_ratio(ratios: &[f64; TimeBin::COUNT]) -> f64 {
    let hours = 7..19u8;
    let n = hours.len();
    let sum: f64 = hours
        .filter_map(|h| TimeBin::from_parts(DayType::Weekday, h))
        .map(|b| ratios[b.index()])
        .sum();
    #[expect(clippy::cast_precision_loss, reason = "twelve hours")]
    let n = n as f64;
    sum / n
}

/// An edge's free-flow speed, in km/h: its base speed over its length, plus a fixed delay
/// (seconds) at its end, as one speed. At least 1 km/h, so a very short edge with a delay
/// still has a usable speed.
pub fn free_flow_kph(base_kph: f64, length_m: f64, delay_s: f64) -> f64 {
    if delay_s <= 0.0 || length_m <= 0.0 || base_kph <= 0.0 {
        return base_kph;
    }
    let seconds = length_m / (base_kph / 3.6) + delay_s;
    (length_m / seconds * 3.6).max(1.0)
}

/// Speeds per bucket, in km/h, from a base speed and the bucket ratios.
pub fn bucket_speeds(base_kph: f64, ratios: &[f64; BUCKETS_PER_WEEK]) -> [f32; BUCKETS_PER_WEEK] {
    #[expect(clippy::cast_possible_truncation, reason = "km/h fits an f32")]
    ratios.map(|r| (base_kph * r) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(r: f64) -> [f64; TimeBin::COUNT] {
        [r; TimeBin::COUNT]
    }

    #[test]
    fn hours_of_the_week_start_on_sunday() {
        assert_eq!(bin_of_hour(0).day_type(), DayType::Sunday);
        assert_eq!(bin_of_hour(23).hour(), 23);
        assert_eq!(bin_of_hour(24).day_type(), DayType::Weekday);
        assert_eq!(bin_of_hour(6 * 24 + 5).day_type(), DayType::Saturday);
        assert_eq!(
            bin_of_hour(HOURS_PER_WEEK).day_type(),
            DayType::Sunday,
            "wraps"
        );
    }

    #[test]
    fn buckets_interpolate_between_hour_centers() {
        let mut r = flat(1.0);
        // Weekdays at 17:00 are half speed.
        r[TimeBin::from_parts(DayType::Weekday, 17).unwrap().index()] = 0.5;
        let b = bucket_ratios(&r);
        // Monday is buckets 288 to 575; 17:30 is the center of hour 17.
        let at = |day: usize, h: usize, m: usize| b[(day * 24 + h) * 12 + m / 5];
        assert!((at(1, 17, 30) - 0.5).abs() < 0.03, "{}", at(1, 17, 30));
        // 17:00 is halfway between 16:30 (1.0) and 17:30 (0.5).
        assert!((at(1, 17, 0) - 0.75).abs() < 0.03, "{}", at(1, 17, 0));
        assert!((at(1, 12, 0) - 1.0).abs() < 1e-12);
        // Sunday has no 17:00 dip.
        assert!((at(0, 17, 30) - 1.0).abs() < 1e-12);
        let flat_b = bucket_ratios(&flat(0.8));
        assert!(flat_b.iter().all(|&x| (x - 0.8).abs() < 1e-12));
    }

    #[test]
    fn the_week_wraps_smoothly() {
        let mut r = flat(1.0);
        // Saturday 23:00 slow, Sunday 00:00 normal: Sunday 00:00 sits halfway between.
        r[TimeBin::from_parts(DayType::Saturday, 23).unwrap().index()] = 0.6;
        let b = bucket_ratios(&r);
        assert!((b[0] - 0.8).abs() < 0.03, "{}", b[0]);
        assert!((b[BUCKETS_PER_WEEK - 6] - 0.6).abs() < 0.03);
    }

    #[test]
    fn ratios_prefer_observed_then_class_then_one() {
        let noon = TimeBin::from_parts(DayType::Weekday, 12).unwrap().index();
        let five = TimeBin::from_parts(DayType::Weekday, 17).unwrap().index();
        let mut table = RatioTable::default();
        let mut obs = [None; TimeBin::COUNT];
        obs[noon] = Some(0.7);
        table.observed.insert(42, obs);
        let mut prior = [None; TimeBin::COUNT];
        prior[noon] = Some(0.9);
        prior[five] = Some(0.8);
        table.priors.insert("Primary".to_owned(), prior);
        let (r, s) = table.ratios(42, "Primary");
        assert_eq!((r[noon], s[noon]), (0.7, Source::Observed));
        assert_eq!((r[five], s[five]), (0.8, Source::ClassPrior));
        assert_eq!((r[0], s[0]), (1.0, Source::None));
        let (r, s) = table.ratios(7, "Residential");
        assert!(r.iter().all(|&x| (x - 1.0).abs() < f64::EPSILON));
        assert!(s.iter().all(|&x| x == Source::None));
    }

    #[test]
    fn free_flow_adds_the_delay_as_time() {
        // 100 m at 36 km/h is 10 s; with 5 s more, 15 s: 24 km/h.
        assert!((free_flow_kph(36.0, 100.0, 5.0) - 24.0).abs() < 1e-9);
        assert!((free_flow_kph(36.0, 100.0, 0.0) - 36.0).abs() < 1e-12);
        // 0.5 m with 5 s would be 0.36 km/h: floored at 1.
        assert!((free_flow_kph(36.0, 0.5, 5.0) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn daytime_and_speeds() {
        let mut r = flat(1.0);
        for h in 7..13 {
            r[TimeBin::from_parts(DayType::Weekday, h).unwrap().index()] = 0.5;
        }
        assert!((daytime_ratio(&r) - 0.75).abs() < 1e-12);
        let s = bucket_speeds(40.0, &[0.5; BUCKETS_PER_WEEK]);
        assert!(s.iter().all(|&x| (x - 20.0).abs() < 1e-6));
    }
}
