//! Bus travel times per matched edge and time bin, with the time a bus spends dwelling at stops
//! taken out, and the time it spends because of traffic (queues, intersections, and signals)
//! kept.
//!
//! # Time from sparse reports
//!
//! A vehicle reports every 15 to 30 seconds, at times that don't depend on what it is doing
//! (checked on King County Metro: the interval distribution is the same moving, stopped, or
//! near a stop). So a report weighted by half the time to each neighbour is an unbiased sample
//! of where the vehicle spends time: summed over the reports inside an edge, and averaged over
//! the runs that cover the whole edge, it is the edge's mean travel time, without interpolating
//! a speed between reports (which would smear a dwell over the edges either side).
//!
//! # Dwell
//!
//! Reports marked as dwell have their time dropped: those flagged `STOPPED_AT` where the feed's
//! flag stands for a bus standing at a stop, otherwise those the stop-zone rule marks from
//! positions (the feed's profile says which: see [`crate::dwell`]). By the same sampling
//! argument this removes the mean dwell without bias, short dwells included: a dwell that falls
//! between reports on one trip is caught on another. A flagged report's weight also covers a few
//! seconds either side of the dwell, so in aggregate the slowing into and out of the stop goes
//! with it.
//!
//! Nothing else is taken off. The time left around stops was checked across King County Metro's
//! stops (`stops.csv`'s per-stop excess): it does not grow with how often buses stop there, and
//! is largest where they rarely do, so it is the intersection the stop sits at, which cars pay
//! too, not the stop. Subtracting it would make arterials look faster than they are.
//!
//! # Signals at near-side stops
//!
//! Signal delay is kept. At a near-side stop (a signal just after it) buses dwell during the
//! red, so dropping the dwell drops red time a car would also wait. There a floor applies: the
//! delay left around the signal can't be less than a signal with no stop near it costs at that
//! time on the same road class ([`Calibration::signal_delay_s`], from "lone" signals: no stop
//! and no other signal near them). By class, because near-side stops sit at bigger
//! intersections than the average lone signal, with longer reds.

use std::collections::HashMap;

use jiff::tz::TimeZone;

use crate::shape_edges::{EdgeSpan, ShapeEdges};
use crate::time_bin::{DayType, TimeBin};

/// The half-width of the profiles kept around stops and signals, in meters.
pub const WINDOW_M: f64 = 160.0;
/// The width of a profile bin, in meters.
pub const PROFILE_BIN_M: f64 = 10.0;
/// The bins of a profile, from `-WINDOW_M` to `WINDOW_M`.
pub const PROFILE_BINS: usize = 32;
/// The part of a stop's window its per-stop excess is measured over, relative to it, in meters
/// (a diagnostic: see [`ZoneSums`]).
pub const STOP_ZONE_M: (f64, f64) = (-40.0, 60.0);
/// Profile bins this far or farther from the center are the baseline.
pub const BASELINE_FROM_M: f64 = 100.0;
/// Where a signal's delay is, relative to it, in meters (mostly the queue before it).
pub const SIGNAL_ZONE_M: (f64, f64) = (-100.0, 20.0);
/// A signal this close after (before) a stop makes it near-side (far-side), in meters.
pub const SIGNAL_ADJACENT_M: f64 = 50.0;
/// No signal within this distance makes a stop mid-block, in meters.
pub const MID_BLOCK_CLEAR_M: f64 = 120.0;
/// A near-side floor's added time goes on the shape this far before the signal, in meters.
pub const FLOOR_SPREAD_M: f64 = 60.0;
/// Runs split where reports are farther apart than this, in seconds.
pub const MAX_GAP_S: i64 = 120;
/// A lone-signal bin with fewer passages than this borrows from its day type, then from all.
pub const MIN_CALIBRATION_PASSAGES: u32 = 500;
/// A near-side stop needs this many passages in a bin for its floor to be measured.
pub const MIN_STOP_PASSAGES: u32 = 10;

/// The road classes signals are calibrated by (Valhalla's, as `shape_edges.csv` names them).
pub const SIGNAL_CLASSES: [&str; 8] = [
    "Motorway",
    "Trunk",
    "Primary",
    "Secondary",
    "Tertiary",
    "Unclassified",
    "Residential",
    "ServiceOther",
];

/// The index of a road class in [`SIGNAL_CLASSES`]; an unknown class shares the last.
#[inline]
pub fn signal_class(road_class: &str) -> usize {
    SIGNAL_CLASSES
        .iter()
        .position(|&c| c == road_class)
        .unwrap_or(SIGNAL_CLASSES.len() - 1)
}

/// Where a stop is relative to traffic signals.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StopClass {
    /// No signal within [`MID_BLOCK_CLEAR_M`] either side.
    MidBlock,
    /// A signal within [`SIGNAL_ADJACENT_M`] before the stop only.
    FarSide,
    /// A signal within [`SIGNAL_ADJACENT_M`] after the stop only.
    NearSide,
    /// Signals within [`SIGNAL_ADJACENT_M`] on both sides.
    Both,
    /// Anything else (a signal at middling distance).
    Other,
}

