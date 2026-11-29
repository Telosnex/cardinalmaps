//! Profiles a vehicle-positions feed against its static feed, to find the conventions the later
//! stages depend on instead of assuming one agency's.
//!
//! The pipeline was built on King County Metro, whose feed has quirks a reader can't know from
//! the spec: its `current_stop_sequence` names the *next* stop even when `current_status` is
//! `STOPPED_AT` (the spec says the stop the vehicle is at), and dwell can only be seen through
//! that flag. Another feed may follow the spec, never send `STOPPED_AT`, restamp stale positions,
//! or measure `shape_dist_traveled` in another unit. A [`FeedProfile`] holds what was measured
//! ([`Measurements`]) and the [`Conventions`] inferred from it, which `project-pings`,
//! `travel-times`, and `passages` take as `--feed-profile`. The conventions can be edited by hand
//! when an inference is wrong; the stages read nothing else from the file.
//!
//! # What is measured, and why
//!
//! - Report intervals, field coverage, duplicates, and how stale positions are: the sampling
//!   argument in [`crate::travel_times`] needs reports at times that don't depend on what the
//!   bus does, and deduplication by the vehicle's own `timestamp` needs that timestamp to change
//!   only when the position does.
//! - For each `current_status`, how far a report is from the stop its `current_stop_sequence`
//!   names and from the stop before it. A stopped bus is at one of them, a few meters away, and
//!   hundreds of meters from the other, so the medians tell which one the feed means.
//! - Whether `STOPPED_AT` catches dwell: of reports where the bus stands still (the same place
//!   as the reports either side) near a stop, the share flagged; and of reports where it is
//!   clearly moving, the share flagged anyway.
//! - The share of realtime trip IDs (and trip instances by service date) the static feed has,
//!   per day: a static feed from another service period joins few.
//! - Whether stop times and shapes carry `shape_dist_traveled`, and in what unit (the ratio of a
//!   shape's last value to its length).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::gtfs::{Feed, FeedSet, TripIndex, service_date};
use crate::polyline::distance_m;
use crate::vehicle_positions::RawRow;

/// The version of the profile file; a stage refuses a file of another version.
pub const PROFILE_VERSION: u32 = 1;

/// `VehicleStopStatus` values.
pub const INCOMING_AT: i32 = 0;
pub const STOPPED_AT: i32 = 1;
pub const IN_TRANSIT_TO: i32 = 2;

/// The fewest `STOPPED_AT` reports, placed against both candidate stops, for the stop
/// convention to be inferred.
pub const MIN_STOPPED_REPORTS: usize = 200;
/// One candidate stop must be this many times closer (in median) than the other.
pub const CONVENTION_CONTRAST: f64 = 3.0;
/// A report is stationary when it is within this distance of the reports either side, in
/// meters (GPS jitter at a standing bus is a few meters).
pub const STATIONARY_M: f64 = 3.0;
/// A stationary report this close to a stop counts as at the stop, in meters.
pub const AT_STOP_M: f64 = 30.0;
/// A report is moving when its speed to each neighbour, by position, is above this (m/s).
pub const MOVING_MPS: f64 = 2.0;
/// Neighbours farther apart in time than this don't count for stationary or moving (seconds).
pub const NEIGHBOUR_GAP_S: i64 = 120;
/// The least share of stationary at-stop reports `STOPPED_AT` must flag for it to stand for
/// dwell.
pub const MIN_FLAG_RECALL: f64 = 0.5;
/// The most share of moving reports `STOPPED_AT` may flag for it to stand for dwell. Set
/// between the two feeds measured, with room either side: King County Metro's flag, which stands
/// for dwell, marks 4.5% of moving reports (stale stop labels and fixes); Metro Transit's, a
/// geofence around each stop, marks 33%.
pub const MAX_FLAG_FALSE: f64 = 0.10;

/// Reading or writing a profile failed.
#[derive(Debug, Error)]
pub enum FeedProfileError {
    #[error("read {path}: {source}")]
    Read {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("parse {path}: {source}")]
    Parse {
        path: String,
        #[source]
        source: serde_json::Error,
    },
    #[error("use a profile of version {found} (this reads version {PROFILE_VERSION})")]
    Version { found: u32 },
}

/// Which stop a `STOPPED_AT` report is at, relative to the one its `current_stop_sequence`
/// names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StoppedAtStop {
    /// The named stop, as the GTFS-realtime spec says.
    Named,
    /// The stop before the named one: the sequence always names the next stop (King County
    /// Metro).
    Previous,
}

/// Where dwell at stops is taken from.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum Dwell {
    /// Reports flagged `STOPPED_AT` are dwell.
    StatusFlag,
    /// Reports of a bus standing still near a stop are dwell, flags or not
    /// ([`crate::dwell`]).
    StopZone(StopZone),
}

/// The stop-zone dwell rule: a report is dwell when it lies within `before_m` before a stop to
/// `after_m` after it, along the shape, and the bus is slower than `max_speed_mps` there.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct StopZone {
    pub before_m: f64,
    pub after_m: f64,
    pub max_speed_mps: f64,
}

impl Default for StopZone {
    fn default() -> Self {
        Self {
            before_m: 30.0,
            after_m: 30.0,
            max_speed_mps: 1.0,
        }
    }
}

/// What the later stages follow.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Conventions {
    pub stopped_at_stop: StoppedAtStop,
    pub dwell: Dwell,
}

/// A profile: what was measured, what was inferred from it, and anything to look at by hand.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FeedProfile {
    pub version: u32,
    pub conventions: Conventions,
    /// Why each convention was chosen, and what looked wrong.
    pub notes: Vec<String>,
    pub measurements: Measurements,
}

/// The part of a profile a stage reads.
#[derive(Deserialize)]
struct ProfileHead {
    version: u32,
    conventions: Conventions,
}

