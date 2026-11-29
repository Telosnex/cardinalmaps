//! A road graph in memory for per-edge context: edges between intersections with hierarchy
//! levels merged, windows along the same street, and the context features over a window or a
//! bus stretch ([`crate::context`]).
//!
//! # Nodes and levels
//!
//! Tiles keep each road class on one hierarchy level, and the same intersection has a node on
//! every level that has an edge there, linked by node transitions. [`merge_levels`] makes those
//! one node, so an edge on one level continues onto an edge on another, and an intersection's
//! arms are counted over all levels (as `tile_facts::crosses_major` looks across levels).
//!
//! # Windows
//!
//! An edge's window is the edge itself plus up to `extension_m` along the same street beyond
//! each end ([`StreetGraph::window`]): ahead, the straight-on continuation from its end
//! ([`StreetGraph::straight_next`]), and behind, the edge a car came straight on from
//! ([`StreetGraph::straight_prev`]), each in the edge's own direction of travel. "Straight on"
//! is the drivable street edge closest to straight ahead within [`CONTINUATION_DEG`], as
//! `tile_facts::straight_next` has it. A window stops early at a dead end, where no edge
//! carries straight on (a T junction from its stem), at an edge it already holds (a loop), and
//! at the extension's length, part way along an edge.
//!
//! The study fitted the context prior on bus stretches (at least 200 m along a shape), so a
//! window of about 150 m each way gives an edge a stretch-sized neighbourhood whatever its own
//! length.

use thiserror::Error;

use crate::context::RawFeatures;
use crate::point_index::{PointIndex, local_offset_m};

/// Turns within this many degrees of straight ahead continue the street (as
/// `tile_facts::CONTINUATION_DEG`).
pub const CONTINUATION_DEG: f64 = 30.0;

/// Spacing of the points along a window or stretch where neighbourhood counts are taken.
pub const SAMPLE_SPACING_M: f64 = 50.0;

/// POIs are counted within this radius of each sample point.
pub const POI_RADIUS_M: f64 = 150.0;

/// Intersections are counted within this radius.
pub const INTERSECTION_RADIUS_M: f64 = 500.0;

/// A node is an intersection with at least this many road arms.
pub const INTERSECTION_ARMS: u32 = 3;

/// The signed difference `a - b` between two headings, in degrees (-180 to 180).
#[inline]
#[must_use]
pub fn heading_diff(a: f64, b: f64) -> f64 {
    (a - b + 180.0).rem_euclid(360.0) - 180.0
}

/// The absolute turn between two headings, in degrees (0 to 180).
#[inline]
fn turn_deg(a: f64, b: f64) -> f64 {
    heading_diff(a, b).abs()
}

/// The root of `i`'s set, halving the path on the way.
fn find(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

/// For each of `n` nodes, the index of the node it is merged into, with nodes linked by
/// `transitions` (pairs of node indexes, in either direction) merged; merged nodes are
/// numbered `0..` in order of their lowest member. Transitions naming a node outside `0..n`
/// are ignored.
#[must_use]
pub fn merge_levels(n: usize, transitions: &[(u32, u32)]) -> Vec<u32> {
    let mut parent: Vec<usize> = (0..n).collect();
    for &(a, b) in transitions {
        let (a, b) = (a as usize, b as usize);
        if a >= n || b >= n {
            continue;
        }
        let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
        if ra != rb {
            // The lower index stays the root, so roots are each set's lowest member.
            parent[ra.max(rb)] = ra.min(rb);
        }
    }
    let mut number = vec![u32::MAX; n];
    let mut next = 0u32;
    let mut out = vec![0u32; n];
    for (i, slot) in out.iter_mut().enumerate() {
        let r = find(&mut parent, i);
        if number[r] == u32::MAX {
            number[r] = next;
            next += 1;
        }
        *slot = number[r];
    }
    out
}

/// What the graph knows about a directed edge.
#[derive(Clone, Copy, Debug, PartialEq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent facts about an edge"
)]
pub struct StreetEdge {
    /// Its start node (merged across levels).
    pub start: u32,
    /// Its end node, if the tile set has it.
    pub end: Option<u32>,
    /// The same road in the other direction, if any.
    pub opposing: Option<u32>,
    pub length_m: f64,
    /// The tile's default speed, km/h (0 if none).
    pub kph: f64,
    /// A traffic signal on the edge or at its end node.
    pub signal_at_end: bool,
    pub turn_lanes: bool,
    /// Heading leaving the start node, degrees clockwise from north.
    pub depart_deg: f64,
    /// Heading arriving at the end node, in the direction of travel.
    pub arrive_deg: f64,
    /// A drivable street edge a window can run along: a road (not a ramp, turn channel, or
    /// shortcut), drivable in this direction, with a default speed. `write-separated` gives
    /// these edges speeds.
    pub street: bool,
    /// Counts as a road arm of its start node: a road, ramp, turn channel, living street, or
    /// cul-de-sac, drivable in either direction (not service roads, as the study had it).
    pub arm: bool,
}

