//! `fit-separated`: the separated model's regression table (see
//! `valinor_traffic::separated_fit`), from `ratios`' `stretch_ratios.parquet`, `match-shapes`'
//! `shape_edges.csv`, `travel-times`' `stops.csv`, and the tiles.
//!
//! Rows are stretches in a time bin with at least [`MIN_PASSAGES`] passages and no bus lane;
//! the response is the bus's seconds over the stretch. A stretch's features come from its
//! shape's edges `first_seq..=last_seq`:
//! - default time: each edge's span along the shape at the tile's speed for the edge;
//! - signals and stop signs: `shape_edges.csv`'s flags at each edge's end, with a signal
//!   counted as crossing a major road when the tiles say so ([`crosses_major`]);
//! - bus stops: `stops.csv`'s stops from the first edge's start up to (not including) the last
//!   edge's end, by kind.
//!
//! Stretches with an edge the tiles don't have (or give no speed) are left out and counted.
//!
//! With `--fixed-stop-seconds`, the bus stops aren't regressors: each stretch's stops cost the
//! given seconds by class (the cross-route measurement by default; see
//! `valinor_traffic::stop_effects`), which come off the response, and the other terms are
//! fitted on the rest. `bus_stop_s_per_km` is then those seconds per passage-weighted km.
//!
//! Writes `road_class,day_type,hour,n,time_factor,sig_minor_s,sig_major_s,stopsign_s,
//! bus_stop_s_per_km`, which `write-separated --fit` reads.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufWriter, Write as _};
use std::num::NonZeroUsize;
use std::path::Path;

use anyhow::{Context, anyhow, bail};
use arrow_array::RecordBatch;
use arrow_array::cast::AsArray;
use arrow_array::types::{Float64Type, UInt8Type, UInt32Type};
use parquet::arrow::ProjectionMask;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use serde::Deserialize;
use valhalla_graphtile::GraphId;
use valhalla_graphtile::graph_tile::GraphTile;
use valhalla_graphtile::tile_provider::{DirectoryGraphTileProvider, GraphTileProvider};
use valinor_traffic::separated_fit::{
    Features, GroupKey, MIN_GROUP_ROWS, Observation, Scope, fit_groups,
};
use valinor_traffic::stop_effects::StopSeconds;
use valinor_traffic::travel_times::StopClass;

use crate::tile_facts::crosses_major;
use crate::write_speeds::bin_of;

/// The fewest passages a stretch's bin needs to be a row.
const MIN_PASSAGES: u32 = 10;

/// A row of `shape_edges.csv`, as far as the fit needs it.
///
/// Read raw rather than through `valinor_traffic::shape_edges`, which leaves out zero-length
/// parts and keeps only signals the path runs up to: the fit counts every flag on a
/// stretch's rows, as the prototype did.
#[derive(Deserialize)]
pub(crate) struct EdgeRow {
    shape_id: String,
    pub seq: u32,
    pub edge_id: u64,
    pub shape_start_m: f64,
    pub shape_end_m: f64,
    pub signal_at_end: bool,
    pub stop_sign_at_end: bool,
}

/// Each shape's edge rows, in `seq` order.
pub(crate) fn read_edges(path: &Path) -> anyhow::Result<HashMap<String, Vec<EdgeRow>>> {
    let mut out: HashMap<String, Vec<EdgeRow>> = HashMap::new();
    for row in csv::Reader::from_path(path)
        .with_context(|| format!("reading {}", path.display()))?
        .deserialize()
    {
        let row: EdgeRow = row.with_context(|| format!("reading {}", path.display()))?;
        let rows = out.entry(row.shape_id.clone()).or_default();
        if let Some(last) = rows.last()
            && last.seq >= row.seq
        {
            bail!(
                "shape {}'s edges are out of order at seq {}",
                row.shape_id,
                row.seq
            );
        }
        rows.push(row);
    }
    Ok(out)
}

/// The kinds of bus stop in `stops.csv`. The regression separates four: `both` (near and far
/// side at once) goes with `other`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StopKind {
    MidBlock,
    NearSide,
    FarSide,
    Both,
    Other,
}

impl StopKind {
    fn parse(class: &str) -> Option<Self> {
        match class {
            "mid_block" => Some(Self::MidBlock),
            "near_side" => Some(Self::NearSide),
            "far_side" => Some(Self::FarSide),
            "both" => Some(Self::Both),
            "other" => Some(Self::Other),
            _ => None,
        }
    }

