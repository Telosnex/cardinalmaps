//! The typical pace of an hour of driving, from pace bins: robust to a few very slow drives.
//!
//! A stored speed row says how far (metres) and how long (seconds) cars drove in one pace bin
//! (a range of travel time over default travel time) on roads of one default-speed bin.
//! The job needs, for each cell, road class, and hour of week, one number: the ratio of travel
//! time to default travel time that driving there typically takes, and how many kilometres of
//! driving say so.
//!
//! # A row's ratio
//!
//! A row's ratio of travel time to default travel time is its seconds over the time its
//! metres take at its default speed ([`row_ratio`]), exact but for the rounding of its whole
//! metres and seconds, which [`row_ratio`] keeps inside the row's pace bin.
//!
//! # The typical ratio
//!
//! A [`PaceHistogram`] keeps, for each pace bin, the kilometres driven and their mean ratio.
//! The typical ratio ([`PaceHistogram::typical_ratio`]) is an M-estimate of location over the
//! bins, weighted by kilometres: the fixed point `μ = Σ km_b w_b r_b / Σ km_b w_b`, where each
//! bin's weight `w_b` comes from its distance from `μ` in units of a scale `s`, the weighted
//! median ([`robust_weight`], Hampel's three-part redescending weights):
//!
//! | distance from `μ` | weight | in ratio, with a median of `m` |
//! |---|---|---|
//! | up to [`FULL_SPREAD`] `s` | 1 | up to 2 `m` |
//! | to [`CAPPED_SPREAD`] `s` | as if only [`FULL_SPREAD`] `s` away (Huber's) | to 3 `m` |
//! | to [`REJECT_SPREAD`] `s` | falling to 0 | to 5 `m` |
//! | beyond | 0 | |
//!
//! It is found by reweighting from the median, so it is the solution nearest the median.
//!
//! Why this estimator:
//!
//! - **A few slow drives can't drag it.** A pick-up that gets through (one very slow drive, see
//!   "What the phone leaves out") at 8 times the default among drives at 1.3 is more than 5 times
//!   the median and doesn't count at all; a drive 2 to 3 times as slow as the median pulls only
//!   as hard as one twice as slow. A mean would move by the drive's share of kilometres times its
//!   whole slowness: 5% of the kilometres at 8 moves a mean of 1.3 to 1.64.
//! - **Ordinary spread isn't trimmed.** Within twice the median it is the kilometre-weighted mean
//!   ratio, which is the mean travel time per kilometre, what costing needs. A median would be
//!   robust too, but travel times are skewed to the slow side, so a median is biased fast; and a
//!   trimmed mean would cut the slow tail of every hour, real congestion included.
//! - **Heavy congestion moves it.** When most of an hour's driving is slow, the median and the
//!   scale move with it, so a jam is the typical pace, not an outlier.
//!
//! Its scale and its start come from the median, so it has the median's 50% breakdown point.
//! [`crate::model::fit_unit`] applies the same weights across a unit's hours, where an hour often
//! holds a single session.

use valinor_trace_report::SpeedRow;
use valinor_trace_report::keys::PACE_BIN_LOWER_BOUNDS;

/// Distances from the estimate, in units of the scale, that count in full. Provisional.
///
/// With the median as the scale, drives up to twice the median's slowness count fully: the
/// trial's bus session rows spread about ±45% at a kilometre around their hour's mean
/// (`noise.py`), and cars, whose queues at controls are taken out, less, so ordinary driving is
/// well inside.
pub const FULL_SPREAD: f64 = 1.0;
/// Distances beyond which a value's pull stops growing (Huber's cap), in units of the scale.
/// Provisional.
pub const CAPPED_SPREAD: f64 = 2.0;
/// Distances at and beyond which a value doesn't count, in units of the scale: with the median
/// as the scale, drives 5 times the median or slower. Provisional: the slowest pace bin starts
/// at 5 times the default, and a whole edge that slow among faster driving is a stop, not
/// traffic.
pub const REJECT_SPREAD: f64 = 4.0;

/// The weight of a value at a distance from the estimate, given a scale (see the module
/// documentation): 1 within [`FULL_SPREAD`] scales, Huber's `FULL / x` to [`CAPPED_SPREAD`],
/// falling linearly in pull to 0 at [`REJECT_SPREAD`], and 0 beyond. Continuous.
#[inline]
#[must_use]
pub fn robust_weight(distance: f64, scale: f64) -> f64 {
    if scale <= 0.0 {
        return 1.0;
    }
    let x = distance.abs() / scale;
    if x <= FULL_SPREAD {
        1.0
    } else if x <= CAPPED_SPREAD {
        FULL_SPREAD / x
    } else if x < REJECT_SPREAD {
        FULL_SPREAD * (REJECT_SPREAD - x) / ((REJECT_SPREAD - CAPPED_SPREAD) * x)
    } else {
        0.0
    }
}

/// Most rounds of reweighting in an M-estimate; they usually settle in a few.
pub const ROBUST_ITERATIONS: usize = 50;

