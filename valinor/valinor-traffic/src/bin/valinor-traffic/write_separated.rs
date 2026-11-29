//! `write-separated`: a copy of a tile set with predicted speeds from the separated model
//! (see `valinor_traffic::separated`): bus times less the bus-stop effect where buses cover an
//! edge and bin, and the class's running time plus control delays elsewhere (the fit from
//! `fit-separated`).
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
use valhalla_graphtile::graph_tile::{DirectedEdge, GraphTile, GraphTileBuilder};
use valhalla_graphtile::tile_provider::DirectoryGraphTileProvider;
use valinor_traffic::predicted::{bucket_ratios, bucket_speeds, daytime_ratio};
use valinor_traffic::separated::{
    Coefficients, EdgeFacts, NextSignal, SeparatedFit, Signal, covered_seconds, fill_with_level,
    free_flow_blend, kph, prior_seconds, without_costing_signals,
};
use valinor_traffic::time_bin::{DayType, TimeBin};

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

/// The harmonic mean speed over some bins (time-weighted over equal lengths).
fn harmonic(speeds: &[f64; TimeBin::COUNT], bins: impl Iterator<Item = TimeBin>) -> Option<f64> {
    let (mut inv, mut n) = (0.0, 0.0);
    for b in bins {
        inv += 1.0 / speeds[b.index()];
        n += 1.0;
    }
    (n > 0.0).then(|| n / inv)
}

/// What `write-separated` reads and writes.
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
                c.map(|c| prior_seconds(&facts, &c.without_controls()))
            } else {
                c.map(|c| prior_seconds(&facts, c))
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

pub(crate) fn run(o: &Options<'_>) -> anyhow::Result<()> {
    let bus = read_bus_speeds(o.ratios)?;
    let class_ratios = read_class_ratios(o.ratios)?;
    let fit = read_fit(o.fit)?;
    let area = service_area(o.gtfs, o.margin_deg)?;
    tracing::info!("{} covered edges; service area {area:?}", bus.len());
    let cache = NonZeroUsize::new(64).unwrap_or(NonZeroUsize::MIN);
    let input = DirectoryGraphTileProvider::new(o.tiles.to_owned(), cache);
    let cal = calibrate(&input, o.tiles, &area, &bus)?;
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
    };

    // Pass 2: write.
    copy_tree(o.tiles, o.out)?;
    let provider = DirectoryGraphTileProvider::new(o.out.to_owned(), cache);
    let mut counts: HashMap<&'static str, u64> = HashMap::new();
    let (mut edges, mut tiles_written) = (0u64, 0u64);
    for id in provider.tile_ids()? {
        let path = o.out.join(id.file_path("gph")?);
        let bytes = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        let handle = OwnedGraphTileHandle::try_from(bytes)
            .map_err(|e| anyhow!("decoding {}: {e}", path.display()))?;
        let mut updates = Vec::new();
        for_each_edge(&handle, id, &area, |i, edge_id, edge| {
            if model.keeps_default(edge) {
                *counts.entry("default_class").or_default() += 1;
                return Ok(());
            }
            let base_kph = f64::from(edge.speed());
            let speeds = model.edge_speeds(edge_id, edge, &input, &mut counts);
            let ratios = speeds.map(|v| v / base_kph);
            let night = harmonic(
                &speeds,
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
            updates.push((
                i,
                free,
                constrained,
                bucket_speeds(base_kph, &bucket_ratios(&ratios)),
            ));
            Ok(())
        })
        .with_context(|| format!("in {}", path.display()))?;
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
        "set speeds on {edges} edges in {tiles_written} tiles; edge-bins by source: {counts:?}"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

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
        }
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
}
