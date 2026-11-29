//! Regional speed profiles on the Andorra fixture tiles (two of them carry generated predicted
//! speeds): speeds an edge has in its tile win, the profile fills in only what it lacks,
//! edges are placed by their start node, and a profile that covers no edge changes nothing.

use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};

use enumset::EnumSet;
use serde_json::{Value, json};
use valhalla_graphtile::graph_tile::predicted_speeds::{DEFAULT_FLOW_MASK, FlowSource};
use valhalla_graphtile::graph_tile::{DirectedEdge, GraphTile};
use valhalla_graphtile::tile_provider::{DirectoryGraphTileProvider, GraphTileProvider};
use valhalla_graphtile::{GraphId, RoadClass, RoadUse};
use valhalla_proto::Costing as CostingProto;
use valhalla_proto::costing::Type as CostingType;
use zerocopy::{FromBytes, IntoBytes};

use crate::costing::edge_speed;
use crate::costing_options::parse_costing;
use crate::json::JsonValue;
use crate::speed_profile::{Row, SpeedProfile, class_name};
use crate::{AnyCosting, Costing};

/// Tuesday 08:10 and 03:10, local time, in seconds from Sunday 00:00.
const PEAK: u32 = 2 * 86_400 + 8 * 3_600 + 600;
const NIGHT: u32 = 2 * 86_400 + 3 * 3_600 + 600;

static TILES: LazyLock<DirectoryGraphTileProvider> = LazyLock::new(|| {
    DirectoryGraphTileProvider::new(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/andorra-predicted-tiles"),
        NonZeroUsize::new(8).expect("nonzero"),
    )
});

/// Time factors by class: weekday hours slow down by class, other days less;
/// untimed and free flow have values of their own, so each source can be told apart.
fn class_table(class: RoadClass) -> Value {
    let k = f64::from(class.discriminant());
    let weekday: Vec<f64> = (0..24)
        .map(|h| 1.0 + 0.02 * k + if (7..10).contains(&h) { 0.4 } else { 0.05 })
        .collect();
    json!({
        "weekday": weekday,
        "saturday": vec![1.1 + 0.01 * k; 24],
        "sunday": vec![1.05; 24],
        "untimed": 1.3 + 0.01 * k,
        "free_flow": 1.02,
    })
}

/// A profile over a rectangle with a hard edge, profiling every class but service roads.
fn profile(west: f64, south: f64, east: f64, north: f64) -> Arc<SpeedProfile> {
    profile_of_version(1, [west, south, east, north])
}

/// [`profile`] in a file of a version (version 2 keeps motorway ramps at their default).
fn profile_of_version(version: u32, bounds: [f64; 4]) -> Arc<SpeedProfile> {
    let [west, south, east, north] = bounds;
    let mut classes: serde_json::Map<String, Value> = [
        RoadClass::Motorway,
        RoadClass::Trunk,
        RoadClass::Primary,
        RoadClass::Secondary,
        RoadClass::Tertiary,
        RoadClass::Unclassified,
        RoadClass::Residential,
    ]
    .into_iter()
    .map(|c| (class_name(c).to_owned(), class_table(c)))
    .collect();
    let mut keep_default = vec!["service_other"];
    if version >= 2 {
        for c in classes.values_mut() {
            c["kind"] = json!("hourly");
        }
        keep_default.push("motorway_ramp");
    }
    let v = json!({
        "format": "valinor_speed_profile",
        "version": version,
        "regions": [{
            "name": "test",
            "area": {"type": "Polygon", "coordinates": [[
                [west, south], [east, south], [east, north], [west, north], [west, south]
            ]]},
            "taper_m": 0,
            "classes": classes,
            "keep_default": keep_default,
        }],
    });
    Arc::new(SpeedProfile::from_json(&v.to_string()).expect("valid profile"))
}

/// All of Andorra, and more.
fn andorra() -> Arc<SpeedProfile> {
    profile(0.0, 41.0, 3.0, 44.0)
}