/// Reads the conventions of a profile file.
///
/// # Errors
///
/// Fails if the file can't be read or parsed, or is of another [`PROFILE_VERSION`].
pub fn read_conventions(path: &Path) -> Result<Conventions, FeedProfileError> {
    let text = std::fs::read_to_string(path).map_err(|source| FeedProfileError::Read {
        path: path.display().to_string(),
        source,
    })?;
    let head: ProfileHead =
        serde_json::from_str(&text).map_err(|source| FeedProfileError::Parse {
            path: path.display().to_string(),
            source,
        })?;
    if head.version != PROFILE_VERSION {
        return Err(FeedProfileError::Version {
            found: head.version,
        });
    }
    Ok(head.conventions)
}

/// Quantiles of a sample.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Quantiles {
    pub n: u64,
    pub p10: f64,
    pub p25: f64,
    pub p50: f64,
    pub p75: f64,
    pub p90: f64,
}

impl Quantiles {
    /// The quantiles of `values` (any order), by nearest rank; `None` if empty.
    pub fn of(values: &mut [f64]) -> Option<Self> {
        if values.is_empty() {
            return None;
        }
        values.sort_by(f64::total_cmp);
        let at = |q: f64| {
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                clippy::cast_precision_loss,
                reason = "a rank within the slice"
            )]
            let i = ((values.len() - 1) as f64 * q).round() as usize;
            values[i]
        };
        Some(Self {
            n: values.len() as u64,
            p10: at(0.1),
            p25: at(0.25),
            p50: at(0.5),
            p75: at(0.75),
            p90: at(0.9),
        })
    }
}

/// Counts of whole values from 0 to `MAX`, and above.
#[derive(Clone, Debug, PartialEq)]
struct Histogram {
    /// Value `v` in `counts[v - offset]`, clamped to the ends.
    offset: i64,
    counts: Vec<u64>,
}

impl Histogram {
    fn new(lo: i64, hi: i64) -> Self {
        let len = usize::try_from(hi - lo + 1).unwrap_or(1);
        Self {
            offset: lo,
            counts: vec![0; len],
        }
    }

    fn add(&mut self, v: i64) {
        let last = self.counts.len() - 1;
        let i = usize::try_from(v - self.offset).map_or(0, |i| i.min(last));
        self.counts[i] += 1;
    }

    fn total(&self) -> u64 {
        self.counts.iter().sum()
    }

    /// The value at quantile `q`, by nearest rank (clamped values report the clamp).
    fn quantile(&self, q: f64) -> Option<i64> {
        let total = self.total();
        if total == 0 {
            return None;
        }
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss,
            reason = "a rank below the total"
        )]
        let rank = ((total - 1) as f64 * q).round() as u64;
        let mut seen = 0;
        for (i, &c) in self.counts.iter().enumerate() {
            seen += c;
            if seen > rank {
                return Some(self.offset + i64::try_from(i).unwrap_or(i64::MAX));
            }
        }
        None
    }

    /// The most common value.
    fn mode(&self) -> Option<i64> {
        let (i, &c) = self
            .counts
            .iter()
            .enumerate()
            .max_by_key(|&(i, &c)| (c, usize::MAX - i))?;
        (c > 0).then(|| self.offset + i64::try_from(i).unwrap_or(i64::MAX))
    }

    /// The share of values in `[lo, hi]`.
    fn share(&self, lo: i64, hi: i64) -> f64 {
        let total = self.total();
        if total == 0 {
            return 0.0;
        }
        let n: u64 = self
            .counts
            .iter()
            .enumerate()
            .filter(|&(i, _)| {
                let v = self.offset + i64::try_from(i).unwrap_or(i64::MAX);
                (lo..=hi).contains(&v)
            })
            .map(|(_, &c)| c)
            .sum();
        ratio(n, total)
    }

    fn intervals(&self) -> Intervals {
        Intervals {
            quantiles: self.quantiles(),
            mode_s: self.mode(),
            share_le_10s: self.share(i64::MIN, 10),
            share_11_20s: self.share(11, 20),
            share_21_40s: self.share(21, 40),
            share_41_120s: self.share(41, 120),
            share_gt_120s: self.share(121, i64::MAX),
        }
    }

    fn quantiles(&self) -> Option<Quantiles> {
        #[expect(clippy::cast_precision_loss, reason = "seconds")]
        let q = |p| self.quantile(p).map(|v| v as f64);
        Some(Quantiles {
            n: self.total(),
            p10: q(0.1)?,
            p25: q(0.25)?,
            p50: q(0.5)?,
            p75: q(0.75)?,
            p90: q(0.9)?,
        })
    }
}

/// `n / d`, or 0 when `d` is 0.
#[inline]
fn ratio(n: u64, d: u64) -> f64 {
    #[expect(clippy::cast_precision_loss, reason = "counts far below 2^52")]
    if d == 0 { 0.0 } else { n as f64 / d as f64 }
}

/// Report intervals: the time between a vehicle's consecutive distinct reports.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Intervals {
    pub quantiles: Option<Quantiles>,
    pub mode_s: Option<i64>,
    /// Shares of intervals in a few ranges: up to 10 s, 11-20 s, 21-40 s, 41-120 s, longer.
    pub share_le_10s: f64,
    pub share_11_20s: f64,
    pub share_21_40s: f64,
    pub share_41_120s: f64,
    pub share_gt_120s: f64,
}

/// Shares of deduplicated reports that carry each field.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Coverage {
    pub trip_id: f64,
    pub start_date: f64,
    pub stop_sequence: f64,
    pub stop_id: f64,
    pub status: f64,
    pub speed: f64,
    pub bearing: f64,
}

/// How far reports of one status are from the stop named and the one before it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StopDistances {
    /// Reports of this status.
    pub reports: u64,
    /// Meters to the named stop, and to the one before it (where the trip has both).
    pub to_named_m: Option<Quantiles>,
    pub to_previous_m: Option<Quantiles>,
    /// Of reports with a `stop_id`, the share whose `stop_id` is the named stop's, and the
    /// share whose is the previous one's.
    pub stop_id_is_named: Option<f64>,
    pub stop_id_is_previous: Option<f64>,
}

