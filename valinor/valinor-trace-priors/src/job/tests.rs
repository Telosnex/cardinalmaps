//! The job end to end: synthetic sessions with planted priors, written through the phone's own
//! totals (`SessionTotals`) and the stored Parquet layout, then recovered (as the trial's
//! `plant.py` checks its estimator).

use core::num::NonZeroU8;
use std::collections::BTreeMap;
use std::path::Path;

use valinor_sif::speed_profile::{Curve, Grid, PeriodValues, Values};
use valinor_trace_report::{
    Cell, CellSize, ClassGroup, Control, ControlApproach, CurveRegion, DistrictIndex, EdgeDrive,
    HourOfWeek, Movement, Period, RoadClass, SessionTotals, TileId,
};

use super::*;
use crate::model::tests::planted_curve;
use crate::model::{HOURS, Prior};
use crate::read::tests::write_part;

#[test]
fn weeks_before() {
    let w = |t: &str| t.parse::<IsoWeek>().expect("week");
    assert_eq!(previous_week(w("2026-W48")), Some(w("2026-W47")));
    assert_eq!(previous_week(w("2021-W01")), Some(w("2020-W53")));
    assert_eq!(previous_week(w("2026-W01")), Some(w("2025-W52")));
    assert_eq!(previous_week(w("1970-W01")), None);
}

#[test]
fn checks_pass_when_no_worse() {
    let c = |new, current| Check {
        held_out_km: 100.0,
        new,
        current,
        current_published: None,
    };
    assert!(c(Some(0.1), Some(0.1)).passes());
    assert!(c(Some(0.1), Some(0.2)).passes());
    assert!(!c(Some(0.2), Some(0.1)).passes());
    assert!(c(Some(0.2), None).passes());
    assert!(c(None, None).passes());
    assert!(!c(None, None).ran());
}

/// `SplitMix64`: a small deterministic generator for synthetic sessions.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in [0, 1).
    fn unit(&mut self) -> f64 {
        #[expect(clippy::cast_precision_loss, reason = "53 bits, exact")]
        let (x, scale) = ((self.next() >> 11) as f64, (1u64 << 53) as f64);
        x / scale
    }

    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % u64::try_from(n).expect("small")).expect("small")
    }

    /// A standard normal draw (Box-Muller).
    fn normal(&mut self) -> f64 {
        let (u, v) = (self.unit().max(1e-300), self.unit());
        (-2.0 * u.ln()).sqrt() * (core::f64::consts::TAU * v).cos()
    }
}

/// The planted truth: three tiles near Seattle (the first reported by district), two arterial
/// classes each, and one district of the first tile much slower than the rest of it.
struct Planted {
    curve: [f64; HOURS],
    tiles: Vec<(TileId, bool)>,
    values: BTreeMap<(TileId, RoadClass), Prior>,
    slow_district: Cell,
    slow: Prior,
}

const fn prior(level: f64, depths: [f64; 3]) -> Prior {
    Prior { level, depths }
}

fn planted() -> Planted {
    let tile = |lon, lat| TileId::containing(lon, lat).expect("on the grid");
    let (t1, t2, t3) = (
        tile(-122.33, 47.6),
        tile(-122.1, 47.6),
        tile(-122.33, 47.85),
    );
    let values = BTreeMap::from([
        ((t1, RoadClass::Primary), prior(1.3, [0.4, 0.6, 0.2])),
        ((t1, RoadClass::Secondary), prior(1.2, [0.3, 0.5, 0.15])),
        ((t2, RoadClass::Primary), prior(1.1, [0.2, 0.3, 0.1])),
        ((t2, RoadClass::Secondary), prior(1.05, [0.1, 0.2, 0.05])),
        ((t3, RoadClass::Primary), prior(1.5, [0.5, 0.8, 0.3])),
        ((t3, RoadClass::Secondary), prior(1.4, [0.4, 0.6, 0.2])),
    ]);
    Planted {
        curve: planted_curve(),
        tiles: vec![(t1, true), (t2, false), (t3, false)],
        values,
        slow_district: Cell::District(t1, DistrictIndex::try_new(6).expect("district")),
        slow: prior(1.6, [0.4, 0.6, 0.2]),
    }
}

