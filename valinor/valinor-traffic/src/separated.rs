//! Separated speed priors: an edge's time as running time plus delays at its end,
//! rather than a congestion ratio on the map's default speed.
//!
//! Buses cruise at about the speed cars do on the same arterial edges once dwell is removed
//! (checked against Stadia Maps' historical traffic on our test routes), so on edges buses
//! cover, a car's time is the bus's time less what bus stops cost a bus beyond dwell
//! (decelerating, pulling in and out). Ratios on the map's default speed threw that absolute
//! level away; base speeds are far faster than either buses or cars on arterials.
//!
//! On edges buses don't cover, a regression on bus stretches (per road class and time bin)
//! splits time into running time (a multiple of the edge's default time, so a 30 km/h street
//! stays slower than a 50 km/h one), a delay per traffic signal (by whether the crossing road
//! is minor, or secondary and up), a delay per stop sign, and the bus-stop effect; an edge then
//! gets its class's running time plus the delay for the control at its end. The control terms
//! are regression coefficients, so they also carry what goes with having controls (denser,
//! busier streets), which is what a prior for an unseen edge wants. Held out by area, this
//! predicts bus stretch times with a median error of about 21%, against 35% for a plain factor
//! on default time, and without the factor's bias by signal count.
//!
//! Some classes (motorways) take a plain factor on their default speed instead: their
//! stretches have no controls to separate, and ramps make the regression's pace a poor guide.
//! On those, a bus's speed stands for a car's only in traffic: on an empty motorway buses
//! hold well under cars' speeds. So the bus speed is blended toward the default speed as the
//! bus congestion ratio (bus speed over its own free flow) nears 1 ([`free_flow_blend`]).

use std::collections::HashMap;

use valinor_sif::TRAFFIC_LIGHT_PENALTY;

use crate::time_bin::{DayType, TimeBin};

/// A car is never assumed faster than this, whatever a short bus edge suggests.
pub const MAX_KPH: f64 = 130.0;

/// One road class and time bin's regression on bus stretches.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Coefficients {
    /// Running seconds per second of default (tile speed) time.
    pub time_factor: f64,
    /// Seconds per traffic signal where the crossing road is below secondary.
    pub signal_minor_s: f64,
    /// Seconds per traffic signal where the crossing road is secondary or bigger.
    pub signal_major_s: f64,
    /// Seconds per stop sign.
    pub stop_sign_s: f64,
    /// What bus stops add to a bus's time, per kilometer of the class, beyond dwell.
    ///
    /// Only [`covered_seconds`] uses it; the per-stop correction
    /// ([`crate::stop_effects`]) puts the effect where the stops are instead.
    pub bus_stop_s_per_km: f64,
}

impl Coefficients {
    /// The same, with no delay at signals or stop signs: running time and bus stops only.
    #[inline]
    #[must_use]
    pub const fn without_controls(&self) -> Self {
        Self {
            signal_minor_s: 0.0,
            signal_major_s: 0.0,
            stop_sign_s: 0.0,
            ..*self
        }
    }
}

/// Coefficients by road class, at three levels: per time bin, per day type, and overall.
#[derive(Clone, Debug, Default)]
pub struct SeparatedFit {
    by_bin: HashMap<(String, TimeBin), Coefficients>,
    by_day: HashMap<(String, DayType), Coefficients>,
    overall: HashMap<String, Coefficients>,
}

impl SeparatedFit {
    /// Adds coefficients for a class: for one bin, every hour of a day type, or overall.
    pub fn insert(&mut self, class: &str, day: Option<DayType>, hour: Option<u8>, c: Coefficients) {
        match (
            day,
            hour.and_then(|h| day.and_then(|d| TimeBin::from_parts(d, h))),
        ) {
            (_, Some(bin)) => {
                self.by_bin.insert((class.to_owned(), bin), c);
            }
            (Some(d), None) => {
                self.by_day.insert((class.to_owned(), d), c);
            }
            (None, None) => {
                self.overall.insert(class.to_owned(), c);
            }
        }
    }