/// A part of an edge, in the window's direction of travel: from `from` to `to` (fractions of
/// its length, `0 <= from <= to <= 1`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Piece {
    pub edge: u32,
    pub from: f64,
    pub to: f64,
}

impl Piece {
    /// Whether the piece runs to the edge's end node, so what is at that node is in it.
    #[inline]
    #[must_use]
    pub fn reaches_end(&self) -> bool {
        self.to >= 1.0
    }
}

/// An edge's window: its pieces in order of travel.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Window {
    pub pieces: Vec<Piece>,
}

/// One edge of a bus stretch, for the stretch's features as the study computed them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StretchEdge {
    pub edge: u32,
    /// Its length along the stretch's shape.
    pub span_m: f64,
    /// Whether the shape's edge row has a signal at its end.
    pub signal_at_end: bool,
}

/// The graph is inconsistent.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum GraphError {
    #[error("refer to node {node} of {nodes}")]
    NodeOutOfRange { node: u32, nodes: usize },
    #[error("refer to edge {edge} of {edges} as an opposing edge")]
    EdgeOutOfRange { edge: u32, edges: usize },
    #[error("hold more than u32::MAX edges")]
    TooManyEdges,
}

/// Edges and merged nodes, with each node's edges out and in.
#[derive(Clone, Debug)]
pub struct StreetGraph {
    /// Per node: longitude, latitude.
    nodes: Vec<(f64, f64)>,
    /// Per node: whether it has at least [`INTERSECTION_ARMS`] road arms.
    intersection: Vec<bool>,
    edges: Vec<StreetEdge>,
    out_ptr: Vec<u32>,
    out_edges: Vec<u32>,
    in_ptr: Vec<u32>,
    in_edges: Vec<u32>,
}

/// Compressed adjacency: for each node, the edges whose `key` is that node.
fn adjacency(
    nodes: usize,
    keys: impl Iterator<Item = Option<u32>> + Clone,
) -> (Vec<u32>, Vec<u32>) {
    let mut ptr = vec![0u32; nodes + 1];
    for k in keys.clone().flatten() {
        ptr[k as usize + 1] += 1;
    }
    for i in 0..nodes {
        ptr[i + 1] += ptr[i];
    }
    let mut fill = ptr.clone();
    let mut out = vec![0u32; ptr[nodes] as usize];
    for (e, k) in (0u32..).zip(keys) {
        if let Some(k) = k {
            out[fill[k as usize] as usize] = e;
            fill[k as usize] += 1;
        }
    }
    (ptr, out)
}

impl StreetGraph {
    /// A graph over `nodes` (longitude, latitude; already merged across levels) and `edges`.
    ///
    /// # Errors
    ///
    /// If an edge names a node or an opposing edge that isn't there.
    pub fn new(nodes: Vec<(f64, f64)>, edges: Vec<StreetEdge>) -> Result<Self, GraphError> {
        let n = nodes.len();
        if u32::try_from(edges.len()).is_err() {
            return Err(GraphError::TooManyEdges);
        }
        for e in &edges {
            for node in std::iter::once(e.start).chain(e.end) {
                if node as usize >= n {
                    return Err(GraphError::NodeOutOfRange { node, nodes: n });
                }
            }
            if let Some(o) = e.opposing
                && o as usize >= edges.len()
            {
                return Err(GraphError::EdgeOutOfRange {
                    edge: o,
                    edges: edges.len(),
                });
            }
        }
        let mut arms = vec![0u32; n];
        for e in edges.iter().filter(|e| e.arm) {
            arms[e.start as usize] += 1;
        }
        let intersection = arms.iter().map(|&a| a >= INTERSECTION_ARMS).collect();
        let (out_ptr, out_edges) = adjacency(n, edges.iter().map(|e| Some(e.start)));
        let (in_ptr, in_edges) = adjacency(n, edges.iter().map(|e| e.end));
        Ok(Self {
            nodes,
            intersection,
            edges,
            out_ptr,
            out_edges,
            in_ptr,
            in_edges,
        })
    }

    #[inline]
    #[must_use]
    pub fn edges(&self) -> &[StreetEdge] {
        &self.edges
    }

    #[inline]
    #[must_use]
    pub fn node(&self, i: u32) -> (f64, f64) {
        self.nodes[i as usize]
    }

