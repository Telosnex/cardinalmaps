//! The parts of a static GTFS feed this needs: bus routes' shapes, trips, their stop times,
//! and the stops' positions.
//!
//! Only buses on the road network are kept ([`is_road_bus`]); King County Metro's feed also
//! has water taxis, and a ferry crossing is not road traffic.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use serde::Deserialize;
use thiserror::Error;

/// Reading a feed failed.
#[derive(Debug, Error)]
pub enum GtfsError {
    #[error("read {path}: {source}")]
    Csv {
        path: PathBuf,
        #[source]
        source: csv::Error,
    },
    #[error("parse a time of {value:?} in {path}")]
    Time { path: PathBuf, value: String },
}

/// Whether a GTFS `route_type` is a bus on the road network: bus (3), trolleybus (11), or
/// the extended bus (700-799) and trolleybus (800) types.
#[inline]
pub const fn is_road_bus(route_type: u32) -> bool {
    matches!(route_type, 3 | 11 | 700..=800)
}

/// A shape bus trips use.
#[derive(Clone, Debug)]
pub struct Shape {
    pub shape_id: String,
    /// The points in order, as (longitude, latitude).
    pub points: Vec<(f64, f64)>,
    /// Each point's `shape_dist_traveled`, if every point has one (in the feed's own unit).
    pub dist_traveled: Option<Vec<f64>>,
    /// Bus trips in `trips.txt` that use the shape.
    pub trip_count: usize,
    /// The routes of those trips (`route_id`s), sorted and deduplicated.
    pub route_ids: Vec<String>,
}

/// A bus trip.
#[derive(Clone, Debug)]
pub struct Trip {
    pub route_id: String,
    /// The index of the trip's shape in [`Feed::shapes`].
    pub shape: usize,
    /// The stops in `stop_sequence` order.
    pub stops: Vec<TripStop>,
}

/// A stop of a trip (a `stop_times.txt` row).
#[derive(Clone, Debug)]
pub struct TripStop {
    pub stop_sequence: u32,
    pub stop_id: String,
    /// The stop's `shape_dist_traveled`, if it has one (in the feed's own unit).
    pub dist_traveled: Option<f64>,
    /// Scheduled arrival and departure, in seconds from "noon minus 12 hours" on the
    /// service day, as GTFS counts them (so they can pass 24:00:00).
    pub arrival_s: Option<u32>,
    pub departure_s: Option<u32>,
    /// Whether the times are exact (`timepoint` 1 or empty) rather than approximate (0).
    pub timepoint: bool,
}

impl Trip {
    /// The index of the stop with this `stop_sequence`, if the trip has one.
    #[inline]
    pub fn stop_index(&self, stop_sequence: u32) -> Option<usize> {
        self.stops
            .binary_search_by_key(&stop_sequence, |s| s.stop_sequence)
            .ok()
    }
}

/// A feed's bus shapes, trips, and stops.
#[derive(Clone, Debug, Default)]
pub struct Feed {
    pub shapes: Vec<Shape>,
    /// Bus trips by `trip_id`.
    pub trips: HashMap<String, Trip>,
    /// Stop positions (longitude, latitude) by `stop_id`.
    pub stops: HashMap<String, (f64, f64)>,
}

#[derive(Deserialize)]
#[expect(clippy::struct_field_names, reason = "the GTFS column names")]
struct ShapeRow {
    shape_id: String,
    shape_pt_lat: f64,
    shape_pt_lon: f64,
    shape_pt_sequence: u32,
    shape_dist_traveled: Option<f64>,
}

#[derive(Deserialize)]
struct RouteRow {
    route_id: String,
    route_type: u32,
}

#[derive(Deserialize)]
#[expect(clippy::struct_field_names, reason = "the GTFS column names")]
struct TripRow {
    route_id: String,
    trip_id: String,
    shape_id: Option<String>,
}

#[derive(Deserialize)]
struct StopTimeRow {
    trip_id: String,
    arrival_time: Option<String>,
    departure_time: Option<String>,
    stop_id: String,
    stop_sequence: u32,
    shape_dist_traveled: Option<f64>,
    timepoint: Option<u8>,
}

#[derive(Deserialize)]
#[expect(clippy::struct_field_names, reason = "the GTFS column names")]
struct StopRow {
    stop_id: String,
    stop_lat: Option<f64>,
    stop_lon: Option<f64>,
}

/// A shape point with its `shape_pt_sequence` and `shape_dist_traveled`.
type ShapePoint = (u32, (f64, f64), Option<f64>);

