//! `control-scales`: per-approach scales on costing's control-delay table, from bus passages
//! ([`valinor_traffic::control_scales`] has the estimate), written as the sidecar
//! `valinor-server --control-scales` loads (`valinor_sif::control_scales`), as a CSV for the
//! running inputs (`eval/stops/running_inputs.py --control-scales`), and with a report of the
//! out-of-sample choice of shrinkage.
//!
//! Inputs are the ones the running inputs take, so the delays the scales are fitted against
//! are the ones the running inputs take out: `match-shapes`' `shape_edges.csv`, the default
//! speeds (`bus_edge_speeds.csv`), `control-facts`' classification, and the fitted table
//! (`control_delays_F_d.csv`, checked against costing's `CONTROL_DELAYS`); and `passages`'
//! stretches and passages (`--units stretch`).

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufWriter, Write as _};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow, bail};
use arrow_array::cast::AsArray;
use arrow_array::types::{Float64Type, Int32Type, Int64Type, UInt8Type, UInt32Type};
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use parquet::arrow::ProjectionMask;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use serde::Deserialize;
use valhalla_graphtile::graph_tile::GraphTile;
use valhalla_graphtile::tile_provider::{DirectoryGraphTileProvider, GraphTileProvider};
use valhalla_graphtile::{Access, GraphId};
use valinor_sif::ControlScales;
use valinor_sif::control_delay::{
    Approach, CONTROL_DELAYS, Control, ControlledMovement, DelaySlot, Movement,
};
use valinor_sif::control_scales::{FORMAT, SLOT_NAMES, VERSION};
use valinor_traffic::control_scales::{
    Cell, Half, SLOTS, TIMED_SLOTS, fit, floor_s, score, timed_slot,
};
use valinor_traffic::shape_edges::read_shape_edges;
use valinor_traffic::stop_effects::StopSeconds;

/// What the subcommand reads and writes.
pub(crate) struct Options<'a> {
    pub tiles: &'a Path,
    pub shape_edges: &'a Path,
    pub bus_edge_speeds: &'a Path,
    pub control_facts: &'a Path,
    pub control_delays: &'a Path,
    pub passages: &'a Path,
    pub time_zone: &'a str,
    pub exclude_dates: &'a [Date],
    pub shrinkage: Option<f64>,
    pub out: &'a Path,
}

/// Shrinkage weights (passages) tried out of sample.
const SHRINKAGE_GRID: [f64; 8] = [0.0, 1.0, 3.0, 10.0, 30.0, 100.0, 300.0, 1000.0];
/// Passages a cell needs in each half to be scored.
const MIN_SCORED_PASSAGES: u32 = 10;
/// How far the CSV's table may be from costing's, in seconds.
const MAX_TABLE_DIFFERENCE_S: f64 = 0.15;
/// The table's parts of the day, as the CSV names them.
const PARTS: [&str; 5] = ["night", "am_peak", "midday", "pm_peak", "evening"];

#[derive(Deserialize)]
struct FactRow {
    shape_id: String,
    seq: u32,
    edge_id: u64,
    control: String,
    approach: String,
    movement: String,
}

#[derive(Deserialize)]
struct DelayRow {
    slot: String,
    group: String,
    delay_s: f64,
}

#[derive(Deserialize)]
struct SpeedRow {
    edge_id: u64,
    speed_kph: f64,
}