    /// The intersections' positions (longitude, latitude).
    pub fn intersections(&self) -> impl Iterator<Item = (f64, f64)> + '_ {
        self.nodes
            .iter()
            .zip(&self.intersection)
            .filter(|(_, i)| **i)
            .map(|(p, _)| *p)
    }

    #[must_use]
    pub fn is_intersection(&self, node: u32) -> bool {
        self.intersection[node as usize]
    }

    fn out_of(&self, node: u32) -> &[u32] {
        let n = node as usize;
        &self.out_edges[self.out_ptr[n] as usize..self.out_ptr[n + 1] as usize]
    }

    fn arriving_at(&self, node: u32) -> &[u32] {
        let n = node as usize;
        &self.in_edges[self.in_ptr[n] as usize..self.in_ptr[n + 1] as usize]
    }

    /// The street edge a car on `edge` carries straight on to at its end: closest to straight
    /// ahead within [`CONTINUATION_DEG`], not the way back (ties: the lowest edge index).
    #[must_use]
    pub fn straight_next(&self, edge: u32) -> Option<u32> {
        let e = &self.edges[edge as usize];
        let end = e.end?;
        let mut best: Option<(f64, u32)> = None;
        for &c in self.out_of(end) {
            let ce = &self.edges[c as usize];
            if !ce.street || c == edge || Some(c) == e.opposing || ce.opposing == Some(edge) {
                continue;
            }
            let t = turn_deg(ce.depart_deg, e.arrive_deg);
            if t <= CONTINUATION_DEG && best.is_none_or(|(bt, _)| t < bt) {
                best = Some((t, c));
            }
        }
        best.map(|(_, c)| c)
    }

    /// The street edge a car came straight on from onto `edge`: arriving at its start closest
    /// to its departing heading within [`CONTINUATION_DEG`], not the way back (ties: the
    /// lowest edge index).
    #[must_use]
    pub fn straight_prev(&self, edge: u32) -> Option<u32> {
        let e = &self.edges[edge as usize];
        let mut best: Option<(f64, u32)> = None;
        for &p in self.arriving_at(e.start) {
            let pe = &self.edges[p as usize];
            if !pe.street || p == edge || Some(p) == e.opposing || pe.opposing == Some(edge) {
                continue;
            }
            let t = turn_deg(e.depart_deg, pe.arrive_deg);
            if t <= CONTINUATION_DEG && best.is_none_or(|(bt, _)| t < bt) {
                best = Some((t, p));
            }
        }
        best.map(|(_, p)| p)
    }

    /// `edge` plus up to `extension_m` of the same street beyond each end (see the module
    /// documentation).
    #[must_use]
    pub fn window(&self, edge: u32, extension_m: f64) -> Window {
        let ext = extension_m.max(0.0);
        let mut held = vec![edge];
        if let Some(o) = self.edges[edge as usize].opposing {
            held.push(o);
        }
        // Whether `c` (or the same road the other way) is already in the window.
        let taken = |held: &[u32], c: u32| {
            held.contains(&c)
                || self.edges[c as usize]
                    .opposing
                    .is_some_and(|o| held.contains(&o))
        };
        let mut ahead = Vec::new();
        let (mut cur, mut left) = (edge, ext);
        while left > 0.0
            && let Some(next) = self.straight_next(cur)
            && !taken(&held, next)
        {
            let len = self.edges[next as usize].length_m;
            let take = len.min(left);
            let to = if len > 0.0 { take / len } else { 1.0 };
            ahead.push(Piece {
                edge: next,
                from: 0.0,
                to,
            });
            held.push(next);
            left -= take;
            cur = next;
        }
        let mut behind = Vec::new();
        let (mut cur, mut left) = (edge, ext);
        while left > 0.0
            && let Some(prev) = self.straight_prev(cur)
            && !taken(&held, prev)
        {
            let len = self.edges[prev as usize].length_m;
            let take = len.min(left);
            let from = if len > 0.0 { 1.0 - take / len } else { 0.0 };
            behind.push(Piece {
                edge: prev,
                from,
                to: 1.0,
            });
            held.push(prev);
            left -= take;
            cur = prev;
        }
        behind.reverse();
        behind.push(Piece {
            edge,
            from: 0.0,
            to: 1.0,
        });
        behind.extend(ahead);
        Window { pieces: behind }
    }

    fn piece_length(&self, p: &Piece) -> f64 {
        self.edges[p.edge as usize].length_m * (p.to - p.from)
    }

    /// A window's length, metres.
    #[must_use]
    pub fn window_length(&self, w: &Window) -> f64 {
        w.pieces.iter().map(|p| self.piece_length(p)).sum()
    }

    /// The point at fraction `t` along an edge, straight between its nodes; its start node if
    /// it has no end.
    fn point_on(&self, edge: u32, t: f64) -> (f64, f64) {
        let e = &self.edges[edge as usize];
        let a = self.node(e.start);
        let Some(end) = e.end else { return a };
        let b = self.node(end);
        (a.0 + t * (b.0 - a.0), a.1 + t * (b.1 - a.1))
    }

    /// Points every [`SAMPLE_SPACING_M`] along a window (at least one), at the middles of
    /// equal parts of its length, placed straight between each edge's nodes.
    fn window_samples(&self, w: &Window) -> Vec<(f64, f64)> {
        let total = self.window_length(w);
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a window's length over the spacing, small and non-negative"
        )]
        let k = ((total / SAMPLE_SPACING_M).floor() as usize).max(1);
        let mut out = Vec::with_capacity(k);
        let mut pieces = w.pieces.iter().peekable();
        let mut start = 0.0; // distance along the window where the current piece starts
        for i in 0..k {
            #[expect(clippy::cast_precision_loss, reason = "a small count")]
            let at = (i as f64 + 0.5) / k as f64 * total;
            while let Some(p) = pieces.peek() {
                let len = self.piece_length(p);
                if at <= start + len || pieces.len() == 1 {
                    break;
                }
                start += len;
                pieces.next();
            }
            let Some(p) = pieces.peek() else { break };
            let len = self.piece_length(p);
            let f = if len > 0.0 {
                ((at - start) / len).clamp(0.0, 1.0)
            } else {
                0.0
            };
            out.push(self.point_on(p.edge, p.from + f * (p.to - p.from)));
        }
        out
    }

    /// The context features over a window: length-weighted turn-lane share and default pace,
    /// signals at nodes the window reaches (each piece that runs to its end node) per km, and
    /// the mean counts of POIs within [`POI_RADIUS_M`] and of intersections within
    /// [`INTERSECTION_RADIUS_M`] of points every [`SAMPLE_SPACING_M`] along it.
    ///
    /// A window of no length (an edge of no length with nowhere to go) has no rates: its
    /// signals per km and turn-lane share are 0 and its pace the edge's own.
    #[must_use]
    pub fn window_features(
        &self,
        w: &Window,
        pois: &PointIndex,
        intersections: &PointIndex,
    ) -> RawFeatures {
        let total = self.window_length(w);
        let (mut signals, mut turn, mut pace) = (0.0, 0.0, 0.0);
        for p in &w.pieces {
            let e = &self.edges[p.edge as usize];
            let len = self.piece_length(p);
            if p.reaches_end() && e.signal_at_end {
                signals += 1.0;
            }
            if e.turn_lanes {
                turn += len;
            }
            pace += len * 3.6 / e.kph;
        }
        let samples = self.window_samples(w);
        #[expect(clippy::cast_precision_loss, reason = "counts of points")]
        let mean = |index: &PointIndex, r: f64| {
            samples
                .iter()
                .map(|&(lon, lat)| index.count_within(lon, lat, r) as f64)
                .sum::<f64>()
                / samples.len().max(1) as f64
        };
        let (signals_per_km, turn_lane_share, base_pace_s_per_m) = if total > 0.0 {
            (signals / (total / 1000.0), turn / total, pace / total)
        } else {
            let e = &self.edges[w.pieces.first().map_or(0, |p| p.edge as usize)];
            (0.0, 0.0, 3.6 / e.kph)
        };
        RawFeatures {
            poi_150: mean(pois, POI_RADIUS_M),
            signals_per_km,
            turn_lane_share,
            base_pace_s_per_m,
            intersections_500: mean(intersections, INTERSECTION_RADIUS_M),
        }
    }

    /// A bus stretch's context features as the study (`eval/propagation/prep_region.py` and
    /// `osm_context.py`) computed them, from its edges and its length along the shape:
    /// - POIs: the mean count within [`POI_RADIUS_M`] over points on each edge, straight
    ///   between its nodes, `max(1, floor(d / 50 m))` per edge at the middles of equal parts
    ///   of its node-to-node distance `d` (edges without an end node have none);
    /// - signals per km: the edges' signal flags over `length_m`;
    /// - turn-lane share: weighted by each edge's span;
    /// - pace: seconds at the default speeds over the spans, over `length_m`;
    /// - intersections: the count within [`INTERSECTION_RADIUS_M`] of the stretch's midpoint,
    ///   the span-weighted mean of its edges' node midpoints.
    #[must_use]
    pub fn stretch_features(
        &self,
        edges: &[StretchEdge],
        length_m: f64,
        pois: &PointIndex,
        intersections: &PointIndex,
    ) -> RawFeatures {
        let (mut poi_sum, mut poi_n) = (0.0, 0usize);
        let (mut signals, mut turn, mut seconds, mut span) = (0.0, 0.0, 0.0, 0.0);
        let (mut mx, mut my) = (0.0, 0.0);
        for part in edges {
            let edge = &self.edges[part.edge as usize];
            if part.signal_at_end {
                signals += 1.0;
            }
            if edge.turn_lanes {
                turn += part.span_m;
            }
            seconds += part.span_m * 3.6 / edge.kph;
            span += part.span_m;
            let pa = self.node(edge.start);
            let pb = edge.end.map_or(pa, |n| self.node(n));
            mx += part.span_m * (pa.0 + pb.0) / 2.0;
            my += part.span_m * (pa.1 + pb.1) / 2.0;
            if edge.end.is_none() {
                continue;
            }
            let (dx, dy) = local_offset_m(pa.0, pa.1, pb.0, pb.1);
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "an edge's length over the spacing, small and non-negative"
            )]
            let k = ((dx.hypot(dy) / SAMPLE_SPACING_M).floor() as usize).max(1);
            for j in 0..k {
                #[expect(clippy::cast_precision_loss, reason = "small counts")]
                let f = (j as f64 + 0.5) / k as f64;
                let (lon, lat) = (pa.0 + f * (pb.0 - pa.0), pa.1 + f * (pb.1 - pa.1));
                #[expect(clippy::cast_precision_loss, reason = "a count of points")]
                let c = pois.count_within(lon, lat, POI_RADIUS_M) as f64;
                poi_sum += c;
                poi_n += 1;
            }
        }
        #[expect(clippy::cast_precision_loss, reason = "a count of points")]
        let poi_150 = if poi_n > 0 {
            poi_sum / poi_n as f64
        } else {
            0.0
        };
        #[expect(clippy::cast_precision_loss, reason = "a count of points")]
        let intersections_500 = if span > 0.0 {
            intersections.count_within(mx / span, my / span, INTERSECTION_RADIUS_M) as f64
        } else {
            0.0
        };
        RawFeatures {
            poi_150,
            signals_per_km: if length_m > 0.0 {
                signals / (length_m / 1000.0)
            } else {
                0.0
            },
            turn_lane_share: if span > 0.0 { turn / span } else { 0.0 },
            base_pace_s_per_m: if length_m > 0.0 {
                seconds / length_m
            } else {
                f64::NAN
            },
            intersections_500,
        }
    }
}

