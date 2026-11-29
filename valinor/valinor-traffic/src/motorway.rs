//! Motorway car speeds from bus congestion ratios.
//!
//! On motorways a bus is a poor stand-in for a car at free flow: buses hold well under car
//! speeds on an empty motorway (King County Metro's top out near 62 mph), so neither per-edge
//! bus speeds nor a factor on the default speed fit by bus times give a car's night speed. In
//! traffic a bus in a general-purpose lane moves with the cars around it. What carries over
//! is how far traffic slows buses below their own free flow: a congestion ratio, applied to a
//! car's free-flow speed.
//!
//! Per road segment (`road_units`) and passage:
//!
//! 1. Only segments at least [`MIN_MAINLINE_SHARE`] mainline motorway by length and at least
//!    [`MIN_SEGMENT_M`] long count ([`is_mainline`]: road class motorway, not a ramp or other
//!    `*_link`). Passages of a shape that has a scheduled stop on any of the segment's links
//!    are dropped.
//! 2. A passage's speed is the segment length over its interpolated crossing time, kept
//!    between [`MIN_BUS_MPS`] and [`MAX_BUS_MPS`] ([`bus_speed`]). Its hour is the local hour
//!    of its midpoint, its day type weekday (less holidays), Saturday or Sunday.
//! 3. Each pattern (segment and shape) gets a bus free-flow speed: the median speed of its
//!    night passages (local hours 21 to 05, every day) when it has at least
//!    [`MIN_PATTERN_NIGHT_PASSAGES`], else the median of the segment's night passages from
//!    every shape. Where no shape runs on the segment at night (peak-only commuter routes), a
//!    pattern with at least [`MIN_PATTERN_DAY_PASSAGES`] other passages (any hour outside the
//!    night, every day) takes the [`DAYTIME_FREE_FLOW_QUANTILE`] quantile of their speeds, but
//!    no less than [`DAYTIME_FREE_FLOW_FLOOR_OVER_DEFAULT`] of the segment's default speed
//!    ([`Params::daytime_free_flow`]). Otherwise it has none, and its passages are left out
//!    ([`pattern_free_flows`]).
//! 4. Per segment, day type and hour, passages are pooled across patterns ([`cells`]):
//!    `vb` is their harmonic mean speed, `bff` the harmonic mean of their patterns' free flows,
//!    and `r = min(vb / bff, 1)`. A cell needs [`MIN_CELL_PASSAGES`] to count.
//! 5. A car's speed is `F · r`, with `F` the edge's car free flow ([`car_free_flow_mps`]): its
//!    default speed, by policy, since an ETA never assumes driving above it. In
//!    congested cells (`r` below [`HYBRID_BELOW_RATIO`]) the hybrid form is used instead: a
//!    cell mixes free passages (a bus at its own free flow while cars run at `F`) with
//!    congested ones (bus and cars at one speed), so in time terms
//!    `1/v = 1/vb − φ·(1/bff − 1/F)`, with `φ` the share of the cell's passages at
//!    [`FREE_PASSAGE_RATIO`] of their free flow or more ([`estimate`]). Speeds are capped at
//!    [`MAX_MPH`].
//! 6. Every mainline edge of a segment takes the segment's cell, with its own `F`; an edge in
//!    several segments (they overlap at branch points) takes their passage-weighted harmonic
//!    mean ([`combine`]).
//! 7. Mainline edges with no usable cell for a bin take a regional prior ([`prior_mps`]):
//!    `F · (1 − gain · (1 − R_norm))`, where `R_norm` is the mean `r` of the region's usable
//!    cells for the bin over the mean for hours 0 to 4 of its day type, at most 1
//!    ([`RegionalRatio`]). The mean is a plain one over cells, not weighted by passages.
//!
//! # Calibrated constants
//!
//! One constant is not measured from bus data. It describes how buses relate to cars, and was
//! calibrated in one region only: against WSDOT freeway loop detectors on the Seattle area's
//! motorways, with King County Metro buses, fall 2026, checked held out by corridor. It is
//! knowledge about buses and cars to re-check elsewhere, not data about these roads.
//!
//! - [`PRIOR_CONGESTION_GAIN`]: 1, so a motorway without bus data is taken to be as congested as
//!   the region's motorways with it. This one is a neutral choice and not the fit: at stations no
//!   bus segment covers, loop speeds fit the prior `F · (1 − gain · (1 − R_norm))` best with a
//!   gain of 0.95 (the best value on 10 of 13 routes, held out by route), which is too close to 1
//!   to adopt from one region. With `F` at the default speed plus 4 mph, as it was before car
//!   free flow became the default speed by policy, the fit was about 1.5, and that left peak
//!   trip times on motorways without bus data 8 to 12% slow.
//!
//! Car free flow `F` is the default speed by policy; measured free flow on Seattle freeways was
//! about 4 mph higher.
//!
//! The hybrid's thresholds ([`HYBRID_BELOW_RATIO`], [`FREE_PASSAGE_RATIO`]) came from the
//! same study, and a refit under the same policy found no gain from changing them.
//! The gain is a parameter ([`Params`]) defaulting to its value. The daytime
//! free-flow fallback's quantile and floor ([`DAYTIME_FREE_FLOW_QUANTILE`],
//! [`DAYTIME_FREE_FLOW_FLOOR_OVER_DEFAULT`]) were fit on the same region's buses.

