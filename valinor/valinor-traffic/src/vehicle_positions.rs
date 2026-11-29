//! Reads archived GTFS-realtime vehicle positions: the daily Parquet files gtfsrt.io publishes
//! (one row per entity per fetch, with the `VehiclePosition` fields flattened into columns).
//!
//! The archive fetches the feed every 20 seconds, but a vehicle only reports when its AVL
//! updates (about every 16 seconds for King County Metro, often slower), so the same report
//! appears in several fetches. Reports are deduplicated by the vehicle's own `timestamp`.

use std::collections::BTreeMap;
use std::fs::File;
use std::path::Path;

use arrow_array::cast::AsArray;
use arrow_array::types::{Float64Type, Int32Type, Int64Type, UInt32Type};
use arrow_array::{Array, RecordBatch};
use arrow_cast::cast;
use arrow_schema::{ArrowError, DataType};
use parquet::arrow::ProjectionMask;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use parquet::errors::ParquetError;
use thiserror::Error;

/// `VehicleStopStatus.STOPPED_AT`.
const STOPPED_AT: i32 = 1;

/// The columns read, with the type each is cast to.
const COLUMNS: [(&str, DataType); 8] = [
    ("vehicle_id", DataType::Utf8),
    ("trip_id", DataType::Utf8),
    ("start_date", DataType::Utf8),
    ("timestamp", DataType::Int64),
    ("latitude", DataType::Float64),
    ("longitude", DataType::Float64),
    ("current_stop_sequence", DataType::UInt32),
    ("current_status", DataType::Int32),
];

/// Reading vehicle positions failed.
#[derive(Debug, Error)]
pub enum VehiclePositionsError {
    #[error("open {path}: {source}")]
    Open {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("read Parquet: {0}")]
    Parquet(#[from] ParquetError),
    #[error("convert a column: {0}")]
    Arrow(#[from] ArrowError),
    #[error("find column {0}")]
    MissingColumn(&'static str),
}

/// One trip run by one vehicle on one service day: the unit a distance-time curve is made for.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TripInstance {
    pub trip_id: String,
    /// The trip's `start_date` (`YYYYMMDD`), or empty if the feed didn't give one.
    pub start_date: String,
    pub vehicle_id: String,
}

/// A vehicle's report.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Report {
    /// The vehicle's own timestamp, in seconds since the epoch.
    pub timestamp: i64,
    /// Longitude and latitude.
    pub lnglat: (f64, f64),
    /// `current_stop_sequence`, if given.
    pub stop_sequence: Option<u32>,
    /// Whether `current_status` is `STOPPED_AT`.
    pub stopped: bool,
}

/// What reading a file found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReadStats {
    /// Rows in the file.
    pub rows: usize,
    /// Rows without a vehicle, trip, timestamp, or position.
    pub incomplete: usize,
    /// Rows repeating a report already read (same trip instance and timestamp).
    pub duplicates: usize,
}

/// A day's reports, by trip instance, each sorted by time and deduplicated.
#[derive(Clone, Debug, Default)]
pub struct Day {
    pub instances: BTreeMap<TripInstance, Vec<Report>>,
    pub stats: ReadStats,
}

/// A column of a batch, cast to `ty`.
fn column(
    batch: &RecordBatch,
    name: &'static str,
    ty: &DataType,
) -> Result<arrow_array::ArrayRef, VehiclePositionsError> {
    let col = batch
        .column_by_name(name)
        .ok_or(VehiclePositionsError::MissingColumn(name))?;
    Ok(cast(col, ty)?)
}

