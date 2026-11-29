//! `passages --units road`'s tables of links and segments (see the module above).

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use arrow_array::builder::{
    BooleanBuilder, Float64Builder, ListBuilder, StringBuilder, UInt32Builder, UInt64Builder,
};
use arrow_array::{ArrayRef, RecordBatch};
use valinor_traffic::passages::{STOP_CLASSES, stop_class_index};
use valinor_traffic::road_units::RoadUnits;

use crate::project_pings::write_parquet;
use crate::travel_times::Shapes;

/// Writes `links.parquet`, `link_edges.parquet`, `link_shape_stops.parquet`,
/// `segments.parquet`, `segment_links.parquet`, and `shape_segments.parquet` into `out`.
pub(super) fn write(shapes: &Shapes, road: &RoadUnits, out: &Path) -> anyhow::Result<()> {
    write_parquet(&out.join("links.parquet"), &links(shapes, road)?)?;
    write_parquet(&out.join("link_edges.parquet"), &link_edges(road)?)?;
    write_parquet(
        &out.join("link_shape_stops.parquet"),
        &link_shape_stops(shapes, road)?,
    )?;
    write_parquet(&out.join("segments.parquet"), &segments(road)?)?;
    write_parquet(&out.join("segment_links.parquet"), &segment_links(road)?)?;
    write_parquet(
        &out.join("shape_segments.parquet"),
        &shape_segments(shapes, road)?,
    )?;
    Ok(())
}

fn links(shapes: &Shapes, road: &RoadUnits) -> anyhow::Result<RecordBatch> {
    // A signal is at the end of the edge approaching it, the same edge on every shape; a
    // link's are those at the ends of its edges (so one at its end is its own, as for
    // stretches).
    let signalled: HashSet<u64> = shapes
        .models
        .iter()
        .flat_map(|m| m.signals.iter().map(|s| s.edge_id))
        .collect();
    let mut link_id = UInt32Builder::new();
    let mut first_edge_id = UInt64Builder::new();
    let mut edges = UInt32Builder::new();
    let mut length_m = Float64Builder::new();
    let mut road_class = StringBuilder::new();
    let mut bus_lane = BooleanBuilder::new();
    let mut chain = UInt32Builder::new();
    let mut chain_position = UInt32Builder::new();
    let mut shape_count = UInt32Builder::new();
    let mut trips = UInt64Builder::new();
    let mut signals = UInt32Builder::new();
    for (l, link) in road.links.iter().enumerate() {
        link_id.append_value(u32::try_from(l)?);
        first_edge_id.append_value(link.edges[0].edge_id);
        edges.append_value(u32::try_from(link.edges.len())?);
        length_m.append_value(link.length_m);
        road_class.append_value(&link.road_class);
        bus_lane.append_value(link.bus_lane);
        chain.append_value(u32::try_from(link.chain)?);
        chain_position.append_value(link.chain_position);
        shape_count.append_value(link.shapes);
        trips.append_value(link.weight);
        let n = link
            .edges
            .iter()
            .filter(|e| signalled.contains(&e.edge_id))
            .count();
        signals.append_value(u32::try_from(n)?);
    }
    let columns: Vec<(&str, ArrayRef)> = vec![
        ("link_id", Arc::new(link_id.finish())),
        ("first_edge_id", Arc::new(first_edge_id.finish())),
        ("edges", Arc::new(edges.finish())),
        ("length_m", Arc::new(length_m.finish())),
        ("road_class", Arc::new(road_class.finish())),
        ("bus_lane", Arc::new(bus_lane.finish())),
        ("chain_id", Arc::new(chain.finish())),
        ("chain_position", Arc::new(chain_position.finish())),
        ("shapes", Arc::new(shape_count.finish())),
        ("trips", Arc::new(trips.finish())),
        ("signals", Arc::new(signals.finish())),
    ];
    Ok(RecordBatch::try_from_iter(columns)?)
}