/// How well `STOPPED_AT` stands for a bus standing at a stop.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FlagCheck {
    /// Reports standing still (by position) within [`AT_STOP_M`] of the named or previous
    /// stop, and the share of them flagged.
    pub stationary_at_stop: u64,
    pub stationary_flagged: f64,
    /// Reports clearly moving ([`MOVING_MPS`]), and the share of them flagged.
    pub moving: u64,
    pub moving_flagged: f64,
    /// How far those flagged moving reports are from the named stop, in meters.
    pub moving_flagged_to_named_m: Option<Quantiles>,
    /// Of reports with a speed of under 0.5 m/s within [`AT_STOP_M`] of a stop, the share
    /// flagged (`None` without speeds).
    pub slow_at_stop: u64,
    pub slow_flagged: Option<f64>,
    /// Pairs of a trip instance and a named stop with at least one report, and the share with a
    /// `STOPPED_AT` one: what share of stop visits a flag catches.
    pub stop_visits: u64,
    pub stop_visits_flagged: f64,
}

/// Reports with a speed, and how many of them are slow.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeedCount {
    pub with_speed: u64,
    pub slow: u64,
}

/// Rows with a vehicle and a position but no timestamp, summed over days (a vehicle counts
/// once a day).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Untimed {
    /// Vehicles with such rows, and of them, vehicles with no timestamped row that day.
    pub vehicles: u64,
    pub only_untimed_vehicles: u64,
    /// Vehicles with timestamped rows.
    pub timed_vehicles: u64,
    /// Distinct (vehicle, position) among such rows: about how many reports they are.
    pub distinct_positions: u64,
}

/// One day's (file's) join against the static feed.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DayJoin {
    pub day: String,
    /// Distinct trip IDs in the day's reports.
    pub trip_ids: u64,
    /// Shares of them in the static feed at all, and as bus trips with a shape.
    pub in_static: f64,
    pub bus_with_shape: f64,
    /// The share of reports (deduplicated, with a trip ID) whose trip is a bus trip with a shape.
    pub reports_bus_with_shape: f64,
    /// Of distinct (trip, `start_date`) instances in the static feed, the share whose service
    /// runs on that date by the static calendars (`None` without start dates).
    pub service_runs: Option<f64>,
}

/// What the static feed says, for the stages that read it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StaticFacts {
    /// Routes by `route_type` (all modes).
    pub route_types: BTreeMap<u32, usize>,
    /// Bus trips with a shape, and bus shapes.
    pub bus_trips: u64,
    pub bus_shapes: u64,
    /// The share of those trips' stop times with `shape_dist_traveled`, and of the shapes with
    /// it on every point.
    pub stop_times_with_dist: f64,
    pub shapes_with_dist: f64,
    /// A shape's last `shape_dist_traveled` over its length in meters, and the unit it implies.
    pub dist_per_meter: Option<Quantiles>,
    pub dist_unit: Option<String>,
    /// The share of those stop times whose stop has a position.
    pub stops_with_position: f64,
    /// The first and last dates the static calendars run any service.
    pub first_date: Option<String>,
    pub last_date: Option<String>,
}

/// Everything measured.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Measurements {
    /// The position files read.
    pub days: Vec<String>,
    /// Rows read, rows without a vehicle, timestamp, or position, and rows repeating a
    /// (trip instance, timestamp) already read, as `project-pings` deduplicates.
    pub rows: u64,
    pub incomplete: u64,
    /// Incomplete rows by what they lack (`vehicle_id`, `timestamp`, `position`), and by
    /// whether they have a trip anyway (`with_trip_id`).
    pub incomplete_lacking: BTreeMap<String, u64>,
    /// Incomplete rows by the `route_id` they give (empty for none).
    pub incomplete_routes: BTreeMap<String, u64>,
    pub duplicate_share: f64,
    /// Distinct (vehicle, timestamp) reports.
    pub reports: u64,
    pub coverage: Coverage,
    pub intervals: Intervals,
    /// The time to the vehicle's next report (same trip), by where the report is and what it
    /// says: `near_stop` (within [`AT_STOP_M`] of the named or previous stop) and
    /// `away_from_stop`, `stopped_at` and `not_stopped_at`. The sampling argument in
    /// [`crate::travel_times`] needs these alike: a feed that reports on events (arriving at a
    /// stop, say) would sample standing time more or less often than moving time.
    pub intervals_by_state: BTreeMap<String, Intervals>,
    /// How old a report is when first fetched: fetch time less its timestamp, in seconds.
    pub age_s: Option<Quantiles>,
    /// Shares of reports older than 60 s when first fetched, and stamped after the fetch.
    pub stale_share: f64,
    pub future_share: f64,
    /// The share of reports at exactly the position of the vehicle's report before (same
    /// trip), though its timestamp changed.
    pub repeated_fix_share: f64,
    /// Reports by `current_status` (`null`, `incoming_at`, `stopped_at`, `in_transit_to`, or the
    /// number sent).
    pub status_counts: BTreeMap<String, u64>,
    /// By the same keys.
    pub stop_distances: BTreeMap<String, StopDistances>,
    /// Reports on a bus trip naming a `current_stop_sequence` the trip doesn't have, and
    /// without one.
    pub unknown_stop_sequence: u64,
    pub no_stop_sequence: u64,
    pub flags: FlagCheck,
    /// Speeds where given, in m/s.
    pub speed_mps: Option<Quantiles>,
    /// By status (as [`Measurements::status_counts`]): reports with a speed, and of them
    /// under 0.5 m/s.
    pub speed_by_status: BTreeMap<String, SpeedCount>,
    pub untimed: Untimed,
    pub joins: Vec<DayJoin>,
    /// Deduplicated reports whose trip is in the static feed, by its route's `route_type`.
    pub report_route_types: BTreeMap<u32, u64>,
    /// Deduplicated reports whose trip isn't in the static feed, by the `route_id` they give
    /// (empty for none).
    pub unjoined_routes: BTreeMap<String, u64>,
    pub static_feed: StaticFacts,
}

