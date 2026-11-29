//! Road units: links and segments of the graph, shared by every shape that runs along them.
//!
//! [`crate::ratios::stretches`] cut each shape's matched edges on their own, so two routes
//! down one street make two stretches with separate statistics. Here evidence is keyed to the
//! road instead:
//!
//! - A **link** is a chain of edges every shape touching it traverses whole, start to end.
//!   Over the union of every shape's matched path, the step from edge `a` to edge `b` is
//!   *through* when every shape passing `a` goes on to `b`, every shape on `b` came from `a`,
//!   no shape starts or ends there (or breaks its matched path), and `a` and `b` have the
//!   same road class and bus lane (the cuts `stretches` makes, so the same semantic boundaries
//!   hold). The maximal chains of through steps are cut, like a shape's edges into stretches,
//!   into links of at least [`crate::ratios::MIN_STRETCH_M`] from the chain's start (a short
//!   remainder joining the link before it), so units stay about as long as stretches where
//!   nothing else cuts them; a chain shorter than that is one link. Only edges a shape covers
//!   whole count: where a shape enters or leaves an edge partway (its ends, either side of a
//!   path break), that part is left out and the shape starts or ends at the whole edge next to
//!   it.
//! - A **segment** is a run of consecutive links some shape traverses, at least
//!   [`crate::ratios::MIN_STRETCH_M`] long where it can be: what a passage is measured over.
//!   A link that long is a segment by itself. Shorter links (where shapes join or part within
//!   200 m) can't simply join a neighbour, since shapes go on from them different ways, so each
//!   shape's run of short links joins one of the links beside it along that shape, the one
//!   more trips use (see [`segment_groups`]). Two shapes leaving a short link different ways
//!   can make two segments that share it: overlapping segments are expected at branch points,
//!   and are what lets a later estimator attribute time to links. As with stretches, nothing
//!   joins across a road class or bus lane change, so a short link with such changes on both
//!   sides stays a short segment.
//!
//! Every shape's whole edges are partitioned into its links, and its links into its
//! segments, so a run's passages over segments never count an edge twice.
//!
//! # Identifiers
//!
//! Every edge whole on some shape is in exactly one link, so links are numbered by the graph
//! ID of their first edge, ascending (a link that is a closed loop of through steps starts
//! at its lowest edge ID). Segments are numbered by their links' IDs as a sequence,
//! lexicographically. Both follow from the matched edges, the shapes' trip counts (which pick
//! the side a short link joins), and the bus lane list alone, not from the order shapes come
//! in (up to the rounding of mean edge lengths, which are summed in the order given; the
//! `passages` binary gives shapes in ID order). They are not stable across inputs: a new shape
//! that starts mid-street cuts a link in two and renumbers everything after it, so match units
//! across builds by their edges (`first_edge_id`, `link_edges.parquet`), not their IDs.

use std::collections::{BTreeMap, HashMap, HashSet};

use thiserror::Error;

use crate::ratios::Stretch;
use crate::shape_edges::EdgeSpan;

/// How far from an edge's end a shape may enter or leave it and still cover it whole, as a
/// fraction of its length.
pub const WHOLE_TOLERANCE: f64 = 0.001;

/// Forming road units failed: a shape's edges don't fit the links made from them (a bug, not
/// bad input).
#[derive(Debug, Error)]
pub enum RoadUnitsError {
    #[error("fit shape {shape}'s edge {index} to link {link} at position {position}")]
    BrokenLink {
        shape: usize,
        index: usize,
        link: usize,
        position: usize,
    },
    #[error("place shape {shape}'s edge {index} in a link")]
    Unplaced { shape: usize, index: usize },
    #[error("number more than 2^32 links or segments")]
    TooMany,
}

/// Whether a shape covers an edge whole.
#[inline]
pub fn is_whole(e: &EdgeSpan) -> bool {
    e.source <= WHOLE_TOLERANCE && e.target >= 1.0 - WHOLE_TOLERANCE
}

