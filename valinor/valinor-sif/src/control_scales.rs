//! Per-approach control-delay scales: a Valinor extension to auto costing's
//! `valinor_control_delays` (see [`crate::control_delay`]), loaded at start-up from a sidecar
//! file that belongs to one tile build.
//!
//! The delay table is one-size-fits-all: a signal straight through on a main road costs the
//! same on a coordinated corridor as on an isolated light. Bus evidence says coordinated,
//! signal-dense corridors bear much less of the table's delay than it charges. A traffic model
//! that writes running speeds (bus time with the table's delays taken out) into tiles must take
//! out exactly what costing will charge back, or time isn't conserved on covered roads. So the
//! model estimates, per controlled approach and time slot, the share `φ` of the table's delay
//! the approach bears, takes `φ × delay` out of the running speeds, and writes the same `φ`
//! here; costing multiplies the table's delay by it ([`ControlScales::scale`]) in both modes of
//! `valinor_control_delays`. Approaches the file doesn't list take 1 (the table as is),
//! which is what the model's priors assume.
//!
//! # Keys
//!
//! An approach is a directed edge whose end node is controlled, as [`crate::control_delay`]
//! classifies it. Costing knows the approach's [`DirectedEdge`] in forward and reverse
//! searches alike, but not always its graph ID (the reverse search is handed the edge alone),
//! so approaches are keyed by what the edge itself says: its end node's graph ID and the local
//! index of its opposing edge there. Among the regular (not shortcut) edges ending at a node
//! that cars or buses may drive along, each has its own opposing edge, with its own local index, so the pair names one
//! approach. (A few footways between levels share keys; auto costing never leaves one.)
//!
//! A shortcut ending at the node has the key of the last regular edge it supersedes:
//! the opposing shortcut takes the local index of the first edge it supersedes, which is that
//! edge's opposing edge (that is how a shortcut keeps its heading at the node). So a search
//! through a shortcut charges the same scale as one along the regular edges, and the file lists
//! regular edges only ([`ControlScales::verify`] rejects shortcuts).
//!
//! # Slots
//!
//! Scales are by day kind (weekday, or weekend: Saturday and Sunday by local time) and the
//! table's [`DelaySlot`] (night, morning peak, midday, evening peak, evening), plus one for
//! routes without a time ([`DelaySlot::Untimed`]): [`SCALE_SLOTS`] in all, in the order of
//! [`SLOT_NAMES`]. The table itself is the same every day; the weekend scales let corridors
//! that bear less delay at weekends say so.
//!
//! # File format
//!
//! JSON, version 1:
//!
//! ```json
//! {
//!   "format": "valinor_control_scales",
//!   "version": 1,
//!   "description": "anything, for people",
//!   "source": {"anything": "for people: what the scales were fitted on"},
//!   "tile_build_id": 13711,
//!   "tile_hashes": [[1069547521, 182350133474412], …],
//!   "slots": ["weekday_night", "weekday_am_peak", …, "weekend_evening", "untimed"],
//!   "approaches": [
//!     {"edge_id": 2788977673993, "end_node_id": 2788977673, "opposing_local_index": 2,
//!      "scales": [0.91, …11 values…]},
//!     …
//!   ]
//! }
//! ```
//!
//! - `tile_build_id` is the build ID every tile of the tile set carries
//!   (`valhalla_graphtile`'s `BuildId`). It names the graph, not the speeds: a traffic model
//!   rewrites speeds into a copy of the tiles and keeps the build ID.
//! - `tile_hashes` (optional) lists tiles (base graph IDs) with the hash of their data
//!   (`valhalla_graphtile`'s `TileHash`), as the tiles the scales go with have them: the tiles
//!   holding the listed approaches, so the scales can't be served with speeds written without
//!   them (or with others). The scales and the running speeds conserve time only together.
//! - `slots` must be [`SLOT_NAMES`] exactly, so columns can't be misread.
//! - A scale is from 0 to [`MAX_SCALE`]; 0 charges no delay at all, 1 the table's.
//! - Each approach is listed once. Unknown keys are errors.
//!
//! A file is tied to one tile build: its graph IDs mean nothing in another.
//! [`ControlScales::verify`] checks it against the tiles a server opened (build ID, tile hashes
//! if listed, and every listed edge: it exists, cars or buses may drive along it, it is no
//! shortcut, it ends at the listed node with the listed opposing index, and it is controlled),
//! so a server fails to start rather than charge scales to the wrong approaches or speeds.
//!
//! # Performance
//!
//! Loading sorts the keys. Costing looks a scale up only for transitions through a controlled
//! node, after the transition is classified: a binary search of the sorted keys and an array
//! index. Nothing allocates, and no tile is read.