/// Reads one gtfsrt.io vehicle-positions Parquet file.
///
/// # Errors
///
/// Fails if the file can't be opened or decoded, or lacks one of the columns this reads.
///
/// # Performance
///
/// Reads only the columns it needs, a batch at a time,
/// but holds the whole day's deduplicated reports in memory (tens of megabytes).
pub fn read_day(path: &Path) -> Result<Day, VehiclePositionsError> {
    let file = File::open(path).map_err(|source| VehiclePositionsError::Open {
        path: path.display().to_string(),
        source,
    })?;
    let builder = ParquetRecordBatchReaderBuilder::try_new(file)?;
    let mask = ProjectionMask::columns(
        builder.parquet_schema(),
        COLUMNS.iter().map(|(name, _)| *name),
    );
    let reader = builder.with_projection(mask).build()?;

    let mut day = Day::default();
    for batch in reader {
        let batch = batch?;
        let [vehicle, trip, date, ts, lat, lng, seq, status] = COLUMNS
            .each_ref()
            .map(|(name, ty)| column(&batch, name, ty));
        let (vehicle, trip, date) = (vehicle?, trip?, date?);
        let (vehicle, trip, date) = (
            vehicle.as_string::<i32>(),
            trip.as_string::<i32>(),
            date.as_string::<i32>(),
        );
        let (ts, lat, lng, seq, status) = (ts?, lat?, lng?, seq?, status?);
        let ts = ts.as_primitive::<Int64Type>();
        let lat = lat.as_primitive::<Float64Type>();
        let lng = lng.as_primitive::<Float64Type>();
        let seq = seq.as_primitive::<UInt32Type>();
        let status = status.as_primitive::<Int32Type>();
        for i in 0..batch.num_rows() {
            day.stats.rows += 1;
            if vehicle.is_null(i)
                || trip.is_null(i)
                || ts.is_null(i)
                || lat.is_null(i)
                || lng.is_null(i)
            {
                day.stats.incomplete += 1;
                continue;
            }
            let key = TripInstance {
                trip_id: trip.value(i).to_owned(),
                start_date: if date.is_null(i) {
                    String::new()
                } else {
                    date.value(i).to_owned()
                },
                vehicle_id: vehicle.value(i).to_owned(),
            };
            day.instances.entry(key).or_default().push(Report {
                timestamp: ts.value(i),
                lnglat: (lng.value(i), lat.value(i)),
                stop_sequence: (!seq.is_null(i)).then(|| seq.value(i)),
                stopped: !status.is_null(i) && status.value(i) == STOPPED_AT,
            });
        }
    }
    for reports in day.instances.values_mut() {
        // Stable, so the first fetch of a report is the one kept.
        reports.sort_by_key(|r| r.timestamp);
        let before = reports.len();
        reports.dedup_by_key(|r| r.timestamp);
        day.stats.duplicates += before - reports.len();
    }
    Ok(day)
}

/// One row of a gtfsrt.io file as it is, every field optional, for profiling a feed
/// ([`crate::feed_profile`]) rather than for the pipeline, which reads [`read_day`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RawRow {
    pub vehicle_id: Option<String>,
    pub trip_id: Option<String>,
    pub start_date: Option<String>,
    pub route_id: Option<String>,
    pub stop_id: Option<String>,
    /// The vehicle's own timestamp, in seconds since the epoch.
    pub timestamp: Option<i64>,
    /// When the archive fetched the feed, in seconds since the epoch.
    pub fetch_timestamp: Option<i64>,
    /// Longitude and latitude, if both are given.
    pub lnglat: Option<(f64, f64)>,
    pub stop_sequence: Option<u32>,
    /// `current_status` as sent (0 `INCOMING_AT`, 1 `STOPPED_AT`, 2 `IN_TRANSIT_TO`).
    pub status: Option<i32>,
    /// Meters per second, as the spec says (a feed may not follow it).
    pub speed: Option<f64>,
    pub bearing: Option<f64>,
}

