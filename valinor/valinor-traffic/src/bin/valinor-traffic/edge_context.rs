//! `edge-context`: the context prior's features (`valinor_traffic::context`) for every edge of a
//! tile set, over its window along the street (`valinor_traffic::street`), for
//! `write-separated --context`.
//!
//! POIs come from a side file of points (`scripts/osm_pois.py` writes it from the OSM extract
//! the tiles were built from); intersections and everything else from the tiles.
//!
//! Writes `edge_context.parquet`: `edge_id`, `road_class`, `street` (whether
//! `write-separated` gives it speeds), `lon` and `lat` of its start node, `length_m`,
//! `window_m` (its window's length), `extension_m` (`--window-m`, the same on every row), and
//! the five raw features `poi_150`, `signals_per_km`,
//! `turn_lane_share`, `base_pace_s_per_m`, and `intersections_500`. Edges without a default
//! speed (so without a pace) are left out.
//!
//! With `--stretch-edges` (`passages`' `stretch_edges.parquet`) and `--stretches-out`, also
//! each bus stretch's features as the study computed them (`StreetGraph::stretch_features`):
//! spans from the file's `length_m`, signals from the tiles, and the stretch's length the sum of
//! its spans. That is for checking these features against the study's; `fit-context` computes
//! the same per stretch from `shape_edges.csv` for its fit.

use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, anyhow, bail};
use arrow_array::builder::{
    BooleanBuilder, Float64Builder, StringBuilder, UInt32Builder, UInt64Builder,
};
use arrow_array::cast::AsArray;
use arrow_array::types::{Float64Type, UInt32Type, UInt64Type};
use arrow_array::{ArrayRef, RecordBatch};
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use valinor_traffic::context::RawFeatures;
use valinor_traffic::point_index::PointIndex;
use valinor_traffic::street::{INTERSECTION_RADIUS_M, POI_RADIUS_M, StreetGraph, StretchEdge};

use crate::context_graph::{self, TileGraph};
use crate::project_pings::write_parquet;

#[derive(clap::Args)]
pub(crate) struct Args {
    /// The tile directory (read only).
    #[arg(long)]
    pub tiles: PathBuf,
    /// Points of interest: a Parquet file with `lon` and `lat` columns
    /// (`scripts/osm_pois.py`).
    #[arg(long)]
    pub pois: PathBuf,
    /// How far each edge's window reaches along the street beyond each of its ends, metres.
    #[arg(long, default_value_t = 150.0)]
    pub window_m: f64,
    /// Worker threads.
    #[arg(long, default_value_t = 8)]
    pub threads: usize,
    /// Where to write `edge_context.parquet`.
    #[arg(long)]
    pub out: PathBuf,
    /// `passages`' `stretch_edges.parquet`, for `--stretches-out`.
    #[arg(long, requires = "stretches_out")]
    pub stretch_edges: Option<PathBuf>,
    /// Where to write each stretch's features (`stretch_id` and the five features).
    #[arg(long, requires = "stretch_edges")]
    pub stretches_out: Option<PathBuf>,
}

/// Per stretch, its edges in order: position, graph edge, and length.
type StretchEdges = BTreeMap<u32, Vec<(u32, u32, f64)>>;

/// Each stretch's edges in order, from `stretch_edges.parquet`.
fn read_stretch_edges(path: &Path, tg: &TileGraph) -> anyhow::Result<StretchEdges> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut out = StretchEdges::new();
    for batch in ParquetRecordBatchReaderBuilder::try_new(file)?.build()? {
        let batch = batch?;
        let get = |name: &str| {
            batch
                .column_by_name(name)
                .cloned()
                .ok_or_else(|| anyhow!("{}: no column {name}", path.display()))
        };
        let (sid, pos, edge, len) = (
            get("stretch_id")?,
            get("position")?,
            get("edge_id")?,
            get("length_m")?,
        );
        let sid = sid.as_primitive::<UInt32Type>();
        let pos = pos.as_primitive::<UInt32Type>();
        let edge = edge.as_primitive::<UInt64Type>();
        let len = len.as_primitive::<Float64Type>();
        for i in 0..batch.num_rows() {
            let g = *tg
                .index
                .get(&edge.value(i))
                .ok_or_else(|| anyhow!("stretch edge {} is not in the graph", edge.value(i)))?;
            out.entry(sid.value(i))
                .or_default()
                .push((pos.value(i), g, len.value(i)));
        }
    }
    for edges in out.values_mut() {
        edges.sort_by_key(|e| e.0);
    }
    Ok(out)
}