/// The table group (`control_delays_F_d.csv`'s names) and costing's classification for a
/// control-facts row; `end` and `unknown` movements count as straight on, as in fitting.
fn group_of(row: &FactRow) -> anyhow::Result<(String, ControlledMovement)> {
    let movement = match row.movement.as_str() {
        "straight" | "end" | "unknown" => Movement::Straight,
        "right" => Movement::Right,
        "left" => Movement::Left,
        "reverse" => Movement::Reverse,
        other => bail!("unknown movement {other:?}"),
    };
    let approach = match row.approach.as_str() {
        "major_across_minor" => Approach::MajorAcrossMinor,
        "major_across_major" => Approach::MajorAcrossMajor,
        "minor" => Approach::Minor,
        other => bail!("unknown approach {other:?}"),
    };
    let (control, name) = match row.control.as_str() {
        "signal" => {
            let a = match approach {
                Approach::Minor => "minor",
                Approach::MajorAcrossMajor => "major_xmajor",
                Approach::MajorAcrossMinor => "major_xminor",
            };
            let m = match movement {
                Movement::Straight => "straight",
                Movement::Right => "right",
                Movement::Left | Movement::Reverse => "left",
            };
            (Control::Signal, format!("signal_{a}_{m}"))
        }
        "stop_sign" => {
            let a = if approach == Approach::Minor {
                "minor"
            } else {
                "major"
            };
            let m = if movement == Movement::Straight {
                "straight"
            } else {
                "turn"
            };
            (Control::StopSign, format!("stop_sign_{a}_{m}"))
        }
        other => bail!("unknown control {other:?}"),
    };
    Ok((
        name,
        ControlledMovement {
            control,
            approach,
            movement,
        },
    ))
}

/// The fitted table, by group and part of the day, checked against costing's.
fn read_delays(
    path: &Path,
    facts: &[(FactRow, String, ControlledMovement)],
) -> anyhow::Result<HashMap<String, [f64; 5]>> {
    let mut table: HashMap<String, [Option<f64>; 5]> = HashMap::new();
    for row in csv::Reader::from_path(path)
        .with_context(|| format!("reading {}", path.display()))?
        .deserialize()
    {
        let row: DelayRow = row.with_context(|| format!("reading {}", path.display()))?;
        if let Some(p) = PARTS.iter().position(|&p| p == row.slot) {
            table.entry(row.group).or_default()[p] = Some(row.delay_s);
        }
    }
    let mut out = HashMap::new();
    for (group, parts) in table {
        let mut d = [0.0; 5];
        for (p, v) in parts.iter().enumerate() {
            d[p] =
                v.ok_or_else(|| anyhow!("{}: no {} delay for {group}", path.display(), PARTS[p]))?;
        }
        out.insert(group, d);
    }
    // Costing charges its own copy of the table, to a tenth of a second (a few entries are cut
    // rather than rounded, by up to 0.12 s): the two must agree to that.
    let slots = [
        DelaySlot::Night,
        DelaySlot::AmPeak,
        DelaySlot::Midday,
        DelaySlot::PmPeak,
        DelaySlot::Evening,
    ];
    for (_, group, m) in facts {
        let d = out
            .get(group)
            .ok_or_else(|| anyhow!("{}: no group {group}", path.display()))?;
        for (p, &slot) in slots.iter().enumerate() {
            let costing = f64::from(CONTROL_DELAYS.get(slot, *m));
            if (costing - d[p]).abs() > MAX_TABLE_DIFFERENCE_S {
                bail!(
                    "{}: {group} {} is {} s, costing's table has {costing} s",
                    path.display(),
                    PARTS[p],
                    d[p]
                );
            }
        }
    }
    Ok(out)
}

/// A column of a batch, or an error naming the file.
macro_rules! column {
    ($batch:expr, $path:expr, $name:literal, $as:ident :: <$t:ty>) => {
        $batch
            .column_by_name($name)
            .and_then(|c| c.$as::<$t>())
            .ok_or_else(|| anyhow!("{}: no {} column of the right type", $path.display(), $name))?
    };
}

/// A stretch the scales are fitted on.
struct Stretch {
    /// Seconds of the scheduled stops on it.
    stop_s: f64,
    /// The running floor, seconds.
    floor_s: f64,
    /// Its controls: (approach index, table group).
    controls: Vec<(usize, String)>,
}

