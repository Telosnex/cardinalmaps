//! `write-separated`: a copy of a tile set with predicted speeds from the separated model
//! (see `valinor_traffic::separated`): bus times less the bus-stop effect where buses cover an
//! edge and bin, and the class's running time plus control delays elsewhere (the fit from
//! `fit-separated`).
//!
//! The bus-stop effect on covered edges is, by default (`--bus-stop-correction per-stop`), what
//! the scheduled stops of the shapes on the edge cost a bus, by class and only where they are
//! (`--stop-effects`, from `stop-effects`; see `valinor_traffic::stop_effects`). The table must
//! come from the same stretches as `--ratios`' bus speeds: every edge-bin of
//! `edge_ratios.parquet` needs a row with the same passages, or the run fails.
//! `--bus-stop-correction per-km` takes the fit's `bus_stop_s_per_km` off every covered
//! kilometer instead, as before. Neither matters with `--priors-only`, which uses no bus times
//! on edges.
//!
//! The same edges as `write-speeds` get speeds: drivable, not shortcuts, starting inside the
//! agency's service area. Two passes over the tiles: the first measures, on edges buses
//! cover, the default time over the bus time per class and bin (the plain factor for
//! `--factor-classes`, blended toward the default speed near bus free flow by the ratios'
//! `class_priors.csv` and each covered edge's own ratio); the second writes. With
//! `--edge-level`, bins buses didn't measure on a covered edge take the prior at that edge's
//! level from neighbouring hours. Free flow is the edge's mean weekday night speed (22:00 to
//! 05:00, harmonic), and constrained flow its mean weekday 07:00 to 19:00 speed.
//!
//! With `--running-speed`, edges carry running time only, for auto costing's
//! `valinor_control_delays`, which charges signals and stop signs at the node by movement:
//! uncovered edges get no control delay (the fit's control terms are ignored), and no edge takes
//! back costing's own light time. Covered edges' bus times should then come with the control
//! delays already taken out (`--ratios` from `running_inputs.py`).
//!
//! With `--priors-only`, no edge's speeds come from the buses seen on it: every edge takes its
//! class's prior, by road class and bin, as if no bus covered it (the class's own calibration on
//! factor classes is still measured on covered edges, as a class-level prior). Bins the fit has
//! no row for take the fit interpolated from neighbouring hours
//! (`SeparatedFit::get_interpolated`) rather than the day type's daytime-weighted row.
//! Classes in `--default-classes` get no speeds at all, keeping the tile's default speed.
//!
//! With `--motorway-speeds` (`motorway-speeds`' `motorway_edges.parquet`) and
//! `--motorway-r-norm` (its `regional_r_norm.csv`), mainline motorway edges
//! (`motorway::is_mainline`) take the congestion-ratio model (`valinor_traffic::motorway`) in
//! every bin instead of the factor-class path: the file's speeds on the edges it has (from
//! buses where a segment has a usable cell, its prior elsewhere), and the prior from the
//! regional ratio on the rest. That holds with `--priors-only` too: the model is itself a
//! class-level treatment of what buses saw, and its covered speeds are the point of it.
//! Ramps and other motorway `*_link` edges are not ordinary roads in the tiles' sense and get
//! no speeds either way (as before) unless `--ramp-ratio-cap` bounds motorway ramps by the
//! mainline they connect to (`ramp_caps`), and other factor classes keep the factor path. Motorway
//! speeds are written as they are: no signal time comes off them (none of them models a
//! light's wait). Free flow and constrained flow follow from them as for every edge.
//!
//! With `--context` (`edge-context`'s `edge_context.parquet`) and `--context-fit`
//! (`fit-context`'s fits), edges no bus covers take their regression prior times the context
//! correction (`valinor_traffic::context`) for the edge's window, clamped to the range the fit
//! saw: on all of the prior (running time and control delays, as the study fitted it), or with
//! `--running-speed` on the running time the edge then carries, each with its own fit. Classes
//! in `--context-exclude-classes` (motorway and trunk, where the study found the correction
//! worse than none), factor classes, and mainline motorway are left as they are. The log has,
//! per class, how many edges took the correction and how often the clamp bound.
//!
//! Speeds are written from 1 km/h to `separated::MAX_KPH` (the motorway model has its own,
//! higher cap), or the default speed where nothing applies. Hours become buckets as
//! `predicted::storable_bucket_ratios` has them, and each edge's stored coefficients come from
//! `predicted::fit_for_storage` (`--store-tolerance`; 0 for plain compression). After writing
//! each tile, every written edge is decoded back from the file as routing reads it and compared
//! with the speeds it was written from; the log has, per road class, the mean, 99th and 99.9th
//! percentile, and worst deviation, and the buckets out of range. A bucket that decodes below
//! 0 km/h fails the run. It also has the signed bias in time, per class, of what routing reads
//! against the hours written, split into interpolation between hours, storage, and rounding to
//! whole km/h, and the mean error of each hour's routed time (see `profile_check`).
//!
//! Speed interpolated between hours, and stored as its least-squares nearest in 200
//! coefficients, is even in speed but not in time: in a slow hour between faster ones both lean
//! fast. With `--time-preserving-profiles`, buckets are made so that every hour's mean time is
//! the hour's own (`predicted::time_preserving_bucket_speeds`), and what is compressed is
//! corrected so that the decoded profile keeps that (`predicted::time_preserving_storage_target`);
//! `--store-tolerance` then applies around the corrected buckets. Where those decode below the
//! floor (a few edges with hours of a few km/h), the uncorrected buckets are stored, or failing
//! that speed interpolated between hours; the log counts each. Free flow and constrained flow
//! are the same either way.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::fs::File;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow, bail};
use arrow_array::cast::AsArray;
use arrow_array::types::{Float64Type, UInt8Type, UInt64Type};
use parquet::arrow::ProjectionMask;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use serde::Deserialize;
use valhalla_graphtile::graph_tile::handles::OwnedGraphTileHandle;
use valhalla_graphtile::graph_tile::predicted_speeds::{BUCKETS_PER_WEEK, compress_speed_buckets};
use valhalla_graphtile::graph_tile::{DirectedEdge, GraphTile, GraphTileBuilder};
use valhalla_graphtile::tile_provider::DirectoryGraphTileProvider;
use valhalla_graphtile::tile_provider::GraphTileProvider as _;
use valhalla_graphtile::{Access, GraphId};
use valinor_traffic::context::{Clamp, ContextFit, ContextFits, RawFeatures, ScaledPart};
use valinor_traffic::motorway::{
    MAX_MPH, MPS_PER_MPH, PRIOR_CONGESTION_GAIN, Params, car_free_flow_mps, is_mainline, prior_mps,
};
use valinor_traffic::predicted::{
    MIN_STORED_KPH, StoreTolerance, StoredProfile, bucket_speeds, daytime_ratio, decode_buckets,
    fit_for_storage, hours_of_week, storable_bucket_ratios, time_preserving_bucket_speeds,
    time_preserving_storage_target,
};
use valinor_traffic::separated::{
    Coefficients, EdgeFacts, MAX_KPH, NextSignal, SeparatedFit, Signal,
    covered_running_seconds_per_stop, covered_seconds, covered_seconds_per_stop, fill_with_level,
    free_flow_blend, kph, prior_seconds, without_costing_signals,
};
use valinor_traffic::time_bin::{DayType, TimeBin};

use crate::motorway_speeds::{MotorwayEdges, read_motorway_edges, read_r_norm};
use crate::profile_check::{ProfileCheck, Written};
use crate::ramp_caps::{MAX_HOPS, Ratios, is_motorway_ramp, ramp_bounds};
use crate::tile_facts::{crosses_major, node_signal_at_end, signal_at_end, straight_next};
use crate::write_speeds::{Bbox, bin_of, copy_tree, service_area};

/// Bus speeds and congestion ratios per edge and bin, and whether the edge has a bus lane.
type BusSpeeds = HashMap<u64, ([Option<(f64, f64)>; TimeBin::COUNT], bool)>;

fn read_bus_speeds(ratios: &Path) -> anyhow::Result<BusSpeeds> {
    let path = ratios.join("edge_ratios.parquet");
    let file = File::open(&path).with_context(|| format!("opening {}", path.display()))?;
    let builder = ParquetRecordBatchReaderBuilder::try_new(file)?;
    let mask = ProjectionMask::columns(
        builder.parquet_schema(),
        [
            "edge_id", "day_type", "hour", "bus_kph", "bus_lane", "ratio",
        ],
    );
    let mut out: BusSpeeds = HashMap::new();
    for batch in builder.with_projection(mask).build()? {
        let batch = batch?;
        let col = |name: &str| {
            batch
                .column_by_name(name)
                .cloned()
                .ok_or_else(|| anyhow!("no column {name}"))
        };
        let (edge, day, hour, speed, lane, ratio) = (
            col("edge_id")?,
            col("day_type")?,
            col("hour")?,
            col("bus_kph")?,
            col("bus_lane")?,
            col("ratio")?,
        );
        let ratio = ratio.as_primitive::<Float64Type>();
        let edge = edge.as_primitive::<UInt64Type>();
        let day = day.as_string::<i32>();
        let hour = hour.as_primitive::<UInt8Type>();
        let speed = speed.as_primitive::<Float64Type>();
        let lane = lane.as_boolean();
        for i in 0..batch.num_rows() {
            let bin = bin_of(day.value(i), hour.value(i))?;
            let v = speed.value(i);
            if !(v.is_finite() && v > 0.0) {
                continue;
            }
            let entry = out
                .entry(edge.value(i))
                .or_insert(([None; TimeBin::COUNT], false));
            entry.0[bin.index()] = Some((v, ratio.value(i)));
            entry.1 |= lane.value(i);
        }
    }
    Ok(out)
}