use std::collections::HashMap;
use std::hash::BuildHasher;

use valhalla_graphtile::graph_tile::DirectedEdge;
use valhalla_graphtile::{RoadClass, RoadUse};

use crate::time_bin::{DayType, TimeBin};

/// Meters per second in a mile per hour.
pub const MPS_PER_MPH: f64 = 0.447_04;

/// The share of a segment's length that must be mainline motorway for it to count.
pub const MIN_MAINLINE_SHARE: f64 = 0.8;

/// The shortest segment that counts, in meters.
///
/// A passage's crossing time is interpolated between vehicle reports and kept in whole
/// seconds, so its error does not shrink with the segment: over a short one it is a large share
/// of the time. On King County Metro's eligible segments (75 days), the robust spread of
/// night passage speeds (1.4826 times the median absolute deviation of log speed) falls with
/// length as about `sqrt(0.0087 + 551 / L²)`: 0.60 under 60 m, 0.20 at 120 to 203 m, 0.13 at
/// 203 to 300 m, 0.09 at 400 to 1,000 m, and 0.05 over 1 km. Under 60 m, 85% of usable night
/// cells read as congested (`r` below 0.85, against 2 to 7% on longer segments), and speeds
/// come out at 26 to 40 km/h on empty motorways. The model's calibration (see the module docs)
/// never saw a segment under 203 m, and segments shorter than that are noisier than any it
/// saw; between 60 and 200 m only three segments had usable cells, too few to show the model
/// holds there. So 200 m, the same bound `ratios` puts on its stretches. A crossing at a bus's
/// top speed over 200 m takes about 7 s, where whole-second rounding alone is a 4% spread.
pub const MIN_SEGMENT_M: f64 = 200.0;

/// Bus passage speeds outside this range (meters per second) are left out as implausible.
pub const MIN_BUS_MPS: f64 = 1.3;
pub const MAX_BUS_MPS: f64 = 38.0;

/// Night passages a pattern needs for a free-flow speed of its own.
pub const MIN_PATTERN_NIGHT_PASSAGES: usize = 15;

/// Passages outside the night a pattern needs for a daytime free flow, where the segment has
/// no night passages at all.
pub const MIN_PATTERN_DAY_PASSAGES: usize = 30;

/// The quantile of a pattern's passage speeds outside the night taken as its free flow, where
/// the segment has no night passages at all.
///
/// Peak-only commuter routes never run at night, but even at the peak some of their passages
/// run free. On 440 King County Metro patterns that do have night data, the 0.9 quantile of
/// their weekday peak-hour passage speeds was within +6% of their night median (the median
/// over patterns), with a mean absolute error of 8%, and unbiased on the most congested
/// patterns. Calibrated on Seattle-area data, like the module's other constants.
pub const DAYTIME_FREE_FLOW_QUANTILE: f64 = 0.9;

/// The least a daytime free flow can be, as a share of the segment's default speed.
///
/// A pattern congested all day has no free passages for [`DAYTIME_FREE_FLOW_QUANTILE`] to
/// find. Bus night free flow is about 0.93 of the default speed on King County Metro's
/// motorway segments; the floor is 0.9 of that. Calibrated on Seattle-area data, like the
/// module's other constants.
pub const DAYTIME_FREE_FLOW_FLOOR_OVER_DEFAULT: f64 = 0.84;

/// Passages a segment cell needs to count.
pub const MIN_CELL_PASSAGES: usize = 5;

/// How much the prior scales the regional slowdown.
///
/// At 1, a motorway without bus data is taken to be as congested as the region's motorways with
/// it. That is a neutral choice until the gain is calibrated in more than one region: Seattle-area
/// freeway loop detectors fit 0.95, with car free flow at the default speed.
/// See the module docs.
pub const PRIOR_CONGESTION_GAIN: f64 = 1.0;

/// Below this cell ratio, the hybrid form applies.
///
/// A refit under the default-speed free-flow policy found no gain from changing it.
pub const HYBRID_BELOW_RATIO: f64 = 0.85;

