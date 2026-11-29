//! `travel-times`: per-edge bus travel times by time bin, dwell and stop penalties taken out
//! (see `valinor_traffic::travel_times`), from `project-pings` output and `match-shapes`'
//! `shape_edges.csv`.
//!
//! Writes:
//! - `edge_times.parquet`: per shape, matched edge, and time bin;
//! - `calibration.csv`: per time bin, the stop penalty and signal delay it used;
//! - `stops.csv`: each shape's stops, their class, and how often buses stop there;
//! - `signals.csv`: unflagged seconds around every signal by 10 m bin from 160 m before to
//!   160 m after, summed over passages, by setting (what else is near it), approach road
//!   class, and time bin, for measuring signal delay against any baseline;
//! - `signal_passes.csv`: the same, per shape and signal (keyed by the approaching edge),
//!   for weekday night, morning peak, and evening peak, for comparing routes at one signal.

use std::collections::{BTreeSet, HashMap};
use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, anyhow, bail};
use arrow_array::builder::{
    Float64Builder, StringBuilder, UInt8Builder, UInt32Builder, UInt64Builder,
};
use arrow_array::cast::AsArray;
use arrow_array::types::{Float64Type, Int64Type};
use arrow_array::{Array, ArrayRef, RecordBatch};
use jiff::tz::TimeZone;
use parquet::arrow::ProjectionMask;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use valinor_traffic::shape_edges::read_shape_edges;
use valinor_traffic::travel_times::{
    Accumulator, MAX_GAP_S, PROFILE_BINS, RunReport, SIGNAL_CLASSES, ShapeModel, TravelTimes,
};

use crate::project_pings::write_parquet;

/// A trip's first and last stops, in meters along its shape.
type TripSpan = (f64, f64);

pub(crate) fn run(
    shape_edges: &Path,
    projected: &Path,
    time_zone: &str,
    out: &Path,
) -> anyhow::Result<()> {
    let tz = TimeZone::get(time_zone).with_context(|| format!("time zone {time_zone}"))?;
    let mut edges = read_shape_edges(shape_edges).context("reading shape edges")?;

    // Stops per shape, and each trip's span, from project-pings' stops.
    let stops = File::open(projected.join("stops.parquet")).context("opening stops.parquet")?;
    let reader = ParquetRecordBatchReaderBuilder::try_new(stops)?.build()?;
    let mut shape_stops: HashMap<String, BTreeSet<u64>> = HashMap::new();
    let mut trips: HashMap<String, (String, TripSpan)> = HashMap::new();
    for batch in reader {
        let batch = batch?;
        let trip = string_column(&batch, "trip_id")?;
        let shape = string_column(&batch, "shape_id")?;
        let along = column(&batch, "shape_m")?;
        let along = along.as_primitive::<Float64Type>();
        for i in 0..batch.num_rows() {
            if along.is_null(i) {
                continue;
            }
            let a = along.value(i);
            // Stops are set-keyed by their millimeters, so the same stop on many trips is one.
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "meters along a shape, positive and far below 2^53 mm"
            )]
            shape_stops
                .entry(shape.value(i).to_owned())
                .or_default()
                .insert((a * 1000.0).round() as u64);
            let span = trips
                .entry(trip.value(i).to_owned())
                .or_insert_with(|| (shape.value(i).to_owned(), (a, a)));
            span.1.0 = span.1.0.min(a);
            span.1.1 = span.1.1.max(a);
        }
    }

    let mut ids: Vec<String> = edges.keys().cloned().collect();
    ids.sort();
    let index: HashMap<String, usize> = ids
        .iter()
        .enumerate()
        .map(|(i, s)| (s.clone(), i))
        .collect();
    let models: Vec<ShapeModel> = ids
        .iter()
        .map(|id| {
            #[expect(clippy::cast_precision_loss, reason = "millimeters back to meters")]
            let stops_m = shape_stops
                .get(id)
                .map(|s| s.iter().map(|&mm| mm as f64 / 1000.0).collect())
                .unwrap_or_default();
            ShapeModel::new(edges.remove(id).unwrap_or_default(), stops_m)
        })
        .collect();
    let mut acc = Accumulator::new(models, tz);

    let mut days: Vec<PathBuf> = std::fs::read_dir(projected.join("pings"))?
        .map(|e| e.map(|e| e.path()))
        .collect::<Result<_, _>>()?;
    days.retain(|p| p.extension().is_some_and(|e| e == "parquet"));
    days.sort();
    for day in &days {
        add_day(&mut acc, day, &index, &trips)
            .with_context(|| format!("reading {}", day.display()))?;
        tracing::info!(
            "{}: {} runs, {} reports so far",
            day.display(),
            acc.runs,
            acc.reports
        );
    }
    if acc.unbinned > 0 {
        tracing::warn!("{} passages had no time bin", acc.unbinned);
    }

    let result = acc.finish();
    std::fs::create_dir_all(out)?;
    write_calibration(&out.join("calibration.csv"), &result)?;
    write_stops(&out.join("stops.csv"), &ids, &result)?;
    write_signals(&out.join("signals.csv"), &result)?;
    write_signal_passes(&out.join("signal_passes.csv"), &ids, &result)?;
    write_parquet(
        &out.join("edge_times.parquet"),
        &edge_batch(&ids, acc.shapes(), &result)?,
    )?;
    let floored = result.edges.iter().filter(|e| e.floor_s > 0.0).count();
    tracing::info!(
        "{} edge-bin times, {floored} with near-side signal delay added back",
        result.edges.len()
    );
    Ok(())
}

