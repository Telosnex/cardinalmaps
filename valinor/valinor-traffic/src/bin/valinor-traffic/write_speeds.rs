//! `write-speeds`: a copy of a tile set with predicted speeds from congestion ratios
//! (see `valinor_traffic::predicted`).
//!
//! For each drivable edge that starts inside the agency's service area (its stops' bounding
//! box, widened by a margin), and isn't a shortcut, this sets:
//! - predicted speeds: its free-flow speed scaled by its ratio, per five-minute bucket;
//! - free flow: the edge's speed, slowed by a signal delay if a traffic signal is at its end
//!   (the edge's own flag or its end node's): `--signal-delay-s` for every class, or with
//!   `--signal-profiles`, the bus-measured night delay at signals on the edge's road class
//!   (from `travel-times`' `signals.csv`: weekday 22:00 to 05:00 bins pooled, signals of the
//!   `--signal-settings` kinds, against the outer-bin baseline), less `--costing-signal-s`
//!   that costing already charges at a signal, and never below 0. A class with fewer than
//!   `MIN_NIGHT_PASSAGES` night passages takes the all-class delay;
//! - constrained flow: free flow scaled by its mean weekday daytime ratio, which routing uses
//!   when a request has no time.
//!
//! Shortcuts are left alone: time-dependent searches (any request with a time, within the
//! time-dependent distance limit) don't take them, and those are what the comparison runs.
//! A request with no time may still cross shortcuts at their old speeds.

use std::collections::HashMap;
use std::fs::File;
use std::num::NonZeroUsize;
use std::path::Path;

use anyhow::{Context, anyhow, bail};
use arrow_array::cast::AsArray;
use arrow_array::types::{Float64Type, UInt8Type, UInt64Type};
use parquet::arrow::ProjectionMask;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use serde::Deserialize;
use valhalla_graphtile::Access;
use valhalla_graphtile::graph_tile::handles::OwnedGraphTileHandle;
use valhalla_graphtile::graph_tile::{GraphTile, GraphTileBuilder, NodeInfo};
use valhalla_graphtile::tile_provider::{DirectoryGraphTileProvider, GraphTileProvider};
use valinor_traffic::predicted::{
    RatioTable, Source, bucket_ratios, bucket_speeds, daytime_ratio, free_flow_kph,
};
use valinor_traffic::time_bin::{DayType, TimeBin};
use valinor_traffic::travel_times::{Profile, signal_delay_s};

/// A longitude and latitude box.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Bbox {
    min: (f64, f64),
    max: (f64, f64),
}

impl Bbox {
    /// The whole world.
    #[cfg(test)]
    pub(crate) const WORLD: Self = Self {
        min: (-180.0, -90.0),
        max: (180.0, 90.0),
    };

    pub(crate) fn contains(&self, p: (f64, f64)) -> bool {
        (self.min.0..=self.max.0).contains(&p.0) && (self.min.1..=self.max.1).contains(&p.1)
    }
}

#[derive(Deserialize)]
struct StopRow {
    stop_lat: Option<f64>,
    stop_lon: Option<f64>,
}

/// The bounding box of a feed's stops, widened by `margin_deg` degrees.
pub(crate) fn service_area(gtfs: &Path, margin_deg: f64) -> anyhow::Result<Bbox> {
    let path = gtfs.join("stops.txt");
    let mut bbox: Option<Bbox> = None;
    for row in csv::Reader::from_path(&path)
        .with_context(|| format!("reading {}", path.display()))?
        .deserialize()
    {
        let row: StopRow = row?;
        let (Some(lat), Some(lon)) = (row.stop_lat, row.stop_lon) else {
            continue;
        };
        bbox = Some(match bbox {
            None => Bbox {
                min: (lon, lat),
                max: (lon, lat),
            },
            Some(b) => Bbox {
                min: (b.min.0.min(lon), b.min.1.min(lat)),
                max: (b.max.0.max(lon), b.max.1.max(lat)),
            },
        });
    }
    let b = bbox.ok_or_else(|| anyhow!("no stops with positions in {}", path.display()))?;
    Ok(Bbox {
        min: (b.min.0 - margin_deg, b.min.1 - margin_deg),
        max: (b.max.0 + margin_deg, b.max.1 + margin_deg),
    })
}

#[derive(Deserialize)]
struct PriorRow {
    road_class: String,
    day_type: String,
    hour: u8,
    ratio: f64,
}