/// An edge of a link.
#[derive(Clone, Debug, PartialEq)]
pub struct LinkEdge {
    pub edge_id: u64,
    pub way_id: u64,
    pub way_forward: bool,
    /// The mean length of the edge along the shapes that cover it whole, in meters (shape
    /// geometry, as stretches measure it).
    pub length_m: f64,
    /// The graph's length for the edge.
    pub edge_length_m: f64,
}

/// A chain of edges every shape touching it traverses whole.
#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub edges: Vec<LinkEdge>,
    /// The sum of its edges' `length_m`.
    pub length_m: f64,
    pub road_class: String,
    pub bus_lane: bool,
    /// The chain of through steps it was cut from, as the index of the chain's first link, and
    /// its position in the chain. Every shape on one link of a chain traverses the whole chain,
    /// so the chain's links can't be told apart by which shapes use them.
    pub chain: usize,
    pub chain_position: u32,
    /// How many shapes traverse it, and the sum of their weights (scheduled trips), counting a
    /// shape that traverses it twice twice.
    pub shapes: u32,
    pub weight: u64,
}

/// One time a shape traverses a link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkPass {
    pub link: u32,
    /// The link's edges, as a range of indices into the shape's edges.
    pub first: usize,
    pub end: usize,
}

/// A run of consecutive links some shape traverses.
#[derive(Clone, Debug, PartialEq)]
pub struct Segment {
    pub links: Vec<u32>,
    /// The sum of its links' lengths.
    pub length_m: f64,
    pub road_class: String,
    pub bus_lane: bool,
    /// How many shapes traverse it as one of their segments, and their summed weights.
    pub shapes: u32,
    pub weight: u64,
}

/// One time a shape traverses a segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SegmentPass {
    pub segment: u32,
    /// The segment's links, as a range of indices into the shape's [`ShapeUnits::links`].
    pub first_link: usize,
    pub end_link: usize,
}

/// The links and segments one shape traverses, in path order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShapeUnits {
    pub links: Vec<LinkPass>,
    pub segments: Vec<SegmentPass>,
}

impl ShapeUnits {
    /// A segment pass's edges, as a range of indices into the shape's edges.
    #[inline]
    pub fn edge_range(&self, s: &SegmentPass) -> (usize, usize) {
        (
            self.links[s.first_link].first,
            self.links[s.end_link - 1].end,
        )
    }
}

/// Every shape's links and segments.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RoadUnits {
    pub links: Vec<Link>,
    pub segments: Vec<Segment>,
    /// Per shape, as given.
    pub shapes: Vec<ShapeUnits>,
}

impl RoadUnits {
    /// A shape's segment passes as stretches of its `edges` (the shape's edges these units were
    /// formed from), in path order, for [`crate::passages::passages`]: a passage's
    /// `stretch` is then the index of the segment pass in [`ShapeUnits::segments`].
    pub fn segment_stretches(&self, shape: usize, edges: &[EdgeSpan]) -> Vec<Stretch> {
        let u = &self.shapes[shape];
        u.segments
            .iter()
            .map(|s| {
                let (first, end) = u.edge_range(s);
                let seg = &self.segments[s.segment as usize];
                Stretch {
                    first,
                    end,
                    length_m: edges[first..end].iter().map(|e| e.end_m - e.start_m).sum(),
                    road_class: seg.road_class.clone(),
                    bus_lane: seg.bus_lane,
                }
            })
            .collect()
    }
}

/// Who an edge's neighbours are on the shapes that cover it whole.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Neighbour {
    /// The same one every time: an edge, or `None` for a start or end of a shape's whole
    /// edges.
    One(Option<u64>),
    /// More than one.
    Many,
}

impl Neighbour {
    fn see(slot: &mut Option<Self>, n: Option<u64>) {
        *slot = match *slot {
            None => Some(Self::One(n)),
            Some(Self::One(m)) if m == n => Some(Self::One(m)),
            _ => Some(Self::Many),
        };
    }
}

/// What is known about an edge from the shapes covering it whole.
#[derive(Clone, Debug)]
struct EdgeFacts {
    way_id: u64,
    way_forward: bool,
    road_class: String,
    bus_lane: bool,
    edge_length_m: f64,
    length_sum: f64,
    length_count: u32,
    before: Option<Neighbour>,
    after: Option<Neighbour>,
}