/// A passage at this share of its pattern's free flow or more counts as free in a cell's `φ`.
///
/// A refit under the default-speed free-flow policy found no gain from changing it.
pub const FREE_PASSAGE_RATIO: f64 = 0.8;

/// No motorway speed is above this, in mph.
pub const MAX_MPH: f64 = 85.0;

/// Whether a local hour is night, for bus free flow: 21:00 to 05:59.
#[inline]
pub const fn is_night_hour(hour: u8) -> bool {
    hour >= 21 || hour < 6
}

/// Whether an edge is mainline motorway: road class motorway, an ordinary road (not a ramp or
/// turn channel), and not an OSM `*_link`.
#[inline]
pub fn is_mainline(edge: &DirectedEdge) -> bool {
    edge.classification() == RoadClass::Motorway
        && !edge.is_link()
        && matches!(edge.road_use(), Ok(RoadUse::Road))
}

/// The estimator's parameters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Params {
    pub prior_congestion_gain: f64,
    /// Whether congested cells take the hybrid form.
    pub hybrid: bool,
    pub min_cell_passages: usize,
    /// Whether patterns on segments with no night passages take a daytime free flow
    /// ([`pattern_free_flows`]).
    pub daytime_free_flow: bool,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            prior_congestion_gain: PRIOR_CONGESTION_GAIN,
            hybrid: true,
            min_cell_passages: MIN_CELL_PASSAGES,
            daytime_free_flow: true,
        }
    }
}

/// A bus passage's speed over a segment, in meters per second, if the crossing time is
/// positive and the speed plausible.
#[inline]
pub fn bus_speed(length_m: f64, crossing_s: f64) -> Option<f64> {
    if crossing_s <= 0.0 {
        return None;
    }
    let v = length_m / crossing_s;
    (MIN_BUS_MPS..=MAX_BUS_MPS).contains(&v).then_some(v)
}

/// One kept passage of a segment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Obs {
    /// Its pattern within the segment (the shape, as any per-run index).
    pub pattern: u32,
    /// Its speed, in meters per second.
    pub v_mps: f64,
    /// The local hour of its midpoint.
    pub hour: u8,
    /// Its time bin; `None` on a holiday (it still counts toward free flow).
    pub bin: Option<TimeBin>,
}

/// The median, interpolated between the two middle values for an even count.
fn median(values: &mut [f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_unstable_by(f64::total_cmp);
    let mid = values.len() / 2;
    Some(if values.len().is_multiple_of(2) {
        f64::midpoint(values[mid - 1], values[mid])
    } else {
        values[mid]
    })
}

/// The `q` quantile (0 to 1), interpolated linearly between order statistics: at position
/// `q · (n − 1)` of the sorted values. `None` if there are no values or `q` is out of range.
fn quantile(values: &mut [f64], q: f64) -> Option<f64> {
    if values.is_empty() || !(0.0..=1.0).contains(&q) {
        return None;
    }
    values.sort_unstable_by(f64::total_cmp);
    #[expect(clippy::cast_precision_loss, reason = "passage counts far below 2^52")]
    let pos = q * (values.len() - 1) as f64;
    let lo = pos.floor();
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "pos is in 0..=len - 1, already floored"
    )]
    let i = lo as usize;
    let a = *values.get(i)?;
    let frac = pos - lo;
    Some(match values.get(i + 1) {
        Some(&b) if frac > 0.0 => a + frac * (b - a),
        _ => a,
    })
}

/// Where a pattern's free flow came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FreeFlowSource {
    /// Its own night passages.
    Own,
    /// The segment's night passages from every shape.
    Segment,
    /// Its own passages outside the night, on a segment with no night passages
    /// ([`DAYTIME_FREE_FLOW_QUANTILE`], [`DAYTIME_FREE_FLOW_FLOOR_OVER_DEFAULT`]).
    Daytime,
}

/// A pattern's passage speeds, split by night.
#[derive(Default)]
struct PatternSpeeds {
    night: Vec<f64>,
    day: Vec<f64>,
}

