//! `motorway-speeds`: car speeds on mainline motorway edges from the road-keyed passages
//! (`passages --units road`), by the congestion-ratio model in `valinor_traffic::motorway`.
//!
//! Reads the passage table's `segments.parquet`, `segment_links.parquet`, `link_edges.parquet`,
//! `link_shape_stops.parquet` and `passages/<day>.parquet`, and the tiles (for which edges are
//! mainline motorway and their default speeds). Writes:
//!
//! - `motorway_segments.parquet`: per segment with any mainline motorway, its mainline share
//!   by length, whether it is too short (`motorway::MIN_SEGMENT_M`) and whether it is eligible,
//!   its default speed (length-weighted harmonic mean over
//!   its edges) and kept passages;
//! - `motorway_cells.parquet`: per eligible segment, day type and hour with passages, the cell
//!   (`n`, `vb_kph`, `bff_kph`, `r`, `phi`), whether it has enough passages, and the car speed
//!   both ways (`ratio_kph`, `hybrid_kph`) and as chosen (`kph`), for the segment's car free
//!   flow `f_kph` (its default speed);
//! - `motorway_edges.parquet`: per mainline edge of an eligible segment, its speed for every
//!   day type and hour, `covered` from its segments' usable cells (each with the edge's own
//!   car free flow) or `prior` where none is usable;
//! - `regional_r_norm.csv`: the regional ratio by day type and hour, for the prior.
//!
//! `write-separated --motorway-speeds` reads the last two.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, anyhow, bail};
use arrow_array::builder::{
    BooleanBuilder, Float64Builder, StringBuilder, UInt8Builder, UInt32Builder, UInt64Builder,
};
use arrow_array::cast::AsArray;
use arrow_array::types::{Float64Type, Int32Type, Int64Type, UInt32Type, UInt64Type};
use arrow_array::{ArrayRef, RecordBatch};
use jiff::Timestamp;
use jiff::civil::{Date, Weekday};
use jiff::tz::TimeZone;
use parquet::arrow::ProjectionMask;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use valhalla_graphtile::GraphId;
use valhalla_graphtile::graph_tile::GraphTile;
use valhalla_graphtile::tile_provider::{DirectoryGraphTileProvider, GraphTileProvider};
use valinor_traffic::motorway::{
    Cell, FreeFlowSource, MIN_CELL_PASSAGES, MIN_MAINLINE_SHARE, MIN_SEGMENT_M, Obs,
    PRIOR_CONGESTION_GAIN, Params, RegionalRatio, bus_speed, car_free_flow_mps, cells, combine,
    estimate, is_mainline, pattern_free_flows, prior_mps,
};
use valinor_traffic::time_bin::{DayType, TimeBin};

use crate::project_pings::write_parquet;

/// `motorway-speeds`' arguments.
#[derive(clap::Args)]
pub(crate) struct Args {
    /// `passages --units road`'s output directory.
    #[arg(long)]
    passages: PathBuf,
    /// The tile directory the passages were matched on (read only).
    #[arg(long)]
    tiles: PathBuf,
    /// The agency's time zone, for passages' local hour and day.
    #[arg(long)]
    time_zone: String,
    /// A local date (YYYY-MM-DD) that is no ordinary day: its passages count toward bus free
    /// flow but go in no day type's cells (repeatable).
    #[arg(long = "holiday")]
    holidays: Vec<String>,
    /// How much the prior scales the regional slowdown.
    #[arg(long, default_value_t = PRIOR_CONGESTION_GAIN)]
    prior_congestion_gain: f64,
    /// Use the ratio form `F · r` in congested cells too, not the hybrid.
    #[arg(long)]
    no_hybrid: bool,
    /// Leave out patterns on segments with no night passages, as before the daytime free-flow
    /// fallback (`motorway::pattern_free_flows`), instead of giving them a daytime free flow.
    #[arg(long)]
    no_daytime_free_flow: bool,
    /// Passages a cell needs to count.
    #[arg(long, default_value_t = MIN_CELL_PASSAGES)]
    min_cell_passages: usize,
    /// The shortest segment that counts, in meters: edges only on shorter segments take the
    /// prior (0 for no minimum).
    #[arg(long, default_value_t = MIN_SEGMENT_M)]
    min_segment_m: f64,
    /// Days read at once (default: the cores, at most 8).
    #[arg(long)]
    threads: Option<NonZeroUsize>,
    /// Where to write the outputs (created if missing; files in it are replaced).
    #[arg(long)]
    out: PathBuf,
}