/// The neighbours of shape edge `i` along its matched path, among whole edges: `None` where
/// the shape starts or ends, breaks its path, or enters or leaves an edge partway.
fn path_neighbours(edges: &[EdgeSpan], i: usize) -> (Option<u64>, Option<u64>) {
    let joined = |a: &EdgeSpan, b: &EdgeSpan| a.piece == b.piece && is_whole(a) && is_whole(b);
    let e = &edges[i];
    let before = i
        .checked_sub(1)
        .map(|j| &edges[j])
        .filter(|p| joined(p, e))
        .map(|p| p.edge_id);
    let after = edges.get(i + 1).filter(|n| joined(e, n)).map(|n| n.edge_id);
    (before, after)
}

/// Forms the links and segments of `shapes` (each its matched edges in path order, with a
/// weight: its scheduled trips), with segments of at least `min_m` meters where the links
/// allow, and `bus_lane` saying where buses have a lane of their own.
///
/// # Errors
///
/// Fails if a shape's edges don't fit the links made from them, which would be a bug, or if
/// there are more than 2^32 links or segments.
pub fn road_units(
    shapes: &[(&[EdgeSpan], u64)],
    min_m: f64,
    bus_lane: &dyn Fn(&EdgeSpan) -> bool,
) -> Result<RoadUnits, RoadUnitsError> {
    let facts = edge_facts(shapes, bus_lane);
    let (mut links, position) = form_links(&facts, min_m);
    if u32::try_from(links.len()).is_err() {
        return Err(RoadUnitsError::TooMany);
    }
    let mut units: Vec<ShapeUnits> = Vec::with_capacity(shapes.len());
    let mut runs_of: Vec<Vec<PassRun>> = Vec::with_capacity(shapes.len());
    for (s, &(edges, weight)) in shapes.iter().enumerate() {
        let (passes, runs) = link_passes(s, edges, &links, &position)?;
        let mut seen: HashSet<u32> = HashSet::new();
        for p in &passes {
            let link = &mut links[p.link as usize];
            if seen.insert(p.link) {
                link.shapes += 1;
            }
            link.weight += weight;
        }
        units.push(ShapeUnits {
            links: passes,
            segments: Vec::new(),
        });
        runs_of.push(runs);
    }
    let segments = form_segments(shapes, &links, &mut units, &runs_of, min_m)?;
    Ok(RoadUnits {
        links,
        segments,
        shapes: units,
    })
}

/// Every whole edge's facts and neighbours, over all shapes (in shape order, so the mean
/// lengths are summed the same way every time).
fn edge_facts(
    shapes: &[(&[EdgeSpan], u64)],
    bus_lane: &dyn Fn(&EdgeSpan) -> bool,
) -> HashMap<u64, EdgeFacts> {
    let mut facts: HashMap<u64, EdgeFacts> = HashMap::new();
    for (edges, _) in shapes {
        for (i, e) in edges.iter().enumerate() {
            if !is_whole(e) {
                continue;
            }
            let (before, after) = path_neighbours(edges, i);
            let f = facts.entry(e.edge_id).or_insert_with(|| EdgeFacts {
                way_id: e.way_id,
                way_forward: e.way_forward,
                road_class: e.road_class.clone(),
                bus_lane: bus_lane(e),
                edge_length_m: e.edge_length_m,
                length_sum: 0.0,
                length_count: 0,
                before: None,
                after: None,
            });
            f.length_sum += e.end_m - e.start_m;
            f.length_count += 1;
            Neighbour::see(&mut f.before, before);
            Neighbour::see(&mut f.after, after);
        }
    }
    facts
}