#[cfg(test)]
#[expect(
    clippy::many_single_char_names,
    reason = "short names for small test graphs"
)]
mod tests {
    use super::*;
    use crate::point_index::{M_PER_DEG_LAT, M_PER_DEG_LON};

    const LAT0: f64 = 47.6;
    const LON0: f64 = -122.3;

    /// A node `x` metres east and `y` north of the origin.
    fn pt(x: f64, y: f64) -> (f64, f64) {
        (
            LON0 + x / (M_PER_DEG_LON * LAT0.to_radians().cos()),
            LAT0 + y / M_PER_DEG_LAT,
        )
    }

    /// The heading from node `a` to node `b` (on the local grid).
    fn bearing(nodes: &[(f64, f64)], a: u32, b: u32) -> f64 {
        let (pa, pb) = (nodes[a as usize], nodes[b as usize]);
        let (dx, dy) = local_offset_m(pa.0, pa.1, pb.0, pb.1);
        dx.atan2(dy).to_degrees().rem_euclid(360.0)
    }

    /// Builds graphs edge by edge: straight edges between nodes, with headings from their
    /// geometry and lengths as given (or the node distance).
    struct Builder {
        nodes: Vec<(f64, f64)>,
        edges: Vec<StreetEdge>,
    }

    impl Builder {
        fn new(nodes: &[(f64, f64)]) -> Self {
            Self {
                nodes: nodes.iter().map(|&(x, y)| pt(x, y)).collect(),
                edges: Vec::new(),
            }
        }