/// How the bus-stop effect comes off covered edges' bus times.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum BusStopCorrection {
    /// What the scheduled stops of the shapes on an edge cost a bus, from `--stop-effects`.
    PerStop,
    /// The fit's `bus_stop_s_per_km` on every covered kilometer (the old behaviour).
    PerKm,
}

/// Per edge, by bin: the passages and stop pace (s/m) of `stop-effects`' table.
type StopEffects = HashMap<u64, [Option<(u64, f64)>; TimeBin::COUNT]>;

fn read_stop_effects(path: &Path) -> anyhow::Result<StopEffects> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let builder = ParquetRecordBatchReaderBuilder::try_new(file)?;
    let mut out: StopEffects = HashMap::new();
    for batch in builder.build()? {
        let batch = batch?;
        let col = |name: &str| {
            batch
                .column_by_name(name)
                .cloned()
                .ok_or_else(|| anyhow!("{}: no column {name}", path.display()))
        };
        let wrong = |name: &str| anyhow!("{}: column {name} has the wrong type", path.display());
        let (edge, day, hour, passages, pace) = (
            col("edge_id")?,
            col("day_type")?,
            col("hour")?,
            col("passages")?,
            col("stop_s_per_m")?,
        );
        let edge = edge
            .as_primitive_opt::<UInt64Type>()
            .ok_or_else(|| wrong("edge_id"))?;
        let day = day
            .as_string_opt::<i32>()
            .ok_or_else(|| wrong("day_type"))?;
        let hour = hour
            .as_primitive_opt::<UInt8Type>()
            .ok_or_else(|| wrong("hour"))?;
        let passages = passages
            .as_primitive_opt::<UInt64Type>()
            .ok_or_else(|| wrong("passages"))?;
        let pace = pace
            .as_primitive_opt::<Float64Type>()
            .ok_or_else(|| wrong("stop_s_per_m"))?;
        for i in 0..batch.num_rows() {
            let bin = bin_of(day.value(i), hour.value(i))?;
            let p = pace.value(i);
            if !p.is_finite() {
                bail!(
                    "{}: edge {} has a stop pace of {p} s/m",
                    path.display(),
                    edge.value(i)
                );
            }
            let slot = &mut out.entry(edge.value(i)).or_insert([None; TimeBin::COUNT])[bin.index()];
            if slot.is_some() {
                bail!(
                    "{}: edge {} has two rows for bin {bin:?}",
                    path.display(),
                    edge.value(i)
                );
            }
            *slot = Some((passages.value(i), p));
        }
    }
    Ok(out)
}

/// Fails unless every edge-bin of `edge_ratios.parquet` in `ratios` has a stop pace pooled over
/// the same passages: the table and the bus speeds come from the same stretches.
fn check_stop_effects(ratios: &Path, effects: &StopEffects) -> anyhow::Result<()> {
    let path = ratios.join("edge_ratios.parquet");
    let file = File::open(&path).with_context(|| format!("opening {}", path.display()))?;
    let builder = ParquetRecordBatchReaderBuilder::try_new(file)?;
    let mask = ProjectionMask::columns(
        builder.parquet_schema(),
        ["edge_id", "day_type", "hour", "passages"],
    );
    let (mut checked, mut missing, mut different) = (0u64, 0u64, 0u64);
    for batch in builder.with_projection(mask).build()? {
        let batch = batch?;
        let col = |name: &str| {
            batch
                .column_by_name(name)
                .cloned()
                .ok_or_else(|| anyhow!("{}: no column {name}", path.display()))
        };
        let (edge, day, hour, passages) = (
            col("edge_id")?,
            col("day_type")?,
            col("hour")?,
            col("passages")?,
        );
        let wrong = |name: &str| anyhow!("{}: column {name} has the wrong type", path.display());
        let edge = edge
            .as_primitive_opt::<UInt64Type>()
            .ok_or_else(|| wrong("edge_id"))?;
        let day = day
            .as_string_opt::<i32>()
            .ok_or_else(|| wrong("day_type"))?;
        let hour = hour
            .as_primitive_opt::<UInt8Type>()
            .ok_or_else(|| wrong("hour"))?;
        let passages = passages
            .as_primitive_opt::<UInt64Type>()
            .ok_or_else(|| wrong("passages"))?;
        for i in 0..batch.num_rows() {
            let bin = bin_of(day.value(i), hour.value(i))?;
            checked += 1;
            match effects.get(&edge.value(i)).and_then(|e| e[bin.index()]) {
                None => missing += 1,
                Some((n, _)) if n != passages.value(i) => different += 1,
                Some(_) => {}
            }
        }
    }
    let rows: usize = effects
        .values()
        .map(|e| e.iter().filter(|b| b.is_some()).count())
        .sum();
    if missing > 0 || different > 0 {
        bail!(
            "the stop effects don't match {}: of {checked} edge-bins, {missing} have no stop \
             pace and {different} were pooled over different passages; run stop-effects on the \
             stretches these bus speeds came from",
            path.display()
        );
    }
    tracing::info!(
        "stop paces agree with the bus speeds' passages on all {checked} edge-bins ({rows} in \
         the table)"
    );
    Ok(())
}

#[derive(Deserialize)]
struct PriorRow {
    road_class: String,
    day_type: String,
    hour: u8,
    ratio: f64,
}

/// The ratios' class priors: per class, the bus congestion ratio by bin.
fn read_class_ratios(
    ratios: &Path,
) -> anyhow::Result<HashMap<String, [Option<f64>; TimeBin::COUNT]>> {
    let path = ratios.join("class_priors.csv");
    let mut out: HashMap<String, [Option<f64>; TimeBin::COUNT]> = HashMap::new();
    for row in csv::Reader::from_path(&path)
        .with_context(|| format!("reading {}", path.display()))?
        .deserialize()
    {
        let row: PriorRow = row?;
        let bin = bin_of(&row.day_type, row.hour)?;
        out.entry(row.road_class).or_insert([None; TimeBin::COUNT])[bin.index()] = Some(row.ratio);
    }
    Ok(out)
}

#[derive(Deserialize)]
struct FitRow {
    road_class: String,
    day_type: String,
    hour: String,
    time_factor: f64,
    sig_minor_s: f64,
    sig_major_s: f64,
    stopsign_s: f64,
    bus_stop_s_per_km: f64,
}

/// Reads `separate_fit2.py`'s table: per class, day type (or `all`), and hour (or `all`).
fn read_fit(path: &Path) -> anyhow::Result<SeparatedFit> {
    let mut fit = SeparatedFit::default();
    for row in csv::Reader::from_path(path)
        .with_context(|| format!("reading {}", path.display()))?
        .deserialize()
    {
        let row: FitRow = row?;
        let day = match row.day_type.as_str() {
            "all" => None,
            d => Some(DayType::parse(d).ok_or_else(|| anyhow!("unknown day type {d}"))?),
        };
        let hour = match row.hour.as_str() {
            "all" => None,
            h => Some(h.parse::<u8>()?),
        };
        fit.insert(
            &row.road_class,
            day,
            hour,
            Coefficients {
                time_factor: row.time_factor,
                signal_minor_s: row.sig_minor_s,
                signal_major_s: row.sig_major_s,
                stop_sign_s: row.stopsign_s,
                bus_stop_s_per_km: row.bus_stop_s_per_km,
            },
        );
    }
    Ok(fit)
}

/// Per class and bin, default and bus seconds on covered edges without bus lanes: the plain
/// factor for `--factor-classes`.
#[derive(Clone, Debug, Default)]
struct Calibration {
    factor: HashMap<String, [(f64, f64); TimeBin::COUNT]>,
}

impl Calibration {
    /// Default time over bus time for a class and bin, or the class's over all bins.
    fn factor(&self, class: &str, bin: usize) -> Option<f64> {
        let f = self.factor.get(class)?;
        let (base, bus) = f[bin];
        if bus > 0.0 {
            return Some(base / bus);
        }
        let (base, bus) = f.iter().fold((0.0, 0.0), |(a, b), (x, y)| (a + x, b + y));
        (bus > 0.0).then(|| base / bus)
    }
}

/// Calls `f(edge index, edge id, edge)` for every edge that gets speeds in a tile.
fn for_each_edge(
    handle: &OwnedGraphTileHandle,
    id: valhalla_graphtile::GraphId,
    area: &Bbox,
    mut f: impl FnMut(usize, u64, &DirectedEdge) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let sw = handle.header().sw_corner();
    for node in handle.nodes() {
        let c = node.coordinate_f64(sw);
        if !area.contains((c.x, c.y)) {
            continue;
        }
        let first = node.edge_index() as usize;
        for i in first..first + usize::from(node.edge_count()) {
            let Some(edge) = handle.directed_edges().get(i) else {
                bail!("node edge index {i} out of range");
            };
            if edge.is_shortcut()
                || !edge.is_road()
                || !edge.forward_access().contains(Access::Auto)
                || edge.speed() == 0
            {
                continue;
            }
            f(i, id.with_feature_index(i as u64)?.value(), edge)?;
        }
    }
    Ok(())
}

