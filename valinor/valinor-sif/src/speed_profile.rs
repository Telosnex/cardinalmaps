//! Regional speed profiles: a Valinor extension to auto costing (not in mainline)
//! that derives an edge's speed at a time from a small table loaded at start-up,
//! where the edge's tile has no speed of its own for that time,
//! and that can carry a region's own table of intersection control delays.
//!
//! A traffic model with no per-edge data ("priors only") says that every edge's running time
//! is its default time (from OSM) times a factor that depends only on its road class and the
//! time of week, fitted per region. Baking that into tiles writes 2016 five-minute speeds on
//! every edge of the region: the tiles grow, must be rebuilt for every refit, end in a hard
//! cliff at the region's edge, and expand a few hundred numbers into millions of profiles.
//! A [`SpeedProfile`] keeps the few hundred numbers and evaluates them as the search goes.
//!
//! # What an edge gets
//!
//! An edge's speeds by source are mainline's (see `valhalla_graphtile`'s `select_speed`):
//! a predicted speed profile, a constrained flow speed (daytime, and requests without a time),
//! a free flow speed (night), and the default speed. A profile fills in only the sources the
//! edge lacks in its tile, and mainline's selection rules then run unchanged
//! ([`select_speed_from`]):
//!
//! - an edge without a predicted profile of its own gets the region's, its default speed times
//!   its row's speed ratio at the time ([`FlowSource::Predicted`]);
//! - an edge without a constrained flow speed gets its default speed times the row's
//!   untimed ratio ([`FlowSource::ConstrainedFlow`]), and likewise for free flow.
//!
//! An edge's row ([`Row`]) is its road class if it is an ordinary road (`use` road or service
//! road), and, from version 2, [`Row::MotorwayRamp`] if it is a motorway ramp (road class
//! motorway, `use` ramp). Version 1 has no ramp row: ramps keep mainline's speeds.
//!
//! So per-edge speeds in a tile always win, and sparse per-edge overrides need no new format:
//! write predicted speeds on just those edges. An edge outside every region (and its taper),
//! of a row the region leaves at its default, with a default speed of 0, or of no row
//! (ferries, turn channels, and ramps of other classes, for some) keeps mainline's speeds
//! exactly.
//!
//! Profile speeds report the flow source they stand in for, as speeds from a tile would,
//! so the rest of costing (turn costs without measured speeds, turn channels) treats them as
//! it treats speeds baked into tiles.
//!
//! # Time of week
//!
//! Hours are the local time costing is given (`seconds_of_week`), which Thor takes from the
//! time zone of the route's location in the tiles, as it does for predicted speeds in tiles:
//! the file names no time zone. Each row has a time factor for every hour of a weekday,
//! a Saturday, and a Sunday. Between hours, the two versions differ:
//!
//! - Version 1 interpolates the speed ratio (the reciprocal of the time factor) linearly
//!   between hour centres (hour `h` at `h:30`), across midnight and the week's wrap, so speeds
//!   don't step on the hour. That is how `valinor-traffic`'s baked predicted speeds
//!   interpolated before `--time-preserving-profiles`.
//! - Version 2 is time-preserving: the time factor (a pace) is linear between knots at hour
//!   centres, with the knots chosen so that every hour's mean time factor is the hour's own
//!   ([`time_preserving_knots`]). Speed linear between hours is not: time is convex in speed,
//!   so a slow hour between faster ones averages faster than itself, by about 1% of routed
//!   time on a weekday. This is `valinor-traffic`'s `time_preserving_bucket_speeds`
//!   construction, except at the week's wrap, which it treats as any other hour boundary
//!   (a tile's cosine transform can't wrap, so the writer holds the first and last half hour
//!   flat instead).
//!
//! Both are evaluated at the exact second rather than per five-minute bucket.
//!
//! # Regions and the taper
//!
//! A region's area is a polygon (one ring of longitudes and latitudes, as a `GeoJSON`
//! `Polygon`). An edge is placed by its start node, which is always in the edge's own tile,
//! so placing it reads no other tile. Inside the area, an edge gets the region's ratios in
//! full; outside, they relax to 1 (the default speed) with the distance to the area:
//! `ratio = 1 + w · (r − 1)`, with `w = 1 − smoothstep(d / taper)`, so the speed is continuous,
//! and so is its slope, at both ends of the band. A taper of 0 is a hard edge.
//! Where regions overlap, the one that weighs the edge most wins (the first of equals),
//! among the regions that profile the edge's row.
//!
//! # Control delays
//!
//! From version 2 a region may carry its own table of intersection control delays
//! (`control_delays`: the delays `valinor_control_delays` charges, see
//! [`crate::control_delay`]). A controlled transition is placed by its node, and takes, from
//! the region that weighs the node most among those with a table, the delay
//! `default + w · (region − default)`: the region's delay inside it, the compiled-in table's
//! ([`CONTROL_DELAYS`](crate::control_delay::CONTROL_DELAYS)) outside every band, and a blend
//! by the same weight as speeds across the taper, so a delay is continuous at the region's edge.
//! Where no region with a table applies, and with no profile, costing charges the compiled-in
//! table exactly as before. Both modes take their delays from the blended table, and
//! per-approach control scales (`--control-scales`) multiply whatever delay applies.
//!
//! # File format
//!
//! JSON. Version 2:
//!
//! ```json
//! {
//!   "format": "valinor_speed_profile",
//!   "version": 2,
//!   "description": "anything, for people",
//!   "source": {"anything": "for people: what the profile was fitted on"},
//!   "regions": [{
//!     "name": "kcm",
//!     "area": {"type": "Polygon", "coordinates": [[[-122.5, 47.2], [-121.8, 47.2], …, [-122.5, 47.2]]]},
//!     "taper_m": 15000,
//!     "classes": {
//!       "primary": {
//!         "kind": "hourly",
//!         "weekday": [1.21, …24 time factors, local hours 0 to 23…],
//!         "saturday": […24…],
//!         "sunday": […24…],
//!         "untimed": 1.30,
//!         "free_flow": 1.19
//!       },
//!       "motorway_ramp": {"kind": "hourly", …},
//!       …
//!     },
//!     "keep_default": ["service_other"],
//!     "control_delays": {
//!       "night": {"signal_major_xminor_straight": 6.9, …13 delays in seconds…},
//!       "am_peak": {…}, "midday": {…}, "pm_peak": {…}, "evening": {…}, "untimed": {…}
//!     }
//!   }]
//! }
//! ```
//!
//! - A time factor is running time over default time (above 1 is slower than the default),
//!   from 0.2 to 10. Every hour must be there: a fit with gaps is filled before it is written.
//! - `untimed` stands in for an edge's constrained flow speed: requests without a time,
//!   and daytime ones whose flow mask leaves out predicted speeds.
//!   `free_flow` stands in for its free flow speed (night, likewise).
//! - Rows use Valhalla's JSON names for road classes (`motorway`, `trunk`, `primary`,
//!   `secondary`, `tertiary`, `unclassified`, `residential`, `service_other`), and
//!   `motorway_ramp`. Every row is either profiled or listed in `keep_default`, which keeps
//!   mainline's speeds, so a file can't leave one out by mistake.
//! - A row's values are a tagged object: `kind` says how they are expressed. The only kind so
//!   far is `hourly` (the time factors above).
//! - `area` is a tagged object too (its `GeoJSON` `type`): so far only a `Polygon` with one
//!   ring (no holes), closed, of up to [`MAX_RING_VERTICES`] vertices, not across the
//!   antimeridian. `taper_m` is the band outside it, up to [`MAX_TAPER_M`].
//! - `control_delays` (optional) has every slot of [`CONTROL_DELAY_SLOTS`], each with every
//!   group of [`CONTROL_DELAY_GROUPS`] (the names `valinor-traffic`'s control-delay fit writes),
//!   in seconds from 0 to [`MAX_CONTROL_DELAY_S`].
//! - Unknown keys and unknown tags are errors, so a misspelt key can't silently keep a default
//!   and a file written for a later extension can't be half read.
//!
//! Version 1 is the same without `kind` (a row's values are the hourly object itself), without
//! `motorway_ramp` (ramps keep mainline's speeds), and without `control_delays`; it
//! interpolates speed between hours (see "Time of week"). Version 1 files are read with
//! version 1's semantics.
//!
//! ## Intended extensions
//!
//! The format is meant to be the one sidecar for traffic priors, including finer-grained ones
//! (per tile or district, see `docs/traffic-priors-from-traces.md`), without another breaking
//! version. Two extensions have their place in version 2 and are not implemented yet:
//!
//! - an `area` whose `type` is a grid cell (a 0.25° tile, or a 4×4 sub-cell of one) rather
//!   than a polygon, with interpolation between neighbouring cells standing in for the taper
//!   (such an area would take no `taper_m`);
//! - row values of another `kind`: a weekly curve shared by the region, with a level and
//!   depths per row, beside today's `hourly` ratios.
//!
//! Today both are refused as unknown tags.
//!
//! # Performance
//!
//! Loading builds a 168-hour table per row and the list of tiles each region's band touches.
//! Per edge, a costing reads: the row's table (an array index), the edge's tile in a short
//! sorted list (a rejection for every tile away from the regions), then the edge's start
//! node (a binary search of the tile's nodes) and its distance to the polygon (linear in the
//! ring's vertices). Nothing allocates, and no tile is read. Control delays are looked up the
//! same way, only at controlled nodes, and only when some region carries a table.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use enumset::EnumSet;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use thiserror::Error;
use valhalla_graphtile::graph_tile::predicted_speeds::{
    EdgeSpeeds, FlowSource, SECONDS_PER_WEEK, SelectedSpeed, select_speed_from,
};
use valhalla_graphtile::graph_tile::{DirectedEdge, GraphTile};
use valhalla_graphtile::tile_hierarchy::STANDARD_LEVELS;
use valhalla_graphtile::{GraphId, RoadClass, RoadUse};

use crate::control_delay::{ControlDelays, DelaySlot, SlotDelays};

