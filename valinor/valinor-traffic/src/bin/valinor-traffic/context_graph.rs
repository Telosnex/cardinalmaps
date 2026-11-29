//! The tiles' road graph in memory, for context features (`valinor_traffic::street`): every
//! edge a car (either way) or a bus can use, not shortcuts or rail, with hierarchy levels
//! merged through node transitions.

use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::path::Path;

use anyhow::{Context, anyhow};
use valhalla_graphtile::graph_tile::{DirectedEdge, GraphTile};
use valhalla_graphtile::tile_provider::{DirectoryGraphTileProvider, GraphTileProvider};
use valhalla_graphtile::{Access, GraphId, RoadClass, RoadUse};
use valinor_traffic::point_index::local_offset_m;
use valinor_traffic::street::{StreetEdge, StreetGraph, merge_levels};

/// The graph, with each edge's ID and class.
pub(crate) struct TileGraph {
    pub graph: StreetGraph,
    /// Per graph edge: its `GraphId` value.
    pub edge_ids: Vec<u64>,
    pub classes: Vec<RoadClass>,
    /// Graph edge index by `GraphId` value.
    pub index: HashMap<u64, u32>,
}

/// Whether an edge belongs in the graph: what a car (either way) or a bus can use, as
/// `eval/propagation/graph_dump` kept, less service roads nobody may drive.
fn kept(e: &DirectedEdge) -> bool {
    let car =
        e.forward_access().contains(Access::Auto) || e.reverse_access().contains(Access::Auto);
    let bus = matches!(e.road_use(), Ok(RoadUse::Bus)) || e.forward_access().contains(Access::Bus);
    !e.is_shortcut() && !matches!(e.road_use(), Ok(RoadUse::Rail)) && (car || bus)
}

/// A street a window can run along: what `write-separated` gives speeds.
fn street(e: &DirectedEdge) -> bool {
    !e.is_shortcut() && e.is_road() && e.forward_access().contains(Access::Auto) && e.speed() > 0
}

/// A road arm of its start node, as the study counted them (`prep_region.py`'s `road`).
fn arm(e: &DirectedEdge) -> bool {
    let car =
        e.forward_access().contains(Access::Auto) || e.reverse_access().contains(Access::Auto);
    car && !e.is_shortcut()
        && matches!(
            e.road_use(),
            Ok(RoadUse::Road
                | RoadUse::Ramp
                | RoadUse::TurnChannel
                | RoadUse::LivingStreet
                | RoadUse::CulDeSac)
        )
}

/// The heading from `a` to `b`, degrees clockwise from north (0 if they coincide).
fn bearing(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = local_offset_m(a.0, a.1, b.0, b.1);
    if dx == 0.0 && dy == 0.0 {
        return 0.0;
    }
    dx.atan2(dy).to_degrees().rem_euclid(360.0)
}

/// An edge as read, before nodes are merged and opposing edges resolved.
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent facts about an edge"
)]
struct RawEdge {
    id: u64,
    start: u32,
    end: Option<u32>,
    /// The opposing edge's position among all the tile set's directed edges.
    opposing: Option<usize>,
    length_m: f64,
    kph: f64,
    signal_at_end: bool,
    turn_lanes: bool,
    depart_deg: Option<f64>,
    arrive_deg: Option<f64>,
    street: bool,
    arm: bool,
    class: RoadClass,
}