    /// A class's coefficients for a bin: the bin's own, else its day type's, else overall.
    #[inline]
    pub fn get(&self, class: &str, bin: TimeBin) -> Option<&Coefficients> {
        self.by_bin
            .get(&(class.to_owned(), bin))
            .or_else(|| self.by_day.get(&(class.to_owned(), bin.day_type())))
            .or_else(|| self.overall.get(class))
    }

    /// A class's coefficients for a bin: the bin's own, else interpolated by hour between the
    /// nearest hours of the same day type that have their own (around midnight too),
    /// else the day type's, else overall.
    ///
    /// The fit leaves out hours with too few bus stretches, mostly small hours. A day type's
    /// coefficients are weighted to its busy hours, so [`get`](Self::get)'s fallback puts a
    /// daytime pace into a night hour between two night-paced ones; neighbouring hours don't.
    pub fn get_interpolated(&self, class: &str, bin: TimeBin) -> Option<Coefficients> {
        let day = bin.day_type();
        let own = |hour: u8| {
            TimeBin::from_parts(day, hour % 24)
                .and_then(|b| self.by_bin.get(&(class.to_owned(), b)))
        };
        let hour = bin.hour();
        if let Some(c) = own(hour) {
            return Some(*c);
        }
        // Every hour of the day type has its own, or none does: one found means both are.
        let before = (1..24u8).find_map(|d| own(hour + 24 - d).map(|c| (d, c)));
        let after = (1..24u8).find_map(|d| own(hour + d).map(|c| (d, c)));
        match (before, after) {
            (Some((db, cb)), Some((da, ca))) => {
                Some(cb.lerp(ca, f64::from(db) / f64::from(db + da)))
            }
            _ => self
                .by_day
                .get(&(class.to_owned(), day))
                .or_else(|| self.overall.get(class))
                .copied(),
        }
    }
}

impl Coefficients {
    /// Each coefficient `t` of the way from `self` to `other`.
    #[inline]
    #[must_use]
    pub fn lerp(&self, other: &Self, t: f64) -> Self {
        let at = |a: f64, b: f64| a + (b - a) * t;
        Self {
            time_factor: at(self.time_factor, other.time_factor),
            signal_minor_s: at(self.signal_minor_s, other.signal_minor_s),
            signal_major_s: at(self.signal_major_s, other.signal_major_s),
            stop_sign_s: at(self.stop_sign_s, other.stop_sign_s),
            bus_stop_s_per_km: at(self.bus_stop_s_per_km, other.bus_stop_s_per_km),
        }
    }
}

/// What the model needs to know about an edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EdgeFacts {
    pub length_m: f64,
    /// The tile's speed for the edge (OSM-derived default), km/h.
    pub base_kph: f64,
    /// The traffic signal at the edge's end, on the edge or its end node, if any.
    pub signal: Option<Signal>,
    pub stop_sign_at_end: bool,
    /// A signal at the end of the edge a car carries straight on to, if any.
    pub next_signal: Option<NextSignal>,
}

/// A traffic signal at the end of an edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Signal {
    /// Whether the road it crosses is secondary or bigger.
    pub crosses_major: bool,
    /// Whether the end node itself is the signal, so auto costing charges its own light time
    /// ([`TRAFFIC_LIGHT_PENALTY`]) on the way through.
    /// A signal tagged only on the edge isn't charged.
    pub costing_charges: bool,
}

/// A signal one edge ahead.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NextSignal {
    /// The length of the edge that ends at it.
    pub length_m: f64,
    pub signal: Signal,
}

/// A signal's delay is spread over this much approach: queues wait upstream of the stop line,
/// and a short last edge carrying all of it would need a speed of a few km/h, which predicted
/// speeds (compressed, and floored at 1 km/h) don't keep.
pub const APPROACH_M: f64 = 100.0;

/// The floor on an edge's seconds: its length at [`MAX_KPH`].
#[inline]
fn min_seconds(length_m: f64) -> f64 {
    length_m * 3.6 / MAX_KPH
}