fn read_ratios(ratios: &Path) -> anyhow::Result<RatioTable> {
    let mut table = RatioTable::default();
    let path = ratios.join("class_priors.csv");
    for row in csv::Reader::from_path(&path)
        .with_context(|| format!("reading {}", path.display()))?
        .deserialize()
    {
        let row: PriorRow = row?;
        let bin = bin_of(&row.day_type, row.hour)?;
        table
            .priors
            .entry(row.road_class)
            .or_insert([None; TimeBin::COUNT])[bin.index()] = Some(row.ratio);
    }
    let path = ratios.join("edge_ratios.parquet");
    let file = File::open(&path).with_context(|| format!("opening {}", path.display()))?;
    let builder = ParquetRecordBatchReaderBuilder::try_new(file)?;
    let mask = ProjectionMask::columns(
        builder.parquet_schema(),
        ["edge_id", "day_type", "hour", "ratio"],
    );
    for batch in builder.with_projection(mask).build()? {
        let batch = batch?;
        let col = |name: &str| {
            batch
                .column_by_name(name)
                .cloned()
                .ok_or_else(|| anyhow!("no column {name}"))
        };
        let (edge, day, hour, ratio) = (
            col("edge_id")?,
            col("day_type")?,
            col("hour")?,
            col("ratio")?,
        );
        let edge = edge.as_primitive::<UInt64Type>();
        let day = day.as_string::<i32>();
        let hour = hour.as_primitive::<UInt8Type>();
        let ratio = ratio.as_primitive::<Float64Type>();
        for i in 0..batch.num_rows() {
            let bin = bin_of(day.value(i), hour.value(i))?;
            table
                .observed
                .entry(edge.value(i))
                .or_insert([None; TimeBin::COUNT])[bin.index()] = Some(ratio.value(i));
        }
    }
    Ok(table)
}

pub(crate) fn bin_of(day: &str, hour: u8) -> anyhow::Result<TimeBin> {
    let d = DayType::parse(day).ok_or_else(|| anyhow!("unknown day type {day}"))?;
    TimeBin::from_parts(d, hour).ok_or_else(|| anyhow!("hour {hour} out of range"))
}

/// Copies a directory tree, refusing to write into one that already exists.
pub(crate) fn copy_tree(from: &Path, to: &Path) -> anyhow::Result<()> {
    if to.exists() {
        bail!("{} already exists; pick a new directory", to.display());
    }
    for entry in walkdir::WalkDir::new(from) {
        let entry = entry?;
        let rel = entry.path().strip_prefix(from)?;
        let dest = to.join(rel);
        if entry.file_type().is_dir() {
            std::fs::create_dir_all(&dest)?;
        } else if entry.file_type().is_file() {
            std::fs::copy(entry.path(), &dest)
                .with_context(|| format!("copying {}", entry.path().display()))?;
        }
    }
    Ok(())
}

/// The free-flow delay to add at a signal, by the approaching edge's road class.
#[derive(Clone, Debug)]
pub(crate) enum SignalDelay {
    /// The same for every class.
    Fixed(f64),
    /// By class, with a fallback for classes the calibration doesn't have.
    ByClass {
        by_class: HashMap<String, f64>,
        fallback: f64,
    },
}

impl SignalDelay {
    fn for_class(&self, class: &str) -> f64 {
        match self {
            Self::Fixed(d) => *d,
            Self::ByClass { by_class, fallback } => {
                by_class.get(class).copied().unwrap_or(*fallback)
            }
        }
    }
}

/// A class needs this many weekday night signal passages for a delay of its own.
const MIN_NIGHT_PASSAGES: u32 = 2000;

/// Per road class, the weekday night (22:00 to 05:00) signal delay from `signals.csv`, pooling
/// the night bins' profiles of signals of the given settings (all if empty), against the
/// outer-bin baseline; less what costing already charges, and at least 0. Classes with too
/// few passages take the all-class delay.
pub(crate) fn night_signal_delays(
    path: &Path,
    settings: &[String],
    costing_s: f64,
) -> anyhow::Result<SignalDelay> {
    let mut reader =
        csv::Reader::from_path(path).with_context(|| format!("reading {}", path.display()))?;
    let headers = reader.headers()?.clone();
    let col = |name: &str| {
        headers
            .iter()
            .position(|h| h == name)
            .ok_or_else(|| anyhow!("{} has no column {name}", path.display()))
    };
    let (setting, class, day, hour, passages) = (
        col("setting")?,
        col("road_class")?,
        col("day_type")?,
        col("hour")?,
        col("passages")?,
    );
    let first_bin = col("s_0")?;
    let mut pooled: HashMap<String, Profile> = HashMap::new();
    for record in reader.records() {
        let record = record?;
        let field = |i: usize| record.get(i).unwrap_or_default();
        let h: u8 = field(hour).parse()?;
        if field(day) != "weekday" || (5..22).contains(&h) {
            continue;
        }
        if !settings.is_empty() && !settings.iter().any(|s| s == field(setting)) {
            continue;
        }
        let mut profile = Profile {
            passages: field(passages).parse()?,
            ..Profile::default()
        };
        for (b, s) in profile.unflagged_s.iter_mut().enumerate() {
            *s = field(first_bin + b).parse()?;
        }
        pooled
            .entry(field(class).to_owned())
            .or_default()
            .add(&profile);
        pooled.entry("all".to_owned()).or_default().add(&profile);
    }
    let delay = |p: &Profile| signal_delay_s(p).map(|d| (d - costing_s).max(0.0));
    let fallback = pooled
        .get("all")
        .and_then(delay)
        .ok_or_else(|| anyhow!("{} has no weekday night signal passages", path.display()))?;
    let by_class = pooled
        .iter()
        .filter(|(class, p)| *class != "all" && p.passages >= MIN_NIGHT_PASSAGES)
        .filter_map(|(class, p)| delay(p).map(|d| (class.clone(), d)))
        .collect();
    Ok(SignalDelay::ByClass { by_class, fallback })
}