    const fn class(self) -> StopClass {
        match self {
            Self::MidBlock => StopClass::MidBlock,
            Self::NearSide => StopClass::NearSide,
            Self::FarSide => StopClass::FarSide,
            Self::Both => StopClass::Both,
            Self::Other => StopClass::Other,
        }
    }
}

#[derive(Deserialize)]
struct StopRow {
    shape_id: String,
    /// A string, since `stops.csv` can repeat its header row partway through.
    shape_m: String,
    class: String,
}

/// Each shape's stops: meters along the shape and kind, sorted by meters.
pub(crate) fn read_stops(path: &Path) -> anyhow::Result<HashMap<String, Vec<(f64, StopKind)>>> {
    let mut out: HashMap<String, Vec<(f64, StopKind)>> = HashMap::new();
    for row in csv::Reader::from_path(path)
        .with_context(|| format!("reading {}", path.display()))?
        .deserialize()
    {
        let row: StopRow = row.with_context(|| format!("reading {}", path.display()))?;
        if row.class == "class" {
            continue;
        }
        let kind = StopKind::parse(&row.class)
            .ok_or_else(|| anyhow!("unknown stop class {:?} in {}", row.class, path.display()))?;
        let m: f64 = row
            .shape_m
            .parse()
            .with_context(|| format!("stop at {:?} on shape {}", row.shape_m, row.shape_id))?;
        out.entry(row.shape_id).or_default().push((m, kind));
    }
    for stops in out.values_mut() {
        stops.sort_by(|a, b| a.0.total_cmp(&b.0));
    }
    Ok(out)
}

/// What the tiles say about an edge: its default speed, and whether a signal at its end
/// crosses a major road.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TileEdge {
    pub kph: f64,
    pub crosses_major: bool,
}

/// Looks up an edge in the tiles; `None` if they don't have it or give it no speed.
pub(crate) fn tile_edge(input: &DirectoryGraphTileProvider, edge_id: u64) -> Option<TileEdge> {
    let id = GraphId::try_from_id(edge_id).ok()?;
    let tile = input.get_handle_for_tile_containing(id).ok()?;
    let edge = tile.get_directed_edge(id).ok()?;
    (edge.speed() > 0).then(|| TileEdge {
        kph: f64::from(edge.speed()),
        crosses_major: crosses_major(edge, input),
    })
}

/// Why a stretch has no features.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Skip {
    /// Its shape has no edges in `first_seq..=last_seq`.
    NoEdges,
    /// An edge isn't in the tiles, or has no speed there.
    MissingEdge,
    /// An edge's span along the shape isn't finite.
    UnplacedEdge,
}

/// A stretch's features from its edges, with edge lookups cached in `tiles_seen`, and its fixed
/// seconds: with `fixed`, its stops cost those seconds and its stop features are 0; without,
/// the stops are features and nothing is fixed.
fn features(
    edges: &[EdgeRow],
    stops: &[(f64, StopKind)],
    input: &DirectoryGraphTileProvider,
    tiles_seen: &mut HashMap<u64, Option<TileEdge>>,
    fixed: Option<&StopSeconds>,
) -> Result<(Features, f64), Skip> {
    if edges.is_empty() {
        return Err(Skip::NoEdges);
    }
    let mut f = Features::default();
    let (mut from, mut to) = (f64::INFINITY, f64::NEG_INFINITY);
    for e in edges {
        let Some(t) = *tiles_seen
            .entry(e.edge_id)
            .or_insert_with(|| tile_edge(input, e.edge_id))
        else {
            return Err(Skip::MissingEdge);
        };
        if !(e.shape_start_m.is_finite() && e.shape_end_m.is_finite()) {
            return Err(Skip::UnplacedEdge);
        }
        f.default_s += (e.shape_end_m - e.shape_start_m) * 3.6 / t.kph;
        if e.signal_at_end {
            if t.crosses_major {
                f.signals_major += 1.0;
            } else {
                f.signals_minor += 1.0;
            }
        }
        if e.stop_sign_at_end {
            f.stop_signs += 1.0;
        }
        from = from.min(e.shape_start_m);
        to = to.max(e.shape_end_m);
    }
    let first = stops.partition_point(|s| s.0 < from);
    let last = stops.partition_point(|s| s.0 < to);
    let mut fixed_s = 0.0;
    for (_, kind) in stops.get(first..last).unwrap_or_default() {
        if let Some(s) = fixed {
            fixed_s += s.seconds(kind.class());
            continue;
        }
        let n = match kind {
            StopKind::MidBlock => &mut f.stops_mid_block,
            StopKind::NearSide => &mut f.stops_near_side,
            StopKind::FarSide => &mut f.stops_far_side,
            StopKind::Both | StopKind::Other => &mut f.stops_other,
        };
        *n += 1.0;
    }
    Ok((f, fixed_s))
}