/// Every edge in the fixture tiles: its ID, the edge, and its start node's position,
/// found by walking each node's edges (independently of how the profile finds start nodes).
fn edges() -> Vec<(GraphId, DirectedEdge, (f64, f64))> {
    let provider = &*TILES;
    let mut out = Vec::new();
    for tile_id in provider.tile_ids().expect("tile ids") {
        provider
            .with_tile_containing(tile_id, |tile| {
                let sw = tile.header().sw_corner();
                for node in tile.nodes() {
                    let c = node.coordinate_f64(sw);
                    let first = node.edge_index();
                    for i in first..first + u32::from(node.edge_count()) {
                        let id = tile_id.with_feature_index(u64::from(i)).expect("id");
                        let edge = tile.get_directed_edge(id).expect("edge");
                        out.push((id, edge.clone(), (c.x, c.y)));
                    }
                }
            })
            .expect("tile");
    }
    out
}

/// An edge's speed and sources, with or without a profile, as auto costing picks them.
fn speed(
    profile: Option<&SpeedProfile>,
    id: GraphId,
    mask: EnumSet<FlowSource>,
    seconds: Option<u32>,
) -> (u32, EnumSet<FlowSource>) {
    TILES
        .with_tile_containing(id, |tile| {
            let edge = tile.get_directed_edge(id).expect("edge");
            edge_speed(tile, edge, id, mask.as_repr(), seconds, false, profile)
        })
        .expect("tile")
        .expect("speed")
}

/// What the profile gives an edge it covers: its default speed times the ratio, rounded as
/// mainline rounds predicted speeds.
fn expected_kph(edge: &DirectedEdge, ratio: f32) -> u32 {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a small positive speed"
    )]
    let kph = ((f32::from(edge.speed()) * ratio).max(0.5) + 0.5) as u32;
    kph
}

/// Whether the profile may fill in an edge's speeds at all.
fn fillable(edge: &DirectedEdge) -> bool {
    edge.classification() != RoadClass::ServiceOther && edge.speed() > 0 && edge.is_road()
}

#[test]
fn a_profile_away_from_the_tiles_changes_nothing() {
    // A region in Washington State: no Andorra edge is in it or its band.
    let far = profile(-122.5, 47.2, -121.8, 47.9);
    let mut checked = 0;
    for (id, _, _) in edges() {
        {
            for mask in [
                DEFAULT_FLOW_MASK,
                FlowSource::FreeFlow.into(),
                EnumSet::empty(),
            ] {
                for seconds in [None, Some(PEAK), Some(NIGHT)] {
                    assert_eq!(
                        speed(Some(&far), id, mask, seconds),
                        speed(None, id, mask, seconds),
                        "{id} {mask:?} {seconds:?}"
                    );
                }
            }
            checked += 1;
        }
    }
    assert!(checked > 1000, "only {checked} edges");
}

#[test]
fn edges_keep_their_own_speeds_and_take_the_rest_from_the_profile() {
    let p = andorra();
    let (mut own_predicted, mut filled, mut kept) = (0, 0, 0);
    for (id, edge, (lon, lat)) in edges() {
        let edge = &edge;
        let mainline = |mask: EnumSet<FlowSource>, s| speed(None, id, mask, s);
        let with = |mask: EnumSet<FlowSource>, s| speed(Some(&p), id, mask, s);
        if !fillable(edge) {
            // Service roads (kept at their default), ferries, and edges without a speed.
            for s in [None, Some(PEAK), Some(NIGHT)] {
                assert_eq!(with(DEFAULT_FLOW_MASK, s), mainline(DEFAULT_FLOW_MASK, s));
            }
            kept += 1;
            continue;
        }
        let class = edge.classification();
        // With a time: an edge's own predicted speeds win; others take the profile's.
        if edge.has_predicted_speed() {
            for s in [PEAK, NIGHT] {
                let tile = mainline(DEFAULT_FLOW_MASK, Some(s));
                assert_eq!(tile.1, EnumSet::only(FlowSource::Predicted));
                assert_eq!(with(DEFAULT_FLOW_MASK, Some(s)), tile, "{id}");
            }
            own_predicted += 1;
        } else {
            for s in [PEAK, NIGHT] {
                let ratio = p.ratio(class, lon, lat, Some(s));
                assert_eq!(
                    with(DEFAULT_FLOW_MASK, Some(s)),
                    (expected_kph(edge, ratio), FlowSource::Predicted.into()),
                    "{id} at {s}"
                );
            }
            filled += 1;
        }
        // Without a time: the edge's own constrained flow speed, else the profile's
        // untimed one.
        let untimed = if edge.constrained_flow_speed() > 0 {
            mainline(DEFAULT_FLOW_MASK, None)
        } else {
            (
                expected_kph(edge, p.ratio(class, lon, lat, None)),
                FlowSource::ConstrainedFlow.into(),
            )
        };
        assert_eq!(with(DEFAULT_FLOW_MASK, None), untimed, "{id} untimed");
        // A mask without predicted speeds at night: free flow, the edge's own first.
        let mask = FlowSource::FreeFlow | FlowSource::ConstrainedFlow;
        let night = if edge.free_flow_speed() > 0 {
            mainline(mask, Some(NIGHT))
        } else {
            (
                expected_kph(edge, p.free_flow_ratio(class, lon, lat)),
                FlowSource::FreeFlow.into(),
            )
        };
        assert_eq!(with(mask, Some(NIGHT)), night, "{id} night");
        // No sources allowed: the default speed, whatever the profile says.
        assert_eq!(
            with(EnumSet::empty(), Some(PEAK)),
            mainline(EnumSet::empty(), Some(PEAK))
        );
    }
    assert!(
        own_predicted > 500,
        "only {own_predicted} edges with their own profile"
    );
    assert!(filled > 500, "only {filled} filled edges");
    assert!(kept > 100, "only {kept} kept edges");
}