impl StopClass {
    /// A short name for outputs.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MidBlock => "mid_block",
            Self::FarSide => "far_side",
            Self::NearSide => "near_side",
            Self::Both => "both",
            Self::Other => "other",
        }
    }

    /// Whether the near-side floor applies.
    #[inline]
    const fn has_signal_after(self) -> bool {
        matches!(self, Self::NearSide | Self::Both)
    }
}

/// A stop on a shape (shared by the shape's trips).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapeStop {
    pub along_m: f64,
    pub class: StopClass,
    /// How far after the stop the nearest signal is, in meters, if within
    /// [`SIGNAL_ADJACENT_M`].
    pub signal_after_m: Option<f64>,
    /// That signal's road class (an index into [`SIGNAL_CLASSES`]).
    pub signal_after_class: Option<usize>,
}

/// Weekday slots per-signal profiles are kept for: night (22:00 to 05:00), the morning peak
/// (07:00 to 09:00), and the evening peak (16:00 to 18:00).
pub const SIGNAL_SLOTS: [&str; 3] = ["night", "am_peak", "pm_peak"];

/// The slot of a bin, if it is in one.
#[inline]
fn signal_slot(bin: TimeBin) -> Option<usize> {
    if bin.day_type() != DayType::Weekday {
        return None;
    }
    match bin.hour() {
        0..5 | 22.. => Some(0),
        7..9 => Some(1),
        16..18 => Some(2),
        _ => None,
    }
}

/// What else is within [`WINDOW_M`] of a signal, along the shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SignalSetting {
    /// Neither a stop nor another signal.
    Lone,
    /// A stop, but no other signal: some unflagged stop time can mix into its profile.
    StopNearby,
    /// Another signal, but no stop: corridors and grids.
    SignalNearby,
    /// Both.
    Both,
}

impl SignalSetting {
    /// Every setting, in index order.
    pub const ALL: [Self; 4] = [Self::Lone, Self::StopNearby, Self::SignalNearby, Self::Both];

    /// A short name for outputs.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lone => "lone",
            Self::StopNearby => "stop_nearby",
            Self::SignalNearby => "signal_nearby",
            Self::Both => "both",
        }
    }

    /// Its index in [`SignalSetting::ALL`].
    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }
}

/// A signal on a shape, with its approach class and setting.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapeSignal {
    pub along_m: f64,
    /// The approaching edge's ID: the same on two shapes means the same signal and approach.
    pub edge_id: u64,
    /// The approaching edge's road class (an index into [`SIGNAL_CLASSES`]).
    pub class: usize,
    pub setting: SignalSetting,
}

/// A signal with no stop and no other signal within [`WINDOW_M`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LoneSignal {
    pub along_m: f64,
    /// The approaching edge's road class (an index into [`SIGNAL_CLASSES`]).
    pub class: usize,
}

/// A shape's edges, stops, and lone signals.
#[derive(Clone, Debug, Default)]
pub struct ShapeModel {
    pub edges: Vec<EdgeSpan>,
    pub stops: Vec<ShapeStop>,
    pub lone_signals: Vec<LoneSignal>,
    /// Every signal, lone or not.
    pub signals: Vec<ShapeSignal>,
}

/// The nearest value in sorted `values` at or before `x`, and after it.
fn neighbours(values: &[f64], x: f64) -> (Option<f64>, Option<f64>) {
    let i = values.partition_point(|&v| v <= x);
    (i.checked_sub(1).map(|j| values[j]), values.get(i).copied())
}

impl ShapeModel {
    /// Classifies a shape's stops (meters along it, in any order) by its signals.
    pub fn new(edges: ShapeEdges, mut stops_m: Vec<f64>) -> Self {
        stops_m.sort_by(f64::total_cmp);
        stops_m.dedup_by(|a, b| (*a - *b).abs() < 1.0);
        let signals = &edges.signals_m;
        let classes: Vec<usize> = edges
            .signal_classes
            .iter()
            .map(|c| signal_class(c))
            .collect();
        let stops = stops_m
            .iter()
            .map(|&a| {
                let (sig_before, sig_after) = neighbours(signals, a);
                let before = sig_before.map(|s| a - s);
                let after = sig_after.map(|s| s - a);
                let near = |d: Option<f64>| d.is_some_and(|d| d <= SIGNAL_ADJACENT_M);
                let clear = |d: Option<f64>| d.is_none_or(|d| d > MID_BLOCK_CLEAR_M);
                let class = match (near(before), near(after)) {
                    (true, true) => StopClass::Both,
                    (true, false) => StopClass::FarSide,
                    (false, true) => StopClass::NearSide,
                    (false, false) if clear(before) && clear(after) => StopClass::MidBlock,
                    (false, false) => StopClass::Other,
                };
                let adjacent_after = after.is_some_and(|d| d <= SIGNAL_ADJACENT_M);
                ShapeStop {
                    along_m: a,
                    class,
                    signal_after_m: after.filter(|_| adjacent_after),
                    // The signal after is the first at or past the stop, as `neighbours` finds it.
                    signal_after_class: adjacent_after
                        .then(|| classes.get(signals.partition_point(|&v| v <= a)).copied())
                        .flatten(),
                }
            })
            .collect();
        let all_signals: Vec<ShapeSignal> = signals
            .iter()
            .enumerate()
            .map(|(i, &s)| {
                let (stop_before, stop_after) = neighbours(&stops_m, s);
                let stop_clear = stop_before.is_none_or(|b| s - b >= WINDOW_M)
                    && stop_after.is_none_or(|n| n - s >= WINDOW_M);
                let signal_clear = i.checked_sub(1).is_none_or(|j| s - signals[j] >= WINDOW_M)
                    && signals.get(i + 1).is_none_or(|&n| n - s >= WINDOW_M);
                ShapeSignal {
                    along_m: s,
                    edge_id: edges.signal_edges.get(i).copied().unwrap_or(u64::MAX),
                    class: classes.get(i).copied().unwrap_or(SIGNAL_CLASSES.len() - 1),
                    setting: match (stop_clear, signal_clear) {
                        (true, true) => SignalSetting::Lone,
                        (false, true) => SignalSetting::StopNearby,
                        (true, false) => SignalSetting::SignalNearby,
                        (false, false) => SignalSetting::Both,
                    },
                }
            })
            .collect();
        let lone_signals = all_signals
            .iter()
            .filter(|s| s.setting == SignalSetting::Lone)
            .map(|s| LoneSignal {
                along_m: s.along_m,
                class: s.class,
            })
            .collect();
        Self {
            edges: edges.edges,
            stops,
            lone_signals,
            signals: all_signals,
        }
    }
}