/// The day files in a directory, in name order.
fn day_files(dir: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let mut days: Vec<PathBuf> = std::fs::read_dir(dir)
        .with_context(|| format!("listing {}", dir.display()))?
        .map(|e| e.map(|e| e.path()))
        .collect::<Result<_, _>>()?;
    days.retain(|p| p.extension().is_some_and(|e| e == "parquet"));
    days.sort();
    Ok(days)
}

/// Reads some columns of a Parquet file.
fn read_columns(path: &Path, columns: &[&str]) -> anyhow::Result<Vec<RecordBatch>> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let builder = ParquetRecordBatchReaderBuilder::try_new(file)?;
    let mask = ProjectionMask::columns(builder.parquet_schema(), columns.iter().copied());
    builder
        .with_projection(mask)
        .build()?
        .map(|b| b.map_err(anyhow::Error::from))
        .collect()
}

fn column<'a>(batch: &'a RecordBatch, name: &str) -> anyhow::Result<&'a ArrayRef> {
    batch
        .column_by_name(name)
        .ok_or_else(|| anyhow!("no column {name}"))
}

/// What the tiles say about an edge.
#[derive(Clone, Copy, Debug)]
struct TileEdge {
    mainline: bool,
    /// The default speed, km/h (0 if the tiles give none).
    default_kph: f64,
}

/// A road segment of the passage table.
#[derive(Clone, Debug, Default)]
struct Segment {
    length_m: f64,
    links: Vec<u32>,
    /// Its edges in order, with their lengths along the shapes.
    edges: Vec<(u64, f64)>,
}

impl Segment {
    fn first_edge_id(&self) -> u64 {
        self.edges.first().map_or(0, |e| e.0)
    }
}

/// Reads the segments with their links and edges.
fn read_segments(dir: &Path) -> anyhow::Result<BTreeMap<u32, Segment>> {
    let mut segments: BTreeMap<u32, Segment> = BTreeMap::new();
    for b in read_columns(&dir.join("segments.parquet"), &["segment_id", "length_m"])? {
        let id = column(&b, "segment_id")?.as_primitive::<UInt32Type>();
        let len = column(&b, "length_m")?.as_primitive::<Float64Type>();
        for i in 0..b.num_rows() {
            segments.entry(id.value(i)).or_default().length_m = len.value(i);
        }
    }
    let mut link_edges: HashMap<u32, Vec<(u32, u64, f64)>> = HashMap::new();
    for b in read_columns(
        &dir.join("link_edges.parquet"),
        &["link_id", "position", "edge_id", "length_m"],
    )? {
        let link = column(&b, "link_id")?.as_primitive::<UInt32Type>();
        let pos = column(&b, "position")?.as_primitive::<UInt32Type>();
        let edge = column(&b, "edge_id")?.as_primitive::<UInt64Type>();
        let len = column(&b, "length_m")?.as_primitive::<Float64Type>();
        for i in 0..b.num_rows() {
            link_edges.entry(link.value(i)).or_default().push((
                pos.value(i),
                edge.value(i),
                len.value(i),
            ));
        }
    }
    for e in link_edges.values_mut() {
        e.sort_unstable_by_key(|x| x.0);
    }
    let mut seg_links: HashMap<u32, Vec<(u32, u32)>> = HashMap::new();
    for b in read_columns(
        &dir.join("segment_links.parquet"),
        &["segment_id", "position", "link_id"],
    )? {
        let seg = column(&b, "segment_id")?.as_primitive::<UInt32Type>();
        let pos = column(&b, "position")?.as_primitive::<UInt32Type>();
        let link = column(&b, "link_id")?.as_primitive::<UInt32Type>();
        for i in 0..b.num_rows() {
            seg_links
                .entry(seg.value(i))
                .or_default()
                .push((pos.value(i), link.value(i)));
        }
    }
    for (id, mut links) in seg_links {
        links.sort_unstable();
        let seg = segments
            .get_mut(&id)
            .ok_or_else(|| anyhow!("segment {id} in segment_links but not segments"))?;
        for (_, l) in links {
            seg.links.push(l);
            let edges = link_edges
                .get(&l)
                .ok_or_else(|| anyhow!("link {l} has no edges"))?;
            seg.edges.extend(edges.iter().map(|&(_, e, len)| (e, len)));
        }
    }
    Ok(segments)
}

/// Every shape in `link_shape_stops.parquet` (every shape on any link), numbered, and the
/// links each shape has a scheduled stop on.
type ShapeStops = (HashMap<String, u32>, HashSet<(u32, u32)>);