/// Writes synthetic sessions of the planted truth through the phone's own totals, one part per
/// table and week. Every session drives three 400 m edges (default speeds from 50 to 59 km/h)
/// in one cell, class, and hour, with log-normal noise per session (σ 0.25) and per edge
/// (σ 0.1); a share of sessions are pick-ups that crawl at 8 times their pace. Every session in
/// a tile approaches a signal and turns left, queueing 40 s in the first tile and 20 s elsewhere.
fn write_sessions(root: &Path, p: &Planted, sessions_per_week: usize, sigma: f64, pickups: f64) {
    let mut random = Random(7);
    let release = "2026-09-01".parse().expect("release");
    for w in 37..=48 {
        let week = IsoWeek::new(2026, w).expect("week");
        let (mut speed, mut control) = (Vec::new(), Vec::new());
        for _ in 0..sessions_per_week {
            let (tile, by_district) = p.tiles[random.below(p.tiles.len())];
            let class = [RoadClass::Primary, RoadClass::Secondary][random.below(2)];
            let cell = if by_district {
                let d = [3u8, 6, 9, 12][random.below(4)];
                Cell::District(tile, DistrictIndex::try_new(d).expect("district"))
            } else {
                Cell::Tile(tile)
            };
            let truth = if cell == p.slow_district && class == RoadClass::Primary {
                p.slow
            } else {
                p.values[&(tile, class)]
            };
            let hour = random.below(HOURS);
            // Mean 1: e^(σZ − σ²/2).
            let noise = (sigma * random.normal() - sigma * sigma / 2.0).exp();
            let mut ratio = truth.ratio(&p.curve, hour) * noise;
            if random.unit() < pickups {
                ratio *= 8.0;
            }
            let hour_of_week =
                HourOfWeek::try_new(u8::try_from(hour).expect("hour")).expect("hour");
            let mut totals = SessionTotals::new();
            for _ in 0..3 {
                let kph = 50 + u8::try_from(random.below(10)).expect("small");
                let default_s = 400.0 * 3.6 / f64::from(kph);
                let edge = (0.1 * random.normal() - 0.005).exp();
                totals
                    .add_drive(EdgeDrive {
                        cell,
                        class,
                        default_kph: NonZeroU8::new(kph).expect("nonzero"),
                        hour_of_week,
                        metres: 400.0,
                        moving_seconds: default_s * ratio * edge,
                    })
                    .expect("a drive");
            }
            totals
                .add_approach(ControlApproach {
                    cell: Cell::Tile(tile),
                    control: Control::Signal,
                    movement: Movement::Left,
                    hour_of_week,
                    queued_seconds: if tile == p.tiles[0].0 { 40.0 } else { 20.0 },
                })
                .expect("an approach");
            let upload = totals.finish(release).expect("an upload");
            speed.extend_from_slice(upload.speed_rows());
            control.extend_from_slice(upload.control_rows());
        }
        write_part(root, week, "aaaaaaaaaaaaaaaa", &speed);
        write_part(root, week, "bbbbbbbbbbbbbbbb", &control);
    }
}

fn config(root: &Path) -> JobConfig {
    JobConfig::new(root.to_owned(), "2026-11-29".parse().expect("date"))
}

fn grid_of(json: &str) -> Grid {
    SpeedProfile::from_json(json)
        .expect("reads back")
        .grid()
        .expect("a grid")
        .clone()
}

fn run_on(root: &Path) -> (JobOutput, Grid) {
    let out = run(&config(root)).expect("runs");
    let grid = grid_of(&out.json);
    (out, grid)
}

/// A cell's values as costing finds them.
fn values_at(grid: &Grid, cell: Cell, class: RoadClass) -> Prior {
    let v = grid
        .cell_values(cell, class)
        .or_else(|| grid.cell_values(Cell::Tile(cell.tile()), class))
        .or_else(|| grid.region_values(cell.curve_region(), class))
        .expect("values");
    let d = v.depths();
    prior(v.level(), [d.weekday_am, d.weekday_pm, d.weekend])
}

fn values(x: &Prior) -> Values {
    Values::new(
        x.level,
        PeriodValues {
            weekday_am: x.depths[0],
            weekday_pm: x.depths[1],
            weekend: x.depths[2],
        },
    )
    .expect("values")
}