#[test]
fn edges_are_placed_by_their_start_node() {
    // A hard-edged region over the eastern half of the fixture tile: an edge takes the
    // profile exactly when its start node is east of the line.
    let line = 1.55;
    let p = profile(line, 41.0, 3.0, 44.0);
    let (mut inside, mut outside) = (0, 0);
    for (id, edge, (lon, _)) in edges() {
        let edge = &edge;
        if !fillable(edge) || edge.has_predicted_speed() {
            continue;
        }
        let filled = speed(Some(&p), id, DEFAULT_FLOW_MASK, Some(PEAK))
            != speed(None, id, DEFAULT_FLOW_MASK, Some(PEAK));
        let source = speed(Some(&p), id, DEFAULT_FLOW_MASK, Some(PEAK)).1;
        if lon > line {
            assert_eq!(
                source,
                EnumSet::only(FlowSource::Predicted),
                "{id} at {lon}"
            );
            inside += 1;
        } else {
            assert!(!filled, "{id} at {lon} isn't in the region");
            assert!(source.is_empty() || edge.constrained_flow_speed() > 0);
            outside += 1;
        }
    }
    assert!(
        inside > 100 && outside > 100,
        "{inside} inside, {outside} outside"
    );
}

/// A costing with the request defaults filled in, as the front fills them.
fn costing(costing_type: CostingType, profile: Option<&Arc<SpeedProfile>>) -> AnyCosting {
    let doc = JsonValue::parse(b"{}").expect("json");
    let mut proto = CostingProto::default();
    parse_costing(&doc, "", &mut proto, &mut Vec::new(), Some(costing_type)).expect("options");
    AnyCosting::with_speed_profile(&proto, profile).expect("costing")
}

#[test]
fn auto_costing_times_edges_at_the_profile_speed() {
    let p = andorra();
    let auto = costing(CostingType::Auto, Some(&p));
    let plain = costing(CostingType::Auto, None);
    let provider = &*TILES;
    let mut checked = 0;
    for (id, edge, (lon, lat)) in edges() {
        let edge = &edge;
        if !fillable(edge) || edge.has_predicted_speed() || edge.length() < 50 {
            continue;
        }
        let (with, without) = provider
            .with_tile_containing(id, |tile| {
                (
                    auto.edge_cost(edge, id, tile, Some(PEAK)).expect("cost"),
                    plain.edge_cost(edge, id, tile, Some(PEAK)).expect("cost"),
                )
            })
            .expect("tile");
        let kph = expected_kph(edge, p.ratio(edge.classification(), lon, lat, Some(PEAK)));
        #[expect(clippy::cast_precision_loss, reason = "lengths and speeds are small")]
        let secs = edge.length() as f32 * 3.6 / kph.max(1) as f32;
        assert!(
            (with.cost.secs - secs).abs() <= 1e-3 * secs,
            "{id}: {} s, not {secs} s at {kph} kph",
            with.cost.secs
        );
        assert_eq!(with.flow_sources, EnumSet::only(FlowSource::Predicted));
        assert!(without.flow_sources.is_empty() || edge.constrained_flow_speed() > 0);
        checked += 1;
    }
    assert!(checked > 100, "only {checked} edges");
}

