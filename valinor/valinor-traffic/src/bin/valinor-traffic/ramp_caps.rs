//! `write-separated --ramp-ratio-cap`: motorway ramps slowed with the mainline they connect.
//!
//! Ramps get no speeds of their own (no bus measures one, and the separated model's classes
//! are ordinary roads), so they keep their default speed in every hour. Next to a mainline
//! the motorway model slows at the peak, a ramp at its default can then be faster than the
//! motorway it leaves or joins, and routes take long ramps and collector lanes to pass it.
//! This is no model of ramp delay, only a bound: a ramp's speed over its default is never
//! above the congestion ratio (speed over car free flow, at most 1) of the mainline motorway it
//! connects to, by bin.
//!
//! A ramp connects to the mainline edges leaving either of its nodes (past a diverge, or after
//! a merge); where there are several, the slowest bounds it. A ramp in the middle of a chain of
//! ramps, with no mainline at either node, takes the bound of the nearest ramps that have one
//! (sharing a node, up to [`MAX_HOPS`] ramps away), the slowest where there are several.

use std::collections::HashMap;

use anyhow::bail;
use valhalla_graphtile::graph_tile::{DirectedEdge, GraphTile};
use valhalla_graphtile::tile_provider::{DirectoryGraphTileProvider, GraphTileProvider as _};
use valhalla_graphtile::{Access, GraphId, RoadClass, RoadUse};
use valinor_traffic::motorway::is_mainline;
use valinor_traffic::time_bin::TimeBin;

use crate::write_speeds::Bbox;

/// How many ramps away a bound is carried along a chain of ramps.
pub(crate) const MAX_HOPS: usize = 10;

/// A congestion ratio by bin.
pub(crate) type Ratios = [f64; TimeBin::COUNT];

/// Whether an edge is a drivable motorway ramp: road class motorway, use ramp.
#[inline]
pub(crate) fn is_motorway_ramp(edge: &DirectedEdge) -> bool {
    edge.classification() == RoadClass::Motorway
        && matches!(edge.road_use(), Ok(RoadUse::Ramp))
        && !edge.is_shortcut()
        && edge.forward_access().contains(Access::Auto)
        && edge.speed() > 0
}

/// The elementwise minimum of two bounds.
fn min_ratios(a: &Ratios, b: &Ratios) -> Ratios {
    std::array::from_fn(|i| a[i].min(b[i]))
}

/// What each motorway ramp starting inside `area` is bounded by: per ramp edge ID, the ratio by
/// bin (at most 1), from `mainline_ratio` (an edge's speed over its car free flow, by bin) of
/// the mainline edges it connects to. Ramps with nothing within [`MAX_HOPS`] are absent.
pub(crate) fn ramp_bounds(
    input: &DirectoryGraphTileProvider,
    area: &Bbox,
    mainline_ratio: impl Fn(u64, &DirectedEdge) -> Ratios,
) -> anyhow::Result<(HashMap<u64, Ratios>, u64)> {
    // Every ramp: (edge, start node, end node).
    let mut ramps: Vec<(u64, u64, u64)> = Vec::new();
    for id in input.tile_ids()? {
        let tile = input.get_handle_for_tile_containing(id)?;
        let sw = tile.header().sw_corner();
        for (n, node) in tile.nodes().iter().enumerate() {
            let c = node.coordinate_f64(sw);
            if !area.contains((c.x, c.y)) {
                continue;
            }
            let node_id = id.with_feature_index(n as u64)?.value();
            let first = node.edge_index() as usize;
            for i in first..first + usize::from(node.edge_count()) {
                let Some(edge) = tile.directed_edges().get(i) else {
                    bail!("node edge index {i} out of range");
                };
                if is_motorway_ramp(edge) {
                    ramps.push((
                        id.with_feature_index(i as u64)?.value(),
                        node_id,
                        edge.end_node_id().value(),
                    ));
                }
            }
        }
    }
    // The bound at each ramp node from the mainline edges leaving it.
    let mut at_node: HashMap<u64, Option<Ratios>> = HashMap::new();
    let mut node_bound = |node: u64| -> anyhow::Result<Option<Ratios>> {
        if let Some(b) = at_node.get(&node) {
            return Ok(*b);
        }
        let id = GraphId::try_from_id(node)?;
        let tile = input.get_handle_for_tile_containing(id)?;
        let info = tile.get_node(id)?;
        let base = tile.header().graph_id();
        let first = info.edge_index() as usize;
        let mut bound: Option<Ratios> = None;
        for i in first..first + usize::from(info.edge_count()) {
            let Some(edge) = tile.directed_edges().get(i) else {
                bail!("node edge index {i} out of range");
            };
            if is_mainline(edge)
                && !edge.is_shortcut()
                && edge.forward_access().contains(Access::Auto)
                && edge.speed() > 0
            {
                let r = mainline_ratio(base.with_feature_index(i as u64)?.value(), edge);
                bound = Some(bound.map_or(r, |b| min_ratios(&b, &r)));
            }
        }
        at_node.insert(node, bound);
        Ok(bound)
    };
    let mut bounds: Vec<Option<Ratios>> = Vec::with_capacity(ramps.len());
    for &(_, start, end) in &ramps {
        bounds.push(match (node_bound(start)?, node_bound(end)?) {
            (Some(a), Some(b)) => Some(min_ratios(&a, &b)),
            (a, b) => a.or(b),
        });
    }
    // Along chains: ramps sharing a node.
    let mut by_node: HashMap<u64, Vec<usize>> = HashMap::new();
    for (k, &(_, start, end)) in ramps.iter().enumerate() {
        by_node.entry(start).or_default().push(k);
        by_node.entry(end).or_default().push(k);
    }
    for _ in 0..MAX_HOPS {
        let mut next = bounds.clone();
        let mut changed = false;
        for (k, &(_, start, end)) in ramps.iter().enumerate() {
            if bounds[k].is_some() {
                continue;
            }
            for j in by_node[&start].iter().chain(&by_node[&end]) {
                if let Some(b) = bounds[*j] {
                    next[k] = Some(next[k].map_or(b, |n| min_ratios(&n, &b)));
                    changed = true;
                }
            }
        }
        bounds = next;
        if !changed {
            break;
        }
    }
    let unbounded = bounds.iter().filter(|b| b.is_none()).count() as u64;
    let out = ramps
        .iter()
        .zip(bounds)
        .filter_map(|(&(e, _, _), b)| b.map(|b| (e, b.map(|r| r.min(1.0)))))
        .collect();
    Ok((out, unbounded))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_take_the_slowest() {
        let mut a = [1.0; TimeBin::COUNT];
        let mut b = [1.0; TimeBin::COUNT];
        a[3] = 0.5;
        b[3] = 0.7;
        b[4] = 0.6;
        let m = min_ratios(&a, &b);
        assert!((m[3] - 0.5).abs() < 1e-12 && (m[4] - 0.6).abs() < 1e-12);
        assert!((m[0] - 1.0).abs() < 1e-12);
    }
}