pub(crate) fn run(
    tiles: &Path,
    ratios: &Path,
    gtfs: &Path,
    margin_deg: f64,
    signal_delay: &SignalDelay,
    out: &Path,
) -> anyhow::Result<()> {
    let table = read_ratios(ratios)?;
    tracing::info!("signal delays: {signal_delay:?}");
    let area = service_area(gtfs, margin_deg)?;
    tracing::info!(
        "{} observed edges, {} class priors; service area {:?}",
        table.observed.len(),
        table.priors.len(),
        area
    );
    copy_tree(tiles, out)?;
    let cache = NonZeroUsize::new(64).unwrap_or(NonZeroUsize::MIN);
    let provider = DirectoryGraphTileProvider::new(out.to_owned(), cache);
    // End nodes are looked up in the untouched input, which this never rewrites.
    let input = DirectoryGraphTileProvider::new(tiles.to_owned(), cache);
    let mut signalled = 0u64;
    let mut counts: HashMap<&'static str, u64> = HashMap::new();
    let (mut edges, mut tiles_written) = (0u64, 0u64);
    for id in provider.tile_ids()? {
        let path = out.join(id.file_path("gph")?);
        let bytes = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        let handle = OwnedGraphTileHandle::try_from(bytes)
            .map_err(|e| anyhow!("decoding {}: {e}", path.display()))?;
        let sw = handle.header().sw_corner();
        // The edges to set, with their speeds, gathered before the builder borrows the tile.
        let mut updates = Vec::new();
        for node in handle.nodes() {
            let c = node.coordinate_f64(sw);
            if !area.contains((c.x, c.y)) {
                continue;
            }
            let first = node.edge_index() as usize;
            for i in first..first + usize::from(node.edge_count()) {
                let Some(edge) = handle.directed_edges().get(i) else {
                    bail!("{}: node edge index {i} out of range", path.display());
                };
                if edge.is_shortcut()
                    || !edge.is_road()
                    || !edge.forward_access().contains(Access::Auto)
                    || edge.speed() == 0
                {
                    continue;
                }
                let edge_id = id.with_feature_index(i as u64)?.value();
                let class = format!("{:?}", edge.classification());
                let (by_bin, sources) = table.ratios(edge_id, &class);
                for s in sources {
                    *counts
                        .entry(match s {
                            Source::Observed => "observed",
                            Source::ClassPrior => "class_prior",
                            Source::None => "none",
                        })
                        .or_default() += 1;
                }
                let end = edge.end_node_id();
                let signal = edge.has_traffic_signal()
                    || input
                        .get_handle_for_tile_containing(end)
                        .ok()
                        .and_then(|t| t.get_node(end).ok().map(NodeInfo::is_traffic_signal))
                        .unwrap_or(false);
                let delay = if signal {
                    signal_delay.for_class(&class)
                } else {
                    0.0
                };
                signalled += u64::from(signal);
                let free = free_flow_kph(f64::from(edge.speed()), f64::from(edge.length()), delay);
                let speeds = bucket_speeds(free, &bucket_ratios(&by_bin));
                #[expect(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "km/h clamped to a u8"
                )]
                let (free_u8, constrained) = (
                    free.round().clamp(1.0, 255.0) as u8,
                    (free * daytime_ratio(&by_bin)).round().clamp(1.0, 255.0) as u8,
                );
                updates.push((i, free_u8, constrained, speeds));
            }
        }
        if updates.is_empty() {
            continue;
        }
        let mut builder = GraphTileBuilder::from(&handle);
        for (i, free, constrained, speeds) in &updates {
            builder = builder
                .with_predicted_speeds(*i, speeds)?
                .with_average_speeds(*i, *free, *constrained)?;
        }
        provider.overwrite_tile(builder)?;
        edges += updates.len() as u64;
        tiles_written += 1;
    }
    tracing::info!(
        "set speeds on {edges} edges in {tiles_written} tiles ({signalled} approaching a signal); \
         edge-bins by source: {counts:?}"
    );
    Ok(())
}