/// The planted test's noise: 0.15 per session and 0.1 per edge, log-normal.
const SESSION_AND_EDGE_SIGMA: f64 = 0.180_277_563_773_199_47;

/// The standard normal distribution function, from `erfc` (Abramowitz and Stegun 7.1.26,
/// to 1.5e-7).
fn normal_cdf(x: f64) -> f64 {
    let z = x.abs() / core::f64::consts::SQRT_2;
    let t = 1.0 / (1.0 + 0.327_591_1 * z);
    let poly = t
        * (0.254_829_592
            + t * (-0.284_496_736
                + t * (1.421_413_741 + t * (-1.453_152_027 + t * 1.061_405_429))));
    let erfc = poly * (-z * z).exp();
    if x >= 0.0 {
        1.0 - erfc / 2.0
    } else {
        erfc / 2.0
    }
}

/// `E[max(1, X)]` for a log-normal `X` of mean `a` and log-sd `sigma`: the mean the phone's
/// censoring leaves.
fn censored_mean(a: f64, sigma: f64) -> f64 {
    let m = a.ln() - sigma * sigma / 2.0;
    // P(X < 1) + E[X; X ≥ 1].
    normal_cdf(-m / sigma) + a * normal_cdf((m + sigma * sigma) / sigma)
}

#[test]
fn censored_means() {
    assert!((normal_cdf(0.0) - 0.5).abs() < 1e-7);
    assert!((normal_cdf(1.96) - 0.975).abs() < 1e-4);
    assert!((SESSION_AND_EDGE_SIGMA - (0.15f64 * 0.15 + 0.01).sqrt()).abs() < 1e-15);
    // Far above 1, censoring doesn't bind; at 1, it raises the mean by about σ × 0.4.
    assert!((censored_mean(3.0, 0.18) - 3.0).abs() < 1e-6);
    let at_one = censored_mean(1.0, 0.18);
    assert!(at_one > 1.06 && at_one < 1.08, "{at_one}");
}

#[test]
fn planted_priors_are_recovered() {
    let p = planted();
    let dir = tempfile::tempdir().expect("tempdir");
    write_sessions(dir.path(), &p, 2000, 0.15, 0.02);
    let (out, grid) = run_on(dir.path());
    let region: CurveRegion = p.tiles[0].0.curve_region();
    let curve = grid
        .curve(region, ClassGroup::Arterial)
        .expect("the arterial curve")
        .values();
    // The weekend's peaks are shallow (depths 0.05 to 0.3), so its normalised curve is the
    // noisiest; weekdays are checked hour by hour, and every hour by the travel time it gives.
    let weekday: Vec<usize> = (24..6 * 24).collect();
    let curve_error = weekday
        .iter()
        .map(|&t| (curve[t] - p.curve[t]).abs())
        .sum::<f64>()
        / 120.0;
    assert!(curve_error < 0.06, "mean weekday curve error {curve_error}");
    for (&(tile, class), truth) in &p.values {
        // The first tile's own values are pulled by its slow district; its other districts
        // are checked instead.
        let cell = if tile == p.tiles[0].0 {
            Cell::District(tile, DistrictIndex::try_new(3).expect("district"))
        } else {
            Cell::Tile(tile)
        };
        let got = values_at(&grid, cell, class);
        // The phone censors every edge faster than its default to the default, so what the
        // job can recover is each hour's censored mean, not the planted ratio itself (they
        // differ where the planted ratio is near 1).
        let censored = |t| censored_mean(truth.ratio(&p.curve, t), SESSION_AND_EDGE_SIGMA);
        let rms = ((0..HOURS)
            .map(|t| (got.ratio(curve, t) / censored(t) - 1.0).powi(2))
            .sum::<f64>()
            / 168.0)
            .sqrt();
        assert!(
            rms < 0.04,
            "{cell} {class}: travel time off by {rms} (RMS), {got:?}"
        );
        // Where censoring hardly binds, the values themselves.
        if truth.level >= 1.3 {
            assert!(
                (got.level / truth.level - 1.0).abs() < 0.05,
                "{cell} {class}: {got:?} vs {truth:?}"
            );
            for d in 0..3 {
                assert!(
                    (got.depths[d] - truth.depths[d]).abs() < 0.12,
                    "{cell} {class}: {got:?} vs {truth:?}"
                );
            }
        }
    }
    // The slow district is written, and close to its own truth.
    let slow = grid
        .cell_values(p.slow_district, RoadClass::Primary)
        .expect("the slow district is written");
    assert!((slow.level() / p.slow.level - 1.0).abs() < 0.06, "{slow:?}");
    // Signals in the first tile queue twice as long as elsewhere: about 1.5 times the average
    // (a third of approaches at 40 s and the rest at 20 s), the others about 0.75.
    for (i, want) in [(0, 1.5), (1, 0.75), (2, 0.75)] {
        let m = grid
            .control_multipliers(p.tiles[i].0, Control::Signal, Movement::Left)
            .expect("multipliers");
        for period in Period::ALL {
            assert!((m.get(period) - want).abs() < 0.06, "tile {i}: {m:?}");
        }
    }
    // `k` was estimated, and the check ran with nothing to compare.
    let profile = SpeedProfile::from_json(&out.json).expect("reads");
    let source = profile.source().expect("a source");
    assert_eq!(source["k_km"]["tile"]["estimated"], true, "{source}");
    assert_eq!(source["k_km"]["district"]["estimated"], true, "{source}");
    assert!(out.check.ran() && out.check.passes(), "{:?}", out.check);
}

