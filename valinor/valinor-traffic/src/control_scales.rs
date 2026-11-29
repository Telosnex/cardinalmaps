//! Per-approach control-delay scales: how much of costing's control-delay table each controlled
//! approach actually bears, from bus passages (for `valinor_sif::control_scales`).
//!
//! # Why
//!
//! In running-speed mode a covered edge's speed is the bus's running pace with the table's
//! delays for the controls on its stretch taken out, floored at
//! [`RUNNING_FLOOR_OVER_DEFAULT`] times the default time,
//! and costing charges the table's delays back. Where buses lose less than the table says
//! (coordinated, signal-dense corridors; quiet hours), taking the whole table out drives the
//! running time below the floor, the floor adds time back, and the route comes out slower than
//! the buses were: +3.45% over covered roads, +7.8% on corridors with 6 or more signals per km
//! (`eval/stops/conservation.py`). Taking out, and charging, only the share `φ` a stretch
//! bears conserves its time while keeping as much of the table (and its by-movement detail) as
//! the evidence allows.
//!
//! # The estimate
//!
//! - A cell is a stretch (a ~200 m piece of a bus shape) in a scale slot (weekday or weekend,
//!   by the table's five parts of the day: [`timed_slot`]), in one half of the weeks or both.
//!   `B` is the mean unflagged bus time less the scheduled stops' seconds
//!   ([`crate::stop_effects::StopSeconds::MEASURED`]), `D` the sum of the table's delays at
//!   the stretch's controls, `F` the floor ([`RUNNING_FLOOR_OVER_DEFAULT`] times the default
//!   time).
//! - The delay the cell bears is [`borne`]: `min(D, max(B − F, 0))`, the most of the table that
//!   can come out without the running time falling below the floor; its share is `φ = borne / D`.
//!   So `φ` is at most 1: bus times can say that a corridor bears less than the table, but not
//!   that it bears more (time beyond the table and the class's running time could as well be
//!   slow running, and it is already in the edge's speed, where it is conserved).
//! - Every control on a stretch shares the stretch's `φ`. An approach's `φ` in a slot pools the
//!   cells of every stretch (of every shape) that passes it, weighted by passages times the
//!   approach's delay there ([`fit`]), and is shrunk toward 1 with a weight of `k` passages:
//!   `(N φ + k) / (N + k)` for `N` passages. Approaches with no cells in a slot take 1.
//! - `k` is chosen out of sample ([`score`]): fit on even weeks, score odd weeks, and the
//!   other way round, by how well the scales predict the delay each held-out cell bears
//!   (root mean square, in seconds, weighted by passages). That loss is symmetric: a scale too
//!   high makes the floor add time back, one too low moves table delay into running speeds,
//!   where it no longer depends on the movement. Conservation alone can't choose: it only
//!   improves as scales fall, all the way to 0 (no table at all).
//! - The untimed scale pools every timed cell.

use crate::separated::RUNNING_FLOOR_OVER_DEFAULT;

/// Timed scale slots: weekday and weekend, by the table's five parts of the day.
pub const TIMED_SLOTS: usize = 10;
/// All scale slots: the timed ones and one for routes without a time (last).
pub const SLOTS: usize = TIMED_SLOTS + 1;
/// The untimed slot's index.
pub const UNTIMED: usize = TIMED_SLOTS;

/// The table's part of the day for a local hour (`valinor_sif::control_delay::DelaySlot`'s
/// timed slots, in order: night, morning peak, midday, evening peak, evening).
#[inline]
#[must_use]
pub const fn part_of_day(hour: u8) -> usize {
    match hour {
        6..=9 => 1,
        10..=14 => 2,
        15..=18 => 3,
        19..=21 => 4,
        _ => 0,
    }
}

/// The timed scale slot for a local hour on a weekday or at the weekend
/// (`valinor_sif::control_scales::SLOT_NAMES` order).
#[inline]
#[must_use]
pub const fn timed_slot(weekend: bool, hour: u8) -> usize {
    part_of_day(hour) + if weekend { 5 } else { 0 }
}

/// The delay a cell bears: as much of the table's `delay_s` as can come out of bus seconds
/// `bus_s` without the running time falling below `floor_s`.
#[inline]
#[must_use]
pub fn borne(bus_s: f64, delay_s: f64, floor_s: f64) -> f64 {
    delay_s.min((bus_s - floor_s).max(0.0))
}

/// One half of the weeks, or both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Half {
    Even,
    Odd,
    Both,
}