/// The `format` every speed profile file names.
pub const FORMAT: &str = "valinor_speed_profile";
/// The version this build writes: the latest.
pub const VERSION: u32 = 2;
/// The versions this build reads.
pub const SUPPORTED_VERSIONS: [u32; 2] = [1, 2];

/// Hours in a week.
const HOURS_PER_WEEK: usize = 7 * 24;
/// Road classes, as in tiles.
const CLASS_COUNT: usize = 8;
/// Rows: the road classes, then motorway ramps.
const ROW_COUNT: usize = CLASS_COUNT + 1;
/// The mean radius of the earth, in meters (as `midgard` uses).
const EARTH_RADIUS_M: f64 = 6_371_008.8;
/// Meters per degree of latitude.
const METERS_PER_DEGREE: f64 = EARTH_RADIUS_M * core::f64::consts::PI / 180.0;
/// The widest taper a file may ask for, in meters.
pub const MAX_TAPER_M: f64 = 200_000.0;
/// The smallest and largest time factor a file may hold:
/// anything outside is a broken fit, not a traffic state.
pub const TIME_FACTOR_RANGE: (f64, f64) = (0.2, 10.0);
/// The most vertices an area's ring may have: distances are linear in them.
pub const MAX_RING_VERTICES: usize = 4096;
/// The longest control delay a file may hold, in seconds: anything longer is a broken fit.
pub const MAX_CONTROL_DELAY_S: f64 = 300.0;

/// The road classes in tile order, with the names the file uses
/// (Valhalla's JSON names, as `trace_attributes` writes them).
const CLASS_NAMES: [(RoadClass, &str); CLASS_COUNT] = [
    (RoadClass::Motorway, "motorway"),
    (RoadClass::Trunk, "trunk"),
    (RoadClass::Primary, "primary"),
    (RoadClass::Secondary, "secondary"),
    (RoadClass::Tertiary, "tertiary"),
    (RoadClass::Unclassified, "unclassified"),
    (RoadClass::Residential, "residential"),
    (RoadClass::ServiceOther, "service_other"),
];

/// The file's name for the motorway ramp row.
const MOTORWAY_RAMP_NAME: &str = "motorway_ramp";

/// The control-delay slots a region's table has, in [`DelaySlot`] order.
pub const CONTROL_DELAY_SLOTS: [&str; DelaySlot::COUNT] = [
    "night", "am_peak", "midday", "pm_peak", "evening", "untimed",
];

/// The control-delay groups each slot has: signals by approach and movement, then stop signs.
pub const CONTROL_DELAY_GROUPS: [&str; 13] = [
    "signal_major_xminor_straight",
    "signal_major_xminor_right",
    "signal_major_xminor_left",
    "signal_major_xmajor_straight",
    "signal_major_xmajor_right",
    "signal_major_xmajor_left",
    "signal_minor_straight",
    "signal_minor_right",
    "signal_minor_left",
    "stop_sign_major_straight",
    "stop_sign_major_turn",
    "stop_sign_minor_straight",
    "stop_sign_minor_turn",
];

/// The file's name for a road class.
#[must_use]
pub const fn class_name(class: RoadClass) -> &'static str {
    CLASS_NAMES[class.discriminant() as usize].1
}

/// A road class by the file's name for it.
#[must_use]
pub fn class_by_name(name: &str) -> Option<RoadClass> {
    CLASS_NAMES
        .iter()
        .find(|(_, n)| *n == name)
        .map(|(class, _)| *class)
}

/// What a profile keeps a table for: a road class (for ordinary roads), or motorway ramps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    /// Ordinary roads (`use` road or service road) of a road class.
    Class(RoadClass),
    /// Motorway ramps: road class motorway, `use` ramp (version 2 on).
    MotorwayRamp,
}

impl From<RoadClass> for Row {
    #[inline]
    fn from(class: RoadClass) -> Self {
        Self::Class(class)
    }
}

impl Row {
    /// Every row, in table order.
    pub const ALL: [Self; ROW_COUNT] = [
        Self::Class(RoadClass::Motorway),
        Self::Class(RoadClass::Trunk),
        Self::Class(RoadClass::Primary),
        Self::Class(RoadClass::Secondary),
        Self::Class(RoadClass::Tertiary),
        Self::Class(RoadClass::Unclassified),
        Self::Class(RoadClass::Residential),
        Self::Class(RoadClass::ServiceOther),
        Self::MotorwayRamp,
    ];

    /// The row's index in a region's tables.
    #[inline]
    const fn index(self) -> usize {
        match self {
            Self::Class(class) => class.discriminant() as usize,
            Self::MotorwayRamp => CLASS_COUNT,
        }
    }

    /// The file's name for the row.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Class(class) => class_name(class),
            Self::MotorwayRamp => MOTORWAY_RAMP_NAME,
        }
    }

    /// A row by the file's name for it.
    #[must_use]
    pub fn by_name(name: &str) -> Option<Self> {
        if name == MOTORWAY_RAMP_NAME {
            Some(Self::MotorwayRamp)
        } else {
            class_by_name(name).map(Self::Class)
        }
    }

    /// The row an edge takes speeds from, if any: its class for an ordinary road, motorway
    /// ramps for a motorway ramp, and none for anything else (whatever the file's version).
    #[inline]
    #[must_use]
    pub fn of_edge(edge: &DirectedEdge) -> Option<Self> {
        let class = edge.classification();
        if edge.is_road() {
            Some(Self::Class(class))
        } else if class == RoadClass::Motorway && matches!(edge.road_use(), Ok(RoadUse::Ramp)) {
            Some(Self::MotorwayRamp)
        } else {
            None
        }
    }
}

/// A failure to read a speed profile.
#[derive(Debug, Error)]
pub enum SpeedProfileError {
    /// The file couldn't be read.
    #[error("read {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    /// The JSON doesn't parse, or doesn't have the format's shape.
    #[error("parse the speed profile: {0}")]
    Json(#[from] serde_json::Error),
    /// The file names another format.
    #[error("read the speed profile: its format is {0:?}, not {FORMAT:?}")]
    Format(String),
    /// The file is of a version this build doesn't read.
    #[error("read the speed profile: version {0} isn't supported (only 1 and 2)")]
    Version(u32),
    /// The file has no regions.
    #[error("read the speed profile: it has no regions")]
    NoRegions,
    /// A region is invalid.
    #[error("read the speed profile's region {region:?}: {problem}")]
    Region {
        region: String,
        problem: RegionProblem,
    },
}

/// What is wrong with a region.
#[derive(Clone, Debug, Error, PartialEq)]
pub enum RegionProblem {
    /// The area isn't a usable polygon.
    #[error("its area {0}")]
    Area(&'static str),
    /// The taper isn't a distance from 0 to [`MAX_TAPER_M`].
    #[error("its taper of {0} m isn't from 0 to {MAX_TAPER_M} m")]
    Taper(f64),
    /// A row name isn't one of the file version's rows.
    #[error("it names an unknown road class or row {0:?}")]
    UnknownClass(String),
    /// A row has a table and is also kept at its default.
    #[error("it both profiles and keeps the default for {0:?}")]
    ClassTwice(Row),
    /// A row is neither profiled nor kept at its default.
    #[error("it says nothing of {0:?} (profile it, or list it in keep_default)")]
    ClassMissing(Row),
    /// A time factor is not a number in [`TIME_FACTOR_RANGE`].
    #[error("its {row:?} {what} time factor {value} isn't from 0.2 to 10")]
    Factor {
        row: Row,
        what: &'static str,
        value: f64,
    },
    /// A control delay is not a number from 0 to [`MAX_CONTROL_DELAY_S`].
    #[error(
        "its {slot} {group} control delay of {value} s isn't from 0 to {MAX_CONTROL_DELAY_S} s"
    )]
    ControlDelay {
        slot: &'static str,
        group: &'static str,
        value: f64,
    },
    /// A version 1 region has something only version 2 has.
    #[error("it has {0}, which version 1 files can't have")]
    NotInVersion1(&'static str),
}

/// What every file starts with, read before the rest, which depends on the version.
#[derive(Deserialize)]
struct RawHeader {
    format: String,
    version: u32,
}

/// The file, as written (see "File format" in the module documentation), with a row's values
/// as `C` (which differs by version).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile<C> {
    #[expect(dead_code, reason = "checked from the header")]
    format: String,
    #[expect(dead_code, reason = "checked from the header")]
    version: u32,
    #[serde(default)]
    #[expect(dead_code, reason = "for people reading the file")]
    description: Option<String>,
    #[serde(default)]
    #[expect(dead_code, reason = "for people reading the file")]
    source: Option<serde_json::Value>,
    regions: Vec<RawRegion<C>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRegion<C> {
    name: String,
    area: RawPolygon,
    taper_m: f64,
    classes: BTreeMap<String, C>,
    #[serde(default)]
    keep_default: Vec<String>,
    #[serde(default)]
    control_delays: Option<RawControlDelays>,
}

/// A `GeoJSON` `Polygon` geometry.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPolygon {
    #[serde(rename = "type")]
    kind: String,
    coordinates: Vec<Vec<[f64; 2]>>,
}

/// A row's time factors.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawClass {
    weekday: [f64; 24],
    saturday: [f64; 24],
    sunday: [f64; 24],
    untimed: f64,
    free_flow: f64,
}

/// A version 2 row's values, tagged by how they are expressed.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum RawTaggedClass {
    /// Time factors per hour (as version 1's rows).
    Hourly(RawClass),
}

/// A row's values as a version has them.
trait RawRow: DeserializeOwned {
    fn hourly(&self) -> &RawClass;
}

impl RawRow for RawClass {
    fn hourly(&self) -> &RawClass {
        self
    }
}

impl RawRow for RawTaggedClass {
    fn hourly(&self) -> &RawClass {
        match self {
            Self::Hourly(c) => c,
        }
    }
}