fn read_shape_stops(dir: &Path) -> anyhow::Result<ShapeStops> {
    const STOPS: [&str; 5] = [
        "stops_mid_block",
        "stops_far_side",
        "stops_near_side",
        "stops_both",
        "stops_other",
    ];
    let mut cols = vec!["link_id", "shape_id"];
    cols.extend(STOPS);
    let mut shapes: HashMap<String, u32> = HashMap::new();
    let mut stopped = HashSet::new();
    for b in read_columns(&dir.join("link_shape_stops.parquet"), &cols)? {
        let link = column(&b, "link_id")?.as_primitive::<UInt32Type>();
        let shape = column(&b, "shape_id")?.as_string::<i32>();
        let stops = STOPS
            .iter()
            .map(|c| column(&b, c).map(AsArray::as_primitive::<UInt32Type>))
            .collect::<anyhow::Result<Vec<_>>>()?;
        for i in 0..b.num_rows() {
            let next = u32::try_from(shapes.len())?;
            let s = *shapes.entry(shape.value(i).to_owned()).or_insert(next);
            if stops.iter().any(|c| c.value(i) > 0) {
                stopped.insert((link.value(i), s));
            }
        }
    }
    Ok((shapes, stopped))
}

/// Why passages on eligible segments were kept or left out.
#[derive(Clone, Copy, Debug, Default)]
struct PassageCounts {
    on_eligible: u64,
    stop_on_segment: u64,
    implausible_speed: u64,
    unknown_shape: u64,
    kept: u64,
    holiday: u64,
}

impl PassageCounts {
    fn add(&mut self, o: &Self) {
        self.on_eligible += o.on_eligible;
        self.stop_on_segment += o.stop_on_segment;
        self.implausible_speed += o.implausible_speed;
        self.unknown_shape += o.unknown_shape;
        self.kept += o.kept;
        self.holiday += o.holiday;
    }
}

/// What reading a day's passages needs.
struct DayReader<'a> {
    /// Eligible segments' lengths.
    eligible: &'a HashMap<u32, f64>,
    shapes: &'a HashMap<String, u32>,
    /// (segment, shape) pairs whose shape stops on the segment.
    stopped: &'a HashSet<(u32, u32)>,
    tz: &'a TimeZone,
    holidays: &'a HashSet<Date>,
}

impl DayReader<'_> {
    fn read(&self, path: &Path) -> anyhow::Result<(Vec<(u32, Obs)>, PassageCounts)> {
        let mut out = Vec::new();
        let mut counts = PassageCounts::default();
        for b in read_columns(path, &["segment_id", "shape_id", "enter_ts", "crossing_s"])? {
            let seg = column(&b, "segment_id")?.as_primitive::<UInt32Type>();
            let shape = column(&b, "shape_id")?.as_string::<i32>();
            let enter = column(&b, "enter_ts")?.as_primitive::<Int64Type>();
            let crossing = column(&b, "crossing_s")?.as_primitive::<Int32Type>();
            for i in 0..b.num_rows() {
                let s = seg.value(i);
                let Some(&length_m) = self.eligible.get(&s) else {
                    continue;
                };
                counts.on_eligible += 1;
                let Some(&shape) = self.shapes.get(shape.value(i)) else {
                    counts.unknown_shape += 1;
                    continue;
                };
                if self.stopped.contains(&(s, shape)) {
                    counts.stop_on_segment += 1;
                    continue;
                }
                let crossing_s = crossing.value(i);
                let Some(v_mps) = bus_speed(length_m, f64::from(crossing_s)) else {
                    counts.implausible_speed += 1;
                    continue;
                };
                // The midpoint, as `passages` takes it for `local_hour`.
                let mid = enter.value(i) + i64::from(crossing_s / 2);
                let local = Timestamp::from_second(mid)?.to_zoned(self.tz.clone());
                let hour = u8::try_from(local.hour())?;
                let bin = if self.holidays.contains(&local.date()) {
                    counts.holiday += 1;
                    None
                } else {
                    let day = match local.weekday() {
                        Weekday::Saturday => DayType::Saturday,
                        Weekday::Sunday => DayType::Sunday,
                        _ => DayType::Weekday,
                    };
                    TimeBin::from_parts(day, hour)
                };
                counts.kept += 1;
                out.push((
                    s,
                    Obs {
                        pattern: shape,
                        v_mps,
                        hour,
                        bin,
                    },
                ));
            }
        }
        Ok((out, counts))
    }
}

