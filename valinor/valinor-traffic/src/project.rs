//! Places a trip's stops and its vehicle's reports along the trip's shape,
//! turning each trip instance into a distance-time curve.
//!
//! Stops are placed by `shape_dist_traveled` when the feed has it (exact, even on loops),
//! checked against the stop's position, and otherwise by projecting the stop's position forward
//! from the previous stop.
//!
//! A report is projected only onto the part of the shape its `current_stop_sequence` allows:
//! a report naming stop `j` lies between stops `j - 1` and `j` (with slack), whether it is in
//! transit to `j`, incoming at it, or stopped at it.
//!
//! Which stop a `STOPPED_AT` report is at depends on the feed ([`StoppedAtStop`], from its
//! [profile](crate::feed_profile)). The spec says the named one, and Metro Transit
//! (Minneapolis) follows it (a median of 16 m from it, against 296 m from the one before). King
//! County Metro's sequence names the *next* stop even when stopped: a stopped bus there is at
//! stop `j - 1` (a median of 13 m from it, against hundreds of meters from the named one).

use std::collections::HashMap;
use std::hash::BuildHasher;

use crate::feed_profile::StoppedAtStop;
use crate::gtfs::{Shape, Trip};
use crate::polyline::{Polyline, Projection, distance_m};
use crate::vehicle_positions::Report;

/// Tolerances for placing stops and reports.
#[derive(Clone, Copy, Debug)]
pub struct ProjectSettings {
    /// How far past the stops either side a report may project, in meters
    /// (stop positions and GPS both wander by tens of meters).
    pub window_slack_m: f64,
    /// The farthest a report may be from its shape, in meters; farther is a detour or noise.
    pub max_offset_m: f64,
    /// How far a report may fall behind the farthest one before it, in meters,
    /// before it is rejected as going backwards.
    pub max_backtrack_m: f64,
    /// The farthest a stop placed by `shape_dist_traveled` may be from its own position
    /// before it is projected instead, in meters.
    pub max_stop_offset_m: f64,
}

impl Default for ProjectSettings {
    fn default() -> Self {
        Self {
            window_slack_m: 75.0,
            max_offset_m: 50.0,
            max_backtrack_m: 30.0,
            max_stop_offset_m: 50.0,
        }
    }
}

/// How a stop was placed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopPlacement {
    /// By `shape_dist_traveled`, within [`ProjectSettings::max_stop_offset_m`] of the stop.
    DistTraveled,
    /// By projecting the stop's position forward from the previous stop.
    Projected,
    /// Neither was possible: no `shape_dist_traveled` and no stop position.
    Unplaced,
}

impl StopPlacement {
    /// A short name for outputs.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DistTraveled => "dist_traveled",
            Self::Projected => "projected",
            Self::Unplaced => "unplaced",
        }
    }
}

/// A trip's stop, placed along its shape.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacedStop {
    /// Meters along the shape, or `None` if [`StopPlacement::Unplaced`].
    pub along_m: Option<f64>,
    /// Meters from the stop's position to its place on the shape, if it has a position.
    pub offset_m: Option<f64>,
    pub placement: StopPlacement,
}

/// Why a report wasn't placed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Reject {
    /// The trip isn't a bus trip in the static feed (or the feed version doesn't have it).
    UnknownTrip,
    /// The report has no `current_stop_sequence`, or one the trip doesn't have.
    UnknownStop,
    /// Farther from the shape than [`ProjectSettings::max_offset_m`] inside its window.
    OffShape,
    /// Behind an earlier report by more than [`ProjectSettings::max_backtrack_m`].
    Backwards,
}

impl Reject {
    /// A short name for outputs.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnknownTrip => "unknown_trip",
            Self::UnknownStop => "unknown_stop",
            Self::OffShape => "off_shape",
            Self::Backwards => "backwards",
        }
    }
}

