//! `stop-effects`: per edge and time bin, the pace scheduled stops add to the bus time
//! `ratios` gives the edge (see `valinor_traffic::stop_effects`), for
//! `write-separated --stop-effects`.
//!
//! Reads `ratios`' `stretch_ratios.parquet`, `match-shapes`' `shape_edges.csv` (the same file
//! `ratios` was run on), and `travel-times`' `stops.csv`. Each stretch's stop seconds are its
//! shape's scheduled stops from its first edge's start up to (not including) its last edge's
//! end, by class ([`StopSecondsArgs`]), optionally scaled by how often buses visibly stop at
//! each (`--flag-share-slope`). Over the stretch's length that is a pace, which goes to each of
//! the stretch's edges in each bin with the stretch-bin's passages as its weight, as `ratios`
//! pools bus paces; so an edge-bin's passages here are its passages in `edge_ratios.parquet`,
//! which `write-separated` checks.
//!
//! Writes `edge_id, day_type, hour, passages, stop_s_per_m`, one row per edge-bin with
//! passages (edges in ID order), as Parquet. The log has, per road class, the seconds per
//! kilometer this takes off (passage-weighted over covered edge-bins) and the share of
//! stretch-bins with any stop.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, anyhow, bail};
use arrow_array::builder::{Float64Builder, StringBuilder, UInt8Builder, UInt64Builder};
use arrow_array::cast::AsArray;
use arrow_array::types::{Float64Type, UInt8Type, UInt32Type};
use arrow_array::{ArrayRef, RecordBatch};
use parquet::arrow::ProjectionMask;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use serde::Deserialize;
use valinor_traffic::shape_edges::{EdgeSpan, read_shape_edges};
use valinor_traffic::stop_effects::{
    EdgeStopPaces, FlagShareScale, ScheduledStop, StopSeconds, parse_stop_class,
    stop_seconds_between,
};

use crate::project_pings::write_parquet;
use crate::write_speeds::bin_of;

/// Seconds a scheduled stop costs a bus beyond dwell, by class (defaults: the cross-route
/// measurement, `valinor_traffic::stop_effects::StopSeconds::MEASURED`).
#[derive(clap::Args, Clone, Debug)]
pub(crate) struct StopSecondsArgs {
    /// Seconds per mid-block stop (measured 2.34 [1.14, 3.50]).
    #[arg(long = "stop-s-mid-block", default_value_t = StopSeconds::MEASURED.mid_block)]
    pub mid_block: f64,
    /// Seconds per far-side stop (measured 3.74 [1.39, 5.70]).
    #[arg(long = "stop-s-far-side", default_value_t = StopSeconds::MEASURED.far_side)]
    pub far_side: f64,
    /// Seconds per near-side stop (measured -1.76 [-4.46, 0.68]; the near-side floor in
    /// dwell removal covers it, so 0).
    #[arg(long = "stop-s-near-side", default_value_t = StopSeconds::MEASURED.near_side)]
    pub near_side: f64,
    /// Seconds per stop that is near and far side at once (1.95, from one segment).
    #[arg(long = "stop-s-both", default_value_t = StopSeconds::MEASURED.both)]
    pub both: f64,
    /// Seconds per stop of another class (measured 4.96 [3.28, 6.73]).
    #[arg(long = "stop-s-other", default_value_t = StopSeconds::MEASURED.other)]
    pub other: f64,
}

impl StopSecondsArgs {
    pub(crate) const fn seconds(&self) -> StopSeconds {
        StopSeconds {
            mid_block: self.mid_block,
            far_side: self.far_side,
            near_side: self.near_side,
            both: self.both,
            other: self.other,
        }
    }
}