fn stretches_batch(
    tg: &TileGraph,
    stretches: &StretchEdges,
    pois: &PointIndex,
    inters: &PointIndex,
) -> anyhow::Result<RecordBatch> {
    let mut id = UInt32Builder::new();
    let mut cols: [Float64Builder; 6] = std::array::from_fn(|_| Float64Builder::new());
    for (&s, edges) in stretches {
        let parts: Vec<StretchEdge> = edges
            .iter()
            .map(|&(_, edge, span_m)| StretchEdge {
                edge,
                span_m,
                signal_at_end: tg.graph.edges()[edge as usize].signal_at_end,
            })
            .collect();
        let length: f64 = parts.iter().map(|p| p.span_m).sum();
        let f = tg.graph.stretch_features(&parts, length, pois, inters);
        id.append_value(s);
        for (c, v) in cols.iter_mut().zip([
            length,
            f.poi_150,
            f.signals_per_km,
            f.turn_lane_share,
            f.base_pace_s_per_m,
            f.intersections_500,
        ]) {
            c.append_value(v);
        }
    }
    let [length, poi, sig, turn, pace, inter] = cols.map(|mut c| Arc::new(c.finish()) as ArrayRef);
    let columns: Vec<(&str, ArrayRef)> = vec![
        ("stretch_id", Arc::new(id.finish())),
        ("length_m", length),
        ("poi_150", poi),
        ("signals_per_km", sig),
        ("turn_lane_share", turn),
        ("base_pace_s_per_m", pace),
        ("intersections_500", inter),
    ];
    Ok(RecordBatch::try_from_iter(columns)?)
}

/// Reads a points file's (longitude, latitude) pairs.
pub(crate) fn read_points(path: &Path) -> anyhow::Result<Vec<(f64, f64)>> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut out = Vec::new();
    for batch in ParquetRecordBatchReaderBuilder::try_new(file)?.build()? {
        let batch = batch?;
        let col = |name: &str| {
            batch
                .column_by_name(name)
                .and_then(|c| c.as_primitive_opt::<Float64Type>().cloned())
                .ok_or_else(|| anyhow!("{}: no float64 column {name}", path.display()))
        };
        let (lon, lat) = (col("lon")?, col("lat")?);
        out.extend(
            lon.values()
                .iter()
                .copied()
                .zip(lat.values().iter().copied()),
        );
    }
    Ok(out)
}

/// The POI index and the intersection index, sized to their radii.
pub(crate) fn indexes(points: Vec<(f64, f64)>, graph: &StreetGraph) -> (PointIndex, PointIndex) {
    let pois = PointIndex::new(points, POI_RADIUS_M);
    let inters = PointIndex::new(graph.intersections(), INTERSECTION_RADIUS_M);
    tracing::info!(
        "{} POIs, {} intersections indexed",
        pois.len(),
        inters.len()
    );
    (pois, inters)
}