/// Reads every day's kept passages on eligible segments, grouped by segment.
fn read_passages(
    days: &[PathBuf],
    reader: &DayReader<'_>,
    threads: usize,
) -> anyhow::Result<(HashMap<u32, Vec<Obs>>, PassageCounts)> {
    let next = AtomicUsize::new(0);
    let results = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| -> anyhow::Result<(Vec<(u32, Obs)>, PassageCounts)> {
                    let mut all = Vec::new();
                    let mut counts = PassageCounts::default();
                    while let Some(path) = days.get(next.fetch_add(1, Ordering::Relaxed)) {
                        let (o, c) = reader
                            .read(path)
                            .with_context(|| format!("reading {}", path.display()))?;
                        all.extend(o);
                        counts.add(&c);
                    }
                    Ok((all, counts))
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|w| {
                w.join()
                    .map_err(|_| anyhow!("a day's worker panicked"))
                    .and_then(|r| r)
            })
            .collect::<anyhow::Result<Vec<_>>>()
    })?;
    let mut by_segment: HashMap<u32, Vec<Obs>> = HashMap::new();
    let mut counts = PassageCounts::default();
    for (obs, c) in results {
        counts.add(&c);
        for (s, o) in obs {
            by_segment.entry(s).or_default().push(o);
        }
    }
    // Days come in whatever order the workers took them; put each segment's passages in a
    // fixed order so medians and sums don't depend on it.
    for v in by_segment.values_mut() {
        v.sort_unstable_by(|a, b| {
            (a.pattern, a.bin, a.hour)
                .cmp(&(b.pattern, b.bin, b.hour))
                .then(a.v_mps.total_cmp(&b.v_mps))
        });
    }
    Ok((by_segment, counts))
}

/// Looks up every edge of the segments in the tiles.
fn tile_edges(tiles: &Path, segments: &BTreeMap<u32, Segment>) -> HashMap<u64, TileEdge> {
    let cache = NonZeroUsize::new(64).unwrap_or(NonZeroUsize::MIN);
    let input = DirectoryGraphTileProvider::new(tiles.to_owned(), cache);
    let mut out = HashMap::new();
    let mut missing = 0u64;
    for seg in segments.values() {
        for &(e, _) in &seg.edges {
            if out.contains_key(&e) {
                continue;
            }
            let found = GraphId::try_from_id(e).ok().and_then(|id| {
                let tile = input.get_handle_for_tile_containing(id).ok()?;
                let edge = tile.get_directed_edge(id).ok()?;
                Some(TileEdge {
                    mainline: is_mainline(edge),
                    default_kph: f64::from(edge.speed()),
                })
            });
            if found.is_none() {
                missing += 1;
            }
            out.insert(
                e,
                found.unwrap_or(TileEdge {
                    mainline: false,
                    default_kph: 0.0,
                }),
            );
        }
    }
    if missing > 0 {
        tracing::warn!("{missing} segment edges not in the tiles (taken as not mainline)");
    }
    out
}

/// A segment's mainline share by length, and its default speed (length-weighted harmonic
/// mean over edges with one), km/h.
fn segment_facts(seg: &Segment, edges: &HashMap<u64, TileEdge>) -> (f64, Option<f64>) {
    let (mut total, mut mainline, mut timed, mut hours) = (0.0, 0.0, 0.0, 0.0);
    for &(e, len) in &seg.edges {
        total += len;
        let Some(t) = edges.get(&e) else { continue };
        if t.mainline {
            mainline += len;
        }
        if t.default_kph > 0.0 {
            timed += len;
            hours += len / t.default_kph;
        }
    }
    let share = if total > 0.0 { mainline / total } else { 0.0 };
    (share, (hours > 0.0).then(|| timed / hours))
}

/// One segment's results.
struct SegmentResult {
    id: u32,
    cells: Vec<Cell>,
    /// The segment's car free flow, m/s.
    f_mps: Option<f64>,
}