/// Calls `f(edge index, edge id, edge)` for every motorway ramp starting inside the area in a
/// tile (`ramp_caps::is_motorway_ramp`).
fn for_each_ramp(
    handle: &OwnedGraphTileHandle,
    id: GraphId,
    area: &Bbox,
    mut f: impl FnMut(usize, u64, &DirectedEdge),
) -> anyhow::Result<()> {
    let sw = handle.header().sw_corner();
    for node in handle.nodes() {
        let c = node.coordinate_f64(sw);
        if !area.contains((c.x, c.y)) {
            continue;
        }
        let first = node.edge_index() as usize;
        for i in first..first + usize::from(node.edge_count()) {
            let Some(edge) = handle.directed_edges().get(i) else {
                bail!("node edge index {i} out of range");
            };
            if is_motorway_ramp(edge) {
                f(i, id.with_feature_index(i as u64)?.value(), edge);
            }
        }
    }
    Ok(())
}

/// With `--ramp-ratio-cap`, each motorway ramp's bound by bin (`ramp_caps`), from the
/// motorway model's mainline speeds over their car free flow.
fn ramp_bounds_for(
    model: &Model<'_>,
    args: &MotorwayArgs,
    input: &DirectoryGraphTileProvider,
    area: &Bbox,
) -> anyhow::Result<Option<HashMap<u64, Ratios>>> {
    let Some(m) = model.motorway.as_ref().filter(|_| args.ramp_ratio_cap) else {
        return Ok(None);
    };
    let (bounds, unbounded) = ramp_bounds(input, area, |edge_id, edge| {
        let base_kph = f64::from(edge.speed());
        let free_kph = car_free_flow_mps(base_kph) * 3.6;
        m.speeds(edge_id, base_kph, &mut HashMap::new())
            .map(|v| (v / free_kph).min(1.0))
    })?;
    tracing::info!(
        "ramp bounds for {} motorway ramps; {unbounded} with no mainline within {MAX_HOPS} ramps \
         keep their default",
        bounds.len()
    );
    Ok(Some(bounds))
}

/// The harmonic mean speed over some bins (time-weighted over equal lengths).
fn harmonic(speeds: &[f64; TimeBin::COUNT], bins: impl Iterator<Item = TimeBin>) -> Option<f64> {
    let (mut inv, mut n) = (0.0, 0.0);
    for b in bins {
        inv += 1.0 / speeds[b.index()];
        n += 1.0;
    }
    (n > 0.0).then(|| n / inv)
}

/// `write-separated`'s options for motorway speeds from `motorway-speeds`.
#[derive(clap::Args)]
pub(crate) struct MotorwayArgs {
    /// `motorway-speeds`' `motorway_edges.parquet`: mainline motorway edges take the
    /// congestion-ratio model's speeds in every bin instead of the factor-class path.
    #[arg(long, requires = "motorway_r_norm")]
    pub motorway_speeds: Option<PathBuf>,
    /// With `--motorway-speeds`, `motorway-speeds`' `regional_r_norm.csv`, for the prior on
    /// mainline motorway edges not in the file.
    #[arg(long, requires = "motorway_speeds")]
    pub motorway_r_norm: Option<PathBuf>,
    /// With `--motorway-speeds`, the prior's gain on the regional slowdown (as given to
    /// `motorway-speeds`; checked against the file's prior bins).
    #[arg(long, default_value_t = PRIOR_CONGESTION_GAIN)]
    pub prior_congestion_gain: f64,
    /// With `--motorway-speeds`, give motorway ramps speeds too: their default speed times the
    /// congestion ratio of the mainline they connect to (`ramp_caps`), by bin, never above
    /// their default. Off, ramps keep their default speed in every hour.
    #[arg(long, requires = "motorway_speeds")]
    pub ramp_ratio_cap: bool,
}

/// `write-separated`'s options for the context correction from `edge-context` and
/// `fit-context`.
#[derive(clap::Args)]
pub(crate) struct ContextArgs {
    /// `edge-context`'s `edge_context.parquet`: with `--context-fit`, edges no bus covers
    /// take their prior times the context correction for their window.
    #[arg(long, requires = "context_fit")]
    pub context: Option<PathBuf>,
    /// With `--context`, `fit-context`'s fits (JSON).
    #[arg(long, requires = "context")]
    pub context_fit: Option<PathBuf>,
    /// With `--context`, road classes left without the correction (comma-separated, as in
    /// the tiles; empty for none).
    #[arg(long, value_delimiter = ',', default_value = "Motorway,Trunk")]
    pub context_exclude_classes: Vec<String>,
}

/// Per class, how many edges took the context correction, by whether the clamp bound, and how
/// many had no context.
#[derive(Debug, Default)]
struct ContextStats {
    by_class: BTreeMap<String, [u64; 4]>,
}

impl ContextStats {
    const APPLIED: usize = 0;
    const LOW: usize = 1;
    const HIGH: usize = 2;
    const MISSING: usize = 3;
}

/// The context correction: each edge's features and the fit for the part of the prior it
/// multiplies.
struct EdgeContext {
    features: HashMap<u64, RawFeatures>,
    fit: ContextFit,
    exclude: Vec<String>,
    stats: RefCell<ContextStats>,
}

/// Reads the edges of `edge_context.parquet` that start inside `area`, and the extension of
/// their windows (`edge-context --window-m`).
fn read_edge_context(
    path: &Path,
    area: &Bbox,
) -> anyhow::Result<(HashMap<u64, RawFeatures>, Option<f64>)> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let builder = ParquetRecordBatchReaderBuilder::try_new(file)?;
    let names = [
        "edge_id",
        "lon",
        "lat",
        "poi_150",
        "signals_per_km",
        "turn_lane_share",
        "base_pace_s_per_m",
        "intersections_500",
        "extension_m",
    ];
    let mask = ProjectionMask::columns(builder.parquet_schema(), names);
    let mut out = HashMap::new();
    let mut extension: Option<f64> = None;
    for batch in builder.with_projection(mask).build()? {
        let batch = batch?;
        let f = |name: &str| {
            batch
                .column_by_name(name)
                .and_then(|c| c.as_primitive_opt::<Float64Type>().cloned())
                .ok_or_else(|| anyhow!("{}: no float64 column {name}", path.display()))
        };
        let edge = batch
            .column_by_name("edge_id")
            .and_then(|c| c.as_primitive_opt::<UInt64Type>().cloned())
            .ok_or_else(|| anyhow!("{}: no uint64 column edge_id", path.display()))?;
        let (lon, lat, ext) = (f("lon")?, f("lat")?, f("extension_m")?);
        for &e in ext.values() {
            match extension {
                Some(x) if x.to_bits() != e.to_bits() => {
                    bail!("{} mixes windows of {x} m and {e} m", path.display())
                }
                _ => extension = Some(e),
            }
        }
        let (poi, sig, turn, pace, inter) = (
            f("poi_150")?,
            f("signals_per_km")?,
            f("turn_lane_share")?,
            f("base_pace_s_per_m")?,
            f("intersections_500")?,
        );
        for i in 0..batch.num_rows() {
            if !area.contains((lon.value(i), lat.value(i))) {
                continue;
            }
            out.insert(
                edge.value(i),
                RawFeatures {
                    poi_150: poi.value(i),
                    signals_per_km: sig.value(i),
                    turn_lane_share: turn.value(i),
                    base_pace_s_per_m: pace.value(i),
                    intersections_500: inter.value(i),
                },
            );
        }
    }
    Ok((out, extension))
}

impl EdgeContext {
    fn read(a: &ContextArgs, area: &Bbox, running_speed: bool) -> anyhow::Result<Option<Self>> {
        let (Some(context), Some(fit)) = (&a.context, &a.context_fit) else {
            return Ok(None);
        };
        let file = File::open(fit).with_context(|| format!("opening {}", fit.display()))?;
        let fits: ContextFits = serde_json::from_reader(std::io::BufReader::new(file))
            .with_context(|| format!("reading {}", fit.display()))?;
        // The factor multiplies the part of the prior it was fitted on: with running speeds,
        // the edge carries running time only.
        let part = if running_speed {
            ScaledPart::Running
        } else {
            ScaledPart::Whole
        };
        let fit = fits.get(part).clone();
        if !fit.has_expected_features() || fit.part != part {
            bail!(
                "{} has a {:?} fit on features {:?}, not this code's",
                a.context_fit.as_deref().unwrap_or(Path::new("")).display(),
                fit.part,
                fit.features
            );
        }
        let (features, extension) = read_edge_context(context, area)?;
        let Some(extension_m) = extension else {
            bail!("{} has no edges", context.display());
        };
        // A fit on edges' windows applies to windows of the same reach only; a fit on
        // stretches' own features applies to any (that is the study's proposal).
        if let Some(w) = fit.window_m
            && w.to_bits() != extension_m.to_bits()
        {
            bail!(
                "{} was fitted on windows reaching {w} m, but {} has windows reaching \
                 {extension_m} m",
                a.context_fit.as_deref().unwrap_or(Path::new("")).display(),
                context.display()
            );
        }
        tracing::info!(
            "context for {} edges in the area (windows reaching {extension_m} m); {part:?} fit \
             (window {:?}): intercept {:.4}, beta {:?}, factor {:.3} to {:.3}; not on {:?}",
            features.len(),
            fit.window_m,
            fit.intercept,
            fit.beta,
            fit.min_log_factor.exp(),
            fit.max_log_factor.exp(),
            a.context_exclude_classes
        );
        Ok(Some(Self {
            features,
            fit,
            exclude: a.context_exclude_classes.clone(),
            stats: RefCell::new(ContextStats::default()),
        }))
    }