#[test]
fn only_auto_costing_takes_the_profile() {
    let p = andorra();
    let provider = &*TILES;
    for costing_type in [CostingType::Pedestrian, CostingType::Bicycle] {
        let with = costing(costing_type, Some(&p));
        let without = costing(costing_type, None);
        for (id, edge, _) in edges() {
            let edge = &edge;
            let (a, b) = provider
                .with_tile_containing(id, |tile| {
                    (
                        with.edge_cost(edge, id, tile, Some(PEAK)).ok(),
                        without.edge_cost(edge, id, tile, Some(PEAK)).ok(),
                    )
                })
                .expect("tile");
            // Debug, since impassable edges cost NaN.
            assert_eq!(format!("{a:?}"), format!("{b:?}"), "{costing_type:?} {id}");
        }
    }
}

/// A timing test: `edge_cost` per edge, with the speed from the default, from a profile,
/// from a profile whose region is elsewhere, and decoded from predicted speeds in the tile.
/// Run it with `cargo test --release -p valinor-sif speed_profile_timings -- --ignored
/// --nocapture`. A guide, not a benchmark suite.
#[test]
#[ignore = "a timing test; run it in release mode"]
fn speed_profile_timings() {
    use core::hint::black_box;
    use std::time::Instant;

    let plain = DirectoryGraphTileProvider::new(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../valhalla-graphtile/fixtures/andorra-tiles"),
        NonZeroUsize::new(8).expect("nonzero"),
    );
    // The level 2 tile with generated predicted speeds on its edges, and the same tile without.
    let tile_id = GraphId::try_from_components(2, 763_927, 0).expect("tile id");
    let with_speeds = TILES.get_handle_for_tile_containing(tile_id).expect("tile");
    let without = plain.get_handle_for_tile_containing(tile_id).expect("tile");
    let here = andorra();
    let here_v2 = profile_of_version(2, [0.0, 41.0, 3.0, 44.0]);
    let far = profile(-122.5, 47.2, -121.8, 47.9);
    // The largest level 2 tile, for the cost of finding start nodes among many.
    let big_id = GraphId::try_from_components(2, 763_926, 0).expect("tile id");
    let big = plain.get_handle_for_tile_containing(big_id).expect("tile");
    let cases = [
        ("large tile, no profile", &big, None),
        ("large tile, profile here", &big, Some(&here)),
        ("large tile, version 2 profile here", &big, Some(&here_v2)),
        ("tile without speeds, no profile", &without, None),
        ("tile without speeds, profile here", &without, Some(&here)),
        (
            "tile without speeds, profile elsewhere",
            &without,
            Some(&far),
        ),
        ("tile with predicted speeds, no profile", &with_speeds, None),
    ];
    for (name, tile, profile) in cases {
        let costing = costing(CostingType::Auto, profile);
        let tile_id = tile.graph_id();
        let edges: Vec<(GraphId, DirectedEdge)> = tile
            .directed_edges()
            .iter()
            .enumerate()
            .map(|(i, e)| (tile_id.with_feature_index(i as u64).expect("id"), e.clone()))
            .collect();
        let rounds = 50;
        let start = Instant::now();
        for r in 0..rounds {
            for (id, edge) in &edges {
                black_box(
                    costing
                        .edge_cost(edge, *id, &**tile, Some(PEAK + r * 61))
                        .ok(),
                );
            }
        }
        #[expect(clippy::cast_precision_loss, reason = "a timing")]
        let ns = start.elapsed().as_nanos() as f64 / f64::from(rounds) / edges.len() as f64;
        println!("{name}: {} edges, edge_cost {ns:.1} ns", edges.len());
    }
}