/// One slot's control delays, by the fit's group names, in seconds.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSlotDelays {
    signal_major_xminor_straight: f64,
    signal_major_xminor_right: f64,
    signal_major_xminor_left: f64,
    signal_major_xmajor_straight: f64,
    signal_major_xmajor_right: f64,
    signal_major_xmajor_left: f64,
    signal_minor_straight: f64,
    signal_minor_right: f64,
    signal_minor_left: f64,
    stop_sign_major_straight: f64,
    stop_sign_major_turn: f64,
    stop_sign_minor_straight: f64,
    stop_sign_minor_turn: f64,
}

impl RawSlotDelays {
    /// The delays in [`CONTROL_DELAY_GROUPS`] order.
    const fn values(&self) -> [f64; 13] {
        [
            self.signal_major_xminor_straight,
            self.signal_major_xminor_right,
            self.signal_major_xminor_left,
            self.signal_major_xmajor_straight,
            self.signal_major_xmajor_right,
            self.signal_major_xmajor_left,
            self.signal_minor_straight,
            self.signal_minor_right,
            self.signal_minor_left,
            self.stop_sign_major_straight,
            self.stop_sign_major_turn,
            self.stop_sign_minor_straight,
            self.stop_sign_minor_turn,
        ]
    }
}

/// A region's control delays, by slot.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawControlDelays {
    night: RawSlotDelays,
    am_peak: RawSlotDelays,
    midday: RawSlotDelays,
    pm_peak: RawSlotDelays,
    evening: RawSlotDelays,
    untimed: RawSlotDelays,
}

impl RawControlDelays {
    fn table(&self) -> Result<ControlDelays, RegionProblem> {
        // In `DelaySlot` order, as `CONTROL_DELAY_SLOTS` names them.
        let raw = [
            &self.night,
            &self.am_peak,
            &self.midday,
            &self.pm_peak,
            &self.evening,
            &self.untimed,
        ];
        let mut slots = [SlotDelays {
            signal: [[0.0; 3]; 3],
            stop_sign: [[0.0; 2]; 2],
        }; DelaySlot::COUNT];
        for ((out, raw), slot) in slots.iter_mut().zip(raw).zip(CONTROL_DELAY_SLOTS) {
            let mut v = [0f32; 13];
            for ((o, value), group) in v.iter_mut().zip(raw.values()).zip(CONTROL_DELAY_GROUPS) {
                if !(value.is_finite() && (0.0..=MAX_CONTROL_DELAY_S).contains(&value)) {
                    return Err(RegionProblem::ControlDelay { slot, group, value });
                }
                #[expect(clippy::cast_possible_truncation, reason = "seconds, as the table has")]
                let seconds = value as f32;
                *o = seconds;
            }
            *out = SlotDelays {
                signal: [[v[0], v[1], v[2]], [v[3], v[4], v[5]], [v[6], v[7], v[8]]],
                stop_sign: [[v[9], v[10]], [v[11], v[12]]],
            };
        }
        Ok(ControlDelays { slots })
    }
}

/// How a row's time factors are evaluated between hours (see "Time of week" in the module
/// documentation).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Interpolation {
    /// Version 1: the speed ratio, linear between hour centres.
    Speed,
    /// Version 2: the time factor, linear between knots chosen to keep each hour's mean.
    TimePreserving,
}

/// A row's table in a region.
#[derive(Clone, Debug, PartialEq)]
struct ClassTable {
    /// At each hour centre of the week, from Sunday 00:30: with [`Interpolation::Speed`] the
    /// speed ratio (speed over default speed), with [`Interpolation::TimePreserving`] the
    /// knot's time factor (default speed over speed).
    hourly: [f32; HOURS_PER_WEEK],
    interpolation: Interpolation,
    /// The speed ratio for constrained flow (and requests without a time).
    untimed: f32,
    /// The speed ratio for free flow.
    free_flow: f32,
}

/// The hours of a week of a row's time factors, from Sunday 00:00, by day type.
fn week_of(raw: &RawClass) -> [(&'static str, f64); HOURS_PER_WEEK] {
    core::array::from_fn(|h| match h / 24 {
        0 => ("sunday", raw.sunday[h % 24]),
        6 => ("saturday", raw.saturday[h % 24]),
        _ => ("weekday", raw.weekday[h % 24]),
    })
}

/// How much faster than the fastest hour, or slower than the slowest, a time-preserving knot
/// may be (as a multiple of the hours' time factors), as `valinor-traffic`'s
/// `time_preserving_bucket_speeds` bounds its knots.
const KNOT_RANGE: f64 = 1.5;
/// Gauss–Seidel sweeps [`time_preserving_knots`] takes at most: each shrinks the error by about
/// a third, so a few dozen reach the limits of `f64`.
const KNOT_SWEEPS: usize = 200;
/// Projected gradient steps [`time_preserving_knots`] takes where knots go out of range.
const KNOT_LEAST_SQUARES_STEPS: usize = 60;

/// Knots (time factors at hour centres, linear between them around the week) whose mean over
/// every hour is the hour's own time factor in `hours` (from Sunday 00:00).
///
/// Over hour `h`, linear interpolation between centres has mean `(k[h-1] + 6 k[h] + k[h+1]) / 8`,
/// so the knots solve that cyclic system, which is strictly diagonally dominant. Next to a
/// sharp change they overshoot, alternating; a knot is held within [`KNOT_RANGE`] of the
/// hours' range (as the writer holds its knots), and where that binds, the knots are the
/// nearest in the hours' mean time within the range (least squares, by projected gradient), so
/// an hour next to a very sharp change can lose some exactness. Unlike the writer, the week
/// wraps: Saturday 23:00 is Sunday 00:00's neighbour.
#[must_use]
pub fn time_preserving_knots(hours: &[f64; HOURS_PER_WEEK]) -> [f64; HOURS_PER_WEEK] {
    let n = HOURS_PER_WEEK;
    let prev = |h: usize| (h + n - 1) % n;
    let next = |h: usize| (h + 1) % n;
    let mut k = *hours;
    for _ in 0..KNOT_SWEEPS {
        let mut change: f64 = 0.0;
        for h in 0..n {
            let new = (8.0 * hours[h] - k[prev(h)] - k[next(h)]) / 6.0;
            change = change.max((new - k[h]).abs());
            k[h] = new;
        }
        if change <= 1e-15 * hours.iter().copied().fold(0.0, f64::max) {
            break;
        }
    }
    let lo = hours.iter().copied().fold(f64::INFINITY, f64::min) / KNOT_RANGE;
    let hi = hours.iter().copied().fold(0.0, f64::max) * KNOT_RANGE;
    if k.iter().all(|x| (lo..=hi).contains(x)) {
        return k;
    }
    // The averaging is symmetric, with eigenvalues from 1/2 to 1: a unit gradient step on the
    // squared hour errors is safe and converges quickly.
    let mut k = k.map(|x| x.clamp(lo, hi));
    let mean = |k: &[f64; HOURS_PER_WEEK], h: usize| (k[prev(h)] + 6.0 * k[h] + k[next(h)]) / 8.0;
    for _ in 0..KNOT_LEAST_SQUARES_STEPS {
        let residual: [f64; HOURS_PER_WEEK] = core::array::from_fn(|h| mean(&k, h) - hours[h]);
        let step: [f64; HOURS_PER_WEEK] = core::array::from_fn(|h| mean(&residual, h));
        for (x, g) in k.iter_mut().zip(step) {
            *x = (*x - g).clamp(lo, hi);
        }
    }
    k
}

impl ClassTable {
    fn new(row: Row, raw: &RawClass, interpolation: Interpolation) -> Result<Self, RegionProblem> {
        let check = |what: &'static str, value: f64| {
            if value.is_finite() && (TIME_FACTOR_RANGE.0..=TIME_FACTOR_RANGE.1).contains(&value) {
                Ok(value)
            } else {
                Err(RegionProblem::Factor { row, what, value })
            }
        };
        #[expect(clippy::cast_possible_truncation, reason = "a ratio near 1")]
        let ratio = |what, value| check(what, value).map(|f| (1.0 / f) as f32);
        let mut factors = [1.0; HOURS_PER_WEEK];
        for (out, (what, value)) in factors.iter_mut().zip(week_of(raw)) {
            *out = check(what, value)?;
        }
        #[expect(clippy::cast_possible_truncation, reason = "a ratio near 1")]
        let hourly = match interpolation {
            Interpolation::Speed => factors.map(|f| (1.0 / f) as f32),
            Interpolation::TimePreserving => time_preserving_knots(&factors).map(|k| k as f32),
        };
        Ok(Self {
            hourly,
            interpolation,
            untimed: ratio("untimed", raw.untimed)?,
            free_flow: ratio("free_flow", raw.free_flow)?,
        })
    }

    /// The speed ratio at a local time of week, in seconds from Sunday 00:00 (wrapping).
    #[inline]
    fn ratio_at(&self, seconds_of_week: u32) -> f32 {
        let seconds = seconds_of_week % SECONDS_PER_WEEK;
        // Hours since the first hour centre, Sunday 00:30, wrapped into the week.
        let x = (f64::from(seconds) / 3600.0 - 0.5).rem_euclid(168.0);
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a whole hour of the week, 0 to 167"
        )]
        let h0 = (x.floor() as usize).min(HOURS_PER_WEEK - 1);
        #[expect(clippy::cast_possible_truncation, reason = "a fraction of an hour")]
        let t = (x - x.floor()) as f32;
        let v0 = self.hourly[h0];
        let v1 = self.hourly[(h0 + 1) % HOURS_PER_WEEK];
        let v = v0 + (v1 - v0) * t;
        match self.interpolation {
            Interpolation::Speed => v,
            // Knots are positive (held to a range above 0), so this is a finite speed ratio.
            Interpolation::TimePreserving => 1.0 / v,
        }
    }
}

/// A region's area: a polygon ring in degrees, with its bounds and those of its taper band.
#[derive(Clone, Debug, PartialEq)]
struct Area {
    /// The ring's vertices (lon, lat), closed: the last is the first.
    ring: Vec<(f64, f64)>,
    /// The ring's bounds: west, south, east, north.
    bounds: [f64; 4],
    /// The bounds grown by the taper.
    band_bounds: [f64; 4],
}

