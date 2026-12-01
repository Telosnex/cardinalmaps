//! Coverage: how much road of each class, and how many controls of each kind, each district
//! and tile holds, from the phone's tiles; it decides which cell each row is reported under
//! ([`valinor_trace_report::reporting_cell`], [`valinor_trace_report::control_reporting_cell`]).
//!
//! # What is counted
//!
//! - **Road**: per reportable class ([`reportable_class`]), the length of the drivable edges
//!   (not shortcuts, open to cars at least one way), each road once: of each pair of directed
//!   edges, only the one its edge information runs forward along.
//! - **Named roads**: per class, the distinct names among those edges, each edge named by its
//!   first name that isn't a route number, or else its first route number; an edge with
//!   neither is no named road. Names are compared by a 64-bit hash.
//! - **Controls**: intersections with a signal (at the node, or at the end of a drivable
//!   approach), and those with a stop sign at the end of a drivable approach and no signal,
//!   as costing classifies them ([`valinor_sif::control_delay::controlled_movement`]).
//!   An intersection is a position: its copies on several hierarchy levels count once.
//!
//! An edge is placed by its start node, as costing places it, and a control by its node.
//! The routing graph keeps motorways and arterials in 4° and 1° tiles (levels 0 and 1), so
//! a 0.25° tile's counts take those levels' edges whose start nodes are in it, too. Each class
//! lives on one level, so a class's names are counted within one tile of one level.
//!
//! # Missing tiles
//!
//! A 0.25° tile's counts need its level 2 tile and the level 0 and 1 tiles over it.
//! If one isn't on the phone, the tile has no counts, and no rows are reported in it.
//! The same holds when an approach to one of its intersections can't be read (its opposing
//! edge is in a neighbouring tile that isn't on the phone, at the edge of a download): the
//! intersection's control is unknown, and taking it as no control could count a signal as a
//! stop sign, and so count more stop signs than there are.
//! (A tile with no roads of a level at all isn't in the routing release either, so such a
//! place reports nothing: it errs toward reporting less.)
//!
//! # The cache
//!
//! Counts depend only on the routing release, so they are kept in one JSON file per release,
//! `<dir>/<release>.json`, holding every tile counted so far, and the release's Valhalla build
//! ID, which must match for the file to be used. Saving deletes the files of other releases.
//! Tiles without counts aren't kept, since their tiles may be downloaded later.
//! The 4° and 1° tiles' scans are kept in memory for the session, since each covers many
//! 0.25° tiles.

use super::graph::Place;
use serde::{Deserialize, Serialize};
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use valhalla_graphtile::graph_tile::{BuildId, DirectedEdge, GraphTile};
use valhalla_graphtile::tile_hierarchy::STANDARD_LEVELS;
use valhalla_graphtile::tile_provider::{GraphTileProvider, GraphTileProviderError};
use valhalla_graphtile::{Access, GraphId};
use valinor_trace_report::{
    Cell, ClassCoverage, Control, ControlCoverage, DistrictIndex, RoadClass, RoutingRelease,
    TileId, control_reporting_cell, reportable_class, reporting_cell,
};

/// The number of road classes, in [`RoadClass::ALL`]'s order.
const CLASSES: usize = RoadClass::ALL.len();
/// The number of districts of a tile.
const DISTRICTS: usize = 16;

/// The index of a class in [`RoadClass::ALL`].
fn class_index(class: RoadClass) -> usize {
    RoadClass::ALL
        .iter()
        .position(|c| *c == class)
        .unwrap_or_default()
}

/// What one cell holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct CellCounts {
    /// Metres of road of each class.
    metres: [f64; CLASSES],
    /// Distinct named roads of each class.
    named_roads: [u32; CLASSES],
    signals: u32,
    stop_signs: u32,
}

impl CellCounts {
    fn class(&self, class: RoadClass) -> ClassCoverage {
        let i = class_index(class);
        ClassCoverage {
            metres: self.metres[i],
            named_roads: self.named_roads[i],
        }
    }

    fn control(&self, control: Control) -> ControlCoverage {
        ControlCoverage {
            controls: match control {
                Control::Signal => self.signals,
                Control::StopSign => self.stop_signs,
            },
        }
    }
}

/// What a 0.25° tile and each of its districts hold.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct TileCoverage {
    /// By district index.
    districts: [CellCounts; DISTRICTS],
    tile: CellCounts,
}

