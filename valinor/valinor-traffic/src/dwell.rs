//! Which reports of a run are dwell at a stop, by the feed's [`Dwell`] convention.
//!
//! [`crate::travel_times`] drops dwell reports' time. Where a feed's `STOPPED_AT` flag stands
//! for a bus standing at a stop (King County Metro: it flags 93% of reports standing still at a
//! stop and 4.5% of clearly moving ones), the flag is the dwell, and the run is used as placed.
//! Where it doesn't (Metro Transit, Minneapolis, sets it within about 50 m of a stop whether the
//! bus stops or not: it flags a third of clearly moving reports, and 40% of its flagged reports
//! carry a moving speed), dwell comes from positions instead, by the stop-zone rule:
//!
//! A report is dwell when it lies within [`StopZone::before_m`] before a stop to
//! [`StopZone::after_m`] after it, along the shape, and the bus covers less than
//! [`StopZone::max_speed_mps`] between it and the run's report before or after it.
//!
//! Why either side: a report stands for half the time to each neighbour, and a bus arriving at
//! (or leaving) a stop between reports is slow on one side only. Requiring both would miss
//! every dwell shorter than about two report intervals, which is most of them; the sampling
//! argument behind dropping flagged time needs a report taken while the bus stands to be
//! marked, whatever happens around it. The cost is the same as the flag's: a marked report's
//! weight covers a few seconds of slowing into or out of the stop.
//!
//! What it can't tell apart, any more than the flag can: a bus held at a red light within the
//! zone (the near-side floor in [`crate::travel_times`] puts signal delay back), and a
//! position the vehicle repeated without moving (a stale fix: about a fifth of reports at both
//! agencies), which reads as standing still. Both make the rule mark a little more than true
//! dwell, only inside stop zones.

use crate::feed_profile::{Dwell, StopZone};
use crate::travel_times::{RunReport, ShapeStop};

/// How the stop-zone rule and the feed's flag agree, over the reports of runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Agreement {
    pub reports: u64,
    /// Flagged `STOPPED_AT` by the feed, marked by the stop-zone rule, and both.
    pub flagged: u64,
    pub zoned: u64,
    pub both: u64,
}

impl Agreement {
    /// Adds another count to this one.
    pub fn add(&mut self, other: &Self) {
        self.reports += other.reports;
        self.flagged += other.flagged;
        self.zoned += other.zoned;
        self.both += other.both;
    }
}

/// Whether a stop lies where a report at `along_m` counts as in its zone: the stop is at most
/// `before_m` ahead of the report and at most `after_m` behind it. `stops` sorted by distance.
fn in_zone(stops: &[ShapeStop], along_m: f64, zone: &StopZone) -> bool {
    let first = stops.partition_point(|s| s.along_m < along_m - zone.after_m);
    stops
        .get(first)
        .is_some_and(|s| s.along_m <= along_m + zone.before_m)
}

/// Marks a run's dwell reports by the stop-zone rule, into `out` (cleared first), and counts how
/// the rule agrees with the reports' own flags into `agreement`. `stops` are the run's shape's
/// stops, sorted by distance (as [`crate::travel_times::ShapeModel`] has them).
pub fn mark_stop_zone(
    run: &[RunReport],
    stops: &[ShapeStop],
    zone: &StopZone,
    out: &mut Vec<RunReport>,
    agreement: &mut Agreement,
) {
    out.clear();
    out.extend_from_slice(run);
    let pace = |a: &RunReport, b: &RunReport| {
        let dt = (b.timestamp - a.timestamp).abs();
        #[expect(clippy::cast_precision_loss, reason = "seconds within a run")]
        let v = (dt > 0).then(|| (b.along_m - a.along_m).abs() / dt as f64);
        v
    };
    for (i, r) in out.iter_mut().enumerate() {
        let before = i.checked_sub(1).and_then(|j| pace(&run[j], &run[i]));
        let after = run.get(i + 1).and_then(|n| pace(&run[i], n));
        let slow = before
            .into_iter()
            .chain(after)
            .any(|v| v < zone.max_speed_mps);
        let zoned = slow && in_zone(stops, r.along_m, zone);
        agreement.reports += 1;
        agreement.flagged += u64::from(r.stopped);
        agreement.zoned += u64::from(zoned);
        agreement.both += u64::from(r.stopped && zoned);
        r.stopped = zoned;
    }
}