    /// The factor for an edge of a class, counting it; `None` for excluded classes and edges
    /// without context.
    fn factor(&self, edge_id: u64, class: &str) -> Option<f64> {
        if self.exclude.iter().any(|c| c == class) {
            return None;
        }
        let mut stats = self.stats.borrow_mut();
        let counts = stats.by_class.entry(class.to_owned()).or_default();
        let Some((factor, clamp)) = self.features.get(&edge_id).and_then(|f| self.fit.factor(f))
        else {
            counts[ContextStats::MISSING] += 1;
            return None;
        };
        counts[ContextStats::APPLIED] += 1;
        match clamp {
            Clamp::None => {}
            Clamp::Low => counts[ContextStats::LOW] += 1,
            Clamp::High => counts[ContextStats::HIGH] += 1,
        }
        Some(factor)
    }

    fn report(&self) {
        let stats = self.stats.borrow();
        let mut lines = String::from("class edges clamped_low clamped_high no_context");
        for (class, c) in &stats.by_class {
            let _ = write!(
                lines,
                "\n{class} {} {} {} {}",
                c[ContextStats::APPLIED],
                c[ContextStats::LOW],
                c[ContextStats::HIGH],
                c[ContextStats::MISSING]
            );
        }
        tracing::info!("context correction on uncovered edges by class:\n{lines}");
    }
}

/// Mainline motorway speeds from the congestion-ratio model.
struct MotorwayModel {
    edges: MotorwayEdges,
    r_norm: [f64; TimeBin::COUNT],
    params: Params,
}

/// How far (km/h) a prior bin in `motorway_edges.parquet` may be from the prior recomputed
/// here before the two are taken to disagree on their parameters.
const PRIOR_TOLERANCE_KPH: f64 = 1e-6;

impl MotorwayModel {
    fn read(a: &MotorwayArgs) -> anyhow::Result<Option<Self>> {
        let (Some(speeds), Some(r_norm)) = (&a.motorway_speeds, &a.motorway_r_norm) else {
            return Ok(None);
        };
        let edges = read_motorway_edges(speeds)?;
        let r_norm = read_r_norm(r_norm)?;
        let params = Params {
            prior_congestion_gain: a.prior_congestion_gain,
            ..Params::default()
        };
        tracing::info!("motorway speeds for {} edges", edges.len());
        Ok(Some(Self {
            edges,
            r_norm,
            params,
        }))
    }

    /// The prior for an edge in a bin, km/h.
    fn prior_kph(&self, base_kph: f64, bin: usize) -> f64 {
        prior_mps(base_kph, self.r_norm[bin], &self.params) * 3.6
    }

    /// Fails unless every prior bin of the file is the prior recomputed here, for the file's
    /// edges as `tiles` has them: the file and these options agree on the prior's parameters
    /// and `R_norm`.
    fn check_priors(&self, tiles: &DirectoryGraphTileProvider) -> anyhow::Result<()> {
        let mut checked = 0u64;
        for (&edge_id, bins) in &self.edges {
            let id = GraphId::try_from_id(edge_id)?;
            let tile = tiles.get_handle_for_tile_containing(id)?;
            let edge = tile.get_directed_edge(id)?;
            if !is_mainline(edge) {
                bail!("motorway speeds for edge {edge_id}, which isn't mainline motorway");
            }
            let base_kph = f64::from(edge.speed());
            for (b, v) in bins.iter().enumerate() {
                let Some((kph, covered)) = v else {
                    bail!("edge {edge_id} has no motorway speed for bin {b}");
                };
                if *covered {
                    continue;
                }
                let want = self.prior_kph(base_kph, b);
                if (kph - want).abs() > PRIOR_TOLERANCE_KPH {
                    bail!(
                        "edge {edge_id}'s prior for bin {b} is {kph} km/h in the file but \
                         {want} km/h here: give the same parameters and R_norm as \
                         motorway-speeds had"
                    );
                }
                checked += 1;
            }
        }
        tracing::info!("motorway priors agree with the file on {checked} edge-bins");
        Ok(())
    }

    /// A mainline edge's speeds by bin, km/h, counting where they came from.
    fn speeds(
        &self,
        edge_id: u64,
        base_kph: f64,
        counts: &mut HashMap<&'static str, u64>,
    ) -> [f64; TimeBin::COUNT] {
        let own = self.edges.get(&edge_id);
        std::array::from_fn(|b| {
            let (kph, source) = own.and_then(|o| o[b]).map_or_else(
                || (self.prior_kph(base_kph, b), "motorway_prior"),
                |(kph, covered)| {
                    let source = if covered {
                        "motorway_covered"
                    } else {
                        "motorway_segment_prior"
                    };
                    (kph, source)
                },
            );
            *counts.entry(source).or_default() += 1;
            kph
        })
    }
}

/// What `write-separated` reads and writes.
#[expect(
    clippy::struct_excessive_bools,
    reason = "the command's flags, one each"
)]
pub(crate) struct Options<'a> {
    pub tiles: &'a Path,
    pub ratios: &'a Path,
    pub fit: &'a Path,
    pub gtfs: &'a Path,
    pub margin_deg: f64,
    pub factor_classes: &'a [String],
    pub edge_level: bool,
    pub running_speed: bool,
    pub priors_only: bool,
    pub default_classes: &'a [String],
    pub motorway: &'a MotorwayArgs,
    pub context: &'a ContextArgs,
    pub bus_stop_correction: BusStopCorrection,
    /// `stop-effects`' table, for [`BusStopCorrection::PerStop`].
    pub stop_effects: Option<&'a Path>,
    /// How closely stored profiles must follow the written speeds; `None` for plain
    /// compression.
    pub store_tolerance: Option<StoreTolerance>,
    /// Buckets and stored profiles that keep every hour's mean time
    /// (`--time-preserving-profiles`).
    pub time_preserving: bool,
    pub out: &'a Path,
}

/// Pass 1: on covered edges, each class's per-bin default and bus seconds.
fn calibrate(
    input: &DirectoryGraphTileProvider,
    tiles: &Path,
    area: &Bbox,
    bus: &BusSpeeds,
) -> anyhow::Result<Calibration> {
    let mut cal = Calibration::default();
    for id in input.tile_ids()? {
        let path = tiles.join(id.file_path("gph")?);
        let bytes = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        let handle = OwnedGraphTileHandle::try_from(bytes)
            .map_err(|e| anyhow!("decoding {}: {e}", path.display()))?;
        for_each_edge(&handle, id, area, |_, edge_id, edge| {
            let Some((speeds, lane)) = bus.get(&edge_id) else {
                return Ok(());
            };
            let class = format!("{:?}", edge.classification());
            let length = f64::from(edge.length());
            let base_s = length * 3.6 / f64::from(edge.speed());
            if !lane {
                let f = cal
                    .factor
                    .entry(class)
                    .or_insert([(0.0, 0.0); TimeBin::COUNT]);
                for (b, v) in speeds.iter().enumerate() {
                    if let Some((v, _)) = v {
                        f[b].0 += base_s;
                        f[b].1 += length * 3.6 / v;
                    }
                }
            }
            Ok(())
        })?;
    }
    Ok(cal)
}

/// Everything an edge's speeds come from.
#[expect(
    clippy::struct_excessive_bools,
    reason = "the command's flags, one each"
)]
struct Model<'a> {
    bus: BusSpeeds,
    class_ratios: HashMap<String, [Option<f64>; TimeBin::COUNT]>,
    fit: SeparatedFit,
    cal: Calibration,
    factor_classes: &'a [String],
    edge_level: bool,
    running_speed: bool,
    priors_only: bool,
    default_classes: &'a [String],
    motorway: Option<MotorwayModel>,
    context: Option<EdgeContext>,
    /// Per covered edge and bin, the stop pace (s/m) to take off the bus time, with the
    /// per-stop correction; `None` takes the fit's per-km effect off instead.
    stop_paces: Option<HashMap<u64, [Option<f64>; TimeBin::COUNT]>>,
    /// Make buckets that keep every hour's mean time ([`profile_from_speeds`]).
    time_preserving: bool,
}