fn column(batch: &RecordBatch, name: &str) -> anyhow::Result<ArrayRef> {
    batch
        .column_by_name(name)
        .cloned()
        .ok_or_else(|| anyhow!("no column {name}"))
}

fn string_column(batch: &RecordBatch, name: &str) -> anyhow::Result<arrow_array::StringArray> {
    let col = column(batch, name)?;
    col.as_string_opt::<i32>()
        .cloned()
        .ok_or_else(|| anyhow!("column {name} isn't a string"))
}

/// Adds a day's runs. Relies on `project-pings` writing each trip instance's reports together
/// and in time order, and checks that it did.
fn add_day(
    acc: &mut Accumulator,
    path: &Path,
    index: &HashMap<String, usize>,
    trips: &HashMap<String, (String, TripSpan)>,
) -> anyhow::Result<()> {
    let file = File::open(path)?;
    let builder = ParquetRecordBatchReaderBuilder::try_new(file)?;
    let wanted = [
        "start_date",
        "trip_id",
        "vehicle_id",
        "timestamp",
        "shape_m",
        "stopped",
        "reject",
    ];
    let mask = ProjectionMask::columns(builder.parquet_schema(), wanted);
    let reader = builder.with_projection(mask).build()?;

    let mut key: Option<(String, String, String)> = None;
    let mut run: Vec<RunReport> = Vec::new();
    let mut shape: Option<usize> = None;
    let mut span: TripSpan = (0.0, 0.0);
    let mut last_ts: Option<i64> = None;
    let flush = |acc: &mut Accumulator, run: &mut Vec<RunReport>, shape: Option<usize>| {
        if let Some(s) = shape {
            acc.add_run(s, run);
        }
        run.clear();
    };
    for batch in reader {
        let batch = batch?;
        let date = string_column(&batch, "start_date")?;
        let trip = string_column(&batch, "trip_id")?;
        let vehicle = string_column(&batch, "vehicle_id")?;
        let ts = column(&batch, "timestamp")?;
        let ts = ts.as_primitive::<Int64Type>();
        let along = column(&batch, "shape_m")?;
        let along = along.as_primitive::<Float64Type>();
        let stopped = column(&batch, "stopped")?;
        let stopped = stopped.as_boolean();
        let reject = column(&batch, "reject")?;
        for i in 0..batch.num_rows() {
            let same = key.as_ref().is_some_and(|(d, t, v)| {
                d == date.value(i) && t == trip.value(i) && v == vehicle.value(i)
            });
            if !same {
                flush(acc, &mut run, shape);
                key = Some((
                    date.value(i).to_owned(),
                    trip.value(i).to_owned(),
                    vehicle.value(i).to_owned(),
                ));
                match trips.get(trip.value(i)) {
                    Some((shape_id, s)) => {
                        shape = index.get(shape_id).copied();
                        span = *s;
                    }
                    None => shape = None,
                }
                last_ts = None;
            }
            let t = ts.value(i);
            if last_ts.is_some_and(|l| t < l) {
                bail!("reports of trip {} aren't in time order", trip.value(i));
            }
            // A gap ends a run.
            if last_ts.is_some_and(|l| t - l > MAX_GAP_S) {
                flush(acc, &mut run, shape);
            }
            last_ts = Some(t);
            let placed = !reject.is_valid(i) && along.is_valid(i);
            let a = along.value(i);
            // A rejected report ends a run; so does leaving the stretch between the trip's
            // first and last stops (layovers at either end aren't traffic).
            if !placed || a <= span.0 || a >= span.1 {
                flush(acc, &mut run, shape);
                continue;
            }
            run.push(RunReport {
                timestamp: t,
                along_m: a,
                stopped: stopped.value(i),
            });
        }
    }
    flush(acc, &mut run, shape);
    Ok(())
}

