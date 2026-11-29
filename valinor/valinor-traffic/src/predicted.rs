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
//!
//! A tile stores the buckets as their first 200 DCT coefficients, which can't follow a sharp
//! change from one hour to the next: plainly compressed, a profile rings around it, by tens of
//! km/h at worst and below 0 km/h next to a deep dip. [`fit_for_storage`] chooses coefficients
//! whose decoded buckets stay within a tolerance of the intended ones wherever that is possible,
//! and never below [`MIN_STORED_KPH`].

use std::collections::HashMap;
use std::sync::LazyLock;

use valhalla_graphtile::graph_tile::predicted_speeds::{
    BUCKETS_PER_WEEK, COEFFICIENT_COUNT, compress_speed_buckets,
};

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

/// [`bucket_ratios`] for a tile: the same, except that the first and last half hour of the
/// week hold the hour's own ratio instead of interpolating across the week's wrap.
///
/// A tile's profile is a cosine transform, which takes the week as mirrored at its ends, not
/// as repeating: its decoded speeds start and end the week flat. A slope across Saturday
/// midnight is a sharp corner there and rings, by up to 20 km/h where Saturday 23:00 and Sunday
/// 00:00 differ a lot; a step at the wrap is no step to it at all.
pub fn storable_bucket_ratios(ratios: &[f64; TimeBin::COUNT]) -> [f64; BUCKETS_PER_WEEK] {
    let mut out = bucket_ratios(ratios);
    // Sunday 00:00 to 00:30 and Saturday 23:30 to 24:00.
    let half_hour = 6;
    let first = ratios[bin_of_hour(0).index()];
    let last = ratios[bin_of_hour(HOURS_PER_WEEK - 1).index()];
    out[..half_hour].fill(first);
    out[BUCKETS_PER_WEEK - half_hour..].fill(last);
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

/// A value per bin, laid out per hour of the week from Sunday 00:00, as the buckets are.
pub fn hours_of_week<T: Copy>(bins: &[T; TimeBin::COUNT]) -> [T; HOURS_PER_WEEK] {
    core::array::from_fn(|h| bins[bin_of_hour(h).index()])
}

/// Buckets for a tile from speeds per hour of the week (km/h, from Sunday 00:00) whose mean
/// time over every hour is the hour's own: the mean of `1 / speed` over an hour's twelve
/// buckets is `1 / hours[h]`, wherever that can be met without going outside the hours' range.
///
/// [`storable_bucket_ratios`] interpolates speed linearly between hour centers. Time is
/// `1 / speed`, which is convex, so on such a line the mean time is below the mean of the
/// times at its ends (Jensen's inequality), and an hour's buckets also lean toward its
/// neighbours: in a slow hour between faster ones, they average faster than the hour. Over
/// King County Metro's covered stretches that put routed time 0.9% under the hours' own times
/// (1.0% on weekdays, 1.6% in the 17:00 hour on weekdays and Saturdays).
///
/// Here pace (`1 / speed`) is what is linear between hour centers, with knots chosen so that
/// each hour's mean pace is its own: for an hour with a neighbour on each side the mean over
/// its buckets is `(k[h-1] + 6 k[h] + k[h+1]) / 8`, and as in [`storable_bucket_ratios`] the
/// first and last half hour of the week hold their hour's knot, so there it is
/// `(7 k[0] + k[1]) / 8`. The knots solve that tridiagonal system. Next to a sharp change they
/// overshoot, alternating (by about a sixth from knot to knot). A knot is never faster than
/// 1.5 times the fastest hour (or 140 km/h), nor slower than 1/1.5 of the slowest (or 1 km/h), so
/// bucket speeds
/// can go a little past the hours' own (and past a cap the hours were held to) within an
/// hour, while the hour's time is its own; a fast hour between much slower ones can cost its
/// hour some exactness. Hours whose speed is not positive and finite are taken as the slowest
/// finite one.
///
/// # Performance
///
/// About 5,000 floating-point operations: one pass of the Thomas algorithm and the buckets.
pub fn time_preserving_bucket_speeds(hours: &[f64; HOURS_PER_WEEK]) -> [f32; BUCKETS_PER_WEEK] {
    let paces = hour_paces(hours);
    buckets_from_knots(&knots_for_hour_paces(&paces, &paces))
}

/// Hour paces (hours per km) from speeds (km/h); speeds that are not positive and finite take
/// the slowest finite positive speed (1 km/h if there is none).
fn hour_paces(hours: &[f64; HOURS_PER_WEEK]) -> [f64; HOURS_PER_WEEK] {
    let slowest = hours
        .iter()
        .copied()
        .filter(|v| v.is_finite() && *v > 0.0)
        .fold(f64::INFINITY, f64::min);
    let slowest = if slowest.is_finite() { slowest } else { 1.0 };
    hours.map(|v| {
        if v.is_finite() && v > 0.0 {
            1.0 / v
        } else {
            1.0 / slowest
        }
    })
}

/// How much slower than the slowest hour a knot may be (as a multiple of its pace). A slow
/// hour between faster ones needs its knot slower than itself, by up to a third for a lone
/// hour (`(8 p − 2 p_neighbour) / 6`), and more where compression's smoothing is corrected for
/// ([`time_preserving_storage_target`]).
const KNOT_SLOWEST_OVER_SLOWEST_HOUR: f64 = 1.5;

/// How much faster than the fastest hour a knot may be (as a multiple of its speed). A fast
/// hour next to slower ones (the last hour of the night before the morning) needs its knot
/// faster than itself, by about a sixth of the step's pace, and next to an hour at half its
/// speed by 29%; a lone fast hour between much slower ones can't be met at all without absurd
/// speeds, and is held here.
const KNOT_FASTEST_OVER_FASTEST_HOUR: f64 = 1.5;

/// The fastest a knot may be, in km/h: auto costing's default top speed (mainline's
/// `kMaxAssumedSpeed`), past which routing would cap it and lose the hour's time.
const KNOT_MAX_KPH: f64 = 140.0;

/// Knot paces (at hour centers) whose hourly means are `targets`, held between
/// [`KNOT_FASTEST_OVER_FASTEST_HOUR`] times the fastest speed of `range` (the hours' own paces;
/// at most [`KNOT_MAX_KPH`], unless an hour is faster) and [`KNOT_SLOWEST_OVER_SLOWEST_HOUR`]
/// times its slowest pace (never slower than [`MIN_STORED_KPH`], unless an hour is).
fn knots_for_hour_paces(
    targets: &[f64; HOURS_PER_WEEK],
    range: &[f64; HOURS_PER_WEEK],
) -> [f64; HOURS_PER_WEEK] {
    // Rows: a[h] k[h-1] + b[h] k[h] + c[h] k[h+1] = targets[h].
    let n = HOURS_PER_WEEK;
    let (side, inner, end) = (1.0 / 8.0, 6.0 / 8.0, 7.0 / 8.0);
    let b = |h: usize| if h == 0 || h == n - 1 { end } else { inner };
    // Thomas algorithm; the system is strictly diagonally dominant, so it is stable.
    let mut c_prime = [0.0; HOURS_PER_WEEK];
    let mut d_prime = [0.0; HOURS_PER_WEEK];
    c_prime[0] = side / b(0);
    d_prime[0] = targets[0] / b(0);
    for h in 1..n {
        let m = b(h) - side * c_prime[h - 1];
        c_prime[h] = if h < n - 1 { side / m } else { 0.0 };
        d_prime[h] = (targets[h] - side * d_prime[h - 1]) / m;
    }
    let mut k = [0.0; HOURS_PER_WEEK];
    k[n - 1] = d_prime[n - 1];
    for h in (0..n - 1).rev() {
        k[h] = d_prime[h] - c_prime[h] * k[h + 1];
    }
    let lo = range.iter().copied().fold(f64::INFINITY, f64::min);
    let hi = range.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let hi = (KNOT_SLOWEST_OVER_SLOWEST_HOUR * hi)
        .min(1.0 / f64::from(MIN_STORED_KPH))
        .max(lo);
    let lo = (lo / KNOT_FASTEST_OVER_FASTEST_HOUR)
        .max(1.0 / KNOT_MAX_KPH)
        .min(lo);
    if k.iter().all(|x| (lo..=hi).contains(x)) {
        return k;
    }
    // Some knot is out of range, so no knots within it meet every hour. Take the knots within
    // it nearest in time instead (least squares of the hours' time errors), by projected
    // gradient descent from the clamped solution: the hour means are an averaging with rows
    // summing to 1, so a unit step is safe, and the smallest singular value is at least 1/2,
    // so each step at least quarters the squared distance from the constrained optimum's
    // neighbourhood.
    let mut k = k.map(|x| x.clamp(lo, hi));
    let mean = |k: &[f64; HOURS_PER_WEEK], h: usize| {
        let prev = if h == 0 { k[0] } else { k[h - 1] };
        let next = if h == n - 1 { k[n - 1] } else { k[h + 1] };
        side * prev + inner * k[h] + side * next
    };
    for _ in 0..KNOT_LEAST_SQUARES_STEPS {
        let residual: [f64; HOURS_PER_WEEK] = core::array::from_fn(|h| mean(&k, h) - targets[h]);
        // The gradient is the transpose of the averaging applied to the residuals.
        let gradient = |h: usize| {
            let own = if h == 0 || h == n - 1 { end } else { inner };
            let prev = if h == 0 { 0.0 } else { side * residual[h - 1] };
            let next = if h == n - 1 {
                0.0
            } else {
                side * residual[h + 1]
            };
            own * residual[h] + prev + next
        };
        let step: [f64; HOURS_PER_WEEK] = core::array::from_fn(gradient);
        for (x, g) in k.iter_mut().zip(step) {
            *x = (*x - g).clamp(lo, hi);
        }
    }
    k
}

/// Projected gradient steps [`knots_for_hour_paces`] takes where knots go out of range.
const KNOT_LEAST_SQUARES_STEPS: usize = 60;

/// Bucket speeds from knot paces at hour centers, linear in pace between them, with the first
/// and last half hour of the week held at their hour's knot.
fn buckets_from_knots(knots: &[f64; HOURS_PER_WEEK]) -> [f32; BUCKETS_PER_WEEK] {
    let half_hour = 6;
    let mut out = [0f32; BUCKETS_PER_WEEK];
    for (k, v) in out.iter_mut().enumerate() {
        let pace = if k < half_hour {
            knots[0]
        } else if k >= BUCKETS_PER_WEEK - half_hour {
            knots[HOURS_PER_WEEK - 1]
        } else {
            #[expect(clippy::cast_precision_loss, reason = "a bucket index below 2016")]
            let minute = (k as f64 + 0.5) * BUCKET_MINUTES;
            // Hours since the first hour center; within the week here, so no wrap.
            let x = minute / 60.0 - 0.5;
            let below = x.floor();
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "a whole hour of the week, 0 to 166"
            )]
            let h0 = below as usize;
            let t = x - below;
            knots[h0] + (knots[h0 + 1] - knots[h0]) * t
        };
        #[expect(clippy::cast_possible_truncation, reason = "km/h fits an f32")]
        let kph = (1.0 / pace) as f32;
        *v = kph;
    }
    out
}

