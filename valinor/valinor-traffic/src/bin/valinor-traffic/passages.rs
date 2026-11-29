//! `passages`: one row per bus run and stretch it covers whole, raw (see
//! `valinor_traffic::passages`), from `project-pings` output and `match-shapes`'
//! `shape_edges.csv`. The stretches are the ones `ratios` builds from the same edges and bus
//! lanes, and the runs the ones `travel-times` forms.
//!
//! Writes:
//! - `stretches.parquet`: per stretch, its stable `stretch_id` (in shape ID and then path
//!   order), where it lies on its shape, its road class and bus lane, and its stops (by class)
//!   and signals; `(shape_id, stretch)` is `stretch_ratios.parquet`'s key;
//! - `stretch_edges.parquet`: each stretch's graph edges, in order, for joining to tiles and to
//!   `edge_ratios.parquet`;
//! - `passages/<day>.parquet`: per input day, every passage, sorted by stretch and entry time,
//!   with the sampled and interpolated times and the local weekday and hour of its midpoint.
//!
//! With `--units road`, passages are keyed to road segments shared by every shape along them
//! instead (`valinor_traffic::road_units`), and it writes:
//! - `links.parquet`: per link, its `link_id`, first edge, edge count, length, road class, bus
//!   lane, the chain of through steps it was cut from (`chain_id`, the chain's first link) and
//!   its position there, how many shapes and scheduled trips use it, and its signals;
//! - `link_edges.parquet`: each link's graph edges, in order;
//! - `link_shape_stops.parquet`: per link and shape passing it (and pass, for a shape passing
//!   it twice), the shape's stops on it by class, since stops belong to a route, not the road;
//! - `segments.parquet` and `segment_links.parquet`: per segment, its `segment_id`, ordered
//!   link IDs, length, class and lane, and the shapes and trips using it;
//! - `shape_segments.parquet`: per shape, the segments and links it traverses, in order, with
//!   where each link lies along the shape;
//! - `passages/<day>.parquet`: as above, with `segment_id`, `shape_id`, and `shape_segment`
//!   (the segment's position along the shape, as in `shape_segments.parquet`) in place of
//!   `stretch_id`.

use std::fs::File;
use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use anyhow::{Context, anyhow};
use arrow_array::builder::{
    BooleanBuilder, Float64Builder, Int32Builder, Int64Builder, StringBuilder, UInt8Builder,
    UInt32Builder, UInt64Builder,
};
use arrow_array::{ArrayRef, RecordBatch};
use jiff::Timestamp;
use jiff::tz::TimeZone;
use parquet::arrow::ArrowWriter;
use parquet::basic::{Compression, ZstdLevel};
use parquet::file::properties::WriterProperties;
use valinor_traffic::dwell::{self, Agreement};
use valinor_traffic::feed_profile::{Dwell, read_conventions};
use valinor_traffic::passages::{Passage, STOP_CLASSES, passages, stretch_facts};
use valinor_traffic::ratios::{MIN_STRETCH_M, Stretch, stretches};
use valinor_traffic::road_units::road_units;
use valinor_traffic::shape_edges::EdgeSpan;

use crate::project_pings::write_parquet;
use crate::ratios::bus_lane_predicate;
use crate::travel_times::{Shapes, day_files, log_agreement, read_shapes};

mod road_tables;

/// Rows per row group in a day's file, so readers can skip by stretch.
const ROW_GROUP_ROWS: usize = 256 * 1024;

/// What passages are keyed to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum Units {
    /// Each shape's own stretches, as `ratios` makes them.
    Stretch,
    /// Road segments, shared by every shape along them.
    Road,
}