/// A report on a run: a stretch of one trip instance with no rejected report and no gap
/// longer than [`MAX_GAP_S`], between the trip's first and last stops.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RunReport {
    pub timestamp: i64,
    pub along_m: f64,
    /// Dwell: `STOPPED_AT` as the feed sent it, until [`crate::dwell`] marks the run by the
    /// feed's convention.
    pub stopped: bool,
}

/// Seconds per profile bin, summed over passages.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Profile {
    pub passages: u32,
    /// Unflagged seconds in each bin.
    pub unflagged_s: [f64; PROFILE_BINS],
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            passages: 0,
            unflagged_s: [0.0; PROFILE_BINS],
        }
    }
}

impl Profile {
    /// Adds another profile's passages and seconds to this one.
    pub fn add(&mut self, other: &Self) {
        self.passages += other.passages;
        for (a, b) in self.unflagged_s.iter_mut().zip(&other.unflagged_s) {
            *a += b;
        }
    }

    /// Mean seconds per bin per passage.
    fn density(&self) -> Option<[f64; PROFILE_BINS]> {
        (self.passages > 0).then(|| self.unflagged_s.map(|s| s / f64::from(self.passages)))
    }
}

/// The center of profile bin `b`, in meters from the profile's center.
#[inline]
fn bin_center_m(b: usize) -> f64 {
    #[expect(clippy::cast_precision_loss, reason = "a bin index below 32")]
    let b = b as f64;
    -WINDOW_M + (b + 0.5) * PROFILE_BIN_M
}

/// The profile bin of an offset in meters, if inside the window.
#[inline]
fn bin_of(offset_m: f64) -> Option<usize> {
    if !(-WINDOW_M..WINDOW_M).contains(&offset_m) {
        return None;
    }
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "inside the window, so 0 to 31"
    )]
    let b = ((offset_m + WINDOW_M) / PROFILE_BIN_M) as usize;
    Some(b.min(PROFILE_BINS - 1))
}