/// Each hour's mean pace (hours per km) over decoded buckets, each raised to at least 0.5 km/h
/// as routing raises it (`valhalla_graphtile`'s `select_speed`, which then rounds to whole
/// km/h; see [`routed_kph`]).
pub fn decoded_hour_paces(decoded: &[f32; BUCKETS_PER_WEEK]) -> [f64; HOURS_PER_WEEK] {
    let mut out = [0.0; HOURS_PER_WEEK];
    let (hours, _) = decoded.as_chunks::<BUCKETS_PER_HOUR>();
    for (o, hour) in out.iter_mut().zip(hours) {
        let sum: f64 = hour.iter().map(|&d| 1.0 / f64::from(d.max(0.5))).sum();
        *o = sum / BUCKETS_PER_HOUR_F64;
    }
    out
}

/// A decoded speed as routing uses it: at least 0.5 km/h, rounded half up to whole km/h.
pub fn routed_kph(decoded: f32) -> f64 {
    f64::from((decoded.max(0.5) + 0.5).floor())
}

/// Buckets in an hour.
const BUCKETS_PER_HOUR: usize = 12;
/// Buckets in an hour, as a float.
const BUCKETS_PER_HOUR_F64: f64 = 12.0;

/// How many times [`time_preserving_storage_target`] compresses at most.
pub const TIME_CORRECTION_ROUNDS: usize = 4;

