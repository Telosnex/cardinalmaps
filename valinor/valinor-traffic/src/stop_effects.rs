//! What a scheduled bus stop costs a bus beyond dwell, per stop, for taking it out of bus
//! times on the edges buses cover ([`crate::separated`]).
//!
//! A car on an edge buses cover takes the bus's dwell-removed time less what the bus's stops
//! cost it on top of dwell (decelerating, pulling in and out, waiting to merge). That cost is
//! measured directly by comparing routes that stop on a road segment with routes that don't, on
//! the same segment, date, and hour, with turns at both ends controlled
//! (`eval/cross_route/stop_effect.py`; [`StopSeconds::MEASURED`] has the values and their
//! intervals). It belongs where a shape actually stops, and only to the shapes that stop there:
//! the per-kilometer term the regression gives ([`crate::separated::Coefficients`]'s
//! `bus_stop_s_per_km`) came out about 1.6 times too big and fell on every covered kilometer,
//! including the 30% to 50% of arterial kilometers where no bus stops, making car times on
//! covered arterials about 5% to 7% too fast.
//!
//! # Where the correction goes
//!
//! Bus times on an edge are stretch times ([`crate::ratios`]): each stretch's pace in a bin is
//! its whole time over its whole length, and an edge's pace is the passage-weighted mean of the
//! paces of the stretches covering it, over every shape on it. A stop's cost is in its
//! stretch's time, so it is spread over the stretch with everything else. The correction is
//! made the same way, so that it takes out exactly what the edge's bus time holds: each
//! stretch-bin's stop seconds ([`stop_seconds_between`]) over its length is a pace, pooled per
//! edge and bin with the same passage weights ([`EdgeStopPaces`]). That makes an edge-bin's
//! correction the sum over the shapes seen on it of the shape's share of the bin's passages
//! times its stretch's stop seconds, shared out by length. Taking the seconds off only the edge
//! a stop is on would take too much off that edge (often all the way to the speed cap, on a
//! short one) and leave the rest of the stretch slow, though a route over the whole stretch
//! would come to the same time.

use std::collections::HashMap;

use crate::time_bin::TimeBin;
use crate::travel_times::StopClass;

/// Seconds a scheduled stop costs a bus beyond dwell, by the stop's class.
///
/// Never negative: [`StopSeconds::seconds`] reads a negative value as 0.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StopSeconds {
    pub mid_block: f64,
    pub far_side: f64,
    pub near_side: f64,
    /// Near and far side at once.
    pub both: f64,
    pub other: f64,
}

impl StopSeconds {
    /// The cross-route measurement on King County Metro (75 days, 2026-09-09 to 11-22):
    /// stopping against non-stopping patterns of different routes on the same road segment and
    /// in the same date and hour, both coming from and going on to the same segments, single
    /// stops, mean unflagged time, each segment weighted equally, 95% bootstrap over segments
    /// (`kcm/cross-route/stop_effect_dh.txt`):
    /// - mid-block 2.34 s [1.14, 3.50] (102 segments);
    /// - far-side 3.74 s [1.39, 5.70] (60 segments);
    /// - near-side -1.76 s [-4.46, 0.68] (34 segments), taken as 0: the near-side floor in
    ///   dwell removal already keeps a near-side stop's time with the signal it waits at;
    /// - both near and far side 1.95 s, from a single segment (70 such stops in the network);
    /// - other 4.96 s [3.28, 6.73] (55 segments).
    ///
    /// Over all single stops, 2.68 s [1.75, 3.50]. Nothing spills onto the segments either
    /// side, and there is no clear dependence on the time of day. More where buses visibly
    /// stop more often ([`FlagShareScale`]).
    pub const MEASURED: Self = Self {
        mid_block: 2.34,
        far_side: 3.74,
        near_side: 0.0,
        both: 1.95,
        other: 4.96,
    };

    /// The seconds for a stop of `class`, at least 0.
    #[inline]
    #[must_use]
    pub const fn seconds(&self, class: StopClass) -> f64 {
        match class {
            StopClass::MidBlock => self.mid_block,
            StopClass::FarSide => self.far_side,
            StopClass::NearSide => self.near_side,
            StopClass::Both => self.both,
            StopClass::Other => self.other,
        }
        .max(0.0)
    }
}

impl Default for StopSeconds {
    fn default() -> Self {
        Self::MEASURED
    }
}

/// The stop classes as [`StopClass::as_str`] names them, back.
#[inline]
pub fn parse_stop_class(name: &str) -> Option<StopClass> {
    match name {
        "mid_block" => Some(StopClass::MidBlock),
        "far_side" => Some(StopClass::FarSide),
        "near_side" => Some(StopClass::NearSide),
        "both" => Some(StopClass::Both),
        "other" => Some(StopClass::Other),
        _ => None,
    }
}