/// The mean of a density's baseline bins (at least [`BASELINE_FROM_M`] from the center),
/// on one side or both.
fn baseline(density: &[f64; PROFILE_BINS], side: Option<bool>) -> f64 {
    let (mut sum, mut n) = (0.0, 0.0);
    for (b, &d) in density.iter().enumerate() {
        let c = bin_center_m(b);
        let upstream = c <= -BASELINE_FROM_M;
        let downstream = c >= BASELINE_FROM_M;
        let take = match side {
            None => upstream || downstream,
            Some(true) => upstream,
            Some(false) => downstream,
        };
        if take {
            sum += d;
            n += 1.0;
        }
    }
    if n > 0.0 { sum / n } else { 0.0 }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct EdgeCell {
    passages: u32,
    unflagged_s: f64,
    flagged_s: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct StopCell {
    passages: u32,
    /// Passages with a `STOPPED_AT` report at this stop.
    stopped: u32,
}

/// Unflagged seconds in a stop's zone ([`STOP_ZONE_M`]) and baseline bins, summed over
/// passages: a diagnostic for whether the time near a stop comes from stopping (compare it
/// across stops against how often buses stop there).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ZoneSums {
    pub passages: u32,
    pub zone_s: f64,
    pub baseline_s: f64,
}

impl ZoneSums {
    fn add_profile(&mut self, profile: &Profile) {
        self.passages += profile.passages;
        for (b, &s) in profile.unflagged_s.iter().enumerate() {
            let c = bin_center_m(b);
            if (STOP_ZONE_M.0..STOP_ZONE_M.1).contains(&c) {
                self.zone_s += s;
            } else if c.abs() >= BASELINE_FROM_M {
                self.baseline_s += s;
            }
        }
    }

    /// Mean seconds per passage in the zone beyond what the baseline's pace would take.
    pub fn excess_s(&self) -> Option<f64> {
        if self.passages == 0 {
            return None;
        }
        let n = f64::from(self.passages);
        let zone_m = STOP_ZONE_M.1 - STOP_ZONE_M.0;
        let baseline_m = 2.0 * (WINDOW_M - BASELINE_FROM_M);
        Some(self.zone_s / n - self.baseline_s / n * zone_m / baseline_m)
    }
}

#[derive(Clone, Debug, Default)]
struct ShapeAcc {
    /// `edges.len() * TimeBin::COUNT`, edge-major.
    edges: Vec<EdgeCell>,
    /// `stops.len() * TimeBin::COUNT`, stop-major.
    stops: Vec<StopCell>,
    /// Per-bin profiles of stops with a signal after them, for the floor.
    signal_after: HashMap<usize, Vec<Profile>>,
    /// Per stop: zone sums over passages without and with a `STOPPED_AT` report there.
    split: Vec<[ZoneSums; 2]>,
    /// Per signal (as in `ShapeModel::signals`) and slot ([`SIGNAL_SLOTS`]).
    signal_slots: Vec<[Profile; SIGNAL_SLOTS.len()]>,
}

/// Sums over runs, for [`Accumulator::finish`].
#[derive(Clone, Debug)]
pub struct Accumulator {
    shapes: Vec<ShapeModel>,
    acc: Vec<ShapeAcc>,
    /// Per setting, road class, and bin (in that order of significance), around signals.
    signal_profiles: Vec<Profile>,
    tz: TimeZone,
    /// Runs and their reports seen, and passages with no time bin (out-of-range time).
    pub runs: u64,
    pub reports: u64,
    pub unbinned: u64,
}

/// What every use of a run starts from: each report's weight, the run's reach, and the
/// distance range it covers.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RunFrame {
    /// The time each report stands for: half the time to each neighbour.
    pub(crate) weights: Vec<f64>,
    /// The running maximum of the reports' distances (reports may step back a little).
    pub(crate) reach: Vec<f64>,
    /// The first report's distance, and the last's (capped at the reach).
    pub(crate) lo: f64,
    pub(crate) hi: f64,
}

impl RunFrame {
    /// The frame of a run, or `None` if it goes nowhere (its last report isn't past its
    /// first) or is empty.
    pub(crate) fn new(run: &[RunReport]) -> Option<Self> {
        let (first, last) = (run.first()?, run.last()?);
        #[expect(clippy::cast_precision_loss, reason = "seconds within a run")]
        let weights: Vec<f64> = (0..run.len())
            .map(|i| {
                let before = i
                    .checked_sub(1)
                    .map_or(0, |j| run[i].timestamp - run[j].timestamp);
                let after = run.get(i + 1).map_or(0, |n| n.timestamp - run[i].timestamp);
                (before + after) as f64 / 2.0
            })
            .collect();
        let mut reach = Vec::with_capacity(run.len());
        let mut far = f64::NEG_INFINITY;
        for r in run {
            far = far.max(r.along_m);
            reach.push(far);
        }
        let lo = first.along_m;
        let hi = last.along_m.min(far);
        (hi > lo).then_some(Self {
            weights,
            reach,
            lo,
            hi,
        })
    }

    /// The time at a distance along the run, interpolated between reports.
    #[inline]
    pub(crate) fn time_at(&self, run: &[RunReport], along_m: f64) -> i64 {
        time_at(run, &self.reach, along_m)
    }
}

/// The sampled time a run spends on one edge it covers whole.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct EdgeSample {
    /// Summed weights of the reports on it that aren't `STOPPED_AT`, and of those that are.
    pub(crate) unflagged_s: f64,
    pub(crate) flagged_s: f64,
    /// How many reports are on it.
    pub(crate) reports: u32,
}

/// The edges a run covers whole, as the index of the first, and each one's sampled time.
///
/// An edge is covered whole when it starts after the run's first report and ends before its
/// last; a report is on the edge whose `[start_m, end_m)` holds it (the later one, where two
/// overlap).
pub(crate) fn covered_edges(
    edges: &[EdgeSpan],
    run: &[RunReport],
    frame: &RunFrame,
) -> (usize, Vec<EdgeSample>) {
    let first = edges.partition_point(|e| e.start_m <= frame.lo);
    let last = edges.partition_point(|e| e.end_m < frame.hi);
    if first >= last {
        return (first, Vec::new());
    }
    let mut sums = vec![EdgeSample::default(); last - first];
    for (r, &w) in run.iter().zip(&frame.weights) {
        let j = edges.partition_point(|e| e.start_m <= r.along_m);
        let Some(j) = j.checked_sub(1) else { continue };
        if j < first || j >= last || r.along_m >= edges[j].end_m {
            continue;
        }
        let cell = &mut sums[j - first];
        cell.reports += 1;
        if r.stopped {
            cell.flagged_s += w;
        } else {
            cell.unflagged_s += w;
        }
    }
    (first, sums)
}

