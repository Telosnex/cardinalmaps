//! Auto costing with `valinor_control_delays` and per-approach scales (see
//! [`crate::control_scales`]), on every transition in the Andorra fixture tiles: each controlled
//! transition's delay is the table's times its approach's scale for the slot, in both modes and
//! both search directions; uncontrolled transitions, approaches the file doesn't list, scales of
//! 1, and scales with the option off all cost exactly what they cost without scales.

use std::collections::{HashMap, HashSet};
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Arc;

use valhalla_graphtile::graph_tile::{DirectedEdge, GraphTile, NodeInfo};
use valhalla_graphtile::tile_provider::{DirectoryGraphTileProvider, GraphTileProvider};
use valhalla_graphtile::{Access, GraphId};
use valhalla_proto::Costing as CostingProto;
use valhalla_proto::costing::Type as CostingType;

use crate::auto::osrm_car_turn_duration;
use crate::control_delay::{
    CONTROL_DELAYS, ControlledMovement, DelaySlot, Movement, controlled_movement,
};
use crate::control_scales::{
    ControlScales, ControlScalesError, FORMAT, SCALE_SLOTS, SLOT_NAMES, VERSION, scale_slot,
};
use crate::costing_options::parse_costing;
use crate::json::JsonValue;
use crate::{
    AnyCosting, Cost, Costing, EdgeLabel, InternalTurn, LabelState, TRAFFIC_LIGHT_PENALTY,
};

fn auto(json: &str, scales: Option<&Arc<ControlScales>>) -> AnyCosting {
    let doc = JsonValue::parse(json.as_bytes()).expect("json");
    let mut proto = CostingProto::default();
    parse_costing(
        &doc,
        "",
        &mut proto,
        &mut Vec::new(),
        Some(CostingType::Auto),
    )
    .expect("options");
    AnyCosting::new(&proto)
        .expect("costing")
        .with_control_scales(scales)
}

pub(crate) fn provider() -> DirectoryGraphTileProvider {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../valhalla-graphtile/fixtures/andorra-tiles");
    DirectoryGraphTileProvider::new(dir, NonZeroUsize::new(16).expect("nonzero"))
}

pub(crate) fn build_id(provider: &DirectoryGraphTileProvider) -> u64 {
    let tile_id = provider
        .tile_ids()
        .expect("tiles")
        .into_iter()
        .next()
        .expect("a tile");
    let tile = provider
        .get_handle_for_tile_containing(tile_id)
        .expect("tile");
    u64::from(tile.header().build_id().value())
}

/// A transition from an approach onto an edge leaving its end node.
pub(crate) struct Transition {
    pub(crate) in_id: GraphId,
    pub(crate) approach: DirectedEdge,
    pub(crate) out_id: GraphId,
    pub(crate) classified: Option<ControlledMovement>,
}

/// Every transition in the fixture (on each node's own level).
pub(crate) fn transitions(provider: &DirectoryGraphTileProvider) -> Vec<Transition> {
    let mut out = Vec::new();
    for tile_id in provider.tile_ids().expect("tiles") {
        let tile = provider
            .get_handle_for_tile_containing(tile_id)
            .expect("tile");
        for node in tile.nodes() {
            let first = u64::from(node.edge_index());
            let count = u64::from(node.edge_count());
            for j in first..first + count {
                let back_id = tile_id.with_feature_index(j).expect("id");
                let Ok(in_id) = provider.get_opposing_edge_id(back_id, &tile) else {
                    continue;
                };
                let approach = provider
                    .with_tile_containing(in_id, |t| t.get_directed_edge(in_id).cloned())
                    .expect("tile")
                    .expect("edge");
                let end_node = tile.get_node(approach.end_node_id()).expect("ends here");
                for i in first..first + count {
                    if i == j {
                        continue;
                    }
                    let out_id = tile_id.with_feature_index(i).expect("id");
                    let edge = tile.get_directed_edge(out_id).expect("edge");
                    let classified = controlled_movement(
                        provider,
                        &tile,
                        end_node,
                        &approach,
                        edge.local_edge_index(),
                    )
                    .expect("classify");
                    out.push(Transition {
                        in_id,
                        approach: approach.clone(),
                        out_id,
                        classified,
                    });
                }
            }
        }
    }
    out
}

/// The scales the test gives an approach: by its graph ID, all 0, all 2, distinct per slot,
/// or none (unlisted).
fn test_scales(in_id: GraphId) -> Option<[f32; SCALE_SLOTS]> {
    match in_id.value() % 4 {
        0 => Some([0.0; SCALE_SLOTS]),
        1 => Some([2.0; SCALE_SLOTS]),
        #[expect(clippy::cast_precision_loss, reason = "small integers")]
        2 => Some(core::array::from_fn(|i| 0.1 + 0.15 * i as f32)),
        _ => None,
    }
}