/// Each pattern's bus free-flow speed (meters per second) and where it came from, for a
/// segment with default speed `default_kph` (km/h, `None` if the tiles give none):
///
/// 1. the median of its own night passages, if it has at least
///    [`MIN_PATTERN_NIGHT_PASSAGES`] ([`FreeFlowSource::Own`]);
/// 2. else the median of the segment's night passages from every pattern
///    ([`FreeFlowSource::Segment`]);
/// 3. else, with [`Params::daytime_free_flow`] and at least [`MIN_PATTERN_DAY_PASSAGES`] of
///    its own passages outside the night, the [`DAYTIME_FREE_FLOW_QUANTILE`] quantile of their
///    speeds, raised to [`DAYTIME_FREE_FLOW_FLOOR_OVER_DEFAULT`] of the default speed if below
///    it (the quantile alone without a default speed) ([`FreeFlowSource::Daytime`]);
/// 4. else nothing: the pattern is absent.
///
/// Holiday passages count like any other here.
pub fn pattern_free_flows(
    obs: &[Obs],
    default_kph: Option<f64>,
    params: &Params,
) -> HashMap<u32, (f64, FreeFlowSource)> {
    let mut speeds: HashMap<u32, PatternSpeeds> = HashMap::new();
    let mut patterns: Vec<u32> = Vec::new();
    let mut all_night = Vec::new();
    for o in obs {
        let mine = speeds.entry(o.pattern).or_insert_with(|| {
            patterns.push(o.pattern);
            PatternSpeeds::default()
        });
        if is_night_hour(o.hour) {
            mine.night.push(o.v_mps);
            all_night.push(o.v_mps);
        } else {
            mine.day.push(o.v_mps);
        }
    }
    let segment = median(&mut all_night);
    let floor_mps = default_kph.map(|d| DAYTIME_FREE_FLOW_FLOOR_OVER_DEFAULT * d / 3.6);
    let mut out = HashMap::new();
    for p in patterns {
        let Some(mine) = speeds.get_mut(&p) else {
            continue;
        };
        let own = (mine.night.len() >= MIN_PATTERN_NIGHT_PASSAGES)
            .then(|| median(&mut mine.night))
            .flatten();
        if let Some(v) = own {
            out.insert(p, (v, FreeFlowSource::Own));
        } else if let Some(v) = segment {
            out.insert(p, (v, FreeFlowSource::Segment));
        } else if params.daytime_free_flow
            && mine.day.len() >= MIN_PATTERN_DAY_PASSAGES
            && let Some(q) = quantile(&mut mine.day, DAYTIME_FREE_FLOW_QUANTILE)
        {
            let v = floor_mps.map_or(q, |f| q.max(f));
            out.insert(p, (v, FreeFlowSource::Daytime));
        }
    }
    out
}

/// One segment's passages in one time bin, pooled across patterns.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cell {
    pub bin: TimeBin,
    /// Passages.
    pub n: usize,
    /// Their harmonic mean speed, in meters per second.
    pub vb: f64,
    /// The harmonic mean of their patterns' free flows, in meters per second.
    pub bff: f64,
    /// `min(vb / bff, 1)`.
    pub r: f64,
    /// The share of passages at [`FREE_PASSAGE_RATIO`] of their free flow or more.
    pub phi: f64,
}

impl Cell {
    /// Whether the cell has enough passages to count.
    #[inline]
    pub const fn usable(&self, params: &Params) -> bool {
        self.n >= params.min_cell_passages
    }
}

/// A segment's cells, in bin order: every bin with a passage of a pattern with a free flow,
/// holidays left out.
pub fn cells<S: BuildHasher>(
    obs: &[Obs],
    free_flows: &HashMap<u32, (f64, FreeFlowSource), S>,
) -> Vec<Cell> {
    // Per bin: passages, sum of 1/v, sum of 1/bus_ff, free passages.
    let mut acc = [(0usize, 0.0, 0.0, 0usize); TimeBin::COUNT];
    for o in obs {
        let (Some(bin), Some(&(ff, _))) = (o.bin, free_flows.get(&o.pattern)) else {
            continue;
        };
        let a = &mut acc[bin.index()];
        a.0 += 1;
        a.1 += 1.0 / o.v_mps;
        a.2 += 1.0 / ff;
        if o.v_mps / ff >= FREE_PASSAGE_RATIO {
            a.3 += 1;
        }
    }
    TimeBin::all()
        .zip(acc)
        .filter(|(_, a)| a.0 > 0)
        .map(|(bin, (n, inv_v, inv_ff, free))| {
            #[expect(clippy::cast_precision_loss, reason = "passage counts far below 2^52")]
            let (nf, freef) = (n as f64, free as f64);
            let (vb, bff) = (nf / inv_v, nf / inv_ff);
            Cell {
                bin,
                n,
                vb,
                bff,
                r: (vb / bff).min(1.0),
                phi: freef / nf,
            }
        })
        .collect()
}

/// A car's free-flow speed on an edge, in meters per second: its default speed (`default_kph`,
/// km/h), by policy (see the module docs).
#[inline]
pub const fn car_free_flow_mps(default_kph: f64) -> f64 {
    default_kph / 3.6
}

/// A cell's car speed both ways, in meters per second.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Estimate {
    /// `F · r`.
    pub ratio_mps: f64,
    /// The hybrid form where `r` is below [`HYBRID_BELOW_RATIO`], else `ratio_mps`.
    pub hybrid_mps: f64,
}

