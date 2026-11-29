//! `ratios`: congestion ratios per 200 m stretch and time bin (see `valinor_traffic::ratios`),
//! from `travel-times`' `edge_times.parquet` and `match-shapes`' `shape_edges.csv`.
//!
//! Writes:
//! - `stretch_ratios.parquet`: per shape, stretch, and time bin;
//! - `edge_ratios.parquet`: per directed edge and time bin, the passage-weighted ratio of the
//!   stretches it is on, over every shape that uses it;
//! - `class_priors.csv`: per road class and time bin, the prior ratios are shrunk toward.

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::Write as _;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, anyhow, bail};
use arrow_array::builder::{
    BooleanBuilder, Float64Builder, StringBuilder, UInt8Builder, UInt32Builder, UInt64Builder,
};
use arrow_array::cast::AsArray;
use arrow_array::types::{Float64Type, UInt8Type, UInt32Type};
use arrow_array::{ArrayRef, RecordBatch};
use parquet::arrow::ProjectionMask;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use valinor_traffic::ratios::{EdgeBin, StretchRatios, ratios};
use valinor_traffic::shape_edges::{EdgeSpan, read_shape_edges};
use valinor_traffic::time_bin::{DayType, TimeBin};

use crate::project_pings::write_parquet;

/// Which directions of a way have a bus lane, from `bus-lane-ways.sh`'s list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LaneSide {
    Forward,
    Backward,
    Both,
}

/// Reads `bus-lane-ways.sh` output: `<way id> <forward|backward|both>` per line.
fn read_bus_lanes(path: &Path) -> anyhow::Result<HashMap<u64, LaneSide>> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let mut lanes = HashMap::new();
    for (n, line) in text.lines().enumerate() {
        let mut parts = line.split_whitespace();
        let (Some(id), Some(side), None) = (parts.next(), parts.next(), parts.next()) else {
            bail!("{}:{}: expected \"<way id> <side>\"", path.display(), n + 1);
        };
        let side = match side {
            "forward" => LaneSide::Forward,
            "backward" => LaneSide::Backward,
            "both" => LaneSide::Both,
            other => bail!("{}:{}: unknown side {other}", path.display(), n + 1),
        };
        lanes.insert(id.parse()?, side);
    }
    Ok(lanes)
}

/// Whether an edge has a bus lane, by `bus-lane-ways.sh`'s list (none without one).
pub(crate) fn bus_lane_predicate(
    bus_lane_ways: Option<&Path>,
) -> anyhow::Result<impl Fn(&EdgeSpan) -> bool + Sync> {
    let lanes = bus_lane_ways
        .map(read_bus_lanes)
        .transpose()?
        .unwrap_or_default();
    Ok(move |e: &EdgeSpan| match lanes.get(&e.way_id) {
        Some(LaneSide::Both) => true,
        Some(LaneSide::Forward) => e.way_forward,
        Some(LaneSide::Backward) => !e.way_forward,
        None => false,
    })
}

pub(crate) fn run(
    shape_edges: &Path,
    travel_times: &Path,
    bus_lane_ways: Option<&Path>,
    out: &Path,
) -> anyhow::Result<()> {
    let bus_lane = bus_lane_predicate(bus_lane_ways)?;
    let edges = read_shape_edges(shape_edges).context("reading shape edges")?;
    let mut ids: Vec<String> = edges.keys().cloned().collect();
    ids.sort();
    let shapes: Vec<Vec<EdgeSpan>> = ids.iter().map(|id| edges[id].edges.clone()).collect();
    let index: HashMap<&str, usize> = ids
        .iter()
        .enumerate()
        .map(|(i, s)| (s.as_str(), i))
        .collect();
    let seq_index: Vec<HashMap<u32, usize>> = shapes
        .iter()
        .map(|e| e.iter().enumerate().map(|(i, s)| (s.seq, i)).collect())
        .collect();
    let times = read_edge_times(travel_times, &shapes, &index, &seq_index)?;
    let (stretches, priors) = ratios(&shapes, &times, &bus_lane);
    let with_free = stretches.iter().filter(|s| s.free_flow.is_some()).count();
    let with_lane = stretches.iter().filter(|s| s.stretch.bus_lane).count();
    tracing::info!(
        "{} stretches, {with_free} with a free flow, {with_lane} with a bus lane",
        stretches.len()
    );
    std::fs::create_dir_all(out)?;
    write_parquet(
        &out.join("stretch_ratios.parquet"),
        &stretch_batch(&ids, &shapes, &stretches)?,
    )?;
    write_parquet(
        &out.join("edge_ratios.parquet"),
        &edge_batch(&shapes, &stretches)?,
    )?;
    let mut f = std::io::BufWriter::new(File::create(out.join("class_priors.csv"))?);
    writeln!(f, "road_class,day_type,hour,ratio")?;
    let sorted: BTreeMap<&String, _> = priors.iter().collect();
    for (class, by_bin) in sorted {
        for bin in TimeBin::all() {
            if let Some(r) = by_bin[bin.index()] {
                writeln!(
                    f,
                    "{class},{},{},{r:.4}",
                    bin.day_type().as_str(),
                    bin.hour()
                )?;
            }
        }
    }
    f.flush()?;
    Ok(())
}