pub(crate) fn scales_json(
    entries: &[(GraphId, &DirectedEdge, [f32; SCALE_SLOTS])],
    build: u64,
) -> String {
    let approaches: Vec<_> = entries
        .iter()
        .map(|(id, e, s)| {
            serde_json::json!({
                "edge_id": id.value(),
                "end_node_id": e.end_node_id().value(),
                "opposing_local_index": e.opposing_local_index(),
                "scales": s,
            })
        })
        .collect();
    serde_json::json!({
        "format": FORMAT,
        "version": VERSION,
        "tile_build_id": build,
        "slots": SLOT_NAMES,
        "approaches": approaches,
    })
    .to_string()
}

/// The controlled approaches, once each, with the scales [`test_scales`] gives them.
pub(crate) fn listed(
    all: &[Transition],
    uniform: Option<f32>,
) -> Vec<(GraphId, &DirectedEdge, [f32; SCALE_SLOTS])> {
    let mut seen = HashSet::new();
    all.iter()
        // Files list regular edges only; shortcuts take their scales by key.
        .filter(|t| {
            t.classified.is_some()
                && !t.approach.is_shortcut()
                && !t
                    .approach
                    .forward_access()
                    .is_disjoint(Access::Auto | Access::Bus)
                && seen.insert(t.in_id)
        })
        .filter_map(|t| {
            let s = match uniform {
                Some(u) => Some([u; SCALE_SLOTS]),
                None => test_scales(t.in_id),
            };
            s.map(|s| (t.in_id, &t.approach, s))
        })
        .collect()
}

// A Tuesday at 03:30 and 08:30, a Saturday at 12:30, a Sunday at 17:30, and no time.
pub(crate) const TIMES: [Option<u32>; 5] = [
    None,
    Some(2 * 86_400 + 3 * 3_600 + 1_800),
    Some(2 * 86_400 + 8 * 3_600 + 1_800),
    Some(6 * 86_400 + 12 * 3_600 + 1_800),
    Some(17 * 3_600 + 1_800),
];

pub(crate) struct Costs {
    pub(crate) forward: Cost,
    pub(crate) reverse: Cost,
}