impl Area {
    fn new(raw: &RawPolygon, taper_m: f64) -> Result<Self, RegionProblem> {
        if raw.kind != "Polygon" {
            return Err(RegionProblem::Area(
                "isn't a GeoJSON Polygon (the only type of area so far)",
            ));
        }
        let [ring] = raw.coordinates.as_slice() else {
            return Err(RegionProblem::Area("must have exactly one ring (no holes)"));
        };
        if ring.len() < 4 {
            return Err(RegionProblem::Area(
                "has fewer than three distinct vertices",
            ));
        }
        if ring.len() > MAX_RING_VERTICES {
            return Err(RegionProblem::Area("has more than 4096 vertices"));
        }
        if ring.first() != ring.last() {
            return Err(RegionProblem::Area(
                "isn't closed (the last vertex is the first)",
            ));
        }
        let ring: Vec<(f64, f64)> = ring.iter().map(|&[lon, lat]| (lon, lat)).collect();
        if ring.iter().any(|&(lon, lat)| {
            !(lon.is_finite() && lat.is_finite() && lon.abs() <= 180.0 && lat.abs() <= 85.0)
        }) {
            return Err(RegionProblem::Area(
                "has a vertex outside longitudes ±180 and latitudes ±85",
            ));
        }
        let mut bounds = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        for &(lon, lat) in &ring {
            bounds = [
                bounds[0].min(lon),
                bounds[1].min(lat),
                bounds[2].max(lon),
                bounds[3].max(lat),
            ];
        }
        if bounds[2] - bounds[0] >= 180.0 {
            return Err(RegionProblem::Area(
                "spans 180° of longitude or more (antimeridian areas aren't supported)",
            ));
        }
        let dlat = taper_m / METERS_PER_DEGREE;
        let south = (bounds[1] - dlat).max(-90.0);
        let north = (bounds[3] + dlat).min(90.0);
        // The band is widest in longitude where it is farthest from the equator.
        let cos = south.abs().max(north.abs()).to_radians().cos().max(1e-6);
        let dlon = dlat / cos;
        let band_bounds = [bounds[0] - dlon, south, bounds[2] + dlon, north];
        Ok(Self {
            ring,
            bounds,
            band_bounds,
        })
    }

    /// Whether a point is inside the ring (crossing number; a point on the ring may go
    /// either way, and has distance 0 to it).
    fn contains(&self, lon: f64, lat: f64) -> bool {
        if lon < self.bounds[0]
            || lon > self.bounds[2]
            || lat < self.bounds[1]
            || lat > self.bounds[3]
        {
            return false;
        }
        let mut inside = false;
        for w in self.ring.windows(2) {
            let ((x0, y0), (x1, y1)) = (w[0], w[1]);
            if (y0 > lat) != (y1 > lat) && lon < x0 + (lat - y0) / (y1 - y0) * (x1 - x0) {
                inside = !inside;
            }
        }
        inside
    }

    /// The distance from a point to the ring, in meters, on a plane tangent at the point
    /// (equirectangular: good to a fraction of a percent over a taper's width).
    fn distance_m(&self, lon: f64, lat: f64) -> f64 {
        let kx = lat.to_radians().cos() * METERS_PER_DEGREE;
        let ky = METERS_PER_DEGREE;
        let mut best = f64::MAX;
        for w in self.ring.windows(2) {
            let (ax, ay) = ((w[0].0 - lon) * kx, (w[0].1 - lat) * ky);
            let (bx, by) = ((w[1].0 - lon) * kx, (w[1].1 - lat) * ky);
            let (dx, dy) = (bx - ax, by - ay);
            let len2 = dx * dx + dy * dy;
            let t = if len2 > 0.0 {
                (-(ax * dx + ay * dy) / len2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let (px, py) = (ax + t * dx, ay + t * dy);
            best = best.min(px * px + py * py);
        }
        best.sqrt()
    }

    /// Whether a point is inside the band's bounds (so it may have a weight).
    #[inline]
    fn in_band_bounds(&self, lon: f64, lat: f64) -> bool {
        let b = &self.band_bounds;
        lon >= b[0] && lon <= b[2] && lat >= b[1] && lat <= b[3]
    }
}

/// One region: an area, its taper, its rows' tables, and its control delays, if any.
#[derive(Clone, Debug, PartialEq)]
struct Region {
    name: String,
    area: Area,
    taper_m: f64,
    /// By row ([`Row::index`]); `None` keeps the default.
    classes: [Option<ClassTable>; ROW_COUNT],
    /// The region's control delays; `None` leaves the compiled-in table.
    control_delays: Option<ControlDelays>,
}

impl Region {
    fn new<C: RawRow>(raw: &RawRegion<C>, version: u32) -> Result<Self, RegionProblem> {
        if !(raw.taper_m.is_finite() && (0.0..=MAX_TAPER_M).contains(&raw.taper_m)) {
            return Err(RegionProblem::Taper(raw.taper_m));
        }
        let area = Area::new(&raw.area, raw.taper_m)?;
        let (interpolation, rows): (_, &[Row]) = if version == 1 {
            (Interpolation::Speed, &Row::ALL[..CLASS_COUNT])
        } else {
            (Interpolation::TimePreserving, &Row::ALL)
        };
        let row_by_name = |name: &String| {
            Row::by_name(name)
                .filter(|r| rows.contains(r))
                .ok_or_else(|| RegionProblem::UnknownClass(name.clone()))
        };
        let mut classes: [Option<ClassTable>; ROW_COUNT] = Default::default();
        for (name, table) in &raw.classes {
            let row = row_by_name(name)?;
            classes[row.index()] = Some(ClassTable::new(row, table.hourly(), interpolation)?);
        }
        let mut kept = [false; ROW_COUNT];
        for name in &raw.keep_default {
            let row = row_by_name(name)?;
            if classes[row.index()].is_some() {
                return Err(RegionProblem::ClassTwice(row));
            }
            kept[row.index()] = true;
        }
        for &row in rows {
            if classes[row.index()].is_none() && !kept[row.index()] {
                return Err(RegionProblem::ClassMissing(row));
            }
        }
        let control_delays = match &raw.control_delays {
            None => None,
            Some(_) if version == 1 => return Err(RegionProblem::NotInVersion1("control_delays")),
            Some(c) => Some(c.table()?),
        };
        Ok(Self {
            name: raw.name.clone(),
            area,
            taper_m: raw.taper_m,
            classes,
            control_delays,
        })
    }

    /// How much of the region's values a point takes: 1 inside, falling to 0 across the taper.
    fn weight(&self, lon: f64, lat: f64) -> f32 {
        if !self.area.in_band_bounds(lon, lat) {
            return 0.0;
        }
        if self.area.contains(lon, lat) {
            return 1.0;
        }
        if self.taper_m <= 0.0 {
            return 0.0;
        }
        let x = self.area.distance_m(lon, lat) / self.taper_m;
        if x >= 1.0 {
            return 0.0;
        }
        let smooth = x * x * (3.0 - 2.0 * x);
        #[expect(clippy::cast_possible_truncation, reason = "a weight from 0 to 1")]
        let w = (1.0 - smooth) as f32;
        w
    }
}

/// Regional speed profiles (see the [module documentation](self)), loaded once and shared by
/// every request's costing.
#[derive(Clone, Debug, PartialEq)]
pub struct SpeedProfile {
    version: u32,
    regions: Vec<Region>,
    /// Whether any region profiles each row, so most other edges are passed over at once.
    profiled: [bool; ROW_COUNT],
    /// Whether any region carries control delays.
    any_control_delays: bool,
    /// The tiles (base graph IDs, sorted) that some region's band may reach.
    tiles: Vec<GraphId>,
}

/// A row's table and how much of it an edge takes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Fill<'a> {
    table: &'a ClassTable,
    weight: f32,
}

impl Fill<'_> {
    #[inline]
    fn blend(self, ratio: f32) -> f32 {
        1.0 + self.weight * (ratio - 1.0)
    }
}

/// A speed in kph rounded as mainline rounds predicted speeds, at least 1.
#[inline]
fn round_kph(kph: f32) -> u32 {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a speed from 1 to a few hundred; float to int casts saturate"
    )]
    let rounded = (kph.max(0.5) + 0.5) as u32;
    rounded
}

/// Parses a file's regions with a version's row values.
fn regions_of<C: RawRow>(
    json: serde_json::Value,
    version: u32,
) -> Result<Vec<Region>, SpeedProfileError> {
    let raw: RawFile<C> = serde_json::from_value(json)?;
    if raw.regions.is_empty() {
        return Err(SpeedProfileError::NoRegions);
    }
    raw.regions
        .iter()
        .map(|r| {
            Region::new(r, version).map_err(|problem| SpeedProfileError::Region {
                region: r.name.clone(),
                problem,
            })
        })
        .collect()
}

impl SpeedProfile {
    /// Reads a profile from its JSON.
    ///
    /// # Errors
    ///
    /// Fails if the JSON doesn't parse or isn't a valid profile (see [`SpeedProfileError`]).
    pub fn from_json(json: &str) -> Result<Self, SpeedProfileError> {
        let value: serde_json::Value = serde_json::from_str(json)?;
        let header = RawHeader::deserialize(&value)?;
        if header.format != FORMAT {
            return Err(SpeedProfileError::Format(header.format));
        }
        let regions = match header.version {
            1 => regions_of::<RawClass>(value, 1)?,
            2 => regions_of::<RawTaggedClass>(value, 2)?,
            v => return Err(SpeedProfileError::Version(v)),
        };
        let mut profiled = [false; ROW_COUNT];
        let mut tiles = Vec::new();
        for region in &regions {
            for (p, c) in profiled.iter_mut().zip(&region.classes) {
                *p |= c.is_some();
            }
            let [west, south, east, north] = region.area.band_bounds;
            for level in STANDARD_LEVELS.iter() {
                tiles.extend(level.tiles_intersecting_bbox(north, east, south, west));
            }
        }
        tiles.sort_unstable();
        tiles.dedup();
        Ok(Self {
            version: header.version,
            any_control_delays: regions.iter().any(|r| r.control_delays.is_some()),
            regions,
            profiled,
            tiles,
        })
    }