#[expect(clippy::too_many_lines, reason = "one pass: read, estimate, write")]
pub(crate) fn run(a: &Args) -> anyhow::Result<()> {
    let params = Params {
        prior_congestion_gain: a.prior_congestion_gain,
        hybrid: !a.no_hybrid,
        min_cell_passages: a.min_cell_passages,
        daytime_free_flow: !a.no_daytime_free_flow,
    };
    tracing::info!("{params:?}");
    let tz = TimeZone::get(&a.time_zone).with_context(|| format!("time zone {}", a.time_zone))?;
    let holidays = a
        .holidays
        .iter()
        .map(|d| d.parse::<Date>().with_context(|| format!("holiday {d}")))
        .collect::<anyhow::Result<HashSet<_>>>()?;
    std::fs::create_dir_all(&a.out)?;

    let segments = read_segments(&a.passages)?;
    let edges = tile_edges(&a.tiles, &segments);
    let mut facts: BTreeMap<u32, (f64, Option<f64>)> = BTreeMap::new();
    for (&id, seg) in &segments {
        let f = segment_facts(seg, &edges);
        if f.0 > 0.0 {
            facts.insert(id, f);
        }
    }
    let mainline: Vec<u32> = facts
        .iter()
        .filter(|(_, f)| f.0 >= MIN_MAINLINE_SHARE)
        .map(|(&id, _)| id)
        .collect();
    let eligible: HashMap<u32, f64> = mainline
        .iter()
        .map(|&id| (id, segments[&id].length_m))
        .filter(|&(_, len)| len >= a.min_segment_m)
        .collect();
    tracing::info!(
        "{} segments with mainline motorway, {} at least {:.0}% mainline, {} of them shorter \
         than {} m; {} eligible",
        facts.len(),
        mainline.len(),
        MIN_MAINLINE_SHARE * 100.0,
        mainline.len() - eligible.len(),
        a.min_segment_m,
        eligible.len()
    );

    let (shapes, link_stops) = read_shape_stops(&a.passages)?;
    let mut link_segments: HashMap<u32, Vec<u32>> = HashMap::new();
    for &id in eligible.keys() {
        for &l in &segments[&id].links {
            link_segments.entry(l).or_default().push(id);
        }
    }
    let stopped: HashSet<(u32, u32)> = link_stops
        .iter()
        .flat_map(|&(l, s)| {
            link_segments
                .get(&l)
                .into_iter()
                .flatten()
                .map(move |&id| (id, s))
        })
        .collect();
    let days = day_files(&a.passages.join("passages"))?;
    let threads = a
        .threads
        .map_or_else(
            || std::thread::available_parallelism().map_or(1, |n| n.get().min(8)),
            NonZeroUsize::get,
        )
        .min(days.len().max(1));
    let reader = DayReader {
        eligible: &eligible,
        shapes: &shapes,
        stopped: &stopped,
        tz: &tz,
        holidays: &holidays,
    };
    let (by_segment, counts) = read_passages(&days, &reader, threads)?;
    tracing::info!(
        "{} days; passages on eligible segments: {counts:?}",
        days.len()
    );

    // Per segment: free flows, cells.
    let mut results = Vec::new();
    let mut sources: HashMap<&'static str, (u64, u64)> = HashMap::new();
    for (&id, (_, default_kph)) in &facts {
        if !eligible.contains_key(&id) {
            continue;
        }
        let obs = by_segment.get(&id).map_or(&[][..], Vec::as_slice);
        let ff = pattern_free_flows(obs, *default_kph, &params);
        let mut per_pattern: HashMap<u32, u64> = HashMap::new();
        for o in obs {
            *per_pattern.entry(o.pattern).or_default() += 1;
        }
        for (p, n) in per_pattern {
            let key = match ff.get(&p).map(|f| f.1) {
                Some(FreeFlowSource::Own) => "own",
                Some(FreeFlowSource::Segment) => "segment",
                Some(FreeFlowSource::Daytime) => "daytime",
                None => "none",
            };
            let e = sources.entry(key).or_default();
            e.0 += 1;
            e.1 += n;
        }
        results.push(SegmentResult {
            id,
            cells: cells(obs, &ff),
            f_mps: default_kph.map(car_free_flow_mps),
        });
    }
    tracing::info!("patterns (and their passages) by free-flow source: {sources:?}");
    let regional = RegionalRatio::from_cells(
        results
            .iter()
            .flat_map(|r| r.cells.iter().filter(|c| c.usable(&params))),
    );

    // Per mainline edge and bin: (passages, m/s) from each segment's usable cell.
    let mut per_edge: BTreeMap<u64, Vec<(usize, usize, f64)>> = BTreeMap::new();
    for r in &results {
        for &(e, _) in &segments[&r.id].edges {
            let Some(t) = edges.get(&e).filter(|t| t.mainline && t.default_kph > 0.0) else {
                continue;
            };
            let f = car_free_flow_mps(t.default_kph);
            let list = per_edge.entry(e).or_default();
            for c in r.cells.iter().filter(|c| c.usable(&params)) {
                list.push((c.bin.index(), c.n, estimate(c, f).chosen(&params)));
            }
        }
    }
    let edge_rows: Vec<(u64, TimeBin, f64, bool)> = per_edge
        .iter()
        .flat_map(|(&e, list)| {
            let default_kph = edges[&e].default_kph;
            let regional = &regional;
            TimeBin::all().map(move |bin| {
                let here: Vec<(usize, f64)> = list
                    .iter()
                    .filter(|x| x.0 == bin.index())
                    .map(|x| (x.1, x.2))
                    .collect();
                match combine(&here) {
                    Some(v) => (e, bin, v * 3.6, true),
                    None => (
                        e,
                        bin,
                        prior_mps(default_kph, regional.r_norm[bin.index()], &params) * 3.6,
                        false,
                    ),
                }
            })
        })
        .collect();
    let covered = edge_rows.iter().filter(|r| r.3).count();
    tracing::info!(
        "{} mainline edges on eligible segments; edge-bins covered {covered}, prior {}",
        per_edge.len(),
        edge_rows.len() - covered
    );

    write_parquet(
        &a.out.join("motorway_segments.parquet"),
        &segments_batch(&segments, &facts, &eligible, &by_segment, a.min_segment_m)?,
    )?;
    write_parquet(
        &a.out.join("motorway_cells.parquet"),
        &cells_batch(&segments, &results, &params)?,
    )?;
    write_parquet(
        &a.out.join("motorway_edges.parquet"),
        &edges_batch(&edge_rows)?,
    )?;
    write_r_norm(&a.out.join("regional_r_norm.csv"), &regional)?;
    tracing::info!("wrote {}", a.out.display());
    Ok(())
}

