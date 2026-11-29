use std::path::PathBuf;

use super::*;

/// A feed with one bus trip, `t1`, north along the prime meridian from the equator, with stops
/// `a` to `d` 0.003 degrees (333 m) apart.
fn write_feed(dir: &Path) -> PathBuf {
    let files = [
        ("routes.txt", "route_id,route_type\nbus,3\nrail,0\n"),
        (
            "trips.txt",
            "route_id,service_id,trip_id,shape_id\nbus,wk,t1,s1\nrail,wk,r1,\n",
        ),
        (
            "stop_times.txt",
            "trip_id,arrival_time,departure_time,stop_id,stop_sequence,shape_dist_traveled\n\
             t1,08:00:00,08:00:00,a,1,0\nt1,08:01:00,08:01:00,b,2,1093.6\n\
             t1,08:02:00,08:02:00,c,3,2187.2\nt1,08:03:00,08:03:00,d,4,3280.8\n",
        ),
        (
            "shapes.txt",
            "shape_id,shape_pt_lat,shape_pt_lon,shape_pt_sequence,shape_dist_traveled\n\
             s1,0,0,1,0\ns1,0.01,0,2,3645.3\n",
        ),
        (
            "stops.txt",
            "stop_id,stop_lat,stop_lon\na,0,0\nb,0.003,0\nc,0.006,0\nd,0.009,0\n",
        ),
        (
            "calendar.txt",
            "service_id,monday,tuesday,wednesday,thursday,friday,saturday,sunday,start_date,\
             end_date\nwk,1,1,1,1,1,1,1,20260901,20261231\n",
        ),
    ];
    for (name, body) in files {
        std::fs::write(dir.join(name), body).unwrap();
    }
    dir.to_path_buf()
}

/// How a synthetic feed labels a bus standing at a stop.
#[derive(Clone, Copy)]
enum Style {
    /// The spec: `STOPPED_AT` names the stop the bus is at.
    Spec,
    /// King County Metro: the sequence names the next stop, even when stopped.
    NextStop,
    /// The spec's numbering, but `STOPPED_AT` set on every report, moving or not.
    Geofence,
}

/// 100 runs of `t1`, each moving (111 m per 15 s report) and standing three reports at `b`
/// and at `c`, with one duplicate fetch per run and one row without a timestamp.
fn rows(style: Style) -> Vec<RawRow> {
    // (latitude, standing at stop index), stops being a=0 .. d=3.
    let path: [(f64, Option<u32>); 10] = [
        (0.001, None),
        (0.002, None),
        (0.003, Some(1)),
        (0.003, Some(1)),
        (0.003, Some(1)),
        (0.004, None),
        (0.005, None),
        (0.006, Some(2)),
        (0.006, Some(2)),
        (0.006, Some(2)),
    ];
    let mut out = Vec::new();
    for v in 0..100 {
        for (i, &(lat, at)) in path.iter().enumerate() {
            let ts = 1_790_000_000 + v * 10_000 + 15 * i64::try_from(i).unwrap();
            // The next stop's sequence (1-based): the stop after the bus's position.
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "a small stop index"
            )]
            let next = (lat / 0.003).floor() as u32 + 2;
            let (seq, status) = match (style, at) {
                (Style::Spec | Style::Geofence, Some(k)) => (k + 1, Some(STOPPED_AT)),
                (Style::NextStop, Some(k)) => (k + 2, Some(STOPPED_AT)),
                (Style::Geofence, None) => (next, Some(STOPPED_AT)),
                (_, None) => (next, None),
            };
            let row = RawRow {
                vehicle_id: Some(format!("v{v}")),
                trip_id: Some("t1".to_owned()),
                start_date: Some("20261005".to_owned()),
                route_id: Some("bus".to_owned()),
                stop_id: None,
                timestamp: Some(ts),
                fetch_timestamp: Some(ts + 30),
                lnglat: Some((0.0, lat)),
                stop_sequence: Some(seq),
                status,
                speed: None,
                bearing: None,
            };
            if i == 0 {
                out.push(RawRow {
                    fetch_timestamp: Some(ts + 50),
                    ..row.clone()
                });
                out.push(RawRow {
                    timestamp: None,
                    ..row.clone()
                });
            }
            out.push(row);
        }
    }
    out
}