#[expect(clippy::too_many_arguments, reason = "one per command-line option")]
pub(crate) fn run(
    shape_edges: &Path,
    projected: &Path,
    feed_profile: &Path,
    time_zone: &str,
    bus_lane_ways: Option<&Path>,
    threads: Option<NonZeroUsize>,
    units: Units,
    out: &Path,
) -> anyhow::Result<()> {
    let tz = TimeZone::get(time_zone).with_context(|| format!("time zone {time_zone}"))?;
    let conventions = read_conventions(feed_profile)?;
    tracing::info!("dwell: {:?}", conventions.dwell);
    let bus_lane = bus_lane_predicate(bus_lane_ways)?;
    let shapes = read_shapes(shape_edges, projected)?;
    std::fs::create_dir_all(out.join("passages"))?;
    let (per_shape, ids) = match units {
        Units::Stretch => stretch_units(&shapes, &bus_lane, out)?,
        Units::Road => road_unit_tables(&shapes, &bus_lane, out)?,
    };

    let days = day_files(projected)?;
    let threads = threads
        .map_or_else(
            || std::thread::available_parallelism().map_or(1, |n| n.get().min(8)),
            NonZeroUsize::get,
        )
        .min(days.len().max(1));
    tracing::info!("{} days on {threads} threads", days.len());
    let day = Day {
        shapes: &shapes,
        units: &per_shape,
        ids: &ids,
        road: units == Units::Road,
        tz: &tz,
        dwell: &conventions.dwell,
        out: &out.join("passages"),
    };
    let agreement = std::sync::Mutex::new(Agreement::default());
    let next_day = AtomicUsize::new(0);
    let (rows, runs) = (AtomicU64::new(0), AtomicU64::new(0));
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| -> anyhow::Result<()> {
                    loop {
                        let Some(path) = days.get(next_day.fetch_add(1, Ordering::Relaxed)) else {
                            return Ok(());
                        };
                        let (r, n, a) = day
                            .write(path)
                            .with_context(|| format!("passages of {}", path.display()))?;
                        if let Ok(mut total) = agreement.lock() {
                            total.add(&a);
                        }
                        rows.fetch_add(r, Ordering::Relaxed);
                        runs.fetch_add(n, Ordering::Relaxed);
                        tracing::info!("{}: {r} passages from {n} runs", path.display());
                    }
                })
            })
            .collect();
        workers.into_iter().try_for_each(|w| {
            w.join()
                .map_err(|_| anyhow!("a day's worker panicked"))
                .and_then(|r| r)
        })
    })?;
    tracing::info!(
        "{} passages from {} runs",
        rows.into_inner(),
        runs.into_inner()
    );
    let agreement = agreement
        .into_inner()
        .map_err(|_| anyhow!("a day's worker panicked"))?;
    log_agreement(&conventions.dwell, &agreement);
    Ok(())
}

/// Each shape's stretches (or segment passes, as stretches), and their IDs.
type ShapeUnitIds = (Vec<Vec<Stretch>>, Vec<Vec<u32>>);

/// Each shape's stretches and stretch IDs, after writing `stretches.parquet` and
/// `stretch_edges.parquet`.
fn stretch_units(
    shapes: &Shapes,
    bus_lane: &dyn Fn(&EdgeSpan) -> bool,
    out: &Path,
) -> anyhow::Result<ShapeUnitIds> {
    let per_shape: Vec<Vec<Stretch>> = shapes
        .models
        .iter()
        .map(|m| stretches(&m.edges, MIN_STRETCH_M, bus_lane))
        .collect();
    // Each shape's first stretch ID.
    let mut base = Vec::with_capacity(per_shape.len());
    let mut next = 0u32;
    for s in &per_shape {
        base.push(next);
        next = next
            .checked_add(u32::try_from(s.len())?)
            .ok_or_else(|| anyhow!("more than 2^32 stretches"))?;
    }
    tracing::info!("{} shapes, {next} stretches", shapes.ids.len());
    write_parquet(
        &out.join("stretches.parquet"),
        &stretch_batch(shapes, &per_shape, &base)?,
    )?;
    write_parquet(
        &out.join("stretch_edges.parquet"),
        &stretch_edge_batch(shapes, &per_shape, &base)?,
    )?;
    // Each shape's IDs follow its base; the last is below `next`, so they fit.
    let ids = per_shape
        .iter()
        .zip(&base)
        .map(|(list, &b)| {
            (0..list.len())
                .map(|k| b + u32::try_from(k).unwrap_or(u32::MAX))
                .collect()
        })
        .collect();
    Ok((per_shape, ids))
}