impl Estimate {
    /// The one the parameters choose.
    #[inline]
    pub const fn chosen(&self, params: &Params) -> f64 {
        if params.hybrid {
            self.hybrid_mps
        } else {
            self.ratio_mps
        }
    }
}

/// A cell's car speed for a car free flow `f_mps`, both ways, capped at [`MAX_MPH`].
pub fn estimate(cell: &Cell, f_mps: f64) -> Estimate {
    let cap = MAX_MPH * MPS_PER_MPH;
    let ratio_mps = (f_mps * cell.r).min(cap);
    let hybrid_mps = if cell.r < HYBRID_BELOW_RATIO {
        let inv = 1.0 / cell.vb - cell.phi * (1.0 / cell.bff - 1.0 / f_mps);
        1.0 / inv.max(1.0 / cap)
    } else {
        ratio_mps
    };
    Estimate {
        ratio_mps,
        hybrid_mps,
    }
}

/// The passage-weighted harmonic mean of `(passages, speed)` pairs: where segments overlap,
/// the speed that gives an edge the mean of their times, each counted by its passages.
pub fn combine(values: &[(usize, f64)]) -> Option<f64> {
    let (mut n, mut inv) = (0.0, 0.0);
    for &(k, v) in values {
        #[expect(clippy::cast_precision_loss, reason = "passage counts far below 2^52")]
        let k = k as f64;
        n += k;
        inv += k / v;
    }
    (n > 0.0 && inv > 0.0).then(|| n / inv)
}

/// The region's congestion by bin, from its usable cells.
#[derive(Clone, Debug, PartialEq)]
pub struct RegionalRatio {
    /// Usable cells per bin.
    pub cells: [usize; TimeBin::COUNT],
    /// Their mean `r`, per bin.
    pub mean_r: [Option<f64>; TimeBin::COUNT],
    /// The mean `r` of each day type's cells at hours 0 to 4 (weekday, Saturday, Sunday).
    pub night_r: [Option<f64>; 3],
    /// `min(mean_r / night_r, 1)`; 1 where either is unknown.
    pub r_norm: [f64; TimeBin::COUNT],
}

/// The index of a day type in [`RegionalRatio::night_r`].
#[inline]
const fn day_index(day: DayType) -> usize {
    match day {
        DayType::Weekday => 0,
        DayType::Saturday => 1,
        DayType::Sunday => 2,
    }
}

impl RegionalRatio {
    /// From usable cells (plain means over cells, each counted once).
    pub fn from_cells<'a>(usable: impl IntoIterator<Item = &'a Cell>) -> Self {
        let mut sum = [(0usize, 0.0); TimeBin::COUNT];
        let mut night = [(0usize, 0.0); 3];
        for c in usable {
            let s = &mut sum[c.bin.index()];
            s.0 += 1;
            s.1 += c.r;
            if c.bin.hour() <= 4 {
                let s = &mut night[day_index(c.bin.day_type())];
                s.0 += 1;
                s.1 += c.r;
            }
        }
        #[expect(clippy::cast_precision_loss, reason = "cell counts far below 2^52")]
        let mean = |(k, s): (usize, f64)| (k > 0).then(|| s / k as f64);
        let mean_r = sum.map(mean);
        let night_r = night.map(mean);
        let r_norm = std::array::from_fn(|i| {
            let Some(bin) = TimeBin::from_index(i) else {
                return 1.0;
            };
            match (mean_r[i], night_r[day_index(bin.day_type())]) {
                (Some(m), Some(n)) if n > 0.0 => (m / n).min(1.0),
                _ => 1.0,
            }
        });
        Self {
            cells: sum.map(|s| s.0),
            mean_r,
            night_r,
            r_norm,
        }
    }
}