impl Model<'_> {
    /// Whether an edge keeps the tile's default speed (gets no speeds written).
    fn keeps_default(&self, edge: &DirectedEdge) -> bool {
        self.priors_only
            && self
                .default_classes
                .contains(&format!("{:?}", edge.classification()))
    }

    /// A class's coefficients for a bin, as this run looks them up.
    fn coefficients(&self, class: &str, bin: TimeBin) -> Option<Coefficients> {
        if self.priors_only {
            self.fit.get_interpolated(class, bin)
        } else {
            self.fit.get(class, bin).copied()
        }
    }

    /// What an edge gets written ([`profile_from_speeds`]), counting where each bin's speed
    /// came from.
    fn edge_profile(
        &self,
        edge_id: u64,
        edge: &DirectedEdge,
        input: &DirectoryGraphTileProvider,
        counts: &mut HashMap<&'static str, u64>,
    ) -> Profile {
        let base_kph = f64::from(edge.speed());
        profile_from_speeds(
            base_kph,
            &self.edge_speeds(edge_id, edge, input, counts),
            self.time_preserving,
        )
    }

    /// An edge's speed per bin, in km/h, counting where each bin's speed came from.
    fn edge_speeds(
        &self,
        edge_id: u64,
        edge: &DirectedEdge,
        input: &DirectoryGraphTileProvider,
        counts: &mut HashMap<&'static str, u64>,
    ) -> [f64; TimeBin::COUNT] {
        let class = format!("{:?}", edge.classification());
        let base_kph = f64::from(edge.speed());
        if let Some(m) = self.motorway.as_ref().filter(|_| is_mainline(edge)) {
            return m.speeds(edge_id, base_kph, counts);
        }
        let facts = EdgeFacts {
            length_m: f64::from(edge.length()),
            base_kph,
            signal: signal_at_end(edge, input).then(|| Signal {
                crosses_major: crosses_major(edge, input),
                costing_charges: node_signal_at_end(edge, input),
            }),
            stop_sign_at_end: edge.has_stop_sign(),
            next_signal: straight_next(edge, input).and_then(|n| {
                n.signal.map(|signal| NextSignal {
                    length_m: n.length_m,
                    signal,
                })
            }),
        };
        let use_factor = self.factor_classes.contains(&class);
        let class_ratio = |b: usize| {
            self.class_ratios
                .get(&class)
                .and_then(|r| r[b])
                .unwrap_or(1.0)
        };
        // On factor classes (motorways), buses in a bus or HOV lane flow past the traffic a
        // car is in, so those edges take the class's factor instead.
        // With priors only, no edge's own buses count.
        let observed = if self.priors_only {
            None
        } else {
            self.bus
                .get(&edge_id)
                .filter(|(_, lane)| !(use_factor && *lane))
                .map(|(s, _)| s)
        };
        // The context correction, on regression priors of edges no bus covers.
        let context = if observed.is_none() && !use_factor {
            self.context
                .as_ref()
                .and_then(|c| c.factor(edge_id, &class))
        } else {
            None
        };
        let in_context = |s: f64| context.map_or(s, |f| s * f);
        // Per bin: seconds from buses, and from the prior (class factor or regression).
        let mut observed_s = [None; TimeBin::COUNT];
        let mut prior_s = [None; TimeBin::COUNT];
        for bin in TimeBin::all() {
            let b = bin.index();
            let c = self.coefficients(&class, bin);
            let c = c.as_ref();
            observed_s[b] = observed.and_then(|o| o[b]).map(|(v, r)| {
                if use_factor {
                    // Free flow only when both the edge and its class look free: a bus at its
                    // own free speed in a busy hour is likely in an HOV lane.
                    let state = class_ratio(b).min(r);
                    facts.length_m * 3.6 / free_flow_blend(v, r, state, base_kph)
                } else if let Some(paces) = &self.stop_paces {
                    let pace = paces.get(&edge_id).and_then(|p| p[b]).unwrap_or(0.0);
                    if self.running_speed {
                        covered_running_seconds_per_stop(facts.length_m, v, pace, base_kph)
                    } else {
                        covered_seconds_per_stop(facts.length_m, v, pace)
                    }
                } else {
                    covered_seconds(facts.length_m, v, c)
                }
            });
            prior_s[b] = if use_factor {
                self.cal.factor(&class, b).map(|f| {
                    let r = class_ratio(b);
                    facts.length_m * 3.6 / free_flow_blend(base_kph * f, r, r, base_kph)
                })
            } else if self.running_speed {
                c.map(|c| in_context(prior_seconds(&facts, &c.without_controls())))
            } else {
                c.map(|c| in_context(prior_seconds(&facts, c)))
            };
            let source = match (observed_s[b], prior_s[b], observed) {
                (Some(_), _, _) => "observed",
                (None, Some(_), Some(_)) => "covered_edge_prior",
                (None, Some(_), None) => "prior",
                (None, None, _) => "base",
            };
            *counts.entry(source).or_default() += 1;
        }
        let filled = if self.edge_level {
            fill_with_level(&observed_s, &prior_s)
        } else {
            std::array::from_fn(|b| observed_s[b].or(prior_s[b]))
        };
        // Modeled seconds hold each light's whole wait; auto costing adds its own light time on
        // top, so that comes off here. Bins left at the base speed are untouched: they carry no
        // signal delay of their own.
        // With running speeds, costing charges the whole control delay itself: nothing comes off.
        filled.map(|s| {
            s.map_or(base_kph, |s| {
                if self.running_speed {
                    kph(facts.length_m, s)
                } else {
                    kph(facts.length_m, without_costing_signals(s, &facts))
                }
            })
        })
    }
}

/// What an edge gets written.
struct Profile {
    /// Free-flow speed, km/h, as the tile keeps it.
    free: u8,
    /// Constrained-flow speed, km/h, as the tile keeps it.
    constrained: u8,
    /// Speed per bucket of the week, km/h.
    buckets: Box<[f32; BUCKETS_PER_WEEK]>,
    /// Speed per hour of the week from Sunday 00:00, km/h: the bins the buckets come from.
    hours: Box<[f64; 168]>,
    /// With `time_preserving`, the buckets speed interpolation would have made, to store
    /// where the time-preserving ones can't be ([`store_profiles`]).
    fallback: Option<Box<[f32; BUCKETS_PER_WEEK]>>,
}

/// What an edge with these speeds (km/h by bin) gets written: buckets interpolated in speed
/// between hours (`predicted::storable_bucket_ratios`), or, with `time_preserving`, buckets
/// whose mean time over every hour is the hour's own
/// (`predicted::time_preserving_bucket_speeds`).
fn profile_from_speeds(
    base_kph: f64,
    speeds: &[f64; TimeBin::COUNT],
    time_preserving: bool,
) -> Profile {
    let ratios = speeds.map(|v| v / base_kph);
    let night = harmonic(
        speeds,
        (0..5u8)
            .chain(22..24)
            .filter_map(|h| TimeBin::from_parts(DayType::Weekday, h)),
    )
    .unwrap_or(base_kph);
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "km/h clamped to a u8"
    )]
    let (free, constrained) = (
        night.round().clamp(1.0, 255.0) as u8,
        (base_kph * daytime_ratio(&ratios))
            .round()
            .clamp(1.0, 255.0) as u8,
    );
    let hours = Box::new(hours_of_week(speeds));
    let by_speed = Box::new(bucket_speeds(base_kph, &storable_bucket_ratios(&ratios)));
    let (buckets, fallback) = if time_preserving {
        (
            Box::new(time_preserving_bucket_speeds(&hours)),
            Some(by_speed),
        )
    } else {
        (by_speed, None)
    };
    Profile {
        free,
        constrained,
        buckets,
        hours,
        fallback,
    }
}

/// Nothing is written faster than either model's cap (or the edge's own default speed): a
/// stored bucket above this (and above the edge's fastest intended one) is out of range.
#[expect(clippy::cast_possible_truncation, reason = "a speed in km/h")]
const CHECK_CEILING_KPH: f32 = if MAX_KPH > MAX_MPH * MPS_PER_MPH * 3.6 {
    MAX_KPH
} else {
    MAX_MPH * MPS_PER_MPH * 3.6
} as f32;

/// Logs the stored profiles against the speeds written, failing if any decodes below 0 km/h.
fn report_check(
    check: &ProfileCheck,
    fit_counts: &HashMap<&'static str, u64>,
    o: &Options<'_>,
) -> anyhow::Result<()> {
    tracing::info!("stored profiles ({:?}): {fit_counts:?}", o.store_tolerance);
    tracing::info!(
        "predicted speeds as stored against as written (km/h; ceiling {CHECK_CEILING_KPH:.1}):\n{}",
        check.report()
    );
    let negative = check.negative();
    if negative > 0 {
        bail!(
            "{negative} stored predicted-speed buckets decode below 0 km/h (see the table above); \
             the tiles in {} are not fit to route on",
            o.out.display()
        );
    }
    Ok(())
}

/// How a time-preserving profile was stored, and how close a corrected one's worst hour came,
/// for the log.
fn time_kind(t: TimeStorage) -> &'static str {
    match t {
        TimeStorage::Corrected(w) if w <= 0.001 => "corrected_within_0.1%",
        TimeStorage::Corrected(w) if w <= 0.01 => "corrected_within_1%",
        TimeStorage::Corrected(w) if w <= 0.05 => "corrected_within_5%",
        TimeStorage::Corrected(_) => "corrected_beyond_5%",
        TimeStorage::Uncorrected => "uncorrected_floor",
        TimeStorage::SpeedInterpolated => "speed_interpolated_floor",
    }
}

/// How a stored profile was found, for the log.
const fn fit_kind(p: &StoredProfile) -> &'static str {
    match (p.iterations, p.fits, p.plain) {
        (0, _, _) => "plain",
        (_, true, _) => "fitted",
        (_, false, false) => "beyond_tolerance_fitted",
        (_, false, true) => "beyond_tolerance_plain",
    }
}

/// How a time-preserving profile was stored.
#[derive(Clone, Copy, Debug, PartialEq)]
enum TimeStorage {
    /// Corrected for compression's smoothing; the worst hour's remaining relative error in
    /// mean time.
    Corrected(f64),
    /// The corrected profile decoded below the floor and the uncorrected one didn't.
    Uncorrected,
    /// Both decoded below the floor: stored from speed interpolated between hours instead,
    /// as without `--time-preserving-profiles`.
    SpeedInterpolated,
}

/// An edge's stored profile, and with `--time-preserving-profiles`, how.
struct Stored {
    profile: StoredProfile,
    time: Option<TimeStorage>,
}

/// Stores `speeds` ([`fit_for_storage`] within `tolerance`, or plain compression).
fn store(speeds: &[f32; BUCKETS_PER_WEEK], tolerance: Option<StoreTolerance>) -> StoredProfile {
    match tolerance {
        Some(t) => fit_for_storage(speeds, t),
        None => StoredProfile {
            coefficients: compress_speed_buckets(speeds),
            iterations: 0,
            fits: true,
            plain: true,
        },
    }
}