fn write_calibration(path: &Path, result: &TravelTimes) -> anyhow::Result<()> {
    let mut f = std::io::BufWriter::new(File::create(path)?);
    let profile_header = (0..PROFILE_BINS)
        .map(|b| format!("signal_{}", b * 10))
        .collect::<Vec<_>>()
        .join(",");
    writeln!(
        f,
        "road_class,day_type,hour,pooling,passages,baseline_s,signal_delay_s,{profile_header}"
    )?;
    for c in result.calibration.iter().chain(&result.class_calibration) {
        let profile = c
            .density
            .iter()
            .map(|v| format!("{v:.3}"))
            .collect::<Vec<_>>()
            .join(",");
        writeln!(
            f,
            "{},{},{},{},{},{:.3},{:.2},{profile}",
            c.road_class.unwrap_or("all"),
            c.bin.day_type().as_str(),
            c.bin.hour(),
            c.pooling.as_str(),
            c.passages,
            c.baseline_s,
            c.signal_delay_s,
        )?;
    }
    f.flush()?;
    Ok(())
}

fn write_signals(path: &Path, result: &TravelTimes) -> anyhow::Result<()> {
    let mut f = std::io::BufWriter::new(File::create(path)?);
    let header = (0..PROFILE_BINS)
        .map(|b| format!("s_{}", b * 10))
        .collect::<Vec<_>>()
        .join(",");
    writeln!(f, "setting,road_class,day_type,hour,passages,{header}")?;
    for s in &result.signal_profiles {
        let sums = s
            .profile
            .unflagged_s
            .iter()
            .map(|v| format!("{v:.2}"))
            .collect::<Vec<_>>()
            .join(",");
        writeln!(
            f,
            "{},{},{},{},{},{sums}",
            s.setting.as_str(),
            s.road_class,
            s.bin.day_type().as_str(),
            s.bin.hour(),
            s.profile.passages,
        )?;
    }
    f.flush()?;
    Ok(())
}

fn write_signal_passes(path: &Path, ids: &[String], result: &TravelTimes) -> anyhow::Result<()> {
    let mut f = std::io::BufWriter::new(File::create(path)?);
    let header = (0..PROFILE_BINS)
        .map(|b| format!("s_{}", b * 10))
        .collect::<Vec<_>>()
        .join(",");
    writeln!(
        f,
        "shape_id,approach_edge_id,shape_m,road_class,setting,slot,passages,{header}"
    )?;
    for p in &result.signal_passes {
        let sums = p
            .profile
            .unflagged_s
            .iter()
            .map(|v| format!("{v:.2}"))
            .collect::<Vec<_>>()
            .join(",");
        writeln!(
            f,
            "{},{},{:.1},{},{},{},{},{sums}",
            ids[p.shape],
            p.signal.edge_id,
            p.signal.along_m,
            SIGNAL_CLASSES[p.signal.class],
            p.signal.setting.as_str(),
            p.slot,
            p.profile.passages,
        )?;
    }
    f.flush()?;
    Ok(())
}