/// Each shape's segment passes (as stretches of its edges) and their segment IDs, after
/// writing the link and segment tables.
fn road_unit_tables(
    shapes: &Shapes,
    bus_lane: &dyn Fn(&EdgeSpan) -> bool,
    out: &Path,
) -> anyhow::Result<ShapeUnitIds> {
    let trips = shapes.trips_per_shape();
    let input: Vec<(&[EdgeSpan], u64)> = shapes
        .models
        .iter()
        .zip(&trips)
        .map(|(m, &t)| (m.edges.as_slice(), t))
        .collect();
    let road = road_units(&input, MIN_STRETCH_M, bus_lane)?;
    let short = road
        .links
        .iter()
        .filter(|l| l.length_m < MIN_STRETCH_M)
        .count();
    tracing::info!(
        "{} shapes, {} links ({short} under {MIN_STRETCH_M} m), {} segments",
        shapes.ids.len(),
        road.links.len(),
        road.segments.len()
    );
    road_tables::write(shapes, &road, out)?;
    let per_shape = (0..shapes.models.len())
        .map(|s| road.segment_stretches(s, &shapes.models[s].edges))
        .collect();
    let ids = road
        .shapes
        .iter()
        .map(|u| u.segments.iter().map(|p| p.segment).collect())
        .collect();
    Ok((per_shape, ids))
}

/// What writing one day's passages needs.
struct Day<'a> {
    shapes: &'a Shapes,
    /// Per shape, the units passages are over, and their IDs.
    units: &'a [Vec<Stretch>],
    ids: &'a [Vec<u32>],
    /// Whether the units are road segments (and passages name their shape).
    road: bool,
    tz: &'a TimeZone,
    dwell: &'a Dwell,
    out: &'a Path,
}

/// A passage, with its run's key as an index into the day's keys.
struct Row {
    /// The stretch or segment.
    unit_id: u32,
    run: u32,
    /// The shape, and the unit's position along it.
    shape: u32,
    index: u32,
    passage: Passage,
}

impl Day<'_> {
    /// Writes a day's passages; returns how many, how many runs had any, and how the
    /// stop-zone rule agreed with the flags (when used).
    fn write(&self, path: &Path) -> anyhow::Result<(u64, u64, Agreement)> {
        let mut keys: Vec<[String; 3]> = Vec::new();
        let mut rows: Vec<Row> = Vec::new();
        let mut run_error = None;
        let mut buf = Vec::new();
        let mut agreement = Agreement::default();
        self.shapes.for_each_run(path, |shape, key, run| {
            let stops = &self.shapes.models[shape].stops;
            let run = dwell::apply(self.dwell, run, stops, &mut buf, &mut agreement);
            let found = passages(&self.shapes.models[shape].edges, &self.units[shape], run);
            if found.is_empty() || run_error.is_some() {
                return;
            }
            let Ok(k) = u32::try_from(keys.len()) else {
                run_error = Some(anyhow!("more than 2^32 runs in a day"));
                return;
            };
            keys.push([
                key.start_date.to_owned(),
                key.trip_id.to_owned(),
                key.vehicle_id.to_owned(),
            ]);
            for p in found {
                // Shapes and unit indices within a shape are counted in u32 already.
                rows.push(Row {
                    unit_id: self.ids[shape][p.stretch],
                    run: k,
                    shape: u32::try_from(shape).unwrap_or(u32::MAX),
                    index: u32::try_from(p.stretch).unwrap_or(u32::MAX),
                    passage: p,
                });
            }
        })?;
        if let Some(e) = run_error {
            return Err(e);
        }
        // A run passes a stretch once, so (unit, entry, run) is unique for stretches; a run
        // can pass a road segment twice (a loop), at different positions along its shape.
        rows.sort_unstable_by_key(|r| (r.unit_id, r.passage.enter_ts, r.run, r.index));
        let name = path
            .file_name()
            .ok_or_else(|| anyhow!("no file name"))?
            .to_owned();
        write_row_groups(&self.out.join(name), &rows, |chunk| {
            self.passage_batch(chunk, &keys)
        })?;
        Ok((rows.len() as u64, keys.len() as u64, agreement))
    }

    fn passage_batch(&self, rows: &[Row], keys: &[[String; 3]]) -> anyhow::Result<RecordBatch> {
        let n = rows.len();
        let mut unit_id = UInt32Builder::with_capacity(n);
        let mut shape_id = StringBuilder::new();
        let mut shape_unit = UInt32Builder::with_capacity(n);
        let mut start_date = StringBuilder::new();
        let mut trip_id = StringBuilder::new();
        let mut vehicle_id = StringBuilder::new();
        let mut enter_ts = Int64Builder::with_capacity(n);
        let mut exit_ts = Int64Builder::with_capacity(n);
        let mut crossing_s = Int32Builder::with_capacity(n);
        let mut unflagged_s = Float64Builder::with_capacity(n);
        let mut flagged_s = Float64Builder::with_capacity(n);
        let mut reports = UInt32Builder::with_capacity(n);
        let mut max_gap = Int32Builder::with_capacity(n);
        let mut weekday = UInt8Builder::with_capacity(n);
        let mut hour = UInt8Builder::with_capacity(n);
        let non_empty = |s: &str| (!s.is_empty()).then_some(s.to_owned());
        for r in rows {
            let p = &r.passage;
            let [date, trip, vehicle] = &keys[r.run as usize];
            unit_id.append_value(r.unit_id);
            if self.road {
                shape_id.append_value(&self.shapes.ids[r.shape as usize]);
                shape_unit.append_value(r.index);
            }
            start_date.append_option(non_empty(date));
            trip_id.append_value(trip);
            vehicle_id.append_option(non_empty(vehicle));
            enter_ts.append_value(p.enter_ts);
            exit_ts.append_value(p.exit_ts);
            crossing_s.append_value(i32::try_from(p.crossing_s())?);
            unflagged_s.append_value(p.unflagged_s);
            flagged_s.append_value(p.flagged_s);
            reports.append_value(p.reports);
            max_gap.append_value(i32::try_from(p.max_report_gap_s)?);
            let mid = p.enter_ts + p.crossing_s() / 2;
            let local = Timestamp::from_second(mid)?.to_zoned(self.tz.clone());
            weekday.append_value(u8::try_from(local.weekday().to_monday_one_offset())?);
            hour.append_value(u8::try_from(local.hour())?);
        }
        let mut columns: Vec<(&str, ArrayRef)> = if self.road {
            vec![
                ("segment_id", Arc::new(unit_id.finish())),
                ("shape_id", Arc::new(shape_id.finish())),
                ("shape_segment", Arc::new(shape_unit.finish())),
            ]
        } else {
            vec![("stretch_id", Arc::new(unit_id.finish()))]
        };
        columns.extend::<[(&str, ArrayRef); 12]>([
            ("start_date", Arc::new(start_date.finish())),
            ("trip_id", Arc::new(trip_id.finish())),
            ("vehicle_id", Arc::new(vehicle_id.finish())),
            ("enter_ts", Arc::new(enter_ts.finish())),
            ("exit_ts", Arc::new(exit_ts.finish())),
            ("crossing_s", Arc::new(crossing_s.finish())),
            ("unflagged_s", Arc::new(unflagged_s.finish())),
            ("flagged_s", Arc::new(flagged_s.finish())),
            ("reports", Arc::new(reports.finish())),
            ("max_report_gap_s", Arc::new(max_gap.finish())),
            ("local_weekday", Arc::new(weekday.finish())),
            ("local_hour", Arc::new(hour.finish())),
        ]);
        Ok(RecordBatch::try_from_iter(columns)?)
    }
}