/// A report placed along its trip's shape (or why it couldn't be).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacedReport {
    pub report: Report,
    /// The index (into the trip's stops) of the next stop: the one the report names.
    pub next_stop: Option<usize>,
    /// The index of the stop the vehicle is stopped at (`STOPPED_AT`, the named stop or the
    /// one before it as the feed's [`StoppedAtStop`] says). `None` when not stopped, or when
    /// stopped before the first stop.
    pub at_stop: Option<usize>,
    /// Meters along the shape and from it, when placed.
    pub along_m: Option<f64>,
    pub offset_m: Option<f64>,
    /// Whether the position is exactly the previous report's (AVL often repeats a fix).
    pub repeated_fix: bool,
    pub reject: Option<Reject>,
    /// For an off-shape report, its projection onto the whole line, ignoring the window:
    /// a small offset here means the stop label was out of step with the vehicle,
    /// a large one that the vehicle really was off the shape (a detour, deadhead, or bad fix).
    pub unwindowed: Option<Projection>,
}

/// Linear interpolation through (x, y) ties sorted by x, clamped to the ends.
fn interpolate_clamped(ties: &[(f64, f64)], x: f64) -> Option<f64> {
    let (&first, &last) = (ties.first()?, ties.last()?);
    if x <= first.0 {
        return Some(first.1);
    }
    if x >= last.0 {
        return Some(last.1);
    }
    let i = ties.partition_point(|t| t.0 <= x);
    let (a, b) = (ties[i - 1], ties[i]);
    Some(if b.0 > a.0 {
        a.1 + (b.1 - a.1) * (x - a.0) / (b.0 - a.0)
    } else {
        a.1
    })
}

/// The ties from a shape's `shape_dist_traveled` to meters along its line, kept increasing
/// in both (so a feed's occasional non-monotone value can't fold the mapping).
fn dist_traveled_ties(shape: &Shape, line: &Polyline) -> Option<Vec<(f64, f64)>> {
    let dist = shape.dist_traveled.as_ref()?;
    let mut ties: Vec<(f64, f64)> = Vec::with_capacity(dist.len());
    for (&d, &a) in dist.iter().zip(line.source_along()) {
        if ties.last().is_none_or(|l| d > l.0 && a >= l.1) {
            ties.push((d, a));
        }
    }
    (ties.len() >= 2).then_some(ties)
}

/// Places a trip's stops along its shape's line (from
/// [`MatchSettings::polyline`](crate::shape_match::MatchSettings::polyline)).
/// Placements never decrease along the trip.
pub fn place_stops<S: BuildHasher>(
    trip: &Trip,
    shape: &Shape,
    line: &Polyline,
    stop_positions: &HashMap<String, (f64, f64), S>,
    settings: &ProjectSettings,
) -> Vec<PlacedStop> {
    let ties = dist_traveled_ties(shape, line);
    let mut placed = Vec::with_capacity(trip.stops.len());
    let mut prev = 0.0_f64;
    for stop in &trip.stops {
        let position = stop_positions.get(&stop.stop_id).copied();
        let by_dist = ties
            .as_deref()
            .zip(stop.dist_traveled)
            .and_then(|(t, d)| interpolate_clamped(t, d))
            .map(|a| a.max(prev));
        let offset_at = |a: f64| position.and_then(|p| line.point_at(a).map(|q| distance_m(p, q)));
        let stop_placed = match (by_dist, position) {
            (Some(a), _) if offset_at(a).is_none_or(|o| o <= settings.max_stop_offset_m) => {
                PlacedStop {
                    along_m: Some(a),
                    offset_m: offset_at(a),
                    placement: StopPlacement::DistTraveled,
                }
            }
            (_, Some(p)) => match line.project(p, prev, line.length_m(), prev) {
                Some(proj) => PlacedStop {
                    along_m: Some(proj.along_m),
                    offset_m: Some(proj.offset_m),
                    placement: StopPlacement::Projected,
                },
                None => PlacedStop {
                    along_m: None,
                    offset_m: None,
                    placement: StopPlacement::Unplaced,
                },
            },
            (Some(a), None) => PlacedStop {
                along_m: Some(a),
                offset_m: None,
                placement: StopPlacement::DistTraveled,
            },
            (None, None) => PlacedStop {
                along_m: None,
                offset_m: None,
                placement: StopPlacement::Unplaced,
            },
        };
        if let Some(a) = stop_placed.along_m {
            prev = prev.max(a);
        }
        placed.push(stop_placed);
    }
    placed
}

