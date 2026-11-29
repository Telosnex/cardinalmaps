//! The parts of a static GTFS feed this needs: bus routes' shapes, trips, their stop times,
//! and the stops' positions.
//!
//! Only buses on the road network are kept ([`is_road_bus`]); King County Metro's feed also
//! has water taxis, and a ferry crossing is not road traffic.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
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
    #[error("read any feed (none given)")]
    NoFeeds,
    #[error("date feed version {dir}: no feed_info.txt feed_start_date and no calendar dates")]
    NoStartDate { dir: PathBuf },
    #[error("label feed versions apart: two directories are named {label:?}")]
    DuplicateLabel { label: String },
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

#[derive(Deserialize)]
#[expect(clippy::struct_field_names, reason = "the GTFS column names")]
struct ServiceTripRow {
    route_id: String,
    service_id: String,
    trip_id: String,
}

#[derive(Deserialize)]
struct CalendarRow {
    service_id: String,
    monday: u8,
    tuesday: u8,
    wednesday: u8,
    thursday: u8,
    friday: u8,
    saturday: u8,
    sunday: u8,
    start_date: String,
    end_date: String,
}

#[derive(Deserialize)]
struct CalendarDateRow {
    service_id: String,
    date: String,
    exception_type: u8,
}

/// A `calendar.txt` row: the weekdays a service runs (Monday first) between two dates.
#[derive(Clone, Debug, PartialEq, Eq)]
struct WeeklyService {
    days: [bool; 7],
    /// `YYYYMMDD`, inclusive; compared as strings, which orders them as dates.
    start: String,
    end: String,
}

/// Every trip of a feed (any mode) with its route type and service, and when each service runs:
/// what checking realtime trip IDs against a feed needs.
#[derive(Clone, Debug, Default)]
pub struct TripIndex {
    /// `route_type` and `service_id` by `trip_id`.
    pub trips: HashMap<String, (u32, String)>,
    /// Routes by `route_type`.
    pub route_types: BTreeMap<u32, usize>,
    weekly: HashMap<String, WeeklyService>,
    /// `calendar_dates.txt`: (service, date) to whether it is added (`true`) or removed.
    exceptions: HashMap<(String, String), bool>,
    /// The earliest and latest dates any service runs, as the calendars state them.
    pub first_date: Option<String>,
    pub last_date: Option<String>,
}

impl TripIndex {
    /// Whether `service_id` runs on `date` (`YYYYMMDD`): an exception decides, then the weekly
    /// calendar. A malformed date runs nothing.
    pub fn service_runs(&self, service_id: &str, date: &str) -> bool {
        if let Some(&added) = self
            .exceptions
            .get(&(service_id.to_owned(), date.to_owned()))
        {
            return added;
        }
        let Some(week) = self.weekly.get(service_id) else {
            return false;
        };
        let Ok(day) = jiff::civil::Date::strptime("%Y%m%d", date) else {
            return false;
        };
        let weekday = usize::try_from(day.weekday().to_monday_zero_offset()).unwrap_or(0);
        week.days[weekday] && week.start.as_str() <= date && date <= week.end.as_str()
    }
}