/// Writes `rows` to a zstd Parquet file in row groups of [`ROW_GROUP_ROWS`], each made into a
/// batch by `batch` (so only one group's arrays are in memory at once). An empty day still
/// gets a file, with the schema and no rows.
fn write_row_groups<T>(
    path: &Path,
    rows: &[T],
    batch: impl Fn(&[T]) -> anyhow::Result<RecordBatch>,
) -> anyhow::Result<()> {
    let props = WriterProperties::builder()
        .set_compression(Compression::ZSTD(ZstdLevel::try_new(3)?))
        .set_max_row_group_row_count(Some(ROW_GROUP_ROWS))
        .build();
    let first = batch(&rows[..rows.len().min(ROW_GROUP_ROWS)])?;
    let file = File::create(path).with_context(|| format!("creating {}", path.display()))?;
    let mut writer = ArrowWriter::try_new(file, first.schema(), Some(props))?;
    writer.write(&first)?;
    drop(first);
    for chunk in rows.chunks(ROW_GROUP_ROWS).skip(1) {
        writer.write(&batch(chunk)?)?;
    }
    writer.close()?;
    Ok(())
}

fn stretch_batch(
    shapes: &Shapes,
    per_shape: &[Vec<Stretch>],
    base: &[u32],
) -> anyhow::Result<RecordBatch> {
    let mut stretch_id = UInt32Builder::new();
    let mut shape_id = StringBuilder::new();
    let mut stretch = UInt32Builder::new();
    let mut first_edge = UInt32Builder::new();
    let mut last_edge = UInt32Builder::new();
    let mut first_seq = UInt32Builder::new();
    let mut last_seq = UInt32Builder::new();
    let mut edge_count = UInt32Builder::new();
    let mut start_m = Float64Builder::new();
    let mut end_m = Float64Builder::new();
    let mut length_m = Float64Builder::new();
    let mut road_class = StringBuilder::new();
    let mut lane = BooleanBuilder::new();
    let mut stops: Vec<UInt32Builder> = STOP_CLASSES.iter().map(|_| UInt32Builder::new()).collect();
    let mut signals = UInt32Builder::new();
    for (si, (model, list)) in shapes.models.iter().zip(per_shape).enumerate() {
        for (k, s) in list.iter().enumerate() {
            let k = u32::try_from(k)?;
            let facts = stretch_facts(model, s);
            stretch_id.append_value(base[si] + k);
            shape_id.append_value(&shapes.ids[si]);
            stretch.append_value(k);
            first_edge.append_value(u32::try_from(s.first)?);
            last_edge.append_value(u32::try_from(s.end - 1)?);
            first_seq.append_value(model.edges[s.first].seq);
            last_seq.append_value(model.edges[s.end - 1].seq);
            edge_count.append_value(u32::try_from(s.end - s.first)?);
            start_m.append_value(facts.start_m);
            end_m.append_value(facts.end_m);
            length_m.append_value(s.length_m);
            road_class.append_value(&s.road_class);
            lane.append_value(s.bus_lane);
            for (b, &n) in stops.iter_mut().zip(&facts.stops) {
                b.append_value(n);
            }
            signals.append_value(facts.signals);
        }
    }
    let mut columns: Vec<(String, ArrayRef)> = vec![
        ("stretch_id".into(), Arc::new(stretch_id.finish())),
        ("shape_id".into(), Arc::new(shape_id.finish())),
        ("stretch".into(), Arc::new(stretch.finish())),
        ("first_edge".into(), Arc::new(first_edge.finish())),
        ("last_edge".into(), Arc::new(last_edge.finish())),
        ("first_seq".into(), Arc::new(first_seq.finish())),
        ("last_seq".into(), Arc::new(last_seq.finish())),
        ("edges".into(), Arc::new(edge_count.finish())),
        ("start_m".into(), Arc::new(start_m.finish())),
        ("end_m".into(), Arc::new(end_m.finish())),
        ("length_m".into(), Arc::new(length_m.finish())),
        ("road_class".into(), Arc::new(road_class.finish())),
        ("bus_lane".into(), Arc::new(lane.finish())),
    ];
    for (class, mut b) in STOP_CLASSES.iter().zip(stops) {
        columns.push((format!("stops_{}", class.as_str()), Arc::new(b.finish())));
    }
    columns.push(("signals".into(), Arc::new(signals.finish())));
    Ok(RecordBatch::try_from_iter(columns)?)
}