impl TileCoverage {
    /// The cell a drive on a road of `class` at `place` (in this tile) is reported under, if
    /// any.
    pub(crate) fn class_cell(&self, place: Place, class: RoadClass) -> Option<Cell> {
        reporting_cell(
            place.tile,
            place.district,
            self.districts[usize::from(place.district.into_inner())].class(class),
            self.tile.class(class),
        )
    }

    /// The cell an approach to a `control` at `place` (in this tile) is reported under, if any.
    pub(crate) fn control_cell(&self, place: Place, control: Control) -> Option<Cell> {
        control_reporting_cell(
            place.tile,
            place.district,
            self.districts[usize::from(place.district.into_inner())].control(control),
            self.tile.control(control),
        )
    }
}

/// An intersection's position, to tell its copies on different levels are one: its
/// coordinates to the micro-degree.
type PositionKey = (i64, i64);

fn position_key(lon: f64, lat: f64) -> PositionKey {
    ((lon * 1e6).round() as i64, (lat * 1e6).round() as i64)
}

/// One level's share of a 0.25° tile's counts, from a scan of the level's tile.
#[derive(Clone, Debug, Default)]
struct LevelShare {
    metres: [[f64; CLASSES]; DISTRICTS],
    named: [[u32; CLASSES]; DISTRICTS],
    tile_named: [u32; CLASSES],
    signals: Vec<(PositionKey, DistrictIndex)>,
    stop_signs: Vec<(PositionKey, DistrictIndex)>,
    /// An approach to one of the tile's intersections couldn't be read, so its controls
    /// aren't known: the tile has no counts (see "Missing tiles").
    incomplete: bool,
}

/// A [`LevelShare`] being counted: the names as sets.
#[derive(Default)]
struct Counting {
    metres: [[f64; CLASSES]; DISTRICTS],
    names: [[HashSet<u64>; CLASSES]; DISTRICTS],
    tile_names: [HashSet<u64>; CLASSES],
    signals: Vec<(PositionKey, DistrictIndex)>,
    stop_signs: Vec<(PositionKey, DistrictIndex)>,
    incomplete: bool,
}

impl Counting {
    fn finish(self) -> LevelShare {
        let count = |set: &HashSet<u64>| u32::try_from(set.len()).unwrap_or(u32::MAX);
        LevelShare {
            metres: self.metres,
            named: self.names.map(|by_class| by_class.each_ref().map(count)),
            tile_named: self.tile_names.each_ref().map(count),
            signals: self.signals,
            stop_signs: self.stop_signs,
            incomplete: self.incomplete,
        }
    }
}

/// Whether an edge is a drivable road (either way), not a shortcut, as costing's control
/// classification takes it.
fn drivable(edge: &DirectedEdge) -> bool {
    !edge.is_shortcut()
        && edge.is_road()
        && (edge.forward_access().contains(Access::Auto)
            || edge.reverse_access().contains(Access::Auto))
}

/// The hash of an edge's road name (see "What is counted"), if it has one.
fn road_name<T: GraphTile>(tile: &T, edge: &DirectedEdge) -> Option<u64> {
    let info = tile.get_edge_info(edge).ok()?;
    let mut route_number = None;
    for name in info.names().filter_map(Result::ok) {
        if name.text().is_empty() {
            continue;
        }
        if !name.is_route_number() {
            return Some(hash(name.text()));
        }
        route_number.get_or_insert_with(|| hash(name.text()));
    }
    route_number
}