/// The time at a distance along a run, interpolated between reports.
/// `reach` is the running maximum of the reports' distances (reports may step back a little).
fn time_at(run: &[RunReport], reach: &[f64], along_m: f64) -> i64 {
    let k = reach.partition_point(|&r| r < along_m);
    match (k.checked_sub(1), run.get(k)) {
        (Some(j), Some(b)) => {
            let a = run[j];
            let span = b.along_m - reach[j];
            if span > 0.0 {
                #[expect(
                    clippy::cast_possible_truncation,
                    clippy::cast_precision_loss,
                    reason = "seconds within a run"
                )]
                let dt = ((b.timestamp - a.timestamp) as f64 * (along_m - reach[j]) / span).round()
                    as i64;
                a.timestamp + dt.clamp(0, b.timestamp - a.timestamp)
            } else {
                b.timestamp
            }
        }
        (None, Some(b)) => b.timestamp,
        (_, None) => run.last().map_or(0, |r| r.timestamp),
    }
}

impl Accumulator {
    /// An accumulator for these shapes (indexed as given), binning time in `tz`.
    pub fn new(shapes: Vec<ShapeModel>, tz: TimeZone) -> Self {
        let acc = shapes
            .iter()
            .map(|s| ShapeAcc {
                edges: vec![EdgeCell::default(); s.edges.len() * TimeBin::COUNT],
                stops: vec![StopCell::default(); s.stops.len() * TimeBin::COUNT],
                signal_after: s
                    .stops
                    .iter()
                    .enumerate()
                    .filter(|(_, st)| st.class.has_signal_after())
                    .map(|(i, _)| (i, vec![Profile::default(); TimeBin::COUNT]))
                    .collect(),
                split: vec![[ZoneSums::default(); 2]; s.stops.len()],
                signal_slots: vec![[Profile::default(); SIGNAL_SLOTS.len()]; s.signals.len()],
            })
            .collect();
        Self {
            shapes,
            acc,
            signal_profiles: vec![
                Profile::default();
                SignalSetting::ALL.len() * SIGNAL_CLASSES.len() * TimeBin::COUNT
            ],
            tz,
            runs: 0,
            reports: 0,
            unbinned: 0,
        }
    }

    /// The shapes, as given.
    #[inline]
    pub fn shapes(&self) -> &[ShapeModel] {
        &self.shapes
    }