/// The prior for a mainline edge in a bin with no usable cell, in meters per second:
/// `F · (1 − gain · (1 − r_norm))`, never below 0, capped at [`MAX_MPH`].
pub fn prior_mps(default_kph: f64, r_norm: f64, params: &Params) -> f64 {
    let f = car_free_flow_mps(default_kph);
    let factor = (1.0 - params.prior_congestion_gain * (1.0 - r_norm)).max(0.0);
    (f * factor).min(MAX_MPH * MPS_PER_MPH)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bin(day: DayType, hour: u8) -> TimeBin {
        TimeBin::from_parts(day, hour).unwrap()
    }

    fn obs(pattern: u32, v_mps: f64, day: Option<DayType>, hour: u8) -> Obs {
        Obs {
            pattern,
            v_mps,
            hour,
            bin: day.map(|d| bin(d, hour)),
        }
    }

    #[test]
    fn bus_speed_keeps_plausible_positive_crossings() {
        assert_eq!(bus_speed(1000.0, 40.0), Some(25.0));
        assert_eq!(bus_speed(1000.0, 0.0), None);
        assert_eq!(bus_speed(1000.0, -5.0), None);
        // 1000 m in 20 s is 50 m/s; in 1000 s, 1 m/s: both out.
        assert_eq!(bus_speed(1000.0, 20.0), None);
        assert_eq!(bus_speed(1000.0, 1000.0), None);
    }

    #[test]
    fn night_is_nine_pm_to_six_am() {
        let night: Vec<u8> = (0..24).filter(|&h| is_night_hour(h)).collect();
        assert_eq!(night, vec![0, 1, 2, 3, 4, 5, 21, 22, 23]);
    }

    #[test]
    fn median_interpolates_even_counts() {
        assert_eq!(median(&mut []), None);
        assert_eq!(median(&mut [3.0, 1.0, 2.0]), Some(2.0));
        assert_eq!(median(&mut [4.0, 1.0, 2.0, 3.0]), Some(2.5));
    }

    #[test]
    fn free_flow_is_own_then_segment_then_none() {
        let mut o = Vec::new();
        // Pattern 0: 15 night passages at 26 m/s (and a daytime one at 10).
        o.extend((0..15).map(|_| obs(0, 26.0, Some(DayType::Weekday), 23)));
        o.push(obs(0, 10.0, Some(DayType::Weekday), 8));
        // Pattern 1: two night passages (one on a holiday) at 20, too few of its own.
        o.push(obs(1, 20.0, Some(DayType::Sunday), 2));
        o.push(obs(1, 20.0, None, 5));
        // Pattern 2: daytime only.
        o.push(obs(2, 15.0, Some(DayType::Saturday), 12));
        let p = Params::default();
        let ff = pattern_free_flows(&o, Some(96.0), &p);
        assert_eq!(ff[&0], (26.0, FreeFlowSource::Own));
        // The segment's 17 night passages: 15 at 26 and 2 at 20; the median is 26.
        assert_eq!(ff[&1], (26.0, FreeFlowSource::Segment));
        assert_eq!(ff[&2], (26.0, FreeFlowSource::Segment));
        // No night passages anywhere, and too few daytime ones: nothing.
        let day_only = [obs(3, 15.0, Some(DayType::Weekday), 8)];
        assert!(pattern_free_flows(&day_only, Some(96.0), &p).is_empty());
        // The flag changes nothing where the segment has night passages.
        let off = Params {
            daytime_free_flow: false,
            ..p
        };
        assert_eq!(pattern_free_flows(&o, Some(96.0), &off), ff);
    }

    #[test]
    fn quantile_interpolates_between_order_statistics() {
        assert_eq!(quantile(&mut [], 0.9), None);
        assert_eq!(quantile(&mut [1.0], 1.5), None);
        assert_eq!(quantile(&mut [1.0], -0.1), None);
        assert_eq!(quantile(&mut [7.0], 0.9), Some(7.0));
        // 0 to 10 shuffled: position 0.9 · 10 = 9 exactly.
        let mut v = [3.0, 9.0, 0.0, 10.0, 1.0, 5.0, 7.0, 2.0, 8.0, 4.0, 6.0];
        assert_eq!(quantile(&mut v, 0.9), Some(9.0));
        assert_eq!(quantile(&mut v, 0.0), Some(0.0));
        assert_eq!(quantile(&mut v, 1.0), Some(10.0));
        // Four values: position 0.9 · 3 = 2.7, between 30 and 40.
        let q = quantile(&mut [40.0, 10.0, 30.0, 20.0], 0.9).unwrap();
        assert!((q - 37.0).abs() < 1e-12);
    }

    /// `n` daytime passages of a pattern at 1, 2, … `n` m/s, over weekday hours and a holiday.
    fn daytime(pattern: u32, n: usize) -> Vec<Obs> {
        (1..=n)
            .map(|i| {
                let hour = [7, 8, 15, 16, 17, 18, 20][i % 7];
                let day = (i % 10 != 0).then_some(DayType::Weekday);
                #[expect(clippy::cast_precision_loss, reason = "small test counts")]
                obs(pattern, i as f64, day, hour)
            })
            .collect()
    }

    #[test]
    fn daytime_free_flow_where_the_segment_has_no_night() {
        let p = Params::default();
        // 30 passages at 1..=30 m/s: q90 at position 26.1, so 27.1. A default speed of 60
        // km/h floors at 0.84 · 60 / 3.6 = 14 m/s, below that.
        let mut o = daytime(0, 30);
        // A second pattern with 29: too few.
        o.extend(daytime(1, 29));
        let ff = pattern_free_flows(&o, Some(60.0), &p);
        assert_eq!(ff.len(), 1);
        let (v, src) = ff[&0];
        assert_eq!(src, FreeFlowSource::Daytime);
        assert!((v - 27.1).abs() < 1e-9);
        // Without a default speed, the quantile alone.
        let ff = pattern_free_flows(&o, None, &p);
        assert!((ff[&0].0 - 27.1).abs() < 1e-9);
        // With the flag off, nothing, as before the fallback.
        let off = Params {
            daytime_free_flow: false,
            ..p
        };
        assert!(pattern_free_flows(&o, Some(60.0), &off).is_empty());
    }

    #[test]
    fn daytime_free_flow_has_a_floor() {
        let p = Params::default();
        // q90 27.1 m/s; at 140 km/h the floor is 0.84 · 140 / 3.6 = 32.67 m/s.
        let ff = pattern_free_flows(&daytime(0, 30), Some(140.0), &p);
        let (v, src) = ff[&0];
        assert_eq!(src, FreeFlowSource::Daytime);
        assert!((v - 0.84 * 140.0 / 3.6).abs() < 1e-9);
    }

    #[test]
    fn any_night_passage_keeps_the_segment_fallback() {
        let p = Params::default();
        let mut o = daytime(0, 40);
        // One night passage, of another pattern, on a holiday.
        o.push(obs(1, 22.0, None, 23));
        let ff = pattern_free_flows(&o, Some(60.0), &p);
        assert_eq!(ff[&0], (22.0, FreeFlowSource::Segment));
        assert_eq!(ff[&1], (22.0, FreeFlowSource::Segment));
        let off = Params {
            daytime_free_flow: false,
            ..p
        };
        assert_eq!(pattern_free_flows(&o, Some(60.0), &off), ff);
    }

    #[test]
    fn cells_pool_patterns_harmonically() {
        let ff = HashMap::from([
            (0, (25.0, FreeFlowSource::Own)),
            (1, (20.0, FreeFlowSource::Segment)),
        ]);
        let o = [
            obs(0, 25.0, Some(DayType::Weekday), 8),
            obs(0, 12.5, Some(DayType::Weekday), 8),
            obs(1, 10.0, Some(DayType::Weekday), 8),
            // No free flow: left out.
            obs(7, 5.0, Some(DayType::Weekday), 8),
            // A holiday: left out.
            obs(0, 5.0, None, 8),
            obs(1, 20.0, Some(DayType::Sunday), 3),
        ];
        let c = cells(&o, &ff);
        assert_eq!(c.len(), 2);
        let w = c[0];
        assert_eq!((w.bin, w.n), (bin(DayType::Weekday, 8), 3));
        // 3 / (1/25 + 1/12.5 + 1/10) and 3 / (2/25 + 1/20).
        assert!((w.vb - 3.0 / 0.22).abs() < 1e-9);
        assert!((w.bff - 3.0 / 0.13).abs() < 1e-9);
        assert!((w.r - 0.13 / 0.22).abs() < 1e-9);
        // Only the first passage is at 80% of its free flow or more.
        assert!((w.phi - 1.0 / 3.0).abs() < 1e-12);
        let s = c[1];
        assert_eq!((s.bin, s.n), (bin(DayType::Sunday, 3), 1));
        assert!((s.r - 1.0).abs() < 1e-12 && (s.phi - 1.0).abs() < 1e-12);
        assert!(!s.usable(&Params::default()));
    }

    #[test]
    fn ratio_is_capped_at_one() {
        let ff = HashMap::from([(0, (20.0, FreeFlowSource::Own))]);
        let c = cells(&[obs(0, 30.0, Some(DayType::Weekday), 12)], &ff);
        assert!((c[0].r - 1.0).abs() < 1e-12);
    }

    #[test]
    fn estimates_ratio_and_hybrid() {
        let mph = |x: f64| x * MPS_PER_MPH;
        let f = mph(64.0);
        // Free-ish cell (r 0.9): both forms are F·r.
        let free = Cell {
            bin: bin(DayType::Weekday, 12),
            n: 10,
            vb: mph(45.0),
            bff: mph(50.0),
            r: 0.9,
            phi: 0.9,
        };
        let e = estimate(&free, f);
        assert!((e.ratio_mps - f * 0.9).abs() < 1e-9);
        assert!((e.hybrid_mps - e.ratio_mps).abs() < 1e-12);
        // Congested cell (r 0.6): 1/v = 1/vb − φ (1/bff − 1/F).
        let jam = Cell {
            r: 0.6,
            vb: mph(30.0),
            phi: 0.25,
            ..free
        };
        let e = estimate(&jam, f);
        let inv = 1.0 / mph(30.0) - 0.25 * (1.0 / mph(50.0) - 1.0 / f);
        assert!((e.hybrid_mps - 1.0 / inv).abs() < 1e-9);
        assert!((e.ratio_mps - f * 0.6).abs() < 1e-9);
        let p = Params::default();
        assert!((e.chosen(&p) - e.hybrid_mps).abs() < 1e-12);
        let ratio_only = Params { hybrid: false, ..p };
        assert!((e.chosen(&ratio_only) - e.ratio_mps).abs() < 1e-12);
        // With φ 0, the hybrid is the bus speed itself.
        let all_jammed = Cell { phi: 0.0, ..jam };
        assert!((estimate(&all_jammed, f).hybrid_mps - mph(30.0)).abs() < 1e-9);
        // Never above 85 mph.
        let fast = Cell {
            vb: mph(55.0),
            bff: mph(70.0),
            phi: 1.0,
            r: 55.0 / 70.0,
            ..free
        };
        assert!((estimate(&fast, mph(300.0)).hybrid_mps - mph(85.0)).abs() < 1e-9);
        assert!((estimate(&free, mph(100.0)).ratio_mps - mph(85.0)).abs() < 1e-9);
    }

    #[test]
    fn car_free_flow_is_the_default_speed() {
        // 96 km/h is 26.67 m/s, with nothing added.
        assert!((car_free_flow_mps(96.0) - 96.0 / 3.6).abs() < 1e-12);
        assert!(car_free_flow_mps(0.0).abs() < 1e-12);
    }

    #[test]
    fn combine_is_passage_weighted_harmonic() {
        // 10 passages at 20 and 30 at 30: 40 / (10/20 + 30/30).
        let v = combine(&[(10, 20.0), (30, 30.0)]).unwrap();
        assert!((v - 40.0 / 1.5).abs() < 1e-9);
        assert_eq!(combine(&[]), None);
    }

    #[test]
    fn regional_ratio_normalises_by_the_night() {
        let cell = |d, h, r| Cell {
            bin: bin(d, h),
            n: 5,
            vb: 1.0,
            bff: 1.0,
            r,
            phi: 1.0,
        };
        let cells = [
            cell(DayType::Weekday, 1, 0.9),
            cell(DayType::Weekday, 3, 1.0),
            cell(DayType::Weekday, 8, 0.76),
            cell(DayType::Weekday, 8, 0.66),
            cell(DayType::Weekday, 12, 1.0),
            cell(DayType::Saturday, 12, 0.8),
        ];
        let rr = RegionalRatio::from_cells(&cells);
        let w8 = bin(DayType::Weekday, 8).index();
        assert_eq!(rr.cells[w8], 2);
        assert!((rr.mean_r[w8].unwrap() - 0.71).abs() < 1e-12);
        assert!((rr.night_r[0].unwrap() - 0.95).abs() < 1e-12);
        assert!((rr.r_norm[w8] - 0.71 / 0.95).abs() < 1e-12);
        // Capped at 1.
        assert!((rr.r_norm[bin(DayType::Weekday, 12).index()] - 1.0).abs() < 1e-12);
        // Saturday has no night cells, Sunday nothing: 1.
        assert!((rr.r_norm[bin(DayType::Saturday, 12).index()] - 1.0).abs() < 1e-12);
        assert!((rr.r_norm[bin(DayType::Sunday, 12).index()] - 1.0).abs() < 1e-12);
    }

    #[test]
    fn prior_scales_the_regional_slowdown() {
        let p = Params::default();
        let f = 96.0 / 3.6;
        assert!((prior_mps(96.0, 1.0, &p) - f).abs() < 1e-9);
        // The default gain is 1: the prior slows by exactly the regional ratio.
        assert!((prior_mps(96.0, 0.8, &p) - 0.8 * f).abs() < 1e-9);
        assert!(prior_mps(96.0, 0.0, &p).abs() < 1e-12);
        // R_norm 0.8 at a gain of 0.95: 1 − 0.95 · 0.2 = 0.81.
        let gain095 = Params {
            prior_congestion_gain: 0.95,
            ..p
        };
        assert!((prior_mps(96.0, 0.8, &gain095) - 0.81 * f).abs() < 1e-9);
        assert!((prior_mps(96.0, 0.0, &gain095) - 0.05 * f).abs() < 1e-9);
        // A gain above 1 can drive the factor below 0; it is never negative.
        let gain15 = Params {
            prior_congestion_gain: 1.5,
            ..p
        };
        assert!((prior_mps(96.0, 0.8, &gain15) - 0.7 * f).abs() < 1e-9);
        assert!(prior_mps(96.0, 0.0, &gain15).abs() < 1e-12);
    }
}