/// Reads every trip of a feed with its route type and service, and the feed's calendars
/// (`calendar.txt` and `calendar_dates.txt`, either of which may be missing).
///
/// # Errors
///
/// Fails if `routes.txt` or `trips.txt` can't be read, or a file has a malformed row.
pub fn read_trip_index(dir: &Path) -> Result<TripIndex, GtfsError> {
    let mut index = TripIndex::default();
    let route_types: HashMap<String, u32> = rows::<RouteRow>(dir, "routes.txt")?
        .into_iter()
        .map(|r| (r.route_id, r.route_type))
        .collect();
    for &t in route_types.values() {
        *index.route_types.entry(t).or_default() += 1;
    }
    for row in rows::<ServiceTripRow>(dir, "trips.txt")? {
        // A trip on a route the feed doesn't list has no type; u32::MAX stands for that.
        let t = route_types.get(&row.route_id).copied().unwrap_or(u32::MAX);
        index.trips.insert(row.trip_id, (t, row.service_id));
    }
    let mut dates: Vec<String> = Vec::new();
    if dir.join("calendar.txt").exists() {
        for row in rows::<CalendarRow>(dir, "calendar.txt")? {
            let days = [
                row.monday,
                row.tuesday,
                row.wednesday,
                row.thursday,
                row.friday,
                row.saturday,
                row.sunday,
            ]
            .map(|d| d == 1);
            dates.push(row.start_date.clone());
            dates.push(row.end_date.clone());
            index.weekly.insert(
                row.service_id,
                WeeklyService {
                    days,
                    start: row.start_date,
                    end: row.end_date,
                },
            );
        }
    }
    if dir.join("calendar_dates.txt").exists() {
        for row in rows::<CalendarDateRow>(dir, "calendar_dates.txt")? {
            if row.exception_type == 1 {
                dates.push(row.date.clone());
            }
            index
                .exceptions
                .insert((row.service_id, row.date), row.exception_type == 1);
        }
    }
    index.first_date = dates.iter().min().cloned();
    index.last_date = dates.iter().max().cloned();
    Ok(index)
}

#[derive(Deserialize)]
struct FeedInfoRow {
    feed_start_date: Option<String>,
}

/// One version's trip IDs, and the date it takes effect.
#[derive(Clone, Debug)]
struct VersionTrips {
    label: String,
    /// `YYYYMMDD`.
    start: String,
    trips: HashSet<String>,
}

/// One static feed, or several versions of an agency's feed, read as one.
///
/// Some agencies publish a new feed version every week or so and reissue trip IDs with it,
/// reuse a trip ID with other stop times, or move a shape's points under the same shape ID
/// (Metro Transit, Minneapolis, does all three within a service pick). No single version then
/// covers weeks of realtime data, and versions can't be merged as they are. So with more than
/// one version, IDs are qualified by the version they come from: trips as `<label>/<trip_id>`,
/// stops as `<label>/<stop_id>`, services as `<label>/<service_id>`, and shapes as
/// `<shape_id>@<label>`, where the label is the version's directory name and a shape whose
/// geometry is the same in several versions keeps the label of the first (so its trips share
/// one matched shape). A realtime trip resolves to the newest version that has taken effect on
/// its service date and has the trip ([`FeedSet::trip_key`]).
///
/// With one feed nothing is qualified, and every trip ID resolves to itself whatever the date,
/// exactly as reading that feed alone.
#[derive(Clone, Debug)]
pub struct FeedSet {
    /// Bus shapes, trips, and stops of every version, under their qualified IDs.
    pub feed: Feed,
    /// Every trip of every version, under its qualified ID.
    pub index: TripIndex,
    /// Oldest first; empty with a single feed.
    versions: Vec<VersionTrips>,
}

/// A version's effective date: `feed_info.txt`'s `feed_start_date`, else its first calendar
/// date.
fn version_start(dir: &Path, index: &TripIndex) -> Result<String, GtfsError> {
    let from_info = if dir.join("feed_info.txt").exists() {
        rows::<FeedInfoRow>(dir, "feed_info.txt")?
            .into_iter()
            .find_map(|r| r.feed_start_date.filter(|d| !d.trim().is_empty()))
    } else {
        None
    };
    from_info
        .or_else(|| index.first_date.clone())
        .ok_or_else(|| GtfsError::NoStartDate {
            dir: dir.to_path_buf(),
        })
}