/// A stretch in a timed slot, with its passages in each half of the weeks.
#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    /// The timed slot ([`timed_slot`]).
    pub slot: usize,
    /// Passages in even and odd weeks.
    pub n: [u32; 2],
    /// Summed stop-corrected bus seconds in even and odd weeks.
    pub sum_s: [f64; 2],
    /// The running floor, in seconds.
    pub floor_s: f64,
    /// The table's delays at the stretch's controls: (approach index, seconds).
    pub controls: Vec<(usize, f64)>,
}

impl Cell {
    /// Passages and mean stop-corrected bus seconds in a half.
    #[must_use]
    pub fn passages(&self, half: Half) -> (f64, Option<f64>) {
        let (n, s) = match half {
            Half::Even => (self.n[0], self.sum_s[0]),
            Half::Odd => (self.n[1], self.sum_s[1]),
            Half::Both => (self.n[0] + self.n[1], self.sum_s[0] + self.sum_s[1]),
        };
        let n = f64::from(n);
        (n, (n > 0.0).then(|| s / n))
    }

    /// The table's delay at all the stretch's controls.
    #[must_use]
    pub fn delay_s(&self) -> f64 {
        self.controls.iter().map(|&(_, d)| d).sum()
    }

    /// The delay the scales charge at the stretch's controls.
    #[must_use]
    pub fn scaled_delay_s(&self, scales: &[[f64; SLOTS]]) -> f64 {
        self.controls
            .iter()
            .map(|&(a, d)| scales[a][self.slot] * d)
            .sum()
    }
}

/// Scales from one half (or both), with shrinkage weight `k` passages: per approach and slot
/// (see the [module documentation](self)), and each approach's passages per slot.
#[must_use]
pub fn fit(cells: &[Cell], approaches: usize, half: Half, k: f64) -> Vec<[f64; SLOTS]> {
    // Per approach and slot: sum of n d phi, sum of n d, and passages.
    let mut num = vec![[0.0; SLOTS]; approaches];
    let mut den = vec![[0.0; SLOTS]; approaches];
    let mut passages = vec![[0.0; SLOTS]; approaches];
    for cell in cells {
        let (n, Some(bus_s)) = cell.passages(half) else {
            continue;
        };
        let delay = cell.delay_s();
        if delay <= 0.0 {
            continue;
        }
        let phi = borne(bus_s, delay, cell.floor_s) / delay;
        for &(a, d) in &cell.controls {
            for slot in [cell.slot, UNTIMED] {
                num[a][slot] += n * d * phi;
                den[a][slot] += n * d;
                passages[a][slot] += n;
            }
        }
    }
    (0..approaches)
        .map(|a| {
            core::array::from_fn(|slot| {
                let raw = if den[a][slot] > 0.0 {
                    num[a][slot] / den[a][slot]
                } else {
                    1.0
                };
                let n = passages[a][slot];
                if n + k > 0.0 {
                    (n * raw + k) / (n + k)
                } else {
                    1.0
                }
            })
        })
        .collect()
}

/// Out-of-sample figures for scales fitted on one half and scored on the other, over cells with
/// delays and at least `min_passages` in each half, weighted by the smaller half's passages.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Score {
    /// Root mean square of (charged − borne) delay, seconds.
    pub rmse_s: f64,
    /// Mean of (charged − borne) delay, seconds.
    pub mean_error_s: f64,
    /// Sum of route time over sum of bus time, less 1, where route time is
    /// `max(B − charged, F) + charged`: what conservation looks like at stretch level.
    pub excess: f64,
    /// Mean of |route time / bus time − 1|.
    pub mean_abs_error: f64,
    /// Charged delay over the table's.
    pub delay_kept: f64,
}