fn stretch_edge_batch(
    shapes: &Shapes,
    per_shape: &[Vec<Stretch>],
    base: &[u32],
) -> anyhow::Result<RecordBatch> {
    let mut stretch_id = UInt32Builder::new();
    let mut position = UInt32Builder::new();
    let mut seq = UInt32Builder::new();
    let mut edge_id = UInt64Builder::new();
    let mut way_id = UInt64Builder::new();
    let mut way_forward = BooleanBuilder::new();
    let mut length_m = Float64Builder::new();
    let mut edge_length_m = Float64Builder::new();
    for (si, (model, list)) in shapes.models.iter().zip(per_shape).enumerate() {
        for (k, s) in list.iter().enumerate() {
            let id = base[si] + u32::try_from(k)?;
            for (pos, e) in model.edges[s.first..s.end].iter().enumerate() {
                stretch_id.append_value(id);
                position.append_value(u32::try_from(pos)?);
                seq.append_value(e.seq);
                edge_id.append_value(e.edge_id);
                way_id.append_value(e.way_id);
                way_forward.append_value(e.way_forward);
                length_m.append_value(e.end_m - e.start_m);
                edge_length_m.append_value(e.edge_length_m);
            }
        }
    }
    let columns: Vec<(&str, ArrayRef)> = vec![
        ("stretch_id", Arc::new(stretch_id.finish())),
        ("position", Arc::new(position.finish())),
        ("seq", Arc::new(seq.finish())),
        ("edge_id", Arc::new(edge_id.finish())),
        ("way_id", Arc::new(way_id.finish())),
        ("way_forward", Arc::new(way_forward.finish())),
        ("length_m", Arc::new(length_m.finish())),
        ("edge_length_m", Arc::new(edge_length_m.finish())),
    ];
    Ok(RecordBatch::try_from_iter(columns)?)
}