use std::path::{Path, PathBuf};

use serde::Deserialize;
use thiserror::Error;
use valhalla_graphtile::graph_tile::{DirectedEdge, GraphTile, NodeInfo};
use valhalla_graphtile::tile_provider::{GraphTileProvider, GraphTileProviderError};
use valhalla_graphtile::{Access, GraphId, InvalidGraphIdError};

use crate::control_delay::DelaySlot;

/// The `format` every control-scales file names.
pub const FORMAT: &str = "valinor_control_scales";
/// The only version of the format so far.
pub const VERSION: u32 = 1;
/// The largest scale a file may give.
pub const MAX_SCALE: f32 = 4.0;
/// How many scales each approach has.
pub const SCALE_SLOTS: usize = 11;
/// The scales' slots, in file order.
pub const SLOT_NAMES: [&str; SCALE_SLOTS] = [
    "weekday_night",
    "weekday_am_peak",
    "weekday_midday",
    "weekday_pm_peak",
    "weekday_evening",
    "weekend_night",
    "weekend_am_peak",
    "weekend_midday",
    "weekend_pm_peak",
    "weekend_evening",
    "untimed",
];

/// The scale slot (an index into an approach's scales, see [`SLOT_NAMES`]) for a local time of
/// week in seconds from Sunday 00:00 (as costing is given it), or the untimed slot without one.
#[inline]
#[must_use]
pub const fn scale_slot(seconds_of_week: Option<u32>) -> usize {
    let Some(s) = seconds_of_week else {
        return SCALE_SLOTS - 1;
    };
    let slot = match DelaySlot::of_seconds_of_week(Some(s)) {
        DelaySlot::Night | DelaySlot::Untimed => 0,
        DelaySlot::AmPeak => 1,
        DelaySlot::Midday => 2,
        DelaySlot::PmPeak => 3,
        DelaySlot::Evening => 4,
    };
    // Day 0 is Sunday, day 6 Saturday; a time past the week's end wraps, as predicted speeds do.
    let weekend = matches!((s / 86_400) % 7, 0 | 6);
    if weekend { 5 + slot } else { slot }
}

/// How many bits a graph ID's value uses (level 3, tile 22, index 21).
const GRAPH_ID_BITS: u32 = 46;

/// The key of an approach: its end node and its opposing edge's local index there.
#[inline]
const fn key_of(end_node: GraphId, opposing_local_index: u8) -> u64 {
    // A graph ID uses 46 bits, so 8 more fit; tiles' IDs never have higher bits set
    // (and the file's are checked), so no two keys collide.
    (end_node.value() << 8) | opposing_local_index as u64
}