        fn dist(&self, a: u32, b: u32) -> f64 {
            let (pa, pb) = (self.nodes[a as usize], self.nodes[b as usize]);
            let (dx, dy) = local_offset_m(pa.0, pa.1, pb.0, pb.1);
            dx.hypot(dy)
        }

        /// A one-way street edge from `a` to `b`; returns its index.
        fn one_way(&mut self, a: u32, b: u32) -> u32 {
            let h = bearing(&self.nodes, a, b);
            self.edges.push(StreetEdge {
                start: a,
                end: Some(b),
                opposing: None,
                // Whole metres, as tiles keep them.
                length_m: self.dist(a, b).round(),
                kph: 36.0,
                signal_at_end: false,
                turn_lanes: false,
                depart_deg: h,
                arrive_deg: h,
                street: true,
                arm: true,
            });
            u32::try_from(self.edges.len() - 1).expect("small")
        }

        /// A two-way street between `a` and `b`; returns (a to b, b to a). The reverse edge of
        /// a one-way street is in the tiles too (not drivable that way), so it is an arm.
        fn two_way(&mut self, a: u32, b: u32) -> (u32, u32) {
            let f = self.one_way(a, b);
            let r = self.one_way(b, a);
            self.edges[f as usize].opposing = Some(r);
            self.edges[r as usize].opposing = Some(f);
            (f, r)
        }

        fn graph(self) -> StreetGraph {
            StreetGraph::new(self.nodes, self.edges).expect("graph")
        }
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6 * (1.0 + b.abs())
    }

    #[test]
    fn heading_differences_wrap() {
        assert!(close(turn_deg(350.0, 10.0), 20.0));
        assert!(close(turn_deg(10.0, 350.0), 20.0));
        assert!(close(turn_deg(0.0, 180.0), 180.0));
        assert!(close(turn_deg(90.0, 90.0), 0.0));
        assert!(close(heading_diff(10.0, 350.0), 20.0));
        assert!(close(heading_diff(350.0, 10.0), -20.0));
    }

    #[test]
    fn merging_levels_unions_and_numbers_by_lowest_member() {
        // 0-3 and 3-5 are one intersection on three levels; 4 alone; 1-2 another.
        let m = merge_levels(6, &[(3, 0), (5, 3), (1, 2), (9, 1)]);
        assert_eq!(m, vec![0, 1, 1, 0, 2, 0]);
        assert_eq!(merge_levels(3, &[]), vec![0, 1, 2]);
    }

    /// A straight east-west street of `n` blocks of `block` metres, two-way, nodes 0..=n.
    fn avenue(n: u32, block: f64) -> (Builder, Vec<(u32, u32)>) {
        let nodes: Vec<(f64, f64)> = (0..=n).map(|i| (f64::from(i) * block, 0.0)).collect();
        let mut b = Builder::new(&nodes);
        let edges = (0..n).map(|i| b.two_way(i, i + 1)).collect();
        (b, edges)
    }