#[expect(clippy::too_many_lines, reason = "the subcommand's steps in order")]
pub(crate) fn run(o: &Options<'_>) -> anyhow::Result<()> {
    std::fs::create_dir_all(o.out).with_context(|| format!("creating {}", o.out.display()))?;
    let tz = TimeZone::get(o.time_zone).with_context(|| format!("time zone {}", o.time_zone))?;

    // Controls along shapes, and the approaches.
    let mut facts = Vec::new();
    for row in csv::Reader::from_path(o.control_facts)
        .with_context(|| format!("reading {}", o.control_facts.display()))?
        .deserialize()
    {
        let row: FactRow = row.with_context(|| format!("reading {}", o.control_facts.display()))?;
        let (group, m) =
            group_of(&row).with_context(|| format!("{} seq {}", row.shape_id, row.seq))?;
        facts.push((row, group, m));
    }
    let delays = read_delays(o.control_delays, &facts)?;
    let mut approach_ids: Vec<u64> = facts.iter().map(|(r, ..)| r.edge_id).collect();
    approach_ids.sort_unstable();
    approach_ids.dedup();
    let approach_index: HashMap<u64, usize> = approach_ids
        .iter()
        .enumerate()
        .map(|(i, &e)| (e, i))
        .collect();
    let mut facts_by_shape: HashMap<&str, Vec<(u32, usize, &str)>> = HashMap::new();
    for (row, group, _) in &facts {
        facts_by_shape
            .entry(row.shape_id.as_str())
            .or_default()
            .push((row.seq, approach_index[&row.edge_id], group.as_str()));
    }

    // Default speeds, and shapes' edges, for the floor.
    let mut speeds: HashMap<u64, f64> = HashMap::new();
    for row in csv::Reader::from_path(o.bus_edge_speeds)
        .with_context(|| format!("reading {}", o.bus_edge_speeds.display()))?
        .deserialize()
    {
        let row: SpeedRow =
            row.with_context(|| format!("reading {}", o.bus_edge_speeds.display()))?;
        speeds.insert(row.edge_id, row.speed_kph);
    }
    let shapes = read_shape_edges(o.shape_edges).context("reading shape edges")?;

    // Stretches (not motorway: mainline motorway takes its own model).
    let measured = StopSeconds::MEASURED;
    let path = o.passages.join("stretches.parquet");
    let file = File::open(&path).with_context(|| format!("opening {}", path.display()))?;
    let builder = ParquetRecordBatchReaderBuilder::try_new(file)?;
    let mut stretches: HashMap<u32, Stretch> = HashMap::new();
    let (mut motorway, mut no_speed) = (0u32, 0u32);
    for batch in builder.build()? {
        let batch = batch?;
        let id = column!(batch, path, "stretch_id", as_primitive_opt::<UInt32Type>);
        let shape = column!(batch, path, "shape_id", as_string_opt::<i32>);
        let first = column!(batch, path, "first_seq", as_primitive_opt::<UInt32Type>);
        let last = column!(batch, path, "last_seq", as_primitive_opt::<UInt32Type>);
        let class = column!(batch, path, "road_class", as_string_opt::<i32>);
        let counts = [
            column!(
                batch,
                path,
                "stops_mid_block",
                as_primitive_opt::<UInt32Type>
            ),
            column!(
                batch,
                path,
                "stops_far_side",
                as_primitive_opt::<UInt32Type>
            ),
            column!(
                batch,
                path,
                "stops_near_side",
                as_primitive_opt::<UInt32Type>
            ),
            column!(batch, path, "stops_both", as_primitive_opt::<UInt32Type>),
            column!(batch, path, "stops_other", as_primitive_opt::<UInt32Type>),
        ];
        let per_stop = [
            measured.mid_block,
            measured.far_side,
            measured.near_side,
            measured.both,
            measured.other,
        ];
        for i in 0..batch.num_rows() {
            if class.value(i) == "Motorway" {
                motorway += 1;
                continue;
            }
            let shape_id = shape.value(i);
            let (a, b) = (first.value(i), last.value(i));
            let Some(on_shape) = shapes.get(shape_id) else {
                bail!(
                    "stretch {} is on shape {shape_id}, which shape_edges.csv doesn't have",
                    id.value(i)
                );
            };
            let mut default_s = 0.0;
            let mut missing = false;
            for e in on_shape.edges.iter().filter(|e| (a..=b).contains(&e.seq)) {
                match speeds.get(&e.edge_id) {
                    Some(&kph) if kph > 0.0 => default_s += (e.end_m - e.start_m) * 3.6 / kph,
                    _ => missing = true,
                }
            }
            if missing || default_s <= 0.0 {
                no_speed += 1;
                continue;
            }
            let stop_s = counts
                .iter()
                .zip(per_stop)
                .map(|(c, s)| f64::from(c.value(i)) * s)
                .sum();
            let controls = facts_by_shape
                .get(shape_id)
                .map(|f| {
                    f.iter()
                        .filter(|(seq, ..)| (a..=b).contains(seq))
                        .map(|&(_, approach, group)| (approach, group.to_owned()))
                        .collect()
                })
                .unwrap_or_default();
            stretches.insert(
                id.value(i),
                Stretch {
                    stop_s,
                    floor_s: floor_s(default_s),
                    controls,
                },
            );
        }
    }
    tracing::info!(
        "{} stretches to fit on ({motorway} motorway and {no_speed} without default speeds left \
         out); {} approaches",
        stretches.len(),
        approach_ids.len()
    );

    // Passages, by stretch, timed slot, and week parity.
    let mut by_cell: HashMap<(u32, usize), ([u32; 2], [f64; 2])> = HashMap::new();
    let monday = Date::constant(1970, 1, 5);
    let mut days = std::fs::read_dir(o.passages.join("passages"))
        .with_context(|| format!("listing {}", o.passages.join("passages").display()))?
        .map(|e| e.map(|e| e.path()))
        .collect::<Result<Vec<PathBuf>, _>>()?;
    days.retain(|p| p.extension().is_some_and(|x| x == "parquet"));
    days.sort();
    let (mut read, mut excluded) = (0u64, 0u64);
    for day in &days {
        let file = File::open(day).with_context(|| format!("opening {}", day.display()))?;
        let builder = ParquetRecordBatchReaderBuilder::try_new(file)?;
        let mask = ProjectionMask::columns(
            builder.parquet_schema(),
            [
                "stretch_id",
                "enter_ts",
                "crossing_s",
                "unflagged_s",
                "local_weekday",
                "local_hour",
            ],
        );
        for batch in builder.with_projection(mask).build()? {
            let batch = batch?;
            let id = column!(batch, day, "stretch_id", as_primitive_opt::<UInt32Type>);
            let enter = column!(batch, day, "enter_ts", as_primitive_opt::<Int64Type>);
            let crossing = column!(batch, day, "crossing_s", as_primitive_opt::<Int32Type>);
            let unflagged = column!(batch, day, "unflagged_s", as_primitive_opt::<Float64Type>);
            let weekday = column!(batch, day, "local_weekday", as_primitive_opt::<UInt8Type>);
            let hour = column!(batch, day, "local_hour", as_primitive_opt::<UInt8Type>);
            for i in 0..batch.num_rows() {
                let Some(s) = stretches.get(&id.value(i)) else {
                    continue;
                };
                read += 1;
                // The local date of the midpoint, as `passages` takes its weekday and hour.
                let mid = enter.value(i) + i64::from(crossing.value(i)) / 2;
                let date = Timestamp::from_second(mid)?.to_zoned(tz.clone()).date();
                if o.exclude_dates.contains(&date) {
                    excluded += 1;
                    continue;
                }
                let weeks = (date - monday).get_days().div_euclid(7);
                let half = usize::from(weeks.rem_euclid(2) == 1);
                let slot = timed_slot(weekday.value(i) >= 6, hour.value(i));
                let e = by_cell.entry((id.value(i), slot)).or_default();
                e.0[half] += 1;
                e.1[half] += unflagged.value(i) - s.stop_s;
            }
        }
    }
    tracing::info!(
        "{read} passages of those stretches in {} days; {excluded} on excluded dates",
        days.len()
    );

    let mut keys: Vec<(u32, usize)> = by_cell.keys().copied().collect();
    keys.sort_unstable();
    let cells: Vec<Cell> = keys
        .iter()
        .map(|&(stretch, slot)| {
            let s = &stretches[&stretch];
            let (n, sum_s) = by_cell[&(stretch, slot)];
            Cell {
                slot,
                n,
                sum_s,
                floor_s: s.floor_s,
                controls: s
                    .controls
                    .iter()
                    .map(|(a, g)| (*a, delays[g][part_of_day_of(slot)]))
                    .collect(),
            }
        })
        .collect();

    // Shrinkage, out of sample.
    let mut report = String::new();
    writeln!(
        report,
        "control-scales: {} cells ({} stretches x slots); scored on cells with delays and >= \
         {MIN_SCORED_PASSAGES} passages in each half (even and odd weeks), weighted by the \
         smaller half",
        cells.len(),
        stretches.len()
    )?;
    writeln!(
        report,
        "columns: fit on even weeks scored on odd / fit on odd scored on even; rmse and mean of \
         (charged - borne) delay; sum R / sum B - 1 and mean |R/B - 1| with R = max(B - \
         charged, floor) + charged; share of the table's delay charged"
    )?;
    let n_approaches = approach_ids.len();
    let line = |label: &str,
                a: [f64; SLOTS],
                b: [f64; SLOTS],
                fa: Option<Vec<[f64; SLOTS]>>,
                fb: Option<Vec<[f64; SLOTS]>>| {
        let fa = fa.unwrap_or_else(|| vec![a; n_approaches]);
        let fb = fb.unwrap_or_else(|| vec![b; n_approaches]);
        let (x, y) = (
            score(&cells, &fa, Half::Odd, MIN_SCORED_PASSAGES),
            score(&cells, &fb, Half::Even, MIN_SCORED_PASSAGES),
        );
        let text = format!(
            "  {label:<22} rmse {:5.2} / {:5.2} s  mean {:+5.2} / {:+5.2} s  sumR/sumB-1 {:+6.2}% / \
             {:+6.2}%  |e| {:5.2}% / {:5.2}%  kept {:5.1}% / {:5.1}%",
            x.rmse_s,
            y.rmse_s,
            x.mean_error_s,
            y.mean_error_s,
            100.0 * x.excess,
            100.0 * y.excess,
            100.0 * x.mean_abs_error,
            100.0 * y.mean_abs_error,
            100.0 * x.delay_kept,
            100.0 * y.delay_kept
        );
        (f64::midpoint(x.rmse_s, y.rmse_s), text)
    };
    writeln!(
        report,
        "{}",
        line("table as is (1)", [1.0; SLOTS], [1.0; SLOTS], None, None).1
    )?;
    writeln!(
        report,
        "{}",
        line("no table (0)", [0.0; SLOTS], [0.0; SLOTS], None, None).1
    )?;
    let mut best: Option<(f64, f64)> = None;
    for k in SHRINKAGE_GRID {
        let (fa, fb) = (
            fit(&cells, n_approaches, Half::Even, k),
            fit(&cells, n_approaches, Half::Odd, k),
        );
        let (rmse, text) = line(
            &format!("approach, k = {k}"),
            [1.0; SLOTS],
            [1.0; SLOTS],
            Some(fa),
            Some(fb),
        );
        writeln!(report, "{text}")?;
        if best.is_none_or(|(_, b)| rmse < b) {
            best = Some((k, rmse));
        }
    }
    let (chosen, _) = best.ok_or_else(|| anyhow!("no shrinkage weights to try"))?;
    let k = o.shrinkage.unwrap_or(chosen);
    writeln!(
        report,
        "shrinkage: k = {k} passages ({})",
        if o.shrinkage.is_some() {
            "given"
        } else {
            "lowest mean out-of-sample rmse"
        }
    )?;

    // The scales, on all the data.
    let scales = fit(&cells, n_approaches, Half::Both, k);
    let mut passages = vec![[0u32; SLOTS]; n_approaches];
    for cell in &cells {
        for &(a, _) in &cell.controls {
            let n = cell.n[0] + cell.n[1];
            passages[a][cell.slot] += n;
            passages[a][SLOTS - 1] += n;
        }
    }
    let both = score(&cells, &scales, Half::Even, MIN_SCORED_PASSAGES);
    let both_odd = score(&cells, &scales, Half::Odd, MIN_SCORED_PASSAGES);
    writeln!(
        report,
        "in sample (all weeks' scales, scored on even / odd weeks): rmse {:.2} / {:.2} s, sumR/sumB-1 \
         {:+.2}% / {:+.2}%, kept {:.1}% / {:.1}%",
        both.rmse_s,
        both_odd.rmse_s,
        100.0 * both.excess,
        100.0 * both_odd.excess,
        100.0 * both.delay_kept,
        100.0 * both_odd.delay_kept
    )?;
    for (slot, name) in SLOT_NAMES.iter().enumerate() {
        let (mut sw, mut s, mut below) = (0.0, 0.0, 0usize);
        let mut values: Vec<f64> = Vec::new();
        for (a, row) in scales.iter().enumerate() {
            if passages[a][slot] > 0 {
                sw += f64::from(passages[a][slot]);
                s += f64::from(passages[a][slot]) * row[slot];
                values.push(row[slot]);
                below += usize::from(row[slot] < 0.999);
            }
        }
        values.sort_by(f64::total_cmp);
        let q = |p: f64| {
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                clippy::cast_precision_loss,
                reason = "an index into a short list"
            )]
            let i = ((values.len().saturating_sub(1)) as f64 * p).round() as usize;
            values.get(i).copied().unwrap_or(f64::NAN)
        };
        writeln!(
            report,
            "  {name:<16} approaches {:>5}  passage-weighted mean {:.3}  below 1 {:>5}  p10/p50/p90 \
             {:.3}/{:.3}/{:.3}",
            values.len(),
            if sw > 0.0 { s / sw } else { f64::NAN },
            below,
            q(0.1),
            q(0.5),
            q(0.9)
        )?;
    }

    // Approaches in the tiles.
    let cache = NonZeroUsize::new(64).unwrap_or(NonZeroUsize::MIN);
    let input = DirectoryGraphTileProvider::new(o.tiles.to_owned(), cache);
    let mut entries = Vec::new();
    let mut build_id = None;
    for (i, &id) in approach_ids.iter().enumerate() {
        if passages[i][SLOTS - 1] == 0 {
            continue;
        }
        let gid = GraphId::try_from_id(id).with_context(|| format!("approach {id}"))?;
        let (edge, build) = input
            .with_tile_containing(gid, |t| {
                t.get_directed_edge(gid)
                    .cloned()
                    .map(|e| (e, t.header().build_id().value()))
            })?
            .map_err(|e| anyhow!("approach {gid}: {e}"))?;
        if build_id.is_some_and(|b| b != build) {
            bail!("the tiles come from more than one build");
        }
        build_id = Some(build);
        entries.push((gid, edge.end_node_id(), edge.opposing_local_index(), i));
    }
    let build_id = build_id.ok_or_else(|| anyhow!("no approach has passages"))?;
    check_unique_keys(&input, &entries)?;

    let json_path = o.out.join("control_scales.json");
    let approaches: Vec<_> = entries
        .iter()
        .map(|&(edge, node, opp, i)| {
            serde_json::json!({
                "edge_id": edge.value(),
                "end_node_id": node.value(),
                "opposing_local_index": opp,
                // Four decimals: well inside the estimate's noise, and a smaller file.
                "scales": scales[i].map(|s| (s * 1e4).round() / 1e4),
            })
        })
        .collect();
    let file = serde_json::json!({
        "format": FORMAT,
        "version": VERSION,
        "description": "Per-approach control-delay scales from bus passages (valinor-traffic control-scales)",
        "source": {
            "passages": o.passages.display().to_string(),
            "control_facts": o.control_facts.display().to_string(),
            "control_delays": o.control_delays.display().to_string(),
            "tiles": o.tiles.display().to_string(),
            "shrinkage_passages": k,
            "excluded_dates": o.exclude_dates.iter().map(ToString::to_string).collect::<Vec<_>>(),
        },
        "tile_build_id": build_id,
        "slots": SLOT_NAMES,
        "approaches": approaches,
    });
    std::fs::write(&json_path, serde_json::to_string(&file)?)
        .with_context(|| format!("writing {}", json_path.display()))?;
    // Read back as the server will, and check against the tiles.
    let loaded = ControlScales::read(&json_path)?;
    loaded.verify(&input, u64::from(build_id))?;

    let csv_path = o.out.join("scales.csv");
    write_csv(&csv_path, &entries, &scales, &passages)?;
    // And each half's, with the same shrinkage, for scoring out of sample downstream
    // (`eval/stops/conservation.py --halves`).
    for (half, name) in [
        (Half::Even, "scales_even.csv"),
        (Half::Odd, "scales_odd.csv"),
    ] {
        let path = o.out.join(name);
        write_csv(
            &path,
            &entries,
            &fit(&cells, n_approaches, half, k),
            &passages,
        )?;
    }
    writeln!(
        report,
        "wrote {} approaches for tile build {build_id} to {}, {}, and (fitted on even and odd weeks) \
         scales_even.csv and scales_odd.csv",
        entries.len(),
        json_path.display(),
        csv_path.display()
    )?;
    std::fs::write(o.out.join("report.txt"), &report)?;
    print!("{report}");
    Ok(())
}