/// A named column of a batch, or an error saying which is missing or of the wrong type.
fn column<'a, T: 'a>(
    batch: &'a RecordBatch,
    name: &str,
    cast: impl FnOnce(&'a dyn arrow_array::Array) -> Option<T>,
) -> anyhow::Result<T> {
    let c = batch
        .column_by_name(name)
        .ok_or_else(|| anyhow!("no column {name}"))?;
    cast(c.as_ref()).ok_or_else(|| anyhow!("column {name} is of type {}", c.data_type()))
}

/// Counts of what happened to stretch bins.
#[derive(Debug, Default)]
pub(crate) struct Counts {
    read: u64,
    few_passages: u64,
    bus_lane: u64,
    bad_speed: u64,
    skipped: HashMap<Skip, u64>,
    kept: u64,
}

/// A stretch: its shape, its number on the shape, and its first and last edge rows' `seq`.
pub(crate) type StretchKey = (String, u32, u32, u32);

/// The stretches' rows, the stretch of each row (in the same order), what happened to the
/// stretch bins read, and how many stretches had no features, by why.
pub(crate) type Observations = (
    Vec<Observation>,
    Vec<StretchKey>,
    Counts,
    HashMap<Skip, u64>,
);

/// Reads `stretch_ratios.parquet` into rows, with each stretch's features; with `fixed`, the
/// bus stops' seconds are fixed at those (see [`features`]).
#[expect(clippy::too_many_lines, reason = "one loop over the file's columns")]
pub(crate) fn read_observations(
    path: &Path,
    edges: &HashMap<String, Vec<EdgeRow>>,
    stops: &HashMap<String, Vec<(f64, StopKind)>>,
    input: &DirectoryGraphTileProvider,
    fixed: Option<&StopSeconds>,
) -> anyhow::Result<Observations> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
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
            "bus_lane",
            "day_type",
            "hour",
            "passages",
            "bus_kph",
        ],
    );
    let mut tiles_seen: HashMap<u64, Option<TileEdge>> = HashMap::new();
    let mut stretches: HashMap<(String, u32), Result<(Features, f64), Skip>> = HashMap::new();
    let mut counts = Counts::default();
    let mut out = Vec::new();
    let mut keys = Vec::new();
    for batch in builder.with_projection(mask).build()? {
        let batch = batch?;
        let shape = column(&batch, "shape_id", |c| c.as_string_opt::<i32>())?;
        let stretch = column(&batch, "stretch", |c| c.as_primitive_opt::<UInt32Type>())?;
        let first_seq = column(&batch, "first_seq", |c| c.as_primitive_opt::<UInt32Type>())?;
        let last_seq = column(&batch, "last_seq", |c| c.as_primitive_opt::<UInt32Type>())?;
        let class = column(&batch, "road_class", |c| c.as_string_opt::<i32>())?;
        let length = column(&batch, "length_m", |c| c.as_primitive_opt::<Float64Type>())?;
        let lane = column(&batch, "bus_lane", |c| c.as_boolean_opt())?;
        let day = column(&batch, "day_type", |c| c.as_string_opt::<i32>())?;
        let hour = column(&batch, "hour", |c| c.as_primitive_opt::<UInt8Type>())?;
        let passages = column(&batch, "passages", |c| c.as_primitive_opt::<UInt32Type>())?;
        let bus_kph = column(&batch, "bus_kph", |c| c.as_primitive_opt::<Float64Type>())?;
        for i in 0..batch.num_rows() {
            counts.read += 1;
            if passages.value(i) < MIN_PASSAGES {
                counts.few_passages += 1;
                continue;
            }
            if lane.value(i) {
                counts.bus_lane += 1;
                continue;
            }
            let (v, length_m) = (bus_kph.value(i), length.value(i));
            if !(v.is_finite() && v > 0.0 && length_m.is_finite()) {
                counts.bad_speed += 1;
                continue;
            }
            let shape_id = shape.value(i);
            let key = (shape_id.to_owned(), stretch.value(i));
            let f = stretches.entry(key).or_insert_with(|| {
                let rows = edges.get(shape_id).map_or(&[][..], Vec::as_slice);
                let (a, b) = (first_seq.value(i), last_seq.value(i));
                let from = rows.partition_point(|e| e.seq < a);
                let to = rows.partition_point(|e| e.seq <= b);
                let span = rows.get(from..to).unwrap_or_default();
                let on_shape = stops.get(shape_id).map_or(&[][..], Vec::as_slice);
                features(span, on_shape, input, &mut tiles_seen, fixed)
            });
            let (features, fixed_s) = match f {
                Ok(f) => *f,
                Err(skip) => {
                    *counts.skipped.entry(*skip).or_default() += 1;
                    continue;
                }
            };
            counts.kept += 1;
            keys.push((
                shape_id.to_owned(),
                stretch.value(i),
                first_seq.value(i),
                last_seq.value(i),
            ));
            out.push(Observation {
                road_class: class.value(i).to_owned(),
                bin: bin_of(day.value(i), hour.value(i))?,
                passages: f64::from(passages.value(i)),
                seconds: length_m * 3.6 / v,
                length_m,
                features,
                fixed_s,
            });
        }
    }
    let mut stretch_skips: HashMap<Skip, u64> = HashMap::new();
    for f in stretches.values() {
        if let Err(s) = f {
            *stretch_skips.entry(*s).or_default() += 1;
        }
    }
    tracing::info!(
        "{} stretches, {} of them without features; {} edges looked up, {} not usable in the \
         tiles",
        stretches.len(),
        stretch_skips.values().sum::<u64>(),
        tiles_seen.len(),
        tiles_seen.values().filter(|t| t.is_none()).count()
    );
    Ok((out, keys, counts, stretch_skips))
}

