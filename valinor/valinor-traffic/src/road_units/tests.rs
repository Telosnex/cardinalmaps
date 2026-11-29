use super::*;
use crate::passages::passages;
use crate::ratios::{MIN_STRETCH_M, stretches};
use crate::travel_times::RunReport;

/// An edge of a shape: its ID, length, class, and path piece.
#[derive(Clone, Copy)]
struct E(u64, f64, &'static str, u32);

/// A shape's edges, whole and end to end from 0 m.
fn shape(edges: &[E]) -> Vec<EdgeSpan> {
    let mut at = 0.0;
    edges
        .iter()
        .enumerate()
        .map(|(i, &E(id, len, class, piece))| {
            let e = EdgeSpan {
                seq: u32::try_from(i).unwrap(),
                edge_id: id,
                way_id: id,
                way_forward: true,
                road_class: class.to_owned(),
                edge_length_m: len,
                source: 0.0,
                target: 1.0,
                start_m: at,
                end_m: at + len,
                piece,
            };
            at += len;
            e
        })
        .collect()
}

/// Primary edges of piece 0, `len` meters each.
fn plain(ids: &[u64], len: f64) -> Vec<EdgeSpan> {
    shape(
        &ids.iter()
            .map(|&id| E(id, len, "Primary", 0))
            .collect::<Vec<_>>(),
    )
}

fn units(shapes: &[(Vec<EdgeSpan>, u64)]) -> RoadUnits {
    units_with(shapes, &|_| false)
}

fn units_with(shapes: &[(Vec<EdgeSpan>, u64)], lane: &dyn Fn(&EdgeSpan) -> bool) -> RoadUnits {
    let refs: Vec<(&[EdgeSpan], u64)> = shapes.iter().map(|(e, w)| (e.as_slice(), *w)).collect();
    road_units(&refs, MIN_STRETCH_M, lane).unwrap()
}

/// Each link's edge IDs, in link order.
fn link_edges(u: &RoadUnits) -> Vec<Vec<u64>> {
    u.links
        .iter()
        .map(|l| l.edges.iter().map(|e| e.edge_id).collect())
        .collect()
}

/// A shape's link passes as edge IDs.
fn passes(u: &RoadUnits, shape: usize) -> Vec<Vec<u64>> {
    u.shapes[shape]
        .links
        .iter()
        .map(|p| {
            u.links[p.link as usize]
                .edges
                .iter()
                .map(|e| e.edge_id)
                .collect()
        })
        .collect()
}

/// A shape's segment passes as lists of the links' first edge IDs.
fn segments(u: &RoadUnits, shape: usize) -> Vec<Vec<u64>> {
    u.shapes[shape]
        .segments
        .iter()
        .map(|s| {
            u.segments[s.segment as usize]
                .links
                .iter()
                .map(|&l| u.links[l as usize].edges[0].edge_id)
                .collect()
        })
        .collect()
}

#[test]
fn one_shape_is_one_link() {
    let u = units(&[(plain(&[5, 3, 9], 100.0), 1)]);
    assert_eq!(link_edges(&u), vec![vec![5, 3, 9]]);
    assert!((u.links[0].length_m - 300.0).abs() < 1e-9);
    assert_eq!(segments(&u, 0), vec![vec![5]]);
}

#[test]
fn cut_makes_pieces_of_the_minimum_from_the_start() {
    assert_eq!(cut(&[100.0, 100.0, 100.0], 200.0), vec![(0, 3)]);
    assert_eq!(cut(&[100.0; 4], 200.0), vec![(0, 2), (2, 4)]);
    assert_eq!(cut(&[100.0; 5], 200.0), vec![(0, 2), (2, 5)]);
    assert_eq!(cut(&[250.0, 10.0, 300.0], 200.0), vec![(0, 1), (1, 3)]);
    assert_eq!(cut(&[50.0], 200.0), vec![(0, 1)]);
    assert!(cut(&[], 200.0).is_empty());
}

#[test]
fn a_long_chain_is_cut_into_links_of_one_chain() {
    let u = units(&[(plain(&[9, 8, 7, 6, 5, 4, 3], 100.0), 1)]);
    // 700 m of through steps: 200, 200, and 300 m, numbered by their first edges.
    assert_eq!(link_edges(&u), vec![vec![5, 4, 3], vec![7, 6], vec![9, 8]]);
    let chain: Vec<(usize, u32)> = u
        .links
        .iter()
        .map(|l| (l.chain, l.chain_position))
        .collect();
    assert_eq!(chain, vec![(2, 2), (2, 1), (2, 0)]);
    assert_eq!(segments(&u, 0), vec![vec![9], vec![7], vec![5]]);
}

#[test]
fn a_branch_cuts_where_shapes_part() {
    let u = units(&[
        (plain(&[1, 2, 3, 4], 100.0), 1),
        (plain(&[1, 2, 5, 6], 100.0), 1),
    ]);
    assert_eq!(link_edges(&u), vec![vec![1, 2], vec![3, 4], vec![5, 6]]);
    assert_eq!(passes(&u, 0), vec![vec![1, 2], vec![3, 4]]);
    assert_eq!(passes(&u, 1), vec![vec![1, 2], vec![5, 6]]);
    assert_eq!(u.links[0].shapes, 2);
    assert_eq!(u.links[1].shapes, 1);
}

#[test]
fn a_merge_cuts_where_shapes_meet() {
    let u = units(&[
        (plain(&[1, 2, 7, 8], 100.0), 1),
        (plain(&[3, 4, 7, 8], 100.0), 1),
    ]);
    assert_eq!(link_edges(&u), vec![vec![1, 2], vec![3, 4], vec![7, 8]]);
}

#[test]
fn a_shape_ending_mid_street_cuts_there() {
    let u = units(&[(plain(&[1, 2, 3, 4], 100.0), 1), (plain(&[1, 2], 100.0), 1)]);
    assert_eq!(link_edges(&u), vec![vec![1, 2], vec![3, 4]]);
    // Starting mid-street too.
    let u = units(&[(plain(&[1, 2, 3, 4], 100.0), 1), (plain(&[3, 4], 100.0), 1)]);
    assert_eq!(link_edges(&u), vec![vec![1, 2], vec![3, 4]]);
}

#[test]
fn a_part_edge_is_left_out_and_the_shape_ends_before_it() {
    let mut b = plain(&[1, 2, 3], 100.0);
    b[2].target = 0.5;
    b[2].end_m = b[2].start_m + 50.0;
    let u = units(&[(plain(&[1, 2, 3, 4], 100.0), 1), (b, 1)]);
    assert_eq!(link_edges(&u), vec![vec![1, 2], vec![3, 4]]);
    assert_eq!(passes(&u, 1), vec![vec![1, 2]]);
    // Edge 3's length comes from the shape covering it whole only.
    assert!((u.links[1].edges[0].length_m - 100.0).abs() < 1e-9);
}

#[test]
fn a_shape_passing_an_edge_twice() {
    // Round a block and on: 1 2 3 back to 1 2, then 4.
    let u = units(&[(plain(&[1, 2, 3, 1, 2, 4], 100.0), 1)]);
    assert_eq!(link_edges(&u), vec![vec![1, 2], vec![3], vec![4]]);
    assert_eq!(
        passes(&u, 0),
        vec![vec![1, 2], vec![3], vec![1, 2], vec![4]]
    );
    assert_eq!(u.links[0].shapes, 1, "one shape, passing twice");
    assert_eq!(u.links[0].weight, 2);
    // The same steps both times make one link of a loop and its lead-in.
    let u = units(&[(plain(&[1, 2, 3, 2, 3], 100.0), 1)]);
    assert_eq!(link_edges(&u), vec![vec![1], vec![2, 3]]);
}

#[test]
fn class_and_bus_lane_changes_cut_links() {
    let a = shape(&[
        E(1, 100.0, "Primary", 0),
        E(2, 100.0, "Primary", 0),
        E(3, 100.0, "Secondary", 0),
        E(4, 100.0, "Secondary", 0),
        E(5, 100.0, "Secondary", 0),
    ]);
    let u = units_with(&[(a, 1)], &|e| e.edge_id == 5);
    assert_eq!(link_edges(&u), vec![vec![1, 2], vec![3, 4], vec![5]]);
    assert!(u.links[2].bus_lane);
    // Segments don't join across them either: the 100 m lane link stays short.
    assert_eq!(segments(&u, 0), vec![vec![1], vec![3], vec![5]]);
}

#[test]
fn a_path_break_cuts_links_and_segments() {
    let a = shape(&[
        E(1, 300.0, "Primary", 0),
        E(2, 50.0, "Primary", 0),
        E(3, 50.0, "Primary", 1),
        E(4, 300.0, "Primary", 1),
    ]);
    let u = units(&[(a, 1)]);
    assert_eq!(link_edges(&u), vec![vec![1, 2], vec![3, 4]]);
    assert_eq!(segments(&u, 0), vec![vec![1], vec![3]]);
}

/// P (300 m) then a 50 m link s at a fork, then N1 or N2 (300 m each); a third shape leaves
/// P for M before s, and a fourth, of weight `d`, joins N1 from elsewhere.
fn fork(d: u64) -> RoadUnits {
    let p = |n: u64| {
        shape(&[
            E(10, 300.0, "Primary", 0),
            E(20, 50.0, "Primary", 0),
            E(n, 300.0, "Primary", 0),
        ])
    };
    let c = shape(&[E(10, 300.0, "Primary", 0), E(50, 300.0, "Primary", 0)]);
    let d_shape = shape(&[E(60, 300.0, "Primary", 0), E(30, 300.0, "Primary", 0)]);
    units(&[(p(30), 1), (p(40), 1), (c, 1), (d_shape, d)])
}

#[test]
fn a_short_link_at_a_branch_joins_the_busier_neighbour() {
    let u = fork(1);
    assert_eq!(
        link_edges(&u),
        vec![vec![10], vec![20], vec![30], vec![40], vec![50], vec![60]]
    );
    // P carries three trips, N1 two, N2 one: s joins P on both shapes that pass it, making
    // one segment [P, s] they share, beside P alone for the third.
    assert_eq!(segments(&u, 0), vec![vec![10, 20], vec![30]]);
    assert_eq!(segments(&u, 1), vec![vec![10, 20], vec![40]]);
    assert_eq!(segments(&u, 2), vec![vec![10], vec![50]]);
    let ps = &u.segments[u.shapes[0].segments[0].segment as usize];
    assert_eq!((ps.shapes, ps.weight, ps.length_m), (2, 2, 350.0));
    // Where N1 is busier than P, s joins N1 on that shape only: overlapping segments that
    // share s.
    let u = fork(10);
    assert_eq!(segments(&u, 0), vec![vec![10], vec![20, 30]]);
    assert_eq!(segments(&u, 1), vec![vec![10, 20], vec![40]]);
}

#[test]
fn a_short_run_with_no_long_neighbour_stays_short() {
    let u = units(&[(plain(&[1, 2], 60.0), 1), (plain(&[1, 3], 60.0), 1)]);
    assert_eq!(segments(&u, 0), vec![vec![1, 2]]);
    assert_eq!(segments(&u, 1), vec![vec![1, 3]]);
    assert!(u.segments.iter().all(|s| s.length_m < MIN_STRETCH_M));
}

fn link(length_m: f64, weight: u64) -> Link {
    Link {
        edges: Vec::new(),
        length_m,
        road_class: "Primary".to_owned(),
        bus_lane: false,
        chain: 0,
        chain_position: 0,
        shapes: 1,
        weight,
    }
}

#[test]
fn long_runs_of_short_links_are_cut_from_the_start() {
    let links: Vec<Link> = [80.0, 80.0, 80.0, 80.0, 80.0, 300.0, 90.0]
        .iter()
        .map(|&l| link(l, 1))
        .collect();
    let run: Vec<usize> = (0..links.len()).collect();
    // 80+80+80 = 240, then 80+80 = 160 is short and joins it; the 300 m link stands alone,
    // and the 90 m tail joins it.
    assert_eq!(
        segment_groups(&links, &run, MIN_STRETCH_M),
        vec![(0, 5), (5, 7)]
    );
    let links: Vec<Link> = [120.0, 120.0, 120.0, 120.0]
        .iter()
        .map(|&l| link(l, 1))
        .collect();
    assert_eq!(
        segment_groups(&links, &[0, 1, 2, 3], MIN_STRETCH_M),
        vec![(0, 2), (2, 4)]
    );
}

#[test]
fn ids_follow_the_edges_not_the_shape_order() {
    let a = (plain(&[7, 8, 3, 4], 100.0), 1);
    let b = (plain(&[7, 8, 9, 1], 100.0), 2);
    let c = (plain(&[2, 3, 4], 100.0), 1);
    let one = units(&[a.clone(), b.clone(), c.clone()]);
    let two = units(&[c, a, b]);
    assert_eq!(one.links, two.links);
    assert_eq!(one.segments, two.segments);
    assert_eq!(one.shapes[0], two.shapes[1]);
    // Links by first edge ID.
    let firsts: Vec<u64> = one.links.iter().map(|l| l.edges[0].edge_id).collect();
    assert!(firsts.is_sorted());
}

fn report(t: i64, along: f64, stopped: bool) -> RunReport {
    RunReport {
        timestamp: t,
        along_m: along,
        stopped,
    }
}

#[test]
fn segment_passages_partition_the_run_like_stretches() {
    // Primary edges 1 to 20 between a lead-in and a tail of another class; a second shape
    // leaves after edge 5, so the links (and segments) are edges 1-5 and then three edges
    // each, where the stretches are three edges each from edge 1.
    let mut edges = vec![E(100, 70.0, "Secondary", 0)];
    edges.extend((1..=20).map(|id| E(id, 70.0, "Primary", 0)));
    edges.push(E(101, 70.0, "Secondary", 0));
    let a = shape(&edges);
    let b = plain(&[1, 2, 3, 4, 5, 30, 31, 32], 70.0);
    let u = units(&[(a.clone(), 1), (b, 1)]);
    let road = u.segment_stretches(0, &a);
    let by_shape = stretches(&a, MIN_STRETCH_M, &|_| false);
    let firsts = |s: &[Stretch]| s.iter().map(|s| s.first).collect::<Vec<_>>();
    assert_eq!(firsts(&road), vec![0, 1, 6, 9, 12, 15, 18, 21]);
    assert_eq!(firsts(&by_shape), vec![0, 1, 4, 7, 10, 13, 16, 21]);
    // A run from inside the lead-in to inside the tail, stopping once: both cover edges 1 to
    // 20 and nothing else, and see the same time over them.
    let run: Vec<RunReport> = (0..=105_u32)
        .map(|k| report(1000 + 15 * i64::from(k), 1.0 + 14.5 * f64::from(k), k == 40))
        .collect();
    let by_road = passages(&a, &road, &run);
    let by_stretch = passages(&a, &by_shape, &run);
    let covered = |units: &[Stretch], p: &[crate::passages::Passage]| -> f64 {
        p.iter().map(|x| units[x.stretch].length_m).sum()
    };
    assert_eq!(by_road.len(), 6);
    assert!((covered(&road, &by_road) - 1400.0).abs() < 1e-9);
    assert!((covered(&by_shape, &by_stretch) - 1400.0).abs() < 1e-9);
    let total = |p: &[crate::passages::Passage]| -> (f64, f64, u32) {
        (
            p.iter().map(|x| x.unflagged_s).sum(),
            p.iter().map(|x| x.flagged_s).sum(),
            p.iter().map(|x| x.reports).sum(),
        )
    };
    let (ru, rf, rn) = total(&by_road);
    let (su, sf, sn) = total(&by_stretch);
    assert!(
        (ru - su).abs() < 1e-9 && (rf - sf).abs() < 1e-9,
        "{ru} {su} {rf} {sf}"
    );
    assert_eq!(rn, sn);
    assert!(rf > 0.0);
}