/// The links: chains of through steps, from every edge no through step enters, then what is
/// left (closed loops), each from its lowest edge, cut into pieces of at least `min_m`
/// ([`cut`]); and each edge's link and position in it.
fn form_links(
    facts: &HashMap<u64, EdgeFacts>,
    min_m: f64,
) -> (Vec<Link>, HashMap<u64, (usize, usize)>) {
    let through = |a: u64| -> Option<u64> {
        let fa = &facts[&a];
        let Some(Neighbour::One(Some(b))) = fa.after else {
            return None;
        };
        let fb = facts.get(&b)?;
        (b != a
            && fb.before == Some(Neighbour::One(Some(a)))
            && fa.road_class == fb.road_class
            && fa.bus_lane == fb.bus_lane)
            .then_some(b)
    };
    let mut ids: Vec<u64> = facts.keys().copied().collect();
    ids.sort_unstable();
    let next: HashMap<u64, u64> = ids
        .iter()
        .filter_map(|&a| through(a).map(|b| (a, b)))
        .collect();
    let entered: HashSet<u64> = next.values().copied().collect();
    let mut chains: Vec<Vec<u64>> = Vec::new();
    let mut placed: HashSet<u64> = HashSet::new();
    let walk = |start: u64, placed: &mut HashSet<u64>| {
        let mut chain = vec![start];
        placed.insert(start);
        let mut at = start;
        // Each edge has at most one through step in, so only a closed loop meets itself.
        while let Some(&b) = next.get(&at)
            && placed.insert(b)
        {
            chain.push(b);
            at = b;
        }
        chain
    };
    for &a in ids.iter().filter(|a| !entered.contains(a)) {
        chains.push(walk(a, &mut placed));
    }
    for &a in &ids {
        if !placed.contains(&a) {
            chains.push(walk(a, &mut placed));
        }
    }
    // Long chains are cut into pieces as stretches are, so a unit is never much longer than
    // it needs to be: a passage is only measured over a unit it covers whole, and a chain
    // can run for kilometres along one route.
    let mut pieces: Vec<(Vec<u64>, u64, u32)> = Vec::with_capacity(chains.len());
    for chain in &chains {
        let len = |id: &u64| facts[id].length_sum / f64::from(facts[id].length_count);
        let mut at = 0;
        for (k, (a, b)) in cut(&chain.iter().map(len).collect::<Vec<_>>(), min_m)
            .into_iter()
            .enumerate()
        {
            debug_assert_eq!(a, at);
            at = b;
            pieces.push((
                chain[a..b].to_vec(),
                chain[0],
                u32::try_from(k).unwrap_or(u32::MAX),
            ));
        }
    }
    pieces.sort_unstable_by_key(|(c, _, _)| c[0]);
    let first_piece: HashMap<u64, usize> = pieces
        .iter()
        .enumerate()
        .filter(|(_, (_, _, k))| *k == 0)
        .map(|(l, (_, head, _))| (*head, l))
        .collect();

    let mut position: HashMap<u64, (usize, usize)> = HashMap::with_capacity(ids.len());
    let mut links: Vec<Link> = Vec::with_capacity(pieces.len());
    for (l, (chain, head, chain_position)) in pieces.iter().enumerate() {
        let edges: Vec<LinkEdge> = chain
            .iter()
            .enumerate()
            .map(|(p, id)| {
                position.insert(*id, (l, p));
                let f = &facts[id];
                LinkEdge {
                    edge_id: *id,
                    way_id: f.way_id,
                    way_forward: f.way_forward,
                    length_m: f.length_sum / f64::from(f.length_count),
                    edge_length_m: f.edge_length_m,
                }
            })
            .collect();
        let f = &facts[&chain[0]];
        links.push(Link {
            length_m: edges.iter().map(|e| e.length_m).sum(),
            edges,
            road_class: f.road_class.clone(),
            bus_lane: f.bus_lane,
            chain: first_piece[head],
            chain_position: *chain_position,
            shapes: 0,
            weight: 0,
        });
    }
    (links, position)
}

/// A run of a shape's link passes that follow straight on from each other, as a range of
/// pass indices.
type PassRun = (usize, usize);