/// A column cast to `ty`, or `None` if the file doesn't have it. Timestamps of any unit are
/// read as whole seconds.
fn optional_column(
    batch: &RecordBatch,
    name: &str,
    ty: &DataType,
) -> Result<Option<arrow_array::ArrayRef>, VehiclePositionsError> {
    let Some(col) = batch.column_by_name(name) else {
        return Ok(None);
    };
    let col = match (col.data_type(), ty) {
        (DataType::Timestamp(_, _), DataType::Int64) => {
            let seconds = cast(
                col,
                &DataType::Timestamp(arrow_schema::TimeUnit::Second, None),
            )?;
            cast(&seconds, ty)?
        }
        _ => cast(col, ty)?,
    };
    Ok(Some(col))
}

/// Reads every row of one gtfsrt.io vehicle-positions file, with whatever of the fields
/// [`RawRow`] has that the file holds.
///
/// # Errors
///
/// Fails if the file can't be opened or decoded, or a column can't be cast.
///
/// # Performance
///
/// Holds every row in memory: a few hundred megabytes for a busy agency's day.
pub fn read_raw(path: &Path) -> Result<Vec<RawRow>, VehiclePositionsError> {
    let file = File::open(path).map_err(|source| VehiclePositionsError::Open {
        path: path.display().to_string(),
        source,
    })?;
    let reader = ParquetRecordBatchReaderBuilder::try_new(file)?.build()?;
    let mut rows = Vec::new();
    for batch in reader {
        let batch = batch?;
        let text = |name| optional_column(&batch, name, &DataType::Utf8);
        let (vehicle, trip, date, route, stop) = (
            text("vehicle_id")?,
            text("trip_id")?,
            text("start_date")?,
            text("route_id")?,
            text("stop_id")?,
        );
        let ts = optional_column(&batch, "timestamp", &DataType::Int64)?;
        let fetch = optional_column(&batch, "fetch_timestamp", &DataType::Int64)?;
        let lat = optional_column(&batch, "latitude", &DataType::Float64)?;
        let lng = optional_column(&batch, "longitude", &DataType::Float64)?;
        let seq = optional_column(&batch, "current_stop_sequence", &DataType::UInt32)?;
        let status = optional_column(&batch, "current_status", &DataType::Int32)?;
        let speed = optional_column(&batch, "speed", &DataType::Float64)?;
        let bearing = optional_column(&batch, "bearing", &DataType::Float64)?;
        let string = |a: &Option<arrow_array::ArrayRef>, i: usize| {
            a.as_ref()
                .map(AsArray::as_string::<i32>)
                .filter(|a| a.is_valid(i))
                .map(|a| a.value(i).to_owned())
        };
        let int64 = |a: &Option<arrow_array::ArrayRef>, i: usize| {
            a.as_ref()
                .map(AsArray::as_primitive::<Int64Type>)
                .filter(|a| a.is_valid(i))
                .map(|a| a.value(i))
        };
        let float = |a: &Option<arrow_array::ArrayRef>, i: usize| {
            a.as_ref()
                .map(AsArray::as_primitive::<Float64Type>)
                .filter(|a| a.is_valid(i))
                .map(|a| a.value(i))
        };
        for i in 0..batch.num_rows() {
            rows.push(RawRow {
                vehicle_id: string(&vehicle, i),
                trip_id: string(&trip, i),
                start_date: string(&date, i),
                route_id: string(&route, i),
                stop_id: string(&stop, i),
                timestamp: int64(&ts, i),
                fetch_timestamp: int64(&fetch, i),
                lnglat: float(&lng, i).zip(float(&lat, i)),
                stop_sequence: seq
                    .as_ref()
                    .map(AsArray::as_primitive::<UInt32Type>)
                    .filter(|a| a.is_valid(i))
                    .map(|a| a.value(i)),
                status: status
                    .as_ref()
                    .map(AsArray::as_primitive::<Int32Type>)
                    .filter(|a| a.is_valid(i))
                    .map(|a| a.value(i)),
                speed: float(&speed, i),
                bearing: float(&bearing, i),
            });
        }
    }
    Ok(rows)
}