    /// Reads a profile from a file.
    ///
    /// # Errors
    ///
    /// Fails if the file can't be read, or as for [`SpeedProfile::from_json`].
    pub fn read(path: &Path) -> Result<Self, SpeedProfileError> {
        let json = std::fs::read_to_string(path).map_err(|source| SpeedProfileError::Io {
            path: path.to_owned(),
            source,
        })?;
        Self::from_json(&json)
    }

    /// The file's version.
    #[must_use]
    pub const fn version(&self) -> u32 {
        self.version
    }

    /// The regions' names, in the file's order.
    pub fn region_names(&self) -> impl Iterator<Item = &str> {
        self.regions.iter().map(|r| r.name.as_str())
    }

    /// Whether any region carries control delays.
    #[inline]
    #[must_use]
    pub const fn has_control_delays(&self) -> bool {
        self.any_control_delays
    }

    /// The names of the regions that carry control delays, in the file's order.
    pub fn regions_with_control_delays(&self) -> impl Iterator<Item = &str> {
        self.regions
            .iter()
            .filter(|r| r.control_delays.is_some())
            .map(|r| r.name.as_str())
    }

    /// The region a point takes ratios from for a row, with the weight it takes them at
    /// (1 inside the region, less in its taper), or `None` where none applies.
    fn region_at(&self, row: usize, lon: f64, lat: f64) -> Option<(&ClassTable, f32)> {
        let mut best: Option<(&ClassTable, f32)> = None;
        for region in &self.regions {
            let Some(table) = &region.classes[row] else {
                continue;
            };
            let w = region.weight(lon, lat);
            if w > 0.0 && best.is_none_or(|(_, b)| w > b) {
                best = Some((table, w));
                if w >= 1.0 {
                    break;
                }
            }
        }
        best
    }

    /// The speed ratio (speed over default speed) the profile gives a row at a point,
    /// at a local time of week or, without one, for constrained flow; 1 where no region applies.
    ///
    /// For tools that check or plot a profile; costing picks speeds per edge, from its start
    /// node, with mainline's rules.
    #[must_use]
    pub fn ratio(
        &self,
        row: impl Into<Row>,
        lon: f64,
        lat: f64,
        seconds_of_week: Option<u32>,
    ) -> f32 {
        self.region_at(row.into().index(), lon, lat)
            .map_or(1.0, |(table, weight)| {
                let fill = Fill { table, weight };
                fill.blend(seconds_of_week.map_or(table.untimed, |s| table.ratio_at(s)))
            })
    }

    /// How much of a region's ratios a row takes at a point: 1 inside a region that profiles
    /// it, less across its taper, and 0 where none applies.
    #[must_use]
    pub fn weight(&self, row: impl Into<Row>, lon: f64, lat: f64) -> f32 {
        self.region_at(row.into().index(), lon, lat)
            .map_or(0.0, |(_, w)| w)
    }

    /// The free flow speed ratio the profile gives a row at a point; 1 where none applies.
    #[must_use]
    pub fn free_flow_ratio(&self, row: impl Into<Row>, lon: f64, lat: f64) -> f32 {
        self.region_at(row.into().index(), lon, lat)
            .map_or(1.0, |(table, weight)| {
                Fill { table, weight }.blend(table.free_flow)
            })
    }

    /// The control delays a region gives a node at a point, with the weight it takes them at
    /// (see "Control delays" in the module documentation), or `None` where no region with a
    /// table applies (and the compiled-in table does).
    #[must_use]
    pub fn control_delays(&self, lon: f64, lat: f64) -> Option<(&ControlDelays, f32)> {
        if !self.any_control_delays {
            return None;
        }
        let mut best: Option<(&ControlDelays, f32)> = None;
        for region in &self.regions {
            let Some(table) = &region.control_delays else {
                continue;
            };
            let w = region.weight(lon, lat);
            if w > 0.0 && best.is_none_or(|(_, b)| w > b) {
                best = Some((table, w));
                if w >= 1.0 {
                    break;
                }
            }
        }
        best
    }

    /// [`SpeedProfile::control_delays`] for a node of a tile (by the tile's base ID), passing
    /// over tiles away from every region at once.
    ///
    /// # Performance
    ///
    /// A flag test where no region has a table; otherwise a binary search of a short list,
    /// then, near a region, a point-in-polygon test.
    #[inline]
    pub(crate) fn control_delays_in_tile(
        &self,
        tile: GraphId,
        lon: f64,
        lat: f64,
    ) -> Option<(&ControlDelays, f32)> {
        if !self.any_control_delays || self.tiles.binary_search(&tile.tile_base_id()).is_err() {
            return None;
        }
        self.control_delays(lon, lat)
    }

