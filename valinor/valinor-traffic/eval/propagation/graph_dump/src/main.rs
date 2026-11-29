//! Dumps every non-shortcut edge with car access (either direction) or road use whose start node lies in a bounding box, every node in
//! it, and the nodes' level transitions, from a directory of Valhalla tiles, to three CSVs.
//!
//! Usage: graph-dump <tile dir> <out dir> [min_lat min_lon max_lat max_lon]
//!
//! edges.csv: edge_id (GraphId value, as in shape_edges.csv), level, start_node, end_node,
//! opp_edge (the opposing edge's GraphId value), length_m, class (0 Motorway .. 7
//! ServiceOther), road_use (Debug name), speed (tile default kph), speed_tagged (speed type is
//! Tagged), speed_limit (edge info, 0 none, 255 unlimited), lanes, density, fwd_auto, rev_auto,
//! is_link, roundabout, internal, tunnel, bridge, toll, unpaved, edge_signal, stop_sign,
//! yield_sign, end_signal (end node is a signal), grade (weighted grade code), curvature,
//! turn_lanes, way_id, ei_forward, start/end lat lon, heading (at the start node, degrees, -1
//! if unknown), name (first name or empty).
//! nodes.csv: node_id, lat, lon, signal, density, edge_count, local_edge_count,
//! intersection (Debug name).
//! transitions.csv: node_id, other_node_id (the same intersection on another level).
use std::fs::File;
use std::io::{BufWriter, Write};
use std::num::NonZeroUsize;
use std::path::PathBuf;