    #[test]
    fn window_runs_both_ways_and_cuts_the_last_edge() {
        let (b, e) = avenue(10, 100.0);
        let g = b.graph();
        // The eastbound edge of block 5 (500 to 600 m): 150 m each side, half of a block each
        // end.
        let w = g.window(e[5].0, 150.0);
        let pieces: Vec<(u32, f64, f64)> =
            w.pieces.iter().map(|p| (p.edge, p.from, p.to)).collect();
        assert_eq!(pieces.len(), 5, "{pieces:?}");
        assert_eq!(pieces[0].0, e[3].0);
        assert!(close(pieces[0].1, 0.5) && close(pieces[0].2, 1.0));
        assert_eq!(pieces[2].0, e[5].0);
        assert_eq!(pieces[4].0, e[7].0);
        assert!(close(pieces[4].1, 0.0) && close(pieces[4].2, 0.5));
        assert!(close(g.window_length(&w), 400.0));
        // Westbound windows run west: ahead is block 4's westbound edge.
        let w = g.window(e[5].1, 150.0);
        assert_eq!(w.pieces.first().map(|p| p.edge), Some(e[7].1));
        assert_eq!(w.pieces.last().map(|p| p.edge), Some(e[3].1));
        // No extension: the edge alone.
        assert_eq!(g.window(e[5].0, 0.0).pieces.len(), 1);
    }

    #[test]
    fn dead_ends_and_short_streets_cut_the_window() {
        // A 3-block street (300 m): the first block's window has nothing behind it, and the
        // whole street is shorter than a full window.
        let (b, e) = avenue(3, 100.0);
        let g = b.graph();
        let w = g.window(e[0].0, 150.0);
        assert_eq!(w.pieces.first().map(|p| p.edge), Some(e[0].0));
        assert!(close(g.window_length(&w), 250.0));
        let w = g.window(e[1].0, 150.0);
        assert!(close(g.window_length(&w), 300.0), "the whole street");
        // A one-block street: the edge itself.
        let (b, e) = avenue(1, 80.0);
        let g = b.graph();
        let w = g.window(e[0].0, 150.0);
        assert_eq!(w.pieces.len(), 1);
        assert!(close(g.window_length(&w), 80.0));
    }

    #[test]
    fn t_junction_stem_stops_and_bar_continues() {
        // Bar: 0 (-100, 0) - 1 (0, 0) - 2 (100, 0). Stem: 3 (0, -100) - 1.
        let mut b = Builder::new(&[(-100.0, 0.0), (0.0, 0.0), (100.0, 0.0), (0.0, -100.0)]);
        let (w1, _) = b.two_way(0, 1);
        let (w2, _) = b.two_way(1, 2);
        let (up, _) = b.two_way(3, 1);
        let g = b.graph();
        assert_eq!(g.straight_next(w1), Some(w2));
        assert_eq!(
            g.straight_next(up),
            None,
            "the stem turns either way at the bar"
        );
        assert_eq!(g.straight_prev(w2), Some(w1), "not from the stem");
        assert!(g.is_intersection(1));
        assert!(!g.is_intersection(0));
        assert_eq!(g.intersections().count(), 1);
    }

    #[test]
    fn slight_bends_continue_and_sharp_ones_do_not() {
        // 0 (0, 0) -> 1 (100, 0); from 1, a 20 degree bend to 2 and a 40 degree one to 3.
        let r = 100.0;
        let b20 = (
            100.0 + r * 20f64.to_radians().cos(),
            r * 20f64.to_radians().sin(),
        );
        let b40 = (
            100.0 + r * 40f64.to_radians().cos(),
            -r * 40f64.to_radians().sin(),
        );
        let mut b = Builder::new(&[(0.0, 0.0), (100.0, 0.0), b20, b40]);
        let a = b.one_way(0, 1);
        let bend = b.one_way(1, 2);
        let _sharp = b.one_way(1, 3);
        let g = b.graph();
        assert_eq!(g.straight_next(a), Some(bend));
        // Without the 20 degree bend, nothing carries on.
        let mut b = Builder::new(&[(0.0, 0.0), (100.0, 0.0), b40]);
        let a = b.one_way(0, 1);
        let _sharp = b.one_way(1, 2);
        assert_eq!(b.graph().straight_next(a), None);
    }