/// The window, in meters along the line, for a report naming stop `next`:
/// from the last placed stop before it to the first placed one from it on.
fn window(stops: &[PlacedStop], next: usize, line: &Polyline, slack: f64) -> (f64, f64) {
    let lo = stops[..next]
        .iter()
        .rev()
        .find_map(|s| s.along_m)
        .unwrap_or(0.0);
    let hi = stops[next..]
        .iter()
        .find_map(|s| s.along_m)
        .unwrap_or_else(|| line.length_m());
    (lo - slack, hi + slack)
}

/// Places one trip instance's reports (sorted by time) along its shape's line,
/// given the trip's placed stops and which stop the feed's `STOPPED_AT` reports are at.
pub fn place_reports(
    trip: &Trip,
    line: &Polyline,
    stops: &[PlacedStop],
    reports: &[Report],
    settings: &ProjectSettings,
    stopped_at_stop: StoppedAtStop,
) -> Vec<PlacedReport> {
    let mut out = Vec::with_capacity(reports.len());
    let mut farthest: Option<f64> = None;
    let mut prev_fix: Option<(f64, f64)> = None;
    for &report in reports {
        let repeated_fix = prev_fix == Some(report.lnglat);
        prev_fix = Some(report.lnglat);
        let mut placed = PlacedReport {
            report,
            next_stop: None,
            at_stop: None,
            along_m: None,
            offset_m: None,
            repeated_fix,
            reject: None,
            unwindowed: None,
        };
        let Some(next) = report.stop_sequence.and_then(|s| trip.stop_index(s)) else {
            placed.reject = Some(Reject::UnknownStop);
            out.push(placed);
            continue;
        };
        placed.next_stop = Some(next);
        if report.stopped {
            placed.at_stop = match stopped_at_stop {
                StoppedAtStop::Named => Some(next),
                StoppedAtStop::Previous => next.checked_sub(1),
            };
        }
        let (lo, hi) = window(stops, next, line, settings.window_slack_m);
        // Near ties go to the pass closest to where the vehicle last was.
        let prefer = farthest.unwrap_or(lo);
        match line.project(report.lnglat, lo, hi, prefer) {
            Some(p) if p.offset_m <= settings.max_offset_m => {
                placed.along_m = Some(p.along_m);
                placed.offset_m = Some(p.offset_m);
                if farthest.is_some_and(|f| p.along_m < f - settings.max_backtrack_m) {
                    placed.reject = Some(Reject::Backwards);
                } else {
                    farthest = Some(farthest.map_or(p.along_m, |f| f.max(p.along_m)));
                }
            }
            off => {
                placed.offset_m = off.map(|p| p.offset_m);
                placed.reject = Some(Reject::OffShape);
                placed.unwindowed = line.project(report.lnglat, 0.0, line.length_m(), prefer);
            }
        }
        out.push(placed);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gtfs::TripStop;

    /// About 111 m of latitude per 0.001 degree.
    const STEP: f64 = 0.001;

    fn stop(seq: u32, id: &str, dist: Option<f64>) -> TripStop {
        TripStop {
            stop_sequence: seq,
            stop_id: id.to_owned(),
            dist_traveled: dist,
            arrival_s: None,
            departure_s: None,
            timepoint: true,
        }
    }

    /// An out-and-back shape: north 222 m, then back south over the same street,
    /// with `shape_dist_traveled` in feet. Stops a (start), b (north end), and c (back at
    /// the middle, on the way south, where projection alone could pick the northbound pass).
    fn out_and_back() -> (Shape, Polyline, Trip, HashMap<String, (f64, f64)>) {
        let pts = vec![(0.0, 0.0), (0.0, 2.0 * STEP), (0.0, 0.0)];
        let line = Polyline::densified(&pts, 20.0, 0.5);
        let ft = line.length_m() / 0.3048;
        let shape = Shape {
            shape_id: "s".to_owned(),
            points: pts,
            dist_traveled: Some(vec![0.0, ft / 2.0, ft]),
            trip_count: 1,
            route_ids: vec![],
        };
        let trip = Trip {
            route_id: "r".to_owned(),
            shape: 0,
            stops: vec![
                stop(1, "a", Some(0.0)),
                stop(2, "b", Some(ft / 2.0)),
                stop(3, "c", Some(ft * 0.75)),
            ],
        };
        let positions = [
            ("a", (0.0, 0.0)),
            ("b", (0.0, 2.0 * STEP)),
            ("c", (0.0, STEP)),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
        (shape, line, trip, positions)
    }

    #[test]
    fn stops_by_dist_traveled_land_on_the_right_pass() {
        let (shape, line, trip, positions) = out_and_back();
        let placed = place_stops(
            &trip,
            &shape,
            &line,
            &positions,
            &ProjectSettings::default(),
        );
        let half = line.length_m() / 2.0;
        let along: Vec<f64> = placed.iter().map(|s| s.along_m.unwrap()).collect();
        assert!(along[0].abs() < 1e-6);
        assert!((along[1] - half).abs() < 1e-6);
        assert!((along[2] - half * 1.5).abs() < 1e-6, "{along:?}");
        assert!(
            placed
                .iter()
                .all(|s| s.placement == StopPlacement::DistTraveled)
        );
        assert!(placed.iter().all(|s| s.offset_m.unwrap() < 0.01));
    }

    #[test]
    fn stops_fall_back_to_forward_projection() {
        let (mut shape, line, trip, positions) = out_and_back();
        shape.dist_traveled = None;
        let placed = place_stops(
            &trip,
            &shape,
            &line,
            &positions,
            &ProjectSettings::default(),
        );
        let half = line.length_m() / 2.0;
        assert!(
            placed
                .iter()
                .all(|s| s.placement == StopPlacement::Projected)
        );
        // c projects forward from b, so onto the southbound pass.
        assert!(
            (placed[2].along_m.unwrap() - half * 1.5).abs() < 0.5,
            "{placed:?}"
        );
    }

    #[test]
    fn a_bad_dist_traveled_is_overridden_by_the_stop_position() {
        let (shape, line, mut trip, positions) = out_and_back();
        // Says c is at the start; its position says otherwise.
        trip.stops[2].dist_traveled = Some(0.0);
        let placed = place_stops(
            &trip,
            &shape,
            &line,
            &positions,
            &ProjectSettings::default(),
        );
        assert_eq!(placed[2].placement, StopPlacement::Projected);
        assert!((placed[2].along_m.unwrap() - line.length_m() * 0.75).abs() < 0.5);
    }

    #[test]
    fn unplaced_without_dist_or_position() {
        let (shape, line, mut trip, positions) = out_and_back();
        trip.stops[1].dist_traveled = None;
        trip.stops[1].stop_id = "nowhere".to_owned();
        let placed = place_stops(
            &trip,
            &shape,
            &line,
            &positions,
            &ProjectSettings::default(),
        );
        assert_eq!(placed[1].placement, StopPlacement::Unplaced);
        assert_eq!(placed[1].along_m, None);
    }

    fn report(t: i64, lat: f64, seq: Option<u32>, stopped: bool) -> Report {
        Report {
            timestamp: t,
            lnglat: (0.0, lat),
            stop_sequence: seq,
            stopped,
        }
    }

    #[test]
    fn reports_use_the_window_and_correct_stopped_at() {
        let (shape, line, trip, positions) = out_and_back();
        let settings = ProjectSettings::default();
        let stops = place_stops(&trip, &shape, &line, &positions, &settings);
        let half = line.length_m() / 2.0;
        let reports = [
            // Northbound past the middle, heading for b.
            report(0, STEP, Some(2), false),
            // Stopped at b: KCM names the next stop, c.
            report(10, 2.0 * STEP, Some(3), true),
            // Southbound at the middle, again heading for c: must be on the second pass.
            report(20, STEP * 1.1, Some(3), false),
            report(30, STEP * 1.1, Some(3), false),
            // A sequence the trip doesn't have.
            report(40, STEP, Some(9), false),
            // 100 m east of the line.
            Report {
                timestamp: 50,
                lnglat: (0.0013, STEP),
                stop_sequence: Some(3),
                stopped: false,
            },
        ];
        let placed = place_reports(
            &trip,
            &line,
            &stops,
            &reports,
            &settings,
            StoppedAtStop::Previous,
        );
        assert!((placed[0].along_m.unwrap() - half / 2.0).abs() < 0.5);
        assert_eq!(placed[0].at_stop, None);
        assert_eq!((placed[1].next_stop, placed[1].at_stop), (Some(2), Some(1)));
        assert!((placed[1].along_m.unwrap() - half).abs() < 0.5);
        assert!(placed[2].along_m.unwrap() > half, "{:?}", placed[2]);
        assert!(!placed[2].repeated_fix && placed[3].repeated_fix);
        assert_eq!(placed[4].reject, Some(Reject::UnknownStop));
        assert_eq!(placed[5].reject, Some(Reject::OffShape));
        assert!(placed[..4].iter().all(|p| p.reject.is_none()));
    }

    #[test]
    fn stopped_at_follows_the_feeds_convention() {
        let (shape, line, trip, positions) = out_and_back();
        let settings = ProjectSettings::default();
        let stops = place_stops(&trip, &shape, &line, &positions, &settings);
        // Stopped at b, the north end; and stopped at a, the first stop.
        let at_b_naming = |seq| report(10, 2.0 * STEP, Some(seq), true);
        let place =
            |reports: &[Report], c| place_reports(&trip, &line, &stops, reports, &settings, c);
        // The spec: the sequence names b itself.
        let spec = place(&[at_b_naming(2)], StoppedAtStop::Named);
        assert_eq!((spec[0].next_stop, spec[0].at_stop), (Some(1), Some(1)));
        assert_eq!(spec[0].reject, None);
        // The first stop is a stop like any other here.
        let first = place(&[report(0, 0.0, Some(1), true)], StoppedAtStop::Named);
        assert_eq!((first[0].at_stop, first[0].reject), (Some(0), None));
        // King County Metro: it names c, the next one.
        let kcm = place(&[at_b_naming(3)], StoppedAtStop::Previous);
        assert_eq!((kcm[0].next_stop, kcm[0].at_stop), (Some(2), Some(1)));
        // Either way a report in transit is at no stop.
        let moving = place(&[report(0, STEP, Some(2), false)], StoppedAtStop::Named);
        assert_eq!(moving[0].at_stop, None);
    }

    #[test]
    fn going_backwards_is_rejected_without_moving_the_mark() {
        let (shape, line, trip, positions) = out_and_back();
        let settings = ProjectSettings::default();
        let stops = place_stops(&trip, &shape, &line, &positions, &settings);
        // Heading for b: at 200 m, then a fix 89 m back, then onward.
        let reports = [
            report(0, STEP * 1.8, Some(2), false),
            report(10, STEP, Some(2), false),
            report(20, STEP * 1.9, Some(2), false),
        ];
        let placed = place_reports(
            &trip,
            &line,
            &stops,
            &reports,
            &settings,
            StoppedAtStop::Previous,
        );
        assert_eq!(placed[1].reject, Some(Reject::Backwards));
        assert_eq!(placed[2].reject, None);
    }

    #[test]
    fn stopped_before_the_first_stop_has_no_stop() {
        let (shape, line, trip, positions) = out_and_back();
        let settings = ProjectSettings::default();
        let stops = place_stops(&trip, &shape, &line, &positions, &settings);
        let placed = place_reports(
            &trip,
            &line,
            &stops,
            &[report(0, 0.0, Some(1), true)],
            &settings,
            StoppedAtStop::Previous,
        );
        assert_eq!((placed[0].next_stop, placed[0].at_stop), (Some(0), None));
        assert_eq!(placed[0].reject, None);
    }

    #[test]
    fn clamped_interpolation() {
        let ties = [(0.0, 0.0), (10.0, 100.0)];
        assert_eq!(interpolate_clamped(&ties, 5.0), Some(50.0));
        assert_eq!(interpolate_clamped(&ties, -1.0), Some(0.0));
        assert_eq!(interpolate_clamped(&ties, 11.0), Some(100.0));
        assert_eq!(interpolate_clamped(&[], 1.0), None);
    }
}