    /// The table an edge takes speeds from, if any (see the module documentation).
    #[inline]
    pub(crate) fn fill<T: GraphTile>(
        &self,
        tile: &T,
        edge: &DirectedEdge,
        edge_id: GraphId,
    ) -> Option<Fill<'_>> {
        let row = Row::of_edge(edge)?.index();
        if !self.profiled[row]
            || edge.speed() == 0
            || self.tiles.binary_search(&edge_id.tile_base_id()).is_err()
        {
            return None;
        }
        // Edges are stored by start node, in node order, so the start node is the last node
        // whose first edge is at or before this one.
        let index = u32::try_from(edge_id.feature_index()).ok()?;
        let nodes = tile.nodes();
        let node = nodes
            .get(
                nodes
                    .partition_point(|n| n.edge_index() <= index)
                    .checked_sub(1)?,
            )
            .filter(|n| index < n.edge_index() + u32::from(n.edge_count()))?;
        let at = node.coordinate_f64(tile.header().sw_corner());
        let (table, weight) = self.region_at(row, at.x, at.y)?;
        Some(Fill { table, weight })
    }

    /// Picks an edge's speed as mainline's `GetSpeed` does (with no live traffic, and not for
    /// a truck), with the profile filling in the sources the edge lacks.
    ///
    /// `predicted_speed` decodes the edge's own predicted speed, as for `select_speed`.
    ///
    /// # Errors
    ///
    /// Passes on any error from `predicted_speed`.
    ///
    /// # Performance
    ///
    /// See the module documentation: no allocation and no tile reads.
    #[inline]
    pub(crate) fn select_speed<T: GraphTile, E>(
        &self,
        tile: &T,
        edge: &DirectedEdge,
        edge_id: GraphId,
        flow_mask: EnumSet<FlowSource>,
        seconds_of_week: Option<u32>,
        predicted_speed: impl FnOnce(u32) -> Result<f32, E>,
    ) -> Result<SelectedSpeed, E> {
        let own_predicted = edge.has_predicted_speed();
        let fill = self.fill(tile, edge, edge_id);
        let base = f32::from(edge.speed());
        let filled = |own: u8, ratio: fn(&ClassTable) -> f32| match fill {
            Some(f) if own == 0 => round_kph(base * f.blend(ratio(f.table))),
            _ => u32::from(own),
        };
        let speeds = EdgeSpeeds {
            predicted: (own_predicted || fill.is_some()).then_some(move |seconds| match fill {
                Some(f) if !own_predicted => Ok(base * f.blend(f.table.ratio_at(seconds))),
                _ => predicted_speed(seconds),
            }),
            constrained_flow_kph: filled(edge.constrained_flow_speed(), |t| t.untimed),
            free_flow_kph: filled(edge.free_flow_speed(), |t| t.free_flow),
            default_kph: u32::from(edge.speed()),
        };
        select_speed_from(speeds, flow_mask, seconds_of_week.map(u64::from))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    /// A class with one time factor for every hour.
    fn flat(factor: f64) -> Value {
        let day = vec![factor; 24];
        json!({
            "weekday": day,
            "saturday": day,
            "sunday": day,
            "untimed": factor,
            "free_flow": factor,
        })
    }

    /// A rectangle as a closed `GeoJSON` polygon.
    fn rect(west: f64, south: f64, east: f64, north: f64) -> Value {
        json!({"type": "Polygon", "coordinates": [[
            [west, south], [east, south], [east, north], [west, north], [west, south]
        ]]})
    }

    /// A one-region profile: `classes` plus every other class kept at its default.
    #[expect(clippy::needless_pass_by_value, reason = "tests build these inline")]
    fn file(area: Value, taper_m: f64, classes: Value) -> Value {
        let listed: Vec<String> = classes
            .as_object()
            .map(|o| o.keys().cloned().collect())
            .unwrap_or_default();
        let kept: Vec<&str> = CLASS_NAMES
            .iter()
            .map(|(_, n)| *n)
            .filter(|n| !listed.iter().any(|l| l == n))
            .collect();
        json!({
            "format": FORMAT,
            "version": 1,
            "regions": [{
                "name": "test",
                "area": area,
                "taper_m": taper_m,
                "classes": classes,
                "keep_default": kept,
            }],
        })
    }

    fn parse(v: &Value) -> Result<SpeedProfile, SpeedProfileError> {
        SpeedProfile::from_json(&v.to_string())
    }

    fn region_problem(v: &Value) -> RegionProblem {
        match parse(v) {
            Err(SpeedProfileError::Region { problem, .. }) => problem,
            other => panic!("expected a region problem, got {other:?}"),
        }
    }

    /// Seconds of the week at a day (0 is Sunday), hour, and minute.
    const fn at(day: u32, hour: u32, minute: u32) -> u32 {
        day * 86_400 + hour * 3_600 + minute * 60
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-5
    }

    #[test]
    fn class_names_are_valhallas_and_in_tile_order() {
        for (i, (class, name)) in CLASS_NAMES.iter().enumerate() {
            assert_eq!(class.discriminant() as usize, i);
            assert_eq!(class_name(*class), *name);
            assert_eq!(class_by_name(name), Some(*class));
        }
        assert_eq!(class_by_name("Motorway"), None);
    }

    #[test]
    fn reads_a_valid_profile() {
        let p = parse(&file(
            rect(0.0, 0.0, 1.0, 1.0),
            10_000.0,
            json!({"primary": flat(1.25)}),
        ))
        .expect("valid");
        assert_eq!(p.region_names().collect::<Vec<_>>(), ["test"]);
        assert!(p.profiled[RoadClass::Primary.discriminant() as usize]);
        assert!(!p.profiled[RoadClass::ServiceOther.discriminant() as usize]);
        // A time factor of 1.25 is a speed ratio of 0.8, at any time and untimed.
        for s in [None, Some(0), Some(at(3, 8, 0)), Some(SECONDS_PER_WEEK)] {
            assert!(
                close(p.ratio(RoadClass::Primary, 0.5, 0.5, s), 0.8),
                "{s:?}"
            );
        }
        assert!(close(p.free_flow_ratio(RoadClass::Primary, 0.5, 0.5), 0.8));
        // Kept classes and points outside the band are at their default.
        assert!(close(p.ratio(RoadClass::ServiceOther, 0.5, 0.5, None), 1.0));
        assert!(close(p.ratio(RoadClass::Primary, 5.0, 5.0, None), 1.0));
    }

    #[test]
    fn rejects_other_formats_versions_and_unknown_keys() {
        let good = file(rect(0.0, 0.0, 1.0, 1.0), 0.0, json!({"primary": flat(1.0)}));
        let mut v = good.clone();
        v["format"] = json!("something_else");
        assert!(matches!(parse(&v), Err(SpeedProfileError::Format(f)) if f == "something_else"));
        let mut v = good.clone();
        v["version"] = json!(3);
        assert!(matches!(parse(&v), Err(SpeedProfileError::Version(3))));
        let mut v = good.clone();
        v["regions"] = json!([]);
        assert!(matches!(parse(&v), Err(SpeedProfileError::NoRegions)));
        let mut v = good.clone();
        v["regions"][0]["taper"] = json!(5);
        assert!(matches!(parse(&v), Err(SpeedProfileError::Json(_))));
        let mut v = good.clone();
        v["regions"][0]["classes"]["primary"]["weekday"] = json!(vec![1.0; 23]);
        assert!(
            matches!(parse(&v), Err(SpeedProfileError::Json(_))),
            "every hour must be there"
        );
        let mut v = good;
        v["description"] = json!("notes");
        v["source"] = json!({"fit": "somewhere"});
        assert!(parse(&v).is_ok(), "description and source are free-form");
        assert!(matches!(
            SpeedProfile::from_json("not json"),
            Err(SpeedProfileError::Json(_))
        ));
    }

    #[test]
    fn every_class_must_be_profiled_or_kept() {
        let area = rect(0.0, 0.0, 1.0, 1.0);
        let mut v = file(area.clone(), 0.0, json!({"primary": flat(1.0)}));
        v["regions"][0]["keep_default"] = json!(["motorway"]);
        assert!(matches!(
            region_problem(&v),
            RegionProblem::ClassMissing(Row::Class(RoadClass::Trunk))
        ));
        let mut v = file(area.clone(), 0.0, json!({"primary": flat(1.0)}));
        v["regions"][0]["keep_default"]
            .as_array_mut()
            .expect("list")
            .push(json!("primary"));
        assert_eq!(
            region_problem(&v),
            RegionProblem::ClassTwice(Row::Class(RoadClass::Primary))
        );
        let v = file(area.clone(), 0.0, json!({"highway": flat(1.0)}));
        assert_eq!(
            region_problem(&v),
            RegionProblem::UnknownClass("highway".to_owned())
        );
        let mut v = file(area, 0.0, json!({"primary": flat(1.0)}));
        v["regions"][0]["keep_default"]
            .as_array_mut()
            .expect("list")
            .push(json!("Residential"));
        assert_eq!(
            region_problem(&v),
            RegionProblem::UnknownClass("Residential".to_owned())
        );
    }

    #[test]
    fn rejects_factors_outside_the_range() {
        let area = rect(0.0, 0.0, 1.0, 1.0);
        for bad in [0.0, -1.0, 0.1, 10.5] {
            let mut class = flat(1.0);
            class["saturday"][7] = json!(bad);
            let v = file(area.clone(), 0.0, json!({"trunk": class}));
            assert_eq!(
                region_problem(&v),
                RegionProblem::Factor {
                    row: Row::Class(RoadClass::Trunk),
                    what: "saturday",
                    value: bad
                }
            );
        }
        let mut class = flat(1.0);
        class["untimed"] = json!(20);
        let v = file(area.clone(), 0.0, json!({"trunk": class}));
        assert!(matches!(
            region_problem(&v),
            RegionProblem::Factor {
                what: "untimed",
                ..
            }
        ));
        // The ends of the range are allowed.
        let mut class = flat(TIME_FACTOR_RANGE.0);
        class["free_flow"] = json!(TIME_FACTOR_RANGE.1);
        assert!(parse(&file(area, 0.0, json!({"trunk": class}))).is_ok());
    }

    #[test]
    fn rejects_unusable_areas_and_tapers() {
        let classes = json!({"primary": flat(1.0)});
        let with_area = |area: Value| file(area, 0.0, classes.clone());
        let ring = |points: Value| json!({"type": "Polygon", "coordinates": [points]});
        let cases = [
            json!({"type": "MultiPolygon", "coordinates": []}),
            json!({"type": "Polygon", "coordinates": []}),
            json!({"type": "Polygon", "coordinates": [
                [[0, 0], [1, 0], [1, 1], [0, 0]], [[0.1, 0.1], [0.2, 0.1], [0.2, 0.2], [0.1, 0.1]]
            ]}),
            ring(json!([[0, 0], [1, 0], [0, 0]])),
            ring(json!([[0, 0], [1, 0], [1, 1], [0, 1]])),
            ring(json!([[0, 0], [181, 0], [1, 1], [0, 0]])),
            ring(json!([[0, 0], [1, 0], [1, 89], [0, 0]])),
            ring(json!([[-170, 0], [170, 0], [170, 1], [-170, 0]])),
        ];
        for area in cases {
            assert!(
                matches!(
                    region_problem(&with_area(area.clone())),
                    RegionProblem::Area(_)
                ),
                "{area}"
            );
        }
        // A triangle is fine.
        assert!(parse(&with_area(ring(json!([[0, 0], [1, 0], [1, 1], [0, 0]])))).is_ok());
        for taper in [-1.0, MAX_TAPER_M + 1.0] {
            let v = file(rect(0.0, 0.0, 1.0, 1.0), taper, classes.clone());
            assert_eq!(region_problem(&v), RegionProblem::Taper(taper));
        }
    }

    #[test]
    fn ratios_interpolate_between_hour_centres() {
        // Weekdays at 08:00 take twice the default time (speed ratio 0.5); every other hour 1.
        let mut class = flat(1.0);
        class["weekday"][8] = json!(2.0);
        let p = parse(&file(
            rect(0.0, 0.0, 1.0, 1.0),
            0.0,
            json!({"primary": class}),
        ))
        .expect("valid");
        let r = |s: u32| p.ratio(RoadClass::Primary, 0.5, 0.5, Some(s));
        // Tuesday (day 2): 08:30 is the centre of hour 8.
        assert!(close(r(at(2, 8, 30)), 0.5));
        // 08:00 is halfway between 07:30 (1) and 08:30 (0.5), and so is 09:00.
        assert!(close(r(at(2, 8, 0)), 0.75));
        assert!(close(r(at(2, 9, 0)), 0.75));
        assert!(close(r(at(2, 8, 45)), 0.5 + 0.5 * 0.25));
        assert!(close(r(at(2, 7, 30)), 1.0));
        assert!(close(r(at(2, 9, 30)), 1.0));
        // No dip on Sunday or Saturday.
        assert!(close(r(at(0, 8, 30)), 1.0));
        assert!(close(r(at(6, 8, 30)), 1.0));
        // Monday and Friday are weekdays.
        assert!(close(r(at(1, 8, 30)), 0.5));
        assert!(close(r(at(5, 8, 30)), 0.5));
        // Times wrap modulo a week.
        assert!(close(r(at(2, 8, 30) + SECONDS_PER_WEEK), 0.5));
        // Untimed and free flow are their own values.
        assert!(close(p.ratio(RoadClass::Primary, 0.5, 0.5, None), 1.0));
    }

    #[test]
    fn the_week_wraps_smoothly() {
        // Saturday 23:00 slow, Sunday 00:00 normal: Sunday 00:00 sits halfway between.
        let mut class = flat(1.0);
        class["saturday"][23] = json!(2.0);
        let p = parse(&file(
            rect(0.0, 0.0, 1.0, 1.0),
            0.0,
            json!({"primary": class}),
        ))
        .expect("valid");
        let r = |s: u32| p.ratio(RoadClass::Primary, 0.5, 0.5, Some(s));
        assert!(close(r(0), 0.75));
        assert!(close(r(SECONDS_PER_WEEK - 30 * 60), 0.5));
        assert!(close(r(SECONDS_PER_WEEK - 1), 0.75 - 0.25 / 1800.0));
        assert!(close(r(30 * 60), 1.0));
        // Never a step anywhere in the week: at most the largest hourly change per minute.
        let mut prev = r(0);
        for minute in 1..=(7 * 24 * 60) {
            let now = r(minute * 60);
            assert!((now - prev).abs() <= 0.5 / 60.0 + 1e-6, "minute {minute}");
            prev = now;
        }
    }

    #[test]
    fn the_taper_relaxes_to_the_default_with_distance() {
        // A region along the equator, from 0° to 1° east, with a 20 km taper.
        let p = parse(&file(
            rect(0.0, -1.0, 1.0, 1.0),
            20_000.0,
            json!({"motorway": flat(2.0)}),
        ))
        .expect("valid");
        let r = |lon: f64| p.ratio(RoadClass::Motorway, lon, 0.0, None);
        let per_km = 1000.0 / METERS_PER_DEGREE;
        assert!(close(r(0.5), 0.5));
        assert!(close(r(1.0 - 1e-9), 0.5), "inside, up to the edge");
        assert!((r(1.0 + 1e-9) - 0.5).abs() < 1e-4, "no step at the edge");
        // Halfway across the band, smoothstep is a half: the ratio is halfway to 1.
        assert!((r(1.0 + 10.0 * per_km) - 0.75).abs() < 1e-4);
        // A quarter of the way: 1 - (3/16 - 2/64) = 0.84375 of the region's.
        assert!((r(1.0 + 5.0 * per_km) - (1.0 - 0.84375 * 0.5)).abs() < 1e-4);
        assert!(close(r(1.0 + 20.0 * per_km), 1.0));
        assert!(close(r(1.0 + 25.0 * per_km), 1.0));
        // West of the region, the same.
        assert!((r(-10.0 * per_km) - 0.75).abs() < 1e-4);
        // Monotone across the band.
        let mut prev = r(1.0);
        for i in 1..=200 {
            let now = r(1.0 + f64::from(i) * 0.1 * per_km);
            assert!(now >= prev - 1e-7, "{i}");
            prev = now;
        }
        // Without a taper, the edge is hard.
        let hard = parse(&file(
            rect(0.0, -1.0, 1.0, 1.0),
            0.0,
            json!({"motorway": flat(2.0)}),
        ))
        .expect("valid");
        assert!(close(
            hard.ratio(RoadClass::Motorway, 1.0 + 1e-6, 0.0, None),
            1.0
        ));
        assert!(close(
            hard.ratio(RoadClass::Motorway, 1.0 - 1e-6, 0.0, None),
            0.5
        ));
    }

    #[test]
    fn the_taper_measures_ground_distance_at_high_latitudes() {
        // At 60° north a degree of longitude is half as long: 10 km east is 0.18°.
        let p = parse(&file(
            rect(0.0, 59.0, 1.0, 61.0),
            20_000.0,
            json!({"primary": flat(2.0)}),
        ))
        .expect("valid");
        let dlon = 10_000.0 / (METERS_PER_DEGREE * 60f64.to_radians().cos());
        assert!((p.ratio(RoadClass::Primary, 1.0 + dlon, 60.0, None) - 0.75).abs() < 1e-3);
        // North, a degree of latitude is still the same length.
        let dlat = 10_000.0 / METERS_PER_DEGREE;
        assert!((p.ratio(RoadClass::Primary, 0.5, 61.0 + dlat, None) - 0.75).abs() < 1e-3);
    }

    #[test]
    fn non_convex_areas_measure_to_the_nearest_side() {
        // A U shape: the notch between its arms (x from 0.4 to 0.6, y above 0.2) is outside.
        let area = json!({"type": "Polygon", "coordinates": [[
            [0, 0], [1, 0], [1, 1], [0.6, 1], [0.6, 0.2], [0.4, 0.2], [0.4, 1], [0, 1], [0, 0]
        ]]});
        let p = parse(&file(area, 50_000.0, json!({"tertiary": flat(2.0)}))).expect("valid");
        let r = |lon: f64, lat: f64| p.ratio(RoadClass::Tertiary, lon, lat, None);
        assert!(close(r(0.2, 0.5), 0.5), "in the left arm");
        assert!(close(r(0.5, 0.1), 0.5), "in the base");
        // In the notch, 0.1° (about 11 km) from either arm: tapered, not inside.
        let notch = r(0.5, 0.9);
        assert!(notch > 0.5 && notch < 0.6, "{notch}");
        let expected = {
            let x = 0.1 * METERS_PER_DEGREE * 0.9f64.to_radians().cos() / 50_000.0;
            #[expect(clippy::cast_possible_truncation, reason = "a test value")]
            let w = (1.0 - x * x * (3.0 - 2.0 * x)) as f32;
            1.0 - w * 0.5
        };
        assert!((notch - expected).abs() < 1e-3, "{notch} vs {expected}");
    }

    #[test]
    fn overlapping_regions_take_the_heavier_weight() {
        let region = |name: &str, area: Value, factor: f64| {
            let mut f = file(area, 50_000.0, json!({"secondary": flat(factor)}));
            f["regions"][0]["name"] = json!(name);
            f["regions"][0].clone()
        };
        let v = json!({
            "format": FORMAT,
            "version": 1,
            "regions": [
                region("west", rect(0.0, 0.0, 1.0, 1.0), 2.0),
                region("east", rect(1.2, 0.0, 2.0, 1.0), 1.25),
            ],
        });
        let p = parse(&v).expect("valid");
        assert_eq!(p.region_names().collect::<Vec<_>>(), ["west", "east"]);
        let r = |lon: f64| p.ratio(RoadClass::Secondary, lon, 0.5, None);
        assert!(close(r(0.5), 0.5));
        assert!(close(r(1.5), 0.8));
        // Just east of the west region, its taper weighs more than the east's.
        let near_west = r(1.01);
        assert!(near_west < 0.6, "{near_west}");
        // Just west of the east region, the east's is inside: in full.
        assert!(close(r(1.21), 0.8));
        // The tiles of both bands are listed, in order.
        assert!(p.tiles.windows(2).all(|w| w[0] < w[1]));
        assert!(p.tiles.iter().any(|t| t.level() == 0));
        assert!(p.tiles.iter().filter(|t| t.level() == 2).count() >= 4 * 8);
    }

    /// A version 2 row with one time factor for every hour.
    fn flat2(factor: f64) -> Value {
        let mut v = flat(factor);
        v["kind"] = json!("hourly");
        v
    }

    /// The compiled-in control delays as a file's `control_delays`, plus `add` seconds.
    pub(crate) fn control_delays_json(table: &ControlDelays, add: f32) -> Value {
        let mut out = serde_json::Map::new();
        for (slot, s) in CONTROL_DELAY_SLOTS.iter().zip(&table.slots) {
            let v = [
                s.signal[0][0],
                s.signal[0][1],
                s.signal[0][2],
                s.signal[1][0],
                s.signal[1][1],
                s.signal[1][2],
                s.signal[2][0],
                s.signal[2][1],
                s.signal[2][2],
                s.stop_sign[0][0],
                s.stop_sign[0][1],
                s.stop_sign[1][0],
                s.stop_sign[1][1],
            ];
            let groups: serde_json::Map<String, Value> = CONTROL_DELAY_GROUPS
                .iter()
                .zip(v)
                // Through the shortest decimal for the `f32`, as a writer would print it.
                .map(|(g, x)| {
                    (
                        (*g).to_owned(),
                        json!((x + add).to_string().parse::<f64>().expect("a number")),
                    )
                })
                .collect();
            out.insert((*slot).to_owned(), Value::Object(groups));
        }
        Value::Object(out)
    }

    /// A one-region version 2 profile: `classes` (tagged) plus every other row kept.
    #[expect(clippy::needless_pass_by_value, reason = "tests build these inline")]
    fn file2(area: Value, taper_m: f64, classes: Value) -> Value {
        let listed: Vec<String> = classes
            .as_object()
            .map(|o| o.keys().cloned().collect())
            .unwrap_or_default();
        let kept: Vec<&str> = Row::ALL
            .iter()
            .map(|r| r.name())
            .filter(|n| !listed.iter().any(|l| l == n))
            .collect();
        json!({
            "format": FORMAT,
            "version": 2,
            "regions": [{
                "name": "test",
                "area": area,
                "taper_m": taper_m,
                "classes": classes,
                "keep_default": kept,
            }],
        })
    }

    #[test]
    fn rows_are_the_classes_then_motorway_ramps() {
        for (i, row) in Row::ALL.iter().enumerate() {
            assert_eq!(row.index(), i);
            assert_eq!(Row::by_name(row.name()), Some(*row));
        }
        assert_eq!(Row::by_name("motorway_ramp"), Some(Row::MotorwayRamp));
        assert_eq!(Row::from(RoadClass::Trunk), Row::Class(RoadClass::Trunk));
        assert_eq!(Row::by_name("ramp"), None);
    }

    #[test]
    fn version_2_rows_are_tagged_and_ramps_must_be_mentioned() {
        let area = rect(0.0, 0.0, 1.0, 1.0);
        let good = file2(area.clone(), 0.0, json!({"primary": flat2(1.25)}));
        let p = parse(&good).expect("valid");
        assert_eq!(p.version(), 2);
        assert!(close(
            p.ratio(RoadClass::Primary, 0.5, 0.5, Some(at(3, 8, 0))),
            0.8
        ));
        // Untagged values are version 1's, not version 2's.
        let v = file2(area.clone(), 0.0, json!({"primary": flat(1.25)}));
        assert!(matches!(parse(&v), Err(SpeedProfileError::Json(_))));
        // An unknown kind (say, a shape curve this build doesn't know) is an error.
        let mut v = good.clone();
        v["regions"][0]["classes"]["primary"]["kind"] = json!("shape");
        let err = parse(&v).expect_err("unknown kind");
        assert!(err.to_string().contains("shape"), "{err}");
        // Unknown keys in a tagged row are still errors.
        let mut v = good.clone();
        v["regions"][0]["classes"]["primary"]["level"] = json!(1.0);
        assert!(matches!(parse(&v), Err(SpeedProfileError::Json(_))));
        // A tagged row in a version 1 file is an error.
        let mut v = good.clone();
        v["version"] = json!(1);
        v["regions"][0]["keep_default"] = json!(
            CLASS_NAMES
                .iter()
                .map(|(_, n)| *n)
                .filter(|n| *n != "primary")
                .collect::<Vec<_>>()
        );
        assert!(matches!(parse(&v), Err(SpeedProfileError::Json(_))));
        // Version 2 must say what motorway ramps get; version 1 can't name them.
        let mut v = good.clone();
        v["regions"][0]["keep_default"] = json!(
            CLASS_NAMES
                .iter()
                .map(|(_, n)| *n)
                .filter(|n| *n != "primary")
                .collect::<Vec<_>>()
        );
        assert_eq!(
            region_problem(&v),
            RegionProblem::ClassMissing(Row::MotorwayRamp)
        );
        let v1 = file(area.clone(), 0.0, json!({"motorway_ramp": flat(1.25)}));
        assert_eq!(
            region_problem(&v1),
            RegionProblem::UnknownClass("motorway_ramp".to_owned())
        );
        let ramp = parse(&file2(area, 0.0, json!({"motorway_ramp": flat2(1.25)}))).expect("valid");
        assert!(close(ramp.ratio(Row::MotorwayRamp, 0.5, 0.5, None), 0.8));
        assert!(close(ramp.ratio(RoadClass::Motorway, 0.5, 0.5, None), 1.0));
        assert!(ramp.profiled[Row::MotorwayRamp.index()]);
        assert!(!ramp.profiled[Row::Class(RoadClass::Motorway).index()]);
    }

    #[test]
    fn version_2_areas_are_tagged() {
        // A grid cell is an intended extension, refused until it is implemented.
        let cell = json!({"type": "Cell", "coordinates": [[[0, 0], [1, 0], [1, 1], [0, 0]]]});
        let v = file2(cell, 0.0, json!({"primary": flat2(1.0)}));
        assert!(matches!(region_problem(&v), RegionProblem::Area(_)));
    }

    /// A row's mean time factor over an hour of the week, by the trapezoid rule over seconds
    /// (exact for a time factor linear between them).
    fn hour_mean_factor(p: &SpeedProfile, row: Row, hour_of_week: u32) -> f64 {
        let start = hour_of_week * 3_600;
        let factor = |s: u32| 1.0 / f64::from(p.ratio(row, 0.5, 0.5, Some(start + s)));
        let inner: f64 = (1..3_600).map(factor).sum();
        (inner + f64::midpoint(factor(0), factor(3_600))) / 3_600.0
    }

    #[test]
    fn version_2_keeps_every_hour_s_mean_time() {
        // Weekdays at 08:00 take twice the default time; every other hour 1, but a slow
        // Saturday evening into Sunday, across the week's wrap.
        let mut class = flat2(1.0);
        class["weekday"][8] = json!(2.0);
        class["weekday"][17] = json!(1.6);
        class["weekday"][18] = json!(1.3);
        class["saturday"][23] = json!(1.5);
        class["sunday"][0] = json!(1.4);
        let p = parse(&file2(
            rect(0.0, 0.0, 1.0, 1.0),
            0.0,
            json!({"primary": class.clone()}),
        ))
        .expect("valid");
        let row = Row::Class(RoadClass::Primary);
        let factor = |h: usize| match h / 24 {
            0 => class["sunday"][h % 24].as_f64().expect("number"),
            6 => class["saturday"][h % 24].as_f64().expect("number"),
            _ => class["weekday"][h % 24].as_f64().expect("number"),
        };
        for h in 0..168u32 {
            let want = factor(h as usize);
            let got = hour_mean_factor(&p, row, h);
            assert!((got / want - 1.0).abs() < 1e-5, "hour {h}: {got} vs {want}");
        }
        // Version 1 interpolates speed and runs fast in the slow hour: the reason for version 2.
        let mut v1 = flat(1.0);
        v1["weekday"][8] = json!(2.0);
        let p1 =
            parse(&file(rect(0.0, 0.0, 1.0, 1.0), 0.0, json!({"primary": v1}))).expect("valid");
        let tuesday_eight = 2 * 24 + 8;
        assert!(hour_mean_factor(&p1, row, tuesday_eight) < 1.9);
        // Never a step anywhere in the week, at the wrap either: second to second, no more
        // than the steepest knot-to-knot slope allows (a knot next to the 08:00 hour
        // overshoots to about 0.75, so the time factor moves by about 1.6 in an hour there).
        let r = |s: u32| p.ratio(row, 0.5, 0.5, Some(s));
        let mut prev = r(0);
        for second in 1..=SECONDS_PER_WEEK {
            let now = r(second);
            assert!(
                (now - prev).abs() < 2e-3,
                "second {second}: {prev} to {now}"
            );
            prev = now;
        }
        assert!((r(0) - r(SECONDS_PER_WEEK - 1)).abs() < 1e-3);
        // Flat hours stay flat.
        let flat = parse(&file2(
            rect(0.0, 0.0, 1.0, 1.0),
            0.0,
            json!({"primary": flat2(1.25)}),
        ))
        .expect("valid");
        for s in (0..SECONDS_PER_WEEK).step_by(997) {
            assert!(close(flat.ratio(row, 0.5, 0.5, Some(s)), 0.8), "{s}");
        }
    }

    #[test]
    fn knots_stay_in_range_next_to_extreme_steps() {
        // Hours alternating between the extremes a file may hold: the exact knots would be
        // far outside the hours' range (and negative), so they are held, and stay positive.
        let hours: [f64; HOURS_PER_WEEK] = core::array::from_fn(|h| {
            if h % 2 == 0 {
                TIME_FACTOR_RANGE.0
            } else {
                TIME_FACTOR_RANGE.1
            }
        });
        let k = time_preserving_knots(&hours);
        let (lo, hi) = (
            TIME_FACTOR_RANGE.0 / KNOT_RANGE,
            TIME_FACTOR_RANGE.1 * KNOT_RANGE,
        );
        assert!(k.iter().all(|x| (lo..=hi).contains(x)), "{k:?}");
        // A gentle week needs no holding: the exact solution, every hour's mean its own.
        let gentle: [f64; HOURS_PER_WEEK] = core::array::from_fn(|h| {
            1.0 + 0.3 * (f64::from(u8::try_from(h % 24).expect("hour")) / 3.0).sin()
        });
        let k = time_preserving_knots(&gentle);
        for h in 0..HOURS_PER_WEEK {
            let mean = (k[(h + 167) % 168] + 6.0 * k[h] + k[(h + 1) % 168]) / 8.0;
            assert!((mean - gentle[h]).abs() < 1e-12, "{h}");
        }
    }

    #[test]
    fn version_2_reads_control_delays() {
        use crate::control_delay::CONTROL_DELAYS;
        let area = rect(0.0, 0.0, 1.0, 1.0);
        let mut v = file2(area.clone(), 20_000.0, json!({"primary": flat2(1.0)}));
        v["regions"][0]["control_delays"] = control_delays_json(&CONTROL_DELAYS, 0.0);
        let p = parse(&v).expect("valid");
        assert!(p.has_control_delays());
        assert_eq!(
            p.regions_with_control_delays().collect::<Vec<_>>(),
            ["test"]
        );
        // The file's delays are the compiled table's to the bit.
        let (table, w) = p.control_delays(0.5, 0.5).expect("inside");
        assert_eq!(table, &CONTROL_DELAYS);
        assert!(close(w, 1.0));
        // Across the taper, a weight below 1; away from it, none.
        let per_km = 1000.0 / METERS_PER_DEGREE;
        let (_, w) = p
            .control_delays(1.0 + 10.0 * per_km, 0.5)
            .expect("in the taper");
        assert!((w - 0.5).abs() < 1e-3, "{w}");
        assert!(p.control_delays(1.0 + 25.0 * per_km, 0.5).is_none());
        // Without the section, no delays anywhere.
        let none = parse(&file2(
            area.clone(),
            20_000.0,
            json!({"primary": flat2(1.0)}),
        ))
        .expect("valid");
        assert!(!none.has_control_delays());
        assert!(none.control_delays(0.5, 0.5).is_none());
        // Every slot and group is needed, and nothing else is allowed.
        let mut missing = v.clone();
        missing["regions"][0]["control_delays"]["night"]
            .as_object_mut()
            .expect("slot")
            .remove("stop_sign_minor_turn");
        assert!(matches!(parse(&missing), Err(SpeedProfileError::Json(_))));
        let mut slot = v.clone();
        slot["regions"][0]["control_delays"]
            .as_object_mut()
            .expect("delays")
            .remove("untimed");
        assert!(matches!(parse(&slot), Err(SpeedProfileError::Json(_))));
        let mut extra = v.clone();
        extra["regions"][0]["control_delays"]["night"]["signal_minor_uturn"] = json!(30);
        assert!(matches!(parse(&extra), Err(SpeedProfileError::Json(_))));
        for bad in [-1.0, MAX_CONTROL_DELAY_S + 1.0] {
            let mut b = v.clone();
            b["regions"][0]["control_delays"]["pm_peak"]["signal_minor_left"] = json!(bad);
            assert_eq!(
                region_problem(&b),
                RegionProblem::ControlDelay {
                    slot: "pm_peak",
                    group: "signal_minor_left",
                    value: bad
                }
            );
        }
        // Version 1 can't carry them.
        let mut v1 = file(area, 0.0, json!({"primary": flat(1.0)}));
        v1["regions"][0]["control_delays"] = control_delays_json(&CONTROL_DELAYS, 0.0);
        assert_eq!(
            region_problem(&v1),
            RegionProblem::NotInVersion1("control_delays")
        );
    }

    #[test]
    fn control_delays_come_from_the_heaviest_region_with_a_table() {
        use crate::control_delay::CONTROL_DELAYS;
        // An inner region without a table, inside an outer one with a table.
        let region = |name: &str, area: Value, delays: Option<f32>| {
            let mut f = file2(area, 50_000.0, json!({"secondary": flat2(1.2)}));
            f["regions"][0]["name"] = json!(name);
            if let Some(add) = delays {
                f["regions"][0]["control_delays"] = control_delays_json(&CONTROL_DELAYS, add);
            }
            f["regions"][0].clone()
        };
        let v = json!({
            "format": FORMAT,
            "version": 2,
            "regions": [
                region("inner", rect(0.4, 0.4, 0.6, 0.6), None),
                region("outer", rect(0.0, 0.0, 1.0, 1.0), Some(2.0)),
            ],
        });
        let p = parse(&v).expect("valid");
        let (table, w) = p.control_delays(0.5, 0.5).expect("the outer region");
        assert!(close(w, 1.0));
        assert!(close(
            table.slots[0].signal[0][0],
            CONTROL_DELAYS.slots[0].signal[0][0] + 2.0
        ));
        assert_eq!(
            p.regions_with_control_delays().collect::<Vec<_>>(),
            ["outer"]
        );
    }
}