/// Each shape's edge times by bin, from `edge_times.parquet`.
fn read_edge_times(
    travel_times: &Path,
    shapes: &[Vec<EdgeSpan>],
    index: &HashMap<&str, usize>,
    seq_index: &[HashMap<u32, usize>],
) -> anyhow::Result<Vec<Vec<[Option<EdgeBin>; TimeBin::COUNT]>>> {
    let mut times: Vec<Vec<[Option<EdgeBin>; TimeBin::COUNT]>> = shapes
        .iter()
        .map(|e| vec![[None; TimeBin::COUNT]; e.len()])
        .collect();

    let path = travel_times.join("edge_times.parquet");
    let file = File::open(&path).with_context(|| format!("opening {}", path.display()))?;
    let builder = ParquetRecordBatchReaderBuilder::try_new(file)?;
    let mask = ProjectionMask::columns(
        builder.parquet_schema(),
        [
            "shape_id",
            "seq",
            "day_type",
            "hour",
            "passages",
            "corrected_s",
        ],
    );
    let mut unknown = 0usize;
    for batch in builder.with_projection(mask).build()? {
        let batch = batch?;
        let col = |name: &str| {
            batch
                .column_by_name(name)
                .cloned()
                .ok_or_else(|| anyhow!("no column {name}"))
        };
        let (shape, seq, day, hour, passages, corrected) = (
            col("shape_id")?,
            col("seq")?,
            col("day_type")?,
            col("hour")?,
            col("passages")?,
            col("corrected_s")?,
        );
        let shape = shape.as_string::<i32>();
        let day = day.as_string::<i32>();
        let seq = seq.as_primitive::<UInt32Type>();
        let hour = hour.as_primitive::<UInt8Type>();
        let passages = passages.as_primitive::<UInt32Type>();
        let corrected = corrected.as_primitive::<Float64Type>();
        for i in 0..batch.num_rows() {
            let Some((&s, Some(&e))) = index
                .get(shape.value(i))
                .map(|s| (s, seq_index[*s].get(&seq.value(i))))
            else {
                unknown += 1;
                continue;
            };
            let day_type = DayType::parse(day.value(i))
                .ok_or_else(|| anyhow!("unknown day type {}", day.value(i)))?;
            let bin = TimeBin::from_parts(day_type, hour.value(i))
                .ok_or_else(|| anyhow!("hour {} out of range", hour.value(i)))?;
            times[s][e][bin.index()] = Some(EdgeBin {
                passages: passages.value(i),
                corrected_s: corrected.value(i),
            });
        }
    }
    if unknown > 0 {
        tracing::warn!("{unknown} edge times for edges shape_edges.csv doesn't have");
    }

    Ok(times)
}

/// Meters per second as km/h.
fn kph(pace_s_per_m: f64) -> f64 {
    3.6 / pace_s_per_m
}

fn stretch_batch(
    ids: &[String],
    shapes: &[Vec<EdgeSpan>],
    stretches: &[StretchRatios],
) -> anyhow::Result<RecordBatch> {
    let mut shape_id = StringBuilder::new();
    let mut stretch = UInt32Builder::new();
    let mut first_seq = UInt32Builder::new();
    let mut last_seq = UInt32Builder::new();
    let mut road_class = StringBuilder::new();
    let mut length_m = Float64Builder::new();
    let mut lane = BooleanBuilder::new();
    let mut free_kph = Float64Builder::new();
    let mut reference = StringBuilder::new();
    let mut day_type = StringBuilder::new();
    let mut hour = UInt8Builder::new();
    let mut passages = UInt32Builder::new();
    let mut bus_kph = Float64Builder::new();
    let mut ratio = Float64Builder::new();
    let mut shrunk = Float64Builder::new();
    let mut per_shape: HashMap<usize, u32> = HashMap::new();
    for s in stretches {
        let n = per_shape.entry(s.shape).or_default();
        let k = *n;
        *n += 1;
        let edges = &shapes[s.shape];
        for bin in TimeBin::all() {
            let Some(b) = s.bins[bin.index()] else {
                continue;
            };
            shape_id.append_value(&ids[s.shape]);
            stretch.append_value(k);
            first_seq.append_value(edges[s.stretch.first].seq);
            last_seq.append_value(edges[s.stretch.end - 1].seq);
            road_class.append_value(&s.stretch.road_class);
            length_m.append_value(s.stretch.length_m);
            lane.append_value(s.stretch.bus_lane);
            free_kph.append_option(s.free_flow.map(|f| kph(f.0)));
            reference.append_option(s.free_flow.map(|f| f.1.as_str()));
            day_type.append_value(bin.day_type().as_str());
            hour.append_value(bin.hour());
            passages.append_value(b.passages);
            bus_kph.append_value(kph(b.pace_s_per_m));
            ratio.append_value(b.ratio);
            shrunk.append_value(b.shrunk);
        }
    }
    let columns: Vec<(&str, ArrayRef)> = vec![
        ("shape_id", Arc::new(shape_id.finish())),
        ("stretch", Arc::new(stretch.finish())),
        ("first_seq", Arc::new(first_seq.finish())),
        ("last_seq", Arc::new(last_seq.finish())),
        ("road_class", Arc::new(road_class.finish())),
        ("length_m", Arc::new(length_m.finish())),
        ("bus_lane", Arc::new(lane.finish())),
        ("free_flow_kph", Arc::new(free_kph.finish())),
        ("reference", Arc::new(reference.finish())),
        ("day_type", Arc::new(day_type.finish())),
        ("hour", Arc::new(hour.finish())),
        ("passages", Arc::new(passages.finish())),
        ("bus_kph", Arc::new(bus_kph.finish())),
        ("ratio", Arc::new(ratio.finish())),
        ("ratio_shrunk", Arc::new(shrunk.finish())),
    ];
    Ok(RecordBatch::try_from_iter(columns)?)
}