/// The most [`time_preserving_storage_target`] moves an hour's target pace in one round, as a
/// factor.
const TIME_CORRECTION_STEP: f64 = 1.1;

/// The most [`time_preserving_storage_target`] moves an hour's target pace in all, as a factor.
const TIME_CORRECTION_RANGE: f64 = 1.25;

/// When [`time_preserving_storage_target`] stops: every hour's decoded mean time within this
/// share of the hour's own. A tile's coefficients are whole numbers, which moves a flat
/// profile by up to 0.011 km/h (0.1% at 11 km/h), so much tighter would rarely stop early.
const TIME_CORRECTION_STOP: f64 = 1e-3;

/// The buckets to compress for a tile so that, as the stored profile decodes, each hour's mean
/// time is the hour's own (`hours`, km/h per hour of the week from Sunday 00:00).
///
/// Compression keeps 200 coefficients, about 1.2 per hour of the week, so it smooths the
/// buckets of [`time_preserving_bucket_speeds`]: it is least-squares nearest in speed, and
/// leaves a slow hour between faster ones faster than written (by 0.5% of edge time on King
/// County Metro's weekday covered stretches). This compresses, decodes, and scales each hour's
/// target pace by how far its decoded mean pace is off, then builds the buckets again from the
/// corrected targets, up to [`TIME_CORRECTION_ROUNDS`] times, and keeps the round whose hours
/// are closest on average. Each correction is bounded ([`TIME_CORRECTION_STEP`],
/// [`TIME_CORRECTION_RANGE`]), and a round whose profile decodes slower anywhere than the first
/// round's (or than [`MIN_STORED_KPH`]) ends the corrections, so correcting never makes the
/// stored profile ring below the floor where it didn't. Routing's rounding to whole km/h is left alone: it is unbiased to
/// within 0.03% of time on those stretches, and no profile can undo it for a flat speed.
///
/// Returns the buckets and the worst hour's remaining relative error in mean time.
///
/// # Performance
///
/// About 0.8 million multiply-adds per round (one compression and one decoding); a profile that
/// compresses within [`TIME_CORRECTION_STOP`] takes one round.
pub fn time_preserving_storage_target(
    hours: &[f64; HOURS_PER_WEEK],
) -> (Box<[f32; BUCKETS_PER_WEEK]>, f64) {
    let paces = hour_paces(hours);
    let mut targets = paces;
    // The best round so far: its buckets, mean and worst hour error.
    let mut best: Option<(Box<[f32; BUCKETS_PER_WEEK]>, f64, f64)> = None;
    let mut decoded = Box::new([0f32; BUCKETS_PER_WEEK]);
    // The slowest bucket a correction may decode to: no slower than the first round's, and
    // than the floor.
    let mut floor = f32::NEG_INFINITY;
    for round in 0..TIME_CORRECTION_ROUNDS {
        let buckets = Box::new(buckets_from_knots(&knots_for_hour_paces(&targets, &paces)));
        decode_into(&compress_speed_buckets(&buckets), &mut decoded);
        let slowest = decoded.iter().copied().fold(f32::INFINITY, f32::min);
        if round == 0 {
            floor = slowest.min(MIN_STORED_KPH);
        } else if slowest < floor {
            // Correcting has made the profile ring further down than it did: stop here.
            break;
        }
        let got = decoded_hour_paces(&decoded);
        let errors = got.iter().zip(&paces).map(|(g, p)| (g / p - 1.0).abs());
        let worst = errors.clone().fold(0.0, f64::max);
        #[expect(clippy::cast_precision_loss, reason = "168 hours")]
        let mean = errors.sum::<f64>() / HOURS_PER_WEEK as f64;
        let improved = best.as_ref().is_none_or(|(_, m, _)| mean < *m);
        if improved {
            best = Some((buckets, mean, worst));
        }
        if worst <= TIME_CORRECTION_STOP || !improved {
            break;
        }
        // Each round moves an hour's target by at most a tenth, and all rounds together by at
        // most a quarter of its pace: the correction is for smoothing, which is small, and an
        // hour compression can't follow at all (next to a very sharp change) is better left
        // off than chased.
        for ((t, g), p) in targets.iter_mut().zip(&got).zip(&paces) {
            let step = (p / g).clamp(1.0 / TIME_CORRECTION_STEP, TIME_CORRECTION_STEP);
            *t = (*t * step).clamp(p / TIME_CORRECTION_RANGE, p * TIME_CORRECTION_RANGE);
        }
    }
    // The loop runs at least once, and its first round is always kept.
    let (buckets, _, worst) = best.unwrap_or_else(|| unreachable!("at least one round"));
    (buckets, worst)
}