/// The name a status is counted under.
fn status_key(status: Option<i32>) -> String {
    match status {
        None => "null".to_owned(),
        Some(INCOMING_AT) => "incoming_at".to_owned(),
        Some(STOPPED_AT) => "stopped_at".to_owned(),
        Some(IN_TRANSIT_TO) => "in_transit_to".to_owned(),
        Some(other) => other.to_string(),
    }
}

/// Per-status distance samples.
#[derive(Clone, Debug, Default)]
struct DistanceAcc {
    reports: u64,
    named: Vec<f64>,
    previous: Vec<f64>,
    stop_ids: u64,
    stop_id_named: u64,
    stop_id_previous: u64,
}

/// Sums over days, for [`Profiler::finish`].
#[derive(Debug)]
pub struct Profiler<'a> {
    set: &'a FeedSet,
    m: Measurements,
    duplicates: u64,
    intervals: Histogram,
    age: Histogram,
    stale: u64,
    future: u64,
    aged: u64,
    repeated: u64,
    repeat_candidates: u64,
    coverage: [u64; 7],
    distances: HashMap<String, DistanceAcc>,
    speeds: Vec<f64>,
    flag_counts: [u64; 8],
    moving_flagged: Vec<f64>,
    state_intervals: BTreeMap<String, Histogram>,
}

/// A deduplicated report, as the profiler walks a vehicle's day.
#[derive(Clone, Copy, Debug)]
struct Seen<'r> {
    row: &'r RawRow,
    timestamp: i64,
    lnglat: (f64, f64),
}

impl<'a> Profiler<'a> {
    /// A profiler against a static feed (or several versions of one, each trip resolved on its
    /// service date as the pipeline does).
    pub fn new(set: &'a FeedSet) -> Self {
        Self {
            set,
            m: Measurements::default(),
            duplicates: 0,
            intervals: Histogram::new(0, 600),
            age: Histogram::new(-600, 3600),
            stale: 0,
            future: 0,
            aged: 0,
            repeated: 0,
            repeat_candidates: 0,
            coverage: [0; 7],
            distances: HashMap::new(),
            speeds: Vec::new(),
            flag_counts: [0; 8],
            moving_flagged: Vec::new(),
            state_intervals: BTreeMap::new(),
        }
    }