fn segments_batch(
    segments: &BTreeMap<u32, Segment>,
    facts: &BTreeMap<u32, (f64, Option<f64>)>,
    eligible: &HashMap<u32, f64>,
    by_segment: &HashMap<u32, Vec<Obs>>,
    min_segment_m: f64,
) -> anyhow::Result<RecordBatch> {
    let mut id = UInt32Builder::new();
    let mut first = UInt64Builder::new();
    let mut length = Float64Builder::new();
    let mut share = Float64Builder::new();
    let mut short = BooleanBuilder::new();
    let mut elig = BooleanBuilder::new();
    let mut default = Float64Builder::new();
    let mut kept = UInt32Builder::new();
    for (&s, &(sh, d)) in facts {
        let seg = &segments[&s];
        id.append_value(s);
        first.append_value(seg.first_edge_id());
        length.append_value(seg.length_m);
        share.append_value(sh);
        short.append_value(seg.length_m < min_segment_m);
        elig.append_value(eligible.contains_key(&s));
        default.append_option(d);
        kept.append_value(u32::try_from(by_segment.get(&s).map_or(0, Vec::len))?);
    }
    let columns: Vec<(&str, ArrayRef)> = vec![
        ("segment_id", Arc::new(id.finish())),
        ("first_edge_id", Arc::new(first.finish())),
        ("length_m", Arc::new(length.finish())),
        ("mainline_share", Arc::new(share.finish())),
        ("too_short", Arc::new(short.finish())),
        ("eligible", Arc::new(elig.finish())),
        ("default_kph", Arc::new(default.finish())),
        ("passages", Arc::new(kept.finish())),
    ];
    Ok(RecordBatch::try_from_iter(columns)?)
}