    /// Adds one run of a trip on shape `shape` (its index), reports in time order.
    /// Runs with fewer than three reports add nothing: their only reports are their ends.
    ///
    /// # Panics
    ///
    /// If `shape` is out of range.
    #[expect(
        clippy::too_many_lines,
        reason = "one pass over a run: edges, stops, signals"
    )]
    pub fn add_run(&mut self, shape: usize, run: &[RunReport]) {
        if run.len() < 3 {
            return;
        }
        self.runs += 1;
        self.reports += run.len() as u64;
        let model = &self.shapes[shape];
        let acc = &mut self.acc[shape];

        let Some(frame) = RunFrame::new(run) else {
            return;
        };
        let RunFrame {
            ref weights,
            ref reach,
            lo,
            hi,
        } = frame;
        // Reports by distance, for windows.
        let mut by_along: Vec<usize> = (0..run.len()).collect();
        by_along.sort_by(|&a, &b| run[a].along_m.total_cmp(&run[b].along_m));
        let in_window = |center: f64| {
            let start = by_along.partition_point(|&i| run[i].along_m < center - WINDOW_M);
            let end = by_along.partition_point(|&i| run[i].along_m < center + WINDOW_M);
            by_along[start..end].iter().copied()
        };
        let tz = &self.tz;
        let mut unbinned = 0;
        let mut bin_at = |along: f64| {
            let b = TimeBin::of(time_at(run, reach, along), tz);
            unbinned += u64::from(b.is_none());
            b
        };

        // Edges the run covers whole.
        let edges = &model.edges;
        let (first, sums) = covered_edges(edges, run, &frame);
        for (k, sample) in sums.into_iter().enumerate() {
            let e = &edges[first + k];
            let Some(bin) = bin_at(f64::midpoint(e.start_m, e.end_m)) else {
                continue;
            };
            let cell = &mut acc.edges[(first + k) * TimeBin::COUNT + bin.index()];
            cell.passages += 1;
            cell.unflagged_s += sample.unflagged_s;
            cell.flagged_s += sample.flagged_s;
        }

        // Stops the run passes with its whole window.
        let stops = &model.stops;
        let stop_along: Vec<f64> = stops.iter().map(|s| s.along_m).collect();
        let nearest_stop = |a: f64| {
            let (before, after) = neighbours(&stop_along, a);
            match (before, after) {
                (Some(b), Some(n)) if n - a < a - b => stop_along.partition_point(|&s| s <= a),
                (Some(_), _) => stop_along.partition_point(|&s| s <= a) - 1,
                (None, Some(_)) => 0,
                (None, None) => usize::MAX,
            }
        };
        let mut stopped_at = vec![false; stops.len()];
        for r in run.iter().filter(|r| r.stopped) {
            if let Some(flag) = stopped_at.get_mut(nearest_stop(r.along_m)) {
                *flag = true;
            }
        }
        for (i, stop) in stops.iter().enumerate() {
            let a = stop.along_m;
            if a - WINDOW_M <= lo || a + WINDOW_M >= hi {
                continue;
            }
            let Some(bin) = bin_at(a) else { continue };
            let cell = &mut acc.stops[i * TimeBin::COUNT + bin.index()];
            cell.passages += 1;
            cell.stopped += u32::from(stopped_at[i]);
            let mut profile = Profile {
                passages: 1,
                ..Profile::default()
            };
            for k in in_window(a) {
                if !run[k].stopped
                    && let Some(b) = bin_of(run[k].along_m - a)
                {
                    profile.unflagged_s[b] += weights[k];
                }
            }
            acc.split[i][usize::from(stopped_at[i])].add_profile(&profile);
            if let Some(per_bin) = acc.signal_after.get_mut(&i) {
                per_bin[bin.index()].add(&profile);
            }
        }
        for (
            j,
            &ShapeSignal {
                along_m: s,
                class,
                setting,
                ..
            },
        ) in model.signals.iter().enumerate()
        {
            if s - WINDOW_M <= lo || s + WINDOW_M >= hi {
                continue;
            }
            let Some(bin) = bin_at(s) else { continue };
            let mut profile = Profile {
                passages: 1,
                ..Profile::default()
            };
            for k in in_window(s) {
                if !run[k].stopped
                    && let Some(b) = bin_of(run[k].along_m - s)
                {
                    profile.unflagged_s[b] += weights[k];
                }
            }
            self.signal_profiles[signal_index(setting, class, bin)].add(&profile);
            if let Some(slot) = signal_slot(bin) {
                acc.signal_slots[j][slot].add(&profile);
            }
        }
        self.unbinned += unbinned;
    }

    /// Calibrates the lone-signal delay and applies the near-side floor.
    pub fn finish(&self) -> TravelTimes {
        let (calibration, by_class) = self.calibrate();
        let mut edges = Vec::new();
        let mut stops = Vec::new();
        for (si, (model, acc)) in self.shapes.iter().zip(&self.acc).enumerate() {
            let mut floor = vec![0.0_f64; model.edges.len() * TimeBin::COUNT];
            for (i, stop) in model.stops.iter().enumerate() {
                let cells = &acc.stops[i * TimeBin::COUNT..(i + 1) * TimeBin::COUNT];
                let total = cells.iter().fold(StopCell::default(), |t, c| StopCell {
                    passages: t.passages + c.passages,
                    stopped: t.stopped + c.stopped,
                });
                stops.push(StopSummary {
                    shape: si,
                    stop: *stop,
                    passages: total.passages,
                    stopped_share: share(total),
                    without_stopping: acc.split[i][0],
                    stopping: acc.split[i][1],
                });
                let (Some(gap), Some(per_bin)) = (stop.signal_after_m, acc.signal_after.get(&i))
                else {
                    continue;
                };
                for bin in TimeBin::all() {
                    let delay = stop
                        .signal_after_class
                        .and_then(|c| by_class[c][bin.index()].as_ref())
                        .unwrap_or(&calibration[bin.index()])
                        .signal_delay_s;
                    let deficit = floor_deficit(&per_bin[bin.index()], gap, delay);
                    if deficit > 0.0 {
                        let signal = stop.along_m + gap;
                        spread(
                            &model.edges,
                            signal - FLOOR_SPREAD_M,
                            signal,
                            deficit,
                            |e, s| floor[e * TimeBin::COUNT + bin.index()] += s,
                        );
                    }
                }
            }
            for (ei, edge) in model.edges.iter().enumerate() {
                for bin in TimeBin::all() {
                    let k = ei * TimeBin::COUNT + bin.index();
                    let cell = acc.edges[k];
                    if cell.passages == 0 {
                        continue;
                    }
                    let n = f64::from(cell.passages);
                    let unflagged = cell.unflagged_s / n;
                    edges.push(EdgeTime {
                        shape: si,
                        edge: ei,
                        length_m: edge.end_m - edge.start_m,
                        bin,
                        passages: cell.passages,
                        raw_s: (cell.unflagged_s + cell.flagged_s) / n,
                        unflagged_s: unflagged,
                        floor_s: floor[k],
                        corrected_s: unflagged + floor[k],
                    });
                }
            }
        }
        let signal_profiles = SignalSetting::ALL
            .iter()
            .flat_map(|&setting| {
                (0..SIGNAL_CLASSES.len())
                    .flat_map(move |class| TimeBin::all().map(move |bin| (setting, class, bin)))
            })
            .filter_map(|(setting, class, bin)| {
                let profile = self.signal_profiles[signal_index(setting, class, bin)];
                (profile.passages > 0).then_some(SignalProfile {
                    setting,
                    road_class: SIGNAL_CLASSES[class],
                    bin,
                    profile,
                })
            })
            .collect();
        let signal_passes = self.signal_passes();
        TravelTimes {
            calibration,
            signal_profiles,
            signal_passes,
            class_calibration: by_class
                .into_iter()
                .flat_map(|bins| bins.into_iter().flatten())
                .collect(),
            edges,
            stops,
        }
    }

    /// Each shape's per-signal profiles, by weekday slot.
    fn signal_passes(&self) -> Vec<SignalPass> {
        self.shapes
            .iter()
            .zip(&self.acc)
            .enumerate()
            .flat_map(|(si, (model, acc))| {
                model
                    .signals
                    .iter()
                    .zip(&acc.signal_slots)
                    .flat_map(move |(signal, slots)| {
                        slots
                            .iter()
                            .enumerate()
                            .filter(|(_, p)| p.passages > 0)
                            .map(move |(slot, profile)| SignalPass {
                                shape: si,
                                signal: *signal,
                                slot: SIGNAL_SLOTS[slot],
                                profile: *profile,
                            })
                    })
            })
            .collect()
    }

    /// The lone-signal delay per bin over all classes, and per class and bin.
    ///
    /// A thin bin borrows from its day type, then from all bins. A class's bin borrows the
    /// same way within the class, and is `None` (use the all-class value) if even the whole
    /// class is thin.
    fn calibrate(&self) -> (Vec<Calibration>, Vec<Vec<Option<Calibration>>>) {
        let all: Vec<Profile> = TimeBin::all()
            .map(|bin| {
                let mut p = Profile::default();
                for c in 0..SIGNAL_CLASSES.len() {
                    p.add(&self.signal_profiles[signal_index(SignalSetting::Lone, c, bin)]);
                }
                p
            })
            .collect();
        let overall: Vec<Calibration> = TimeBin::all()
            .map(|bin| calibrate_bin(&all, bin, None).unwrap_or_else(|| empty_calibration(bin)))
            .collect();
        let by_class = (0..SIGNAL_CLASSES.len())
            .map(|c| {
                let start =
                    (SignalSetting::Lone.index() * SIGNAL_CLASSES.len() + c) * TimeBin::COUNT;
                let profiles = &self.signal_profiles[start..start + TimeBin::COUNT];
                TimeBin::all()
                    .map(|bin| calibrate_bin(profiles, bin, Some(c)))
                    .collect()
            })
            .collect();
        (overall, by_class)
    }
}