    /// Adds one day's rows (one file), named `day`.
    #[expect(clippy::too_many_lines, reason = "one pass over a day's reports")]
    pub fn add_day(&mut self, day: &str, rows: &[RawRow]) {
        self.m.days.push(day.to_owned());
        self.m.rows += rows.len() as u64;

        // Duplicates as `project-pings` counts them: same trip instance and timestamp.
        let mut instance_keys: HashSet<(&str, &str, &str, i64)> = HashSet::new();
        // Complete rows by vehicle, as (timestamp, fetch time, row).
        let mut by_vehicle: HashMap<&str, Vec<(i64, i64, &RawRow)>> = HashMap::new();
        // Rows with a vehicle and position but no timestamp: which vehicles, and how many
        // distinct positions (so how many reports are lost, not just rows).
        let mut untimed_vehicles: HashSet<&str> = HashSet::new();
        let mut untimed_positions: HashSet<(&str, u64, u64)> = HashSet::new();
        for row in rows {
            let (Some(vehicle), Some(ts), Some(_)) =
                (row.vehicle_id.as_deref(), row.timestamp, row.lnglat)
            else {
                self.m.incomplete += 1;
                let lacking = [
                    ("vehicle_id", row.vehicle_id.is_none()),
                    ("timestamp", row.timestamp.is_none()),
                    ("position", row.lnglat.is_none()),
                    ("with_trip_id", row.trip_id.is_some()),
                ];
                for (name, hit) in lacking {
                    *self
                        .m
                        .incomplete_lacking
                        .entry(name.to_owned())
                        .or_default() += u64::from(hit);
                }
                let route = row.route_id.clone().unwrap_or_default();
                *self.m.incomplete_routes.entry(route).or_default() += 1;
                if let (Some(v), None, Some((x, y))) =
                    (row.vehicle_id.as_deref(), row.timestamp, row.lnglat)
                {
                    untimed_vehicles.insert(v);
                    untimed_positions.insert((v, x.to_bits(), y.to_bits()));
                }
                continue;
            };
            if let Some(trip) = row.trip_id.as_deref() {
                let date = row.start_date.as_deref().unwrap_or("");
                if !instance_keys.insert((trip, date, vehicle, ts)) {
                    self.duplicates += 1;
                }
            }
            by_vehicle.entry(vehicle).or_default().push((
                ts,
                row.fetch_timestamp.unwrap_or(i64::MAX),
                row,
            ));
        }

        let u = &mut self.m.untimed;
        u.vehicles += untimed_vehicles.len() as u64;
        u.only_untimed_vehicles += untimed_vehicles
            .iter()
            .filter(|v| !by_vehicle.contains_key(**v))
            .count() as u64;
        u.distinct_positions += untimed_positions.len() as u64;
        u.timed_vehicles += by_vehicle.len() as u64;

        let mut trip_ids: HashSet<&str> = HashSet::new();
        let mut in_static_ids: HashSet<&str> = HashSet::new();
        let mut bus_ids: HashSet<&str> = HashSet::new();
        let mut instances: HashSet<(String, &str)> = HashSet::new();
        let (mut with_trip, mut joined_reports) = (0u64, 0u64);
        let mut visits: HashSet<(&str, &str, &str, u32)> = HashSet::new();
        let mut flagged_visits: HashSet<(&str, &str, &str, u32)> = HashSet::new();
        let mut vehicles: Vec<&str> = by_vehicle.keys().copied().collect();
        vehicles.sort_unstable();
        for vehicle in vehicles {
            let mut list = by_vehicle.remove(vehicle).unwrap_or_default();
            // The first fetch of each timestamp is the report.
            list.sort_by_key(|&(ts, fetch, _)| (ts, fetch));
            list.dedup_by_key(|&mut (ts, _, _)| ts);
            let seen: Vec<Seen<'_>> = list
                .iter()
                .filter_map(|&(ts, fetch, row)| {
                    if fetch != i64::MAX {
                        let age = fetch - ts;
                        self.age.add(age);
                        self.aged += 1;
                        self.stale += u64::from(age > 60);
                        self.future += u64::from(age < 0);
                    }
                    Some(Seen {
                        row,
                        timestamp: ts,
                        lnglat: row.lnglat?,
                    })
                })
                .collect();
            for pair in seen.windows(2) {
                self.intervals.add(pair[1].timestamp - pair[0].timestamp);
                if pair[0].row.trip_id == pair[1].row.trip_id {
                    self.repeat_candidates += 1;
                    self.repeated += u64::from(pair[0].lnglat == pair[1].lnglat);
                }
            }
            for (i, s) in seen.iter().enumerate() {
                let row = s.row;
                self.m.reports += 1;
                let has = [
                    row.trip_id.is_some(),
                    row.start_date.is_some(),
                    row.stop_sequence.is_some(),
                    row.stop_id.is_some(),
                    row.status.is_some(),
                    row.speed.is_some(),
                    row.bearing.is_some(),
                ];
                for (c, h) in self.coverage.iter_mut().zip(has) {
                    *c += u64::from(h);
                }
                *self
                    .m
                    .status_counts
                    .entry(status_key(row.status))
                    .or_default() += 1;
                if let Some(speed) = row.speed {
                    self.speeds.push(speed);
                    let by = self
                        .m
                        .speed_by_status
                        .entry(status_key(row.status))
                        .or_default();
                    by.with_speed += 1;
                    by.slow += u64::from(speed < 0.5);
                }
                let Some(trip_id) = row.trip_id.as_deref() else {
                    continue;
                };
                with_trip += 1;
                trip_ids.insert(trip_id);
                let date = row.start_date.as_deref().unwrap_or("");
                let key = self.set.trip_key(trip_id, &service_date(date, day));
                let key = key.as_deref().unwrap_or("");
                if let Some(&(route_type, _)) = self.set.index.trips.get(key) {
                    *self.m.report_route_types.entry(route_type).or_default() += 1;
                    in_static_ids.insert(trip_id);
                    instances.insert((key.to_owned(), date));
                } else {
                    let route = row.route_id.clone().unwrap_or_default();
                    *self.m.unjoined_routes.entry(route).or_default() += 1;
                }
                let Some(trip) = self.set.feed.trips.get(key) else {
                    continue;
                };
                bus_ids.insert(trip_id);
                joined_reports += 1;
                let Some(seq) = row.stop_sequence else {
                    self.m.no_stop_sequence += 1;
                    continue;
                };
                let Some(k) = trip.stop_index(seq) else {
                    self.m.unknown_stop_sequence += 1;
                    continue;
                };
                let stopped = row.status == Some(STOPPED_AT);
                visits.insert((trip_id, date, vehicle, seq));
                if stopped {
                    flagged_visits.insert((trip_id, date, vehicle, seq));
                }
                let position = |j: usize| self.set.feed.stops.get(&trip.stops[j].stop_id).copied();
                let named = position(k).map(|p| distance_m(s.lnglat, p));
                let previous = k
                    .checked_sub(1)
                    .and_then(position)
                    .map(|p| distance_m(s.lnglat, p));
                let acc = self.distances.entry(status_key(row.status)).or_default();
                acc.reports += 1;
                if let (Some(n), Some(p)) = (named, previous) {
                    acc.named.push(n);
                    acc.previous.push(p);
                }
                if let Some(stop_id) = row.stop_id.as_deref() {
                    acc.stop_ids += 1;
                    let is = |j: usize| self.set.raw_id(&trip.stops[j].stop_id) == stop_id;
                    acc.stop_id_named += u64::from(is(k));
                    acc.stop_id_previous += u64::from(k.checked_sub(1).is_some_and(is));
                }

                // Standing or moving, by the reports either side on the same trip.
                let near_stop = named.into_iter().chain(previous).any(|d| d <= AT_STOP_M);
                if let Some(n) = seen.get(i + 1)
                    && n.row.trip_id == row.trip_id
                {
                    let dt = n.timestamp - s.timestamp;
                    let place = if near_stop {
                        "near_stop"
                    } else {
                        "away_from_stop"
                    };
                    let flag = if stopped {
                        "stopped_at"
                    } else {
                        "not_stopped_at"
                    };
                    for key in [place, flag] {
                        self.state_intervals
                            .entry(key.to_owned())
                            .or_insert_with(|| Histogram::new(0, 600))
                            .add(dt);
                    }
                }
                let neighbour = |j: Option<usize>| {
                    let n = seen.get(j?)?;
                    let dt = (n.timestamp - s.timestamp).abs();
                    (n.row.trip_id == row.trip_id && dt > 0 && dt <= NEIGHBOUR_GAP_S)
                        .then(|| (distance_m(n.lnglat, s.lnglat), dt))
                };
                if let (Some((d0, t0)), Some((d1, t1))) =
                    (neighbour(i.checked_sub(1)), neighbour(Some(i + 1)))
                {
                    #[expect(clippy::cast_precision_loss, reason = "seconds")]
                    let (v0, v1) = (d0 / t0 as f64, d1 / t1 as f64);
                    if near_stop && d0 <= STATIONARY_M && d1 <= STATIONARY_M {
                        self.flag_counts[0] += 1;
                        self.flag_counts[1] += u64::from(stopped);
                    }
                    if v0 > MOVING_MPS && v1 > MOVING_MPS {
                        self.flag_counts[2] += 1;
                        self.flag_counts[3] += u64::from(stopped);
                        if stopped && let Some(d) = named {
                            self.moving_flagged.push(d);
                        }
                    }
                }
                if near_stop && row.speed.is_some_and(|v| v < 0.5) {
                    self.flag_counts[4] += 1;
                    self.flag_counts[5] += u64::from(stopped);
                }
            }
        }
        self.flag_counts[6] += visits.len() as u64;
        self.flag_counts[7] += flagged_visits.len() as u64;

        let in_static = in_static_ids.len() as u64;
        let bus = bus_ids.len() as u64;
        let index = &self.set.index;
        let dated: Vec<&(String, &str)> = instances.iter().filter(|(_, d)| !d.is_empty()).collect();
        let running = dated
            .iter()
            .filter(|(t, d)| {
                index
                    .trips
                    .get(t.as_str())
                    .is_some_and(|(_, service)| index.service_runs(service, d))
            })
            .count() as u64;
        self.m.joins.push(DayJoin {
            day: day.to_owned(),
            trip_ids: trip_ids.len() as u64,
            in_static: ratio(in_static, trip_ids.len() as u64),
            bus_with_shape: ratio(bus, trip_ids.len() as u64),
            reports_bus_with_shape: ratio(joined_reports, with_trip),
            service_runs: (!dated.is_empty()).then(|| ratio(running, dated.len() as u64)),
        });
    }