/// Writes scales as CSV: `edge_id,end_node_id,opposing_local_index`, a column per slot, and the
/// approach's passages.
fn write_csv(
    path: &Path,
    entries: &[(GraphId, GraphId, u8, usize)],
    scales: &[[f64; SLOTS]],
    passages: &[[u32; SLOTS]],
) -> anyhow::Result<()> {
    let mut f =
        BufWriter::new(File::create(path).with_context(|| format!("creating {}", path.display()))?);
    writeln!(
        f,
        "edge_id,end_node_id,opposing_local_index,{},passages",
        SLOT_NAMES.join(",")
    )?;
    for &(edge, node, opp, i) in entries {
        let values: Vec<String> = scales[i]
            .iter()
            .map(|s| format!("{:.4}", (s * 1e4).round() / 1e4))
            .collect();
        writeln!(
            f,
            "{},{},{opp},{},{}",
            edge.value(),
            node.value(),
            values.join(","),
            passages[i][SLOTS - 1]
        )?;
    }
    f.flush()?;
    Ok(())
}

/// `stamp-control-scales`: records in a scales file the hashes of the tiles holding its
/// approaches, as `tiles` (the tiles written with the running inputs the scales went into) has
/// them, so a server refuses the scales with any other speeds (`valinor_sif::control_scales`).
pub(crate) fn stamp(scales: &Path, tiles: &Path, out: &Path) -> anyhow::Result<()> {
    let text =
        std::fs::read_to_string(scales).with_context(|| format!("reading {}", scales.display()))?;
    let mut file: serde_json::Value = serde_json::from_str(&text)?;
    // Parse it as the server will, first.
    let parsed = ControlScales::from_json(&text)?;
    let cache = NonZeroUsize::new(64).unwrap_or(NonZeroUsize::MIN);
    let input = DirectoryGraphTileProvider::new(tiles.to_owned(), cache);
    let mut tile_ids: Vec<GraphId> = Vec::new();
    for a in file["approaches"]
        .as_array()
        .ok_or_else(|| anyhow!("{}: no approaches", scales.display()))?
    {
        let id = a["edge_id"]
            .as_u64()
            .ok_or_else(|| anyhow!("{}: an approach without an edge ID", scales.display()))?;
        tile_ids.push(GraphId::try_from_id(id)?.tile_base_id());
    }
    tile_ids.sort_unstable();
    tile_ids.dedup();
    let mut hashes = Vec::with_capacity(tile_ids.len());
    for tile in &tile_ids {
        let (hash, build) = input.with_tile_containing(*tile, |t| {
            (
                t.header().tile_hash().value(),
                t.header().build_id().value(),
            )
        })?;
        if u64::from(build) != parsed.tile_build_id() {
            bail!(
                "tile {tile} is of build {build}, the scales are for build {}",
                parsed.tile_build_id()
            );
        }
        hashes.push(serde_json::json!([tile.value(), hash]));
    }
    file["tile_hashes"] = serde_json::Value::Array(hashes);
    let json = serde_json::to_string(&file)?;
    let stamped = ControlScales::from_json(&json)?;
    stamped.verify(&input, parsed.tile_build_id())?;
    std::fs::write(out, json).with_context(|| format!("writing {}", out.display()))?;
    tracing::info!(
        "stamped {} with the hashes of {} tiles of {}: {}",
        scales.display(),
        tile_ids.len(),
        tiles.display(),
        out.display()
    );
    Ok(())
}

