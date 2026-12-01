//! What the measurement reads of the routing graph: an edge's length, default speed, and
//! reportable class, where it is, how near it comes to a point, and the control at its end.
//!
//! [`Graph`] is a trait so that the measurement's state machine can be tested on a graph made
//! up in the test; [`Tiles`] answers it from the offline router's tiles.

use valhalla_graphtile::GraphId;
use valhalla_graphtile::graph_reader::shape;
use valhalla_graphtile::graph_tile::{GraphTile, NodeInfo};
use valhalla_graphtile::midgard::PointLL;
use valhalla_graphtile::tile_provider::GraphTileProvider;
use valinor_sif::control_delay::{self, controlled_movement};
use valinor_trace_report::{
    Cell, CellSize, Control, DistrictIndex, Movement, RoadClass, TileId, reportable_class,
};

/// Where something is, as rows are reported: its 0.25° tile and the district of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct Place {
    pub(crate) tile: TileId,
    pub(crate) district: DistrictIndex,
}

impl Place {
    /// The place of a point, or none off the grid.
    pub(crate) fn of(lon: f64, lat: f64) -> Option<Self> {
        match Cell::containing(lon, lat, CellSize::District).ok()? {
            Cell::District(tile, district) => Some(Self { tile, district }),
            Cell::Tile(_) => None,
        }
    }

    /// The place of a node of `tile`.
    pub(crate) fn of_node<T: GraphTile>(tile: &T, node: &NodeInfo) -> Option<Self> {
        let at = node.coordinate_f64(tile.header().sw_corner());
        Self::of(at.x, at.y)
    }
}

/// What the measurement needs of an edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct EdgeFacts {
    /// The edge's length in its tile.
    pub(crate) metres: f64,
    /// The edge's default speed in its tile (`DirectedEdge::speed`); 0 for none.
    pub(crate) default_kph: u8,
    /// The class the edge is reported under, or none if it isn't reported
    /// ([`reportable_class`]).
    pub(crate) class: Option<RoadClass>,
}

/// The control at the end of an edge, for a car going on to the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ControlAt {
    pub(crate) control: Control,
    /// What the car did there; none for a U-turn, which isn't reported.
    pub(crate) movement: Option<Movement>,
    /// Where the control is: the node's place.
    pub(crate) place: Place,
}

/// The routing graph, as the measurement reads it.
pub(crate) trait Graph {
    /// An edge's facts, or none if its tile can't be read.
    fn edge(&self, id: GraphId) -> Option<EdgeFacts>;

    /// Where an edge is: the place of its start node, as costing places edges.
    /// None if its tile can't be read, or the node is off the grid.
    fn place(&self, id: GraphId) -> Option<Place>;

    /// How near, in metres, any part of an edge's shape comes to the point at `lng`, `lat`;
    /// none if its tile can't be read.
    fn distance(&self, id: GraphId, lng: f64, lat: f64) -> Option<f64>;

    /// The control at the end of `from` for a car going on to `to`, classified as costing
    /// classifies it ([`controlled_movement`]); none if the node isn't controlled for the
    /// approach, or its tiles can't be read.
    fn control(&self, from: GraphId, to: GraphId) -> Option<ControlAt>;
}

/// [`Graph`] over a tile provider: the offline router's tiles.
pub(crate) struct Tiles<P>(pub(crate) P);

impl<P: GraphTileProvider> Graph for Tiles<P> {
    fn edge(&self, id: GraphId) -> Option<EdgeFacts> {
        self.0
            .with_tile_containing(id, |tile| {
                tile.get_directed_edge(id).ok().map(|edge| EdgeFacts {
                    metres: f64::from(edge.length()),
                    default_kph: edge.speed(),
                    class: reportable_class(edge),
                })
            })
            .ok()
            .flatten()
    }

    fn place(&self, id: GraphId) -> Option<Place> {
        self.0
            .with_tile_containing(id, |tile| {
                // Edges are stored by start node, in node order, so the start node is the last
                // node whose first edge is at or before this one (as costing finds it).
                let index = u32::try_from(id.feature_index()).ok()?;
                let nodes = tile.nodes();
                let node = nodes
                    .get(
                        nodes
                            .partition_point(|n| n.edge_index() <= index)
                            .checked_sub(1)?,
                    )
                    .filter(|n| index < n.edge_index() + u32::from(n.edge_count()))?;
                Place::of_node(tile, node)
            })
            .ok()
            .flatten()
    }

    fn distance(&self, id: GraphId, lng: f64, lat: f64) -> Option<f64> {
        self.0
            .with_tile_containing(id, |tile| {
                let edge = tile.get_directed_edge(id).ok()?;
                let line = shape(&tile.get_edge_info(edge).ok()?).ok()?;
                PointLL::new(lng, lat)
                    .closest_point(&line)
                    .map(|(_, metres, _)| metres)
            })
            .ok()
            .flatten()
    }

    fn control(&self, from: GraphId, to: GraphId) -> Option<ControlAt> {
        let provider = &self.0;
        let approach = provider
            .with_tile_containing(from, |tile| tile.get_directed_edge(from).ok().cloned())
            .ok()??;
        let out_idx = provider
            .with_tile_containing(to, |tile| {
                tile.get_directed_edge(to)
                    .ok()
                    .map(|edge| edge.local_edge_index())
            })
            .ok()??;
        let node_id = approach.end_node_id();
        provider
            .with_tile_containing(node_id, |tile| {
                let node = tile.get_node(node_id).ok()?;
                let classified =
                    controlled_movement(provider, tile, node, &approach, out_idx).ok()??;
                Some(ControlAt {
                    control: match classified.control {
                        control_delay::Control::Signal => Control::Signal,
                        control_delay::Control::StopSign => Control::StopSign,
                    },
                    movement: match classified.movement {
                        control_delay::Movement::Straight => Some(Movement::Straight),
                        control_delay::Movement::Right => Some(Movement::Right),
                        control_delay::Movement::Left => Some(Movement::Left),
                        control_delay::Movement::Reverse => None,
                    },
                    place: Place::of_node(tile, node)?,
                })
            })
            .ok()
            .flatten()
    }
}