/// The slowest speed a stored profile should decode to, in km/h: routing never uses less
/// (it raises a decoded speed to at least 0.5 and rounds).
pub const MIN_STORED_KPH: f32 = 1.0;

/// How many corrections [`fit_for_storage`] makes at most.
pub const STORE_FIT_ITERATIONS: usize = 60;

/// How far inside its bounds [`fit_for_storage`] aims each bucket (at most a quarter of the
/// bounds' width), in km/h, to leave room for rounding the coefficients.
const ROUNDING_MARGIN_KPH: f32 = 0.2;

/// How closely a stored profile must follow the intended speeds: each bucket within the larger
/// of `relative` times its speed and `absolute_kph`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StoreTolerance {
    pub relative: f64,
    pub absolute_kph: f64,
}

impl StoreTolerance {
    /// 5%, or half a km/h (routing rounds decoded speeds to whole km/h).
    ///
    /// Plain compression keeps 99% of buckets within 2 to 4% (by class, on King County's
    /// tiles) and is left alone there; this is for the tail, where it was off by up to 240%.
    /// Much tighter is often impossible: the 200 coefficients hold about 1.2 values per hour of
    /// the week, so a dip the length of one hour can't be followed bucket by bucket.
    pub const DEFAULT: Self = Self {
        relative: 0.05,
        absolute_kph: 0.5,
    };

    /// The bounds a bucket intended at `kph` must decode within.
    fn bounds(self, kph: f32) -> (f32, f32) {
        let k = f64::from(kph);
        let tol = (self.relative * k).max(self.absolute_kph);
        #[expect(clippy::cast_possible_truncation, reason = "speeds in km/h")]
        let (lo, hi) = ((k - tol) as f32, (k + tol) as f32);
        (lo.max(MIN_STORED_KPH.min(kph)), hi)
    }
}

/// A profile's coefficients for a tile, and how they were found.
#[derive(Clone, Debug, PartialEq)]
pub struct StoredProfile {
    pub coefficients: [i16; COEFFICIENT_COUNT],
    /// Corrections made (0: plain compression was already within the tolerance).
    pub iterations: usize,
    /// Whether every bucket decodes within the tolerance.
    pub fits: bool,
    /// Whether these are plain compression's coefficients.
    pub plain: bool,
}

/// `kSpeedNormalization` in mainline's codec (`sqrt(2 / 2016)`).
#[expect(
    clippy::excessive_precision,
    reason = "spelled as mainline spells it, to match its decoder"
)]
const SPEED_NORMALIZATION: f32 = 0.031_497_039;

/// The DCT-III basis, coefficient-major: entry `[c][k]` is coefficient `c`'s weight in bucket
/// `k`, normalization included, as mainline's decoder computes it.
static BASIS: LazyLock<Box<[[f32; BUCKETS_PER_WEEK]]>> = LazyLock::new(|| {
    let pi_bucket = core::f32::consts::PI / 2016.0;
    (0u16..200)
        .map(|c| {
            let mut row = [0f32; BUCKETS_PER_WEEK];
            for (k, v) in (0u16..).zip(row.iter_mut()) {
                let w = if c == 0 {
                    core::f32::consts::FRAC_1_SQRT_2
                } else {
                    (pi_bucket * (f32::from(k) + 0.5) * f32::from(c)).cos()
                };
                *v = w * SPEED_NORMALIZATION;
            }
            row
        })
        .collect()
});