/// Shape `s`'s link passes, and its runs of them that follow straight on from each other
/// (as ranges of pass indices). `links` has fewer than 2^32 entries.
fn link_passes(
    s: usize,
    edges: &[EdgeSpan],
    links: &[Link],
    position: &HashMap<u64, (usize, usize)>,
) -> Result<(Vec<LinkPass>, Vec<PassRun>), RoadUnitsError> {
    let mut passes: Vec<LinkPass> = Vec::new();
    let mut runs: Vec<PassRun> = Vec::new();
    // The link being passed, and the index of its first edge.
    let mut open: Option<(usize, usize)> = None;
    for (i, e) in edges.iter().enumerate() {
        if !is_whole(e) {
            continue;
        }
        // Every whole edge has a place: `position` was made from the same edges.
        let Some(&(l, p)) = position.get(&e.edge_id) else {
            return Err(RoadUnitsError::Unplaced { shape: s, index: i });
        };
        let first = match open {
            Some((ol, first)) if ol == l && first + p == i => first,
            None if p == 0 => i,
            _ => {
                return Err(RoadUnitsError::BrokenLink {
                    shape: s,
                    index: i,
                    link: l,
                    position: p,
                });
            }
        };
        open = Some((l, first));
        if p + 1 < links[l].edges.len() {
            continue;
        }
        open = None;
        // Straight on from the pass before when the path joins them.
        let straight = passes
            .last()
            .is_some_and(|prev| prev.end == first && path_neighbours(edges, first).0.is_some());
        if !straight {
            runs.push((passes.len(), passes.len()));
        }
        passes.push(LinkPass {
            link: u32::try_from(l).map_err(|_| RoadUnitsError::TooMany)?,
            first,
            end: i + 1,
        });
        if let Some(r) = runs.last_mut() {
            r.1 = passes.len();
        }
    }
    if let Some((l, first)) = open {
        return Err(RoadUnitsError::BrokenLink {
            shape: s,
            index: first,
            link: l,
            position: 0,
        });
    }
    Ok((passes, runs))
}

/// Cuts every shape's runs of link passes into segments ([`segment_groups`]), interns them by
/// their links, and fills in each shape's segment passes.
fn form_segments(
    shapes: &[(&[EdgeSpan], u64)],
    links: &[Link],
    units: &mut [ShapeUnits],
    runs_of: &[Vec<PassRun>],
    min_m: f64,
) -> Result<Vec<Segment>, RoadUnitsError> {
    // Per segment: the shapes using it, and their summed weights.
    let mut interned: BTreeMap<Vec<u32>, (u32, u64)> = BTreeMap::new();
    let mut pending: Vec<Vec<(Vec<u32>, usize, usize)>> = Vec::with_capacity(units.len());
    for ((u, runs), &(_, weight)) in units.iter().zip(runs_of).zip(shapes) {
        let mut mine = Vec::new();
        let mut counted: HashSet<Vec<u32>> = HashSet::new();
        for &(from, to) in runs {
            let run = &u.links[from..to];
            let ids: Vec<usize> = run.iter().map(|p| p.link as usize).collect();
            for (a, b) in segment_groups(links, &ids, min_m) {
                let key: Vec<u32> = run[a..b].iter().map(|p| p.link).collect();
                let entry = interned.entry(key.clone()).or_insert((0, 0));
                if counted.insert(key.clone()) {
                    entry.0 += 1;
                }
                entry.1 += weight;
                mine.push((key, from + a, from + b));
            }
        }
        pending.push(mine);
    }
    let mut segment_id: HashMap<Vec<u32>, u32> = HashMap::with_capacity(interned.len());
    let mut segments = Vec::with_capacity(interned.len());
    for (k, (key, (n, w))) in interned.into_iter().enumerate() {
        let first = &links[key[0] as usize];
        segments.push(Segment {
            length_m: key.iter().map(|&l| links[l as usize].length_m).sum(),
            road_class: first.road_class.clone(),
            bus_lane: first.bus_lane,
            shapes: n,
            weight: w,
            links: key.clone(),
        });
        segment_id.insert(key, u32::try_from(k).map_err(|_| RoadUnitsError::TooMany)?);
    }
    for (u, mine) in units.iter_mut().zip(pending) {
        u.segments = mine
            .into_iter()
            .map(|(key, first_link, end_link)| SegmentPass {
                segment: segment_id[&key],
                first_link,
                end_link,
            })
            .collect();
    }
    Ok(segments)
}

