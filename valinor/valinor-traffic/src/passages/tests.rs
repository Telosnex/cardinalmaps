use jiff::tz::TimeZone;

use super::*;
use crate::ratios::{MIN_STRETCH_M, stretches};
use crate::shape_edges::ShapeEdges;
use crate::travel_times::Accumulator;

/// Wednesday 2026-11-18 12:00 PST.
const NOON: i64 = 1_795_032_000;

/// Edges of `len` meters from 0 to `total`.
fn edges(len: f64, total: f64, signals_m: Vec<f64>) -> ShapeEdges {
    #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let n = (total / len) as u32;
    ShapeEdges {
        edges: (0..n)
            .map(|i| EdgeSpan {
                seq: i,
                edge_id: u64::from(i),
                way_id: 1,
                way_forward: true,
                road_class: "Primary".to_owned(),
                edge_length_m: len,
                source: 0.0,
                target: 1.0,
                start_m: f64::from(i) * len,
                end_m: f64::from(i + 1) * len,
                piece: 0,
            })
            .collect(),
        signal_classes: vec!["Primary".to_owned(); signals_m.len()],
        signal_edges: (0..signals_m.len() as u64).collect(),
        signals_m,
    }
}

fn report(t: i64, along: f64, stopped: bool) -> RunReport {
    RunReport {
        timestamp: t,
        along_m: along,
        stopped,
    }
}

fn stretches_of(edges: &[EdgeSpan]) -> Vec<Stretch> {
    stretches(edges, MIN_STRETCH_M, &|_| false)
}

/// A run at 10 m/s from 0 to 2000 m, reporting every 15 s starting `phase` seconds in.
fn uniform_run(phase: i64) -> Vec<RunReport> {
    (0..200)
        .map(|k| phase + 15 * k)
        .take_while(|&t| t * 10 <= 2000)
        .map(|t| {
            #[expect(clippy::cast_precision_loss)]
            let along = (t * 10) as f64;
            report(NOON + t, along, false)
        })
        .collect()
}

#[test]
fn only_stretches_covered_whole_have_passages() {
    let shape = edges(50.0, 2000.0, vec![]);
    let s = stretches_of(&shape.edges);
    assert_eq!(s.len(), 10, "200 m stretches of four edges");
    let got = passages(&shape.edges, &s, &uniform_run(0));
    // From 0 to 1950 m: the first stretch starts at the first report, the last ends past the
    // last report.
    let ids: Vec<usize> = got.iter().map(|p| p.stretch).collect();
    assert_eq!(ids, (1..=8).collect::<Vec<_>>());
    let p = got[0];
    // 200 m to 400 m at 10 m/s: in at 20 s, out at 40 s; the report at 300 m stands for 15 s.
    assert_eq!((p.enter_ts - NOON, p.exit_ts - NOON), (20, 40));
    assert_eq!(p.crossing_s(), 20);
    assert_eq!(p.reports, 1);
    assert!((p.unflagged_s - 15.0).abs() < 1e-12, "{p:?}");
    assert!(p.flagged_s.abs() < 1e-12);
    assert_eq!(p.max_report_gap_s, 15);
}

#[test]
fn sampled_time_averages_to_the_crossing_time() {
    let shape = edges(50.0, 2000.0, vec![]);
    let s = stretches_of(&shape.edges);
    let mut sums = vec![(0u32, 0.0_f64, 0_i64); s.len()];
    for phase in 0..15 {
        for p in passages(&shape.edges, &s, &uniform_run(phase)) {
            let cell = &mut sums[p.stretch];
            cell.0 += 1;
            cell.1 += p.unflagged_s;
            cell.2 += p.crossing_s();
        }
    }
    for &(n, unflagged, crossing) in &sums[1..=8] {
        assert_eq!(n, 15);
        // One report or two per passage, but 20 s on average, as interpolation gives each time.
        assert!(
            (unflagged / f64::from(n) - 20.0).abs() < 1e-9,
            "{unflagged}"
        );
        assert_eq!(crossing, 15 * 20);
    }
}