/// Every bucket's speed from coefficients, as a tile decodes them (to within float rounding:
/// the sum is taken in another order, so it can be vectorized).
fn decode_into<T: Copy + Into<f32>>(
    coefficients: &[T; COEFFICIENT_COUNT],
    out: &mut [f32; BUCKETS_PER_WEEK],
) {
    out.fill(0.0);
    for (&a, row) in coefficients.iter().zip(BASIS.iter()) {
        let a: f32 = a.into();
        for (o, &w) in out.iter_mut().zip(row) {
            *o += a * w;
        }
    }
}

/// [`decode_into`] for a tile's coefficients.
pub fn decode_buckets(coefficients: &[i16; COEFFICIENT_COUNT]) -> Box<[f32; BUCKETS_PER_WEEK]> {
    let mut out = Box::new([0f32; BUCKETS_PER_WEEK]);
    decode_into(coefficients, &mut out);
    out
}

/// Decoded buckets outside their bounds, as (bucket, decoded less the nearest bound), into
/// `out`; whether there were any.
fn excess(
    decoded: &[f32; BUCKETS_PER_WEEK],
    bounds: &[(f32, f32)],
    out: &mut Vec<(usize, f32)>,
) -> bool {
    out.clear();
    for (k, (&d, &(lo, hi))) in decoded.iter().zip(bounds).enumerate() {
        let e = d - d.clamp(lo, hi);
        if e != 0.0 {
            out.push((k, e));
        }
    }
    !out.is_empty()
}

/// Coefficients for a tile whose decoded buckets follow `intended` (km/h per bucket) within
/// `tolerance`, and never below [`MIN_STORED_KPH`], where some can.
///
/// Plain compression keeps the least-squares nearest profile the 200 coefficients can hold,
/// and is kept as it is when it is within the tolerance (so most edges store exactly what they
/// always did). Otherwise the coefficients minimize the squared excess outside the bounds, by
/// accelerated gradient descent (FISTA; the basis is orthonormal, so a unit step is safe) for
/// up to [`STORE_FIT_ITERATIONS`] steps, starting from plain compression, and are rounded as a
/// tile keeps them. That finds coefficients within the bounds when there are any; otherwise it
/// spreads the excess over the buckets around a change too sharp to hold, instead of leaving
/// it all at the change. The intended speeds are not changed, only what stands for them.
///
/// # Performance
///
/// About 0.8 million multiply-adds for a profile within the tolerance (one compression and
/// one decoding), and 0.4 million more per step for one outside it.
pub fn fit_for_storage(
    intended: &[f32; BUCKETS_PER_WEEK],
    tolerance: StoreTolerance,
) -> StoredProfile {
    let bounds: Vec<(f32, f32)> = intended.iter().map(|&v| tolerance.bounds(v)).collect();
    let plain = compress_speed_buckets(intended);
    let mut decoded = Box::new([0f32; BUCKETS_PER_WEEK]);
    let mut over = Vec::new();
    decode_into(&plain, &mut decoded);
    if !excess(&decoded, &bounds, &mut over) {
        return StoredProfile {
            coefficients: plain,
            iterations: 0,
            fits: true,
            plain: true,
        };
    }
    // The descent aims inside bounds narrowed by a little, so that rounding the coefficients
    // at the end (which moves buckets by a few tenths of a km/h) doesn't take them out.
    let inner: Vec<(f32, f32)> = bounds
        .iter()
        .map(|&(lo, hi)| {
            let m = ROUNDING_MARGIN_KPH.min(0.25 * (hi - lo));
            (lo + m, hi - m)
        })
        .collect();
    // FISTA on f(a) = ½ |excess(B a)|², whose gradient is Bᵀ excess.
    let mut a: [f32; COEFFICIENT_COUNT] = plain.map(f32::from);
    let mut y = a;
    let mut t = 1.0f32;
    let mut iterations = 0;
    while iterations < STORE_FIT_ITERATIONS {
        iterations += 1;
        decode_into(&y, &mut decoded);
        excess(&decoded, &inner, &mut over);
        let mut next = y;
        for (n, row) in next.iter_mut().zip(BASIS.iter()) {
            *n -= over.iter().map(|&(k, e)| row[k] * e).sum::<f32>();
        }
        let t_next = f32::midpoint(1.0, (1.0 + 4.0 * t * t).sqrt());
        let momentum = (t - 1.0) / t_next;
        for ((yi, &n), &prev) in y.iter_mut().zip(&next).zip(&a) {
            *yi = n + momentum * (n - prev);
        }
        a = next;
        t = t_next;
        decode_into(&a, &mut decoded);
        if !excess(&decoded, &inner, &mut over) {
            break;
        }
    }
    #[expect(
        clippy::cast_possible_truncation,
        reason = "rounded, and float to int casts saturate, as compression's do"
    )]
    let coefficients = a.map(|x| x.round() as i16);
    decode_into(&coefficients, &mut decoded);
    let fits = !excess(&decoded, &bounds, &mut over);
    if !fits {
        // No coefficients within the bounds were found. The descent spread the excess, which
        // can leave the worst bucket where it was or worse while easing the rest; keep plain
        // compression unless the fit's worst bucket (relative to its speed) is better, or
        // plain compression goes below the floor.
        let fit_worst = worst_relative(&decoded, intended);
        decode_into(&plain, &mut decoded);
        let plain_floor = decoded
            .iter()
            .zip(intended.iter())
            .any(|(&d, &v)| d < MIN_STORED_KPH.min(v));
        if !plain_floor && worst_relative(&decoded, intended) <= fit_worst {
            return StoredProfile {
                coefficients: plain,
                iterations,
                fits: false,
                plain: true,
            };
        }
    }
    StoredProfile {
        coefficients,
        iterations,
        fits,
        plain: false,
    }
}

