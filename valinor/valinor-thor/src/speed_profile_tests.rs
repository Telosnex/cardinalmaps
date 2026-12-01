//! A request costs with one speed profile from start to end, though the server replaces the
//! profile while it runs ([`SharedSpeedProfile`]): path search and trip building (through the
//! [`Paths`] between them), and map matching and its trips.

use core::cell::Cell;
use core::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Arc;

use http::Method;
use jiff::Timestamp;
use serde_json::json;
use valhalla_graphtile::tile_provider::DirectoryGraphTileProvider;
use valhalla_proto::Api;
use valinor_loki::{HttpOutcome, Loki, LokiConfig, handle_request};
use valinor_meili::Workspace as MeiliWorkspace;
use valinor_sif::SpeedProfile;
use valinor_tyr::front::HttpRequest;

use crate::{Paths, SharedSpeedProfile, Thor, ThorConfig, Workspace};

const CONFIG: &str = include_str!("../../valinor-loki/fixtures/valhalla.json");

fn tiles() -> DirectoryGraphTileProvider {
    DirectoryGraphTileProvider::new(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../valhalla-graphtile/fixtures/andorra-tiles"),
        NonZeroUsize::new(64).expect("64"),
    )
}

/// A version 2 profile over all of Andorra multiplying every row's time by `factor`.
fn slower(factor: f64) -> Arc<SpeedProfile> {
    let class = json!({
        "kind": "hourly",
        "weekday": vec![factor; 24],
        "saturday": vec![factor; 24],
        "sunday": vec![factor; 24],
        "untimed": factor,
        "free_flow": factor,
    });
    let rows = [
        "motorway",
        "trunk",
        "primary",
        "secondary",
        "tertiary",
        "unclassified",
        "residential",
        "service_other",
        "motorway_ramp",
    ];
    let v = json!({
        "format": "valinor_speed_profile",
        "version": 2,
        "regions": [{
            "name": "andorra",
            "area": {"type": "Polygon", "coordinates": [[
                [0.0, 41.0], [3.0, 41.0], [3.0, 44.0], [0.0, 44.0], [0.0, 41.0]
            ]]},
            "taper_m": 0,
            "classes": rows.iter().map(|r| ((*r).to_owned(), class.clone())).collect::<serde_json::Map<_, _>>(),
        }],
    });
    Arc::new(SpeedProfile::from_json(&v.to_string()).expect("valid profile"))
}

/// Loki and Thor over the fixture, with the slot of Thor's speed profile.
struct Stages {
    loki: Loki<DirectoryGraphTileProvider>,
    thor: Thor<DirectoryGraphTileProvider>,
    slot: SharedSpeedProfile,
}

impl Stages {
    fn new() -> Self {
        let mut config = ThorConfig::from_valhalla_json(CONFIG).expect("a config");
        let slot = SharedSpeedProfile::default();
        config.speed_profile = slot.clone();
        Self {
            loki: Loki::new(
                LokiConfig::from_valhalla_json(CONFIG).expect("a config"),
                tiles(),
                None,
            ),
            thor: Thor::new(config, tiles()),
            slot,
        }
    }

    /// A request, through the front and Loki.
    fn correlated(&self, target: &[u8], body: &serde_json::Value) -> Api {
        let body = body.to_string();
        let request = HttpRequest {
            method: &Method::POST,
            target,
            content_type: Some(b"application/json"),
            body: body.as_bytes(),
        };
        match handle_request(&self.loki, &request) {
            HttpOutcome::Forward(api) => *api,
            _ => panic!("Loki didn't forward {body}"),
        }
    }
}

fn now() -> Timestamp {
    Timestamp::from_second(1_794_116_280).expect("a time")
}

/// The route of the server tests' request, untimed (bidirectional): its trip's duration (from
/// path search's costs) and its edges' speeds (which trip building costs itself).
fn route(stages: &Stages, before_trip: impl FnOnce(&Paths) -> Paths) -> (f64, Vec<f32>) {
    let body = json!({
        "costing": "auto",
        "locations": [{"lat": 42.5078, "lon": 1.5211}, {"lat": 42.5355, "lon": 1.583}],
    });
    let mut api = stages.correlated(b"/route", &body);
    let paths = stages
        .thor
        .route_at(&mut Workspace::default(), &mut api, now())
        .expect("a route");
    let paths = before_trip(&paths);
    stages
        .thor
        .build_trip_interruptible(&mut api, &paths, now(), &|| false)
        .expect("a trip");
    let leg = &api.trip.as_ref().expect("a trip").routes[0].legs[0];
    let duration = leg
        .node
        .last()
        .and_then(|n| n.cost.as_ref())
        .and_then(|c| c.elapsed_cost.as_ref())
        .map(|c| c.seconds)
        .expect("an elapsed time");
    let speeds = leg
        .node
        .iter()
        .filter_map(|n| n.edge.as_ref().map(|e| e.speed))
        .collect();
    (duration, speeds)
}