/// A version's label: its directory's name.
fn version_label(dir: &Path) -> String {
    dir.file_name().map_or_else(
        || dir.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// A shape's identity across versions: its ID and the exact bits of its points and distances.
type ShapeIdentity = (String, Vec<(u64, u64)>, Option<Vec<u64>>);

fn shape_identity(shape: &Shape) -> ShapeIdentity {
    (
        shape.shape_id.clone(),
        shape
            .points
            .iter()
            .map(|&(x, y)| (x.to_bits(), y.to_bits()))
            .collect(),
        shape
            .dist_traveled
            .as_ref()
            .map(|d| d.iter().map(|v| v.to_bits()).collect()),
    )
}

impl FeedSet {
    /// Reads one static feed, or several versions of one (see [`FeedSet`]).
    ///
    /// # Errors
    ///
    /// Fails if no directory is given, a feed can't be read (as [`read_feed`] and
    /// [`read_trip_index`]), a version has no effective date, or two directories share a name.
    pub fn read(dirs: &[PathBuf]) -> Result<Self, GtfsError> {
        match dirs {
            [] => Err(GtfsError::NoFeeds),
            [one] => Ok(Self {
                feed: read_feed(one)?,
                index: read_trip_index(one)?,
                versions: Vec::new(),
            }),
            many => {
                let mut parts = Vec::with_capacity(many.len());
                for dir in many {
                    let index = read_trip_index(dir)?;
                    let start = version_start(dir, &index)?;
                    parts.push((version_label(dir), start, read_feed(dir)?, index));
                }
                Self::merge(parts)
            }
        }
    }

    /// Merges versions given as (label, effective date, bus feed, trip index).
    fn merge(mut parts: Vec<(String, String, Feed, TripIndex)>) -> Result<Self, GtfsError> {
        parts.sort_by(|a, b| (&a.1, &a.0).cmp(&(&b.1, &b.0)));
        let mut labels = BTreeSet::new();
        for (label, ..) in &parts {
            if !labels.insert(label.clone()) {
                return Err(GtfsError::DuplicateLabel {
                    label: label.clone(),
                });
            }
        }
        let mut feed = Feed::default();
        let mut index = TripIndex::default();
        let mut shape_keys: HashMap<ShapeIdentity, usize> = HashMap::new();
        let mut versions = Vec::with_capacity(parts.len());
        for (label, start, part, part_index) in parts {
            // Each of this version's shapes, as an index into the merged shapes.
            let mut remap = Vec::with_capacity(part.shapes.len());
            for shape in part.shapes {
                let identity = shape_identity(&shape);
                let i = if let Some(&i) = shape_keys.get(&identity) {
                    let merged: &mut Shape = &mut feed.shapes[i];
                    merged.trip_count += shape.trip_count;
                    let mut routes: BTreeSet<String> = merged.route_ids.drain(..).collect();
                    routes.extend(shape.route_ids);
                    merged.route_ids = routes.into_iter().collect();
                    i
                } else {
                    let i = feed.shapes.len();
                    shape_keys.insert(identity, i);
                    feed.shapes.push(Shape {
                        shape_id: format!("{}@{label}", shape.shape_id),
                        ..shape
                    });
                    i
                };
                remap.push(i);
            }
            for (trip_id, mut trip) in part.trips {
                trip.shape = remap[trip.shape];
                for stop in &mut trip.stops {
                    stop.stop_id = format!("{label}/{}", stop.stop_id);
                }
                feed.trips.insert(format!("{label}/{trip_id}"), trip);
            }
            for (stop_id, position) in part.stops {
                feed.stops.insert(format!("{label}/{stop_id}"), position);
            }
            let trips: HashSet<String> = part_index.trips.keys().cloned().collect();
            for (trip_id, (route_type, service)) in part_index.trips {
                index.trips.insert(
                    format!("{label}/{trip_id}"),
                    (route_type, format!("{label}/{service}")),
                );
            }
            // Routes are counted by the newest version (they're the same routes in all).
            index.route_types = part_index.route_types;
            for (service, week) in part_index.weekly {
                index.weekly.insert(format!("{label}/{service}"), week);
            }
            for ((service, date), added) in part_index.exceptions {
                index
                    .exceptions
                    .insert((format!("{label}/{service}"), date), added);
            }
            index.first_date = index
                .first_date
                .into_iter()
                .chain(part_index.first_date)
                .min();
            index.last_date = index
                .last_date
                .into_iter()
                .chain(part_index.last_date)
                .max();
            versions.push(VersionTrips {
                label,
                start,
                trips,
            });
        }
        // Shapes in ID order, as a single feed has them, so outputs are stable.
        let mut order: Vec<usize> = (0..feed.shapes.len()).collect();
        order.sort_by(|&a, &b| feed.shapes[a].shape_id.cmp(&feed.shapes[b].shape_id));
        let mut new_index = vec![0; order.len()];
        for (new, &old) in order.iter().enumerate() {
            new_index[old] = new;
        }
        let mut shapes: Vec<Option<Shape>> = feed.shapes.into_iter().map(Some).collect();
        feed.shapes = order.iter().filter_map(|&old| shapes[old].take()).collect();
        for trip in feed.trips.values_mut() {
            trip.shape = new_index[trip.shape];
        }
        Ok(Self {
            feed,
            index,
            versions,
        })
    }

    /// Whether IDs are qualified by version (more than one feed was read).
    #[inline]
    pub fn is_versioned(&self) -> bool {
        !self.versions.is_empty()
    }

    /// The key a realtime trip ID has in [`FeedSet::feed`] and [`FeedSet::index`] on a service
    /// date (`YYYYMMDD`): itself with a single feed; otherwise qualified by the newest version
    /// that took effect on or before the date and has the trip, or `None` if no such version
    /// does (a version published later may reuse the ID for another trip, so it never counts).
    pub fn trip_key<'a>(&self, trip_id: &'a str, service_date: &str) -> Option<Cow<'a, str>> {
        if self.versions.is_empty() {
            return Some(Cow::Borrowed(trip_id));
        }
        self.versions
            .iter()
            .rev()
            .filter(|v| v.start.as_str() <= service_date)
            .find(|v| v.trips.contains(trip_id))
            .map(|v| Cow::Owned(format!("{}/{trip_id}", v.label)))
    }

    /// An ID without its version qualifier (`<label>/` in front), as the feed gives it.
    #[inline]
    pub fn raw_id<'a>(&self, key: &'a str) -> &'a str {
        if self.versions.is_empty() {
            return key;
        }
        // Labels are directory names, so they hold no `/`; the ID after it may.
        key.split_once('/').map_or(key, |(_, id)| id)
    }
}