fn profile(style: Style) -> FeedProfile {
    let dir = tempfile::tempdir().unwrap();
    let set = FeedSet::read(&[write_feed(dir.path())]).unwrap();
    let mut profiler = Profiler::new(&set);
    profiler.add_day("2026-10-05", &rows(style));
    profiler.finish()
}

#[test]
fn finds_the_spec_convention_and_trusts_a_clean_flag() {
    let p = profile(Style::Spec);
    assert_eq!(p.conventions.stopped_at_stop, StoppedAtStop::Named);
    assert_eq!(p.conventions.dwell, Dwell::StatusFlag);
    let d = &p.measurements.stop_distances["stopped_at"];
    assert!(d.to_named_m.unwrap().p50 < 1.0);
    assert!(d.to_previous_m.unwrap().p50 > 300.0);
    let f = &p.measurements.flags;
    // The middle report of each three-report stand is the stationary one.
    assert_eq!(f.stationary_at_stop, 200);
    assert!((f.stationary_flagged - 1.0).abs() < 1e-12);
    assert!(f.moving > 0 && f.moving_flagged == 0.0);
}

#[test]
fn finds_the_next_stop_convention() {
    let p = profile(Style::NextStop);
    assert_eq!(p.conventions.stopped_at_stop, StoppedAtStop::Previous);
    assert_eq!(p.conventions.dwell, Dwell::StatusFlag);
}

#[test]
fn a_flag_set_on_moving_buses_is_not_dwell() {
    let p = profile(Style::Geofence);
    assert_eq!(p.conventions.stopped_at_stop, StoppedAtStop::Named);
    assert_eq!(p.conventions.dwell, Dwell::StopZone(StopZone::default()));
    assert!((p.measurements.flags.moving_flagged - 1.0).abs() < 1e-12);
}

#[test]
#[expect(
    clippy::float_cmp,
    reason = "shares of whole counts that are exactly 0 or 1"
)]
fn measures_reports_intervals_and_the_join() {
    let p = profile(Style::Spec);
    let m = &p.measurements;
    assert_eq!(m.rows, 100 * 12);
    assert_eq!(m.incomplete, 100);
    assert_eq!(m.incomplete_lacking["timestamp"], 100);
    assert!((m.duplicate_share - 100.0 / 1100.0).abs() < 1e-12);
    assert_eq!(m.reports, 1000);
    assert_eq!(m.intervals.mode_s, Some(15));
    assert!((m.intervals.share_11_20s - 1.0).abs() < 1e-12);
    // The duplicate came later; the first fetch is the report.
    assert_eq!(m.age_s.unwrap().p50, 30.0);
    assert!(m.coverage.trip_id == 1.0 && m.coverage.speed == 0.0);
    // Two repeats in each stand of three, over nine pairs per run.
    assert!((m.repeated_fix_share - 4.0 / 9.0).abs() < 1e-12);
    let j = &m.joins[0];
    assert_eq!(j.trip_ids, 1);
    assert!(j.in_static == 1.0 && j.bus_with_shape == 1.0 && j.service_runs == Some(1.0));
    assert_eq!(m.report_route_types.get(&3), Some(&1000));
    let st = &m.static_feed;
    assert_eq!(st.dist_unit.as_deref(), Some("feet"));
    assert!(st.stop_times_with_dist == 1.0 && st.shapes_with_dist == 1.0);
    assert_eq!(st.route_types.get(&0), Some(&1));
}

#[test]
fn a_profile_round_trips_and_stages_read_only_its_conventions() {
    let dir = tempfile::tempdir().unwrap();
    let p = profile(Style::NextStop);
    let path = dir.path().join("feed_profile.json");
    std::fs::write(&path, serde_json::to_string_pretty(&p).unwrap()).unwrap();
    assert_eq!(read_conventions(&path).unwrap(), p.conventions);
    let back: FeedProfile = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(back.conventions, p.conventions);

    // A hand-written profile needs only the version and conventions.
    std::fs::write(
        &path,
        r#"{"version": 1, "conventions": {"stopped_at_stop": "named",
            "dwell": {"method": "stop_zone", "before_m": 20, "after_m": 40,
                      "max_speed_mps": 0.5}}}"#,
    )
    .unwrap();
    assert_eq!(
        read_conventions(&path).unwrap(),
        Conventions {
            stopped_at_stop: StoppedAtStop::Named,
            dwell: Dwell::StopZone(StopZone {
                before_m: 20.0,
                after_m: 40.0,
                max_speed_mps: 0.5
            }),
        }
    );
    std::fs::write(
        &path,
        r#"{"version": 2, "conventions": {"stopped_at_stop": "named",
            "dwell": {"method": "status_flag"}}}"#,
    )
    .unwrap();
    assert!(matches!(
        read_conventions(&path),
        Err(FeedProfileError::Version { found: 2 })
    ));
    std::fs::write(&path, "{}").unwrap();
    assert!(matches!(
        read_conventions(&path),
        Err(FeedProfileError::Parse { .. })
    ));
}

