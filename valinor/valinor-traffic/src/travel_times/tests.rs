use super::*;

fn tz() -> TimeZone {
    TimeZone::get("America/Los_Angeles").unwrap()
}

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

#[test]
fn stops_are_classified_by_signals() {
    let model = ShapeModel::new(
        edges(100.0, 2000.0, vec![100.0, 500.0]),
        vec![900.0, 80.0, 130.0, 300.0, 300.4, 430.0],
    );
    let classes: Vec<(f64, StopClass)> = model.stops.iter().map(|s| (s.along_m, s.class)).collect();
    assert_eq!(
        classes,
        vec![
            (80.0, StopClass::NearSide),
            (130.0, StopClass::FarSide),
            // Signals 200 m either side.
            (300.0, StopClass::MidBlock),
            // A signal 70 m after: neither adjacent nor clear.
            (430.0, StopClass::Other),
            (900.0, StopClass::MidBlock),
        ],
        "stops within a meter are one stop"
    );
    assert_eq!(model.stops[0].signal_after_m, Some(20.0));
    assert_eq!(model.stops[1].signal_after_m, None);
    // 100 has stops right by it, and so (since 430 was added) does 500.
    assert!(model.lone_signals.is_empty());
    let lone = ShapeModel::new(edges(100.0, 2000.0, vec![100.0, 500.0]), vec![80.0, 900.0]);
    assert_eq!(
        lone.lone_signals,
        vec![LoneSignal {
            along_m: 500.0,
            class: signal_class("Primary")
        }]
    );
}

fn report(t: i64, along: f64, stopped: bool) -> RunReport {
    RunReport {
        timestamp: t,
        along_m: along,
        stopped,
    }
}

#[test]
fn time_at_interpolates_and_tolerates_small_steps_back() {
    let run = [
        report(0, 0.0, false),
        report(10, 100.0, false),
        report(20, 95.0, false),
        report(30, 200.0, false),
    ];
    let reach = [0.0, 100.0, 100.0, 200.0];
    assert_eq!(time_at(&run, &reach, 50.0), 5);
    // Past the step back, between the farthest so far (100 at 20 s) and 200 at 30 s.
    assert_eq!(time_at(&run, &reach, 150.0), 25);
    assert_eq!(time_at(&run, &reach, -1.0), 0);
    assert_eq!(time_at(&run, &reach, 500.0), 30);
}

/// Runs at a constant `speed` over 0 to `total` meters, reporting every `period` seconds,
/// one per phase offset of a second, so the sampling covers the line evenly.
fn uniform_runs(speed: f64, period: i64, total: f64, start: i64) -> Vec<Vec<RunReport>> {
    (0..period)
        .map(|phase| {
            let mut run = Vec::new();
            let mut t = phase;
            #[expect(clippy::cast_precision_loss)]
            while (t as f64) * speed <= total {
                #[expect(clippy::cast_precision_loss)]
                run.push(report(start + t, t as f64 * speed, false));
                t += period;
            }
            run
        })
        .collect()
}

#[test]
fn uniform_sampling_gives_the_exact_edge_time() {
    let model = ShapeModel::new(edges(100.0, 2000.0, vec![]), vec![]);
    let mut acc = Accumulator::new(vec![model], tz());
    for run in uniform_runs(10.0, 15, 2000.0, NOON) {
        acc.add_run(0, &run);
    }
    let out = acc.finish();
    // Interior edges, covered whole by every run: 100 m at 10 m/s.
    let interior: Vec<&EdgeTime> = out
        .edges
        .iter()
        .filter(|e| e.edge >= 2 && e.edge <= 17)
        .collect();
    assert!(!interior.is_empty());
    for e in interior {
        assert_eq!(e.passages, 15, "{e:?}");
        assert!((e.corrected_s - 10.0).abs() < 1e-9, "{e:?}");
        assert!(e.floor_s.abs() < 1e-12);
    }
}

#[test]
fn dwell_time_is_dropped() {
    let model = ShapeModel::new(edges(100.0, 1000.0, vec![]), vec![]);
    let mut acc = Accumulator::new(vec![model], tz());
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
    acc.add_run(0, &run);
    let out = acc.finish();
    let e4 = out.edges.iter().find(|e| e.edge == 4).unwrap();
    assert!((e4.raw_s - 45.0).abs() < 1e-9, "{e4:?}");
    assert!(e4.unflagged_s.abs() < 1e-9, "{e4:?}");
}

