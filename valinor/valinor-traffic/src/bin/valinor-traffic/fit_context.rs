//! `fit-context`: the context correction to the separated prior (`valinor_traffic::context`),
//! fitted on the same bus stretches as `fit-separated` and in the same way as the study
//! (`eval/propagation/ladder.py`'s Ex5): first the separated regression S per class and time
//! bin on those rows, then one intercept and one coefficient per standardised feature on the
//! stretches' seconds against S's, weighted by passages.
//!
//! A row's S is its group's regression (the bin's, else its day type's, else its class's, as
//! `SeparatedFit::get` looks them up) on its features, bus stops included (the response is a
//! bus's time), floored at `separated::MAX_KPH`. Each stretch's context comes from its shape's
//! edges as the study computed it (`StreetGraph::stretch_features`): its own edges, not
//! windows, which are for applying the fit to single edges.
//!
//! Two fits are written ([`ContextFits`]): the factor on all of S (the study's), and on S's
//! running part only (its time factor times default time), for tiles that carry running time
//! while costing charges control delays.
//!
//! Writes the fits as JSON; with `--rows-out`, every row fitted on (Parquet), for checks.

use std::collections::HashMap;
use std::fs::File;
use std::io::BufWriter;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, bail};
use arrow_array::builder::{Float64Builder, StringBuilder, UInt8Builder, UInt32Builder};
use arrow_array::{ArrayRef, RecordBatch};
use valhalla_graphtile::tile_provider::DirectoryGraphTileProvider;
use valinor_traffic::context::{
    ContextFit, ContextFits, FitPart, FitRow, RawFeatures, ScaledPart, fit,
};
use valinor_traffic::point_index::PointIndex;
use valinor_traffic::separated::MAX_KPH;
use valinor_traffic::separated_fit::{
    FEATURE_COUNT, GroupKey, MIN_GROUP_ROWS, Observation, fit_groups,
};
use valinor_traffic::street::StretchEdge;

use crate::context_graph::{self, TileGraph};
use crate::edge_context::{indexes, read_points};
use crate::fit_separated::{
    EdgeRow, StretchKey, TileEdge, read_edges, read_observations, read_stops, tile_edge,
};
use crate::project_pings::write_parquet;

#[derive(clap::Args)]
pub(crate) struct Args {
    /// The tile directory (read only).
    #[arg(long)]
    pub tiles: PathBuf,
    /// `match-shapes`' `shape_edges.csv`.
    #[arg(long)]
    pub shape_edges: PathBuf,
    /// `travel-times`' `stops.csv`.
    #[arg(long)]
    pub stops: PathBuf,
    /// `ratios`' `stretch_ratios.parquet` (or any file of stretch bins in its schema).
    #[arg(long)]
    pub stretches: PathBuf,
    /// Points of interest (`edge-context --pois`).
    #[arg(long)]
    pub pois: PathBuf,
    /// The fewest rows a group of S needs to be fitted (`fit-separated` uses
    /// `MIN_GROUP_ROWS`; the study used 50).
    #[arg(long, default_value_t = MIN_GROUP_ROWS)]
    pub min_group_rows: usize,
    /// Where to write the fits (JSON).
    #[arg(long)]
    pub out: PathBuf,
    /// Fit per edge, as `write-separated` applies the fit: each row's prediction is the sum
    /// over its stretch's edges of the edge's share of S times its factor, with each edge's
    /// features over a window reaching this far beyond its ends (`edge-context --window-m`;
    /// 0 for the edge alone). Without it, each stretch's own features (the study's form).
    #[arg(long)]
    pub edge_window_m: Option<f64>,
    /// Where to write the rows fitted on, with their S and stretch features (Parquet).
    #[arg(long)]
    pub rows_out: Option<PathBuf>,
    /// Where to write the parts fitted on (Parquet): per row of `--rows-out`, its stretch or
    /// its edges, with their scaled seconds and features.
    #[arg(long)]
    pub parts_out: Option<PathBuf>,
}

/// A row with everything both fits and the check file need.
struct Row {
    /// Its observation.
    obs: usize,
    stretch: usize,
    /// S's coefficients for it.
    columns: [f64; FEATURE_COUNT],
    /// S, floored at the speed cap.
    prior_s: f64,
    /// S's running part.
    running_s: f64,
    /// S unfloored.
    raw_s: f64,
}

