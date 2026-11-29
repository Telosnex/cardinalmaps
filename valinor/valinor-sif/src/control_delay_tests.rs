//! Auto costing with `valinor_control_delays`, on every transition in the Andorra fixture tiles:
//! uncontrolled transitions cost exactly what they cost without the option, in either mode;
//! by movement, controlled ones take the table's delay in place of the turn time;
//! straight through, they take the straight-through delay in place of the light penalty only;
//! and forward and reverse searches charge the same.

use std::num::NonZeroUsize;
use std::path::PathBuf;

use valhalla_graphtile::GraphId;
use valhalla_graphtile::graph_tile::GraphTile;
use valhalla_graphtile::tile_provider::{DirectoryGraphTileProvider, GraphTileProvider};
use valhalla_proto::Costing as CostingProto;
use valhalla_proto::costing::Options as CostingOptionsProto;
use valhalla_proto::costing::Type as CostingType;
use valhalla_proto::costing::options::ValinorControlDelays;
use valhalla_proto::prost::Message;

use crate::auto::osrm_car_turn_duration;
use crate::control_delay::{
    CONTROL_DELAYS, Control, ControlledMovement, DelaySlot, Movement, controlled_movement,
};
use crate::costing_options::parse_costing;
use crate::dynamic::options_of;
use crate::json::JsonValue;
use crate::{AnyCosting, Costing, EdgeLabel, InternalTurn, LabelState, TRAFFIC_LIGHT_PENALTY};

fn auto(json: &str) -> AnyCosting {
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
    AnyCosting::new(&proto).expect("costing")
}