/// A car's seconds on an edge buses cover: the bus's time at `bus_kph`, less the class's
/// bus-stop effect per kilometer (never negative, never below the [`MAX_KPH`] floor).
///
/// The per-kilometer effect falls on every covered kilometer, stops or none; the per-stop
/// correction ([`covered_seconds_per_stop`]) replaces it by default in `write-separated`.
pub fn covered_seconds(length_m: f64, bus_kph: f64, c: Option<&Coefficients>) -> f64 {
    let bus = length_m * 3.6 / bus_kph;
    let stops = c.map_or(0.0, |c| c.bus_stop_s_per_km.max(0.0) * length_m / 1000.0);
    (bus - stops).max(min_seconds(length_m))
}

/// A car's seconds on an edge buses cover: the bus's time at `bus_kph`, less `stop_s_per_m`
/// over the edge's length, the pace the scheduled stops of the shapes on it add
/// ([`crate::stop_effects::EdgeStopPaces`]); never negative, never below the [`MAX_KPH`] floor.
pub fn covered_seconds_per_stop(length_m: f64, bus_kph: f64, stop_s_per_m: f64) -> f64 {
    let bus = length_m * 3.6 / bus_kph;
    (bus - stop_s_per_m.max(0.0) * length_m).max(min_seconds(length_m))
}

/// A car's seconds on an edge buses don't cover: the class's running time for the edge's
/// default time, plus the class's delay for the control at its end, with signal delays spread
/// over [`APPROACH_M`] of approach (this edge and the one before it). Delays are taken as at
/// least 0.
pub fn prior_seconds(edge: &EdgeFacts, c: &Coefficients) -> f64 {
    let default_s = if edge.base_kph > 0.0 {
        edge.length_m * 3.6 / edge.base_kph
    } else {
        0.0
    };
    let delay = |signal: Signal| {
        if signal.crosses_major {
            c.signal_major_s
        } else {
            c.signal_minor_s
        }
        .max(0.0)
    };
    let mut s = c.time_factor * default_s + over_approach(edge, delay);
    if edge.stop_sign_at_end {
        s += c.stop_sign_s.max(0.0);
    }
    s.max(min_seconds(edge.length_m))
}

/// Sums `per_signal` over the signals whose approach an edge holds part of: its own signal,
/// for the edge's share of [`APPROACH_M`], and the next edge's, for the part of the approach
/// that edge is too short to hold.
fn over_approach(edge: &EdgeFacts, per_signal: impl Fn(Signal) -> f64) -> f64 {
    let own = edge.signal.map_or(0.0, |s| {
        per_signal(s) * (edge.length_m / APPROACH_M).min(1.0)
    });
    let ahead = edge.next_signal.map_or(0.0, |n| {
        per_signal(n.signal) * (1.0 - n.length_m / APPROACH_M).max(0.0)
    });
    own + ahead
}

/// What auto costing adds on its own for the signals an edge's seconds carry delay for:
/// [`TRAFFIC_LIGHT_PENALTY`] at each signal node, shared out over the approach as
/// [`prior_seconds`] shares a signal's delay.
pub fn costing_signal_seconds(edge: &EdgeFacts) -> f64 {
    over_approach(edge, |s| {
        if s.costing_charges {
            TRAFFIC_LIGHT_PENALTY
        } else {
            0.0
        }
    })
}

/// An edge's modeled seconds less what auto costing adds at signals on its own
/// ([`costing_signal_seconds`]), never below the [`MAX_KPH`] floor.
///
/// Both bus times and the fitted signal delays hold the whole wait at a light,
/// so without this a routed time counts each light's penalty a second time.
pub fn without_costing_signals(seconds: f64, edge: &EdgeFacts) -> f64 {
    (seconds - costing_signal_seconds(edge)).max(min_seconds(edge.length_m))
}

/// A covered edge's running time is never less than this share of its default (tile speed)
/// time, once both the control delays and the stop seconds are out.
///
/// Mirrors `FLOOR` in `eval/stops/running_inputs.py` (and the original
/// `kcm/priors/scripts/running_inputs.py`), which floors each stretch-bin's running time at it
/// after taking out the control delays: where the table's delays exceed what buses take
/// (coordinated lights, signal priority), the running time would otherwise fall to the
/// [`MAX_KPH`] cap and draw routes. Change both together.
pub const RUNNING_FLOOR_OVER_DEFAULT: f64 = 0.8;