use valhalla_graphtile::graph_tile::{GraphTile, SpeedType};
use valhalla_graphtile::tile_provider::{DirectoryGraphTileProvider, GraphTileProvider};
use valhalla_graphtile::{Access, GraphId};

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\"").replace(['\n', '\r'], " "))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let a: Vec<String> = std::env::args().collect();
    let tiles = PathBuf::from(&a[1]);
    let out = PathBuf::from(&a[2]);
    let bb: Vec<f64> = if a.len() >= 7 {
        a[3..7].iter().map(|x| x.parse().unwrap()).collect()
    } else {
        vec![46.95, -122.75, 48.05, -121.0]
    };
    let provider = DirectoryGraphTileProvider::new(tiles, NonZeroUsize::new(256).unwrap());
    let mut ew = BufWriter::new(File::create(out.join("edges.csv"))?);
    let mut nw = BufWriter::new(File::create(out.join("nodes.csv"))?);
    let mut tw = BufWriter::new(File::create(out.join("transitions.csv"))?);
    writeln!(
        ew,
        "edge_id,level,start_node,end_node,opp_edge,length_m,class,road_use,speed,speed_tagged,speed_limit,lanes,density,fwd_auto,rev_auto,is_link,roundabout,internal,tunnel,bridge,toll,unpaved,edge_signal,stop_sign,yield_sign,end_signal,grade,curvature,turn_lanes,way_id,ei_forward,slat,slon,elat,elon,heading,name"
    )?;
    writeln!(nw, "node_id,lat,lon,signal,density,edge_count,local_edge_count,intersection")?;
    writeln!(tw, "node_id,other_node_id")?;
    let (mut n_edges, mut n_nodes) = (0u64, 0u64);
    for id in provider.tile_ids()? {
        let tile = provider.get_handle_for_tile_containing(id)?;
        let sw = tile.header().sw_corner();
        for (ni, node) in tile.nodes().iter().enumerate() {
            let c = node.coordinate_f64(sw);
            if c.y < bb[0] || c.y > bb[2] || c.x < bb[1] || c.x > bb[3] {
                continue;
            }
            let node_id = id.with_feature_index(ni as u64)?;
            n_nodes += 1;
            writeln!(
                nw,
                "{},{:.7},{:.7},{},{},{},{},{:?}",
                node_id.value(),
                c.y,
                c.x,
                u8::from(node.is_traffic_signal()),
                node.density(),
                node.edge_count(),
                node.local_edge_count(),
                node.intersection_type().ok()
            )?;
            for t in tile.get_transitions(node) {
                writeln!(tw, "{},{}", node_id.value(), t.corresponding_end_node_id().value())?;
            }
            let first = node.edge_index() as usize;
            for i in first..first + usize::from(node.edge_count()) {
                let Some(e) = tile.directed_edges().get(i) else { continue };
                // Every edge a car can use (either direction), and service roads; not shortcuts,
                // rail, or paths without car access. Roads only buses may use (busways, HOV and bus ramps, bus
                // bays) are kept: buses run on them.
                let car = e.forward_access().contains(Access::Auto) || e.reverse_access().contains(Access::Auto);
                let bus = matches!(e.road_use(), Ok(valhalla_graphtile::RoadUse::Bus))
                    || e.forward_access().contains(Access::Bus);
                if e.is_shortcut() || matches!(e.road_use(), Ok(valhalla_graphtile::RoadUse::Rail)) || !(car || bus || e.is_road()) {
                    continue;
                }
                let edge_id = id.with_feature_index(i as u64)?;
                let end = e.end_node_id();
                let (mut elat, mut elon, mut end_signal, mut opp) = (f64::NAN, f64::NAN, false, 0u64);
                if let Ok(et) = provider.get_handle_for_tile_containing(end)
                    && let Ok(en) = et.get_node(end)
                {
                    let ec = en.coordinate_f64(et.header().sw_corner());
                    elat = ec.y;
                    elon = ec.x;
                    end_signal = en.is_traffic_signal();
                    let base: GraphId = end.tile_base_id();
                    opp = base
                        .with_feature_index(u64::from(en.edge_index()) + u64::from(e.opposing_edge_index()))?
                        .value();
                }
                let (way_id, ei_forward, speed_limit, name) = match tile.get_edge_info(e) {
                    Ok(ei) => (
                        ei.way_id(),
                        e.edge_info_is_forward(),
                        ei.speed_limit(),
                        ei.get_names().first().map(|s| s.to_string()).unwrap_or_default(),
                    ),
                    Err(_) => (0, true, 0, String::new()),
                };
                let heading = node.heading(e.local_edge_index()).map_or(-1, i32::from);
                n_edges += 1;
                writeln!(
                    ew,
                    "{},{},{},{},{},{},{},{:?},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{:.7},{:.7},{:.7},{:.7},{},{}",
                    edge_id.value(),
                    id.level(),
                    node_id.value(),
                    end.value(),
                    opp,
                    e.length(),
                    e.classification() as u8,
                    e.road_use().ok(),
                    e.speed(),
                    u8::from(matches!(e.speed_type(), SpeedType::Tagged)),
                    speed_limit,
                    e.lane_count(),
                    e.density(),
                    u8::from(e.forward_access().contains(Access::Auto)),
                    u8::from(e.reverse_access().contains(Access::Auto)),
                    u8::from(e.is_link()),
                    u8::from(e.roundabout()),
                    u8::from(e.is_intersection_internal()),
                    u8::from(e.is_tunnel()),
                    u8::from(e.is_bridge()),
                    u8::from(e.toll()),
                    u8::from(e.is_unpaved()),
                    u8::from(e.has_traffic_signal()),
                    u8::from(e.has_stop_sign()),
                    u8::from(e.has_yield_sign()),
                    u8::from(end_signal),
                    e.weighted_grade(),
                    e.curvature(),
                    u8::from(e.has_turn_lanes()),
                    way_id,
                    u8::from(ei_forward),
                    c.y,
                    c.x,
                    elat,
                    elon,
                    heading,
                    quote(&name)
                )?;
            }
        }
    }
    eprintln!("{n_nodes} nodes, {n_edges} edges");
    Ok(())
}