/// A bin's calibration from per-bin lone-signal profiles, pooling a thin bin over its day type
/// and then over all bins. `None` if even all bins together are thin, when it is for a class
/// (`class` given); over all classes it settles for what there is.
fn calibrate_bin(profiles: &[Profile], bin: TimeBin, class: Option<usize>) -> Option<Calibration> {
    let levels: [(Pooling, &dyn Fn(TimeBin) -> bool); 3] = [
        (Pooling::Bin, &|b: TimeBin| b == bin),
        (Pooling::DayType, &|b: TimeBin| {
            b.day_type() == bin.day_type()
        }),
        (Pooling::All, &|_| true),
    ];
    let mut chosen = (Pooling::All, Profile::default());
    for (level, filter) in levels {
        let mut pooled = Profile::default();
        for b in TimeBin::all().filter(|&b| filter(b)) {
            pooled.add(&profiles[b.index()]);
        }
        chosen = (level, pooled);
        if chosen.1.passages >= MIN_CALIBRATION_PASSAGES {
            break;
        }
    }
    let (pooling, signals) = chosen;
    if class.is_some() && signals.passages < MIN_CALIBRATION_PASSAGES {
        return None;
    }
    let density = signals.density().unwrap_or([0.0; PROFILE_BINS]);
    let base = baseline(&density, None);
    Some(Calibration {
        bin,
        road_class: class.map(|c| SIGNAL_CLASSES[c]),
        pooling,
        passages: signals.passages,
        density,
        baseline_s: base,
        signal_delay_s: signal_excess(&density, base, 0.0).max(0.0),
    })
}

/// A calibration with no passages at all: no delay.
fn empty_calibration(bin: TimeBin) -> Calibration {
    Calibration {
        bin,
        road_class: None,
        pooling: Pooling::All,
        passages: 0,
        density: [0.0; PROFILE_BINS],
        baseline_s: 0.0,
        signal_delay_s: 0.0,
    }
}

/// A signal profile's delay: seconds per passage above the outer-bin baseline in the signal
/// zone, at least 0, or `None` with no passages.
pub fn signal_delay_s(profile: &Profile) -> Option<f64> {
    let density = profile.density()?;
    Some(signal_excess(&density, baseline(&density, None), 0.0).max(0.0))
}

/// The index of a setting, class, and bin in the signal profiles.
#[inline]
fn signal_index(setting: SignalSetting, class: usize, bin: TimeBin) -> usize {
    (setting.index() * SIGNAL_CLASSES.len() + class) * TimeBin::COUNT + bin.index()
}