/// Whether a stored profile decodes below the floor anywhere: below [`MIN_STORED_KPH`], or
/// below the slowest of `intended` if that is slower.
fn below_floor(p: &StoredProfile, intended: &[f32; BUCKETS_PER_WEEK]) -> bool {
    let slowest = intended.iter().copied().fold(MIN_STORED_KPH, f32::min);
    decode_buckets(&p.coefficients).iter().any(|&d| d < slowest)
}

/// Each written edge's stored profile ([`fit_for_storage`]), or plain compression without a
/// tolerance, over up to `threads` threads.
///
/// With `time_preserving`, the profile stored is of the buckets corrected to keep every hour's
/// mean time as decoded ([`time_preserving_storage_target`]). Time-preserving buckets are
/// sharper than speed interpolated between hours, and on a few edges with hours of a few km/h
/// they ring below the floor where speed interpolation doesn't: there the uncorrected buckets
/// are stored if they don't, and otherwise speed interpolated between hours (`w.fallback`),
/// which becomes the edge's written speeds (so the check compares against what was stored).
fn store_profiles(
    written: &mut [Written],
    tolerance: Option<StoreTolerance>,
    time_preserving: bool,
    threads: usize,
) -> anyhow::Result<Vec<Stored>> {
    let one = |w: &mut Written| {
        if !time_preserving {
            return Stored {
                profile: store(&w.speeds, tolerance),
                time: None,
            };
        }
        let (target, worst) = time_preserving_storage_target(&w.hours);
        let corrected = store(&target, tolerance);
        if !below_floor(&corrected, &w.speeds) {
            return Stored {
                profile: corrected,
                time: Some(TimeStorage::Corrected(worst)),
            };
        }
        let uncorrected = store(&w.speeds, tolerance);
        if !below_floor(&uncorrected, &w.speeds) {
            return Stored {
                profile: uncorrected,
                time: Some(TimeStorage::Uncorrected),
            };
        }
        match w.fallback.take() {
            Some(fallback) => {
                w.speeds = fallback;
                Stored {
                    profile: store(&w.speeds, tolerance),
                    time: Some(TimeStorage::SpeedInterpolated),
                }
            }
            // Nothing else to store: the uncorrected profile, below the floor as it is (the
            // check reports it).
            None => Stored {
                profile: uncorrected,
                time: Some(TimeStorage::Uncorrected),
            },
        }
    };
    let chunk = written.len().div_ceil(threads.max(1)).max(1);
    let parts = std::thread::scope(|scope| {
        let workers: Vec<_> = written
            .chunks_mut(chunk)
            .map(|part| scope.spawn(move || part.iter_mut().map(one).collect::<Vec<_>>()))
            .collect();
        workers
            .into_iter()
            .map(|w| w.join().map_err(|_| anyhow!("a profile worker panicked")))
            .collect::<anyhow::Result<Vec<_>>>()
    })?;
    Ok(parts.into_iter().flatten().collect())
}

/// The per-stop correction's stop paces, checked against the bus speeds, or `None` where the
/// run takes the per-km effect (or uses no bus times on edges, with `--priors-only`).
fn stop_paces_for(
    o: &Options<'_>,
) -> anyhow::Result<Option<HashMap<u64, [Option<f64>; TimeBin::COUNT]>>> {
    if o.priors_only {
        return Ok(None);
    }
    match (o.bus_stop_correction, o.stop_effects) {
        (BusStopCorrection::PerKm, None) => {
            tracing::info!("bus-stop correction: the fit's bus_stop_s_per_km on every covered km");
            Ok(None)
        }
        (BusStopCorrection::PerKm, Some(p)) => bail!(
            "--stop-effects {} is for --bus-stop-correction per-stop",
            p.display()
        ),
        (BusStopCorrection::PerStop, None) => bail!(
            "--bus-stop-correction per-stop (the default) needs --stop-effects (stop-effects' \
             table); --bus-stop-correction per-km takes the fit's per-km effect instead"
        ),
        (BusStopCorrection::PerStop, Some(path)) => {
            let effects = read_stop_effects(path)?;
            check_stop_effects(o.ratios, &effects)?;
            tracing::info!(
                "bus-stop correction: per stop, from {} ({} edges)",
                path.display(),
                effects.len()
            );
            Ok(Some(
                effects
                    .into_iter()
                    .map(|(e, bins)| (e, bins.map(|b| b.map(|(_, p)| p))))
                    .collect(),
            ))
        }
    }
}