/// A stop's seconds scaled by how often buses visibly stop there: by
/// `1 + slope * (share - reference)`, at least 0, where `share` is the stop's share of passages
/// with a `STOPPED_AT` report (`travel-times`' `stopped_share`). A stop without one keeps its
/// class's seconds.
///
/// The measurement found single stops costing 2.2 s where under a fifth of passages stop
/// visibly, 3.3 s from a fifth to two fifths, 4.6 s to three fifths, and 6.1 s above (not
/// near-side stops, segments weighted equally).
///
/// Off by default: with `travel-times`' `stopped_share` (what the pipeline has), fitted on half
/// the cross-route segments and scored on the other (`eval/cross_route/flag_scale.py`), the
/// scaling left less squared stopper / non-stopper gap in 82% of random halvings, but by an
/// amount within noise (the interval excluded 0 in 26% of them); fitted on all segments,
/// `reference` 0.287 and `slope` 1.57.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlagShareScale {
    /// The share at which a stop takes its class's seconds as they are.
    pub reference: f64,
    /// The change in the factor per unit of share.
    pub slope: f64,
}

impl FlagShareScale {
    /// The factor for a stop with `share` (none: 1).
    #[inline]
    #[must_use]
    pub fn factor(&self, share: Option<f64>) -> f64 {
        match share {
            Some(s) if s.is_finite() => (1.0 + self.slope * (s - self.reference)).max(0.0),
            _ => 1.0,
        }
    }
}

/// A scheduled stop on a shape.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScheduledStop {
    /// Meters along the shape.
    pub along_m: f64,
    pub class: StopClass,
    /// The share of passages with a `STOPPED_AT` report there, if any passed.
    pub stopped_share: Option<f64>,
}

/// What the stops of a shape in `[start_m, end_m)` cost a bus beyond dwell, in seconds.
///
/// `stops` must be sorted by [`ScheduledStop::along_m`]. The half-open range counts a stop at a
/// stretch's start in that stretch, as `passages::stretch_facts` and `fit-separated` count
/// stops.
#[must_use]
pub fn stop_seconds_between(
    stops: &[ScheduledStop],
    start_m: f64,
    end_m: f64,
    seconds: &StopSeconds,
    scale: Option<&FlagShareScale>,
) -> f64 {
    let first = stops.partition_point(|s| s.along_m < start_m);
    let last = stops.partition_point(|s| s.along_m < end_m).max(first);
    stops[first..last]
        .iter()
        .map(|s| seconds.seconds(s.class) * scale.map_or(1.0, |f| f.factor(s.stopped_share)))
        .sum()
}

/// Passages and the passage-weighted sum of stop paces (seconds per meter) of one edge-bin.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct PaceSum {
    passages: u64,
    weighted_s_per_m: f64,
}

/// Stop paces pooled per edge and bin, as `ratios` pools stretch paces into an edge's bus pace:
/// each stretch-bin counts once per edge of the stretch, weighted by its passages.
#[derive(Clone, Debug, Default)]
pub struct EdgeStopPaces {
    sums: HashMap<u64, [PaceSum; TimeBin::COUNT]>,
}

/// One edge-bin's pooled stop pace.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EdgeStopPace {
    /// The passages pooled, which are the edge-bin's passages in `edge_ratios.parquet`.
    pub passages: u64,
    /// Seconds per meter to take off the edge's bus time.
    pub s_per_m: f64,
}

impl EdgeStopPaces {
    /// Adds a stretch-bin with `passages` passages and `s_per_m` stop pace to an edge.
    #[inline]
    pub fn add(&mut self, edge_id: u64, bin: TimeBin, passages: u32, s_per_m: f64) {
        let sum = &mut self
            .sums
            .entry(edge_id)
            .or_insert([PaceSum::default(); TimeBin::COUNT])[bin.index()];
        sum.passages += u64::from(passages);
        sum.weighted_s_per_m += f64::from(passages) * s_per_m;
    }

    /// The pooled stop pace of an edge-bin, if a stretch with passages covers it then.
    #[inline]
    #[must_use]
    pub fn get(&self, edge_id: u64, bin: TimeBin) -> Option<EdgeStopPace> {
        self.sums.get(&edge_id).and_then(|s| pooled(s[bin.index()]))
    }

    /// Every edge-bin with passages, by edge ID and then bin.
    pub fn iter_sorted(&self) -> impl Iterator<Item = (u64, TimeBin, EdgeStopPace)> + '_ {
        let mut ids: Vec<u64> = self.sums.keys().copied().collect();
        ids.sort_unstable();
        ids.into_iter().flat_map(move |id| {
            let sums = &self.sums[&id];
            TimeBin::all().filter_map(move |b| pooled(sums[b.index()]).map(|p| (id, b, p)))
        })
    }

    /// How many edges have any.
    #[inline]
    #[must_use]
    pub fn edges(&self) -> usize {
        self.sums.len()
    }
}