fn write_stops(path: &Path, ids: &[String], result: &TravelTimes) -> anyhow::Result<()> {
    let mut w = csv::Writer::from_path(path)?;
    w.write_record([
        "shape_id",
        "shape_m",
        "class",
        "signal_after_m",
        "passages",
        "stopped_share",
        "excess_without_stopping_s",
        "excess_stopping_s",
    ])?;
    for s in &result.stops {
        w.write_record([
            ids[s.shape].clone(),
            format!("{:.1}", s.stop.along_m),
            s.stop.class.as_str().to_owned(),
            s.stop
                .signal_after_m
                .map_or_else(String::new, |d| format!("{d:.1}")),
            s.passages.to_string(),
            s.stopped_share
                .map_or_else(String::new, |p| format!("{p:.4}")),
            s.without_stopping
                .excess_s()
                .map_or_else(String::new, |e| format!("{e:.2}")),
            s.stopping
                .excess_s()
                .map_or_else(String::new, |e| format!("{e:.2}")),
        ])?;
    }
    w.flush()?;
    Ok(())
}

fn edge_batch(
    ids: &[String],
    shapes: &[ShapeModel],
    result: &TravelTimes,
) -> anyhow::Result<RecordBatch> {
    let mut shape_id = StringBuilder::new();
    let mut seq = UInt32Builder::new();
    let mut edge_id = UInt64Builder::new();
    let mut way_id = UInt64Builder::new();
    let mut road_class = StringBuilder::new();
    let mut edge_length_m = Float64Builder::new();
    let mut source = Float64Builder::new();
    let mut target = Float64Builder::new();
    let mut length_m = Float64Builder::new();
    let mut day_type = StringBuilder::new();
    let mut hour = UInt8Builder::new();
    let mut passages = UInt32Builder::new();
    let mut raw_s = Float64Builder::new();
    let mut unflagged_s = Float64Builder::new();
    let mut floor_s = Float64Builder::new();
    let mut corrected_s = Float64Builder::new();
    for e in &result.edges {
        let span = &shapes[e.shape].edges[e.edge];
        shape_id.append_value(&ids[e.shape]);
        seq.append_value(span.seq);
        edge_id.append_value(span.edge_id);
        way_id.append_value(span.way_id);
        road_class.append_value(&span.road_class);
        edge_length_m.append_value(span.edge_length_m);
        source.append_value(span.source);
        target.append_value(span.target);
        length_m.append_value(e.length_m);
        day_type.append_value(e.bin.day_type().as_str());
        hour.append_value(e.bin.hour());
        passages.append_value(e.passages);
        raw_s.append_value(e.raw_s);
        unflagged_s.append_value(e.unflagged_s);
        floor_s.append_value(e.floor_s);
        corrected_s.append_value(e.corrected_s);
    }
    let columns: Vec<(&str, ArrayRef)> = vec![
        ("shape_id", Arc::new(shape_id.finish())),
        ("seq", Arc::new(seq.finish())),
        ("edge_id", Arc::new(edge_id.finish())),
        ("way_id", Arc::new(way_id.finish())),
        ("road_class", Arc::new(road_class.finish())),
        ("edge_length_m", Arc::new(edge_length_m.finish())),
        ("source", Arc::new(source.finish())),
        ("target", Arc::new(target.finish())),
        ("length_m", Arc::new(length_m.finish())),
        ("day_type", Arc::new(day_type.finish())),
        ("hour", Arc::new(hour.finish())),
        ("passages", Arc::new(passages.finish())),
        ("raw_s", Arc::new(raw_s.finish())),
        ("unflagged_s", Arc::new(unflagged_s.finish())),
        ("floor_s", Arc::new(floor_s.finish())),
        ("corrected_s", Arc::new(corrected_s.finish())),
    ];
    Ok(RecordBatch::try_from_iter(columns)?)
}