/// The number of pace bins.
pub const PACE_BINS: usize = PACE_BIN_LOWER_BOUNDS.len();

/// A row's ratio of travel time to default travel time: its seconds over its metres' time at
/// its default speed, kept inside its pace bin (only the rounding of the row's whole metres and
/// seconds can put it outside, and the pace bin is then the better measure).
#[inline]
#[must_use]
pub fn row_ratio(row: &SpeedRow) -> f64 {
    let default_seconds = f64::from(row.metres) / row.default_kph.metres_per_second();
    let ratio = f64::from(row.seconds) / default_seconds;
    let (low, high) = row.pace_bin.ratio_range();
    let ratio = ratio.max(low);
    high.map_or(ratio, |high| ratio.min(high))
}

/// Kilometres driven in each pace bin and the sum of their kilometres times their ratio,
/// weighted by how much their weeks count.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PaceHistogram {
    km: [f64; PACE_BINS],
    km_ratio: [f64; PACE_BINS],
}

impl PaceHistogram {
    /// Adds a row, its kilometres times `weight`.
    #[inline]
    pub fn add_row(&mut self, row: &SpeedRow, weight: f64) {
        let b = usize::from(row.pace_bin.into_inner());
        let km = f64::from(row.metres) / 1000.0 * weight;
        self.km[b] += km;
        self.km_ratio[b] += km * row_ratio(row);
    }

    /// Adds kilometres at a ratio to a bin, for tests and synthetic data.
    #[cfg(test)]
    pub(crate) fn add(&mut self, bin: usize, km: f64, ratio: f64) {
        self.km[bin] += km;
        self.km_ratio[bin] += km * ratio;
    }

    /// Adds another histogram's driving.
    #[inline]
    pub fn merge(&mut self, other: &Self) {
        for b in 0..PACE_BINS {
            self.km[b] += other.km[b];
            self.km_ratio[b] += other.km_ratio[b];
        }
    }

    /// The kilometres in every bin.
    #[inline]
    #[must_use]
    pub fn km(&self) -> f64 {
        self.km.iter().sum()
    }

    /// The kilometre-weighted mean ratio, for comparison.
    #[must_use]
    pub fn mean_ratio(&self) -> Option<f64> {
        let km = self.km();
        (km > 0.0).then(|| self.km_ratio.iter().sum::<f64>() / km)
    }