fn write_row(
    out: &mut impl std::io::Write,
    key: &GroupKey,
    n: usize,
    c: &[f64; 5],
) -> anyhow::Result<()> {
    let day = match key.day {
        Scope::One(d) => d.as_str(),
        Scope::All => "all",
    };
    let hour = match key.hour {
        Scope::One(h) => h.to_string(),
        Scope::All => "all".to_owned(),
    };
    writeln!(
        out,
        "{},{day},{hour},{n},{:.3},{:.3},{:.3},{:.3},{:.2}",
        key.road_class, c[0], c[1], c[2], c[3], c[4]
    )?;
    Ok(())
}

pub(crate) fn run(
    tiles: &Path,
    shape_edges: &Path,
    stops: &Path,
    stretches: &Path,
    fixed: Option<&StopSeconds>,
    out: &Path,
) -> anyhow::Result<()> {
    let edges = read_edges(shape_edges)?;
    let stops = read_stops(stops)?;
    tracing::info!(
        "{} shapes with edges, {} with stops",
        edges.len(),
        stops.len()
    );
    let cache = NonZeroUsize::new(64).unwrap_or(NonZeroUsize::MIN);
    let input = DirectoryGraphTileProvider::new(tiles.to_owned(), cache);
    if let Some(s) = fixed {
        tracing::info!("bus stops fixed at {s:?}");
    }
    let (rows, _, counts, stretch_skips) =
        read_observations(stretches, &edges, &stops, &input, fixed)?;
    tracing::info!("stretch bins: {counts:?}; stretches without features: {stretch_skips:?}");
    let fits = fit_groups(&rows, MIN_GROUP_ROWS).context("fitting")?;
    let mut f =
        BufWriter::new(File::create(out).with_context(|| format!("creating {}", out.display()))?);
    writeln!(
        f,
        "road_class,day_type,hour,n,time_factor,sig_minor_s,sig_major_s,stopsign_s,\
         bus_stop_s_per_km"
    )?;
    let (mut written, mut failed) = (0, 0);
    for fit in &fits {
        match &fit.coefficients {
            Ok(c) => {
                let values = [
                    c.time_factor,
                    c.signal_minor_s,
                    c.signal_major_s,
                    c.stop_sign_s,
                    c.bus_stop_s_per_km,
                ];
                write_row(&mut f, &fit.key, fit.rows, &values)?;
                written += 1;
            }
            Err(e) => {
                tracing::warn!("{:?} ({} rows): failed to {e}", fit.key, fit.rows);
                failed += 1;
            }
        }
    }
    f.flush()?;
    tracing::info!(
        "{} rows; wrote {written} groups to {}, {failed} failed",
        rows.len(),
        out.display()
    );
    Ok(())
}