/// Reads every tile's nodes and kept edges into a [`TileGraph`].
#[expect(
    clippy::too_many_lines,
    reason = "one pass over the tiles, then one over the edges"
)]
pub(crate) fn build(tiles: &Path) -> anyhow::Result<TileGraph> {
    let cache = NonZeroUsize::new(256).unwrap_or(NonZeroUsize::MIN);
    let provider = DirectoryGraphTileProvider::new(tiles.to_owned(), cache);
    let ids = provider.tile_ids()?;
    // Each tile's first node and first directed edge among all of them.
    let mut node_base: HashMap<u64, usize> = HashMap::new();
    let mut edge_base: HashMap<u64, usize> = HashMap::new();
    let (mut nodes_total, mut edges_total) = (0usize, 0usize);
    for &id in &ids {
        let t = provider.get_handle_for_tile_containing(id)?;
        node_base.insert(id.tile_base_id().value(), nodes_total);
        edge_base.insert(id.tile_base_id().value(), edges_total);
        nodes_total += t.nodes().len();
        edges_total += t.directed_edges().len();
    }
    let node_of = |g: GraphId| -> Option<u32> {
        let base = node_base.get(&g.tile_base_id().value())?;
        u32::try_from(base + usize::try_from(g.feature_index()).ok()?).ok()
    };
    let mut coords = vec![(f64::NAN, f64::NAN); nodes_total];
    let mut transitions: Vec<(u32, u32)> = Vec::new();
    let mut raw: Vec<RawEdge> = Vec::new();
    let mut kept_at: Vec<u32> = vec![u32::MAX; edges_total];
    for &id in &ids {
        let t = provider.get_handle_for_tile_containing(id)?;
        let sw = t.header().sw_corner();
        let nb = node_base[&id.tile_base_id().value()];
        let eb = edge_base[&id.tile_base_id().value()];
        for (ni, node) in t.nodes().iter().enumerate() {
            let n = u32::try_from(nb + ni).context("too many nodes")?;
            let c = node.coordinate_f64(sw);
            coords[n as usize] = (c.x, c.y);
            for tr in t.get_transitions(node) {
                if let Some(o) = node_of(tr.corresponding_end_node_id()) {
                    transitions.push((n, o));
                }
            }
            let first = node.edge_index() as usize;
            for i in first..first + usize::from(node.edge_count()) {
                let e = t
                    .directed_edges()
                    .get(i)
                    .ok_or_else(|| anyhow!("node edge index {i} out of range in {id}"))?;
                if !kept(e) {
                    continue;
                }
                let end_id = e.end_node_id();
                let end = node_of(end_id);
                // The end node, for its signal, the arriving heading, and the opposing edge.
                let end_info = provider
                    .get_handle_for_tile_containing(end_id)
                    .ok()
                    .and_then(|et| {
                        let en = et.get_node(end_id).ok()?;
                        let base = edge_base.get(&end_id.tile_base_id().value())?;
                        Some((
                            en.is_traffic_signal(),
                            en.heading(e.opposing_local_index()).map(f64::from),
                            base + en.edge_index() as usize + e.opposing_edge_index() as usize,
                        ))
                    });
                kept_at[eb + i] = u32::try_from(raw.len()).context("too many edges")?;
                raw.push(RawEdge {
                    id: id.with_feature_index(i as u64)?.value(),
                    start: n,
                    end,
                    opposing: end_info.map(|x| x.2),
                    length_m: f64::from(e.length()),
                    kph: f64::from(e.speed()),
                    signal_at_end: e.has_traffic_signal() || end_info.is_some_and(|x| x.0),
                    turn_lanes: e.has_turn_lanes(),
                    depart_deg: node.heading(e.local_edge_index()).map(f64::from),
                    // The way back leaves the end node at this heading; arriving is opposite.
                    arrive_deg: end_info.and_then(|x| x.1).map(|h| (h + 180.0) % 360.0),
                    street: street(e),
                    arm: arm(e),
                    class: e.classification(),
                });
            }
        }
    }
    let canon = merge_levels(nodes_total, &transitions);
    let merged = canon.iter().map(|&c| c as usize + 1).max().unwrap_or(0);
    let mut nodes = vec![(f64::NAN, f64::NAN); merged];
    for (i, &c) in canon.iter().enumerate() {
        nodes[c as usize] = coords[i];
    }
    let mut edge_ids = Vec::with_capacity(raw.len());
    let mut classes = Vec::with_capacity(raw.len());
    let mut edges = Vec::with_capacity(raw.len());
    let (mut fallback_depart, mut fallback_arrive) = (0u64, 0u64);
    for r in &raw {
        let start = canon[r.start as usize];
        let end = r.end.map(|e| canon[e as usize]);
        let line = end.map(|e| bearing(nodes[start as usize], nodes[e as usize]));
        let depart_deg = r.depart_deg.unwrap_or_else(|| {
            fallback_depart += 1;
            line.unwrap_or(0.0)
        });
        let arrive_deg = r.arrive_deg.unwrap_or_else(|| {
            fallback_arrive += 1;
            line.unwrap_or(0.0)
        });
        edge_ids.push(r.id);
        classes.push(r.class);
        edges.push(StreetEdge {
            start,
            end,
            opposing: r
                .opposing
                .and_then(|o| kept_at.get(o).copied())
                .filter(|&k| k != u32::MAX),
            length_m: r.length_m,
            kph: r.kph,
            signal_at_end: r.signal_at_end,
            turn_lanes: r.turn_lanes,
            depart_deg,
            arrive_deg,
            street: r.street,
            arm: r.arm,
        });
    }
    tracing::info!(
        "{} tiles: {nodes_total} nodes ({merged} once levels are merged), {} of {edges_total} \
         directed edges kept; headings from the node line: {fallback_depart} departing, \
         {fallback_arrive} arriving",
        ids.len(),
        edges.len()
    );
    let index = edge_ids
        .iter()
        .enumerate()
        .map(|(i, &id)| u32::try_from(i).map(|i| (id, i)))
        .collect::<Result<_, _>>()?;
    Ok(TileGraph {
        graph: StreetGraph::new(nodes, edges)?,
        edge_ids,
        classes,
        index,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn andorra_graph_is_consistent() {
        let tiles = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../valhalla-graphtile/fixtures/andorra-tiles");
        let g = build(&tiles).expect("graph");
        let edges = g.graph.edges();
        assert!(edges.len() > 1000, "{}", edges.len());
        assert_eq!(g.edge_ids.len(), edges.len());
        // Opposing edges pair up, run between the same merged nodes, and are as long.
        let mut paired = 0;
        for (i, e) in edges.iter().enumerate() {
            let Some(o) = e.opposing else { continue };
            let oe = &edges[o as usize];
            assert_eq!(oe.opposing, Some(u32::try_from(i).expect("small")));
            assert_eq!(oe.start, e.end.expect("an opposing edge has an end"));
            assert_eq!(Some(oe.start), e.end);
            assert!((oe.length_m - e.length_m).abs() < 1e-9);
            // Arriving is the reverse of the opposing edge's departure.
            assert!(
                valinor_traffic::street::heading_diff(e.arrive_deg, oe.depart_deg + 180.0).abs()
                    < 1e-9
            );
            paired += 1;
        }
        assert!(paired > edges.len() / 2, "{paired}");
        // Every street edge's window is at least itself, and windows mostly reach further.
        let longer = (0..u32::try_from(edges.len()).expect("small"))
            .filter(|&i| edges[i as usize].street)
            .filter(|&i| g.graph.window(i, 150.0).pieces.len() > 1)
            .count();
        assert!(longer > 100, "{longer}");
        assert!(g.graph.intersections().count() > 100);
    }
}