/// The table's part of the day for a timed slot.
const fn part_of_day_of(slot: usize) -> usize {
    debug_assert!(slot < TIMED_SLOTS);
    slot % 5
}

/// Checks that no other edge cars or buses drive along has an approach's key
/// (`valinor_sif::control_scales`), over every tile of the set.
fn check_unique_keys(
    input: &DirectoryGraphTileProvider,
    entries: &[(GraphId, GraphId, u8, usize)],
) -> anyhow::Result<()> {
    let wanted: BTreeMap<(GraphId, u8), GraphId> =
        entries.iter().map(|&(e, n, o, _)| ((n, o), e)).collect();
    for tile_id in input.tile_ids()? {
        input.with_tile_containing(tile_id, |t| -> anyhow::Result<()> {
            for (j, e) in t.directed_edges().iter().enumerate() {
                if e.is_shortcut() || e.forward_access().is_disjoint(Access::Auto | Access::Bus) {
                    continue;
                }
                if let Some(&listed) = wanted.get(&(e.end_node_id(), e.opposing_local_index())) {
                    let id = tile_id.with_feature_index(u64::try_from(j)?)?;
                    if id != listed {
                        bail!("edges {listed} and {id} share a key");
                    }
                }
            }
            Ok(())
        })??;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use valinor_traffic::control_scales::part_of_day;

    use super::*;

    fn fact(control: &str, approach: &str, movement: &str) -> FactRow {
        FactRow {
            shape_id: "s".to_owned(),
            seq: 0,
            edge_id: 1,
            control: control.to_owned(),
            approach: approach.to_owned(),
            movement: movement.to_owned(),
        }
    }

    #[test]
    fn groups_as_the_running_inputs_name_them() {
        let g = |c, a, m| group_of(&fact(c, a, m)).unwrap().0;
        assert_eq!(g("signal", "minor", "left"), "signal_minor_left");
        assert_eq!(
            g("signal", "major_across_major", "end"),
            "signal_major_xmajor_straight"
        );
        assert_eq!(
            g("signal", "major_across_minor", "reverse"),
            "signal_major_xminor_left"
        );
        assert_eq!(
            g("stop_sign", "major_across_major", "unknown"),
            "stop_sign_major_straight"
        );
        assert_eq!(g("stop_sign", "minor", "right"), "stop_sign_minor_turn");
        assert!(group_of(&fact("yield", "minor", "left")).is_err());
    }

    #[test]
    fn timed_slots_map_back_to_parts_of_the_day() {
        for weekend in [false, true] {
            for hour in 0..24 {
                assert_eq!(part_of_day_of(timed_slot(weekend, hour)), part_of_day(hour));
            }
        }
    }
}