fn cells_batch(
    segments: &BTreeMap<u32, Segment>,
    results: &[SegmentResult],
    params: &Params,
) -> anyhow::Result<RecordBatch> {
    let mut id = UInt32Builder::new();
    let mut first = UInt64Builder::new();
    let mut length = Float64Builder::new();
    let mut day = StringBuilder::new();
    let mut hour = UInt8Builder::new();
    let mut n = UInt32Builder::new();
    let mut vb = Float64Builder::new();
    let mut bff = Float64Builder::new();
    let mut r = Float64Builder::new();
    let mut phi = Float64Builder::new();
    let mut usable = BooleanBuilder::new();
    let mut f_kph = Float64Builder::new();
    let mut ratio = Float64Builder::new();
    let mut hybrid = Float64Builder::new();
    let mut chosen = Float64Builder::new();
    for res in results {
        let seg = &segments[&res.id];
        for c in &res.cells {
            id.append_value(res.id);
            first.append_value(seg.first_edge_id());
            length.append_value(seg.length_m);
            day.append_value(c.bin.day_type().as_str());
            hour.append_value(c.bin.hour());
            n.append_value(u32::try_from(c.n)?);
            vb.append_value(c.vb * 3.6);
            bff.append_value(c.bff * 3.6);
            r.append_value(c.r);
            phi.append_value(c.phi);
            usable.append_value(c.usable(params));
            f_kph.append_option(res.f_mps.map(|f| f * 3.6));
            let e = res
                .f_mps
                .filter(|_| c.usable(params))
                .map(|f| estimate(c, f));
            ratio.append_option(e.map(|e| e.ratio_mps * 3.6));
            hybrid.append_option(e.map(|e| e.hybrid_mps * 3.6));
            chosen.append_option(e.map(|e| e.chosen(params) * 3.6));
        }
    }
    let columns: Vec<(&str, ArrayRef)> = vec![
        ("segment_id", Arc::new(id.finish())),
        ("first_edge_id", Arc::new(first.finish())),
        ("length_m", Arc::new(length.finish())),
        ("day_type", Arc::new(day.finish())),
        ("hour", Arc::new(hour.finish())),
        ("n", Arc::new(n.finish())),
        ("vb_kph", Arc::new(vb.finish())),
        ("bff_kph", Arc::new(bff.finish())),
        ("r", Arc::new(r.finish())),
        ("phi", Arc::new(phi.finish())),
        ("usable", Arc::new(usable.finish())),
        ("f_kph", Arc::new(f_kph.finish())),
        ("ratio_kph", Arc::new(ratio.finish())),
        ("hybrid_kph", Arc::new(hybrid.finish())),
        ("kph", Arc::new(chosen.finish())),
    ];
    Ok(RecordBatch::try_from_iter(columns)?)
}

fn edges_batch(rows: &[(u64, TimeBin, f64, bool)]) -> anyhow::Result<RecordBatch> {
    let mut edge = UInt64Builder::new();
    let mut day = StringBuilder::new();
    let mut hour = UInt8Builder::new();
    let mut kph = Float64Builder::new();
    let mut source = StringBuilder::new();
    for &(e, bin, v, covered) in rows {
        edge.append_value(e);
        day.append_value(bin.day_type().as_str());
        hour.append_value(bin.hour());
        kph.append_value(v);
        source.append_value(if covered { "covered" } else { "prior" });
    }
    let columns: Vec<(&str, ArrayRef)> = vec![
        ("edge_id", Arc::new(edge.finish())),
        ("day_type", Arc::new(day.finish())),
        ("hour", Arc::new(hour.finish())),
        ("kph", Arc::new(kph.finish())),
        ("source", Arc::new(source.finish())),
    ];
    Ok(RecordBatch::try_from_iter(columns)?)
}

fn write_r_norm(path: &Path, regional: &RegionalRatio) -> anyhow::Result<()> {
    let mut w =
        csv::Writer::from_path(path).with_context(|| format!("writing {}", path.display()))?;
    w.write_record([
        "day_type",
        "hour",
        "cells",
        "mean_r",
        "night_mean_r",
        "r_norm",
    ])?;
    let opt = |x: Option<f64>| x.map_or_else(String::new, |v| v.to_string());
    for bin in TimeBin::all() {
        let i = bin.index();
        let night = regional.night_r[match bin.day_type() {
            DayType::Weekday => 0,
            DayType::Saturday => 1,
            DayType::Sunday => 2,
        }];
        w.write_record([
            bin.day_type().as_str().to_owned(),
            bin.hour().to_string(),
            regional.cells[i].to_string(),
            opt(regional.mean_r[i]),
            opt(night),
            regional.r_norm[i].to_string(),
        ])?;
    }
    w.flush()?;
    Ok(())
}

/// Reads `regional_r_norm.csv`: `r_norm` by bin.
pub(crate) fn read_r_norm(path: &Path) -> anyhow::Result<[f64; TimeBin::COUNT]> {
    #[derive(serde::Deserialize)]
    struct Row {
        day_type: String,
        hour: u8,
        r_norm: f64,
    }
    let mut out = [None; TimeBin::COUNT];
    for row in csv::Reader::from_path(path)
        .with_context(|| format!("reading {}", path.display()))?
        .deserialize()
    {
        let row: Row = row?;
        let day = DayType::parse(&row.day_type)
            .ok_or_else(|| anyhow!("unknown day type {}", row.day_type))?;
        let bin = TimeBin::from_parts(day, row.hour)
            .ok_or_else(|| anyhow!("hour {} out of range", row.hour))?;
        if !(row.r_norm.is_finite() && (0.0..=1.0).contains(&row.r_norm)) {
            bail!(
                "r_norm {} for {} {} is not in [0, 1]",
                row.r_norm,
                row.day_type,
                row.hour
            );
        }
        out[bin.index()] = Some(row.r_norm);
    }
    let mut full = [0.0; TimeBin::COUNT];
    for (i, v) in out.iter().enumerate() {
        full[i] = v.ok_or_else(|| anyhow!("{} has no row for bin {i}", path.display()))?;
    }
    Ok(full)
}