    /// The measurements, and the conventions inferred from them.
    pub fn finish(mut self) -> FeedProfile {
        let m = &mut self.m;
        m.duplicate_share = ratio(self.duplicates, m.rows - m.incomplete);
        let reports = m.reports;
        let [
            trip_id,
            start_date,
            stop_sequence,
            stop_id,
            status,
            speed,
            bearing,
        ] = self.coverage.map(|c| ratio(c, reports));
        m.coverage = Coverage {
            trip_id,
            start_date,
            stop_sequence,
            stop_id,
            status,
            speed,
            bearing,
        };
        let hist = &self.intervals;
        m.intervals = hist.intervals();
        for (key, h) in &self.state_intervals {
            m.intervals_by_state.insert(key.clone(), h.intervals());
        }
        m.age_s = self.age.quantiles();
        m.stale_share = ratio(self.stale, self.aged);
        m.future_share = ratio(self.future, self.aged);
        m.repeated_fix_share = ratio(self.repeated, self.repeat_candidates);
        for (key, mut acc) in self.distances {
            m.stop_distances.insert(
                key,
                StopDistances {
                    reports: acc.reports,
                    to_named_m: Quantiles::of(&mut acc.named),
                    to_previous_m: Quantiles::of(&mut acc.previous),
                    stop_id_is_named: (acc.stop_ids > 0)
                        .then(|| ratio(acc.stop_id_named, acc.stop_ids)),
                    stop_id_is_previous: (acc.stop_ids > 0)
                        .then(|| ratio(acc.stop_id_previous, acc.stop_ids)),
                },
            );
        }
        let counts = self.flag_counts;
        m.flags = FlagCheck {
            stationary_at_stop: counts[0],
            stationary_flagged: ratio(counts[1], counts[0]),
            moving: counts[2],
            moving_flagged: ratio(counts[3], counts[2]),
            moving_flagged_to_named_m: Quantiles::of(&mut self.moving_flagged),
            slow_at_stop: counts[4],
            slow_flagged: (counts[4] > 0).then(|| ratio(counts[5], counts[4])),
            stop_visits: counts[6],
            stop_visits_flagged: ratio(counts[7], counts[6]),
        };
        m.speed_mps = Quantiles::of(&mut self.speeds);
        m.static_feed = static_facts(&self.set.feed, &self.set.index);
        let measurements = self.m;
        let mut notes = Vec::new();
        let stopped = measurements.stop_distances.get("stopped_at");
        let stopped_at_stop = match infer_stopped_at_stop(stopped) {
            Inference::Found(c, why) => {
                notes.push(why);
                c
            }
            Inference::Unknown(why) => {
                notes.push(format!(
                    "{why}; assuming the spec's convention (the named stop)"
                ));
                StoppedAtStop::Named
            }
        };
        let (dwell, why) = infer_dwell(&measurements);
        notes.push(why);
        notes.extend(warnings(&measurements));
        FeedProfile {
            version: PROFILE_VERSION,
            conventions: Conventions {
                stopped_at_stop,
                dwell,
            },
            notes,
            measurements,
        }
    }
}

/// What the static feed says about distances and dates.
fn static_facts(feed: &Feed, index: &TripIndex) -> StaticFacts {
    let (mut stop_times, mut with_dist, mut positioned) = (0u64, 0u64, 0u64);
    for trip in feed.trips.values() {
        for stop in &trip.stops {
            stop_times += 1;
            with_dist += u64::from(stop.dist_traveled.is_some());
            positioned += u64::from(feed.stops.contains_key(&stop.stop_id));
        }
    }
    let mut per_meter: Vec<f64> = feed
        .shapes
        .iter()
        .filter_map(|s| {
            let last = *s.dist_traveled.as_ref()?.last()?;
            let length: f64 = s.points.windows(2).map(|w| distance_m(w[0], w[1])).sum();
            (length > 100.0 && last > 0.0).then_some(last / length)
        })
        .collect();
    let dist_per_meter = Quantiles::of(&mut per_meter);
    StaticFacts {
        route_types: index.route_types.clone(),
        bus_trips: feed.trips.len() as u64,
        bus_shapes: feed.shapes.len() as u64,
        stop_times_with_dist: ratio(with_dist, stop_times),
        shapes_with_dist: ratio(
            feed.shapes
                .iter()
                .filter(|s| s.dist_traveled.is_some())
                .count() as u64,
            feed.shapes.len() as u64,
        ),
        dist_unit: dist_per_meter
            .and_then(|q| infer_dist_unit(q.p50))
            .map(str::to_owned),
        dist_per_meter,
        stops_with_position: ratio(positioned, stop_times),
        first_date: index.first_date.clone(),
        last_date: index.last_date.clone(),
    }
}

/// An inferred convention with the reason, or why none could be inferred.
#[derive(Clone, Debug, PartialEq)]
pub enum Inference<T> {
    Found(T, String),
    Unknown(String),
}