#[test]
fn the_option_parses_and_defaults_off() {
    let parsed = |json: &str| {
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
        options_of(&proto).valinor_control_delays()
    };
    let (off, by_movement, straight) = (
        ValinorControlDelays::Off,
        ValinorControlDelays::ByMovement,
        ValinorControlDelays::StraightThrough,
    );
    assert_eq!(parsed("{}"), off);
    // A boolean, as the option was before it had modes.
    assert_eq!(parsed(r#"{"valinor_control_delays": true}"#), by_movement);
    // As mainline reads flags: `"1"` is true, `"true"` isn't a boolean.
    assert_eq!(parsed(r#"{"valinor_control_delays": "1"}"#), by_movement);
    assert_eq!(parsed(r#"{"valinor_control_delays": "true"}"#), off);
    assert_eq!(parsed(r#"{"valinor_control_delays": 1}"#), by_movement);
    assert_eq!(parsed(r#"{"valinor_control_delays": false}"#), off);
    // Modes by name.
    assert_eq!(parsed(r#"{"valinor_control_delays": "off"}"#), off);
    assert_eq!(
        parsed(r#"{"valinor_control_delays": "by_movement"}"#),
        by_movement
    );
    assert_eq!(
        parsed(r#"{"valinor_control_delays": "straight_through"}"#),
        straight
    );
    // Values it can't read leave the default, as mainline's flags do.
    assert_eq!(parsed(r#"{"valinor_control_delays": "straight"}"#), off);
    assert_eq!(parsed(r#"{"valinor_control_delays": [true]}"#), off);
    assert_eq!(parsed(r#"{"valinor_control_delays": null}"#), off);
}

/// The proto field was a bool before it had modes: `true` on the wire still reads as by movement.
#[test]
fn the_old_wire_bool_reads_as_by_movement() {
    // Field 1000, varint: key (1000 << 3) = 8000 = 0xc0 0x3e, then the value 1.
    let bytes = [0xc0, 0x3e, 0x01];
    let options = <CostingOptionsProto as Message>::decode(&bytes[..]).expect("decode");
    assert_eq!(
        options.valinor_control_delays(),
        ValinorControlDelays::ByMovement
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one walk over every transition, with its checks inline"
)]
fn controlled_transitions_take_the_table_and_others_are_untouched() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../valhalla-graphtile/fixtures/andorra-tiles");
    let provider = DirectoryGraphTileProvider::new(dir, NonZeroUsize::new(16).expect("nonzero"));
    let off = auto("{}");
    let on = auto(r#"{"valinor_control_delays": true}"#);
    let straight = auto(r#"{"valinor_control_delays": "straight_through"}"#);
    // A Tuesday: 03:30 (night) and 08:30 (morning peak), and no time.
    let times = [
        None,
        Some(2 * 86_400 + 3 * 3_600 + 1_800),
        Some(2 * 86_400 + 8 * 3_600 + 1_800),
    ];
    let (mut uncontrolled, mut signals, mut stop_signs) = (0u32, 0u32, 0u32);
    for tile_id in provider.tile_ids().expect("tiles") {
        let tile = provider
            .get_handle_for_tile_containing(tile_id)
            .expect("tile");
        for node in tile.nodes() {
            let first = u64::from(node.edge_index());
            let count = u64::from(node.edge_count());
            for j in first..first + count {
                let out_id = tile_id.with_feature_index(j).expect("id");
                let Ok(in_id) = provider.get_opposing_edge_id(out_id, &tile) else {
                    continue;
                };
                let in_tile = provider
                    .get_handle_for_tile_containing(in_id)
                    .expect("tile");
                let approach = in_tile.get_directed_edge(in_id).expect("edge").clone();
                let pred = EdgeLabel::new(in_id, &approach, LabelState::default());
                let end = approach.end_node_id();
                let end_node = tile.get_node(end).expect("the approach ends here");
                for i in first..first + count {
                    if i == j {
                        continue;
                    }
                    let edge_id: GraphId = tile_id.with_feature_index(i).expect("id");
                    let edge = tile.get_directed_edge(edge_id).expect("edge");
                    let classified = controlled_movement(
                        &provider,
                        &tile,
                        end_node,
                        &approach,
                        edge.local_edge_index(),
                    )
                    .expect("classify");
                    for &t in &times {
                        let f = |c: &AnyCosting| {
                            c.transition_cost_at(edge, &tile, node, &pred, &provider, false, t)
                                .expect("forward")
                        };
                        // The reverse search sees the same transition from the edge leaving.
                        let r = |c: &AnyCosting| {
                            c.transition_cost_reverse_at(
                                approach.opposing_local_index(),
                                node,
                                &approach,
                                edge,
                                &pred,
                                &in_tile,
                                &provider,
                                false,
                                InternalTurn::NoTurn,
                                false,
                                t,
                            )
                            .expect("reverse")
                        };
                        let (f_off, f_on, r_off, r_on) = (f(&off), f(&on), r(&off), r(&on));
                        let (f_st, r_st) = (f(&straight), r(&straight));
                        match classified {
                            None => {
                                assert_eq!(f_on, f_off, "{in_id} -> {edge_id}");
                                assert_eq!(r_on, r_off, "{in_id} -> {edge_id} (reverse)");
                                assert_eq!(f_st, f_off, "{in_id} -> {edge_id} (straight through)");
                                assert_eq!(r_st, r_off, "{in_id} -> {edge_id} (straight, reverse)");
                                uncontrolled += 1;
                            }
                            Some(m) => {
                                let slot = DelaySlot::of_seconds_of_week(t);
                                // Straight through: every movement, U-turns too, adds the
                                // straight-through delay in time and cost and loses the light
                                // penalty from its time; the rest is as without the option.
                                let straight_delay = CONTROL_DELAYS.get(
                                    slot,
                                    ControlledMovement {
                                        movement: Movement::Straight,
                                        ..m
                                    },
                                );
                                let light = if node.is_traffic_signal() {
                                    #[expect(
                                        clippy::cast_possible_truncation,
                                        reason = "a small constant"
                                    )]
                                    let p = TRAFFIC_LIGHT_PENALTY as f32;
                                    p
                                } else {
                                    0.0
                                };
                                for (c, c_off, dir) in
                                    [(f_st, f_off, "forward"), (r_st, r_off, "reverse")]
                                {
                                    let secs = c_off.secs - light + straight_delay;
                                    let cost = c_off.cost + straight_delay;
                                    assert!(
                                        (c.secs - secs).abs() < 1e-3
                                            && (c.cost - cost).abs() < 1e-3,
                                        "{in_id} -> {edge_id} ({dir}): {c:?}, \
                                         expected {secs} s and cost {cost}"
                                    );
                                }
                                let delay = CONTROL_DELAYS.get(slot, m);
                                assert!(delay > 0.0);
                                if m.movement != Movement::Reverse {
                                    let turn = osrm_car_turn_duration(
                                        edge,
                                        node,
                                        approach.opposing_local_index(),
                                    );
                                    let expected = f_off.secs - turn + delay;
                                    assert!(
                                        (f_on.secs - expected).abs() < 1e-3,
                                        "{in_id} -> {edge_id}: {f_on:?}, expected {expected} s"
                                    );
                                }
                                let (df, dr) = (f_on.secs - f_off.secs, r_on.secs - r_off.secs);
                                assert!((df - dr).abs() < 1e-3, "{in_id} -> {edge_id}: {df} {dr}");
                                match m.control {
                                    Control::Signal => signals += 1,
                                    Control::StopSign => stop_signs += 1,
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    assert!(
        uncontrolled > 1000,
        "{uncontrolled} uncontrolled transitions"
    );
    assert!(
        signals > 0 && stop_signs > 0,
        "{signals} at signals, {stop_signs} at stop signs"
    );
}
