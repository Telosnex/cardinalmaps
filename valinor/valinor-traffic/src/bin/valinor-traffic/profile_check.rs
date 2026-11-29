//! Checks predicted speeds as a tile stores them against the speeds they were written from.
//!
//! A tile keeps an edge's 2016 five-minute buckets as 200 DCT coefficients
//! (`valhalla_graphtile::graph_tile::predicted_speeds`), so what routing decodes is not what was
//! written: sharp changes ring. [`ProfileCheck`] decodes every written edge back from the tile
//! file, the way routing reads it, and keeps per road class the deviation from the intended
//! speeds and every bucket out of range (negative, below 1 km/h, or above a ceiling).
//!
//! A deviation in speed that is small and even on average can still be biased in time, which
//! is what routing adds up: time is `1 / speed`. So the check also keeps, per class, the time
//! (per meter, every bucket of every edge weighing the same) of the hours written, of the
//! buckets written, of the buckets decoded, and of the decoded buckets rounded to whole km/h as
//! routing reads them, and how far each hour's routed mean time is from the hour's own.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, anyhow};
use valhalla_graphtile::graph_tile::GraphTile;
use valhalla_graphtile::graph_tile::handles::OwnedGraphTileHandle;
use valhalla_graphtile::graph_tile::predicted_speeds::{
    BUCKETS_PER_WEEK, SPEED_BUCKET_SIZE_SECONDS,
};
use valinor_traffic::predicted::routed_kph;

/// Relative deviations are counted in bins of this width, for percentiles.
const HISTOGRAM_STEP: f64 = 0.001;
/// Bins of the histogram; the last holds everything at or above its start (100%).
const HISTOGRAM_BINS: usize = 1001;

/// Hours in a week.
const HOURS: usize = 168;
/// Buckets in an hour.
const BUCKETS_PER_HOUR: usize = BUCKETS_PER_WEEK / HOURS;

/// One edge to check: its index in the tile, its ID, its road class, the speeds (km/h) it was
/// written with, and the speeds per hour of the week (km/h, from Sunday 00:00) they were
/// made from.
pub(crate) struct Written {
    pub index: usize,
    pub edge_id: u64,
    pub class: String,
    pub speeds: Box<[f32; BUCKETS_PER_WEEK]>,
    pub hours: Box<[f64; HOURS]>,
    /// Speeds to store instead where `speeds` can't be stored above the floor
    /// (`write_separated`'s `store_profiles`).
    pub fallback: Option<Box<[f32; BUCKETS_PER_WEEK]>>,
}

/// The worst bucket seen by some measure.
#[derive(Clone, Debug, Default)]
pub(crate) struct Worst {
    pub deviation: f64,
    pub edge_id: u64,
    pub bucket: usize,
    pub intended: f32,
    pub decoded: f32,
}

impl Worst {
    fn offer(&mut self, deviation: f64, edge_id: u64, bucket: usize, intended: f32, decoded: f32) {
        if deviation > self.deviation {
            *self = Self {
                deviation,
                edge_id,
                bucket,
                intended,
                decoded,
            };
        }
    }
}

/// One road class's tally.
#[derive(Clone, Debug)]
pub(crate) struct ClassCheck {
    pub edges: u64,
    pub buckets: u64,
    /// Sum of relative deviations, for the mean.
    sum_relative: f64,
    histogram: Box<[u64; HISTOGRAM_BINS]>,
    pub worst_absolute: Worst,
    pub worst_relative: Worst,
    /// Decoded buckets below 0 km/h.
    pub negative: u64,
    /// Decoded buckets from 0 to 1 km/h (routing floors them at 1).
    pub below_one: u64,
    /// Decoded buckets above the ceiling.
    pub above_ceiling: u64,
    pub min_decoded: f32,
    pub max_decoded: f32,
    pub max_intended: f32,
    /// Time per meter (hours per km, summed over buckets) by what it is read from.
    pub time: TimeTally,
}