/// Which stop `STOPPED_AT` reports are at: the candidate whose median distance is at least
/// [`CONVENTION_CONTRAST`] times smaller than the other's, from at least
/// [`MIN_STOPPED_REPORTS`] reports.
pub fn infer_stopped_at_stop(stopped: Option<&StopDistances>) -> Inference<StoppedAtStop> {
    let Some(d) = stopped else {
        return Inference::Unknown("no STOPPED_AT reports".to_owned());
    };
    let (Some(named), Some(previous)) = (d.to_named_m, d.to_previous_m) else {
        return Inference::Unknown("no STOPPED_AT reports placed against two stops".to_owned());
    };
    if usize::try_from(named.n).unwrap_or(usize::MAX) < MIN_STOPPED_REPORTS {
        return Inference::Unknown(format!(
            "only {} STOPPED_AT reports placed against two stops",
            named.n
        ));
    }
    let (a, b) = (named.p50, previous.p50);
    let detail = format!(
        "STOPPED_AT reports are a median {a:.0} m from the named stop and {b:.0} m from the one \
         before ({} reports)",
        named.n
    );
    if a * CONVENTION_CONTRAST <= b {
        Inference::Found(StoppedAtStop::Named, format!("{detail}: at the named stop"))
    } else if b * CONVENTION_CONTRAST <= a {
        Inference::Found(
            StoppedAtStop::Previous,
            format!("{detail}: at the stop before the named one"),
        )
    } else {
        Inference::Unknown(format!("{detail}: neither is clearly the stop"))
    }
}

/// The unit a `shape_dist_traveled` per meter implies, within 10%.
pub fn infer_dist_unit(per_meter: f64) -> Option<&'static str> {
    const UNITS: [(&str, f64); 4] = [
        ("meters", 1.0),
        ("feet", 1.0 / 0.3048),
        ("kilometers", 0.001),
        ("miles", 1.0 / 1609.344),
    ];
    UNITS
        .iter()
        .find(|(_, f)| (per_meter / f - 1.0).abs() <= 0.1)
        .map(|(name, _)| *name)
}

/// Whether `STOPPED_AT` can stand for dwell: it must be sent, flag at least
/// [`MIN_FLAG_RECALL`] of the reports standing still at a stop, and flag at most
/// [`MAX_FLAG_FALSE`] of the clearly moving ones. Otherwise the stop-zone rule.
pub fn infer_dwell(m: &Measurements) -> (Dwell, String) {
    let f = &m.flags;
    let stopped = m.status_counts.get("stopped_at").copied().unwrap_or(0);
    let zone = Dwell::StopZone(StopZone::default());
    if stopped == 0 {
        return (
            zone,
            "the feed never sends STOPPED_AT: dwell from the stop-zone rule".to_owned(),
        );
    }
    if f.stationary_at_stop == 0 {
        return (
            zone,
            "no reports standing at a stop to check STOPPED_AT against: dwell from the \
             stop-zone rule"
                .to_owned(),
        );
    }
    let detail = format!(
        "STOPPED_AT flags {:.0}% of {} reports standing at a stop and {:.1}% of {} moving ones",
        100.0 * f.stationary_flagged,
        f.stationary_at_stop,
        100.0 * f.moving_flagged,
        f.moving
    );
    if f.stationary_flagged >= MIN_FLAG_RECALL && f.moving_flagged <= MAX_FLAG_FALSE {
        (Dwell::StatusFlag, format!("{detail}: dwell from the flag"))
    } else {
        (
            zone,
            format!("{detail}: too unreliable for dwell; dwell from the stop-zone rule"),
        )
    }
}

/// Things that look wrong, for a person to check.
fn warnings(m: &Measurements) -> Vec<String> {
    let mut out = Vec::new();
    for j in &m.joins {
        if j.bus_with_shape < 0.9 {
            out.push(format!(
                "{}: only {:.0}% of trip IDs are bus trips with a shape in the static feed \
                 (static calendars run {} to {})",
                j.day,
                100.0 * j.bus_with_shape,
                m.static_feed.first_date.as_deref().unwrap_or("?"),
                m.static_feed.last_date.as_deref().unwrap_or("?"),
            ));
        }
    }
    if m.static_feed.stop_times_with_dist < 0.99 {
        out.push(format!(
            "{:.0}% of bus stop times have shape_dist_traveled; the rest are placed by \
             projection",
            100.0 * m.static_feed.stop_times_with_dist
        ));
    }
    if m.stale_share > 0.05 {
        out.push(format!(
            "{:.0}% of reports are over 60 s old when first fetched",
            100.0 * m.stale_share
        ));
    }
    if m.intervals.share_le_10s > 0.5 {
        out.push(
            "most reports come within 10 s of the last: check the feed doesn't restamp \
             unchanged positions"
                .to_owned(),
        );
    }
    out
}