/// A version 2 profile over all of Andorra that profiles motorway ramps only.
fn ramp_profile() -> Arc<SpeedProfile> {
    let mut ramp = class_table(RoadClass::Motorway);
    ramp["kind"] = json!("hourly");
    let kept: Vec<&str> = Row::ALL
        .iter()
        .filter(|r| **r != Row::MotorwayRamp)
        .map(|r| r.name())
        .collect();
    let v = json!({
        "format": "valinor_speed_profile",
        "version": 2,
        "regions": [{
            "name": "test",
            "area": {"type": "Polygon", "coordinates": [[
                [0.0, 41.0], [3.0, 41.0], [3.0, 44.0], [0.0, 44.0], [0.0, 41.0]
            ]]},
            "taper_m": 0,
            "classes": {"motorway_ramp": ramp},
            "keep_default": kept,
        }],
    });
    Arc::new(SpeedProfile::from_json(&v.to_string()).expect("valid profile"))
}

/// A copy of `edge` with another road class and use, as an edge's bytes hold them (the third
/// 64-bit field: use in bits 40 to 45, class in bits 54 to 56).
fn with_class_and_use(edge: &DirectedEdge, class: RoadClass, road_use: RoadUse) -> DirectedEdge {
    let mut bytes = edge.as_bytes().to_vec();
    let field = 16..24;
    let mut third = u64::from_le_bytes(bytes[field.clone()].try_into().expect("8 bytes"));
    third &= !((0x3f << 40) | (0x7 << 54));
    third |= (road_use as u64) << 40 | u64::from(class.discriminant()) << 54;
    bytes[field].copy_from_slice(&third.to_le_bytes());
    let out = DirectedEdge::read_from_bytes(&bytes).expect("an edge's bytes");
    assert_eq!(out.classification(), class);
    assert_eq!(out.road_use(), Ok(road_use));
    assert_eq!(out.speed(), edge.speed());
    out
}

#[test]
fn version_2_gives_motorway_ramps_their_own_row() {
    // The fixture has no motorway ramps: make them from its roads without predicted speeds.
    let p = ramp_profile();
    let mut checked = 0;
    for (id, edge, (lon, lat)) in edges() {
        if !edge.is_road() || edge.speed() == 0 || edge.has_predicted_speed() {
            continue;
        }
        let at = |e: &DirectedEdge, profile: Option<&SpeedProfile>| {
            TILES
                .with_tile_containing(id, |tile| {
                    edge_speed(
                        tile,
                        e,
                        id,
                        DEFAULT_FLOW_MASK.as_repr(),
                        Some(PEAK),
                        false,
                        profile,
                    )
                })
                .expect("tile")
                .expect("speed")
        };
        let ramp = with_class_and_use(&edge, RoadClass::Motorway, RoadUse::Ramp);
        assert_eq!(Row::of_edge(&ramp), Some(Row::MotorwayRamp));
        let ratio = p.ratio(Row::MotorwayRamp, lon, lat, Some(PEAK));
        assert!(ratio < 1.0);
        assert_eq!(
            at(&ramp, Some(&p)),
            (expected_kph(&ramp, ratio), FlowSource::Predicted.into()),
            "{id}"
        );
        // The ramp row is not the motorway class's: a mainline motorway keeps its speeds.
        let mainline = with_class_and_use(&edge, RoadClass::Motorway, RoadUse::Road);
        assert_eq!(at(&mainline, Some(&p)), at(&mainline, None), "{id}");
        // Ramps of other classes, and turn channels, take no row at all.
        let trunk_ramp = with_class_and_use(&edge, RoadClass::Trunk, RoadUse::Ramp);
        assert_eq!(Row::of_edge(&trunk_ramp), None);
        assert_eq!(at(&trunk_ramp, Some(&p)), at(&trunk_ramp, None), "{id}");
        let channel = with_class_and_use(&edge, RoadClass::Motorway, RoadUse::TurnChannel);
        assert_eq!(at(&channel, Some(&p)), at(&channel, None), "{id}");
        // A version 1 profile of every class leaves motorway ramps alone.
        assert_eq!(at(&ramp, Some(&andorra())), at(&ramp, None), "{id}");
        checked += 1;
    }
    assert!(checked > 500, "only {checked} edges");
}