/// Time summed over buckets (hours per km, every bucket weighing the same), by source.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct TimeTally {
    /// The hours' own speeds, each over its twelve buckets.
    pub hours: f64,
    /// The buckets written.
    pub written: f64,
    /// The buckets decoded from the tile, raised to at least 0.5 km/h as routing does.
    pub decoded: f64,
    /// The decoded buckets as routing uses them (also rounded to whole km/h).
    pub routed: f64,
    /// Over edge-hours: the sum of `|routed hour mean time / the hour's time − 1|`.
    pub hour_abs: f64,
    /// Edge-hours counted in `hour_abs`.
    pub edge_hours: u64,
}

impl TimeTally {
    fn merge(&mut self, o: &Self) {
        self.hours += o.hours;
        self.written += o.written;
        self.decoded += o.decoded;
        self.routed += o.routed;
        self.hour_abs += o.hour_abs;
        self.edge_hours += o.edge_hours;
    }

    /// Signed relative bias in time of `a` against `b`.
    fn bias(a: f64, b: f64) -> f64 {
        if b > 0.0 { a / b - 1.0 } else { 0.0 }
    }

    /// Routed time against the hours' own (what routing gets over what was measured).
    pub fn routed_vs_hours(&self) -> f64 {
        Self::bias(self.routed, self.hours)
    }

    /// The buckets written against the hours' own (interpolation between hours).
    pub fn written_vs_hours(&self) -> f64 {
        Self::bias(self.written, self.hours)
    }

    /// Decoded against written (storage in 200 coefficients).
    pub fn decoded_vs_written(&self) -> f64 {
        Self::bias(self.decoded, self.written)
    }

    /// Routed against decoded (rounding to whole km/h).
    pub fn routed_vs_decoded(&self) -> f64 {
        Self::bias(self.routed, self.decoded)
    }

    /// The mean over edge-hours of each hour's absolute relative error in routed time.
    pub fn mean_hour_abs(&self) -> f64 {
        #[expect(clippy::cast_precision_loss, reason = "counts far below 2^52")]
        let n = self.edge_hours as f64;
        if n > 0.0 { self.hour_abs / n } else { 0.0 }
    }

    /// Tallies one edge's hours, written buckets, and decoded buckets.
    fn add_edge(&mut self, hours: &[f64; HOURS], written: &[f32], decoded: &[f32]) {
        for (h, &v) in hours.iter().enumerate() {
            let range = h * BUCKETS_PER_HOUR..(h + 1) * BUCKETS_PER_HOUR;
            #[expect(clippy::cast_precision_loss, reason = "twelve buckets")]
            let own = BUCKETS_PER_HOUR as f64 / v.max(f64::MIN_POSITIVE);
            let routed: f64 = decoded[range.clone()]
                .iter()
                .map(|&d| 1.0 / routed_kph(d))
                .sum();
            self.hours += own;
            self.written += written[range.clone()]
                .iter()
                .map(|&w| 1.0 / f64::from(w.max(f32::MIN_POSITIVE)))
                .sum::<f64>();
            self.decoded += decoded[range]
                .iter()
                .map(|&d| 1.0 / f64::from(d.max(0.5)))
                .sum::<f64>();
            self.routed += routed;
            self.hour_abs += (routed / own - 1.0).abs();
            self.edge_hours += 1;
        }
    }
}

impl Default for ClassCheck {
    fn default() -> Self {
        Self {
            edges: 0,
            buckets: 0,
            sum_relative: 0.0,
            histogram: Box::new([0; HISTOGRAM_BINS]),
            worst_absolute: Worst::default(),
            worst_relative: Worst::default(),
            negative: 0,
            below_one: 0,
            above_ceiling: 0,
            min_decoded: f32::INFINITY,
            max_decoded: f32::NEG_INFINITY,
            max_intended: f32::NEG_INFINITY,
            time: TimeTally::default(),
        }
    }
}