fn link_edges(road: &RoadUnits) -> anyhow::Result<RecordBatch> {
    let mut link_id = UInt32Builder::new();
    let mut position = UInt32Builder::new();
    let mut edge_id = UInt64Builder::new();
    let mut way_id = UInt64Builder::new();
    let mut way_forward = BooleanBuilder::new();
    let mut length_m = Float64Builder::new();
    let mut edge_length_m = Float64Builder::new();
    for (l, link) in road.links.iter().enumerate() {
        for (p, e) in link.edges.iter().enumerate() {
            link_id.append_value(u32::try_from(l)?);
            position.append_value(u32::try_from(p)?);
            edge_id.append_value(e.edge_id);
            way_id.append_value(e.way_id);
            way_forward.append_value(e.way_forward);
            length_m.append_value(e.length_m);
            edge_length_m.append_value(e.edge_length_m);
        }
    }
    let columns: Vec<(&str, ArrayRef)> = vec![
        ("link_id", Arc::new(link_id.finish())),
        ("position", Arc::new(position.finish())),
        ("edge_id", Arc::new(edge_id.finish())),
        ("way_id", Arc::new(way_id.finish())),
        ("way_forward", Arc::new(way_forward.finish())),
        ("length_m", Arc::new(length_m.finish())),
        ("edge_length_m", Arc::new(edge_length_m.finish())),
    ];
    Ok(RecordBatch::try_from_iter(columns)?)
}

/// Per shape and link pass, where the link lies on the shape and the shape's stops on it, in
/// link and then shape order.
fn link_shape_stops(shapes: &Shapes, road: &RoadUnits) -> anyhow::Result<RecordBatch> {
    let mut rows: Vec<(u32, usize, u32, usize)> = Vec::new();
    for (s, u) in road.shapes.iter().enumerate() {
        let mut passes: HashMap<u32, u32> = HashMap::new();
        for (k, p) in u.links.iter().enumerate() {
            let n = passes.entry(p.link).or_insert(0);
            rows.push((p.link, s, *n, k));
            *n += 1;
        }
    }
    rows.sort_unstable();
    let mut link_id = UInt32Builder::new();
    let mut shape_id = StringBuilder::new();
    let mut pass = UInt32Builder::new();
    let mut link_index = UInt32Builder::new();
    let mut start_m = Float64Builder::new();
    let mut end_m = Float64Builder::new();
    let mut stops: Vec<UInt32Builder> = STOP_CLASSES.iter().map(|_| UInt32Builder::new()).collect();
    for (l, s, n, k) in rows {
        let model = &shapes.models[s];
        let p = road.shapes[s].links[k];
        let (a, b) = (model.edges[p.first].start_m, model.edges[p.end - 1].end_m);
        let mut by_class = [0u32; 5];
        for stop in model.stops.iter().filter(|x| (a..b).contains(&x.along_m)) {
            by_class[stop_class_index(stop.class)] += 1;
        }
        link_id.append_value(l);
        shape_id.append_value(&shapes.ids[s]);
        pass.append_value(n);
        link_index.append_value(u32::try_from(k)?);
        start_m.append_value(a);
        end_m.append_value(b);
        for (builder, &c) in stops.iter_mut().zip(&by_class) {
            builder.append_value(c);
        }
    }
    let mut columns: Vec<(String, ArrayRef)> = vec![
        ("link_id".into(), Arc::new(link_id.finish())),
        ("shape_id".into(), Arc::new(shape_id.finish())),
        ("pass".into(), Arc::new(pass.finish())),
        ("link_index".into(), Arc::new(link_index.finish())),
        ("start_m".into(), Arc::new(start_m.finish())),
        ("end_m".into(), Arc::new(end_m.finish())),
    ];
    for (class, mut b) in STOP_CLASSES.iter().zip(stops) {
        columns.push((format!("stops_{}", class.as_str()), Arc::new(b.finish())));
    }
    Ok(RecordBatch::try_from_iter(columns)?)
}

fn segments(road: &RoadUnits) -> anyhow::Result<RecordBatch> {
    let mut segment_id = UInt32Builder::new();
    let mut links = ListBuilder::new(UInt32Builder::new());
    let mut link_count = UInt32Builder::new();
    let mut length_m = Float64Builder::new();
    let mut road_class = StringBuilder::new();
    let mut bus_lane = BooleanBuilder::new();
    let mut shape_count = UInt32Builder::new();
    let mut trips = UInt64Builder::new();
    for (k, s) in road.segments.iter().enumerate() {
        segment_id.append_value(u32::try_from(k)?);
        links.values().append_slice(&s.links);
        links.append(true);
        link_count.append_value(u32::try_from(s.links.len())?);
        length_m.append_value(s.length_m);
        road_class.append_value(&s.road_class);
        bus_lane.append_value(s.bus_lane);
        shape_count.append_value(s.shapes);
        trips.append_value(s.weight);
    }
    let columns: Vec<(&str, ArrayRef)> = vec![
        ("segment_id", Arc::new(segment_id.finish())),
        ("links", Arc::new(links.finish())),
        ("link_count", Arc::new(link_count.finish())),
        ("length_m", Arc::new(length_m.finish())),
        ("road_class", Arc::new(road_class.finish())),
        ("bus_lane", Arc::new(bus_lane.finish())),
        ("shapes", Arc::new(shape_count.finish())),
        ("trips", Arc::new(trips.finish())),
    ];
    Ok(RecordBatch::try_from_iter(columns)?)
}