/// Per directed edge and bin: passages, and passage-weighted sums of ratio and pace.
struct EdgeSums {
    way_id: u64,
    road_class: String,
    /// Whether every stretch it is on has a bus lane.
    bus_lane: bool,
    shapes: u32,
    passages: [u64; TimeBin::COUNT],
    ratio: [f64; TimeBin::COUNT],
    pace: [f64; TimeBin::COUNT],
}

fn edge_batch(
    shapes: &[Vec<EdgeSpan>],
    stretches: &[StretchRatios],
) -> anyhow::Result<RecordBatch> {
    let mut sums: BTreeMap<u64, EdgeSums> = BTreeMap::new();
    for s in stretches {
        for e in &shapes[s.shape][s.stretch.first..s.stretch.end] {
            let entry = sums.entry(e.edge_id).or_insert_with(|| EdgeSums {
                way_id: e.way_id,
                road_class: e.road_class.clone(),
                bus_lane: true,
                shapes: 0,
                passages: [0; TimeBin::COUNT],
                ratio: [0.0; TimeBin::COUNT],
                pace: [0.0; TimeBin::COUNT],
            });
            entry.shapes += 1;
            entry.bus_lane &= s.stretch.bus_lane;
            for bin in TimeBin::all() {
                if let Some(b) = s.bins[bin.index()] {
                    let k = bin.index();
                    entry.passages[k] += u64::from(b.passages);
                    entry.ratio[k] += f64::from(b.passages) * b.shrunk;
                    entry.pace[k] += f64::from(b.passages) * b.pace_s_per_m;
                }
            }
        }
    }
    let mut edge_id = UInt64Builder::new();
    let mut way_id = UInt64Builder::new();
    let mut road_class = StringBuilder::new();
    let mut lane = BooleanBuilder::new();
    let mut shape_count = UInt32Builder::new();
    let mut day_type = StringBuilder::new();
    let mut hour = UInt8Builder::new();
    let mut passages = UInt64Builder::new();
    let mut ratio = Float64Builder::new();
    let mut bus_kph = Float64Builder::new();
    for (&id, e) in &sums {
        for bin in TimeBin::all() {
            let n = e.passages[bin.index()];
            if n == 0 {
                continue;
            }
            #[expect(clippy::cast_precision_loss, reason = "passage counts far below 2^52")]
            let w = n as f64;
            edge_id.append_value(id);
            way_id.append_value(e.way_id);
            road_class.append_value(&e.road_class);
            lane.append_value(e.bus_lane);
            shape_count.append_value(e.shapes);
            day_type.append_value(bin.day_type().as_str());
            hour.append_value(bin.hour());
            passages.append_value(n);
            ratio.append_value(e.ratio[bin.index()] / w);
            bus_kph.append_value(kph(e.pace[bin.index()] / w));
        }
    }
    let columns: Vec<(&str, ArrayRef)> = vec![
        ("edge_id", Arc::new(edge_id.finish())),
        ("way_id", Arc::new(way_id.finish())),
        ("road_class", Arc::new(road_class.finish())),
        ("bus_lane", Arc::new(lane.finish())),
        ("shapes", Arc::new(shape_count.finish())),
        ("day_type", Arc::new(day_type.finish())),
        ("hour", Arc::new(hour.finish())),
        ("passages", Arc::new(passages.finish())),
        ("ratio", Arc::new(ratio.finish())),
        ("bus_kph", Arc::new(bus_kph.finish())),
    ];
    Ok(RecordBatch::try_from_iter(columns)?)
}