fn dot(a: &[f64; FEATURE_COUNT], b: &[f64; FEATURE_COUNT]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

#[expect(
    clippy::too_many_lines,
    reason = "read, fit S, build context, fit, write: in order"
)]
pub(crate) fn run(a: &Args) -> anyhow::Result<()> {
    let edges = read_edges(&a.shape_edges)?;
    let stops = read_stops(&a.stops)?;
    let cache = NonZeroUsize::new(64).unwrap_or(NonZeroUsize::MIN);
    let input = DirectoryGraphTileProvider::new(a.tiles.clone(), cache);
    let (obs, keys, counts, skips) = read_observations(&a.stretches, &edges, &stops, &input, None)?;
    tracing::info!("stretch bins: {counts:?}; stretches without features: {skips:?}");
    // S, per group.
    let groups: HashMap<GroupKey, [f64; FEATURE_COUNT]> = fit_groups(&obs, a.min_group_rows)
        .context("fitting S")?
        .into_iter()
        .filter_map(|g| g.columns.map(|c| (g.key, c)))
        .collect();
    let columns = |o: &Observation| {
        GroupKey::of(&o.road_class, o.bin)
            .iter()
            .find_map(|k| groups.get(k).copied())
    };
    // Context per stretch: its own, and its edges' parts of S with their windows.
    let tg = context_graph::build(&a.tiles)?;
    let (pois, inters) = indexes(read_points(&a.pois)?, &tg.graph);
    let mut stretch_of: HashMap<&StretchKey, usize> = HashMap::new();
    let mut stretches: Vec<Option<Stretch>> = Vec::new();
    let mut stretch_keys: Vec<&StretchKey> = Vec::new();
    let mut windows: HashMap<u32, RawFeatures> = HashMap::new();
    let mut tiles_seen: HashMap<u64, Option<TileEdge>> = HashMap::new();
    let mut rows: Vec<Row> = Vec::new();
    let mut no_s = 0u64;
    for (oi, (o, key)) in obs.iter().zip(&keys).enumerate() {
        let s = *stretch_of.entry(key).or_insert_with(|| {
            let (shape, _, first, last) = key;
            let span = edges.get(shape).map_or(&[][..], Vec::as_slice);
            let from = span.partition_point(|e| e.seq < *first);
            let to = span.partition_point(|e| e.seq <= *last);
            let stretch = stretch_parts(
                span.get(from..to).unwrap_or_default(),
                o.length_m,
                &tg,
                &input,
                &mut tiles_seen,
                (&pois, &inters),
                a.edge_window_m.map(|m| (m, &mut windows)),
            );
            stretches.push(stretch);
            stretch_keys.push(key);
            stretches.len() - 1
        });
        let Some(c) = columns(o) else {
            no_s += 1;
            continue;
        };
        let x = o.features.as_array();
        let raw_s = dot(&c, &x);
        rows.push(Row {
            obs: oi,
            stretch: s,
            columns: c,
            prior_s: raw_s.max(o.length_m * 3.6 / MAX_KPH),
            running_s: c[0] * x[0],
            raw_s,
        });
    }
    // Both fits on the same rows: those with context and a positive running part.
    let (mut whole, mut running, mut used) = (Vec::new(), Vec::new(), Vec::new());
    let (mut whole_parts, mut running_parts) = (Vec::new(), Vec::new());
    let mut no_running = 0u64;
    for (i, r) in rows.iter().enumerate() {
        let Some(st) = &stretches[r.stretch] else {
            continue;
        };
        if r.running_s.is_nan() || r.running_s <= 0.0 {
            no_running += 1;
            continue;
        }
        let o = &obs[r.obs];
        let first = whole_parts.len();
        if a.edge_window_m.is_none() {
            whole_parts.push(FitPart {
                scaled_s: r.prior_s,
                features: st.features,
            });
            running_parts.push(FitPart {
                scaled_s: r.running_s,
                features: st.features,
            });
        } else {
            // S's bus-stop seconds, spread over the stretch by length, and each edge's share
            // scaled so the shares add up to the floored S.
            let bus_stop_s: f64 = (4..FEATURE_COUNT)
                .map(|j| r.columns[j] * o.features.as_array()[j])
                .sum();
            let span: f64 = st.edges.iter().map(|e| e.span_m).sum();
            let floor = r.prior_s / r.raw_s;
            for e in &st.edges {
                let share = (0..4).map(|j| r.columns[j] * e.x[j]).sum::<f64>()
                    + bus_stop_s * e.span_m / span;
                whole_parts.push(FitPart {
                    scaled_s: share * floor,
                    features: e.features,
                });
                running_parts.push(FitPart {
                    scaled_s: r.columns[0] * e.x[0],
                    features: e.features,
                });
            }
        }
        whole.push(FitRow {
            passages: o.passages,
            seconds: o.seconds,
            fixed_s: 0.0,
            parts: first..whole_parts.len(),
        });
        running.push(FitRow {
            passages: o.passages,
            seconds: o.seconds,
            fixed_s: r.raw_s - r.running_s,
            parts: first..running_parts.len(),
        });
        used.push(i);
    }
    tracing::info!(
        "{} stretches ({} with an edge not in the graph or tiles); {} rows with S \
         ({no_s} without a group); {} fitted ({no_running} with no running time left out), {} \
         parts",
        stretches.len(),
        stretches.iter().filter(|s| s.is_none()).count(),
        rows.len(),
        used.len(),
        whole_parts.len()
    );
    if used.is_empty() {
        bail!("no rows to fit");
    }
    let w = a.edge_window_m;
    let fits = ContextFits {
        whole: fit(&whole, &whole_parts, ScaledPart::Whole, w)
            .context("fitting the whole-time factor")?,
        running: fit(&running, &running_parts, ScaledPart::Running, w)
            .context("fitting the running-time factor")?,
    };
    for f in [&fits.whole, &fits.running] {
        tracing::info!(
            "{:?} (window {:?}): intercept {:.4}, beta per sd {:?}, log factor {:.3} to {:.3}, \
             {} iterations",
            f.part,
            f.window_m,
            f.intercept,
            f.beta.map(|b| (b * 1e4).round() / 1e4),
            f.min_log_factor,
            f.max_log_factor,
            f.iterations
        );
    }
    let file = File::create(&a.out).with_context(|| format!("creating {}", a.out.display()))?;
    serde_json::to_writer_pretty(BufWriter::new(file), &fits)?;
    tracing::info!("wrote {}", a.out.display());
    let fitted = Fitted {
        obs: &obs,
        rows: &rows,
        stretches: &stretches,
        stretch_keys: &stretch_keys,
        used: &used,
        running: &running,
        fits: &fits,
    };
    if let Some(path) = &a.rows_out {
        write_parquet(path, &rows_batch(&fitted)?)?;
        tracing::info!("wrote {}", path.display());
    }
    if let Some(path) = &a.parts_out {
        write_parquet(path, &parts_batch(&whole, &whole_parts, &running_parts)?)?;
        tracing::info!("wrote {}", path.display());
    }
    Ok(())
}