#[test]
fn sampled_time_is_what_travel_times_sums_per_edge() {
    let shape = edges(50.0, 2000.0, vec![]);
    let s = stretches_of(&shape.edges);
    let model = ShapeModel::new(shape.clone(), vec![]);
    let mut acc = Accumulator::new(vec![model], TimeZone::get("America/Los_Angeles").unwrap());
    let mut sums = vec![(0.0_f64, 0.0_f64); s.len()];
    // Uneven runs: report intervals from 11 s to 23 s, some flagged.
    for phase in 0..15_i64 {
        let mut run = Vec::new();
        let mut t = phase;
        let mut k = 0_i64;
        while t * 10 <= 2000 {
            #[expect(clippy::cast_precision_loss)]
            run.push(report(NOON + t, (t * 10) as f64, k % 3 == 1));
            t += 11 + (k * 7 + phase) % 13;
            k += 1;
        }
        acc.add_run(0, &run);
        for p in passages(&shape.edges, &s, &run) {
            sums[p.stretch].0 += p.unflagged_s;
            sums[p.stretch].1 += p.flagged_s;
        }
    }
    let out = acc.finish();
    // Every run covers stretches 2 to 7 whole, so their passages hold exactly the edge sums.
    for (k, st) in s.iter().enumerate().take(8).skip(2) {
        let (mut unflagged, mut raw) = (0.0, 0.0);
        for e in out
            .edges
            .iter()
            .filter(|e| (st.first..st.end).contains(&e.edge))
        {
            unflagged += e.unflagged_s * f64::from(e.passages);
            raw += e.raw_s * f64::from(e.passages);
        }
        assert!((sums[k].0 - unflagged).abs() < 1e-9, "{k}: {sums:?}");
        assert!((sums[k].0 + sums[k].1 - raw).abs() < 1e-9, "{k}: {sums:?}");
    }
    let flagged = sums[2..8].iter().filter(|s| s.1 > 0.0).count();
    assert!(flagged >= 4, "most have flagged time to compare: {sums:?}");
}

#[test]
fn dwell_is_flagged_and_smears_into_the_crossing() {
    let shape = edges(100.0, 1000.0, vec![]);
    let s = stretches_of(&shape.edges);
    // 10 m/s, with a 45 s dwell at 450 m reported as three STOPPED_AT reports.
    let run = [
        report(NOON, 0.0, false),
        report(NOON + 15, 150.0, false),
        report(NOON + 30, 300.0, false),
        report(NOON + 45, 450.0, true),
        report(NOON + 60, 450.0, true),
        report(NOON + 75, 450.0, true),
        report(NOON + 90, 600.0, false),
        report(NOON + 105, 750.0, false),
        report(NOON + 120, 900.0, false),
    ];
    let got = passages(&shape.edges, &s, &run);
    let ids: Vec<usize> = got.iter().map(|p| p.stretch).collect();
    assert_eq!(ids, vec![1, 2, 3]);
    let dwell = got[1];
    assert_eq!(dwell.reports, 3);
    assert!((dwell.flagged_s - 45.0).abs() < 1e-12, "{dwell:?}");
    assert!(dwell.unflagged_s.abs() < 1e-12);
    // In at 400 m (40 s, between 300 m and 450 m), out at 600 m (90 s, at the report there):
    // the crossing holds the dwell too.
    assert_eq!((dwell.enter_ts - NOON, dwell.exit_ts - NOON), (40, 90));
    assert_eq!(dwell.crossing_s(), 50);
    assert_eq!(dwell.max_report_gap_s, 15);
    let after = got[2];
    assert_eq!((after.enter_ts - NOON, after.exit_ts - NOON), (90, 110));
    assert!((after.unflagged_s - 30.0).abs() < 1e-12, "{after:?}");
}