fn segment_links(road: &RoadUnits) -> anyhow::Result<RecordBatch> {
    let mut segment_id = UInt32Builder::new();
    let mut position = UInt32Builder::new();
    let mut link_id = UInt32Builder::new();
    let mut offset_m = Float64Builder::new();
    for (k, s) in road.segments.iter().enumerate() {
        let mut at = 0.0;
        for (p, &l) in s.links.iter().enumerate() {
            segment_id.append_value(u32::try_from(k)?);
            position.append_value(u32::try_from(p)?);
            link_id.append_value(l);
            offset_m.append_value(at);
            at += road.links[l as usize].length_m;
        }
    }
    let columns: Vec<(&str, ArrayRef)> = vec![
        ("segment_id", Arc::new(segment_id.finish())),
        ("position", Arc::new(position.finish())),
        ("link_id", Arc::new(link_id.finish())),
        ("offset_m", Arc::new(offset_m.finish())),
    ];
    Ok(RecordBatch::try_from_iter(columns)?)
}

/// One row per shape and link pass, in shape and path order, with the segment pass it is in.
fn shape_segments(shapes: &Shapes, road: &RoadUnits) -> anyhow::Result<RecordBatch> {
    let mut shape_id = StringBuilder::new();
    let mut shape_segment = UInt32Builder::new();
    let mut segment_id = UInt32Builder::new();
    let mut segment_position = UInt32Builder::new();
    let mut link_index = UInt32Builder::new();
    let mut link_id = UInt32Builder::new();
    let mut first_edge = UInt32Builder::new();
    let mut last_edge = UInt32Builder::new();
    let mut first_seq = UInt32Builder::new();
    let mut last_seq = UInt32Builder::new();
    let mut start_m = Float64Builder::new();
    let mut end_m = Float64Builder::new();
    for (s, u) in road.shapes.iter().enumerate() {
        let model = &shapes.models[s];
        for (k, seg) in u.segments.iter().enumerate() {
            for li in seg.first_link..seg.end_link {
                let p = u.links[li];
                shape_id.append_value(&shapes.ids[s]);
                shape_segment.append_value(u32::try_from(k)?);
                segment_id.append_value(seg.segment);
                segment_position.append_value(u32::try_from(li - seg.first_link)?);
                link_index.append_value(u32::try_from(li)?);
                link_id.append_value(p.link);
                first_edge.append_value(u32::try_from(p.first)?);
                last_edge.append_value(u32::try_from(p.end - 1)?);
                first_seq.append_value(model.edges[p.first].seq);
                last_seq.append_value(model.edges[p.end - 1].seq);
                start_m.append_value(model.edges[p.first].start_m);
                end_m.append_value(model.edges[p.end - 1].end_m);
            }
        }
    }
    let columns: Vec<(&str, ArrayRef)> = vec![
        ("shape_id", Arc::new(shape_id.finish())),
        ("shape_segment", Arc::new(shape_segment.finish())),
        ("segment_id", Arc::new(segment_id.finish())),
        ("segment_position", Arc::new(segment_position.finish())),
        ("link_index", Arc::new(link_index.finish())),
        ("link_id", Arc::new(link_id.finish())),
        ("first_edge", Arc::new(first_edge.finish())),
        ("last_edge", Arc::new(last_edge.finish())),
        ("first_seq", Arc::new(first_seq.finish())),
        ("last_seq", Arc::new(last_seq.finish())),
        ("start_m", Arc::new(start_m.finish())),
        ("end_m", Arc::new(end_m.finish())),
    ];
    Ok(RecordBatch::try_from_iter(columns)?)
}