/// One edge of a stretch, for the per-edge fit.
struct EdgePart {
    span_m: f64,
    /// Its share of S's non-stop features: default seconds over its span, a signal at its end
    /// on a minor or a major crossing, a stop sign at its end.
    x: [f64; 4],
    /// Its window's features.
    features: RawFeatures,
}

/// A stretch's context: its own features, and its edges' (with `--edge-window-m`).
struct Stretch {
    features: RawFeatures,
    edges: Vec<EdgePart>,
}

/// A stretch's context from its shape's edge rows; `None` if an edge isn't in the graph, or
/// (per edge) the tiles give it no speed.
fn stretch_parts(
    rows: &[EdgeRow],
    length_m: f64,
    tg: &TileGraph,
    input: &DirectoryGraphTileProvider,
    tiles_seen: &mut HashMap<u64, Option<TileEdge>>,
    (pois, inters): (&PointIndex, &PointIndex),
    per_edge: Option<(f64, &mut HashMap<u32, RawFeatures>)>,
) -> Option<Stretch> {
    let parts: Vec<StretchEdge> = rows
        .iter()
        .map(|e| {
            tg.index.get(&e.edge_id).map(|&edge| StretchEdge {
                edge,
                span_m: e.shape_end_m - e.shape_start_m,
                signal_at_end: e.signal_at_end,
            })
        })
        .collect::<Option<_>>()?;
    let features = tg.graph.stretch_features(&parts, length_m, pois, inters);
    let mut edges = Vec::new();
    if let Some((window_m, windows)) = per_edge {
        for (row, part) in rows.iter().zip(&parts) {
            let t = (*tiles_seen
                .entry(row.edge_id)
                .or_insert_with(|| tile_edge(input, row.edge_id)))?;
            let signal = f64::from(u8::from(row.signal_at_end));
            let major = f64::from(u8::from(t.crosses_major));
            let features = *windows.entry(part.edge).or_insert_with(|| {
                let w = tg.graph.window(part.edge, window_m);
                tg.graph.window_features(&w, pois, inters)
            });
            edges.push(EdgePart {
                span_m: part.span_m,
                x: [
                    part.span_m * 3.6 / t.kph,
                    signal * (1.0 - major),
                    signal * major,
                    f64::from(u8::from(row.stop_sign_at_end)),
                ],
                features,
            });
        }
    }
    Some(Stretch { features, edges })
}