#[derive(clap::Args)]
pub(crate) struct Args {
    /// `ratios`' `stretch_ratios.parquet`.
    #[arg(long)]
    stretches: PathBuf,
    /// The `shape_edges.csv` `ratios` was run on.
    #[arg(long)]
    shape_edges: PathBuf,
    /// `travel-times`' `stops.csv`.
    #[arg(long)]
    stops: PathBuf,
    #[command(flatten)]
    seconds: StopSecondsArgs,
    /// Scale each stop's seconds by `1 + slope * (share - reference)` (at least 0), `share`
    /// being its share of passages with a `STOPPED_AT` report (`stopped_share`). Off without:
    /// on the cross-route pairs it didn't close the gap out of sample by more than noise (fitted
    /// on all of them, slope 1.57 at reference 0.287).
    #[arg(long)]
    flag_share_slope: Option<f64>,
    /// With `--flag-share-slope`, the share at which a stop keeps its class's seconds.
    #[arg(long, requires = "flag_share_slope")]
    flag_share_reference: Option<f64>,
    /// Where to write the per edge-bin table (Parquet; must not exist).
    #[arg(long)]
    out: PathBuf,
}

#[derive(Deserialize)]
struct StopRow {
    shape_id: String,
    /// A string, since `stops.csv` can repeat its header row partway through.
    shape_m: String,
    class: String,
    stopped_share: Option<String>,
}

/// Each shape's stops, sorted along it.
fn read_stops(path: &Path) -> anyhow::Result<HashMap<String, Vec<ScheduledStop>>> {
    let mut out: HashMap<String, Vec<ScheduledStop>> = HashMap::new();
    for row in csv::Reader::from_path(path)
        .with_context(|| format!("reading {}", path.display()))?
        .deserialize()
    {
        let row: StopRow = row.with_context(|| format!("reading {}", path.display()))?;
        if row.class == "class" {
            continue;
        }
        let class = parse_stop_class(&row.class)
            .ok_or_else(|| anyhow!("unknown stop class {:?} in {}", row.class, path.display()))?;
        let along_m: f64 = row
            .shape_m
            .parse()
            .with_context(|| format!("stop at {:?} on shape {}", row.shape_m, row.shape_id))?;
        let stopped_share = match row.stopped_share.as_deref() {
            None | Some("") => None,
            Some(s) => Some(
                s.parse::<f64>()
                    .with_context(|| format!("stopped_share {s:?} on shape {}", row.shape_id))?,
            ),
        };
        out.entry(row.shape_id).or_default().push(ScheduledStop {
            along_m,
            class,
            stopped_share,
        });
    }
    for stops in out.values_mut() {
        stops.sort_by(|a, b| a.along_m.total_cmp(&b.along_m));
    }
    Ok(out)
}

/// A stretch's edges and its stop pace, worked out once.
struct StretchStops {
    edges: Vec<u64>,
    s_per_m: f64,
    has_stop: bool,
}

/// The stretch of `edges` (one shape's, from `read_shape_edges`) from `first_seq` to `last_seq`.
fn stretch_edges(edges: &[EdgeSpan], first_seq: u32, last_seq: u32) -> &[EdgeSpan] {
    let from = edges.partition_point(|e| e.seq < first_seq);
    let to = edges.partition_point(|e| e.seq <= last_seq);
    edges.get(from..to).unwrap_or_default()
}

/// Per class: passage-weighted stop seconds and kilometers, and stretch-bins with and without
/// a stop.
#[derive(Debug, Default)]
struct ClassSums {
    stop_s: f64,
    km: f64,
    bins: u64,
    bins_with_stop: u64,
}