    #[test]
    fn loops_stop_before_reusing_an_edge() {
        // A one-way ring of four 60 m edges (a roundabout-like loop, every corner gently
        // bent by a fake heading so each continues into the next).
        let mut b = Builder::new(&[(0.0, 0.0), (60.0, 0.0), (60.0, 60.0), (0.0, 60.0)]);
        let ring: Vec<u32> = (0..4).map(|i| b.one_way(i, (i + 1) % 4)).collect();
        for &e in &ring {
            // Everything heads "east", so each corner looks straight.
            b.edges[e as usize].depart_deg = 90.0;
            b.edges[e as usize].arrive_deg = 90.0;
        }
        let g = b.graph();
        let w = g.window(ring[0], 1000.0);
        let mut seen: Vec<u32> = w.pieces.iter().map(|p| p.edge).collect();
        assert_eq!(seen.len(), 4, "each ring edge once: {seen:?}");
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), 4);
        assert!(close(g.window_length(&w), 240.0));
    }

    #[test]
    fn a_two_way_street_does_not_turn_back_on_itself() {
        // The opposing edge heads straight back (180 degrees), and a fake "straight" heading
        // on it still doesn't let the window take it.
        let (mut b, e) = avenue(2, 100.0);
        b.edges[e[0].1 as usize].depart_deg = 90.0;
        let g = b.graph();
        let w = g.window(e[0].0, 150.0);
        assert!(w.pieces.iter().all(|p| p.edge != e[0].1));
    }

    #[test]
    fn one_way_pairs_stay_on_their_own_street() {
        // A couplet 20 m apart: eastbound along y = 0, westbound along y = 20, joined by
        // short connectors at x = 0 and x = 300.
        let nodes: Vec<(f64, f64)> = (0..4)
            .map(|i| (f64::from(i) * 100.0, 0.0))
            .chain((0..4).map(|i| (f64::from(i) * 100.0, 20.0)))
            .collect();
        let mut b = Builder::new(&nodes);
        let east: Vec<u32> = (0..3).map(|i| b.one_way(i, i + 1)).collect();
        let west: Vec<u32> = (0..3).map(|i| b.one_way(7 - i, 6 - i)).collect();
        b.two_way(0, 4);
        b.two_way(3, 7);
        let g = b.graph();
        let w = g.window(east[1], 150.0);
        assert!(w.pieces.iter().all(|p| east.contains(&p.edge)), "{w:?}");
        assert!(close(g.window_length(&w), 300.0));
        let w = g.window(west[1], 150.0);
        assert!(w.pieces.iter().all(|p| west.contains(&p.edge)), "{w:?}");
        // A one-way street's window doesn't run against its direction: behind the first
        // eastbound edge there is only the connector, which turns.
        assert_eq!(g.straight_prev(east[0]), None);
    }

    #[test]
    fn non_street_edges_neither_carry_nor_join_windows() {
        // A ramp (not a street) straight ahead isn't followed, but counts as an arm.
        let mut b = Builder::new(&[(0.0, 0.0), (100.0, 0.0), (200.0, 0.0), (100.0, 100.0)]);
        let (a, _) = b.two_way(0, 1);
        let ramp = b.one_way(1, 2);
        b.edges[ramp as usize].street = false;
        b.two_way(1, 3);
        let g = b.graph();
        assert_eq!(g.straight_next(a), None);
        assert!(
            g.is_intersection(1),
            "two two-way arms out of 1, plus the ramp"
        );
    }

    #[test]
    fn level_transitions_join_streets_and_their_arms() {
        // A primary road on level 0 ends at node 1; the same intersection is node 2 on
        // level 1, where a tertiary road carries straight on and a residential street
        // crosses. Merged, the window continues and node 1/2 is an intersection.
        let raw = [
            (0.0, 0.0),
            (100.0, 0.0),
            (100.0, 0.0),
            (200.0, 0.0),
            (100.0, 100.0),
        ];
        let merged = merge_levels(raw.len(), &[(1, 2), (2, 1)]);
        assert_eq!(merged, vec![0, 1, 1, 2, 3]);
        let mut nodes = vec![(0.0, 0.0); 4];
        for (i, &m) in merged.iter().enumerate() {
            nodes[m as usize] = raw[i];
        }
        let mut b = Builder::new(&nodes);
        let (primary, _) = b.two_way(0, 1);
        let (tertiary, _) = b.two_way(1, 2);
        b.two_way(1, 3);
        let g = b.graph();
        assert_eq!(g.straight_next(primary), Some(tertiary));
        assert!(g.is_intersection(1));
        // Unmerged, level 0's node 1 has one arm and the primary road dead-ends there.
        let mut b = Builder::new(&raw);
        let (primary, _) = b.two_way(0, 1);
        b.two_way(2, 3);
        b.two_way(2, 4);
        let g = b.graph();
        assert_eq!(g.straight_next(primary), None);
        assert!(!g.is_intersection(1));
    }

    #[test]
    fn window_features_count_and_weight_over_the_window() {
        // Five 100 m blocks; signals at the ends of eastbound blocks 1 and 3 (nodes 2 and 4);
        // turn lanes on block 2; block 3 at 18 km/h, others 36.
        let (mut b, e) = avenue(5, 100.0);
        b.edges[e[1].0 as usize].signal_at_end = true;
        b.edges[e[3].0 as usize].signal_at_end = true;
        b.edges[e[2].0 as usize].turn_lanes = true;
        b.edges[e[3].0 as usize].kph = 18.0;
        let nodes = b.nodes.clone();
        let g = b.graph();
        // Block 2's window (200 to 300 m): 150 m each side, from 50 m to 450 m.
        let w = g.window(e[2].0, 150.0);
        assert!(close(g.window_length(&w), 400.0));
        // POIs: one at each node; intersections: none (a straight street).
        let pois = PointIndex::new(nodes.iter().copied(), 150.0);
        let inters = PointIndex::new(g.intersections(), 500.0);
        let f = g.window_features(&w, &pois, &inters);
        // Node 2's signal (end of block 1, inside) and node 4's (end of block 3, inside):
        // 2 over 0.4 km. Block 0's would be outside.
        assert!(close(f.signals_per_km, 5.0), "{f:?}");
        assert!(close(f.turn_lane_share, 0.25), "{f:?}");
        // Pace: 300 m at 0.1 s/m, 100 m at 0.2 s/m.
        assert!(close(f.base_pace_s_per_m, 0.125), "{f:?}");
        assert!(close(f.intersections_500, 0.0));
        // 8 samples at 75, 125, ..., 425 m, each with three nodes within 150 m (at 75 m:
        // nodes 0, 1, and 2, 75, 25, and 125 m away).
        assert!(close(f.poi_150, 3.0), "{f:?}");
    }

    #[test]
    fn window_samples_are_evenly_spread() {
        let (b, e) = avenue(4, 100.0);
        let g = b.graph();
        // Block 1 (100 to 200 m), with block 0 behind (a dead end at 0 m) and 150 m ahead:
        // 0 to 350 m, 7 samples.
        let w = g.window(e[1].0, 150.0);
        let s = g.window_samples(&w);
        assert_eq!(s.len(), 7);
        let start = pt(0.0, 0.0);
        let xs: Vec<f64> = s
            .iter()
            .map(|&(lon, lat)| local_offset_m(start.0, start.1, lon, lat).0)
            .collect();
        for (i, x) in xs.iter().enumerate() {
            let want = (f64::from(u32::try_from(i).expect("small")) + 0.5) * 50.0;
            assert!((x - want).abs() < 0.01, "{xs:?}");
        }
        // A 30 m window still gets one sample, at its middle.
        let (b, e) = avenue(1, 30.0);
        let g = b.graph();
        let s = g.window_samples(&g.window(e[0].0, 150.0));
        assert_eq!(s.len(), 1);
        assert!((local_offset_m(start.0, start.1, s[0].0, s[0].1).0 - 15.0).abs() < 0.01);
    }

    #[test]
    fn zero_length_edges_do_not_break_windows() {
        let (mut b, e) = avenue(3, 100.0);
        b.edges[e[1].0 as usize].length_m = 0.0;
        let g = b.graph();
        let w = g.window(e[0].0, 150.0);
        // Block 0, block 1 (no length, whole), and 150 m into... block 2 has 100 m: whole.
        assert_eq!(w.pieces.len(), 3);
        assert!(close(g.window_length(&w), 200.0));
        let pois = PointIndex::new([], 150.0);
        let f = g.window_features(&g.window(e[1].0, 0.0), &pois, &pois);
        assert!(
            close(f.base_pace_s_per_m, 0.1) && f.signals_per_km == 0.0,
            "{f:?}"
        );
    }

    #[test]
    fn stretch_features_follow_the_study() {
        // Two blocks, 100 m and 120 m along the shape; signal at the end of the first.
        let (mut b, e) = avenue(2, 100.0);
        b.edges[e[1].0 as usize].turn_lanes = true;
        let nodes = b.nodes.clone();
        let g = b.graph();
        let edges = [
            StretchEdge {
                edge: e[0].0,
                span_m: 100.0,
                signal_at_end: true,
            },
            StretchEdge {
                edge: e[1].0,
                span_m: 120.0,
                signal_at_end: false,
            },
        ];
        let pois = PointIndex::new([nodes[1]], 150.0);
        let inters = PointIndex::new([nodes[1], pt(700.0, 0.0)], 500.0);
        let f = g.stretch_features(&edges, 220.0, &pois, &inters);
        assert!(close(f.signals_per_km, 1.0 / 0.22));
        assert!(close(f.turn_lane_share, 120.0 / 220.0));
        assert!(close(f.base_pace_s_per_m, 0.1));
        // Samples: 2 per edge at 25, 75, 125, 175 m, all within 150 m of node 1 (100 m).
        assert!(close(f.poi_150, 1.0));
        // Midpoint: (100 * 50 + 120 * 150) / 220 = 104.5 m; node 1 within 500 m, the other not.
        assert!(close(f.intersections_500, 1.0));
    }

    #[test]
    fn bad_graphs_are_refused() {
        let mut b = Builder::new(&[(0.0, 0.0), (1.0, 0.0)]);
        let e = b.one_way(0, 1);
        b.edges[e as usize].end = Some(5);
        assert!(matches!(
            StreetGraph::new(b.nodes.clone(), b.edges.clone()),
            Err(GraphError::NodeOutOfRange { node: 5, .. })
        ));
        b.edges[e as usize].end = Some(1);
        b.edges[e as usize].opposing = Some(3);
        assert!(matches!(
            StreetGraph::new(b.nodes, b.edges),
            Err(GraphError::EdgeOutOfRange { edge: 3, .. })
        ));
    }
}
