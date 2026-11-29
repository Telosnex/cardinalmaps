//! Reads `match-shapes`' `shape_edges.csv` back: each shape's matched edges, in order, with
//! where they lie along the shape, and where the shape passes a traffic signal.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use thiserror::Error;

/// Reading the edges failed.
#[derive(Debug, Error)]
pub enum ShapeEdgesError {
    #[error("read {path}: {source}")]
    Csv {
        path: PathBuf,
        #[source]
        source: csv::Error,
    },
    #[error("shape {shape_id}'s edges are out of order at seq {seq}")]
    OutOfOrder { shape_id: String, seq: u32 },
}

/// A matched edge (or the part of it a shape uses), placed along the shape.
#[derive(Clone, Debug, PartialEq)]
pub struct EdgeSpan {
    /// The edge's position in the shape's matched path.
    pub seq: u32,
    /// The directed edge's graph ID (`GraphId::value`).
    pub edge_id: u64,
    pub way_id: u64,
    /// Whether the edge runs in its OSM way's direction (node order).
    pub way_forward: bool,
    pub road_class: String,
    /// The whole edge's length, in meters.
    pub edge_length_m: f64,
    /// Where the shape enters and leaves it, as fractions of the edge's length.
    pub source: f64,
    pub target: f64,
    /// Where it starts and ends along the shape, in meters.
    pub start_m: f64,
    pub end_m: f64,
    /// The continuous piece of the matched path it is on (one more after each break).
    pub piece: u32,
}

/// A shape's matched edges, and its traffic signals.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShapeEdges {
    /// Edges in path order, without zero-length parts or parts with no place on the shape.
    pub edges: Vec<EdgeSpan>,
    /// Meters along the shape of each traffic signal it passes (at the end of an edge the
    /// path runs to the end of), increasing.
    pub signals_m: Vec<f64>,
    /// The road class of the edge approaching each signal, alongside `signals_m`.
    pub signal_classes: Vec<String>,
    /// The approaching edge's ID (`GraphId::value`), alongside `signals_m`: the same edge on
    /// two shapes is the same signal, approached the same way.
    pub signal_edges: Vec<u64>,
}

#[derive(Deserialize)]
struct Row {
    shape_id: String,
    seq: u32,
    edge_id: u64,
    way_id: u64,
    way_forward: bool,
    road_class: String,
    edge_length_m: f64,
    source: f64,
    target: f64,
    shape_start_m: f64,
    shape_end_m: f64,
    piece: u32,
    signal_at_end: bool,
}

/// How close to 1 an edge's `target` must be for the path to reach its end node.
const REACHES_END: f64 = 0.999;

/// Reads `shape_edges.csv`.
///
/// # Errors
///
/// Fails if the file can't be read, has a malformed row, or lists a shape's edges out of
/// order (the file is written in path order, so that would mean it isn't one of ours).
pub fn read_shape_edges(path: &Path) -> Result<HashMap<String, ShapeEdges>, ShapeEdgesError> {
    let err = |source| ShapeEdgesError::Csv {
        path: path.to_owned(),
        source,
    };
    let mut shapes: HashMap<String, ShapeEdges> = HashMap::new();
    let mut last_seq: HashMap<String, u32> = HashMap::new();
    for row in csv::Reader::from_path(path).map_err(err)?.deserialize() {
        let row: Row = row.map_err(err)?;
        if let Some(&prev) = last_seq.get(&row.shape_id)
            && row.seq <= prev
        {
            return Err(ShapeEdgesError::OutOfOrder {
                shape_id: row.shape_id,
                seq: row.seq,
            });
        }
        last_seq.insert(row.shape_id.clone(), row.seq);
        let shape = shapes.entry(row.shape_id).or_default();
        let placed = row.shape_start_m.is_finite() && row.shape_end_m.is_finite();
        if placed && row.signal_at_end && row.target > REACHES_END {
            shape.signals_m.push(row.shape_end_m);
            shape.signal_classes.push(row.road_class.clone());
            shape.signal_edges.push(row.edge_id);
        }
        if !placed || row.shape_end_m <= row.shape_start_m {
            continue;
        }
        shape.edges.push(EdgeSpan {
            seq: row.seq,
            edge_id: row.edge_id,
            way_id: row.way_id,
            way_forward: row.way_forward,
            road_class: row.road_class,
            edge_length_m: row.edge_length_m,
            source: row.source,
            target: row.target,
            start_m: row.shape_start_m,
            end_m: row.shape_end_m,
            piece: row.piece,
        });
    }
    for shape in shapes.values_mut() {
        let mut signals: Vec<(f64, (String, u64))> = shape
            .signals_m
            .drain(..)
            .zip(
                shape
                    .signal_classes
                    .drain(..)
                    .zip(shape.signal_edges.drain(..)),
            )
            .collect();
        signals.sort_by(|a, b| a.0.total_cmp(&b.0));
        signals.dedup_by(|a, b| (a.0 - b.0).abs() < 1e-9);
        let (along, rest): (Vec<f64>, Vec<(String, u64)>) = signals.into_iter().unzip();
        shape.signals_m = along;
        (shape.signal_classes, shape.signal_edges) = rest.into_iter().unzip();
    }
    Ok(shapes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = "shape_id,seq,edge_id,edge_graph_id,way_id,way_forward,road_class,road_use,\
        edge_length_m,source,target,path_start_m,path_end_m,shape_start_m,shape_end_m,\
        discontinuity_after,piece,signal_at_end,stop_sign_at_end\n";

    #[test]
    fn reads_edges_and_signals() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("e.csv");
        let body = format!(
            "{HEADER}\
             s,0,10,a,1,true,Primary,Road,100,0.5,1,0,50,0,50.2,false,0,true,false\n\
             s,1,11,b,1,true,Primary,Road,80,0,1,50,130,50.2,130.0,false,0,false,false\n\
             s,2,12,c,2,true,Primary,Road,40,0,0.5,130,150,130.0,130.0,false,0,false,false\n\
             s,3,13,d,2,true,Primary,Road,40,0,0.5,150,170,NaN,NaN,false,1,true,false\n\
             s,4,14,e,2,true,Primary,Road,40,0,0.5,150,170,140,160,false,1,true,false\n"
        );
        std::fs::write(&path, body).unwrap();
        let shapes = read_shape_edges(&path).unwrap();
        let s = &shapes["s"];
        let seqs: Vec<u32> = s.edges.iter().map(|e| e.seq).collect();
        assert_eq!(
            seqs,
            vec![0, 1, 4],
            "zero-length and unplaced parts are left out"
        );
        // Only edge 0 reaches its signalled end; edge 4 stops halfway.
        assert_eq!(s.signals_m, vec![50.2]);
        assert_eq!(s.signal_classes, vec!["Primary".to_owned()]);
        assert_eq!(s.signal_edges, vec![10]);
    }

    #[test]
    fn out_of_order_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("e.csv");
        let body = format!(
            "{HEADER}\
             s,1,10,a,1,true,Primary,Road,100,0,1,0,100,0,100,false,0,false,false\n\
             s,0,11,b,1,true,Primary,Road,100,0,1,100,200,100,200,false,0,false,false\n"
        );
        std::fs::write(&path, body).unwrap();
        assert!(matches!(
            read_shape_edges(&path),
            Err(ShapeEdgesError::OutOfOrder { .. })
        ));
    }
}