/// Reads every row of one of the feed's files.
fn rows<T: for<'de> Deserialize<'de>>(dir: &Path, file: &str) -> Result<Vec<T>, GtfsError> {
    let path = dir.join(file);
    let err = |source| GtfsError::Csv {
        path: path.clone(),
        source,
    };
    csv::Reader::from_path(&path)
        .map_err(err)?
        .deserialize()
        .collect::<Result<Vec<T>, _>>()
        .map_err(err)
}

/// Parses a GTFS time (`H:MM:SS`, hours may pass 23) into seconds.
fn parse_time(value: &str) -> Option<u32> {
    let mut parts = value.trim().split(':');
    let h: u32 = parts.next()?.parse().ok()?;
    let m: u32 = parts.next()?.parse().ok()?;
    let s: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || m > 59 || s > 59 {
        return None;
    }
    h.checked_mul(3600)?.checked_add(m * 60 + s)
}

/// Reads the optional time column of a stop time; empty is `None`, malformed is an error.
fn time_column(dir: &Path, value: Option<&str>) -> Result<Option<u32>, GtfsError> {
    match value.map(str::trim).filter(|v| !v.is_empty()) {
        None => Ok(None),
        Some(v) => parse_time(v).map(Some).ok_or_else(|| GtfsError::Time {
            path: dir.join("stop_times.txt"),
            value: v.to_owned(),
        }),
    }
}