/// The service date (`YYYYMMDD`) to resolve a trip on: its `start_date` if it has one,
/// otherwise the day a positions file is named after (`YYYY-MM-DD`, or anything else, used as
/// it is with dashes taken out).
pub fn service_date(start_date: &str, file_day: &str) -> String {
    if start_date.is_empty() {
        file_day.replace('-', "")
    } else {
        start_date.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use super::*;

    /// A version of a feed in `dir`: route `bus`, trips `(trip_id, shape_id, stop ids)`, and
    /// shapes `(shape_id, longitude)` running north from the equator, effective `start`.
    fn write_version(
        dir: &Path,
        start: Option<&str>,
        trips: &[(&str, &str, &[&str])],
        shapes: &[(&str, f64)],
    ) {
        std::fs::create_dir_all(dir).unwrap();
        let mut trips_txt = "route_id,service_id,trip_id,shape_id\n".to_owned();
        let mut stop_times =
            "trip_id,arrival_time,departure_time,stop_id,stop_sequence\n".to_owned();
        for (trip, shape, stops) in trips {
            writeln!(trips_txt, "bus,wk,{trip},{shape}").unwrap();
            for (i, stop) in stops.iter().enumerate() {
                writeln!(stop_times, "{trip},08:00:00,08:00:00,{stop},{}", i + 1).unwrap();
            }
        }
        let mut shapes_txt = "shape_id,shape_pt_lat,shape_pt_lon,shape_pt_sequence\n".to_owned();
        for (shape, lng) in shapes {
            write!(shapes_txt, "{shape},0,{lng},1\n{shape},0.01,{lng},2\n").unwrap();
        }
        let files = [
            ("routes.txt", "route_id,route_type\nbus,3\n".to_owned()),
            ("trips.txt", trips_txt),
            ("stop_times.txt", stop_times),
            ("shapes.txt", shapes_txt),
            (
                "stops.txt",
                "stop_id,stop_lat,stop_lon\na,0,0\nb,0.005,0\nc,0.01,0\n".to_owned(),
            ),
            (
                "calendar.txt",
                "service_id,monday,tuesday,wednesday,thursday,friday,saturday,sunday,\
                 start_date,end_date\nwk,1,1,1,1,1,1,1,20260901,20261231\n"
                    .to_owned(),
            ),
        ];
        for (name, body) in files {
            std::fs::write(dir.join(name), body).unwrap();
        }
        if let Some(start) = start {
            std::fs::write(
                dir.join("feed_info.txt"),
                format!("feed_publisher_name,feed_start_date\nx,{start}\n"),
            )
            .unwrap();
        }
    }

    #[test]
    fn a_single_feed_is_read_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let v = dir.path().join("only");
        write_version(&v, None, &[("t1", "s1", &["a", "b"])], &[("s1", 0.0)]);
        let set = FeedSet::read(&[v]).unwrap();
        assert!(!set.is_versioned());
        assert_eq!(set.feed.shapes[0].shape_id, "s1");
        assert!(set.feed.trips.contains_key("t1"));
        assert_eq!(set.feed.trips["t1"].stops[0].stop_id, "a");
        assert!(set.feed.stops.contains_key("a"));
        // Any date, and trips the feed doesn't have, resolve to themselves.
        assert_eq!(set.trip_key("t1", "19700101").as_deref(), Some("t1"));
        assert_eq!(set.trip_key("zz", "").as_deref(), Some("zz"));
        assert_eq!(set.raw_id("x/y"), "x/y");
        assert!(matches!(FeedSet::read(&[]), Err(GtfsError::NoFeeds)));
    }

    #[test]
    fn versions_resolve_by_service_date_and_share_identical_shapes() {
        let dir = tempfile::tempdir().unwrap();
        let (v1, v2) = (dir.path().join("v1"), dir.path().join("v2"));
        // v1: t1 and t2 on s1 and s2. v2, a week later: t1 reissued with another stop list,
        // t3 new, t2 gone; s1 unchanged, s2 moved east.
        write_version(
            &v1,
            Some("20261001"),
            &[("t1", "s1", &["a", "b"]), ("t2", "s2", &["a", "c"])],
            &[("s1", 0.0), ("s2", 0.001)],
        );
        write_version(
            &v2,
            Some("20261008"),
            &[("t1", "s1", &["a", "b", "c"]), ("t3", "s2", &["b", "c"])],
            &[("s1", 0.0), ("s2", 0.002)],
        );
        // Given newest first: versions are ordered by date, not argument order.
        let set = FeedSet::read(&[v2, v1]).unwrap();
        assert!(set.is_versioned());
        let ids: Vec<&str> = set
            .feed
            .shapes
            .iter()
            .map(|s| s.shape_id.as_str())
            .collect();
        assert_eq!(ids, ["s1@v1", "s2@v1", "s2@v2"]);
        assert_eq!(set.feed.shapes[0].trip_count, 2, "t1 in both versions");
        let key = |t, d| set.trip_key(t, d).map(Cow::into_owned);
        assert_eq!(key("t1", "20261005").as_deref(), Some("v1/t1"));
        assert_eq!(key("t1", "20261008").as_deref(), Some("v2/t1"));
        // A trip the newest version dropped falls back to the version that has it.
        assert_eq!(key("t2", "20261010").as_deref(), Some("v1/t2"));
        // A version published after the date never counts.
        assert_eq!(key("t3", "20261005"), None);
        assert_eq!(key("t1", "20260930"), None);
        assert_eq!(key("t1", ""), None);
        let t1 = &set.feed.trips["v2/t1"];
        assert_eq!(set.feed.shapes[t1.shape].shape_id, "s1@v1");
        assert_eq!(t1.stops.len(), 3);
        assert_eq!(t1.stops[0].stop_id, "v2/a");
        let t3 = &set.feed.trips["v2/t3"];
        assert_eq!(set.feed.shapes[t3.shape].shape_id, "s2@v2");
        assert!(set.feed.stops.contains_key("v1/c") && set.feed.stops.contains_key("v2/c"));
        assert_eq!(set.raw_id("v2/a/b"), "a/b");
        assert_eq!(set.index.trips["v1/t2"], (3, "v1/wk".to_owned()));
        assert!(set.index.service_runs("v2/wk", "20261010"));
    }

    #[test]
    fn versions_need_a_date_and_distinct_names() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a/v"), dir.path().join("b/v"));
        write_version(
            &a,
            Some("20261001"),
            &[("t1", "s1", &["a"])],
            &[("s1", 0.0)],
        );
        write_version(
            &b,
            Some("20261008"),
            &[("t1", "s1", &["a"])],
            &[("s1", 0.0)],
        );
        assert!(matches!(
            FeedSet::read(&[a.clone(), b]),
            Err(GtfsError::DuplicateLabel { .. })
        ));
        // No feed_info.txt: the calendars' first date stands in.
        let c = dir.path().join("c");
        write_version(&c, None, &[("t1", "s1", &["a"])], &[("s1", 0.0)]);
        let set = FeedSet::read(&[a, c.clone()]).unwrap();
        assert_eq!(set.trip_key("t1", "20260905").as_deref(), Some("c/t1"));
        let d = dir.path().join("d");
        write_version(&d, None, &[("t1", "s1", &["a"])], &[("s1", 0.0)]);
        std::fs::remove_file(d.join("calendar.txt")).unwrap();
        assert!(matches!(
            FeedSet::read(&[c.clone(), d]),
            Err(GtfsError::NoStartDate { .. })
        ));
    }

    #[test]
    fn service_dates_fall_back_to_the_file_day() {
        assert_eq!(service_date("20261103", "2026-11-04"), "20261103");
        assert_eq!(service_date("", "2026-11-04"), "20261104");
    }

    #[test]
    fn services_run_by_calendar_and_exceptions() {
        let dir = tempfile::tempdir().unwrap();
        write_feed(dir.path());
        std::fs::write(
            dir.path().join("trips.txt"),
            "route_id,service_id,trip_id\nbus,wk,t1\nboat,we,t2\nghost,wk,t3\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("calendar.txt"),
            "service_id,monday,tuesday,wednesday,thursday,friday,saturday,sunday,start_date,end_date\n\
             wk,1,1,1,1,1,0,0,20261001,20261130\nwe,0,0,0,0,0,1,1,20261001,20261130\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("calendar_dates.txt"),
            "service_id,date,exception_type\nwk,20261111,2\nwe,20261111,1\nwk,20261205,1\n",
        )
        .unwrap();
        let index = read_trip_index(dir.path()).unwrap();
        assert_eq!(index.trips["t1"], (3, "wk".to_owned()));
        assert_eq!(index.trips["t2"].0, 4);
        assert_eq!(
            index.trips["t3"].0,
            u32::MAX,
            "a route the feed doesn't list"
        );
        assert_eq!(index.route_types.get(&3), Some(&1));
        // 2026-11-10 is a Tuesday, 2026-11-14 a Saturday, 2026-11-11 a Wednesday.
        assert!(index.service_runs("wk", "20261110"));
        assert!(!index.service_runs("wk", "20261114"));
        assert!(index.service_runs("we", "20261114"));
        assert!(!index.service_runs("wk", "20261111"), "removed");
        assert!(index.service_runs("we", "20261111"), "added");
        assert!(!index.service_runs("wk", "20261201"), "past the end");
        assert!(index.service_runs("wk", "20261205"), "added past the end");
        assert!(!index.service_runs("wk", "junk"));
        assert!(!index.service_runs("none", "20261110"));
        assert_eq!(index.first_date.as_deref(), Some("20261001"));
        assert_eq!(index.last_date.as_deref(), Some("20261205"));
    }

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