#[test]
fn a_gap_makes_interpolated_time_with_no_sample() {
    let shape = edges(100.0, 1000.0, vec![]);
    let s = stretches_of(&shape.edges);
    let run = [
        report(NOON, 0.0, false),
        report(NOON + 10, 100.0, false),
        report(NOON + 20, 150.0, false),
        report(NOON + 80, 450.0, false),
        report(NOON + 90, 500.0, false),
        report(NOON + 100, 600.0, false),
    ];
    let got = passages(&shape.edges, &s, &run);
    assert_eq!(got.len(), 1, "{got:?}");
    let p = got[0];
    assert_eq!(p.stretch, 1);
    // 200 m and 400 m are a sixth and five sixths of the way from 150 m to 450 m.
    assert_eq!((p.enter_ts - NOON, p.exit_ts - NOON), (30, 70));
    assert_eq!(p.reports, 0);
    assert!(p.unflagged_s.abs() < 1e-12 && p.flagged_s.abs() < 1e-12);
    assert_eq!(p.max_report_gap_s, 60);
}

#[test]
fn max_gap_takes_the_gaps_overlapping_the_passage() {
    let run: Vec<RunReport> = [0, 10, 70, 80, 100]
        .into_iter()
        .map(|t| report(t, 0.0, false))
        .collect();
    assert_eq!(max_gap(&run, 72, 78), 10, "inside one gap");
    assert_eq!(max_gap(&run, 5, 75), 60);
    assert_eq!(
        max_gap(&run, 0, 10),
        10,
        "the gap starting at exit doesn't count"
    );
    assert_eq!(max_gap(&run, 10, 70), 60, "nor the one ending at enter");
    assert_eq!(
        max_gap(&run, 70, 70),
        10,
        "an instant on a report: the gap it starts"
    );
    assert_eq!(max_gap(&run, 40, 40), 60);
    assert_eq!(max_gap(&run, 100, 100), 0, "the last report starts no gap");
}

#[test]
fn runs_too_short_or_going_nowhere_have_no_passages() {
    let shape = edges(100.0, 1000.0, vec![]);
    let s = stretches_of(&shape.edges);
    let short = [report(NOON, 0.0, false), report(NOON + 60, 900.0, false)];
    assert!(passages(&shape.edges, &s, &short).is_empty());
    let nowhere = [
        report(NOON, 300.0, false),
        report(NOON + 15, 300.0, false),
        report(NOON + 30, 290.0, false),
    ];
    assert!(passages(&shape.edges, &s, &nowhere).is_empty());
    assert!(passages(&shape.edges, &s, &[]).is_empty());
    assert!(passages(&[], &[], &uniform_run(0)).is_empty());
}

#[test]
fn facts_count_stops_and_signals_by_end() {
    let shape = edges(100.0, 1000.0, vec![200.0, 400.0]);
    let s = stretches_of(&shape.edges);
    let model = ShapeModel::new(shape, vec![200.0, 390.0, 950.0]);
    let facts: Vec<StretchFacts> = s.iter().map(|st| stretch_facts(&model, st)).collect();
    // The signal at 200 m ends the first stretch; the stop there starts the second.
    assert_eq!((facts[0].start_m, facts[0].end_m), (0.0, 200.0));
    assert_eq!(facts[0].signals, 1);
    assert_eq!(facts[0].stops, [0; 5]);
    assert_eq!(facts[1].signals, 1);
    let mut expected = [0; 5];
    expected[stop_class_index(StopClass::FarSide)] = 1;
    expected[stop_class_index(StopClass::NearSide)] = 1;
    assert_eq!(facts[1].stops, expected);
    assert_eq!(facts[4].stops[stop_class_index(StopClass::MidBlock)], 1);
    for (i, &class) in STOP_CLASSES.iter().enumerate() {
        assert_eq!(stop_class_index(class), i);
    }
}