/// Reads an unpacked feed directory (`routes.txt`, `trips.txt`, `shapes.txt`,
/// `stop_times.txt`, and `stops.txt`), keeping only bus trips and the shapes they use.
/// Trips without a shape are left out, since nothing can be placed along them.
///
/// # Errors
///
/// Fails if a file can't be read, has a malformed row, or has a malformed stop time.
pub fn read_feed(dir: &Path) -> Result<Feed, GtfsError> {
    let bus_routes: BTreeSet<String> = rows::<RouteRow>(dir, "routes.txt")?
        .into_iter()
        .filter(|r| is_road_bus(r.route_type))
        .map(|r| r.route_id)
        .collect();

    // Bus trips, and their shape's ID.
    let mut trip_shapes: HashMap<String, (String, String)> = HashMap::new();
    let mut shape_routes: BTreeMap<String, (usize, BTreeSet<String>)> = BTreeMap::new();
    for row in rows::<TripRow>(dir, "trips.txt")? {
        let Some(shape_id) = row.shape_id.filter(|s| !s.is_empty()) else {
            continue;
        };
        if !bus_routes.contains(&row.route_id) {
            continue;
        }
        let entry = shape_routes.entry(shape_id.clone()).or_default();
        entry.0 += 1;
        entry.1.insert(row.route_id.clone());
        trip_shapes.insert(row.trip_id, (row.route_id, shape_id));
    }

    let mut points: BTreeMap<String, Vec<ShapePoint>> = BTreeMap::new();
    for row in rows::<ShapeRow>(dir, "shapes.txt")? {
        if !shape_routes.contains_key(&row.shape_id) {
            continue;
        }
        points.entry(row.shape_id).or_default().push((
            row.shape_pt_sequence,
            (row.shape_pt_lon, row.shape_pt_lat),
            row.shape_dist_traveled,
        ));
    }
    let mut shapes = Vec::with_capacity(points.len());
    let mut shape_index = HashMap::with_capacity(points.len());
    for (shape_id, mut pts) in points {
        let Some((trip_count, routes)) = shape_routes.remove(&shape_id) else {
            continue;
        };
        pts.sort_by_key(|&(seq, _, _)| seq);
        let dist_traveled = pts.iter().map(|&(_, _, d)| d).collect::<Option<Vec<_>>>();
        shape_index.insert(shape_id.clone(), shapes.len());
        shapes.push(Shape {
            shape_id,
            points: pts.iter().map(|&(_, p, _)| p).collect(),
            dist_traveled,
            trip_count,
            route_ids: routes.into_iter().collect(),
        });
    }

    let mut trips: HashMap<String, Trip> = HashMap::with_capacity(trip_shapes.len());
    for row in rows::<StopTimeRow>(dir, "stop_times.txt")? {
        let Some((route_id, shape_id)) = trip_shapes.get(&row.trip_id) else {
            continue;
        };
        // A trip whose shape has no points can't be placed.
        let Some(&shape) = shape_index.get(shape_id) else {
            continue;
        };
        let stop = TripStop {
            stop_sequence: row.stop_sequence,
            stop_id: row.stop_id,
            dist_traveled: row.shape_dist_traveled,
            arrival_s: time_column(dir, row.arrival_time.as_deref())?,
            departure_s: time_column(dir, row.departure_time.as_deref())?,
            timepoint: row.timepoint != Some(0),
        };
        trips
            .entry(row.trip_id)
            .or_insert_with(|| Trip {
                route_id: route_id.clone(),
                shape,
                stops: Vec::new(),
            })
            .stops
            .push(stop);
    }
    for trip in trips.values_mut() {
        trip.stops.sort_by_key(|s| s.stop_sequence);
    }

    let stops = rows::<StopRow>(dir, "stops.txt")?
        .into_iter()
        .filter_map(|s| Some((s.stop_id, (s.stop_lon?, s.stop_lat?))))
        .collect();
    Ok(Feed {
        shapes,
        trips,
        stops,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_parse_past_midnight_and_reject_junk() {
        assert_eq!(parse_time("07:45:00"), Some(7 * 3600 + 45 * 60));
        assert_eq!(parse_time(" 7:05:09"), Some(7 * 3600 + 5 * 60 + 9));
        assert_eq!(parse_time("25:10:00"), Some(25 * 3600 + 600));
        assert_eq!(parse_time("07:60:00"), None);
        assert_eq!(parse_time("07:45"), None);
        assert_eq!(parse_time("07:45:00:00"), None);
        assert_eq!(parse_time("x"), None);
    }

    #[test]
    fn bus_route_types() {
        assert!(is_road_bus(3) && is_road_bus(11) && is_road_bus(700) && is_road_bus(800));
        assert!(!is_road_bus(0) && !is_road_bus(4) && !is_road_bus(801) && !is_road_bus(1));
    }

    fn write_feed(dir: &Path) {
        let files = [
            ("routes.txt", "route_id,route_type\nbus,3\nboat,4\n"),
            (
                "trips.txt",
                "route_id,trip_id,shape_id\nbus,t1,s1\nboat,t2,s2\nbus,t3,\n",
            ),
            (
                "shapes.txt",
                "shape_id,shape_pt_lat,shape_pt_lon,shape_pt_sequence,shape_dist_traveled\n\
                 s1,47.001,-122,2,100\ns1,47.0,-122,1,0\ns2,47,-122.5,1,\ns2,47.1,-122.5,2,\n",
            ),
            (
                "stop_times.txt",
                "trip_id,arrival_time,departure_time,stop_id,stop_sequence,shape_dist_traveled,timepoint\n\
                 t1,08:01:00,08:01:30,b,5,100,0\nt1,08:00:00,08:00:00,a,1,0,\nt2,09:00:00,09:00:00,a,1,,\n",
            ),
            (
                "stops.txt",
                "stop_id,stop_lat,stop_lon\na,47,-122\nb,47.001,-122\nc,,\n",
            ),
        ];
        for (name, body) in files {
            std::fs::write(dir.join(name), body).unwrap();
        }
    }

    #[test]
    fn reads_only_bus_trips_in_order() {
        let dir = tempfile::tempdir().unwrap();
        write_feed(dir.path());
        let feed = read_feed(dir.path()).unwrap();
        assert_eq!(feed.shapes.len(), 1);
        let shape = &feed.shapes[0];
        assert_eq!(shape.shape_id, "s1");
        assert_eq!(shape.points, vec![(-122.0, 47.0), (-122.0, 47.001)]);
        assert_eq!(shape.dist_traveled, Some(vec![0.0, 100.0]));
        assert_eq!(
            (shape.trip_count, shape.route_ids.clone()),
            (1, vec!["bus".to_owned()])
        );

        assert_eq!(feed.trips.len(), 1);
        let t1 = &feed.trips["t1"];
        assert_eq!(t1.shape, 0);
        let seqs: Vec<u32> = t1.stops.iter().map(|s| s.stop_sequence).collect();
        assert_eq!(seqs, vec![1, 5]);
        assert!(t1.stops[0].timepoint && !t1.stops[1].timepoint);
        assert_eq!(t1.stops[1].departure_s, Some(8 * 3600 + 90));
        assert_eq!(t1.stop_index(5), Some(1));
        assert_eq!(t1.stop_index(2), None);

        assert_eq!(feed.stops.len(), 2, "stops without a position are left out");
    }

    #[test]
    fn malformed_time_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        write_feed(dir.path());
        std::fs::write(
            dir.path().join("stop_times.txt"),
            "trip_id,arrival_time,departure_time,stop_id,stop_sequence\nt1,8am,,a,1\n",
        )
        .unwrap();
        assert!(matches!(read_feed(dir.path()), Err(GtfsError::Time { .. })));
    }
}