#[test]
fn a_route_s_trip_costs_with_the_profile_its_search_used() {
    let stages = Stages::new();
    let (normal, slow) = (slower(1.0), slower(3.0));
    stages.slot.store(Some(Arc::clone(&normal)));
    let with_normal = route(&stages, Clone::clone);
    stages.slot.store(Some(Arc::clone(&slow)));
    let with_slow = route(&stages, Clone::clone);
    assert!(
        with_slow.0 > 2.0 * with_normal.0,
        "{} s, then {} s",
        with_normal.0,
        with_slow.0
    );
    // The profile changes between the search and the trip: the trip keeps the search's.
    stages.slot.store(Some(Arc::clone(&normal)));
    let swapped = route(&stages, |paths| {
        stages.slot.store(Some(Arc::clone(&slow)));
        paths.clone()
    });
    assert_eq!(swapped.0.to_bits(), with_normal.0.to_bits());
    assert_eq!(
        swapped.1.iter().map(|s| s.to_bits()).collect::<Vec<_>>(),
        with_normal
            .1
            .iter()
            .map(|s| s.to_bits())
            .collect::<Vec<_>>()
    );
    // Paths from elsewhere take the profile at the time of the trip: the same path and times
    // (the search's), and the edges' speeds of the profile now.
    stages.slot.store(Some(Arc::clone(&normal)));
    let elsewhere = route(&stages, |paths| {
        stages.slot.store(Some(Arc::clone(&slow)));
        Paths::new(paths.routes.clone())
    });
    assert_eq!(elsewhere.0.to_bits(), with_normal.0.to_bits());
    assert_eq!(elsewhere.1.len(), with_normal.1.len());
    // (Edges without a profile row, such as turn channels, keep their speeds.)
    let slowed = elsewhere
        .1
        .iter()
        .zip(&with_normal.1)
        .filter(|(now, before)| **now < 0.5 * **before)
        .count();
    assert!(
        slowed * 10 > elsewhere.1.len() * 8,
        "{slowed} of {} edges slowed",
        elsewhere.1.len()
    );
}

#[test]
fn a_trace_costs_with_one_profile_throughout() {
    let stages = Stages::new();
    let (normal, slow) = (slower(1.0), slower(3.0));
    let shape = [
        (1.5211, 42.5078),
        (1.5235, 42.5089),
        (1.5262, 42.5101),
        (1.5291, 42.5114),
    ];
    let body = json!({
        "costing": "auto",
        "shape_match": "map_snap",
        "shape": shape.iter().map(|(lon, lat)| json!({"lat": lat, "lon": lon})).collect::<Vec<_>>(),
        "filters": {"attributes": ["edge.speed", "node.elapsed_time"], "action": "include"},
    });
    let attributes = |swap_to: Option<&Arc<SpeedProfile>>| {
        let mut api = stages.correlated(b"/trace_attributes", &body);
        // Replace the profile at the first interrupt check, after the trace is prepared.
        let swapped = Cell::new(false);
        let interrupt = || {
            if let Some(p) = swap_to
                && !swapped.replace(true)
            {
                stages.slot.store(Some(Arc::clone(p)));
            }
            false
        };
        let response = stages
            .thor
            .trace_attributes_interruptible(
                &mut MeiliWorkspace::default(),
                &mut api,
                now(),
                &interrupt,
            )
            .expect("a match");
        assert!(
            swap_to.is_none() || swapped.get(),
            "the interrupt was checked"
        );
        response.body
    };
    stages.slot.store(Some(Arc::clone(&normal)));
    let with_normal = attributes(None);
    stages.slot.store(Some(Arc::clone(&slow)));
    let with_slow = attributes(None);
    assert_ne!(with_normal, with_slow);
    stages.slot.store(Some(Arc::clone(&normal)));
    assert_eq!(attributes(Some(&slow)), with_normal);
    assert_eq!(stages.slot.load(), Some(slow));
}