/// The `n` largest counts, largest first, as `key: count` pairs.
fn top(counts: &BTreeMap<String, u64>, n: usize) -> String {
    let mut list: Vec<(&String, &u64)> = counts.iter().collect();
    list.sort_by_key(|&(k, c)| (core::cmp::Reverse(*c), k.clone()));
    list.iter()
        .take(n)
        .map(|(k, c)| format!("{k:?}: {c}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// A plain-text summary of a profile, for reading.
#[expect(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "one line per measurement, in short local names"
)]
pub fn summary(p: &FeedProfile) -> String {
    let m = &p.measurements;
    let mut s = String::new();
    let pct = |x: f64| format!("{:.1}%", 100.0 * x);
    let q = |q: &Option<Quantiles>| {
        q.map_or_else(
            || "n/a".to_owned(),
            |q| {
                format!(
                    "p10 {:.1} / p25 {:.1} / p50 {:.1} / p75 {:.1} / p90 {:.1} (n {})",
                    q.p10, q.p25, q.p50, q.p75, q.p90, q.n
                )
            },
        )
    };
    let _ = writeln!(
        s,
        "Feed profile over {} day(s): {}",
        m.days.len(),
        m.days.join(", ")
    );
    let _ = writeln!(s, "\nConventions");
    let _ = writeln!(s, "  stopped_at_stop: {:?}", p.conventions.stopped_at_stop);
    let _ = writeln!(s, "  dwell: {:?}", p.conventions.dwell);
    for n in &p.notes {
        let _ = writeln!(s, "  - {n}");
    }
    let _ = writeln!(s, "\nRows and reports");
    let _ = writeln!(
        s,
        "  {} rows, {} incomplete, {} duplicate (same trip instance and timestamp)",
        m.rows,
        m.incomplete,
        pct(m.duplicate_share)
    );
    let _ = writeln!(s, "  incomplete rows lacking: {:?}", m.incomplete_lacking);
    let _ = writeln!(
        s,
        "  incomplete rows by route: {}",
        top(&m.incomplete_routes, 15)
    );
    let _ = writeln!(s, "  {} distinct (vehicle, timestamp) reports", m.reports);
    let c = &m.coverage;
    let _ = writeln!(
        s,
        "  coverage: trip_id {}, start_date {}, stop_sequence {}, stop_id {}, status {}, \
         speed {}, bearing {}",
        pct(c.trip_id),
        pct(c.start_date),
        pct(c.stop_sequence),
        pct(c.stop_id),
        pct(c.status),
        pct(c.speed),
        pct(c.bearing)
    );
    let i = &m.intervals;
    let _ = writeln!(s, "  interval s: {}, mode {:?}", q(&i.quantiles), i.mode_s);
    let _ = writeln!(
        s,
        "  interval shares: <=10 s {}, 11-20 {}, 21-40 {}, 41-120 {}, >120 {}",
        pct(i.share_le_10s),
        pct(i.share_11_20s),
        pct(i.share_21_40s),
        pct(i.share_41_120s),
        pct(i.share_gt_120s)
    );
    for (k, iv) in &m.intervals_by_state {
        let _ = writeln!(
            s,
            "  interval s after a report {k}: {}, mode {:?}, >40 s {}",
            q(&iv.quantiles),
            iv.mode_s,
            pct(iv.share_41_120s + iv.share_gt_120s)
        );
    }
    let _ = writeln!(
        s,
        "  age at first fetch s: {}; over 60 s {}, future {}",
        q(&m.age_s),
        pct(m.stale_share),
        pct(m.future_share)
    );
    let _ = writeln!(s, "  repeated fix: {}", pct(m.repeated_fix_share));
    let _ = writeln!(s, "  speed m/s: {}", q(&m.speed_mps));
    for (k, c) in &m.speed_by_status {
        let _ = writeln!(
            s,
            "  speed given on {} of {k} reports; under 0.5 m/s: {}",
            pct(ratio(
                c.with_speed,
                m.status_counts.get(k).copied().unwrap_or(0)
            )),
            pct(ratio(c.slow, c.with_speed))
        );
    }
    let u = &m.untimed;
    let _ = writeln!(
        s,
        "  untimed rows: {} vehicle-days ({} with no timed row), {} distinct positions; {} \
         vehicle-days with timed rows",
        u.vehicles, u.only_untimed_vehicles, u.distinct_positions, u.timed_vehicles
    );
    let _ = writeln!(s, "\nStatus and stops");
    for (k, n) in &m.status_counts {
        let _ = writeln!(s, "  {k}: {n} ({})", pct(ratio(*n, m.reports)));
    }
    for (k, d) in &m.stop_distances {
        let _ = writeln!(s, "  {k} ({} on bus trips):", d.reports);
        let _ = writeln!(s, "    to named stop m:    {}", q(&d.to_named_m));
        let _ = writeln!(s, "    to previous stop m: {}", q(&d.to_previous_m));
        if let (Some(a), Some(b)) = (d.stop_id_is_named, d.stop_id_is_previous) {
            let _ = writeln!(s, "    stop_id is named {}, previous {}", pct(a), pct(b));
        }
    }
    let _ = writeln!(
        s,
        "  stop sequence unknown to the trip {}, missing {}",
        m.unknown_stop_sequence, m.no_stop_sequence
    );
    let f = &m.flags;
    let _ = writeln!(
        s,
        "  flagged: {} of {} standing at a stop, {} of {} moving, {} of {} stop visits",
        pct(f.stationary_flagged),
        f.stationary_at_stop,
        pct(f.moving_flagged),
        f.moving,
        pct(f.stop_visits_flagged),
        f.stop_visits
    );
    let _ = writeln!(
        s,
        "  flagged moving reports to the named stop m: {}",
        q(&f.moving_flagged_to_named_m)
    );
    if let Some(x) = f.slow_flagged {
        let _ = writeln!(
            s,
            "  flagged: {} of {} slow (speed) at a stop",
            pct(x),
            f.slow_at_stop
        );
    }
    let _ = writeln!(s, "\nJoin to the static feed");
    for j in &m.joins {
        let _ = writeln!(
            s,
            "  {}: {} trip IDs, in static {}, bus with shape {}, reports {}, service runs {}",
            j.day,
            j.trip_ids,
            pct(j.in_static),
            pct(j.bus_with_shape),
            pct(j.reports_bus_with_shape),
            j.service_runs.map_or_else(|| "n/a".to_owned(), pct)
        );
    }
    let _ = writeln!(s, "  reports by route_type: {:?}", m.report_route_types);
    let total: u64 = m.unjoined_routes.values().sum();
    let _ = writeln!(
        s,
        "  {total} reports on trips the static feed lacks; by route: {}",
        top(&m.unjoined_routes, 15)
    );
    let st = &m.static_feed;
    let _ = writeln!(s, "\nStatic feed");
    let _ = writeln!(s, "  routes by route_type: {:?}", st.route_types);
    let _ = writeln!(
        s,
        "  {} bus trips with a shape, {} bus shapes; calendars {} to {}",
        st.bus_trips,
        st.bus_shapes,
        st.first_date.as_deref().unwrap_or("?"),
        st.last_date.as_deref().unwrap_or("?")
    );
    let _ = writeln!(
        s,
        "  shape_dist_traveled on {} of stop times, {} of shapes; per meter {}: {}",
        pct(st.stop_times_with_dist),
        pct(st.shapes_with_dist),
        q(&st.dist_per_meter),
        st.dist_unit.as_deref().unwrap_or("unknown unit")
    );
    let _ = writeln!(
        s,
        "  stop times with a stop position {}",
        pct(st.stops_with_position)
    );
    s
}

#[cfg(test)]
mod tests;