/// [`covered_seconds_per_stop`] for running speeds: also never below
/// [`RUNNING_FLOOR_OVER_DEFAULT`] times the edge's default time at `base_kph` (no such floor
/// without a default speed).
///
/// The running inputs floor the time after the control delays come out; the stop seconds come
/// out after that, so the floor is applied again here, after both.
pub fn covered_running_seconds_per_stop(
    length_m: f64,
    bus_kph: f64,
    stop_s_per_m: f64,
    base_kph: f64,
) -> f64 {
    let s = covered_seconds_per_stop(length_m, bus_kph, stop_s_per_m);
    if base_kph > 0.0 {
        s.max(RUNNING_FLOOR_OVER_DEFAULT * length_m * 3.6 / base_kph)
    } else {
        s
    }
}

/// Below this bus congestion ratio, a car is taken to go at the bus's speed.
pub const BLEND_FROM_RATIO: f64 = 0.8;

/// A car's speed from a bus's, where buses are slower than cars at free flow: the bus speed,
/// plus the gap between the default speed and the bus's free-flow speed (`bus_kph / ratio`),
/// weighted by how free traffic is: in full when `state_ratio` (a congestion ratio for the
/// traffic state, at most `ratio` where both are known) is 1, not at all at or below
/// [`BLEND_FROM_RATIO`], linearly between. Never above the default speed (unless the bus
/// is already faster), never below the bus speed.
pub fn free_flow_blend(bus_kph: f64, ratio: f64, state_ratio: f64, base_kph: f64) -> f64 {
    if ratio.is_nan() || ratio <= 0.0 {
        return bus_kph;
    }
    let s = ((state_ratio - BLEND_FROM_RATIO) / (1.0 - BLEND_FROM_RATIO)).clamp(0.0, 1.0);
    let gap = (base_kph - bus_kph / ratio).max(0.0);
    (bus_kph + s * gap).min(base_kph.max(bus_kph))
}

/// How many observed bins count as much as the prior in an edge's level ([`fill_with_level`]).
pub const LEVEL_PRIOR_BINS: f64 = 3.0;

/// An edge's overall level against the prior: observed over prior seconds on the bins that
/// have both, shrunk toward 1 as `n / (n + LEVEL_PRIOR_BINS)` for `n` such bins.
fn overall_level(observed: &[Option<f64>], prior: &[Option<f64>]) -> f64 {
    let (mut obs, mut pri, mut n) = (0.0, 0.0, 0.0);
    for (o, p) in observed.iter().zip(prior) {
        if let (Some(o), Some(p)) = (o, p) {
            obs += o;
            pri += p;
            n += 1.0;
        }
    }
    if n > 0.0 && pri > 0.0 {
        1.0 + n / (n + LEVEL_PRIOR_BINS) * (obs / pri - 1.0)
    } else {
        1.0
    }
}

/// Fills an edge's unobserved bins from the prior, at the edge's own level: each bin's
/// seconds are the observed seconds where there are any, else the prior's seconds times the
/// edge's ratio of observed to prior seconds, interpolated by hour between the nearest
/// observed hours of the same day type (around midnight too), or the edge's overall level
/// ([`overall_level`]) on a day type with none.
///
/// A busy bus corridor that's slower or faster than its class keeps that through the hours
/// buses are too few to measure (often the small hours), instead of snapping to the class's
/// level, which can make a night slower than the peak. The ratio is taken from neighbouring
/// hours because it also carries how the prior and the bus times share time between edges
/// (the prior puts a signal's delay on its approach; bus times spread it over a stretch), and
/// that is alike from hour to hour.
pub fn fill_with_level(
    observed: &[Option<f64>; TimeBin::COUNT],
    prior: &[Option<f64>; TimeBin::COUNT],
) -> [Option<f64>; TimeBin::COUNT] {
    let overall = overall_level(observed, prior);
    let ratio = |i: usize| match (observed[i], prior[i]) {
        (Some(o), Some(p)) if p > 0.0 => Some(o / p),
        _ => None,
    };
    let mut out = [None; TimeBin::COUNT];
    for (i, slot) in out.iter_mut().enumerate() {
        if let Some(o) = observed[i] {
            *slot = Some(o);
            continue;
        }
        let Some(p) = prior[i] else { continue };
        let (day, hour) = (i / 24, i % 24);
        let at = |h: usize| day * 24 + h % 24;
        // The nearest hours with a ratio before and after, within the day type.
        let before = (1..24).find_map(|d| ratio(at(hour + 24 - d)).map(|r| (d, r)));
        let after = (1..24).find_map(|d| ratio(at(hour + d)).map(|r| (d, r)));
        let level = match (before, after) {
            (Some((db, rb)), Some((da, ra))) => {
                #[expect(clippy::cast_precision_loss, reason = "hours below 24")]
                let t = db as f64 / (db + da) as f64;
                rb + (ra - rb) * t
            }
            (Some((_, r)), None) | (None, Some((_, r))) => r,
            (None, None) => overall,
        };
        *slot = Some(p * level);
    }
    out
}