/// Seconds above `base` in a density's signal zone, for a signal `signal_m` after its center.
fn signal_excess(density: &[f64; PROFILE_BINS], base: f64, signal_m: f64) -> f64 {
    density
        .iter()
        .enumerate()
        .filter(|&(b, _)| {
            (SIGNAL_ZONE_M.0..SIGNAL_ZONE_M.1).contains(&(bin_center_m(b) - signal_m))
        })
        .map(|(_, &d)| d - base)
        .sum()
}

/// How much signal delay a near-side stop's profile (one bin) is missing against the
/// lone-signal delay: the floor to add back, per passage, or 0 (or less) if none is missing.
fn floor_deficit(profile: &Profile, signal_after_m: f64, signal_delay_s: f64) -> f64 {
    if profile.passages < MIN_STOP_PASSAGES {
        return 0.0;
    }
    let Some(density) = profile.density() else {
        return 0.0;
    };
    // The slower side is likelier to hold the queue, so the faster one is the baseline.
    let base = baseline(&density, Some(true)).min(baseline(&density, Some(false)));
    signal_delay_s - signal_excess(&density, base, signal_after_m)
}

/// The stopped share of a stop's passages, if it has any.
fn share(cell: StopCell) -> Option<f64> {
    (cell.passages > 0).then(|| f64::from(cell.stopped) / f64::from(cell.passages))
}

/// Spreads `seconds` over the edges under `[start, end)` meters, by overlap.
fn spread(edges: &[EdgeSpan], start: f64, end: f64, seconds: f64, mut add: impl FnMut(usize, f64)) {
    let width = end - start;
    if width <= 0.0 {
        return;
    }
    let first = edges.partition_point(|e| e.end_m <= start);
    for (i, e) in edges.iter().enumerate().skip(first) {
        if e.start_m >= end {
            break;
        }
        let overlap = e.end_m.min(end) - e.start_m.max(start);
        if overlap > 0.0 {
            add(i, seconds * overlap / width);
        }
    }
}

/// How much a calibration bin had to borrow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pooling {
    /// Its own bin had enough passages.
    Bin,
    /// Pooled over its day type.
    DayType,
    /// Pooled over every bin.
    All,
}

impl Pooling {
    /// A short name for outputs.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bin => "bin",
            Self::DayType => "day_type",
            Self::All => "all",
        }
    }
}

/// A time bin's lone-signal calibration.
#[derive(Clone, Debug, PartialEq)]
pub struct Calibration {
    pub bin: TimeBin,
    /// The approaching road class it is for, or `None` for all classes together.
    pub road_class: Option<&'static str>,
    pub pooling: Pooling,
    /// Lone-signal passages it used.
    pub passages: u32,
    /// Unflagged seconds per profile bin per passage around lone signals, and its baseline.
    pub density: [f64; PROFILE_BINS],
    pub baseline_s: f64,
    /// Seconds per passage a signal with no stop near it costs over its baseline.
    pub signal_delay_s: f64,
}

/// Unflagged seconds around signals of one setting and approach class, in one bin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SignalProfile {
    pub setting: SignalSetting,
    pub road_class: &'static str,
    pub bin: TimeBin,
    pub profile: Profile,
}

/// One shape's profile at one signal, in one weekday slot ([`SIGNAL_SLOTS`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SignalPass {
    pub shape: usize,
    pub signal: ShapeSignal,
    pub slot: &'static str,
    pub profile: Profile,
}

/// A stop's figures.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StopSummary {
    pub shape: usize,
    pub stop: ShapeStop,
    pub passages: u32,
    pub stopped_share: Option<f64>,
    /// Zone sums over passages without and with a `STOPPED_AT` report at the stop.
    pub without_stopping: ZoneSums,
    pub stopping: ZoneSums,
}

/// An edge's travel time on one shape in one time bin, per passage.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EdgeTime {
    /// Indices into the shapes and their edges.
    pub shape: usize,
    pub edge: usize,
    /// The length of the shape's part of the edge, in meters.
    pub length_m: f64,
    pub bin: TimeBin,
    pub passages: u32,
    /// All time, dwell included.
    pub raw_s: f64,
    /// Without `STOPPED_AT` time.
    pub unflagged_s: f64,
    /// Near-side signal delay added back.
    pub floor_s: f64,
    /// `unflagged_s + floor_s`. Never negative; a mean over few passages is noisy (a short
    /// edge often holds no report on a run), so combine passages before turning it into a
    /// speed.
    pub corrected_s: f64,
}

/// The result: calibration, per-edge times, and per-stop figures.
#[derive(Clone, Debug, PartialEq)]
pub struct TravelTimes {
    /// Per bin, over all road classes.
    pub calibration: Vec<Calibration>,
    /// Per road class and bin, where the class has enough passages.
    pub class_calibration: Vec<Calibration>,
    /// The raw profiles around every kind of signal, by setting, class, and bin.
    pub signal_profiles: Vec<SignalProfile>,
    /// Each shape's profile at each of its signals, by weekday slot.
    pub signal_passes: Vec<SignalPass>,
    pub edges: Vec<EdgeTime>,
    pub stops: Vec<StopSummary>,
}

#[cfg(test)]
mod tests;
