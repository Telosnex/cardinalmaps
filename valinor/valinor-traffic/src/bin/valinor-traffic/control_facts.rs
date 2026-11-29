//! `control-facts`: how auto costing's `valinor_control_delays` classifies each controlled
//! node a bus shape passes (see `valinor_sif::control_delay`), for fitting the delay table on
//! bus stretches and for taking fitted delays back out of bus times.
//!
//! For every row of `match-shapes`' `shape_edges.csv` whose edge ends at a traffic signal or a
//! stop sign, the movement onto the shape's next edge, classified by
//! [`controlled_movement`] exactly as costing classifies a car's transition.
//! The movement is `end` where the shape ends or its matched path breaks after the edge,
//! and `unknown` where the next edge doesn't leave the approach's end node
//! (on its level or another).
//!
//! Writes `shape_id,seq,edge_id,next_edge_id,control,approach,movement,turn_deg,
//! approach_class,crosses_major,peer`, where `peer` is whether a road of the approach's class
//! crosses it, and `crosses_major` is the separated model's older crossing
//! class (`tile_facts::crosses_major`), kept for comparing groupings.

use std::fs::File;
use std::io::{BufWriter, Write as _};
use std::num::NonZeroUsize;
use std::path::Path;

use anyhow::Context;
use serde::Deserialize;
use valhalla_graphtile::graph_tile::{DirectedEdge, GraphTile, NodeInfo, NodeTransition};
use valhalla_graphtile::tile_provider::{DirectoryGraphTileProvider, GraphTileProvider};
use valhalla_graphtile::{Access, GraphId};
use valinor_sif::control_delay::{Approach, Control, Movement, controlled_movement, turn_degree};

use crate::tile_facts::crosses_major;

#[derive(Deserialize)]
struct EdgeRow {
    shape_id: String,
    seq: u32,
    edge_id: u64,
    discontinuity_after: bool,
    piece: u32,
}

/// An edge from the tiles, copied out.
fn edge(input: &DirectoryGraphTileProvider, id: u64) -> Option<(GraphId, DirectedEdge)> {
    let id = GraphId::try_from_id(id).ok()?;
    let tile = input.get_handle_for_tile_containing(id).ok()?;
    let e = tile.get_directed_edge(id).ok()?.clone();
    Some((id, e))
}

/// Whether a road of the approach's own class crosses it at its end node's own level
/// (not the way back, not within 30 degrees of straight ahead): for trying a three-way grouping.
fn peer_crosses<T: GraphTile>(tile: &T, node: &NodeInfo, approach: &DirectedEdge) -> bool {
    let back_idx = approach.opposing_local_index();
    let Some(back) = node.heading(back_idx).map(u32::from) else {
        return false;
    };
    let ahead = (back + 180) % 360;
    tile.get_outbound_edges_from_node(node).iter().any(|e| {
        let Some(h) = node.heading(e.local_edge_index()).map(u32::from) else {
            return false;
        };
        let d = (h + 360 - ahead) % 360;
        let d = if d > 180 { 360 - d } else { d };
        !e.is_shortcut()
            && e.is_road()
            && e.local_edge_index() != back_idx
            && (e.forward_access().contains(Access::Auto)
                || e.reverse_access().contains(Access::Auto))
            && e.classification() == approach.classification()
            && d > 30
    })
}

/// Whether `next` leaves the node `approach` ends at, on the node's level or, through its
/// transitions, another.
fn leaves_end_node(
    input: &DirectoryGraphTileProvider,
    approach: &DirectedEdge,
    next: GraphId,
) -> bool {
    let end = approach.end_node_id();
    let leaves = |node_id: GraphId| {
        let Ok(tile) = input.get_handle_for_tile_containing(node_id) else {
            return (false, Vec::new());
        };
        let Ok(node) = tile.get_node(node_id) else {
            return (false, Vec::new());
        };
        let first = u64::from(node.edge_index());
        let count = u64::from(node.edge_count());
        let here = next.tile_base_id() == node_id.tile_base_id()
            && (first..first + count).contains(&next.feature_index());
        let others = tile
            .get_transitions(node)
            .iter()
            .map(NodeTransition::corresponding_end_node_id)
            .collect();
        (here, others)
    };
    let (here, others) = leaves(end);
    here || others.into_iter().any(|n| leaves(n).0)
}