/// Seconds as km/h over a length, from 1 km/h to [`MAX_KPH`].
///
/// The cap holds here, not only on the seconds the model computes, because some paths scale
/// capped seconds afterwards: [`fill_with_level`] takes the prior's seconds times an edge's
/// level, which can be below 1, and the factor classes' blend can come out above the cap.
#[inline]
pub fn kph(length_m: f64, seconds: f64) -> f64 {
    if seconds <= 0.0 {
        return MAX_KPH;
    }
    (length_m * 3.6 / seconds).clamp(1.0, MAX_KPH)
}

#[cfg(test)]
mod tests {
    use super::*;

    const C: Coefficients = Coefficients {
        time_factor: 1.25,
        signal_minor_s: 14.0,
        signal_major_s: 20.0,
        stop_sign_s: 12.0,
        bus_stop_s_per_km: 10.0,
    };

    /// A signal on a minor crossing, at a signal node (charged by costing).
    const MINOR: Signal = Signal {
        crosses_major: false,
        costing_charges: true,
    };
    /// The same, tagged only on the edge (costing charges nothing).
    const MINOR_EDGE_TAG: Signal = Signal {
        costing_charges: false,
        ..MINOR
    };

    fn edge(signal: bool, stop: bool) -> EdgeFacts {
        EdgeFacts {
            length_m: 200.0,
            base_kph: 50.0,
            signal: signal.then_some(MINOR),
            stop_sign_at_end: stop,
            next_signal: None,
        }
    }