fn hash(text: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// The controls on the way into a node over the edge opposing `outbound` (whose ID is `id`, of
/// `tile`): a signal, and a stop sign, at the end of a drivable approach. None if the opposing
/// edge can't be read (its tile isn't on the phone): then they aren't known.
fn inbound_controls<P: GraphTileProvider, T: GraphTile>(
    provider: &P,
    tile: &T,
    id: GraphId,
) -> Option<(bool, bool)> {
    let opposing = tile.get_opp_edge_index(id).ok()?;
    let opposing = provider
        .graph_id_for_opposing_edge_index(opposing, tile)
        .ok()?;
    provider
        .with_tile_containing(opposing, |t| {
            t.get_directed_edge(opposing).ok().map(|e| {
                if !e.is_shortcut() && e.forward_access().contains(Access::Auto) {
                    (e.has_traffic_signal(), e.has_stop_sign())
                } else {
                    (false, false)
                }
            })
        })
        .ok()
        .flatten()
}

/// The shares of every 0.25° tile in the level tile `level_tile` (only `only`'s, if given).
///
/// # Errors
///
/// Fails if the level tile can't be read.
///
/// # Performance
///
/// Reads every node and edge of the tile, and each drivable edge's opposing edge; a 4° tile
/// of a dense region is a few hundred thousand edges.
fn scan_level<P: GraphTileProvider>(
    provider: &P,
    level_tile: GraphId,
    only: Option<TileId>,
) -> Result<HashMap<TileId, LevelShare>, GraphTileProviderError> {
    provider.with_tile_containing(level_tile, |tile| {
        let mut counting: HashMap<TileId, Counting> = HashMap::new();
        let base = tile.header().graph_id();
        for node in tile.nodes() {
            let Some(place) = Place::of_node(tile, node) else {
                continue;
            };
            if only.is_some_and(|t| t != place.tile) {
                continue;
            }
            let c = counting.entry(place.tile).or_default();
            let d = usize::from(place.district.into_inner());
            let (mut signal, mut stop) = (node.is_traffic_signal(), false);
            for (i, edge) in tile.get_outbound_edges_from_node(node).iter().enumerate() {
                if !drivable(edge) {
                    continue;
                }
                if edge.edge_info_is_forward()
                    && let Some(class) = reportable_class(edge)
                {
                    let ci = class_index(class);
                    c.metres[d][ci] += f64::from(edge.length());
                    if let Some(name) = road_name(tile, edge) {
                        c.names[d][ci].insert(name);
                        c.tile_names[ci].insert(name);
                    }
                }
                if !signal {
                    match base
                        .with_feature_index(u64::from(node.edge_index()) + i as u64)
                        .ok()
                        .and_then(|id| inbound_controls(provider, tile, id))
                    {
                        Some((s, t)) => {
                            signal |= s;
                            stop |= t;
                        }
                        None => c.incomplete = true,
                    }
                }
            }
            let at = node.coordinate_f64(tile.header().sw_corner());
            let key = (position_key(at.x, at.y), place.district);
            if signal {
                c.signals.push(key);
            } else if stop {
                c.stop_signs.push(key);
            }
        }
        counting
            .into_iter()
            .map(|(tile, c)| (tile, c.finish()))
            .collect()
    })
}

/// The tile of hierarchy level `level` over the 0.25° tile `tile`.
fn level_tile(level: usize, tile: TileId) -> Option<GraphId> {
    let system = &STANDARD_LEVELS.get(level)?.tiling_system;
    let (lon, lat) = tile.bounds().centre();
    let size = f64::from(system.tile_size);
    let column = ((lon + 180.0) / size).floor() as u64;
    let row = ((lat + 90.0) / size).floor() as u64;
    let id = row * u64::from(system.n_cols) + column;
    GraphId::try_from_components(u8::try_from(level).ok()?, id, 0).ok()
}

/// A tile's coverage from its levels' shares.
fn combine(shares: &[&LevelShare]) -> TileCoverage {
    let mut coverage = TileCoverage::default();
    for share in shares {
        for (district, counts) in coverage.districts.iter_mut().enumerate() {
            for class in 0..CLASSES {
                counts.metres[class] += share.metres[district][class];
                counts.named_roads[class] += share.named[district][class];
            }
        }
        for class in 0..CLASSES {
            coverage.tile.named_roads[class] += share.tile_named[class];
        }
    }
    for counts in &coverage.districts {
        for class in 0..CLASSES {
            coverage.tile.metres[class] += counts.metres[class];
        }
    }
    // An intersection is a position: its copies on several levels count once, and a signal
    // on any of them wins over a stop sign on another.
    let signals: HashMap<PositionKey, DistrictIndex> = shares
        .iter()
        .flat_map(|s| s.signals.iter().copied())
        .collect();
    let stop_signs: HashMap<PositionKey, DistrictIndex> = shares
        .iter()
        .flat_map(|s| s.stop_signs.iter().copied())
        .filter(|(key, _)| !signals.contains_key(key))
        .collect();
    for district in signals.values() {
        coverage.districts[usize::from(district.into_inner())].signals += 1;
        coverage.tile.signals += 1;
    }
    for district in stop_signs.values() {
        coverage.districts[usize::from(district.into_inner())].stop_signs += 1;
        coverage.tile.stop_signs += 1;
    }
    coverage
}

/// The cache file's contents.
#[derive(Debug, Default, Serialize, Deserialize)]
struct CacheFile {
    routing_release: String,
    build_id: u16,
    tiles: BTreeMap<u32, TileCoverage>,
}

/// The coverage of tiles, cached on disk per routing release (see "The cache").
pub(crate) struct CoverageCache {
    dir: PathBuf,
    release: RoutingRelease,
    file: CacheFile,
    changed: bool,
    /// The 4° and 1° tiles scanned this session.
    levels: HashMap<GraphId, HashMap<TileId, LevelShare>>,
    /// The tiles found without counts this session.
    missing: HashSet<TileId>,
}

impl CoverageCache {
    /// The cache under `dir` for `release`, whose tiles are of `build`: what was saved, if it
    /// is for the same release and build and can be read, else empty.
    pub(crate) fn load(dir: &Path, release: RoutingRelease, build: BuildId) -> Self {
        let fresh = CacheFile {
            routing_release: release.to_string(),
            build_id: build.value(),
            tiles: BTreeMap::new(),
        };
        let file = std::fs::read(Self::path_in(dir, release))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<CacheFile>(&bytes).ok())
            .filter(|f| f.routing_release == fresh.routing_release && f.build_id == fresh.build_id)
            .unwrap_or(fresh);
        Self {
            dir: dir.to_owned(),
            release,
            file,
            changed: false,
            levels: HashMap::new(),
            missing: HashSet::new(),
        }
    }

    fn path_in(dir: &Path, release: RoutingRelease) -> PathBuf {
        dir.join(format!("{release}.json"))
    }

    /// The coverage of `tile`, counted from `provider`'s tiles if it isn't cached; none if a
    /// tile it needs isn't there (see "Missing tiles").
    pub(crate) fn tile<P: GraphTileProvider>(
        &mut self,
        provider: &P,
        tile: TileId,
    ) -> Option<&TileCoverage> {
        let key = tile.into_inner();
        if !self.file.tiles.contains_key(&key) {
            if self.missing.contains(&tile) {
                return None;
            }
            match self.count(provider, tile) {
                Some(coverage) => {
                    self.file.tiles.insert(key, coverage);
                    self.changed = true;
                }
                None => {
                    self.missing.insert(tile);
                    return None;
                }
            }
        }
        self.file.tiles.get(&key)
    }

    fn count<P: GraphTileProvider>(&mut self, provider: &P, tile: TileId) -> Option<TileCoverage> {
        let local = GraphId::try_from_components(2, u64::from(tile.into_inner()), 0).ok()?;
        let upper = [level_tile(0, tile)?, level_tile(1, tile)?];
        for id in upper.iter().chain([&local]) {
            if !provider.contains_tile(*id).ok()? {
                return None;
            }
        }
        for id in upper {
            if let Entry::Vacant(entry) = self.levels.entry(id) {
                entry.insert(scan_level(provider, id, None).ok()?);
            }
        }
        let own = scan_level(provider, local, Some(tile)).ok()?;
        let none = LevelShare::default();
        let complete = |share: Option<&LevelShare>| share.is_none_or(|s| !s.incomplete);
        if !complete(own.get(&tile))
            || !upper
                .iter()
                .all(|id| complete(self.levels.get(id).and_then(|s| s.get(&tile))))
        {
            return None;
        }
        let shares: Vec<&LevelShare> = upper
            .iter()
            .map(|id| {
                self.levels
                    .get(id)
                    .and_then(|s| s.get(&tile))
                    .unwrap_or(&none)
            })
            .chain([own.get(&tile).unwrap_or(&none)])
            .collect();
        Some(combine(&shares))
    }

    /// Writes the cache if tiles were counted, atomically, and deletes other releases' files.
    ///
    /// # Errors
    ///
    /// Fails if the directory or the file can't be written.
    pub(crate) fn save(&self) -> io::Result<()> {
        if !self.changed {
            return Ok(());
        }
        std::fs::create_dir_all(&self.dir)?;
        let path = Self::path_in(&self.dir, self.release);
        let part = path.with_extension("json.part");
        std::fs::write(
            &part,
            serde_json::to_vec(&self.file).map_err(io::Error::other)?,
        )?;
        std::fs::rename(&part, &path)?;
        for entry in std::fs::read_dir(&self.dir)?.flatten() {
            let name = entry.file_name();
            let Some(other) = name
                .to_str()
                .and_then(|n| n.strip_suffix(".json"))
                .and_then(|n| n.parse::<RoutingRelease>().ok())
            else {
                continue;
            };
            if other != self.release {
                std::fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }
}