#[test]
fn runs_too_short_or_going_nowhere_add_nothing() {
    let model = ShapeModel::new(edges(100.0, 1000.0, vec![]), vec![]);
    let mut acc = Accumulator::new(vec![model], tz());
    acc.add_run(
        0,
        &[report(NOON, 0.0, false), report(NOON + 15, 150.0, false)],
    );
    acc.add_run(
        0,
        &[
            report(NOON, 300.0, false),
            report(NOON + 15, 300.0, false),
            report(NOON + 30, 290.0, false),
        ],
    );
    let out = acc.finish();
    assert!(out.edges.is_empty());
    assert_eq!(acc.runs, 1, "only the second run is long enough to look at");
}

#[test]
fn spread_divides_by_overlap() {
    let e = edges(100.0, 300.0, vec![]).edges;
    let mut got = vec![0.0; 3];
    spread(&e, 50.0, 150.0, 10.0, |i, s| got[i] += s);
    assert_eq!(got, vec![5.0, 5.0, 0.0]);
    let mut none = vec![0.0; 3];
    spread(&e, 150.0, 150.0, 10.0, |i, s| none[i] += s);
    assert_eq!(none, vec![0.0; 3]);
}

#[test]
fn profile_bins_cover_the_window() {
    assert_eq!(bin_of(-160.0), Some(0));
    assert_eq!(bin_of(-0.1), Some(15));
    assert_eq!(bin_of(0.0), Some(16));
    assert_eq!(bin_of(159.99), Some(31));
    assert_eq!(bin_of(160.0), None);
    assert_eq!(bin_of(-160.1), None);
    assert!((bin_center_m(0) + 155.0).abs() < 1e-12);
    assert!((bin_center_m(31) - 155.0).abs() < 1e-12);
}

/// Runs over 0 to `total` meters at the pace (seconds per meter) `pace` gives, reporting
/// every 15 s at every tenth-of-a-second phase, with a 30 s `STOPPED_AT` dwell at `dwell_m`
/// on every other run when given.
fn paced_runs(pace: &dyn Fn(f64) -> f64, total: f64, dwell_m: Option<f64>) -> Vec<Vec<RunReport>> {
    (0..600)
        .map(|k| {
            let phase = f64::from(k % 150) / 10.0;
            let mut dwelt = dwell_m.is_none() || k % 2 == 1;
            let mut run = Vec::new();
            let (mut s, mut t, mut next) = (0.0_f64, 0.0_f64, phase);
            while s < total {
                if !dwelt && dwell_m.is_some_and(|d| s >= d) {
                    while next < t + 30.0 {
                        #[expect(clippy::cast_possible_truncation)]
                        run.push(report(NOON + next.round() as i64, s, true));
                        next += 15.0;
                    }
                    t += 30.0;
                    dwelt = true;
                }
                while next < t + pace(s) {
                    let frac = (next - t) / pace(s);
                    #[expect(clippy::cast_possible_truncation)]
                    run.push(report(NOON + next.round() as i64, s + frac, false));
                    next += 15.0;
                }
                t += pace(s);
                s += 1.0;
            }
            // Whole seconds can tie; keep one report per second, as the feed does.
            run.dedup_by_key(|r| r.timestamp);
            run
        })
        .collect()
}

/// Sums a field of a shape's edge times over the edges inside `[from, to]` meters.
fn sum_over(
    out: &TravelTimes,
    acc: &Accumulator,
    shape: usize,
    from: f64,
    to: f64,
    f: &dyn Fn(&EdgeTime) -> f64,
) -> f64 {
    out.edges
        .iter()
        .filter(|e| {
            let span = &acc.shapes()[e.shape].edges[e.edge];
            e.shape == shape && span.start_m >= from && span.end_m <= to
        })
        .map(f)
        .sum()
}

/// A shape index, its pace, its length, and where its buses dwell.
type Scenario<'a> = (usize, &'a dyn Fn(f64) -> f64, f64, Option<f64>);