    #[test]
    fn kph_is_between_one_and_the_cap() {
        assert!((kph(100.0, 10.0) - 36.0).abs() < 1e-12);
        // 100 m in 2 s would be 180 km/h, and a level below 1 on capped seconds can ask for it.
        assert!((kph(100.0, 2.0) - MAX_KPH).abs() < 1e-12);
        assert!((kph(100.0, 0.0) - MAX_KPH).abs() < 1e-12);
        assert!((kph(1.0, 3600.0) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn costing_signal_is_taken_off_once() {
        // A 200 m edge holds the whole approach, so the whole penalty comes off it.
        let p = TRAFFIC_LIGHT_PENALTY;
        assert!((costing_signal_seconds(&edge(true, false)) - p).abs() < 1e-9);
        assert!((without_costing_signals(32.0, &edge(true, false)) - (32.0 - p)).abs() < 1e-9);
        // No signal, or a signal tagged only on the edge (costing charges nothing): unchanged.
        assert!(costing_signal_seconds(&edge(false, false)).abs() < 1e-12);
        let edge_tag_only = EdgeFacts {
            signal: Some(MINOR_EDGE_TAG),
            ..edge(true, false)
        };
        assert!(costing_signal_seconds(&edge_tag_only).abs() < 1e-12);
        // A 20 m last edge and the edge before it share the penalty 20/80, like the delay.
        let short = EdgeFacts {
            length_m: 20.0,
            ..edge(true, false)
        };
        let before = EdgeFacts {
            next_signal: Some(NextSignal {
                length_m: 20.0,
                signal: MINOR,
            }),
            ..edge(false, false)
        };
        let shared = costing_signal_seconds(&short) + costing_signal_seconds(&before);
        assert!((costing_signal_seconds(&short) - 0.2 * p).abs() < 1e-9);
        assert!((shared - p).abs() < 1e-9);
        // An edge-only signal ahead isn't charged by costing, so nothing comes off upstream.
        let before_tag_only = EdgeFacts {
            next_signal: Some(NextSignal {
                length_m: 20.0,
                signal: MINOR_EDGE_TAG,
            }),
            ..edge(false, false)
        };
        assert!(costing_signal_seconds(&before_tag_only).abs() < 1e-12);
        // Never below the speed cap.
        assert!(
            (without_costing_signals(0.5, &short) - min_seconds(20.0)).abs() < 1e-9,
            "floored at the cap"
        );
    }

    #[test]
    fn covered_takes_off_the_bus_stop_effect() {
        // 200 m at 36 km/h is 20 s; stops cost 10 s/km, so 2 s.
        assert!((covered_seconds(200.0, 36.0, Some(&C)) - 18.0).abs() < 1e-9);
        assert!((covered_seconds(200.0, 36.0, None) - 20.0).abs() < 1e-9);
        let negative = Coefficients {
            bus_stop_s_per_km: -5.0,
            ..C
        };
        assert!((covered_seconds(200.0, 36.0, Some(&negative)) - 20.0).abs() < 1e-9);
        // Never faster than the cap.
        let huge = Coefficients {
            bus_stop_s_per_km: 1e6,
            ..C
        };
        assert!((covered_seconds(200.0, 36.0, Some(&huge)) - min_seconds(200.0)).abs() < 1e-9);
    }

    #[test]
    fn covered_per_stop_takes_off_the_stop_pace() {
        // 200 m at 36 km/h is 20 s; stops add 0.01 s/m, so 2 s.
        assert!((covered_seconds_per_stop(200.0, 36.0, 0.01) - 18.0).abs() < 1e-9);
        // No stops: the bus's time as it is, whatever the class's per-km term would say.
        assert!((covered_seconds_per_stop(200.0, 36.0, 0.0) - 20.0).abs() < 1e-12);
        // A negative pace adds nothing.
        assert!((covered_seconds_per_stop(200.0, 36.0, -0.01) - 20.0).abs() < 1e-12);
        // Never faster than the cap.
        assert!((covered_seconds_per_stop(200.0, 36.0, 1.0) - min_seconds(200.0)).abs() < 1e-9);
    }

    #[test]
    fn running_per_stop_keeps_the_default_time_floor() {
        // 200 m at a default 50 km/h is 14.4 s; the floor is 0.8 of it, 11.52 s.
        let floor = 0.8 * 14.4;
        // Bus 13 s (55.4 km/h) less 2 s of stops would be 11 s: held at the floor.
        let v = 200.0 * 3.6 / 13.0;
        assert!((covered_running_seconds_per_stop(200.0, v, 0.01, 50.0) - floor).abs() < 1e-9);
        // Well above the floor, the same as without it.
        assert!((covered_running_seconds_per_stop(200.0, 36.0, 0.01, 50.0) - 18.0).abs() < 1e-9);
        // A bus time already under the floor (pooled over stretches) is raised to it.
        let fast = 200.0 * 3.6 / 10.0;
        assert!((covered_running_seconds_per_stop(200.0, fast, 0.0, 50.0) - floor).abs() < 1e-9);
        // No default speed: only the cap.
        assert!(
            (covered_running_seconds_per_stop(200.0, 36.0, 1.0, 0.0) - min_seconds(200.0)).abs()
                < 1e-9
        );
    }

    #[test]
    fn prior_adds_control_delays() {
        // 200 m at a default 50 km/h is 14.4 s; at 1.25 times that, 18 s.
        let plain = prior_seconds(&edge(false, false), &C);
        assert!((plain - 18.0).abs() < 1e-9);
        assert!((prior_seconds(&edge(true, false), &C) - 32.0).abs() < 1e-9);
        let major = EdgeFacts {
            signal: Some(Signal {
                crosses_major: true,
                ..MINOR
            }),
            ..edge(true, false)
        };
        assert!((prior_seconds(&major, &C) - 38.0).abs() < 1e-9);
        assert!((prior_seconds(&edge(false, true), &C) - 30.0).abs() < 1e-9);
        assert!((prior_seconds(&edge(true, true), &C) - 44.0).abs() < 1e-9);
    }

    #[test]
    fn without_controls_keeps_running_time_only() {
        let c = C.without_controls();
        assert!((c.time_factor - C.time_factor).abs() < 1e-12);
        assert!((c.bus_stop_s_per_km - C.bus_stop_s_per_km).abs() < 1e-12);
        // A signal and a stop sign at the end add nothing: 18 s, as with no controls.
        assert!((prior_seconds(&edge(true, true), &c) - 18.0).abs() < 1e-9);
    }

    #[test]
    fn short_approach_shares_the_delay_upstream() {
        // A 20 m edge at a minor signal keeps 20% of the 14 s; the 200 m edge before it,
        // carrying straight on, takes the other 80%.
        let short = EdgeFacts {
            length_m: 20.0,
            ..edge(true, false)
        };
        let run = C.time_factor * 20.0 * 3.6 / 50.0;
        assert!((prior_seconds(&short, &C) - (run + 0.2 * 14.0)).abs() < 1e-9);
        let before = EdgeFacts {
            next_signal: Some(NextSignal {
                length_m: 20.0,
                signal: MINOR,
            }),
            ..edge(false, false)
        };
        assert!((prior_seconds(&before, &C) - (18.0 + 0.8 * 14.0)).abs() < 1e-9);
        // A next edge long enough to hold the approach leaves nothing upstream.
        let long_next = EdgeFacts {
            next_signal: Some(NextSignal {
                length_m: 150.0,
                signal: Signal {
                    crosses_major: true,
                    ..MINOR
                },
            }),
            ..edge(false, false)
        };
        assert!((prior_seconds(&long_next, &C) - 18.0).abs() < 1e-9);
    }

    #[test]
    fn prior_scales_with_default_speed() {
        let slow = EdgeFacts {
            base_kph: 25.0,
            ..edge(false, false)
        };
        assert!((prior_seconds(&slow, &C) - 36.0).abs() < 1e-9);
    }

    #[test]
    fn blend_reaches_the_default_speed_at_free_flow() {
        // Bus free flow 80, default 95: at ratio 1 the car goes 95; at 0.8 and below, the bus
        // speed; halfway (0.9), the bus speed plus half the free-flow gap.
        assert!((free_flow_blend(80.0, 1.0, 1.0, 95.0) - 95.0).abs() < 1e-9);
        assert!((free_flow_blend(56.0, 0.7, 0.7, 95.0) - 56.0).abs() < 1e-9);
        assert!((free_flow_blend(64.0, 0.8, 0.8, 95.0) - 64.0).abs() < 1e-9);
        let half = free_flow_blend(72.0, 0.9, 0.9, 95.0);
        assert!((half - (72.0 + 0.5 * (95.0 - 80.0))).abs() < 1e-9);
        // Buses faster than the default (a bus lane): left as the bus speed.
        assert!((free_flow_blend(100.0, 1.0, 1.0, 95.0) - 100.0).abs() < 1e-9);
        assert!((free_flow_blend(60.0, 0.0, 1.0, 95.0) - 60.0).abs() < 1e-9);
        // A bus at its free speed in a busy hour: no blend.
        assert!((free_flow_blend(80.0, 1.0, 0.8, 95.0) - 80.0).abs() < 1e-9);
    }

    #[test]
    fn unobserved_bins_take_neighbouring_levels() {
        let mut observed = [None; TimeBin::COUNT];
        let mut prior = [Some(10.0); TimeBin::COUNT];
        // Weekday: observed at 2x the prior at 00:00 and 3x at 04:00; 01:00 to 03:00 missing.
        observed[0] = Some(20.0);
        observed[4] = Some(30.0);
        let out = fill_with_level(&observed, &prior);
        assert_eq!(out[0], Some(20.0));
        assert!((out[1].unwrap() - 22.5).abs() < 1e-9);
        assert!((out[2].unwrap() - 25.0).abs() < 1e-9);
        // 12:00 is 8 hours after 04:00 and 12 before 00:00 (around midnight).
        assert!((out[12].unwrap() - 10.0 * (3.0 + (2.0 - 3.0) * 8.0 / 20.0)).abs() < 1e-9);
        // Saturday has nothing observed: the overall level, (20 + 30) / 20 shrunk by 2 / 5.
        let overall = 1.0 + 2.0 / 5.0 * (50.0 / 20.0 - 1.0);
        assert!((out[24 + 5].unwrap() - 10.0 * overall).abs() < 1e-9);
        // No prior, nothing to fill.
        prior[30] = None;
        assert_eq!(fill_with_level(&observed, &prior)[30], None);
        // Nothing observed: the prior as it is.
        let plain = fill_with_level(&[None; TimeBin::COUNT], &[Some(10.0); TimeBin::COUNT]);
        assert!(plain.iter().all(|v| *v == Some(10.0)));
    }

    #[test]
    fn interpolated_fit_takes_neighbouring_hours() {
        let mut fit = SeparatedFit::default();
        let bin = |d, h| TimeBin::from_parts(d, h).unwrap();
        let factor = |f| Coefficients {
            time_factor: f,
            ..C
        };
        fit.insert("Tertiary", None, None, factor(9.0));
        fit.insert("Tertiary", Some(DayType::Weekday), None, factor(5.0));
        fit.insert("Tertiary", Some(DayType::Weekday), Some(2), factor(1.0));
        fit.insert("Tertiary", Some(DayType::Weekday), Some(5), factor(1.6));
        fit.insert("Tertiary", Some(DayType::Weekday), Some(20), factor(1.2));
        let tf = |d, h| {
            fit.get_interpolated("Tertiary", bin(d, h))
                .map(|c| c.time_factor)
        };
        // Its own hour.
        assert!((tf(DayType::Weekday, 2).unwrap() - 1.0).abs() < 1e-12);
        // 03:00 is a third of the way from 02:00 to 05:00, not the day type's 5.0.
        assert!((tf(DayType::Weekday, 3).unwrap() - 1.2).abs() < 1e-12);
        assert!(
            (fit.get("Tertiary", bin(DayType::Weekday, 3))
                .unwrap()
                .time_factor
                - 5.0)
                .abs()
                < 1e-12
        );
        // 23:00 is 3 hours after 20:00 and 3 before 02:00, around midnight.
        assert!((tf(DayType::Weekday, 23).unwrap() - 1.1).abs() < 1e-12);
        // Other coefficients interpolate too (here they're equal at both ends).
        let c = fit
            .get_interpolated("Tertiary", bin(DayType::Weekday, 3))
            .unwrap();
        assert!((c.signal_major_s - C.signal_major_s).abs() < 1e-12);
        // A day type with no hours of its own: the overall fit (Sunday has no day-type fit).
        assert!((tf(DayType::Sunday, 3).unwrap() - 9.0).abs() < 1e-12);
        // One hour only: every other hour takes it.
        fit.insert("Primary", Some(DayType::Saturday), Some(12), factor(1.3));
        let one = fit
            .get_interpolated("Primary", bin(DayType::Saturday, 0))
            .unwrap();
        assert!((one.time_factor - 1.3).abs() < 1e-12);
        // An unknown class: nothing.
        assert_eq!(
            fit.get_interpolated("Trunk", bin(DayType::Weekday, 3)),
            None
        );
    }

    #[test]
    fn fit_falls_back_by_day_then_overall() {
        let mut fit = SeparatedFit::default();
        let bin = |d, h| TimeBin::from_parts(d, h).unwrap();
        fit.insert("Primary", None, None, C);
        let weekday = Coefficients {
            time_factor: 1.1,
            ..C
        };
        fit.insert("Primary", Some(DayType::Weekday), None, weekday);
        let eight = Coefficients {
            time_factor: 1.4,
            ..C
        };
        fit.insert("Primary", Some(DayType::Weekday), Some(8), eight);
        assert_eq!(fit.get("Primary", bin(DayType::Weekday, 8)), Some(&eight));
        assert_eq!(fit.get("Primary", bin(DayType::Weekday, 9)), Some(&weekday));
        assert_eq!(fit.get("Primary", bin(DayType::Sunday, 9)), Some(&C));
        assert_eq!(fit.get("Tertiary", bin(DayType::Sunday, 9)), None);
    }
}
