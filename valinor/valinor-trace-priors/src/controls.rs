//! Control-delay multipliers: per tile, control, and movement, one for each period, on the
//! standard delay table (`valinor_sif::control_delay::CONTROL_DELAYS`).
//!
//! Costing charges a controlled movement the table's delay for its slot (time of day) and
//! approach (how the roads at the node rank), times the tile's multiplier for the period
//! ("How costing is to use the grid").
//!
//! # Relative multipliers
//!
//! The phone's queued seconds are time below walking pace on the approach. That is not the
//! table's delay: slowing down and pulling away are part of a delay, and the table was fitted on
//! buses. So a multiplier is relative: a tile's queued seconds per approach over the queued
//! seconds per approach of all driving, for the same control, movement, and period,
//!
//! ```text
//! observed = (Σ_tile queued / Σ_tile approaches) / (Σ_all queued / Σ_all approaches)
//! ```
//!
//! The table keeps its absolute scale, and users' driving moves it up or down where controls
//! hold cars longer or shorter than the average. This stands in for calibrating queued time
//! against delay, which needs a measure of both on the same approaches (see "Queued time and
//! delay" in the design's "Not yet decided"); once calibrated, the global average could move
//! the table itself.
//!
//! A tile's observed multiplier is shrunk toward its curve region's, and the region's toward 1
//! (the average), with [`K_CONTROL_APPROACHES`] approaches: `(n × observed + k × parent) /
//! (n + k)`. Rows hold only totals, so one very long queue can't be told from many short ones;
//! the phone's cap of 600 s per approach bounds it.
//!
//! The phone reports no approach kind, so a tile whose approaches are mostly side streets reads
//! as slower than one on main roads; the table's own differences between approaches then count
//! twice there. Its period average also mixes hours: a tile driven mostly at the peak of a
//! period reads as slower than one driven across it.

use std::collections::BTreeMap;

use valinor_sif::speed_profile::CONTROL_MULTIPLIER_RANGE;
use valinor_trace_report::{Control, CurveRegion, Movement, TileId};

use crate::constants::K_CONTROL_APPROACHES;
use crate::model::{PERIODS, period_index};
use crate::observe::ControlSums;

/// Queued seconds and approaches, for each period.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct PeriodSums {
    queued: [f64; PERIODS],
    count: [f64; PERIODS],
}

impl PeriodSums {
    fn merge(&mut self, other: &Self) {
        for p in 0..PERIODS {
            self.queued[p] += other.queued[p];
            self.count[p] += other.count[p];
        }
    }

    /// Queued seconds per approach in each period, where there were approaches.
    fn per_approach(&self) -> [Option<f64>; PERIODS] {
        core::array::from_fn(|p| (self.count[p] > 0.0).then(|| self.queued[p] / self.count[p]))
    }

    /// Each period's multiplier against a global queue per approach, shrunk toward a parent's.
    fn shrunk(&self, global: &[Option<f64>; PERIODS], parent: &[f64; PERIODS]) -> [f64; PERIODS] {
        let own = self.per_approach();
        core::array::from_fn(|p| {
            let (n, k) = (self.count[p], K_CONTROL_APPROACHES);
            let observed = match (own[p], global[p]) {
                (Some(q), Some(g)) if g > 0.0 => q / g,
                _ => parent[p],
            };
            let m = (n * observed + k * parent[p]) / (n + k);
            m.clamp(CONTROL_MULTIPLIER_RANGE.0, CONTROL_MULTIPLIER_RANGE.1)
        })
    }
}

/// Multipliers for every tile, control, and movement with approaches (see the module
/// documentation).
#[must_use]
pub fn multipliers(
    totals: &BTreeMap<(TileId, Control, Movement, u8), ControlSums>,
) -> BTreeMap<(TileId, Control, Movement), [f64; PERIODS]> {
    let mut tiles: BTreeMap<(TileId, Control, Movement), PeriodSums> = BTreeMap::new();
    for (&(tile, control, movement, hour), sums) in totals {
        let p = period_index(usize::from(hour));
        let t = tiles.entry((tile, control, movement)).or_default();
        t.queued[p] += sums.queued_seconds;
        t.count[p] += sums.count;
    }
    let mut regions: BTreeMap<(CurveRegion, Control, Movement), PeriodSums> = BTreeMap::new();
    let mut global: BTreeMap<(Control, Movement), PeriodSums> = BTreeMap::new();
    for (&(tile, control, movement), sums) in &tiles {
        regions
            .entry((tile.curve_region(), control, movement))
            .or_default()
            .merge(sums);
        global.entry((control, movement)).or_default().merge(sums);
    }
    let global: BTreeMap<_, _> = global
        .into_iter()
        .map(|(k, sums)| (k, sums.per_approach()))
        .collect();
    let regions: BTreeMap<_, _> = regions
        .into_iter()
        .map(|((region, control, movement), sums)| {
            let g = &global[&(control, movement)];
            ((region, control, movement), sums.shrunk(g, &[1.0; PERIODS]))
        })
        .collect();
    tiles
        .into_iter()
        .filter(|(_, sums)| sums.count.iter().sum::<f64>() > 0.0)
        .map(|((tile, control, movement), sums)| {
            let parent = regions[&(tile.curve_region(), control, movement)];
            let g = &global[&(control, movement)];
            ((tile, control, movement), sums.shrunk(g, &parent))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sums(count: f64, queued_seconds: f64) -> ControlSums {
        ControlSums {
            count,
            queued_seconds,
        }
    }

    #[test]
    fn multipliers_are_relative_to_all_driving() {
        let tile = TileId::try_new(792_230).expect("tile");
        let other = TileId::try_new(792_231).expect("tile");
        let hour = 2 * 24 + 17; // Tuesday 17:00, weekday PM.
        let key = |t| (t, Control::Signal, Movement::Left, hour);
        // 1000 approaches at 30 s, 1000 at 10 s: the average is 20 s.
        let totals = BTreeMap::from([
            (key(tile), sums(1000.0, 30_000.0)),
            (key(other), sums(1000.0, 10_000.0)),
        ]);
        let m = multipliers(&totals);
        let slow = m[&(tile, Control::Signal, Movement::Left)];
        let fast = m[&(other, Control::Signal, Movement::Left)];
        // The region is all driving, so 1; the tiles 1.5 and 0.5, shrunk a little toward it.
        assert!(
            (slow[1] - (1000.0 * 1.5 + 20.0) / 1020.0).abs() < 1e-9,
            "{slow:?}"
        );
        assert!(
            (fast[1] - (1000.0 * 0.5 + 20.0) / 1020.0).abs() < 1e-9,
            "{fast:?}"
        );
        // No approaches in the other periods: the region's, which is 1 there.
        assert!((slow[0] - 1.0).abs() < 1e-12 && (slow[2] - 1.0).abs() < 1e-12);
        // One approach barely moves a tile from its region's.
        let few = BTreeMap::from([
            (key(tile), sums(1000.0, 20_000.0)),
            (key(other), sums(1.0, 0.0)),
        ]);
        let quiet = multipliers(&few)[&(other, Control::Signal, Movement::Left)];
        assert!(quiet[1] > 0.9, "{quiet:?}");
        // Nobody queueing anywhere: the table as it is.
        let none = BTreeMap::from([(key(tile), sums(10.0, 0.0))]);
        let m = multipliers(&none)[&(tile, Control::Signal, Movement::Left)];
        assert!(m.iter().all(|v| (v - 1.0).abs() < 1e-12), "{m:?}");
    }
}