#[expect(
    clippy::too_many_lines,
    reason = "one pass over the file's columns, then the output"
)]
pub(crate) fn run(a: &Args) -> anyhow::Result<()> {
    if a.out.exists() {
        bail!("{} already exists; pick a new file", a.out.display());
    }
    let seconds = a.seconds.seconds();
    let scale = a.flag_share_slope.map(|slope| FlagShareScale {
        reference: a.flag_share_reference.unwrap_or(0.0),
        slope,
    });
    let shapes = read_shape_edges(&a.shape_edges).context("reading shape edges")?;
    let stops = read_stops(&a.stops)?;
    tracing::info!(
        "{} shapes with edges, {} with stops; {seconds:?}, flag-share scale {scale:?}",
        shapes.len(),
        stops.len()
    );

    let file =
        File::open(&a.stretches).with_context(|| format!("opening {}", a.stretches.display()))?;
    let builder = ParquetRecordBatchReaderBuilder::try_new(file)?;
    let mask = ProjectionMask::columns(
        builder.parquet_schema(),
        [
            "shape_id",
            "stretch",
            "first_seq",
            "last_seq",
            "road_class",
            "length_m",
            "day_type",
            "hour",
            "passages",
        ],
    );
    let mut cache: HashMap<(String, u32), StretchStops> = HashMap::new();
    let mut paces = EdgeStopPaces::default();
    let mut by_class: BTreeMap<String, ClassSums> = BTreeMap::new();
    let mut rows = 0u64;
    for batch in builder.with_projection(mask).build()? {
        let batch = batch?;
        let col = |name: &str| {
            batch
                .column_by_name(name)
                .cloned()
                .ok_or_else(|| anyhow!("{}: no column {name}", a.stretches.display()))
        };
        let (shape, stretch, first, last, class, length, day, hour, passages) = (
            col("shape_id")?,
            col("stretch")?,
            col("first_seq")?,
            col("last_seq")?,
            col("road_class")?,
            col("length_m")?,
            col("day_type")?,
            col("hour")?,
            col("passages")?,
        );
        let wrong = |name: &str| {
            anyhow!(
                "{}: column {name} has the wrong type",
                a.stretches.display()
            )
        };
        let shape = shape
            .as_string_opt::<i32>()
            .ok_or_else(|| wrong("shape_id"))?;
        let stretch = stretch
            .as_primitive_opt::<UInt32Type>()
            .ok_or_else(|| wrong("stretch"))?;
        let first = first
            .as_primitive_opt::<UInt32Type>()
            .ok_or_else(|| wrong("first_seq"))?;
        let last = last
            .as_primitive_opt::<UInt32Type>()
            .ok_or_else(|| wrong("last_seq"))?;
        let class = class
            .as_string_opt::<i32>()
            .ok_or_else(|| wrong("road_class"))?;
        let length = length
            .as_primitive_opt::<Float64Type>()
            .ok_or_else(|| wrong("length_m"))?;
        let day = day
            .as_string_opt::<i32>()
            .ok_or_else(|| wrong("day_type"))?;
        let hour = hour
            .as_primitive_opt::<UInt8Type>()
            .ok_or_else(|| wrong("hour"))?;
        let passages = passages
            .as_primitive_opt::<UInt32Type>()
            .ok_or_else(|| wrong("passages"))?;
        for i in 0..batch.num_rows() {
            rows += 1;
            let shape_id = shape.value(i);
            let key = (shape_id.to_owned(), stretch.value(i));
            let s = match cache.entry(key) {
                Entry::Occupied(o) => o.into_mut(),
                Entry::Vacant(v) => {
                    let key = v.key();
                    let Some(on_shape) = shapes.get(shape_id) else {
                        bail!("stretch {key:?} is on a shape shape_edges.csv doesn't have");
                    };
                    let span = stretch_edges(&on_shape.edges, first.value(i), last.value(i));
                    let (Some(e0), Some(e1)) = (span.first(), span.last()) else {
                        bail!(
                            "stretch {key:?} has no edges in seq {}..={}: shape_edges.csv isn't \
                             the one ratios was run on",
                            first.value(i),
                            last.value(i)
                        );
                    };
                    let length_m = length.value(i);
                    if !(length_m.is_finite() && length_m > 0.0) {
                        bail!("stretch {key:?} has a length of {length_m} m");
                    }
                    let shape_stops = stops.get(shape_id).map_or(&[][..], Vec::as_slice);
                    let seconds_here = stop_seconds_between(
                        shape_stops,
                        e0.start_m,
                        e1.end_m,
                        &seconds,
                        scale.as_ref(),
                    );
                    let has_stop = shape_stops
                        .iter()
                        .any(|x| x.along_m >= e0.start_m && x.along_m < e1.end_m);
                    let edges = span.iter().map(|e| e.edge_id).collect();
                    v.insert(StretchStops {
                        edges,
                        s_per_m: seconds_here / length_m,
                        has_stop,
                    })
                }
            };
            let bin = bin_of(day.value(i), hour.value(i))?;
            let n = passages.value(i);
            for &e in &s.edges {
                paces.add(e, bin, n, s.s_per_m);
            }
            let sums = by_class.entry(class.value(i).to_owned()).or_default();
            let w = f64::from(n);
            sums.stop_s += w * s.s_per_m * length.value(i);
            sums.km += w * length.value(i) / 1000.0;
            sums.bins += 1;
            sums.bins_with_stop += u64::from(s.has_stop);
        }
    }
    tracing::info!(
        "{rows} stretch-bins on {} stretches; stop paces for {} edges",
        cache.len(),
        paces.edges()
    );
    let mut lines = String::from("class s_per_km stretch_bins with_stop_share");
    for (class, s) in &by_class {
        #[expect(clippy::cast_precision_loss, reason = "counts far below 2^52")]
        let share = s.bins_with_stop as f64 / s.bins.max(1) as f64;
        let _ = write!(
            lines,
            "\n{class} {:.2} {} {share:.3}",
            s.stop_s / s.km.max(f64::MIN_POSITIVE),
            s.bins
        );
    }
    tracing::info!("stop seconds per passage-km of stretch, by class:\n{lines}");

    let mut edge_id = UInt64Builder::new();
    let mut day_type = StringBuilder::new();
    let mut hour_b = UInt8Builder::new();
    let mut passages_b = UInt64Builder::new();
    let mut pace = Float64Builder::new();
    for (e, bin, p) in paces.iter_sorted() {
        edge_id.append_value(e);
        day_type.append_value(bin.day_type().as_str());
        hour_b.append_value(bin.hour());
        passages_b.append_value(p.passages);
        pace.append_value(p.s_per_m);
    }
    let columns: Vec<(&str, ArrayRef)> = vec![
        ("edge_id", Arc::new(edge_id.finish())),
        ("day_type", Arc::new(day_type.finish())),
        ("hour", Arc::new(hour_b.finish())),
        ("passages", Arc::new(passages_b.finish())),
        ("stop_s_per_m", Arc::new(pace.finish())),
    ];
    let batch = RecordBatch::try_from_iter(columns)?;
    write_parquet(&a.out, &batch)?;
    tracing::info!(
        "wrote {} edge-bins to {}",
        batch.num_rows(),
        a.out.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(seq: u32, start_m: f64, end_m: f64) -> EdgeSpan {
        EdgeSpan {
            seq,
            edge_id: u64::from(seq) + 100,
            way_id: 1,
            way_forward: true,
            road_class: "Primary".to_owned(),
            edge_length_m: end_m - start_m,
            source: 0.0,
            target: 1.0,
            start_m,
            end_m,
            piece: 0,
        }
    }

    #[test]
    fn a_stretch_is_its_seq_range_of_placed_edges() {
        // seq 3 was left out by read_shape_edges (zero length).
        let edges = [
            span(1, 0.0, 100.0),
            span(2, 100.0, 250.0),
            span(4, 250.0, 400.0),
        ];
        let got: Vec<u32> = stretch_edges(&edges, 2, 4).iter().map(|e| e.seq).collect();
        assert_eq!(got, vec![2, 4]);
        assert!(stretch_edges(&edges, 5, 9).is_empty());
        assert_eq!(stretch_edges(&edges, 1, 1).len(), 1);
    }
}