/// A run with its dwell reports marked by `dwell`: the run itself with the status flag, a
/// copy in `buf` with the stop-zone rule.
pub fn apply<'a>(
    dwell: &Dwell,
    run: &'a [RunReport],
    stops: &[ShapeStop],
    buf: &'a mut Vec<RunReport>,
    agreement: &mut Agreement,
) -> &'a [RunReport] {
    match dwell {
        Dwell::StatusFlag => run,
        Dwell::StopZone(zone) => {
            mark_stop_zone(run, stops, zone, buf, agreement);
            buf
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::travel_times::StopClass;

    fn stop(along_m: f64) -> ShapeStop {
        ShapeStop {
            along_m,
            class: StopClass::MidBlock,
            signal_after_m: None,
            signal_after_class: None,
        }
    }

    fn report(timestamp: i64, along_m: f64, stopped: bool) -> RunReport {
        RunReport {
            timestamp,
            along_m,
            stopped,
        }
    }

    fn marked(run: &[RunReport], stops: &[ShapeStop]) -> (Vec<bool>, Agreement) {
        let mut out = Vec::new();
        let mut agreement = Agreement::default();
        mark_stop_zone(run, stops, &StopZone::default(), &mut out, &mut agreement);
        (out.iter().map(|r| r.stopped).collect(), agreement)
    }

    #[test]
    fn a_bus_standing_at_a_stop_is_dwell_on_arrival_and_departure() {
        let stops = [stop(500.0)];
        let run = [
            report(0, 300.0, false),
            // Arrives between reports: fast before, standing after.
            report(15, 495.0, false),
            report(30, 496.0, true),
            // Leaves between reports: standing before, fast after.
            report(45, 497.0, false),
            report(60, 700.0, false),
        ];
        let (dwell, agreement) = marked(&run, &stops);
        assert_eq!(dwell, [false, true, true, true, false]);
        assert_eq!(
            agreement,
            Agreement {
                reports: 5,
                flagged: 1,
                zoned: 3,
                both: 1
            }
        );
    }

    #[test]
    fn standing_away_from_a_stop_or_passing_one_is_not_dwell() {
        let stops = [stop(500.0)];
        let run = [
            // Held in a queue 100 m before the stop.
            report(0, 400.0, false),
            report(15, 401.0, false),
            // Passing the stop at speed, flagged by a geofence.
            report(30, 480.0, true),
            report(45, 520.0, true),
            report(60, 600.0, false),
        ];
        let (dwell, agreement) = marked(&run, &stops);
        assert_eq!(dwell, [false, false, false, false, false]);
        assert_eq!((agreement.flagged, agreement.zoned), (2, 0));
    }

    #[test]
    fn the_zone_runs_from_before_to_after_the_stop() {
        let stops = [stop(100.0), stop(500.0)];
        let zone = StopZone {
            before_m: 20.0,
            after_m: 40.0,
            max_speed_mps: 1.0,
        };
        assert!(!in_zone(&stops, 79.0, &zone));
        assert!(in_zone(&stops, 80.0, &zone));
        assert!(in_zone(&stops, 140.0, &zone));
        assert!(!in_zone(&stops, 141.0, &zone));
        assert!(in_zone(&stops, 520.0, &zone));
        assert!(!in_zone(&stops, 300.0, &zone));
        assert!(!in_zone(&[], 100.0, &zone));
    }

    #[test]
    fn a_lone_report_has_no_pace_and_is_not_dwell() {
        let (dwell, _) = marked(&[report(0, 500.0, true)], &[stop(500.0)]);
        assert_eq!(dwell, [false]);
    }

    #[test]
    fn the_status_flag_leaves_the_run_as_it_is() {
        let run = [report(0, 500.0, true), report(15, 500.0, false)];
        let mut buf = Vec::new();
        let mut agreement = Agreement::default();
        let out = apply(
            &Dwell::StatusFlag,
            &run,
            &[stop(500.0)],
            &mut buf,
            &mut agreement,
        );
        assert_eq!(out, &run);
        assert!(buf.is_empty());
        assert_eq!(agreement, Agreement::default());
        let zone = Dwell::StopZone(StopZone::default());
        let out = apply(&zone, &run, &[stop(500.0)], &mut buf, &mut agreement);
        assert_eq!(
            out.iter().map(|r| r.stopped).collect::<Vec<_>>(),
            [true, true]
        );
    }
}