/// The parts fitted on, for checks: each part's row (in the order of `rows_out`), its whole and
/// running scaled seconds, and its features.
fn parts_batch(
    rows: &[FitRow],
    whole: &[FitPart],
    running: &[FitPart],
) -> anyhow::Result<RecordBatch> {
    let mut row = UInt32Builder::new();
    let mut f64s: [Float64Builder; 7] = std::array::from_fn(|_| Float64Builder::new());
    for (i, r) in rows.iter().enumerate() {
        for k in r.parts.clone() {
            row.append_value(u32::try_from(i)?);
            let f = &whole[k].features;
            for (b, v) in f64s.iter_mut().zip([
                whole[k].scaled_s,
                running[k].scaled_s,
                f.poi_150,
                f.signals_per_km,
                f.turn_lane_share,
                f.base_pace_s_per_m,
                f.intersections_500,
            ]) {
                b.append_value(v);
            }
        }
    }
    let names = [
        "whole_s",
        "running_s",
        "poi_150",
        "signals_per_km",
        "turn_lane_share",
        "base_pace_s_per_m",
        "intersections_500",
    ];
    let mut columns: Vec<(&str, ArrayRef)> = vec![("row", Arc::new(row.finish()))];
    for (n, mut b) in names.into_iter().zip(f64s) {
        columns.push((n, Arc::new(b.finish())));
    }
    Ok(RecordBatch::try_from_iter(columns)?)
}

/// What the check file is written from.
struct Fitted<'a> {
    obs: &'a [Observation],
    rows: &'a [Row],
    stretches: &'a [Option<Stretch>],
    stretch_keys: &'a [&'a StretchKey],
    /// The rows fitted on (indexes into `rows`), in the order of `running`.
    used: &'a [usize],
    running: &'a [FitRow],
    fits: &'a ContextFits,
}

/// The rows fitted on, with their S and features, for checks.
fn rows_batch(x: &Fitted<'_>) -> anyhow::Result<RecordBatch> {
    let mut shape = StringBuilder::new();
    let mut stretch = UInt32Builder::new();
    let mut class = StringBuilder::new();
    let mut day = StringBuilder::new();
    let mut hour = UInt8Builder::new();
    let mut f64s: [Float64Builder; 14] = std::array::from_fn(|_| Float64Builder::new());
    for (&i, r) in x.used.iter().zip(x.running) {
        let row = &x.rows[i];
        let o = &x.obs[row.obs];
        let key = x.stretch_keys[row.stretch];
        let Some(st) = &x.stretches[row.stretch] else {
            bail!("a fitted row without context");
        };
        let f = &st.features;
        // Stretch-level fits apply to the stretch's own features; per-edge ones don't.
        let log_factor = |fit: &ContextFit| {
            if fit.window_m.is_none() {
                fit.log_factor(f).unwrap_or(f64::NAN)
            } else {
                f64::NAN
            }
        };
        let (prior_s, running_s) = (row.prior_s, row.running_s);
        shape.append_value(&key.0);
        stretch.append_value(key.1);
        class.append_value(&o.road_class);
        day.append_value(o.bin.day_type().as_str());
        hour.append_value(o.bin.hour());
        let values = [
            o.passages,
            o.seconds,
            o.length_m,
            prior_s,
            running_s,
            r.fixed_s,
            f.poi_150,
            f.signals_per_km,
            f.turn_lane_share,
            f.base_pace_s_per_m,
            f.intersections_500,
            log_factor(&x.fits.whole),
            log_factor(&x.fits.running),
            row.raw_s,
        ];
        for (b, v) in f64s.iter_mut().zip(values) {
            b.append_value(v);
        }
    }
    let names = [
        "passages",
        "seconds",
        "length_m",
        "prior_s",
        "running_s",
        "fixed_s",
        "poi_150",
        "signals_per_km",
        "turn_lane_share",
        "base_pace_s_per_m",
        "intersections_500",
        "log_factor_whole",
        "log_factor_running",
        "raw_s",
    ];
    let mut columns: Vec<(&str, ArrayRef)> = vec![
        ("shape_id", Arc::new(shape.finish())),
        ("stretch", Arc::new(stretch.finish())),
        ("road_class", Arc::new(class.finish())),
        ("day_type", Arc::new(day.finish())),
        ("hour", Arc::new(hour.finish())),
    ];
    for (n, mut b) in names.into_iter().zip(f64s) {
        columns.push((n, Arc::new(b.finish())));
    }
    Ok(RecordBatch::try_from_iter(columns)?)
}