/// Each edge's window length and features, over `threads` threads; `None` for edges without a
/// default speed.
pub(crate) fn all_features(
    g: &StreetGraph,
    window_m: f64,
    pois: &PointIndex,
    inters: &PointIndex,
    threads: usize,
) -> anyhow::Result<Vec<Option<(f64, RawFeatures)>>> {
    let n = u32::try_from(g.edges().len())?;
    let all: Vec<u32> = (0..n).collect();
    let chunk = all.len().div_ceil(threads.max(1)).max(1);
    let parts = std::thread::scope(|scope| {
        let workers: Vec<_> = all
            .chunks(chunk)
            .map(|part| {
                scope.spawn(move || {
                    part.iter()
                        .map(|&e| {
                            (g.edges()[e as usize].kph > 0.0).then(|| {
                                let w = g.window(e, window_m);
                                (g.window_length(&w), g.window_features(&w, pois, inters))
                            })
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|w| w.join().map_err(|_| anyhow!("a feature worker panicked")))
            .collect::<anyhow::Result<Vec<_>>>()
    })?;
    Ok(parts.into_iter().flatten().collect())
}

fn batch(
    tg: &TileGraph,
    features: &[Option<(f64, RawFeatures)>],
    extension_m: f64,
) -> anyhow::Result<RecordBatch> {
    let mut id = UInt64Builder::new();
    let mut class = StringBuilder::new();
    let mut street = BooleanBuilder::new();
    let (mut lon, mut lat, mut length, mut window, mut extension) = (
        Float64Builder::new(),
        Float64Builder::new(),
        Float64Builder::new(),
        Float64Builder::new(),
        Float64Builder::new(),
    );
    let mut cols: [Float64Builder; 5] = std::array::from_fn(|_| Float64Builder::new());
    for (i, f) in features.iter().enumerate() {
        let Some((window_m, f)) = f else { continue };
        let edge = &tg.graph.edges()[i];
        let (x, y) = tg.graph.node(edge.start);
        id.append_value(tg.edge_ids[i]);
        class.append_value(format!("{:?}", tg.classes[i]));
        street.append_value(edge.street);
        lon.append_value(x);
        lat.append_value(y);
        length.append_value(edge.length_m);
        window.append_value(*window_m);
        extension.append_value(extension_m);
        for (c, v) in cols.iter_mut().zip([
            f.poi_150,
            f.signals_per_km,
            f.turn_lane_share,
            f.base_pace_s_per_m,
            f.intersections_500,
        ]) {
            c.append_value(v);
        }
    }
    let [poi, sig, turn, pace, inter] = cols.map(|mut c| Arc::new(c.finish()) as ArrayRef);
    let columns: Vec<(&str, ArrayRef)> = vec![
        ("edge_id", Arc::new(id.finish())),
        ("road_class", Arc::new(class.finish())),
        ("street", Arc::new(street.finish())),
        ("lon", Arc::new(lon.finish())),
        ("lat", Arc::new(lat.finish())),
        ("length_m", Arc::new(length.finish())),
        ("window_m", Arc::new(window.finish())),
        ("extension_m", Arc::new(extension.finish())),
        ("poi_150", poi),
        ("signals_per_km", sig),
        ("turn_lane_share", turn),
        ("base_pace_s_per_m", pace),
        ("intersections_500", inter),
    ];
    Ok(RecordBatch::try_from_iter(columns)?)
}

pub(crate) fn run(a: &Args) -> anyhow::Result<()> {
    if !(a.window_m.is_finite() && a.window_m >= 0.0) {
        bail!("--window-m must be a length, not {}", a.window_m);
    }
    let points = read_points(&a.pois)?;
    let tg = context_graph::build(&a.tiles)?;
    let (pois, inters) = indexes(points, &tg.graph);
    let features = all_features(&tg.graph, a.window_m, &pois, &inters, a.threads)?;
    let b = batch(&tg, &features, a.window_m)?;
    tracing::info!(
        "{} edges with features ({} without a default speed left out)",
        b.num_rows(),
        features.len() - b.num_rows()
    );
    write_parquet(&a.out, &b)?;
    tracing::info!("wrote {}", a.out.display());
    if let (Some(edges), Some(out)) = (&a.stretch_edges, &a.stretches_out) {
        let stretches = read_stretch_edges(edges, &tg)?;
        write_parquet(out, &stretches_batch(&tg, &stretches, &pois, &inters)?)?;
        tracing::info!("wrote {} stretches to {}", stretches.len(), out.display());
    }
    Ok(())
}
