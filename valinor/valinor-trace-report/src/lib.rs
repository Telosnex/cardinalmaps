//! What a phone reports about its driving, for traffic priors learned from users' traces
//! (see `docs/traffic-priors-from-traces.md`), and how the server stores it.
//!
//! The phone, the ingest service, the nightly job, and costing all meet here,
//! so that none of them can disagree with another about a cell, a bin, or an hour:
//!
//! - [`cell`]: the areas rows are reported under (0.25° tiles and their 4 × 4 districts),
//!   and the coarser regions that share a weekly curve.
//! - [`keys`]: the other parts of a row's key (road class, default speed, hour of week,
//!   pace bin, control, and movement) and the periods derived from the hour.
//! - [`rows`]: speed rows and control rows, with the checks every stored row passes.
//! - [`drive`] and [`session`]: what the phone adds up during a navigation session,
//!   with the censoring and the choice of cell applied in one place. Only ordinary roads
//!   (`use` road or service road) are reported; motorway ramps, turn channels, ferries, and
//!   the rest are not (see "Which edges are reported" in [`drive`]).
//! - [`upload`]: the JSON the phone sends, and the validation the ingest service runs on it.
//! - [`date`]: calendar dates, routing release names, and ISO weeks.
//! - `storage` (with the `arrow` feature): the Arrow schemas, Parquet files, and object keys of
//!   stored rows, shared by the ingest service and the nightly job.
//!
//! # What is never here
//!
//! A row names a district at its finest, and an upload carries no user or device
//! identifier, no date, no start or end point, and no order between its rows.
//! The types make it hard to send more: rows can only be keyed by what is listed above,
//! and an upload's rows are always in one canonical order.
//!
//! # Provisional constants
//!
//! The design leaves many numbers as first guesses (bins, bounds, the curve region).
//! Each is a named constant or a single function, documented as provisional,
//! so that changing one is a change in one place (and, where it changes what rows mean,
//! a new [`upload::SCHEMA_VERSION`]).

pub mod cell;
pub mod date;
pub mod drive;
pub mod keys;
pub mod rows;
pub mod session;
#[cfg(feature = "arrow")]
pub mod storage;
pub mod upload;

pub use cell::{Bounds, Cell, CellSize, CoordinateError, CurveRegion, DistrictIndex, TileId};
pub use date::{CalendarDate, IsoWeek, RoutingRelease};
#[cfg(feature = "valhalla-graphtile")]
pub use drive::reportable_class;
pub use drive::{
    ClassCoverage, ControlApproach, ControlCoverage, DriveError, EdgeDrive, Pace,
    control_reporting_cell, reporting_cell,
};
pub use keys::{
    ClassGroup, Control, DefaultKph, HourOfWeek, Movement, PaceBin, Period, RoadClass, Weekday,
};
pub use rows::{ControlKey, ControlRow, ControlRowProblem, SpeedKey, SpeedRow, SpeedRowProblem};
pub use session::SessionTotals;
pub use upload::{SCHEMA_VERSION, Table, Upload, UploadError, ValidUpload};