/// An error loading or checking a control-scales file.
#[derive(Debug, Error)]
pub enum ControlScalesError {
    /// The file couldn't be read.
    #[error("read {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    /// The JSON doesn't parse, or doesn't have the format's shape.
    #[error("parse the control scales: {0}")]
    Json(#[from] serde_json::Error),
    /// The file names another format.
    #[error("read a file of format {0:?} as {FORMAT:?}")]
    Format(String),
    /// The file is of a version this build can't read.
    #[error("read control scales version {0} (this build reads version {VERSION})")]
    Version(u32),
    /// The slots aren't [`SLOT_NAMES`].
    #[error("read slots {0:?}: they must be {SLOT_NAMES:?}")]
    Slots(Vec<String>),
    /// A graph ID in the file isn't a valid one.
    #[error("read graph ID {id}: {source}")]
    GraphId {
        id: u64,
        source: InvalidGraphIdError,
    },
    /// A graph ID in the file has bits above a graph ID's 46.
    #[error("read graph ID {id}: it has bits above the {GRAPH_ID_BITS} of a graph ID")]
    GraphIdBits { id: u64 },
    /// An approach has the wrong number of scales.
    #[error("read edge {edge}'s {count} scales: there must be {SCALE_SLOTS}")]
    ScaleCount { edge: GraphId, count: usize },
    /// A scale is out of range.
    #[error("read edge {edge}'s scale {value} for {slot}: scales are from 0 to {MAX_SCALE}")]
    Scale {
        edge: GraphId,
        slot: &'static str,
        value: f32,
    },
    /// Two approaches have the same key (or one is listed twice).
    #[error(
        "read edge {edge}: another approach ends at node {end_node} with opposing index {opposing_local_index}"
    )]
    Duplicate {
        edge: GraphId,
        end_node: GraphId,
        opposing_local_index: u8,
    },
    /// The file belongs to another tile build.
    #[error("check the tiles' build: the scales are for build {file}, the tiles are build {tiles}")]
    BuildId { file: u64, tiles: u64 },
    /// A listed tile ID isn't a tile's base ID.
    #[error("read tile {tile}: it isn't a tile's base ID")]
    TileId { tile: GraphId },
    /// A listed tile's data isn't what the scales were written for.
    #[error(
        "check tile {tile}: the scales are for tile data with hash {file}, the tiles' is {tiles} \
         (were the speeds rewritten without these scales?)"
    )]
    TileHash {
        tile: GraphId,
        file: u64,
        tiles: u64,
    },
    /// A listed edge doesn't match the tiles.
    #[error("check edge {edge} against the tiles: {problem}")]
    Edge { edge: GraphId, problem: String },
    /// A tile couldn't be read while checking.
    #[error("read a tile while checking the scales: {0}")]
    Tile(#[from] GraphTileProviderError),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    format: String,
    version: u32,
    #[serde(default)]
    #[expect(dead_code, reason = "for people; kept so the key is allowed")]
    description: Option<String>,
    #[serde(default)]
    #[expect(dead_code, reason = "for people; kept so the key is allowed")]
    source: Option<serde_json::Value>,
    tile_build_id: u64,
    #[serde(default)]
    tile_hashes: Vec<(u64, u64)>,
    slots: Vec<String>,
    approaches: Vec<RawApproach>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawApproach {
    edge_id: u64,
    end_node_id: u64,
    opposing_local_index: u8,
    scales: Vec<f32>,
}

/// Per-approach control-delay scales (see the [module documentation](self)), loaded once and
/// shared by every request's costing.
#[derive(Clone, Debug, PartialEq)]
pub struct ControlScales {
    tile_build_id: u64,
    /// Tiles (base IDs) and the hashes of their data, for [`ControlScales::verify`].
    tile_hashes: Box<[(GraphId, u64)]>,
    /// Approach keys ([`key_of`]), sorted.
    keys: Box<[u64]>,
    /// Each key's scales, by [`scale_slot`].
    scales: Box<[[f32; SCALE_SLOTS]]>,
    /// Each key's edge, for [`ControlScales::verify`].
    edges: Box<[GraphId]>,
}

impl ControlScales {
    /// Reads scales from their JSON.
    ///
    /// # Errors
    ///
    /// Fails if the JSON doesn't parse or isn't a valid file (see [`ControlScalesError`]).
    pub fn from_json(json: &str) -> Result<Self, ControlScalesError> {
        let raw: RawFile = serde_json::from_str(json)?;
        if raw.format != FORMAT {
            return Err(ControlScalesError::Format(raw.format));
        }
        if raw.version != VERSION {
            return Err(ControlScalesError::Version(raw.version));
        }
        if raw.slots.iter().map(String::as_str).ne(SLOT_NAMES) {
            return Err(ControlScalesError::Slots(raw.slots));
        }
        let id = |id: u64| {
            // Graph IDs are 46 bits (and keys rely on it); `try_from_id` ignores higher ones.
            if id >> GRAPH_ID_BITS != 0 {
                return Err(ControlScalesError::GraphIdBits { id });
            }
            GraphId::try_from_id(id).map_err(|source| ControlScalesError::GraphId { id, source })
        };
        let mut entries = Vec::with_capacity(raw.approaches.len());
        for a in raw.approaches {
            let edge = id(a.edge_id)?;
            let end_node = id(a.end_node_id)?;
            let scales: [f32; SCALE_SLOTS] =
                a.scales
                    .as_slice()
                    .try_into()
                    .map_err(|_| ControlScalesError::ScaleCount {
                        edge,
                        count: a.scales.len(),
                    })?;
            for (&value, slot) in scales.iter().zip(SLOT_NAMES) {
                // Written this way round, NaN fails too.
                if !(0.0..=MAX_SCALE).contains(&value) {
                    return Err(ControlScalesError::Scale { edge, slot, value });
                }
            }
            entries.push((
                key_of(end_node, a.opposing_local_index),
                edge,
                end_node,
                a.opposing_local_index,
                scales,
            ));
        }
        entries.sort_unstable_by_key(|e| e.0);
        if let Some(w) = entries.windows(2).find(|w| w[0].0 == w[1].0) {
            let (_, edge, end_node, opposing_local_index, _) = w[1];
            return Err(ControlScalesError::Duplicate {
                edge,
                end_node,
                opposing_local_index,
            });
        }
        let tile_hashes = raw
            .tile_hashes
            .iter()
            .map(|&(tile, hash)| {
                let tile = id(tile)?;
                if tile != tile.tile_base_id() {
                    return Err(ControlScalesError::TileId { tile });
                }
                Ok((tile, hash))
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            tile_build_id: raw.tile_build_id,
            tile_hashes,
            keys: entries.iter().map(|e| e.0).collect(),
            scales: entries.iter().map(|e| e.4).collect(),
            edges: entries.iter().map(|e| e.1).collect(),
        })
    }

    /// Reads scales from a file.
    ///
    /// # Errors
    ///
    /// Fails if the file can't be read, or as for [`ControlScales::from_json`].
    pub fn read(path: &Path) -> Result<Self, ControlScalesError> {
        let json = std::fs::read_to_string(path).map_err(|source| ControlScalesError::Io {
            path: path.to_owned(),
            source,
        })?;
        Self::from_json(&json)
    }

    /// How many approaches the file lists.
    #[inline]
    #[must_use]
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    /// Whether the file lists no approach (then costing is as without it).
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// Whether the file lists tile hashes (so [`ControlScales::verify`] checks the speeds' tiles,
    /// not only the graph).
    #[inline]
    #[must_use]
    pub fn has_tile_hashes(&self) -> bool {
        !self.tile_hashes.is_empty()
    }

    /// The tile build the scales are for.
    #[inline]
    #[must_use]
    pub const fn tile_build_id(&self) -> u64 {
        self.tile_build_id
    }

    /// Checks the scales against a tile set: the same build, the listed tiles' hashes, and every
    /// listed edge in it, one cars or buses may drive along, not a shortcut, ending at the
    /// listed node with the listed opposing index, and controlled there (a signal at the node
    /// or on the edge, or a stop sign on the edge).
    ///
    /// # Errors
    ///
    /// Fails on the first mismatch, or if a tile can't be read.
    ///
    /// # Performance
    ///
    /// Reads every listed edge and its end node: once, at start-up.
    pub fn verify<P: GraphTileProvider>(
        &self,
        provider: &P,
        tile_build_id: u64,
    ) -> Result<(), ControlScalesError> {
        if tile_build_id != self.tile_build_id {
            return Err(ControlScalesError::BuildId {
                file: self.tile_build_id,
                tiles: tile_build_id,
            });
        }
        for &(tile, hash) in &self.tile_hashes {
            let tiles = provider.with_tile_containing(tile, |t| t.header().tile_hash().value())?;
            if tiles != hash {
                return Err(ControlScalesError::TileHash {
                    tile,
                    file: hash,
                    tiles,
                });
            }
        }
        for (&key, &edge_id) in self.keys.iter().zip(&self.edges) {
            let problem = |problem: String| ControlScalesError::Edge {
                edge: edge_id,
                problem,
            };
            let edge = provider
                .with_tile_containing(edge_id, |t| t.get_directed_edge(edge_id).cloned())?
                .map_err(|e| problem(format!("no such edge ({e})")))?;
            if edge.is_shortcut() {
                return Err(problem("it is a shortcut".to_owned()));
            }
            // Keys are unique among edges cars or buses drive along (a few footways share them).
            if edge
                .forward_access()
                .is_disjoint(Access::Auto | Access::Bus)
            {
                return Err(problem(
                    "neither cars nor buses may drive along it".to_owned(),
                ));
            }
            let end = edge.end_node_id();
            if key_of(end, edge.opposing_local_index()) != key {
                return Err(problem(format!(
                    "it ends at node {end} with opposing index {}, not as listed",
                    edge.opposing_local_index()
                )));
            }
            let signal_at_node = provider
                .with_tile_containing(end, |t| t.get_node(end).map(NodeInfo::is_traffic_signal))?
                .map_err(|e| problem(format!("no end node {end} ({e})")))?;
            if !(signal_at_node || edge.has_traffic_signal() || edge.has_stop_sign()) {
                return Err(problem(
                    "no signal or stop sign controls its end".to_owned(),
                ));
            }
        }
        Ok(())
    }

    /// The scale for an approach at a local time of week (see [`scale_slot`]):
    /// the listed one, or 1 for an approach the file doesn't list.
    /// A shortcut takes the scale of the last regular edge it supersedes, which has its key
    /// (see the [module documentation](self)).
    ///
    /// # Performance
    ///
    /// A binary search of the keys; no allocation.
    #[inline]
    #[must_use]
    pub fn scale(&self, approach: &DirectedEdge, seconds_of_week: Option<u32>) -> f32 {
        let key = key_of(approach.end_node_id(), approach.opposing_local_index());
        match self.keys.binary_search(&key) {
            Ok(i) => self.scales[i][scale_slot(seconds_of_week)],
            Err(_) => 1.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(approaches: &serde_json::Value) -> String {
        serde_json::json!({
            "format": FORMAT,
            "version": VERSION,
            "description": "test",
            "source": {"fitted on": "nothing"},
            "tile_build_id": 7,
            "slots": SLOT_NAMES,
            "approaches": approaches,
        })
        .to_string()
    }

    fn approach(edge: u64, node: u64, idx: u8, scales: &[f32]) -> serde_json::Value {
        serde_json::json!({
            "edge_id": edge, "end_node_id": node, "opposing_local_index": idx, "scales": scales,
        })
    }

    #[test]
    fn slots_by_day_kind_and_hour() {
        let at = |day: u32, hour: u32| Some(day * 86_400 + hour * 3_600 + 59);
        assert_eq!(scale_slot(None), 10);
        // Tuesday.
        assert_eq!(scale_slot(at(2, 3)), 0);
        assert_eq!(scale_slot(at(2, 8)), 1);
        assert_eq!(scale_slot(at(2, 12)), 2);
        assert_eq!(scale_slot(at(2, 17)), 3);
        assert_eq!(scale_slot(at(2, 20)), 4);
        assert_eq!(scale_slot(at(2, 23)), 0);
        // Friday night is a weekday; Saturday and Sunday are the weekend; Monday isn't.
        assert_eq!(scale_slot(at(5, 23)), 0);
        assert_eq!(scale_slot(at(6, 0)), 5);
        assert_eq!(scale_slot(at(6, 8)), 6);
        assert_eq!(scale_slot(at(0, 12)), 7);
        assert_eq!(scale_slot(at(0, 17)), 8);
        assert_eq!(scale_slot(at(0, 20)), 9);
        assert_eq!(scale_slot(at(1, 0)), 0);
        // Past the week's end wraps to Sunday.
        assert_eq!(scale_slot(at(7, 12)), 7);
        for (i, name) in SLOT_NAMES.iter().enumerate() {
            assert_eq!(name.starts_with("weekend"), (5..10).contains(&i));
        }
    }

    #[test]
    #[expect(
        clippy::float_cmp,
        reason = "values are copied through from the file, not computed"
    )]
    fn reads_a_valid_file() {
        let s: Vec<f32> = (0..11u8).map(|i| f32::from(i) * 0.25).collect();
        let node = GraphId::try_from_components(2, 100, 5).unwrap();
        let other = GraphId::try_from_components(2, 100, 6).unwrap();
        let json = file(&serde_json::json!([
            approach(1 << 25 | 2, node.value(), 3, &s),
            approach(1 << 25 | 3, other.value(), 0, &[1.0; 11]),
            approach(1 << 25 | 4, node.value(), 1, &[0.0; 11]),
        ]));
        let scales = ControlScales::from_json(&json).unwrap();
        assert_eq!(scales.len(), 3);
        assert!(!scales.is_empty());
        assert_eq!(scales.tile_build_id(), 7);
        assert!(scales.keys.windows(2).all(|w| w[0] < w[1]));
        // The key is the end node and the opposing index: two approaches at one node differ.
        let i = scales.keys.binary_search(&key_of(node, 3)).unwrap();
        assert_eq!(scales.scales[i], s.as_slice());
        let j = scales.keys.binary_search(&key_of(node, 1)).unwrap();
        assert_eq!(scales.scales[j], [0.0; 11]);
        assert!(scales.keys.binary_search(&key_of(node, 0)).is_err());
        // An empty list is a valid file.
        assert!(
            ControlScales::from_json(&file(&serde_json::json!([])))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn rejects_bad_files() {
        let node = GraphId::try_from_components(2, 100, 5).unwrap().value();
        let err = |json: &str| ControlScales::from_json(json).unwrap_err();
        let one = |scales: &[f32]| file(&serde_json::json!([approach(9, node, 0, scales)]));
        assert!(matches!(
            err(&one(&[1.0; 10])),
            ControlScalesError::ScaleCount { count: 10, .. }
        ));
        let mut high = [1.0; 11];
        high[4] = 4.5;
        assert!(matches!(
            err(&one(&high)),
            ControlScalesError::Scale {
                slot: "weekday_evening",
                ..
            }
        ));
        let mut negative = [1.0; 11];
        negative[10] = -0.1;
        assert!(matches!(
            err(&one(&negative)),
            ControlScalesError::Scale {
                slot: "untimed",
                ..
            }
        ));
        // The largest scale and 0 are allowed.
        let mut edges = [0.0; 11];
        edges[0] = MAX_SCALE;
        assert!(ControlScales::from_json(&one(&edges)).is_ok());
        // The same approach twice.
        let twice = file(&serde_json::json!([
            approach(9, node, 2, &[1.0; 11]),
            approach(10, node, 2, &[0.5; 11]),
        ]));
        assert!(matches!(
            err(&twice),
            ControlScalesError::Duplicate {
                opposing_local_index: 2,
                ..
            }
        ));
        // Format, version, slots, unknown keys, and graph IDs.
        let mut v: serde_json::Value = serde_json::from_str(&one(&[1.0; 11])).unwrap();
        let with = |key: &str, value: serde_json::Value| {
            let mut v = v.clone();
            v[key] = value;
            v.to_string()
        };
        assert!(matches!(
            err(&with("format", "valinor_speed_profile".into())),
            ControlScalesError::Format(_)
        ));
        assert!(matches!(
            err(&with("version", 2.into())),
            ControlScalesError::Version(2)
        ));
        let mut slots = SLOT_NAMES.map(str::to_owned).to_vec();
        slots.swap(0, 5);
        assert!(matches!(
            err(&with("slots", slots.into())),
            ControlScalesError::Slots(_)
        ));
        assert!(matches!(
            err(&with("tile_build", 7.into())),
            ControlScalesError::Json(_)
        ));
        v["approaches"][0]["scale"] = serde_json::json!([1.0]);
        assert!(matches!(err(&v.to_string()), ControlScalesError::Json(_)));
        let bad_id = file(&serde_json::json!([approach(
            u64::MAX,
            node,
            0,
            &[1.0; 11]
        )]));
        assert!(matches!(
            err(&bad_id),
            ControlScalesError::GraphIdBits { .. }
        ));
        let invalid = file(&serde_json::json!([approach(
            0x3fff_ffff_ffff,
            node,
            0,
            &[1.0; 11]
        )]));
        assert!(matches!(err(&invalid), ControlScalesError::GraphId { .. }));
        assert!(matches!(
            ControlScales::read(Path::new("/nonexistent/scales.json")).unwrap_err(),
            ControlScalesError::Io { .. }
        ));
    }
}