/// The largest deviation of a decoded bucket from its intended speed, relative to it.
fn worst_relative(decoded: &[f32; BUCKETS_PER_WEEK], intended: &[f32; BUCKETS_PER_WEEK]) -> f32 {
    decoded
        .iter()
        .zip(intended.iter())
        .map(|(&d, &v)| (d - v).abs() / v.max(f32::MIN_POSITIVE))
        .fold(0.0, f32::max)
}

#[cfg(test)]
mod tests {
    use valhalla_graphtile::graph_tile::predicted_speeds::{SpeedBucket, decompress_speed_bucket};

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
    fn storable_ratios_hold_the_hour_at_the_week_s_ends() {
        let mut r = flat(1.0);
        r[TimeBin::from_parts(DayType::Saturday, 23).unwrap().index()] = 0.6;
        r[TimeBin::from_parts(DayType::Saturday, 22).unwrap().index()] = 0.8;
        let plain = bucket_ratios(&r);
        let b = storable_bucket_ratios(&r);
        assert!(
            b[..6].iter().all(|&x| (x - 1.0).abs() < 1e-12),
            "{:?}",
            &b[..6]
        );
        let end = BUCKETS_PER_WEEK - 6;
        assert!(b[end..].iter().all(|&x| (x - 0.6).abs() < 1e-12));
        // Everything else as interpolated.
        assert_eq!(b[6..end], plain[6..end]);
        // Saturday 23:00 to 23:30 still comes down from 22:00's 0.8.
        assert!(b[end - 1] > 0.6 && b[end - 1] < 0.62, "{}", b[end - 1]);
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

    /// Decodes every bucket the way a tile does.
    fn decode_exact(coefficients: &[i16; COEFFICIENT_COUNT]) -> Vec<f32> {
        SpeedBucket::all()
            .map(|b| decompress_speed_bucket(coefficients, b))
            .collect()
    }

    /// The largest amount any bucket decodes outside its bounds, in km/h.
    fn worst_excess(intended: &[f32; BUCKETS_PER_WEEK], decoded: &[f32], t: StoreTolerance) -> f32 {
        intended
            .iter()
            .zip(decoded)
            .map(|(&v, &d)| {
                let (lo, hi) = t.bounds(v);
                (lo - d).max(d - hi).max(0.0)
            })
            .fold(0.0, f32::max)
    }

    /// Hourly speeds as buckets, with weekday `hour` at `slow` and every other bin at 100.
    fn dip(hour: u8, slow: f64) -> Box<[f32; BUCKETS_PER_WEEK]> {
        let mut r = flat(1.0);
        r[TimeBin::from_parts(DayType::Weekday, hour).unwrap().index()] = slow / 100.0;
        Box::new(bucket_speeds(100.0, &bucket_ratios(&r)))
    }

    #[test]
    fn fast_decode_matches_the_tile_decoder() {
        let speeds = dip(8, 30.0);
        let c = compress_speed_buckets(&speeds);
        let fast = decode_buckets(&c);
        let exact = decode_exact(&c);
        let worst = fast
            .iter()
            .zip(&exact)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(worst < 1e-3, "{worst}");
    }

    #[test]
    fn smooth_profiles_store_as_plain_compression() {
        let speeds = Box::new(bucket_speeds(60.0, &bucket_ratios(&flat(0.9))));
        let fit = fit_for_storage(&speeds, StoreTolerance::DEFAULT);
        assert_eq!(fit.iterations, 0);
        assert!(fit.fits);
        assert_eq!(fit.coefficients, compress_speed_buckets(&speeds));
    }

    #[test]
    fn a_sharp_dip_stores_closer_and_never_below_the_floor() {
        // One weekday hour at 2 km/h among hours at 100: plain compression can't follow it,
        // and decodes the bottom of the dip at about 18 km/h.
        let t = StoreTolerance::DEFAULT;
        let speeds = dip(16, 2.0);
        let plain = decode_exact(&compress_speed_buckets(&speeds));
        let plain_min = plain.iter().copied().fold(f32::INFINITY, f32::min);
        assert!(plain_min > 15.0, "{plain_min}");
        let fit = fit_for_storage(&speeds, t);
        assert!(!fit.fits);
        let stored = decode_exact(&fit.coefficients);
        let stored_min = stored.iter().copied().fold(f32::INFINITY, f32::min);
        // Float rounding between the fast and the exact decoder aside.
        assert!(stored_min >= MIN_STORED_KPH - 1e-3, "{stored_min}");
        assert!(stored_min < 0.8 * plain_min, "{plain_min} -> {stored_min}");
        let (before, after) = (
            worst_excess(&speeds, &plain, t),
            worst_excess(&speeds, &stored, t),
        );
        assert!(after < 0.7 * before, "{before} -> {after}");
    }

    #[test]
    fn a_representable_step_fits_within_the_tolerance() {
        // Weekday 08:00 at 60 among hours at 100: plain compression is off by about 8% at the
        // bottom of the dip, and a fit is within 5%.
        let t = StoreTolerance::DEFAULT;
        let speeds = dip(8, 60.0);
        let plain = decode_exact(&compress_speed_buckets(&speeds));
        let fit = fit_for_storage(&speeds, t);
        assert!(worst_excess(&speeds, &plain, t) > 1.0);
        assert!(fit.fits, "{fit:?}");
        assert!(fit.iterations > 0);
        let stored = decode_exact(&fit.coefficients);
        assert!(worst_excess(&speeds, &stored, t) < 0.01);
    }

    #[test]
    fn tolerance_bounds() {
        let t = StoreTolerance::DEFAULT;
        // 5% of 100; half a km/h at 10; never below 1 km/h, or the speed itself below that.
        assert_eq!(t.bounds(100.0), (95.0, 105.0));
        assert_eq!(t.bounds(5.0), (4.5, 5.5));
        assert_eq!(t.bounds(1.2), (1.0, 1.7));
        assert_eq!(t.bounds(0.8), (0.8, 1.3));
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

    /// Each hour's mean time (hours per km) over its twelve buckets.
    fn bucket_hour_paces(b: &[f32; BUCKETS_PER_WEEK]) -> Vec<f64> {
        b.chunks(12)
            .map(|h| h.iter().map(|&v| 1.0 / f64::from(v)).sum::<f64>() / 12.0)
            .collect()
    }

    /// A weekday profile: 40 km/h, with a peak at 08:00 and 17:00 (25 km/h), a shoulder
    /// either side (32 km/h), and 50 km/h at night.
    fn peaked() -> [f64; HOURS_PER_WEEK] {
        let mut by_bin = [40.0; TimeBin::COUNT];
        for (h, v) in [
            (7, 32.0),
            (8, 25.0),
            (9, 32.0),
            (16, 32.0),
            (17, 25.0),
            (18, 32.0),
        ] {
            by_bin[TimeBin::from_parts(DayType::Weekday, h).unwrap().index()] = v;
        }
        for h in (0..5).chain(22..24) {
            for d in [DayType::Weekday, DayType::Saturday, DayType::Sunday] {
                by_bin[TimeBin::from_parts(d, h).unwrap().index()] = 50.0;
            }
        }
        hours_of_week(&by_bin)
    }

    #[test]
    fn hours_of_the_week_follow_the_bins() {
        let mut by_bin = [0u8; TimeBin::COUNT];
        by_bin[TimeBin::from_parts(DayType::Sunday, 3).unwrap().index()] = 1;
        by_bin[TimeBin::from_parts(DayType::Weekday, 8).unwrap().index()] = 2;
        by_bin[TimeBin::from_parts(DayType::Saturday, 23).unwrap().index()] = 3;
        let h = hours_of_week(&by_bin);
        assert_eq!(h[3], 1);
        // Monday to Friday 08:00 all take the weekday bin.
        assert!((1..6).all(|d| h[d * 24 + 8] == 2));
        assert_eq!(h[HOURS_PER_WEEK - 1], 3);
        assert_eq!(h.iter().filter(|&&x| x != 0).count(), 7);
    }

    #[test]
    fn speed_interpolation_is_fast_in_time_and_pace_interpolation_keeps_each_hour() {
        let hours = peaked();
        let paces: Vec<f64> = hours.iter().map(|v| 1.0 / v).collect();
        // Interpolating speed (as storable_bucket_ratios does) puts the peak hours' mean time
        // under their own, and the week's too.
        let ratios: [f64; TimeBin::COUNT] = {
            let mut r = [0.0; TimeBin::COUNT];
            for bin in TimeBin::all() {
                let h = (1..6)
                    .flat_map(|d| (0..24).map(move |x| d * 24 + x))
                    .chain(0..24)
                    .chain(144..168)
                    .find(|&h| bin_of_hour(h) == bin)
                    .unwrap();
                r[bin.index()] = hours[h] / 40.0;
            }
            r
        };
        let by_speed = bucket_speeds(40.0, &storable_bucket_ratios(&ratios));
        let speed_paces = bucket_hour_paces(&by_speed);
        let monday_8 = 24 + 8;
        assert!(
            speed_paces[monday_8] < paces[monday_8] * 0.97,
            "{}",
            speed_paces[monday_8] / paces[monday_8]
        );
        assert!(speed_paces.iter().sum::<f64>() < paces.iter().sum::<f64>() * 0.999);
        // Interpolating pace with solved knots keeps every hour's mean time.
        let b = time_preserving_bucket_speeds(&hours);
        for (h, (got, want)) in bucket_hour_paces(&b).iter().zip(&paces).enumerate() {
            assert!(
                (got / want - 1.0).abs() < 1e-5,
                "hour {h}: {got} against {want}"
            );
        }
        // Within the knots' range; the peak's knot is slower than the hour itself, and the
        // night's last knot faster.
        assert!(
            b.iter()
                .all(|&v| (25.0 / 1.5 - 1e-3..=75.0 + 1e-3).contains(&v))
        );
        assert!(b.iter().any(|&v| v < 25.0));
        assert!(b.iter().any(|&v| v > 50.0));
    }

    #[test]
    fn a_flat_week_stays_flat() {
        let b = time_preserving_bucket_speeds(&[37.0; HOURS_PER_WEEK]);
        assert!(b.iter().all(|&v| (v - 37.0).abs() < 1e-4));
        let (target, worst) = time_preserving_storage_target(&[37.0; HOURS_PER_WEEK]);
        assert!(target.iter().all(|&v| (v - 37.0).abs() < 1e-4));
        assert!(worst < 1e-3, "{worst}");
    }

    #[test]
    fn a_step_is_held_within_the_hours_range() {
        // A one-hour stop-start crawl at 5 km/h in a 60 km/h week: the knots overshoot either
        // side of it, held to the range, so no bucket is faster than 90 or slower than 3.3.
        let mut hours = [60.0; HOURS_PER_WEEK];
        hours[24 + 17] = 5.0;
        let b = time_preserving_bucket_speeds(&hours);
        assert!(
            b.iter()
                .all(|&v| (5.0 / 1.5 - 1e-3..=90.0 + 1e-3).contains(&v))
        );
        // The neighbours' knots would have to be faster than 90 (in fact faster than
        // infinity), so no knots in range meet the three hours; the nearest in time leave the
        // crawl a little fast and its neighbours much slower.
        let p = bucket_hour_paces(&b);
        let crawl = p[24 + 17] * 5.0;
        assert!((crawl - 1.0).abs() < 0.1, "{crawl}");
        let three = (p[24 + 16] + p[24 + 17] + p[24 + 18]) / (2.0 / 60.0 + 1.0 / 5.0);
        assert!((three - 1.0).abs() < 0.25, "{three}");
        // A dip to half speed is met exactly.
        let mut hours = [60.0; HOURS_PER_WEEK];
        hours[24 + 17] = 30.0;
        let p = bucket_hour_paces(&time_preserving_bucket_speeds(&hours));
        assert!(
            p.iter()
                .zip(&hours)
                .all(|(p, v)| (p * v - 1.0).abs() < 1e-5)
        );
        // Bad hours take the slowest good one.
        let mut bad = [40.0; HOURS_PER_WEEK];
        bad[3] = f64::NAN;
        bad[4] = 0.0;
        bad[5] = 20.0;
        let b = time_preserving_bucket_speeds(&bad);
        assert!(b.iter().all(|v| v.is_finite() && *v >= 20.0 / 1.5 - 1e-3));
    }

    #[test]
    fn the_storage_target_keeps_hour_times_as_decoded() {
        let hours = peaked();
        let paces: Vec<f64> = hours.iter().map(|v| 1.0 / v).collect();
        let error = |b: &[f32; BUCKETS_PER_WEEK]| {
            let got = decoded_hour_paces(&decode_buckets(&compress_speed_buckets(b)));
            let errs: Vec<f64> = got.iter().zip(&paces).map(|(g, p)| g / p - 1.0).collect();
            let week = got.iter().sum::<f64>() / paces.iter().sum::<f64>() - 1.0;
            (
                errs.iter().map(|e| e.abs()).fold(0.0, f64::max),
                // The weekday peaks' mean signed error.
                (1..6)
                    .flat_map(|d| [d * 24 + 8, d * 24 + 17])
                    .map(|h| errs[h])
                    .sum::<f64>()
                    / 10.0,
                week,
            )
        };
        let plain = time_preserving_bucket_speeds(&hours);
        let (worst_plain, peak_plain, week_plain) = error(&plain);
        // Compression smooths the peaks: fast there, and over the week.
        assert!(peak_plain < -0.008, "{peak_plain}");
        assert!(week_plain < -3e-4, "{week_plain}");
        let (target, worst) = time_preserving_storage_target(&hours);
        let (worst_target, peak_target, week) = error(&target);
        assert!((worst - worst_target).abs() < 1e-6);
        // What is left is mostly the whole-number coefficients' rounding (about 0.1 km/h per
        // bucket, so a few tenths of a percent in an hour), which no correction removes, and
        // which is not biased: much closer, not exact.
        assert!(
            worst_target < worst_plain * 0.7,
            "{worst_target} against {worst_plain}"
        );
        assert!(peak_target.abs() < 0.002, "{peak_target}");
        // Here: the peaks from 1.0% fast to 0.2%, the week from 0.05% to 0.01%.
        assert!(
            week.abs() < week_plain.abs() / 3.0,
            "{week} against {week_plain}"
        );
    }

    #[test]
    fn routed_speeds_round_half_up_from_half_a_km_h() {
        assert!((routed_kph(34.4) - 34.0).abs() < 1e-12);
        assert!((routed_kph(34.5) - 35.0).abs() < 1e-12);
        assert!((routed_kph(-3.0) - 1.0).abs() < 1e-12);
        assert!((routed_kph(0.2) - 1.0).abs() < 1e-12);
    }
}