const fn control_name(c: Control) -> &'static str {
    match c {
        Control::Signal => "signal",
        Control::StopSign => "stop_sign",
    }
}

const fn approach_name(a: Approach) -> &'static str {
    match a {
        Approach::MajorAcrossMinor => "major_across_minor",
        Approach::MajorAcrossMajor => "major_across_major",
        Approach::Minor => "minor",
    }
}

const fn movement_name(m: Movement) -> &'static str {
    match m {
        Movement::Straight => "straight",
        Movement::Right => "right",
        Movement::Left => "left",
        Movement::Reverse => "reverse",
    }
}

pub(crate) fn run(tiles: &Path, shape_edges: &Path, out: &Path) -> anyhow::Result<()> {
    let mut rows: Vec<EdgeRow> = Vec::new();
    for row in csv::Reader::from_path(shape_edges)
        .with_context(|| format!("reading {}", shape_edges.display()))?
        .deserialize()
    {
        rows.push(row.with_context(|| format!("reading {}", shape_edges.display()))?);
    }
    let cache = NonZeroUsize::new(64).unwrap_or(NonZeroUsize::MIN);
    let input = DirectoryGraphTileProvider::new(tiles.to_owned(), cache);
    let mut f =
        BufWriter::new(File::create(out).with_context(|| format!("creating {}", out.display()))?);
    writeln!(
        f,
        "shape_id,seq,edge_id,next_edge_id,control,approach,movement,turn_deg,approach_class,\
         crosses_major,peer"
    )?;
    let (mut written, mut missing, mut unknown, mut ends) = (0u64, 0u64, 0u64, 0u64);
    for (i, row) in rows.iter().enumerate() {
        let Some((_, approach)) = edge(&input, row.edge_id) else {
            missing += 1;
            continue;
        };
        let end = approach.end_node_id();
        let Ok(tile) = input.get_handle_for_tile_containing(end) else {
            missing += 1;
            continue;
        };
        let Ok(node) = tile.get_node(end) else {
            missing += 1;
            continue;
        };
        // The next edge along the same piece of the matched path, if any.
        let next = rows
            .get(i + 1)
            .filter(|n| {
                n.shape_id == row.shape_id
                    && n.seq == row.seq + 1
                    && n.piece == row.piece
                    && !row.discontinuity_after
            })
            .and_then(|n| edge(&input, n.edge_id));
        let out_idx = next
            .as_ref()
            .map_or(approach.opposing_local_index(), |(_, e)| {
                e.local_edge_index()
            });
        let Some(m) = controlled_movement(&input, &tile, node, &approach, out_idx)? else {
            continue;
        };
        let (movement, turn, next_id) = match &next {
            None => {
                ends += 1;
                ("end", String::new(), String::new())
            }
            Some((id, _)) if !leaves_end_node(&input, &approach, *id) => {
                unknown += 1;
                ("unknown", String::new(), id.value().to_string())
            }
            Some((id, _)) => (
                movement_name(m.movement),
                turn_degree(node, approach.opposing_local_index(), out_idx)
                    .map_or_else(String::new, |d| d.to_string()),
                id.value().to_string(),
            ),
        };
        writeln!(
            f,
            "{},{},{},{next_id},{},{},{movement},{turn},{:?},{},{}",
            row.shape_id,
            row.seq,
            row.edge_id,
            control_name(m.control),
            approach_name(m.approach),
            approach.classification(),
            crosses_major(&approach, &input),
            peer_crosses(&tile, node, &approach),
        )?;
        written += 1;
    }
    f.flush()?;
    tracing::info!(
        "{} shape edges; {written} controlled ({ends} at a path end, {unknown} onto an edge \
         elsewhere); {missing} not in the tiles; wrote {}",
        rows.len(),
        out.display()
    );
    Ok(())
}