/// A near-side stop whose signal delay vanished with its dwell gets the lone-signal delay
/// back; a near-side stop that kept its delay, and stops of other classes, are left alone.
#[test]
fn near_side_floor() {
    // A: a lone signal at 3000 m: 1 s per meter for the 20 m before it (an 18 s delay
    // over the 2 s those 20 m take at 10 m/s).
    // B: a near-side stop at 1000 m, signal 30 m after it, every other bus dwelling there
    // (flagged), and no delay left at the signal: the red was spent dwelling.
    // C: the same stop, but buses also queue 18 s before the signal.
    // D: a far-side stop at 1000 m (signal 30 m before it) with dwell: nothing is added.
    let a = ShapeModel::new(edges(10.0, 4000.0, vec![3000.0]), vec![]);
    let b = ShapeModel::new(edges(10.0, 2000.0, vec![1030.0]), vec![1000.0]);
    let c = ShapeModel::new(edges(10.0, 2000.0, vec![1030.0]), vec![1000.0]);
    let d = ShapeModel::new(edges(10.0, 2000.0, vec![970.0]), vec![1000.0]);
    assert_eq!(a.lone_signals.len(), 1);
    assert_eq!(b.stops[0].class, StopClass::NearSide);
    assert_eq!(d.stops[0].class, StopClass::FarSide);
    let mut acc = Accumulator::new(vec![a, b, c, d], tz());
    let lone = |s: f64| {
        if (2980.0..3000.0).contains(&s) {
            1.0
        } else {
            0.1
        }
    };
    let free = |_: f64| 0.1;
    let queued = |s: f64| {
        if (1010.0..1030.0).contains(&s) {
            1.0
        } else {
            0.1
        }
    };
    let runs: [Scenario; 4] = [
        (0, &lone, 4000.0, None),
        (1, &free, 2000.0, Some(1000.0)),
        (2, &queued, 2000.0, Some(1000.0)),
        (3, &free, 2000.0, Some(1000.0)),
    ];
    for (shape, pace, total, dwell) in runs {
        for run in paced_runs(pace, total, dwell) {
            acc.add_run(shape, &run);
        }
    }
    let out = acc.finish();
    let cal = &out.calibration[TimeBin::of(NOON, &tz()).unwrap().index()];
    assert_eq!(cal.pooling, Pooling::Bin);
    assert!((cal.signal_delay_s - 18.0).abs() < 2.0, "{cal:?}");

    let floor = |shape| sum_over(&out, &acc, shape, 0.0, 2000.0, &|e| e.floor_s);
    // B gets about the lone delay back, all of it before its signal.
    assert!((floor(1) - cal.signal_delay_s).abs() < 2.0, "{}", floor(1));
    assert!((sum_over(&out, &acc, 1, 970.0, 1030.0, &|e| e.floor_s) - floor(1)).abs() < 1e-9);
    // C kept its delay; D is far-side.
    assert!(floor(2) < 2.0, "{}", floor(2));
    assert!(floor(3).abs() < 1e-12);
    // Without a floor, corrected time is the unflagged time: nothing else comes off.
    for e in out.edges.iter().filter(|e| e.shape == 3) {
        assert!((e.corrected_s - e.unflagged_s).abs() < 1e-12, "{e:?}");
    }
    // The dwell is gone from D's corrected time: about 2 s over the 20 m around its stop.
    let around = sum_over(&out, &acc, 3, 990.0, 1010.0, &|e| e.corrected_s);
    assert!((around - 2.0).abs() < 1.0, "{around}");
}

#[test]
fn floor_deficit_needs_passages() {
    let thin = Profile {
        passages: MIN_STOP_PASSAGES - 1,
        ..Profile::default()
    };
    assert!(floor_deficit(&thin, 20.0, 10.0).abs() < 1e-12);
    let flat = Profile {
        passages: MIN_STOP_PASSAGES,
        unflagged_s: [f64::from(MIN_STOP_PASSAGES); PROFILE_BINS],
    };
    // One second per bin everywhere: no delay at all, so all of it is missing.
    assert!((floor_deficit(&flat, 20.0, 10.0) - 10.0).abs() < 1e-9);
}

#[test]
fn signal_classes_index_and_fall_back() {
    assert_eq!(SIGNAL_CLASSES[signal_class("Secondary")], "Secondary");
    assert_eq!(signal_class("Nonsense"), SIGNAL_CLASSES.len() - 1);
}

#[test]
fn near_side_stops_know_their_signal_class() {
    let mut e = edges(100.0, 2000.0, vec![100.0, 500.0]);
    e.signal_classes = vec!["Secondary".to_owned(), "Primary".to_owned()];
    let model = ShapeModel::new(e, vec![80.0, 900.0]);
    assert_eq!(model.stops[0].class, StopClass::NearSide);
    assert_eq!(
        model.stops[0].signal_after_class,
        Some(signal_class("Secondary"))
    );
    assert_eq!(model.stops[1].signal_after_class, None);
    assert_eq!(model.lone_signals[0].class, signal_class("Primary"));
}

#[test]
fn a_thin_class_has_no_calibration_of_its_own() {
    let mut profiles = vec![Profile::default(); TimeBin::COUNT];
    profiles[TimeBin::of(NOON, &tz()).unwrap().index()].passages = MIN_CALIBRATION_PASSAGES - 1;
    let bin = TimeBin::of(NOON, &tz()).unwrap();
    assert!(calibrate_bin(&profiles, bin, Some(2)).is_none());
    let all = calibrate_bin(&profiles, bin, None).unwrap();
    assert_eq!((all.pooling, all.road_class), (Pooling::All, None));
}