impl ClassCheck {
    fn add(&mut self, edge_id: u64, bucket: usize, intended: f32, decoded: f32, ceiling: f32) {
        self.buckets += 1;
        let absolute = f64::from((decoded - intended).abs());
        let relative = if intended > 0.0 {
            absolute / f64::from(intended)
        } else {
            f64::INFINITY
        };
        self.sum_relative += relative.min(1.0);
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a non-negative bin index, capped"
        )]
        let bin = ((relative / HISTOGRAM_STEP) as usize).min(HISTOGRAM_BINS - 1);
        self.histogram[bin] += 1;
        self.worst_absolute
            .offer(absolute, edge_id, bucket, intended, decoded);
        self.worst_relative
            .offer(relative, edge_id, bucket, intended, decoded);
        if decoded < 0.0 {
            self.negative += 1;
        } else if decoded < 1.0 {
            self.below_one += 1;
        }
        if decoded > ceiling {
            self.above_ceiling += 1;
        }
        self.min_decoded = self.min_decoded.min(decoded);
        self.max_decoded = self.max_decoded.max(decoded);
        self.max_intended = self.max_intended.max(intended);
    }

    fn merge(&mut self, o: &Self) {
        self.edges += o.edges;
        self.buckets += o.buckets;
        self.sum_relative += o.sum_relative;
        for (a, b) in self.histogram.iter_mut().zip(o.histogram.iter()) {
            *a += b;
        }
        let w = &o.worst_absolute;
        self.worst_absolute
            .offer(w.deviation, w.edge_id, w.bucket, w.intended, w.decoded);
        let w = &o.worst_relative;
        self.worst_relative
            .offer(w.deviation, w.edge_id, w.bucket, w.intended, w.decoded);
        self.negative += o.negative;
        self.below_one += o.below_one;
        self.above_ceiling += o.above_ceiling;
        self.min_decoded = self.min_decoded.min(o.min_decoded);
        self.max_decoded = self.max_decoded.max(o.max_decoded);
        self.max_intended = self.max_intended.max(o.max_intended);
        self.time.merge(&o.time);
    }

    /// The mean relative deviation (each bucket's capped at 100%).
    pub fn mean_relative(&self) -> f64 {
        #[expect(clippy::cast_precision_loss, reason = "bucket counts far below 2^52")]
        let n = self.buckets as f64;
        if n > 0.0 { self.sum_relative / n } else { 0.0 }
    }

    /// The relative deviation at or below which a share `q` of buckets falls, to the
    /// histogram's resolution (the upper edge of its bin).
    pub fn relative_quantile(&self, q: f64) -> f64 {
        #[expect(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "bucket counts far below 2^52; a rank"
        )]
        let rank = (q * self.buckets as f64).ceil() as u64;
        let mut seen = 0;
        for (i, &n) in self.histogram.iter().enumerate() {
            seen += n;
            if seen >= rank.max(1) {
                #[expect(clippy::cast_precision_loss, reason = "a bin index below 1001")]
                return (i + 1) as f64 * HISTOGRAM_STEP;
            }
        }
        f64::INFINITY
    }
}

/// Every class's tally over the tiles checked so far.
#[derive(Clone, Debug, Default)]
pub(crate) struct ProfileCheck {
    pub classes: BTreeMap<String, ClassCheck>,
}