#[test]
fn pick_ups_barely_move_the_priors() {
    let p = planted();
    let (clean, noisy) = (
        tempfile::tempdir().expect("dir"),
        tempfile::tempdir().expect("dir"),
    );
    write_sessions(clean.path(), &p, 300, 0.25, 0.0);
    write_sessions(noisy.path(), &p, 300, 0.25, 0.02);
    let (_, clean_grid) = run_on(clean.path());
    let (_, noisy_grid) = run_on(noisy.path());
    let region = p.tiles[0].0.curve_region();
    // The week's mean travel time a cell's values give (level and depths trade off, so the
    // travel time is what is compared).
    let weekly = |g: &Grid, cell, class: RoadClass| {
        let curve = g
            .curve(region, class.group())
            .expect("a curve")
            .values()
            .to_owned();
        let v = values_at(g, cell, class);
        (0..HOURS).map(|t| v.ratio(&curve, t)).sum::<f64>() / 168.0
    };
    for &(tile, _) in &p.tiles {
        for class in [RoadClass::Primary, RoadClass::Secondary] {
            let cell = Cell::Tile(tile);
            let (x, y) = (
                weekly(&clean_grid, cell, class),
                weekly(&noisy_grid, cell, class),
            );
            // 2% of sessions at 8 times their pace would add about 14% to a mean.
            assert!((y / x - 1.0).abs() < 0.05, "{cell} {class}: {x} {y}");
        }
    }
}

#[test]
fn the_same_rows_give_the_same_file() {
    let p = planted();
    let dir = tempfile::tempdir().expect("tempdir");
    write_sessions(dir.path(), &p, 100, 0.25, 0.01);
    let (a, _) = run_on(dir.path());
    let (b, _) = run_on(dir.path());
    assert_eq!(a.json, b.json);
}

#[test]
fn a_worse_file_is_refused() {
    let p = planted();
    let dir = tempfile::tempdir().expect("tempdir");
    write_sessions(dir.path(), &p, 300, 0.25, 0.0);
    // The truth itself is in service: the new file can't beat it.
    let mut b = Grid::builder();
    let region = p.tiles[0].0.curve_region();
    b.insert_curve(
        region,
        ClassGroup::Arterial,
        Curve::new(&p.curve).expect("curve"),
    )
    .expect("new");
    for class in ClassGroup::Arterial.classes() {
        b.insert_region_values(region, *class, values(&prior(1.2, [0.3, 0.5, 0.1])))
            .expect("new");
    }
    for (&(tile, class), x) in &p.values {
        b.insert_cell_values(Cell::Tile(tile), class, values(x))
            .expect("new");
    }
    b.insert_cell_values(p.slow_district, RoadClass::Primary, values(&p.slow))
        .expect("new");
    let truth = SpeedProfile::from_grid(
        "2026-11-28".parse().expect("date"),
        None,
        None,
        b.build().expect("a grid"),
    );
    let mut c = config(dir.path());
    c.current = Some(truth);
    let out = run(&c).expect("runs");
    assert!(out.check.ran(), "{:?}", out.check);
    assert!(!out.check.passes(), "{:?}", out.check);
    // A file in service that knows no traffic (the seed's default classes) is beaten.
    c.current = Some(crate::seed::tests::v2_seattle());
    let out = run(&c).expect("runs");
    assert!(out.check.passes(), "{:?}", out.check);
}

