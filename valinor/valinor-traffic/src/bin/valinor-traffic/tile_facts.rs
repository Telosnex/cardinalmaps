//! Facts about edges read from the tiles, shared by the subcommands that fit and write the
//! separated model, so the fit and the tiles it is applied to see edges the same way.

use valhalla_graphtile::graph_tile::{DirectedEdge, GraphTile, NodeInfo};
use valhalla_graphtile::tile_provider::{DirectoryGraphTileProvider, GraphTileProvider};
use valhalla_graphtile::{Access, RoadClass};
use valinor_traffic::separated::Signal;

/// Turns within this many degrees of straight ahead continue the road rather than cross it.
const CONTINUATION_DEG: f64 = 30.0;

/// The absolute difference between two headings, in degrees (0 to 180).
fn heading_diff(a: f64, b: f64) -> f64 {
    ((a - b + 540.0) % 360.0 - 180.0).abs()
}

/// Whether a road crossing at an edge's end node is secondary or bigger: any drivable road
/// edge leaving that node, on its own hierarchy level or (through the node's transitions) the
/// same intersection on another level, other than the way back and edges within
/// [`CONTINUATION_DEG`] of straight ahead. Headings come from each node's local edges.
///
/// Other levels matter: tiles keep primary and trunk roads on one level and secondary and
/// tertiary on another, so a primary road's crossing secondary is only seen there.
pub(crate) fn crosses_major(edge: &DirectedEdge, input: &DirectoryGraphTileProvider) -> bool {
    let end = edge.end_node_id();
    let Ok(tile) = input.get_handle_for_tile_containing(end) else {
        return false;
    };
    let Ok(node) = tile.get_node(end) else {
        return false;
    };
    let back_index = edge.opposing_local_index();
    let Some(back) = node.heading(back_index).map(f64::from) else {
        return false;
    };
    let ahead = (back + 180.0) % 360.0;
    let major = |e: &DirectedEdge, heading: Option<u16>| {
        let Some(h) = heading.map(f64::from) else {
            return false;
        };
        !e.is_shortcut()
            && e.is_road()
            && (e.forward_access().contains(Access::Auto)
                || e.reverse_access().contains(Access::Auto))
            && heading_diff(h, ahead) > CONTINUATION_DEG
            && heading_diff(h, back) > CONTINUATION_DEG
            && e.classification() <= RoadClass::Secondary
    };
    let first = node.edge_index() as usize;
    let own = (first..first + usize::from(node.edge_count())).any(|j| {
        tile.directed_edges().get(j).is_some_and(|e| {
            e.local_edge_index() != back_index && major(e, node.heading(e.local_edge_index()))
        })
    });
    own || tile.get_transitions(node).iter().any(|t| {
        let other = t.corresponding_end_node_id();
        let Ok(other_tile) = input.get_handle_for_tile_containing(other) else {
            return false;
        };
        let Ok(other_node) = other_tile.get_node(other) else {
            return false;
        };
        let first = other_node.edge_index() as usize;
        (first..first + usize::from(other_node.edge_count())).any(|j| {
            other_tile
                .directed_edges()
                .get(j)
                .is_some_and(|e| major(e, other_node.heading(e.local_edge_index())))
        })
    })
}

/// Whether an edge or its end node has a traffic signal, looking the node up in `input`.
pub(crate) fn signal_at_end(edge: &DirectedEdge, input: &DirectoryGraphTileProvider) -> bool {
    edge.has_traffic_signal() || node_signal_at_end(edge, input)
}

/// Whether an edge's end node itself has a traffic signal: where auto costing charges its
/// own light time, which a signal tagged only on the edge doesn't get.
pub(crate) fn node_signal_at_end(edge: &DirectedEdge, input: &DirectoryGraphTileProvider) -> bool {
    let end = edge.end_node_id();
    input
        .get_handle_for_tile_containing(end)
        .ok()
        .and_then(|t| t.get_node(end).ok().map(NodeInfo::is_traffic_signal))
        .unwrap_or(false)
}

/// What the separated model needs about the edge a car carries straight on to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct NextEdge {
    pub length_m: f64,
    /// The signal at its end, if any.
    pub signal: Option<Signal>,
}

/// The drivable road edge leaving an edge's end node closest to straight ahead, within
/// [`CONTINUATION_DEG`], on the node's own level (not the way back, not a shortcut).
pub(crate) fn straight_next(
    edge: &DirectedEdge,
    input: &DirectoryGraphTileProvider,
) -> Option<NextEdge> {
    let end = edge.end_node_id();
    let tile = input.get_handle_for_tile_containing(end).ok()?;
    let node = tile.get_node(end).ok()?;
    let back_index = edge.opposing_local_index();
    let back = f64::from(node.heading(back_index)?);
    let ahead = (back + 180.0) % 360.0;
    let first = node.edge_index() as usize;
    let mut best: Option<(f64, &DirectedEdge)> = None;
    for j in first..first + usize::from(node.edge_count()) {
        let Some(e) = tile.directed_edges().get(j) else {
            continue;
        };
        if e.is_shortcut()
            || !e.is_road()
            || e.local_edge_index() == back_index
            || !e.forward_access().contains(Access::Auto)
        {
            continue;
        }
        let Some(h) = node.heading(e.local_edge_index()) else {
            continue;
        };
        let turn = heading_diff(f64::from(h), ahead);
        if turn <= CONTINUATION_DEG && best.is_none_or(|(t, _)| turn < t) {
            best = Some((turn, e));
        }
    }
    let (_, e) = best?;
    Some(NextEdge {
        length_m: f64::from(e.length()),
        signal: signal_at_end(e, input).then(|| Signal {
            crosses_major: crosses_major(e, input),
            costing_charges: node_signal_at_end(e, input),
        }),
    })
}