impl ProfileCheck {
    /// Decodes each written edge from the tile file at `path` and tallies it against its
    /// intended speeds; a decoded bucket above `ceiling_kph` (or above the edge's own fastest
    /// intended bucket, if that is higher) is out of range. Decoding uses up to `threads`
    /// threads.
    pub fn check_tile(
        &mut self,
        path: &Path,
        written: &[Written],
        ceiling_kph: f32,
        threads: usize,
    ) -> anyhow::Result<()> {
        let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        let handle = OwnedGraphTileHandle::try_from(bytes)
            .map_err(|e| anyhow!("decoding {}: {e}", path.display()))?;
        let chunk = written.len().div_ceil(threads.max(1)).max(1);
        let parts = std::thread::scope(|scope| {
            let workers: Vec<_> = written
                .chunks(chunk)
                .map(|part| {
                    let handle = &handle;
                    scope.spawn(move || check_edges(handle, part, ceiling_kph))
                })
                .collect();
            workers
                .into_iter()
                .map(|w| {
                    w.join()
                        .map_err(|_| anyhow!("a check worker panicked"))
                        .and_then(|r| r)
                })
                .collect::<anyhow::Result<Vec<_>>>()
        })
        .with_context(|| format!("checking {}", path.display()))?;
        for part in parts {
            for (class, c) in part {
                self.classes.entry(class).or_default().merge(&c);
            }
        }
        Ok(())
    }

    /// Decoded buckets below 0 km/h, over every class.
    pub fn negative(&self) -> u64 {
        self.classes.values().map(|c| c.negative).sum()
    }

    /// A table, one class per line.
    pub fn report(&self) -> String {
        let mut s = String::from(
            "class edges mean_rel p99_rel p999_rel worst_rel (edge bucket intended decoded) \
             worst_abs_kph (edge bucket intended decoded) negative below_1 above_ceiling \
             min_decoded max_decoded max_intended time_routed_vs_hours time_written_vs_hours \
             time_decoded_vs_written time_routed_vs_decoded hour_abs_routed\n",
        );
        for (class, c) in &self.classes {
            let (r, a) = (&c.worst_relative, &c.worst_absolute);
            let _ = writeln!(
                s,
                "{class} {} {:.4} {:.3} {:.3} {:.3} ({} {} {:.1} {:.1}) {:.1} ({} {} {:.1} {:.1}) \
                 {} {} {} {:.1} {:.1} {:.1} {:+.4} {:+.4} {:+.4} {:+.4} {:.4}",
                c.edges,
                c.mean_relative(),
                c.relative_quantile(0.99),
                c.relative_quantile(0.999),
                r.deviation,
                r.edge_id,
                r.bucket,
                r.intended,
                r.decoded,
                a.deviation,
                a.edge_id,
                a.bucket,
                a.intended,
                a.decoded,
                c.negative,
                c.below_one,
                c.above_ceiling,
                c.min_decoded,
                c.max_decoded,
                c.max_intended,
                c.time.routed_vs_hours(),
                c.time.written_vs_hours(),
                c.time.decoded_vs_written(),
                c.time.routed_vs_decoded(),
                c.time.mean_hour_abs(),
            );
        }
        s
    }
}

