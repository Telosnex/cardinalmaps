//! Per-passage stretch times: one record per run and stretch it covers whole, kept raw, so
//! later analysis can hold out dates, take percentiles, bin by weekday, drop holidays and
//! incident days, or backtest a live nowcast, as plain queries over them.
//!
//! [`travel_times`](crate::travel_times) sums runs straight into per-edge time-bin cells, and
//! [`ratios`](crate::ratios) joins those cells into stretches; only means survive. Here the
//! stretches are the same ones `ratios` builds, and each passage keeps two measures of its
//! time on purpose:
//!
//! - the sampled time ([`Passage::unflagged_s`] and [`Passage::flagged_s`]): the weights of
//!   the reports inside the stretch, exactly as `travel_times` sums them per edge. Unbiased
//!   over many passages, but quantised by the report interval (about 16 s): one passage of a
//!   stretch a bus crosses in 20 s holds one report or two.
//! - the interpolated time ([`Passage::crossing_s`]): the run's distance-time curve read at
//!   the stretch's ends. Smooth, but a dwell between two reports is smeared over everything
//!   between them, inside the stretch or not.
//!
//! Nothing is corrected here: no near-side signal floor and no shrinkage.

use crate::ratios::Stretch;
use crate::shape_edges::EdgeSpan;
use crate::travel_times::{RunFrame, RunReport, ShapeModel, StopClass, covered_edges};

/// One run's passage of one stretch it covers whole.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Passage {
    /// The stretch, as an index into the shape's stretches.
    pub stretch: usize,
    /// When the run passes the stretch's start and end (Unix seconds), interpolated between
    /// reports.
    pub enter_ts: i64,
    pub exit_ts: i64,
    /// Summed weights of the reports inside the stretch that aren't `STOPPED_AT`, and of
    /// those that are.
    pub unflagged_s: f64,
    pub flagged_s: f64,
    /// How many reports are inside the stretch.
    pub reports: u32,
    /// The longest time between consecutive reports of the run over any part of
    /// `[enter_ts, exit_ts]`, in seconds: how far the interpolation had to reach.
    pub max_report_gap_s: i64,
}

impl Passage {
    /// `exit_ts - enter_ts`.
    #[inline]
    pub const fn crossing_s(&self) -> i64 {
        self.exit_ts - self.enter_ts
    }
}

/// The passages of one run (reports in time order) over a shape's `stretches` (from its
/// `edges`, as [`crate::ratios::stretches`] makes them), in stretch order.
///
/// A run covers a stretch whole when it covers each of the stretch's edges whole (the same
/// rule `travel_times` uses per edge). Runs with fewer than three reports have no passages, as
/// they add nothing in `travel_times`.
pub fn passages(edges: &[EdgeSpan], stretches: &[Stretch], run: &[RunReport]) -> Vec<Passage> {
    if run.len() < 3 {
        return Vec::new();
    }
    let Some(frame) = RunFrame::new(run) else {
        return Vec::new();
    };
    let (first, samples) = covered_edges(edges, run, &frame);
    let end = first + samples.len();
    // Stretches are in edge order and don't overlap, so the covered ones are a range.
    let from = stretches.partition_point(|s| s.first < first);
    stretches[from..]
        .iter()
        .take_while(|s| s.end <= end)
        .enumerate()
        .map(|(k, s)| {
            let inside = &samples[s.first - first..s.end - first];
            let enter_ts = frame.time_at(run, edges[s.first].start_m);
            let exit_ts = frame.time_at(run, edges[s.end - 1].end_m);
            Passage {
                stretch: from + k,
                enter_ts,
                exit_ts,
                unflagged_s: inside.iter().map(|e| e.unflagged_s).sum(),
                flagged_s: inside.iter().map(|e| e.flagged_s).sum(),
                reports: inside.iter().map(|e| e.reports).sum(),
                max_report_gap_s: max_gap(run, enter_ts, exit_ts),
            }
        })
        .collect()
}

/// The longest gap between consecutive reports that overlaps `[enter, exit]`: every gap that
/// starts before `exit` and ends after `enter`, or, when the two are the same instant, the gap
/// it falls in (0 if it falls on the run's last report).
fn max_gap(run: &[RunReport], enter: i64, exit: i64) -> i64 {
    // The last report at or before `enter` starts the first gap that counts.
    let start = run
        .partition_point(|r| r.timestamp <= enter)
        .saturating_sub(1);
    // Gaps start before `exit`; at least the one `start` begins.
    let end = run
        .partition_point(|r| r.timestamp < exit)
        .max(start + 1)
        .min(run.len().saturating_sub(1));
    (start..end)
        .map(|i| run[i + 1].timestamp - run[i].timestamp)
        .max()
        .unwrap_or(0)
}

/// What a stretch holds, for joining passages to places and for features.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StretchFacts {
    /// Where it starts and ends along the shape, in meters.
    pub start_m: f64,
    pub end_m: f64,
    /// Stops in `[start_m, end_m)`, by [`StopClass`]: mid-block, far-side, near-side, both,
    /// and other.
    pub stops: [u32; 5],
    /// Traffic signals in `(start_m, end_m]` (a signal sits at the end of the edge before it,
    /// so one at the stretch's end is its own).
    pub signals: u32,
}

/// The index of a stop class in [`StretchFacts::stops`].
#[inline]
pub const fn stop_class_index(class: StopClass) -> usize {
    match class {
        StopClass::MidBlock => 0,
        StopClass::FarSide => 1,
        StopClass::NearSide => 2,
        StopClass::Both => 3,
        StopClass::Other => 4,
    }
}

/// The stop classes in [`StretchFacts::stops`] order.
pub const STOP_CLASSES: [StopClass; 5] = [
    StopClass::MidBlock,
    StopClass::FarSide,
    StopClass::NearSide,
    StopClass::Both,
    StopClass::Other,
];

/// A stretch of `model`'s edges, with its extent and what it holds.
pub fn stretch_facts(model: &ShapeModel, stretch: &Stretch) -> StretchFacts {
    let start_m = model.edges[stretch.first].start_m;
    let end_m = model.edges[stretch.end - 1].end_m;
    let mut stops = [0; 5];
    for s in model
        .stops
        .iter()
        .filter(|s| (start_m..end_m).contains(&s.along_m))
    {
        stops[stop_class_index(s.class)] += 1;
    }
    let signals = model
        .signals
        .iter()
        .filter(|s| s.along_m > start_m && s.along_m <= end_m)
        .count();
    StretchFacts {
        start_m,
        end_m,
        stops,
        signals: u32::try_from(signals).unwrap_or(u32::MAX),
    }
}

#[cfg(test)]
mod tests;