/// Cuts a sequence of lengths into consecutive pieces of at least `min_m`, from the start, a
/// short remainder joining the piece before it (as `stretches` does); a sequence shorter than
/// `min_m` in all is one piece. Returns the pieces as ranges of positions.
pub fn cut(lengths: &[f64], min_m: f64) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let (mut from, mut acc) = (0, 0.0);
    let total: f64 = lengths.iter().sum();
    let mut done = 0.0;
    for (k, &len) in lengths.iter().enumerate() {
        acc += len;
        done += len;
        if acc >= min_m && total - done >= min_m {
            out.push((from, k + 1));
            (from, acc) = (k + 1, 0.0);
        }
    }
    if from < lengths.len() {
        out.push((from, lengths.len()));
    }
    out
}

/// Splits one shape's run of consecutive links (`run`, indices into `links`, each following
/// straight on from the one before) into segments, as ranges of positions in `run`.
///
/// Segments never span a road class or bus lane change (links don't either, but consecutive
/// links can differ). Within a stretch of one class and lane:
///
/// - a link of at least `min_m` is a segment, unless short links join it;
/// - a run of short links that is at least `min_m` long in all is cut into segments of at least
///   `min_m` from its start, a short remainder joining the last (as `stretches` does);
/// - a shorter run of short links joins the long link before it or after it along the shape:
///   the one more trips use (ties: the longer, then the one before). Joining a link takes the
///   passes of this shape away from that link's own segment; joining the busier one leaves
///   the most passes measuring a link by itself, so a later estimator can take it out of the
///   joined segment's time and attribute the rest to the short links;
/// - a short run with no long link beside it stays a short segment.
pub fn segment_groups(links: &[Link], run: &[usize], min_m: f64) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = 0;
    while start < run.len() {
        let same = |a: usize, b: usize| {
            let (x, y) = (&links[run[a]], &links[run[b]]);
            x.road_class == y.road_class && x.bus_lane == y.bus_lane
        };
        let mut end = start + 1;
        while end < run.len() && same(end - 1, end) {
            end += 1;
        }
        group(links, run, start, end, min_m, &mut out);
        start = end;
    }
    out
}

/// [`segment_groups`] for `run[start..end]`, one class and lane.
fn group(
    links: &[Link],
    run: &[usize],
    start: usize,
    end: usize,
    min_m: f64,
    out: &mut Vec<(usize, usize)>,
) {
    let len = |i: usize| links[run[i]].length_m;
    let long = |i: usize| len(i) >= min_m;
    // The owner of each position: positions with the same owner, consecutive, are a segment.
    let mut owner: Vec<usize> = (start..end).collect();
    let mut i = start;
    while i < end {
        if long(i) {
            i += 1;
            continue;
        }
        let mut j = i;
        while j < end && !long(j) {
            j += 1;
        }
        let total: f64 = (i..j).map(len).sum();
        if total >= min_m {
            // Cut from the start; a short remainder joins the piece before it.
            let lengths: Vec<f64> = (i..j).map(len).collect();
            for (a, b) in cut(&lengths, min_m) {
                for k in a..b {
                    owner[i + k - start] = i + a;
                }
            }
        } else {
            let before = i.checked_sub(1).filter(|&b| b >= start);
            let after = (j < end).then_some(j);
            let pick = match (before, after) {
                (Some(b), Some(a)) => {
                    let (lb, la) = (&links[run[b]], &links[run[a]]);
                    let b_wins = lb.weight > la.weight
                        || (lb.weight == la.weight && lb.length_m >= la.length_m);
                    Some(if b_wins { b } else { a })
                }
                (b, a) => b.or(a),
            };
            if let Some(p) = pick {
                for k in i..j {
                    owner[k - start] = owner[p - start];
                }
            } else {
                for k in i..j {
                    owner[k - start] = i;
                }
            }
        }
        i = j;
    }
    let mut a = start;
    for k in start + 1..=end {
        if k == end || owner[k - start] != owner[a - start] {
            out.push((a, k));
            a = k;
        }
    }
}

#[cfg(test)]
mod tests;