#[expect(clippy::cast_precision_loss, reason = "passage counts far below 2^52")]
fn pooled(s: PaceSum) -> Option<EdgeStopPace> {
    (s.passages > 0).then(|| EdgeStopPace {
        passages: s.passages,
        s_per_m: s.weighted_s_per_m / s.passages as f64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time_bin::DayType;

    fn stop(along_m: f64, class: StopClass, stopped_share: Option<f64>) -> ScheduledStop {
        ScheduledStop {
            along_m,
            class,
            stopped_share,
        }
    }

    #[test]
    fn measured_values_and_no_negative_seconds() {
        let s = StopSeconds::MEASURED;
        assert!((s.seconds(StopClass::MidBlock) - 2.34).abs() < 1e-12);
        assert!((s.seconds(StopClass::FarSide) - 3.74).abs() < 1e-12);
        assert!(s.seconds(StopClass::NearSide).abs() < 1e-12);
        assert!((s.seconds(StopClass::Both) - 1.95).abs() < 1e-12);
        assert!((s.seconds(StopClass::Other) - 4.96).abs() < 1e-12);
        let negative = StopSeconds {
            near_side: -1.76,
            ..s
        };
        assert!(negative.seconds(StopClass::NearSide).abs() < 1e-12);
        assert_eq!(StopSeconds::default(), s);
    }

    #[test]
    fn classes_parse_back() {
        for c in [
            StopClass::MidBlock,
            StopClass::FarSide,
            StopClass::NearSide,
            StopClass::Both,
            StopClass::Other,
        ] {
            assert_eq!(parse_stop_class(c.as_str()), Some(c));
        }
        assert_eq!(parse_stop_class("class"), None);
    }

    #[test]
    fn stops_count_in_a_half_open_range() {
        let s = StopSeconds::MEASURED;
        let stops = [
            stop(0.0, StopClass::MidBlock, None),
            stop(150.0, StopClass::FarSide, None),
            stop(150.0, StopClass::NearSide, None),
            stop(300.0, StopClass::Other, None),
        ];
        // [0, 300): the stop at the start counts, the one at the end doesn't.
        assert!((stop_seconds_between(&stops, 0.0, 300.0, &s, None) - (2.34 + 3.74)).abs() < 1e-12);
        assert!((stop_seconds_between(&stops, 300.0, 500.0, &s, None) - 4.96).abs() < 1e-12);
        assert!(stop_seconds_between(&stops, 160.0, 290.0, &s, None).abs() < 1e-12);
        assert!(stop_seconds_between(&[], 0.0, 1e9, &s, None).abs() < 1e-12);
        // An empty or inverted range holds nothing.
        assert!(stop_seconds_between(&stops, 150.0, 150.0, &s, None).abs() < 1e-12);
        assert!(stop_seconds_between(&stops, 400.0, 100.0, &s, None).abs() < 1e-12);
    }

    #[test]
    fn flag_share_scales_each_stop() {
        let scale = FlagShareScale {
            reference: 0.2,
            slope: 5.0,
        };
        assert!((scale.factor(Some(0.2)) - 1.0).abs() < 1e-12);
        assert!((scale.factor(Some(0.6)) - 3.0).abs() < 1e-12);
        // Never below 0, and 1 without a share.
        assert!(scale.factor(Some(0.0)).abs() < 1e-12);
        assert!((scale.factor(None) - 1.0).abs() < 1e-12);
        assert!((scale.factor(Some(f64::NAN)) - 1.0).abs() < 1e-12);
        let stops = [
            stop(10.0, StopClass::MidBlock, Some(0.4)),
            stop(20.0, StopClass::Other, None),
        ];
        let got = stop_seconds_between(&stops, 0.0, 100.0, &StopSeconds::MEASURED, Some(&scale));
        assert!((got - (2.34 * 2.0 + 4.96)).abs() < 1e-12, "{got}");
    }

    #[test]
    fn edges_pool_stop_paces_by_passages() {
        let bin = TimeBin::from_parts(DayType::Weekday, 8).unwrap();
        let other = TimeBin::from_parts(DayType::Sunday, 3).unwrap();
        let mut p = EdgeStopPaces::default();
        // Two shapes on edge 7: one stopping (3 s over a 300 m stretch, 10 passages), one not
        // (30 passages): a quarter of 0.01 s/m.
        p.add(7, bin, 10, 3.0 / 300.0);
        p.add(7, bin, 30, 0.0);
        p.add(9, other, 5, 0.02);
        let e = p.get(7, bin).unwrap();
        assert_eq!(e.passages, 40);
        assert!((e.s_per_m - 0.0025).abs() < 1e-15);
        assert_eq!(p.get(7, other), None);
        assert_eq!(p.get(8, bin), None);
        let all: Vec<(u64, TimeBin, u64)> = p
            .iter_sorted()
            .map(|(e, b, x)| (e, b, x.passages))
            .collect();
        assert_eq!(all, vec![(7, bin, 40), (9, other, 5)]);
        assert_eq!(p.edges(), 2);
    }
}