#[test]
fn refuses_rows_from_after_the_run_date() {
    let dir = tempfile::tempdir().expect("tempdir");
    let week = |t: &str| t.parse::<IsoWeek>().expect("week");
    write_part::<SpeedRow>(dir.path(), week("2026-W49"), "aaaaaaaaaaaaaaaa", &[]);
    assert!(matches!(
        run(&config(dir.path())),
        Err(JobError::FutureWeek { .. })
    ));
    // Weeks past the retention are left out, and no rows at all and no seed is nothing to
    // write.
    let dir = tempfile::tempdir().expect("tempdir");
    write_part::<SpeedRow>(dir.path(), week("2024-W49"), "aaaaaaaaaaaaaaaa", &[]);
    assert!(matches!(
        run(&config(dir.path())),
        Err(JobError::Grid(GridProblem::NoCurves))
    ));
}

#[test]
fn a_seed_alone_makes_a_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let week = "2026-W48".parse().expect("week");
    write_part::<SpeedRow>(dir.path(), week, "aaaaaaaaaaaaaaaa", &[]);
    let mut c = config(dir.path());
    c.seeds = vec![("seattle.json".to_owned(), crate::seed::tests::v2_seattle())];
    let out = run(&c).expect("runs");
    insta::assert_snapshot!("seed_alone", out.json);
    let seattle = Cell::containing(-122.33, 47.6, CellSize::Tile).expect("on the grid");
    let grid = grid_of(&out.json);
    let primary = values_at(&grid, seattle, RoadClass::Primary);
    assert!((primary.depths[1] - 0.5).abs() < 0.01, "{primary:?}");
    assert!(!out.check.ran());
}

#[test]
fn rows_are_counted_by_release() {
    use valinor_trace_report::storage::Released;
    use valinor_trace_report::{DefaultKph, PaceBin};
    let dir = tempfile::tempdir().expect("tempdir");
    let row = SpeedRow {
        cell: Cell::containing(-122.33, 47.6, CellSize::Tile).expect("on the grid"),
        class: RoadClass::Primary,
        default_kph: DefaultKph::try_new(56).expect("a speed"),
        // Tuesday, not a held-out day of 2026-W46.
        hour_of_week: HourOfWeek::try_new(2 * 24 + 8).expect("hour"),
        // 1000 m at 56 km/h is 64.3 s: 90 s is 1.4.
        pace_bin: PaceBin::try_new(2).expect("bin"),
        metres: 1000,
        seconds: 90,
    };
    let rows: Vec<Released<SpeedRow>> = ["2026-10-01", "2026-11-11", "2026-11-11"]
        .into_iter()
        .map(|r| Released {
            routing_release: r.parse().expect("release"),
            row,
        })
        .collect();
    let week = "2026-W46".parse().expect("week");
    crate::read::tests::write_released(dir.path(), week, "aaaaaaaaaaaaaaaa", &rows);
    let mut c = config(dir.path());
    c.seeds = vec![("seattle.json".to_owned(), crate::seed::tests::v2_seattle())];
    let out = run(&c).expect("runs");
    let profile = SpeedProfile::from_json(&out.json).expect("reads");
    let releases = &profile.source().expect("a source")["routing_releases"];
    assert_eq!(
        *releases,
        serde_json::json!({
            "2026-10-01": {"accepted": 1, "refused": 0},
            "2026-11-11": {"accepted": 2, "refused": 0},
        })
    );
}

#[test]
fn a_small_file() {
    // One tile, one class, a few weeks of sessions: small enough to read whole.
    let p = planted();
    let small = Planted {
        tiles: vec![(p.tiles[1].0, false)],
        ..p
    };
    let dir = tempfile::tempdir().expect("tempdir");
    write_sessions(dir.path(), &small, 40, 0.25, 0.0);
    let out = run(&config(dir.path())).expect("runs");
    insta::assert_snapshot!("small_file", out.json);
}