fn distances(n: u64, named: f64, previous: f64) -> StopDistances {
    let q = |p50| Quantiles {
        n,
        p50,
        ..Quantiles::default()
    };
    StopDistances {
        reports: n,
        to_named_m: Some(q(named)),
        to_previous_m: Some(q(previous)),
        stop_id_is_named: None,
        stop_id_is_previous: None,
    }
}

#[test]
fn the_stop_convention_needs_contrast_and_numbers() {
    let found = |d: &StopDistances| match infer_stopped_at_stop(Some(d)) {
        Inference::Found(c, _) => Some(c),
        Inference::Unknown(_) => None,
    };
    assert_eq!(
        found(&distances(1000, 13.0, 354.0)),
        Some(StoppedAtStop::Named)
    );
    assert_eq!(
        found(&distances(1000, 354.0, 13.0)),
        Some(StoppedAtStop::Previous)
    );
    // Exactly the contrast is enough; less isn't.
    assert_eq!(
        found(&distances(1000, 10.0, 30.0)),
        Some(StoppedAtStop::Named)
    );
    assert_eq!(found(&distances(1000, 10.0, 29.0)), None);
    assert_eq!(found(&distances(199, 13.0, 354.0)), None);
    assert!(matches!(infer_stopped_at_stop(None), Inference::Unknown(_)));
    let mut d = distances(1000, 13.0, 354.0);
    d.to_previous_m = None;
    assert_eq!(found(&d), None);
}

#[test]
fn units_of_shape_dist_traveled() {
    assert_eq!(infer_dist_unit(1.02), Some("meters"));
    assert_eq!(infer_dist_unit(3.3), Some("feet"));
    assert_eq!(infer_dist_unit(0.00098), Some("kilometers"));
    assert_eq!(infer_dist_unit(0.00062), Some("miles"));
    assert_eq!(infer_dist_unit(2.0), None);
}

#[test]
fn the_flag_stands_for_dwell_only_when_it_catches_standing_and_spares_moving() {
    let mut m = Measurements::default();
    assert!(
        matches!(infer_dwell(&m).0, Dwell::StopZone(_)),
        "no STOPPED_AT"
    );
    m.status_counts.insert("stopped_at".to_owned(), 10);
    assert!(
        matches!(infer_dwell(&m).0, Dwell::StopZone(_)),
        "nothing to check"
    );
    m.flags = FlagCheck {
        stationary_at_stop: 100,
        stationary_flagged: 0.93,
        moving: 100,
        moving_flagged: 0.045,
        ..FlagCheck::default()
    };
    assert_eq!(infer_dwell(&m).0, Dwell::StatusFlag);
    m.flags.moving_flagged = 0.33;
    assert!(
        matches!(infer_dwell(&m).0, Dwell::StopZone(_)),
        "a geofence"
    );
    m.flags.moving_flagged = 0.01;
    m.flags.stationary_flagged = 0.4;
    assert!(
        matches!(infer_dwell(&m).0, Dwell::StopZone(_)),
        "misses standing"
    );
}

#[test]
fn quantiles_and_histograms() {
    let mut v = vec![5.0, 1.0, 3.0, 2.0, 4.0];
    let q = Quantiles::of(&mut v).unwrap();
    assert_eq!((q.n, q.p10, q.p50, q.p90), (5, 1.0, 3.0, 5.0));
    assert!(Quantiles::of(&mut []).is_none());
    let mut h = Histogram::new(0, 10);
    for x in [1, 1, 2, 15, -3] {
        h.add(x);
    }
    // Out of range values clamp to the ends.
    assert_eq!(h.mode(), Some(1));
    assert_eq!(h.quantile(0.0), Some(0));
    assert_eq!(h.quantile(1.0), Some(10));
    assert!((h.share(1, 2) - 0.6).abs() < 1e-12);
    assert_eq!(Histogram::new(0, 5).quantile(0.5), None);
    assert_eq!(Histogram::new(0, 5).mode(), None);
}