#[expect(clippy::too_many_lines, reason = "the two passes, in order")]
pub(crate) fn run(o: &Options<'_>) -> anyhow::Result<()> {
    let bus = read_bus_speeds(o.ratios)?;
    let class_ratios = read_class_ratios(o.ratios)?;
    let fit = read_fit(o.fit)?;
    let area = service_area(o.gtfs, o.margin_deg)?;
    tracing::info!("{} covered edges; service area {area:?}", bus.len());
    let cache = NonZeroUsize::new(64).unwrap_or(NonZeroUsize::MIN);
    let input = DirectoryGraphTileProvider::new(o.tiles.to_owned(), cache);
    let cal = calibrate(&input, o.tiles, &area, &bus)?;
    let motorway = MotorwayModel::read(o.motorway)?;
    if let Some(m) = &motorway {
        m.check_priors(&input)?;
    }
    let context = EdgeContext::read(o.context, &area, o.running_speed)?;
    let stop_paces = stop_paces_for(o)?;
    let model = Model {
        bus,
        class_ratios,
        fit,
        cal,
        factor_classes: o.factor_classes,
        edge_level: o.edge_level,
        running_speed: o.running_speed,
        priors_only: o.priors_only,
        default_classes: o.default_classes,
        motorway,
        context,
        stop_paces,
        time_preserving: o.time_preserving,
    };
    let ramps = ramp_bounds_for(&model, o.motorway, &input, &area)?;

    // Pass 2: write.
    copy_tree(o.tiles, o.out)?;
    let provider = DirectoryGraphTileProvider::new(o.out.to_owned(), cache);
    let mut counts: HashMap<&'static str, u64> = HashMap::new();
    let (mut edges, mut tiles_written) = (0u64, 0u64);
    let mut check = ProfileCheck::default();
    let mut fit_counts: HashMap<&'static str, u64> = HashMap::new();
    let mut time_counts: HashMap<&'static str, u64> = HashMap::new();
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(8));
    for id in provider.tile_ids()? {
        let path = o.out.join(id.file_path("gph")?);
        let bytes = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        let handle = OwnedGraphTileHandle::try_from(bytes)
            .map_err(|e| anyhow!("decoding {}: {e}", path.display()))?;
        let mut updates = Vec::new();
        let mut written = Vec::new();
        for_each_edge(&handle, id, &area, |i, edge_id, edge| {
            if model.keeps_default(edge) {
                *counts.entry("default_class").or_default() += 1;
                return Ok(());
            }
            let p = model.edge_profile(edge_id, edge, &input, &mut counts);
            updates.push((i, p.free, p.constrained));
            written.push(Written {
                index: i,
                edge_id,
                class: format!("{:?}", edge.classification()),
                speeds: p.buckets,
                hours: p.hours,
                fallback: p.fallback,
            });
            Ok(())
        })
        .with_context(|| format!("in {}", path.display()))?;
        if let Some(ramps) = &ramps {
            for_each_ramp(&handle, id, &area, |i, edge_id, edge| {
                let Some(bound) = ramps.get(&edge_id) else {
                    return;
                };
                let base_kph = f64::from(edge.speed());
                *counts.entry("ramp_bounded").or_default() += TimeBin::COUNT as u64;
                let p =
                    profile_from_speeds(base_kph, &bound.map(|r| base_kph * r), o.time_preserving);
                updates.push((i, p.free, p.constrained));
                written.push(Written {
                    index: i,
                    edge_id,
                    class: "MotorwayRamp".to_owned(),
                    speeds: p.buckets,
                    hours: p.hours,
                    fallback: p.fallback,
                });
            })
            .with_context(|| format!("ramps in {}", path.display()))?;
        }
        if updates.is_empty() {
            continue;
        }
        let stored = store_profiles(&mut written, o.store_tolerance, o.time_preserving, threads)?;
        for s in &stored {
            *fit_counts.entry(fit_kind(&s.profile)).or_default() += 1;
            if let Some(t) = s.time {
                *time_counts.entry(time_kind(t)).or_default() += 1;
            }
        }
        let mut builder = GraphTileBuilder::from(&handle);
        for ((i, free, constrained), Stored { profile: p, .. }) in updates.iter().zip(&stored) {
            builder = builder
                .with_predicted_speed_coefficients(*i, &p.coefficients)?
                .with_average_speeds(*i, *free, *constrained)?;
        }
        provider.overwrite_tile(builder)?;
        check
            .check_tile(&path, &written, CHECK_CEILING_KPH, threads)
            .with_context(|| format!("verifying {}", path.display()))?;
        edges += updates.len() as u64;
        tiles_written += 1;
    }
    tracing::info!(
        "set speeds on {edges} edges in {tiles_written} tiles; edge-bins by source: {counts:?}"
    );
    if let Some(c) = &model.context {
        c.report();
    }
    if o.time_preserving {
        tracing::info!(
            "time-preserving profiles, by the worst hour's decoded mean time against the hour's \
             own: {time_counts:?}"
        );
    }
    report_check(&check, &fit_counts, o)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use arrow_array::{ArrayRef, Float64Array, RecordBatch, StringArray, UInt8Array, UInt64Array};

    use valhalla_graphtile::RoadClass;

    use super::*;

    fn fixtures() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../valhalla-graphtile/fixtures/andorra-tiles")
    }

    fn andorra() -> DirectoryGraphTileProvider {
        DirectoryGraphTileProvider::new(fixtures(), NonZeroUsize::new(16).expect("nonzero"))
    }

    /// The first drivable edge (as `for_each_edge` takes them) of a class, with its ID.
    fn first_edge(provider: &DirectoryGraphTileProvider, class: RoadClass) -> (u64, DirectedEdge) {
        for id in provider.tile_ids().expect("tiles") {
            let path = fixtures().join(id.file_path("gph").expect("path"));
            let bytes = std::fs::read(path).expect("read");
            let owned = OwnedGraphTileHandle::try_from(bytes).expect("decode");
            let mut found = None;
            for_each_edge(&owned, id, &Bbox::WORLD, |_, edge_id, edge| {
                if found.is_none() && edge.classification() == class {
                    found = Some((edge_id, edge.clone()));
                }
                Ok(())
            })
            .expect("walk");
            if let Some(f) = found {
                return f;
            }
        }
        panic!("no {class:?} edge");
    }

    fn coefficients(time_factor: f64) -> Coefficients {
        Coefficients {
            time_factor,
            signal_minor_s: 10.0,
            signal_major_s: 20.0,
            stop_sign_s: 8.0,
            bus_stop_s_per_km: 5.0,
        }
    }

    fn model(
        bus: BusSpeeds,
        fit: SeparatedFit,
        priors_only: bool,
        default_classes: &[String],
    ) -> Model<'_> {
        Model {
            bus,
            class_ratios: HashMap::new(),
            fit,
            cal: Calibration::default(),
            factor_classes: &[],
            edge_level: false,
            running_speed: true,
            priors_only,
            default_classes,
            motorway: None,
            context: None,
            stop_paces: None,
            time_preserving: false,
        }
    }

    /// A table of `(edge_id, day_type, hour, passages)` rows, plus `stop_s_per_m` if given.
    fn edge_bins(rows: &[(u64, &str, u8, u64)], pace: Option<f64>) -> RecordBatch {
        let mut columns: Vec<(&str, ArrayRef)> = vec![
            (
                "edge_id",
                Arc::new(UInt64Array::from_iter_values(rows.iter().map(|r| r.0))),
            ),
            (
                "day_type",
                Arc::new(StringArray::from_iter_values(rows.iter().map(|r| r.1))),
            ),
            (
                "hour",
                Arc::new(UInt8Array::from_iter_values(rows.iter().map(|r| r.2))),
            ),
            (
                "passages",
                Arc::new(UInt64Array::from_iter_values(rows.iter().map(|r| r.3))),
            ),
        ];
        if let Some(p) = pace {
            columns.push((
                "stop_s_per_m",
                Arc::new(Float64Array::from_iter_values(rows.iter().map(|_| p))),
            ));
        }
        RecordBatch::try_from_iter(columns).expect("batch")
    }

    #[test]
    fn stop_effects_must_match_the_bus_speeds_passages() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ratios = dir.path().join("ratios");
        std::fs::create_dir(&ratios).expect("mkdir");
        let write = |path: &Path, b| crate::project_pings::write_parquet(path, &b).expect("write");
        write(
            &ratios.join("edge_ratios.parquet"),
            edge_bins(&[(1, "weekday", 8, 40), (2, "sunday", 3, 12)], None),
        );
        let effects = |rows: &[(u64, &str, u8, u64)], name: &str| {
            let p = dir.path().join(name);
            write(&p, edge_bins(rows, Some(0.002)));
            read_stop_effects(&p)
        };
        // The same edge-bins and passages (and one more the bus speeds don't have): fine.
        let same = effects(
            &[
                (1, "weekday", 8, 40),
                (2, "sunday", 3, 12),
                (3, "weekday", 9, 5),
            ],
            "same.parquet",
        )
        .expect("read");
        assert_eq!(
            same[&1][TimeBin::from_parts(DayType::Weekday, 8)
                .expect("bin")
                .index()],
            Some((40, 0.002))
        );
        assert!(check_stop_effects(&ratios, &same).is_ok());
        // Different passages, or an edge-bin missing: the run fails.
        let different = effects(
            &[(1, "weekday", 8, 41), (2, "sunday", 3, 12)],
            "different.parquet",
        )
        .expect("read");
        assert!(check_stop_effects(&ratios, &different).is_err());
        let missing = effects(&[(1, "weekday", 8, 40)], "missing.parquet").expect("read");
        assert!(check_stop_effects(&ratios, &missing).is_err());
        // A repeated edge-bin is refused when read.
        assert!(
            effects(
                &[(1, "weekday", 8, 40), (1, "weekday", 8, 40)],
                "twice.parquet"
            )
            .is_err()
        );
    }

    #[test]
    fn covered_edges_take_off_the_stop_pace_or_the_per_km_effect() {
        let provider = andorra();
        let (edge_id, edge) = first_edge(&provider, RoadClass::Secondary);
        let class = format!("{:?}", edge.classification());
        let length_m = f64::from(edge.length());
        let mut fit = SeparatedFit::default();
        // 5 s/km of bus-stop effect in the fit (see `coefficients`).
        fit.insert(&class, None, None, coefficients(1.2));
        // Buses at 20 km/h in every bin.
        let mut bus = BusSpeeds::new();
        bus.insert(edge_id, ([Some((20.0, 0.8)); TimeBin::COUNT], false));
        let bus_s = length_m * 3.6 / 20.0;
        let speeds = |stop_paces| {
            let mut m = model(bus.clone(), fit.clone(), false, &[]);
            m.stop_paces = stop_paces;
            m.edge_speeds(edge_id, &edge, &provider, &mut HashMap::new())
        };
        let at = |s: f64| length_m * 3.6 / s;
        // Per km: 5 s/km off every bin.
        let per_km = speeds(None);
        assert!(
            per_km
                .iter()
                .all(|v| (v - at(bus_s - 5.0 * length_m / 1000.0)).abs() < 1e-9),
            "{per_km:?}"
        );
        // Per stop: the edge's own stop pace, by bin; nothing where the shapes on it don't stop.
        let mut paces = [Some(0.0); TimeBin::COUNT];
        let eight = TimeBin::from_parts(DayType::Weekday, 8)
            .expect("bin")
            .index();
        paces[eight] = Some(0.01);
        let per_stop = speeds(Some(HashMap::from([(edge_id, paces)])));
        assert!((per_stop[eight] - at(bus_s - 0.01 * length_m)).abs() < 1e-9);
        let three = TimeBin::from_parts(DayType::Weekday, 3)
            .expect("bin")
            .index();
        assert!((per_stop[three] - 20.0).abs() < 1e-9, "{per_stop:?}");
        // An edge the table doesn't have takes nothing off.
        let none = speeds(Some(HashMap::new()));
        assert!(none.iter().all(|v| (v - 20.0).abs() < 1e-9), "{none:?}");
        // With running speeds, never faster than the default speed over the running floor:
        // buses at 1.2 times the default, less a large stop pace, stop at 1.25 times it.
        let base_kph = f64::from(edge.speed());
        let mut fast = BusSpeeds::new();
        fast.insert(
            edge_id,
            ([Some((1.2 * base_kph, 1.0)); TimeBin::COUNT], false),
        );
        let mut m = model(fast, fit.clone(), false, &[]);
        m.stop_paces = Some(HashMap::from([(edge_id, [Some(0.01); TimeBin::COUNT])]));
        let floored = m.edge_speeds(edge_id, &edge, &provider, &mut HashMap::new());
        assert!(
            floored.iter().all(|v| (v - base_kph / 0.8).abs() < 1e-9),
            "{floored:?}"
        );
    }

    #[test]
    fn priors_only_ignores_the_edge_s_own_buses() {
        let provider = andorra();
        let (edge_id, edge) = first_edge(&provider, RoadClass::Secondary);
        let class = format!("{:?}", edge.classification());
        let base_kph = f64::from(edge.speed());
        // The fit has weekday 02:00 and 05:00 only, and a daytime-weighted weekday row.
        let mut fit = SeparatedFit::default();
        fit.insert(&class, Some(DayType::Weekday), None, coefficients(2.0));
        fit.insert(&class, Some(DayType::Weekday), Some(2), coefficients(1.0));
        fit.insert(&class, Some(DayType::Weekday), Some(5), coefficients(1.3));
        fit.insert(&class, None, None, coefficients(1.5));
        // Buses crawl over this edge at 5 km/h in every bin.
        let mut bus = BusSpeeds::new();
        bus.insert(edge_id, ([Some((5.0, 0.5)); TimeBin::COUNT], false));
        let bin = |d, h| TimeBin::from_parts(d, h).expect("bin").index();
        let mut counts = HashMap::new();

        let priors = model(bus.clone(), fit.clone(), true, &[]);
        let speeds = priors.edge_speeds(edge_id, &edge, &provider, &mut counts);
        assert_eq!(counts.get("observed"), None, "{counts:?}");
        // Running time only (no control delays, no bus stops): the default time times the
        // class's factor, whatever the buses did.
        let at = |f: f64| base_kph / f;
        assert!((speeds[bin(DayType::Weekday, 2)] - at(1.0)).abs() < 1e-9);
        assert!((speeds[bin(DayType::Weekday, 5)] - at(1.3)).abs() < 1e-9);
        // 03:00 is interpolated between 02:00 and 05:00, not the weekday row's 2.0.
        assert!((speeds[bin(DayType::Weekday, 3)] - at(1.1)).abs() < 1e-9);
        // Sunday has no rows of its own: the overall row.
        assert!((speeds[bin(DayType::Sunday, 12)] - at(1.5)).abs() < 1e-9);

        // Without priors only, the buses' 5 km/h (less the bus-stop effect) wins.
        let mut counts = HashMap::new();
        let observed = model(bus, fit, false, &[]);
        let speeds = observed.edge_speeds(edge_id, &edge, &provider, &mut counts);
        assert!(speeds.iter().all(|&v| v < 6.0), "{speeds:?}");
        assert_eq!(counts.get("observed"), Some(&(TimeBin::COUNT as u64)));
    }

    #[test]
    fn motorway_edges_take_the_file_then_the_prior() {
        let bin = |d, h| TimeBin::from_parts(d, h).expect("bin").index();
        let mut r_norm = [1.0; TimeBin::COUNT];
        r_norm[bin(DayType::Weekday, 17)] = 0.8;
        let mut own = [None; TimeBin::COUNT];
        own[bin(DayType::Weekday, 17)] = Some((40.0, true));
        own[bin(DayType::Weekday, 3)] = Some((103.0, false));
        let m = MotorwayModel {
            edges: HashMap::from([(1, own)]),
            r_norm,
            params: Params::default(),
        };
        let mut counts = HashMap::new();
        let in_file = m.speeds(1, 96.0, &mut counts);
        assert!((in_file[bin(DayType::Weekday, 17)] - 40.0).abs() < 1e-12);
        assert!((in_file[bin(DayType::Weekday, 3)] - 103.0).abs() < 1e-12);
        // Bins the file lacks take the prior: the default speed, 96 km/h, at R_norm 1.
        let free = 96.0;
        assert!((in_file[bin(DayType::Sunday, 3)] - free).abs() < 1e-9);
        assert_eq!(counts.get("motorway_covered"), Some(&1));
        assert_eq!(counts.get("motorway_segment_prior"), Some(&1));
        // An edge not in the file: the prior everywhere, slowed at weekday 17:00 by
        // the regional ratio, 0.8.
        let other = m.speeds(2, 96.0, &mut counts);
        assert!((other[bin(DayType::Weekday, 17)] - 0.8 * free).abs() < 1e-9);
        assert!((other[bin(DayType::Weekday, 3)] - free).abs() < 1e-9);
        assert_eq!(
            counts.get("motorway_prior"),
            Some(&(2 * TimeBin::COUNT as u64 - 2))
        );
    }

    #[test]
    fn default_classes_keep_the_default_speed_with_priors_only() {
        let provider = andorra();
        let (_, service) = first_edge(&provider, RoadClass::ServiceOther);
        let (_, secondary) = first_edge(&provider, RoadClass::Secondary);
        let classes = ["ServiceOther".to_owned()];
        let priors = model(BusSpeeds::new(), SeparatedFit::default(), true, &classes);
        assert!(priors.keeps_default(&service));
        assert!(!priors.keeps_default(&secondary));
        // Only with priors only.
        let full = model(BusSpeeds::new(), SeparatedFit::default(), false, &classes);
        assert!(!full.keeps_default(&service));
    }

    /// A context fit whose factor is `factor` everywhere (no feature effect), allowed from
    /// `lo` to `hi`.
    fn flat_context(factor: f64, lo: f64, hi: f64) -> ContextFit {
        ContextFit {
            part: ScaledPart::Running,
            window_m: Some(150.0),
            features: valinor_traffic::context::FEATURE_NAMES
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            mean: [0.0; 5],
            sd: [1.0; 5],
            intercept: factor.ln(),
            beta: [0.0; 5],
            min_log_factor: lo.ln(),
            max_log_factor: hi.ln(),
            rows: 1,
            passages: 1.0,
            iterations: 1,
        }
    }

    const SOME_ROAD: RawFeatures = RawFeatures {
        poi_150: 3.0,
        signals_per_km: 2.0,
        turn_lane_share: 0.1,
        base_pace_s_per_m: 0.08,
        intersections_500: 40.0,
    };

    #[test]
    fn context_scales_uncovered_priors_only() {
        let provider = andorra();
        let (edge_id, edge) = first_edge(&provider, RoadClass::Secondary);
        let class = format!("{:?}", edge.classification());
        let base_kph = f64::from(edge.speed());
        let mut fit = SeparatedFit::default();
        fit.insert(&class, None, None, coefficients(1.2));
        let context = |factor, lo, hi, exclude: &[&str]| EdgeContext {
            features: HashMap::from([(edge_id, SOME_ROAD)]),
            fit: flat_context(factor, lo, hi),
            exclude: exclude.iter().map(|s| (*s).to_owned()).collect(),
            stats: RefCell::new(ContextStats::default()),
        };
        let speeds_with = |c: Option<EdgeContext>, bus: BusSpeeds, priors_only: bool| {
            let mut m = model(bus, fit.clone(), priors_only, &[]);
            m.context = c;
            let s = m.edge_speeds(edge_id, &edge, &provider, &mut HashMap::new());
            (s, m)
        };
        // Running speeds: the running time (1.2 times default) times 1.5.
        let (s, m) = speeds_with(Some(context(1.5, 0.5, 2.0, &[])), BusSpeeds::new(), true);
        assert!(s.iter().all(|v| (v - base_kph / 1.8).abs() < 1e-9), "{s:?}");
        let stats = m.context.as_ref().expect("context").stats.borrow();
        assert_eq!(stats.by_class[&class], [1, 0, 0, 0]);
        drop(stats);
        // Clamped to the fit's range: 3 becomes 2, counted as clamped high.
        let (s, m) = speeds_with(Some(context(3.0, 0.5, 2.0, &[])), BusSpeeds::new(), true);
        assert!(s.iter().all(|v| (v - base_kph / 2.4).abs() < 1e-9), "{s:?}");
        assert_eq!(
            m.context.as_ref().expect("context").stats.borrow().by_class[&class],
            [1, 0, 1, 0]
        );
        // An excluded class keeps the plain prior.
        let (s, _) = speeds_with(
            Some(context(1.5, 0.5, 2.0, &[&class])),
            BusSpeeds::new(),
            true,
        );
        assert!(s.iter().all(|v| (v - base_kph / 1.2).abs() < 1e-9), "{s:?}");
        // An edge without context keeps it too, and is counted.
        let mut c = context(1.5, 0.5, 2.0, &[]);
        c.features.clear();
        let (s, m) = speeds_with(Some(c), BusSpeeds::new(), true);
        assert!(s.iter().all(|v| (v - base_kph / 1.2).abs() < 1e-9), "{s:?}");
        assert_eq!(
            m.context.as_ref().expect("context").stats.borrow().by_class[&class],
            [0, 0, 0, 1]
        );
        // Without the option, the plain prior.
        let (plain, _) = speeds_with(None, BusSpeeds::new(), true);
        assert!(
            plain.iter().all(|v| (v - base_kph / 1.2).abs() < 1e-12),
            "{plain:?}"
        );
        // A covered edge (buses seen, not priors only) takes no factor, even in bins buses
        // missed: only Sunday 03:00 is observed.
        let mut bus = BusSpeeds::new();
        let mut seen = [None; TimeBin::COUNT];
        let sunday3 = TimeBin::from_parts(DayType::Sunday, 3)
            .expect("bin")
            .index();
        seen[sunday3] = Some((20.0, 0.8));
        bus.insert(edge_id, (seen, false));
        let (s, m) = speeds_with(Some(context(1.5, 0.5, 2.0, &[])), bus.clone(), false);
        let (s0, _) = speeds_with(None, bus, false);
        assert_eq!(s.map(f64::to_bits), s0.map(f64::to_bits));
        assert!(
            m.context
                .as_ref()
                .expect("context")
                .stats
                .borrow()
                .by_class
                .is_empty()
        );
    }

    #[test]
    fn time_preserving_profiles_change_only_the_buckets() {
        // A weekday 17:00 peak at half speed on a 50 km/h edge.
        let mut speeds = [50.0; TimeBin::COUNT];
        speeds[TimeBin::from_parts(DayType::Weekday, 17).unwrap().index()] = 25.0;
        let off = profile_from_speeds(50.0, &speeds, false);
        let on = profile_from_speeds(50.0, &speeds, true);
        // Off: speed interpolated between hours, as before.
        let ratios = speeds.map(|v| v / 50.0);
        assert_eq!(
            off.buckets[..],
            bucket_speeds(50.0, &storable_bucket_ratios(&ratios))[..]
        );
        // Free and constrained flow and the hours are the same either way.
        assert_eq!((off.free, off.constrained), (on.free, on.constrained));
        assert_eq!(off.hours, on.hours);
        let monday_17 = 24 + 17;
        assert!((off.hours[monday_17] - 25.0).abs() < 1e-12);
        // On: Monday's 17:00 hour takes its own time; off, it is fast.
        let hour_time = |b: &[f32; BUCKETS_PER_WEEK]| {
            b[monday_17 * 12..(monday_17 + 1) * 12]
                .iter()
                .map(|&v| 1.0 / f64::from(v))
                .sum::<f64>()
                / 12.0
        };
        assert!((hour_time(&on.buckets) * 25.0 - 1.0).abs() < 1e-5);
        assert!(hour_time(&off.buckets) * 25.0 < 0.9);
    }
}