/// Scores `scales` on the cells of `half` (see [`Score`]).
#[must_use]
pub fn score(cells: &[Cell], scales: &[[f64; SLOTS]], half: Half, min_passages: u32) -> Score {
    let (mut w_sum, mut se, mut e, mut r_sum, mut b_sum, mut abs, mut abs_w) =
        (0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    let (mut kept, mut table) = (0.0, 0.0);
    for cell in cells {
        if cell.n[0] < min_passages || cell.n[1] < min_passages {
            continue;
        }
        let (_, Some(bus_s)) = cell.passages(half) else {
            continue;
        };
        let w = f64::from(cell.n[0].min(cell.n[1]));
        let delay = cell.delay_s();
        let charged = cell.scaled_delay_s(scales);
        let route = (bus_s - charged).max(cell.floor_s) + charged;
        r_sum += w * route;
        b_sum += w * bus_s;
        if bus_s > 0.0 {
            abs += w * (route / bus_s - 1.0).abs();
            abs_w += w;
        }
        if delay > 0.0 {
            let err = charged - borne(bus_s, delay, cell.floor_s);
            se += w * err * err;
            e += w * err;
            w_sum += w;
            kept += w * charged;
            table += w * delay;
        }
    }
    let ratio = |a: f64, b: f64| if b > 0.0 { a / b } else { f64::NAN };
    Score {
        rmse_s: ratio(se, w_sum).sqrt(),
        mean_error_s: ratio(e, w_sum),
        excess: ratio(r_sum, b_sum) - 1.0,
        mean_abs_error: ratio(abs, abs_w),
        delay_kept: ratio(kept, table),
    }
}

/// The floor a stretch's running time is held to, from its default seconds.
#[inline]
#[must_use]
pub fn floor_s(default_s: f64) -> f64 {
    RUNNING_FLOOR_OVER_DEFAULT * default_s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(
        slot: usize,
        n: [u32; 2],
        mean: [f64; 2],
        floor_s: f64,
        controls: Vec<(usize, f64)>,
    ) -> Cell {
        Cell {
            slot,
            n,
            sum_s: [mean[0] * f64::from(n[0]), mean[1] * f64::from(n[1])],
            floor_s,
            controls,
        }
    }

    #[test]
    fn slots_match_costing() {
        for day in 0..7u32 {
            for hour in 0..24u8 {
                let seconds = day * 86_400 + u32::from(hour) * 3_600;
                // Passages' weekdays are 1 (Monday) to 7 (Sunday); costing's days 0 (Sunday) to 6.
                let weekend = day == 0 || day == 6;
                assert_eq!(
                    timed_slot(weekend, hour),
                    valinor_sif::control_scales::scale_slot(Some(seconds)),
                    "day {day} hour {hour}"
                );
            }
        }
        assert_eq!(UNTIMED, valinor_sif::control_scales::scale_slot(None));
        assert_eq!(SLOTS, valinor_sif::control_scales::SCALE_SLOTS);
    }

    #[test]
    fn borne_delay_is_what_the_floor_allows() {
        assert!((borne(40.0, 10.0, 20.0) - 10.0).abs() < 1e-12);
        assert!((borne(25.0, 10.0, 20.0) - 5.0).abs() < 1e-12);
        assert!(borne(15.0, 10.0, 20.0).abs() < 1e-12);
    }

    #[test]
    fn controls_on_a_stretch_share_its_phi_and_approaches_pool_stretches() {
        // Approach 0 alone on a stretch bearing half its delay (10 passages);
        // approach 1 on that stretch and another bearing all of it (30 passages).
        let cells = vec![
            cell(1, [10, 10], [25.0, 25.0], 20.0, vec![(0, 6.0), (1, 4.0)]),
            cell(1, [30, 30], [50.0, 50.0], 20.0, vec![(1, 8.0)]),
        ];
        let s = fit(&cells, 2, Half::Even, 0.0);
        assert!((s[0][1] - 0.5).abs() < 1e-12);
        // (10 × 4 × 0.5 + 30 × 8 × 1) / (10 × 4 + 30 × 8).
        let expected = (20.0 + 240.0) / 280.0;
        assert!((s[1][1] - expected).abs() < 1e-12);
        // Other slots have no evidence; the untimed slot pools every timed one.
        assert!((s[0][0] - 1.0).abs() < 1e-12);
        assert!((s[1][UNTIMED] - expected).abs() < 1e-12);
        // Shrinkage toward 1 by passages.
        let shrunk = fit(&cells, 2, Half::Even, 10.0);
        assert!((shrunk[0][1] - (10.0 * 0.5 + 10.0) / 20.0).abs() < 1e-12);
    }

    #[test]
    fn scores_compare_charged_with_borne() {
        let cells = vec![cell(0, [10, 20], [25.0, 30.0], 20.0, vec![(0, 10.0)])];
        // Charging the whole table: the odd half bears all 10 s, so no error;
        // the even half bears 5 s, so the floor adds 5 s to a 25 s bus time.
        let one = vec![[1.0; SLOTS]];
        let odd = score(&cells, &one, Half::Odd, 1);
        assert!(odd.rmse_s.abs() < 1e-12 && odd.excess.abs() < 1e-12);
        let even = score(&cells, &one, Half::Even, 1);
        assert!((even.rmse_s - 5.0).abs() < 1e-12);
        assert!((even.excess - 0.2).abs() < 1e-12);
        assert!((even.delay_kept - 1.0).abs() < 1e-12);
        // Half the table: right for the even half.
        let half = vec![[0.5; SLOTS]];
        let even = score(&cells, &half, Half::Even, 1);
        assert!(even.rmse_s.abs() < 1e-12 && even.excess.abs() < 1e-12);
        // Too few passages: nothing scored.
        assert!(score(&cells, &one, Half::Odd, 11).rmse_s.is_nan());
    }
}