fn check_edges(
    handle: &OwnedGraphTileHandle,
    written: &[Written],
    ceiling_kph: f32,
) -> anyhow::Result<BTreeMap<String, ClassCheck>> {
    let mut out: BTreeMap<String, ClassCheck> = BTreeMap::new();
    for w in written {
        let edge = handle
            .directed_edges()
            .get(w.index)
            .ok_or_else(|| anyhow!("edge index {} out of range", w.index))?;
        if !edge.has_predicted_speed() {
            anyhow::bail!("edge {} was written but has no predicted speeds", w.edge_id);
        }
        let ceiling = w.speeds.iter().copied().fold(ceiling_kph, f32::max);
        let c = out.entry(w.class.clone()).or_default();
        c.edges += 1;
        let mut decoded = [0f32; BUCKETS_PER_WEEK];
        for (k, (&intended, d)) in w.speeds.iter().zip(decoded.iter_mut()).enumerate() {
            let second = u32::try_from(k)? * SPEED_BUCKET_SIZE_SECONDS;
            *d = handle
                .get_predicted_speed(w.index, second)
                .ok_or_else(|| anyhow!("edge {} has no decodable profile", w.edge_id))?;
            c.add(w.edge_id, k, intended, *d, ceiling);
        }
        c.time.add_edge(&w.hours, &w.speeds[..], &decoded);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tallies_deviations_and_out_of_range() {
        let mut c = ClassCheck::default();
        c.add(1, 0, 100.0, 101.0, 130.0);
        c.add(1, 1, 50.0, -2.0, 130.0);
        c.add(1, 2, 120.0, 140.0, 130.0);
        c.add(1, 3, 10.0, 0.5, 130.0);
        assert_eq!(c.buckets, 4);
        assert_eq!((c.negative, c.below_one, c.above_ceiling), (1, 1, 1));
        assert!((c.worst_absolute.deviation - 52.0).abs() < 1e-9);
        assert_eq!(c.worst_relative.bucket, 1);
        assert!((c.worst_relative.deviation - 1.04).abs() < 1e-6);
        // Relative deviations 0.01, 1.04 (capped at 1 in the mean), 0.1667, 0.95.
        let mean = (0.01 + 1.0 + 20.0 / 120.0 + 0.95) / 4.0;
        assert!((c.mean_relative() - mean).abs() < 1e-6);
        // Half the buckets are within 0.167 (to the histogram's 0.001 step).
        assert!((c.relative_quantile(0.5) - 0.167).abs() < 1e-9);
        assert!((c.relative_quantile(0.25) - 0.011).abs() < 1e-9);
        assert!((c.relative_quantile(1.0) - 1.001).abs() < 1e-9);
        let mut d = ClassCheck::default();
        d.merge(&c);
        assert_eq!(d.buckets, 4);
        assert!((d.worst_absolute.deviation - 52.0).abs() < 1e-9);
    }

    #[test]
    fn time_tallies_are_signed_in_time() {
        // One hour written at 30 km/h; the rest of the week at 40.
        let mut hours = [40.0; HOURS];
        hours[3] = 30.0;
        let mut written = [40f32; BUCKETS_PER_WEEK];
        // Buckets written a little fast in hour 3 (as speed interpolation leaves them).
        written[36..48].fill(32.0);
        // Decoded: even in speed around what was written (±2 km/h), which is slower in time,
        // since 1 / v is convex; and one bucket elsewhere at 39.6, which routing rounds to 40.
        let mut decoded = written;
        for (k, d) in decoded[36..48].iter_mut().enumerate() {
            *d = if k % 2 == 0 { 30.0 } else { 34.0 };
        }
        decoded[100] = 39.6;
        let mut t = TimeTally::default();
        t.add_edge(&hours, &written, &decoded);
        assert_eq!(t.edge_hours, 168);
        let own = 167.0 * 12.0 / 40.0 + 12.0 / 30.0;
        assert!((t.hours - own).abs() < 1e-9);
        assert!((t.written - (167.0 * 12.0 / 40.0 + 12.0 / 32.0)).abs() < 1e-6);
        assert!(t.written_vs_hours() < 0.0, "written fast");
        let dec = 167.0 * 12.0 / 40.0 - 1.0 / 40.0 + 1.0 / 39.6 + 6.0 / 30.0 + 6.0 / 34.0;
        assert!((t.decoded - dec).abs() < 1e-5);
        assert!(
            t.decoded_vs_written() > 0.0,
            "an even spread in speed is slow in time"
        );
        // Rounding: 39.6 is routed at 40.
        assert!((t.routed - (dec - 1.0 / 39.6 + 1.0 / 40.0)).abs() < 1e-5);
        assert!(t.routed_vs_decoded() < 0.0);
        // Hour 3 is off by (6/30 + 6/34) / (12/30) - 1; the rest by nothing.
        let off: f64 = (6.0 / 30.0 + 6.0 / 34.0) / (12.0 / 30.0) - 1.0;
        assert!((t.mean_hour_abs() - off.abs() / 168.0).abs() < 1e-6);
        let mut u = TimeTally::default();
        u.merge(&t);
        u.merge(&t);
        assert_eq!(u.edge_hours, 336);
        assert!((u.routed_vs_hours() - t.routed_vs_hours()).abs() < 1e-12);
    }
}