/// Reads `motorway_edges.parquet`: per edge, its speed (km/h) and whether it is covered, by
/// bin.
pub(crate) type MotorwayEdges = HashMap<u64, [Option<(f64, bool)>; TimeBin::COUNT]>;

pub(crate) fn read_motorway_edges(path: &Path) -> anyhow::Result<MotorwayEdges> {
    let mut out: MotorwayEdges = HashMap::new();
    for b in read_columns(path, &["edge_id", "day_type", "hour", "kph", "source"])? {
        let edge = column(&b, "edge_id")?.as_primitive::<UInt64Type>();
        let day = column(&b, "day_type")?.as_string::<i32>();
        let hour = column(&b, "hour")?.as_primitive::<arrow_array::types::UInt8Type>();
        let kph = column(&b, "kph")?.as_primitive::<Float64Type>();
        let source = column(&b, "source")?.as_string::<i32>();
        for i in 0..b.num_rows() {
            let d = DayType::parse(day.value(i))
                .ok_or_else(|| anyhow!("unknown day type {}", day.value(i)))?;
            let bin = TimeBin::from_parts(d, hour.value(i))
                .ok_or_else(|| anyhow!("hour {} out of range", hour.value(i)))?;
            let v = kph.value(i);
            if !(v.is_finite() && v > 0.0) {
                bail!("edge {} has speed {v} km/h", edge.value(i));
            }
            let covered = match source.value(i) {
                "covered" => true,
                "prior" => false,
                s => bail!("unknown source {s}"),
            };
            out.entry(edge.value(i)).or_insert([None; TimeBin::COUNT])[bin.index()] =
                Some((v, covered));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use valinor_traffic::motorway::Cell;

    use super::*;

    #[test]
    fn r_norm_round_trips_exactly() {
        let bin = |d, h| TimeBin::from_parts(d, h).expect("bin");
        let cell = |b, r| Cell {
            bin: b,
            n: 5,
            vb: 1.0,
            bff: 1.0,
            r,
            phi: 1.0,
        };
        let cells = [
            cell(bin(DayType::Weekday, 2), 0.97),
            cell(bin(DayType::Weekday, 8), 0.812_345_678_9),
            cell(bin(DayType::Sunday, 3), 0.91),
        ];
        let regional = RegionalRatio::from_cells(&cells);
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("regional_r_norm.csv");
        write_r_norm(&path, &regional).expect("write");
        let back = read_r_norm(&path).expect("read");
        // Exactly: the prior recomputed from the file must match the one written.
        assert!(
            back.iter()
                .zip(&regional.r_norm)
                .all(|(a, b)| a.to_bits() == b.to_bits())
        );
        assert!((back[bin(DayType::Weekday, 8).index()] - 0.812_345_678_9 / 0.97).abs() < 1e-15);
    }

    #[test]
    fn edges_round_trip() {
        let bin = |d, h| TimeBin::from_parts(d, h).expect("bin");
        let rows = [
            (7, bin(DayType::Weekday, 8), 61.5, true),
            (7, bin(DayType::Sunday, 23), 103.2, false),
            (9, bin(DayType::Saturday, 0), 99.0, false),
        ];
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("motorway_edges.parquet");
        write_parquet(&path, &edges_batch(&rows).expect("batch")).expect("write");
        let back = read_motorway_edges(&path).expect("read");
        assert_eq!(back.len(), 2);
        assert_eq!(
            back[&7][bin(DayType::Weekday, 8).index()],
            Some((61.5, true))
        );
        assert_eq!(
            back[&7][bin(DayType::Sunday, 23).index()],
            Some((103.2, false))
        );
        assert_eq!(back[&7][bin(DayType::Weekday, 9).index()], None);
        assert_eq!(
            back[&9][bin(DayType::Saturday, 0).index()],
            Some((99.0, false))
        );
    }
}