    /// The typical ratio of travel time to default travel time (see the module documentation),
    /// or `None` without driving.
    ///
    /// # Performance
    ///
    /// A few rounds of reweighting seven bins: cheap enough for every hour of every cell.
    #[must_use]
    pub fn typical_ratio(&self) -> Option<f64> {
        let total = self.km();
        if total <= 0.0 {
            return None;
        }
        // Each bin's mean ratio; bins are in ratio order, since each mean is inside its bin.
        let mut ratios = [0.0; PACE_BINS];
        for ((r, &km), &km_ratio) in ratios.iter_mut().zip(&self.km).zip(&self.km_ratio) {
            if km > 0.0 {
                *r = km_ratio / km;
            }
        }
        // The weighted median: the first bin at which half the kilometres are reached.
        let mut cumulative = 0.0;
        let mut median = 0.0;
        for (&r, &km) in ratios.iter().zip(&self.km) {
            if km <= 0.0 {
                continue;
            }
            cumulative += km;
            median = r;
            if cumulative >= total / 2.0 {
                break;
            }
        }
        let mut mu = median;
        for _ in 0..ROBUST_ITERATIONS {
            let (mut num, mut den) = (0.0, 0.0);
            for (&r, &km) in ratios.iter().zip(&self.km) {
                let w = km * robust_weight(r - mu, median);
                num += w * r;
                den += w;
            }
            // The median's own bin is at distance 0 from the start, so some weight remains.
            if den <= 0.0 {
                break;
            }
            let next = num / den;
            let settled = (next - mu).abs() <= 1e-12 * mu;
            mu = next;
            if settled {
                break;
            }
        }
        Some(mu)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use valinor_trace_report::{Cell, DefaultKph, HourOfWeek, PaceBin, RoadClass, TileId};

    use super::*;

    fn row(kph: u8, pace_bin: u8, metres: u32, seconds: u32) -> SpeedRow {
        SpeedRow {
            cell: Cell::Tile(TileId::try_new(792_230).expect("tile")),
            class: RoadClass::Primary,
            default_kph: DefaultKph::try_new(kph).expect("a speed"),
            hour_of_week: HourOfWeek::try_new(41).expect("hour"),
            pace_bin: PaceBin::try_new(pace_bin).expect("bin"),
            metres,
            seconds,
        }
    }

    #[test]
    fn a_row_s_ratio_is_its_time_over_its_default_time() {
        let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
        // 1000 m at 50 km/h is 72 s: 99 s is 1.375.
        assert!(close(row_ratio(&row(50, 2, 1000, 99)), 1.375));
        // Censored to the default: exactly 1.
        assert!(close(row_ratio(&row(50, 0, 1000, 72)), 1.0));
        // Rounding can't take it out of its bin.
        assert!(close(row_ratio(&row(50, 0, 1000, 71)), 1.0));
        assert!(close(row_ratio(&row(50, 3, 1000, 107)), 1.5));
        // The slowest bin has no upper bound.
        assert!(close(row_ratio(&row(50, 6, 1000, 3600)), 50.0));
    }

    #[test]
    fn the_typical_ratio_of_one_bin_is_its_mean() {
        let mut h = PaceHistogram::default();
        assert_eq!(h.typical_ratio(), None);
        h.add(2, 3.0, 1.4);
        h.add(2, 1.0, 1.2);
        assert!((h.typical_ratio().expect("data") - 1.35).abs() < 1e-9);
    }

    #[test]
    fn ordinary_spread_is_the_mean() {
        // 60% at 1.05 and 40% at 1.6: within twice the median, so the mean.
        let mut h = PaceHistogram::default();
        h.add(0, 6.0, 1.05);
        h.add(3, 4.0, 1.6);
        let mean = h.mean_ratio().expect("data");
        assert!((h.typical_ratio().expect("data") - mean).abs() < 1e-9);
    }

    #[test]
    fn a_few_very_slow_drives_barely_move_it() {
        // Planted: 19 km of ordinary driving around 1.3, and one pick-up of 1 km at 8x.
        let mut h = PaceHistogram::default();
        h.add(1, 9.0, 1.2);
        h.add(2, 10.0, 1.4);
        let clean = h.typical_ratio().expect("data");
        h.add(6, 1.0, 8.0);
        let mean = h.mean_ratio().expect("data");
        let robust = h.typical_ratio().expect("data");
        assert!(
            mean / clean - 1.0 > 0.25,
            "the mean moves: {mean} from {clean}"
        );
        assert!(
            (robust - clean).abs() < 1e-9,
            "the robust ratio doesn't: {robust} from {clean}"
        );
        // Drives two to three times the median pull as if twice it.
        let mut h = PaceHistogram::default();
        h.add(1, 9.0, 1.2);
        h.add(4, 1.0, 3.0);
        let r = h.typical_ratio().expect("data");
        // Σ w (r − μ) = 0 with the slow bin's pull capped at one median: μ = 1.2 + 1.2 / 9.
        assert!((r - (1.2 + 1.2 / 9.0)).abs() < 1e-9, "{r}");
        // Ten such pick-ups among ordinary drives still don't take over.
        let mut h2 = PaceHistogram::default();
        h2.add(1, 90.0, 1.2);
        h2.add(2, 100.0, 1.4);
        h2.add(6, 10.0, 8.0);
        assert!(h2.typical_ratio().expect("data") < 1.45);
    }

    #[test]
    fn a_jam_is_the_typical_pace() {
        // Most of the driving at 3.5: the estimate follows it.
        let mut h = PaceHistogram::default();
        h.add(0, 2.0, 1.05);
        h.add(5, 8.0, 3.5);
        let r = h.typical_ratio().expect("data");
        assert!(r > 3.0, "{r}");
    }

    proptest! {
        #[test]
        fn the_typical_ratio_is_between_the_bins(
            kms in proptest::collection::vec(0.0f64..50.0, PACE_BINS),
            fractions in proptest::collection::vec(0.0f64..1.0, PACE_BINS),
        ) {
            let mut h = PaceHistogram::default();
            let mut lo = f64::INFINITY;
            let mut hi = f64::NEG_INFINITY;
            for b in 0..PACE_BINS {
                let (low, high) = PaceBin::try_new(u8::try_from(b).expect("bin"))
                    .expect("bin")
                    .ratio_range();
                let r = low + fractions[b] * (high.unwrap_or(20.0) - low);
                if kms[b] > 0.0 {
                    h.add(b, kms[b], r);
                    lo = lo.min(r);
                    hi = hi.max(r);
                }
            }
            match h.typical_ratio() {
                None => prop_assert!(kms.iter().all(|&k| k <= 0.0)),
                Some(r) => {
                    prop_assert!(r >= lo - 1e-9 && r <= hi + 1e-9, "{r} not in {lo}..{hi}");
                    // Doubling every bin's kilometres changes nothing.
                    let mut twice = h;
                    twice.merge(&h);
                    let r2 = twice.typical_ratio().expect("data");
                    prop_assert!((r2 - r).abs() < 1e-9 * r);
                }
            }
        }

        #[test]
        fn more_slow_driving_never_makes_it_faster(
            base in 1.0f64..50.0, extra in 0.0f64..50.0, slow_bin in 1usize..PACE_BINS,
        ) {
            let mut h = PaceHistogram::default();
            h.add(0, base, 1.05);
            h.add(2, base / 2.0, 1.3);
            let before = h.typical_ratio().expect("data");
            let (low, _) = PaceBin::try_new(u8::try_from(slow_bin).expect("bin"))
                .expect("bin")
                .ratio_range();
            h.add(slow_bin, extra, low.max(before));
            prop_assert!(h.typical_ratio().expect("data") >= before - 1e-9);
        }
    }
}