pub(crate) fn costs(
    c: &AnyCosting,
    p: &DirectoryGraphTileProvider,
    t: &Transition,
    at: Option<u32>,
) -> Costs {
    let tile = p.get_handle_for_tile_containing(t.out_id).expect("tile");
    let in_tile = p.get_handle_for_tile_containing(t.in_id).expect("tile");
    let edge = tile.get_directed_edge(t.out_id).expect("edge");
    let node = tile.get_node(t.approach.end_node_id()).expect("node");
    let pred = EdgeLabel::new(t.in_id, &t.approach, LabelState::default());
    let forward = c
        .transition_cost_at(edge, &tile, node, &pred, p, false, at)
        .expect("forward");
    let reverse = c
        .transition_cost_reverse_at(
            t.approach.opposing_local_index(),
            node,
            &t.approach,
            edge,
            &pred,
            &in_tile,
            p,
            false,
            InternalTurn::NoTurn,
            false,
            at,
        )
        .expect("reverse");
    Costs { forward, reverse }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one walk over every transition, with its checks inline"
)]
fn scaled_delays_in_both_modes_and_directions() {
    let p = provider();
    let all = transitions(&p);
    let build = build_id(&p);
    let entries = listed(&all, None);
    let by_key: HashMap<(GraphId, u8), (GraphId, [f32; SCALE_SLOTS])> = entries
        .iter()
        .map(|(id, e, s)| ((e.end_node_id(), e.opposing_local_index()), (*id, *s)))
        .collect();
    let scales = Arc::new(ControlScales::from_json(&scales_json(&entries, build)).unwrap());
    scales
        .verify(&p, build)
        .expect("the scales match the fixture");
    let modes = [
        ("{}", r#"{"valinor_control_delays": "by_movement"}"#, true),
        (
            "{}",
            r#"{"valinor_control_delays": "straight_through"}"#,
            false,
        ),
    ];
    let off = auto("{}", None);
    let off_scaled = auto("{}", Some(&scales));
    let (mut zero, mut double, mut by_slot, mut unlisted) = (0u32, 0u32, 0u32, 0u32);
    let mut shortcuts = 0u32;
    for (_, on_json, by_movement) in modes {
        let on = auto(on_json, None);
        let scaled = auto(on_json, Some(&scales));
        for t in &all {
            let tile = p.get_handle_for_tile_containing(t.out_id).expect("tile");
            let edge = tile.get_directed_edge(t.out_id).expect("edge");
            let node = tile.get_node(t.approach.end_node_id()).expect("node");
            for at in TIMES {
                let base = costs(&off, &p, t, at);
                // Scales do nothing with the option off.
                let off_s = costs(&off_scaled, &p, t, at);
                assert_eq!(off_s.forward, base.forward);
                assert_eq!(off_s.reverse, base.reverse);
                let plain = costs(&on, &p, t, at);
                let s = costs(&scaled, &p, t, at);
                let Some(m) = t.classified else {
                    assert_eq!(s.forward, plain.forward, "{} -> {}", t.in_id, t.out_id);
                    assert_eq!(
                        s.reverse, plain.reverse,
                        "{} -> {} (reverse)",
                        t.in_id, t.out_id
                    );
                    continue;
                };
                // A shortcut takes the scales of the regular edge with its key.
                let listed = by_key
                    .get(&(t.approach.end_node_id(), t.approach.opposing_local_index()))
                    .copied();
                if t.approach.is_shortcut() && listed.is_some() {
                    shortcuts += 1;
                }
                let Some((scale_id, scale_row)) = listed else {
                    // Unlisted: the table as is, exactly.
                    assert_eq!(s.forward, plain.forward);
                    assert_eq!(s.reverse, plain.reverse);
                    unlisted += 1;
                    continue;
                };
                let k = scale_row[scale_slot(at)];
                match scale_id.value() % 4 {
                    0 => zero += 1,
                    1 => double += 1,
                    _ => by_slot += 1,
                }
                let slot = DelaySlot::of_seconds_of_week(at);
                let table = if by_movement {
                    CONTROL_DELAYS.get(slot, m)
                } else {
                    CONTROL_DELAYS.get(
                        slot,
                        ControlledMovement {
                            movement: Movement::Straight,
                            ..m
                        },
                    )
                };
                // Against the option off: the scaled delay in place of the light (straight
                // through, and U-turns by movement) or of the whole turn time (by movement).
                let replaced = if by_movement && m.movement != Movement::Reverse {
                    osrm_car_turn_duration(edge, node, t.approach.opposing_local_index())
                } else if node.is_traffic_signal() {
                    #[expect(clippy::cast_possible_truncation, reason = "a small constant")]
                    let light = TRAFFIC_LIGHT_PENALTY as f32;
                    light
                } else {
                    0.0
                };
                let secs = base.forward.secs - replaced + k * table;
                assert!(
                    (s.forward.secs - secs).abs() < 1e-3,
                    "{} -> {} at {at:?}: {:?}, expected {secs} s (scale {k}, delay {table})",
                    t.in_id,
                    t.out_id,
                    s.forward
                );
                // Scaled against unscaled: the difference is the delay's share taken off, in
                // time and in cost, in both directions alike.
                let less = (1.0 - k) * table;
                for (dir, scaled, unscaled) in [
                    ("forward", s.forward, plain.forward),
                    ("reverse", s.reverse, plain.reverse),
                ] {
                    assert!(
                        (unscaled.secs - scaled.secs - less).abs() < 1e-3
                            && (unscaled.cost - scaled.cost - less).abs() < 1e-3,
                        "{} -> {} ({dir}, at {at:?}): {scaled:?} against {unscaled:?}, scale {k}",
                        t.in_id,
                        t.out_id
                    );
                }
                assert!((s.forward.secs - s.reverse.secs).abs() < 1e-3);
                assert!((s.forward.cost - s.reverse.cost).abs() < 1e-3);
                if k == 0.0 {
                    assert!(s.forward.secs <= plain.forward.secs - table + 1e-3);
                }
            }
        }
    }
    assert!(
        zero > 0 && double > 0 && by_slot > 0 && unlisted > 0 && shortcuts > 0,
        "{zero} at scale 0, {double} at 2, {by_slot} by slot, {unlisted} unlisted, \
         {shortcuts} through shortcuts"
    );
}

#[test]
fn scales_of_one_change_nothing() {
    let p = provider();
    let all = transitions(&p);
    let build = build_id(&p);
    let ones =
        Arc::new(ControlScales::from_json(&scales_json(&listed(&all, Some(1.0)), build)).unwrap());
    assert!(!ones.is_empty());
    for json in [
        r#"{"valinor_control_delays": "by_movement"}"#,
        r#"{"valinor_control_delays": "straight_through"}"#,
    ] {
        let (plain, with) = (auto(json, None), auto(json, Some(&ones)));
        for t in all.iter().filter(|t| t.classified.is_some()) {
            for at in TIMES {
                let (a, b) = (costs(&plain, &p, t, at), costs(&with, &p, t, at));
                assert_eq!(a.forward, b.forward);
                assert_eq!(a.reverse, b.reverse);
            }
        }
    }
}

#[test]
fn verify_catches_another_build_and_wrong_edges() {
    let p = provider();
    let all = transitions(&p);
    let build = build_id(&p);
    let good = listed(&all, Some(1.0));
    let scales = ControlScales::from_json(&scales_json(&good, build)).unwrap();
    assert!(matches!(
        scales.verify(&p, build + 1),
        Err(ControlScalesError::BuildId { .. })
    ));
    // An approach listed with another edge's ID (so its key doesn't match the edge).
    let (id, e, s) = good[0];
    let (other, ..) = good[1];
    let swapped = scales_json(&[(other, e, s)], build);
    assert!(matches!(
        ControlScales::from_json(&swapped)
            .unwrap()
            .verify(&p, build),
        Err(ControlScalesError::Edge { .. })
    ));
    // An uncontrolled edge.
    let plain = all
        .iter()
        .find(|t| {
            t.classified.is_none()
                && !t.approach.has_traffic_signal()
                && !t.approach.has_stop_sign()
                && !p
                    .with_tile_containing(t.approach.end_node_id(), |tile| {
                        tile.get_node(t.approach.end_node_id())
                            .is_ok_and(NodeInfo::is_traffic_signal)
                    })
                    .expect("tile")
        })
        .expect("an uncontrolled approach");
    let uncontrolled = scales_json(&[(plain.in_id, &plain.approach, s)], build);
    let err = ControlScales::from_json(&uncontrolled)
        .unwrap()
        .verify(&p, build)
        .unwrap_err();
    assert!(err.to_string().contains("no signal or stop sign"), "{err}");
    // Tile hashes: the right one passes, another fails.
    let tile = id.tile_base_id();
    let hash = p
        .with_tile_containing(tile, |t| t.header().tile_hash().value())
        .expect("tile");
    let with_hash = |h: u64| {
        let mut v: serde_json::Value = serde_json::from_str(&scales_json(&good, build)).unwrap();
        v["tile_hashes"] = serde_json::json!([[tile.value(), h]]);
        ControlScales::from_json(&v.to_string()).unwrap()
    };
    assert!(with_hash(hash).has_tile_hashes());
    with_hash(hash)
        .verify(&p, build)
        .expect("the tile's own hash");
    assert!(matches!(
        with_hash(hash ^ 1).verify(&p, build),
        Err(ControlScalesError::TileHash { .. })
    ));
    assert!(!scales.has_tile_hashes());
    // A tile ID that isn't a base ID.
    let mut v: serde_json::Value = serde_json::from_str(&scales_json(&good, build)).unwrap();
    v["tile_hashes"] = serde_json::json!([[id.value(), hash]]);
    assert!(
        id != tile
            && matches!(
                ControlScales::from_json(&v.to_string()),
                Err(ControlScalesError::TileId { .. })
            )
    );
    // An edge that isn't in the tiles.
    let missing = id.with_feature_index(2_000_000).expect("id");
    let gone = scales_json(&[(missing, e, s)], build);
    assert!(
        ControlScales::from_json(&gone)
            .unwrap()
            .verify(&p, build)
            .is_err()
    );
}

/// The keys [`ControlScales::scale`] relies on, among edges cars or buses drive along
/// (a few footways between levels share keys, and auto costing never leaves one):
/// regular edges' keys are unique, and every shortcut has the key of exactly one of them,
/// of the shortcut's class and no longer (the last edge the shortcut supersedes).
#[test]
fn every_shortcut_shares_its_key_with_the_last_edge_it_supersedes() {
    let p = provider();
    let mut regular: HashMap<(GraphId, u8), Vec<DirectedEdge>> = HashMap::new();
    let mut shortcuts = Vec::new();
    for tile_id in p.tile_ids().expect("tiles") {
        let tile = p.get_handle_for_tile_containing(tile_id).expect("tile");
        for e in tile.directed_edges() {
            let key = (e.end_node_id(), e.opposing_local_index());
            if e.forward_access().is_disjoint(Access::Auto | Access::Bus) {
                continue;
            }
            if e.is_shortcut() {
                shortcuts.push(e.clone());
            } else {
                regular.entry(key).or_default().push(e.clone());
            }
        }
    }
    assert!(!shortcuts.is_empty());
    assert!(
        regular.values().all(|v| v.len() == 1),
        "regular keys are unique"
    );
    for s in &shortcuts {
        let r = regular
            .get(&(s.end_node_id(), s.opposing_local_index()))
            .expect("a regular edge with the shortcut's key");
        // Valhalla marks only the first superseded edge, so the last can't be told by a flag;
        // it is of the shortcut's class, and no longer.
        assert!(
            r[0].classification() == s.classification() && r[0].length() <= s.length(),
            "shortcut to {:?}: {:?} {} m against {:?} {} m",
            s.end_node_id(),
            r[0].classification(),
            r[0].length(),
            s.classification(),
            s.length()
        );
    }
}
