//! How stored rows are laid out: their Arrow schemas, their Parquet files, and the object keys
//! of those files, shared by the ingest service (which writes them) and the nightly job
//! (which reads them all), so the two can't drift apart.
//!
//! # Tables
//!
//! Each table holds its rows' fields and two more: `week`, the ISO week the server filed the
//! row in (`2026-W48`), the only time information stored with a row; and `routing_release`,
//! the routing release of the upload the row came in (`2026-11-11`, see [`RoutingRelease`]),
//! whose tiles gave the row's road class and default speed. A part file may hold rows of
//! several releases. Cells are two columns, `tile` and `district` (null for a whole tile), and
//! names are strings, as in uploads, so a file reads plainly in any Parquet tool:
//!
//! | speed | | control | |
//! |---|---|---|---|
//! | `week` | utf8 | `week` | utf8 |
//! | `routing_release` | utf8 | `routing_release` | utf8 |
//! | `tile` | u32 | `tile` | u32 |
//! | `district` | u8, nullable | `district` | u8, nullable |
//! | `class` | utf8 | `control` | utf8 |
//! | `default_kph` | u8 | `movement` | utf8 |
//! | `hour_of_week` | u8 | `hour_of_week` | u8 |
//! | `pace_bin` | u8 | `count` | u32 |
//! | `metres` | u32 | `queued_seconds` | u32 |
//! | `seconds` | u32 | | |
//!
//! The schema's metadata names the upload schema version the rows follow.
//! Writing checks every row ([`SpeedRow::check`], [`ControlRow::check`]), and so does reading,
//! along with every column's type and every value's range, so a bad row never reaches the job.
//!
//! # Object keys
//!
//! `trace-priors/rows/v{schema}/{speed|control}/week={iso_week}/part-{name}.parquet`
//! ([`ObjectKey`]), where `name` is random hex chosen by the writer ([`PartName`]).
//! A version or a week is a prefix ([`table_prefix`], [`week_prefix`]), so the job lists
//! exactly the rows it can read, and can drop old weeks by prefix.
//!
//! # What a part file must not keep
//!
//! The ingest service stores rows, not uploads. A part file holding one upload's rows alone
//! would keep which rows came from one session (a coarse trace of districts and hours), and its
//! object's own time would time that session. So a writer gathers the rows of many uploads into
//! each part file and writes them sorted by key (as [`write_parquet`] does), so that neither
//! the file nor the order of its rows says which rows arrived together.

use core::fmt;
use core::str::FromStr;
use std::collections::HashMap;
use std::io::Write;
use std::sync::Arc;

use arrow_array::cast::AsArray;
use arrow_array::types::{UInt8Type, UInt32Type};
use arrow_array::{Array, ArrayRef, RecordBatch, StringArray, UInt8Array, UInt32Array};
use arrow_schema::{ArrowError, DataType, Field, Schema, SchemaRef};
use nutype::nutype;
use parquet::arrow::ArrowWriter;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use parquet::basic::{Compression, ZstdLevel};
use parquet::errors::ParquetError;
use parquet::file::properties::WriterProperties;
use parquet::file::reader::ChunkReader;
use thiserror::Error;

use crate::cell::{Cell, DistrictIndex, TileId};
use crate::date::{IsoWeek, RoutingRelease};
use crate::keys::{Control, DefaultKph, HourOfWeek, Movement, PaceBin, RoadClass};
use crate::rows::{ControlRow, ControlRowProblem, SpeedRow, SpeedRowProblem};
use crate::upload::{SCHEMA_VERSION, Table};

/// The prefix of every stored row's object key.
pub const ROWS_PREFIX: &str = "trace-priors/rows";
/// The schema metadata key that names the upload schema version of the rows.
pub const SCHEMA_VERSION_METADATA: &str = "valinor_trace_report.schema_version";

/// A part file's name within its week: 16 to 64 lowercase hex digits, chosen at random by the
/// writer, so that writers never collide and the name says nothing about the rows.
#[nutype(
    validate(predicate = is_part_name),
    derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Display, AsRef)
)]
pub struct PartName(String);

fn is_part_name(name: &str) -> bool {
    (16..=64).contains(&name.len()) && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The key of a part file (see the [module documentation](self)).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObjectKey {
    schema_version: u32,
    table: Table,
    week: IsoWeek,
    part: PartName,
}

/// A text that isn't a part file's object key.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
#[error(
    "read the object key {0:?}: it isn't trace-priors/rows/v{{n}}/{{speed|control}}/week={{YYYY-Www}}/part-{{hex}}.parquet"
)]
pub struct ObjectKeyError(String);

impl ObjectKey {
    /// The key of a new part file of this build's schema version.
    #[must_use]
    pub const fn new(table: Table, week: IsoWeek, part: PartName) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            table,
            week,
            part,
        }
    }

    /// The upload schema version of the file's rows (from its key; listings may hold others).
    #[must_use]
    pub const fn schema_version(&self) -> u32 {
        self.schema_version
    }

    /// The table the file holds rows of.
    #[must_use]
    pub const fn table(&self) -> Table {
        self.table
    }

    /// The week the file's rows were filed in.
    #[must_use]
    pub const fn week(&self) -> IsoWeek {
        self.week
    }

    /// The file's name within its week.
    #[must_use]
    pub const fn part(&self) -> &PartName {
        &self.part
    }
}

impl fmt::Display for ObjectKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{ROWS_PREFIX}/v{}/{}/week={}/part-{}.parquet",
            self.schema_version, self.table, self.week, self.part
        )
    }
}

impl FromStr for ObjectKey {
    type Err = ObjectKeyError;

    fn from_str(key: &str) -> Result<Self, Self::Err> {
        let parse = || -> Option<Self> {
            let rest = key.strip_prefix(ROWS_PREFIX)?.strip_prefix("/v")?;
            let (version, rest) = rest.split_once('/')?;
            // Digits only, no leading zero, as `Display` writes it.
            if version.is_empty()
                || (version.len() > 1 && version.starts_with('0'))
                || !version.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            let schema_version = version.parse().ok()?;
            let (table, rest) = rest.split_once('/')?;
            let table = [Table::Speed, Table::Control]
                .into_iter()
                .find(|t| t.name() == table)?;
            let (week, rest) = rest.strip_prefix("week=")?.split_once('/')?;
            let week = week.parse().ok()?;
            let part = rest.strip_prefix("part-")?.strip_suffix(".parquet")?;
            let part = PartName::try_new(part.to_owned()).ok()?;
            Some(Self {
                schema_version,
                table,
                week,
                part,
            })
        };
        parse().ok_or_else(|| ObjectKeyError(key.to_owned()))
    }
}

/// The prefix of every part file of a table at this build's schema version.
#[must_use]
pub fn table_prefix(table: Table) -> String {
    format!("{ROWS_PREFIX}/v{SCHEMA_VERSION}/{table}/")
}

/// The prefix of every part file of a table in a week, at this build's schema version.
#[must_use]
pub fn week_prefix(table: Table, week: IsoWeek) -> String {
    format!("{}week={week}/", table_prefix(table))
}

/// A row to store: the row, and the routing release of the upload it came in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Released<R> {
    pub routing_release: RoutingRelease,
    pub row: R,
}

/// A stored row: the row, the week it was filed in, and the routing release of the upload it
/// came in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Stored<R> {
    pub week: IsoWeek,
    pub routing_release: RoutingRelease,
    pub row: R,
}

/// What is wrong with a stored row's numbers.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum RowProblem {
    #[error(transparent)]
    Speed(#[from] SpeedRowProblem),
    #[error(transparent)]
    Control(#[from] ControlRowProblem),
}

/// A failure to write or read stored rows.
#[derive(Debug, Error)]
pub enum StorageError {
    /// A row to write, or a row read, fails its check.
    #[error("check the {table} row {index}: {problem}")]
    Row {
        table: Table,
        index: usize,
        problem: RowProblem,
    },
    /// The stored schema isn't the table's.
    #[error("read the stored {table} rows: {detail}")]
    Schema { table: Table, detail: String },
    /// A value read is null where it can't be, or out of its range.
    #[error("read the stored {table} row {index}: its {column} {detail}")]
    Value {
        table: Table,
        index: usize,
        column: &'static str,
        detail: String,
    },
    /// Arrow failed.
    #[error("build or read the rows' Arrow batch: {0}")]
    Arrow(#[from] ArrowError),
    /// Parquet failed.
    #[error("write or read the rows' Parquet file: {0}")]
    Parquet(#[from] ParquetError),
}

/// What only this module does with a table's rows; a private trait, so no one else can
/// implement [`StoredTable`] or call these.
mod sealed {
    use arrow_array::{ArrayRef, RecordBatch};

    use super::StorageError;

    pub trait Sealed: Sized {
        /// The columns after `week` and `routing_release`, in schema order.
        fn columns(rows: &[Self]) -> Vec<ArrayRef>;

        /// The rows of a batch whose schema was checked to be the table's.
        fn rows_of(batch: &RecordBatch) -> Result<Vec<Self>, StorageError>;

        /// The order rows are written in: by key, then by their numbers.
        fn order(a: &Self, b: &Self) -> core::cmp::Ordering;
    }
}

/// A kind of row with a stored table: [`SpeedRow`] or [`ControlRow`].
pub trait StoredTable: sealed::Sealed + Copy {
    /// The table.
    const TABLE: Table;

    /// The table's Arrow schema, `week` and `routing_release` first.
    fn schema() -> SchemaRef;

    /// Checks the row, as uploads are checked.
    ///
    /// # Errors
    ///
    /// Names the problem.
    fn check_row(&self) -> Result<(), RowProblem>;
}

/// The schema of a table: `week`, `routing_release`, then `fields`, with the schema version in
/// its metadata.
fn table_schema(fields: Vec<Field>) -> SchemaRef {
    let mut all = vec![
        Field::new("week", DataType::Utf8, false),
        Field::new("routing_release", DataType::Utf8, false),
    ];
    all.extend(fields);
    Arc::new(Schema::new_with_metadata(
        all,
        HashMap::from([(
            SCHEMA_VERSION_METADATA.to_owned(),
            SCHEMA_VERSION.to_string(),
        )]),
    ))
}

/// The cell's columns, then the rest: the start of both schemas after `week` and
/// `routing_release`.
fn cell_fields() -> [Field; 2] {
    [
        Field::new("tile", DataType::UInt32, false),
        Field::new("district", DataType::UInt8, true),
    ]
}

/// A batch's column by name, of an Arrow type, checked by the schema already.
struct Columns<'a> {
    table: Table,
    batch: &'a RecordBatch,
}

impl<'a> Columns<'a> {
    fn column(&self, name: &str) -> &'a ArrayRef {
        // Present: the schema was checked against the table's before.
        self.batch
            .column_by_name(name)
            .unwrap_or_else(|| unreachable!("the checked schema has {name}"))
    }

    fn u32(&self, name: &str) -> &'a UInt32Array {
        self.column(name).as_primitive::<UInt32Type>()
    }

    fn u8(&self, name: &str) -> &'a UInt8Array {
        self.column(name).as_primitive::<UInt8Type>()
    }

    fn utf8(&self, name: &str) -> &'a StringArray {
        self.column(name).as_string::<i32>()
    }

    fn bad(&self, index: usize, column: &'static str, detail: impl fmt::Display) -> StorageError {
        StorageError::Value {
            table: self.table,
            index,
            column,
            detail: detail.to_string(),
        }
    }

    /// The cell of row `i`.
    fn cell(&self, i: usize) -> Result<Cell, StorageError> {
        let (tiles, districts) = (self.u32("tile"), self.u8("district"));
        let tile = TileId::try_new(tiles.value(i)).map_err(|e| self.bad(i, "tile", e))?;
        let district = if districts.is_null(i) {
            None
        } else {
            Some(
                DistrictIndex::try_new(districts.value(i))
                    .map_err(|e| self.bad(i, "district", e))?,
            )
        };
        Ok(Cell::new(tile, district))
    }

    /// A name column's value of row `i`, by the names of `all`.
    fn named<T: Copy>(
        &self,
        i: usize,
        column: &'static str,
        all: &[T],
        name: impl Fn(T) -> &'static str,
    ) -> Result<T, StorageError> {
        let value = self.utf8(column).value(i);
        all.iter()
            .copied()
            .find(|t| name(*t) == value)
            .ok_or_else(|| {
                self.bad(
                    i,
                    column,
                    format_args!("{value:?} isn't a name it can have"),
                )
            })
    }

    fn hour(&self, i: usize) -> Result<HourOfWeek, StorageError> {
        HourOfWeek::try_new(self.u8("hour_of_week").value(i))
            .map_err(|e| self.bad(i, "hour_of_week", e))
    }
}

impl StoredTable for SpeedRow {
    const TABLE: Table = Table::Speed;

    fn schema() -> SchemaRef {
        let mut fields = cell_fields().to_vec();
        fields.extend([
            Field::new("class", DataType::Utf8, false),
            Field::new("default_kph", DataType::UInt8, false),
            Field::new("hour_of_week", DataType::UInt8, false),
            Field::new("pace_bin", DataType::UInt8, false),
            Field::new("metres", DataType::UInt32, false),
            Field::new("seconds", DataType::UInt32, false),
        ]);
        table_schema(fields)
    }

    fn check_row(&self) -> Result<(), RowProblem> {
        self.check().map_err(RowProblem::from)
    }
}

impl sealed::Sealed for SpeedRow {
    fn order(a: &Self, b: &Self) -> core::cmp::Ordering {
        (a.key(), a.metres, a.seconds).cmp(&(b.key(), b.metres, b.seconds))
    }

    fn columns(rows: &[Self]) -> Vec<ArrayRef> {
        vec![
            Arc::new(UInt32Array::from_iter_values(
                rows.iter().map(|r| r.cell.tile().into_inner()),
            )),
            Arc::new(UInt8Array::from_iter(
                rows.iter()
                    .map(|r| r.cell.district().map(DistrictIndex::into_inner)),
            )),
            Arc::new(StringArray::from_iter_values(
                rows.iter().map(|r| r.class.name()),
            )),
            Arc::new(UInt8Array::from_iter_values(
                rows.iter().map(|r| r.default_kph.into_inner()),
            )),
            Arc::new(UInt8Array::from_iter_values(
                rows.iter().map(|r| r.hour_of_week.into_inner()),
            )),
            Arc::new(UInt8Array::from_iter_values(
                rows.iter().map(|r| r.pace_bin.into_inner()),
            )),
            Arc::new(UInt32Array::from_iter_values(rows.iter().map(|r| r.metres))),
            Arc::new(UInt32Array::from_iter_values(
                rows.iter().map(|r| r.seconds),
            )),
        ]
    }

    fn rows_of(batch: &RecordBatch) -> Result<Vec<Self>, StorageError> {
        let c = Columns {
            table: Self::TABLE,
            batch,
        };
        (0..batch.num_rows())
            .map(|i| {
                Ok(Self {
                    cell: c.cell(i)?,
                    class: c.named(i, "class", &RoadClass::ALL, RoadClass::name)?,
                    default_kph: DefaultKph::try_new(c.u8("default_kph").value(i))
                        .map_err(|e| c.bad(i, "default_kph", e))?,
                    hour_of_week: c.hour(i)?,
                    pace_bin: PaceBin::try_new(c.u8("pace_bin").value(i))
                        .map_err(|e| c.bad(i, "pace_bin", e))?,
                    metres: c.u32("metres").value(i),
                    seconds: c.u32("seconds").value(i),
                })
            })
            .collect()
    }
}

impl StoredTable for ControlRow {
    const TABLE: Table = Table::Control;

    fn schema() -> SchemaRef {
        let mut fields = cell_fields().to_vec();
        fields.extend([
            Field::new("control", DataType::Utf8, false),
            Field::new("movement", DataType::Utf8, false),
            Field::new("hour_of_week", DataType::UInt8, false),
            Field::new("count", DataType::UInt32, false),
            Field::new("queued_seconds", DataType::UInt32, false),
        ]);
        table_schema(fields)
    }

    fn check_row(&self) -> Result<(), RowProblem> {
        self.check().map_err(RowProblem::from)
    }
}

impl sealed::Sealed for ControlRow {
    fn order(a: &Self, b: &Self) -> core::cmp::Ordering {
        (a.key(), a.count, a.queued_seconds).cmp(&(b.key(), b.count, b.queued_seconds))
    }

    fn columns(rows: &[Self]) -> Vec<ArrayRef> {
        vec![
            Arc::new(UInt32Array::from_iter_values(
                rows.iter().map(|r| r.cell.tile().into_inner()),
            )),
            Arc::new(UInt8Array::from_iter(
                rows.iter()
                    .map(|r| r.cell.district().map(DistrictIndex::into_inner)),
            )),
            Arc::new(StringArray::from_iter_values(
                rows.iter().map(|r| r.control.name()),
            )),
            Arc::new(StringArray::from_iter_values(
                rows.iter().map(|r| r.movement.name()),
            )),
            Arc::new(UInt8Array::from_iter_values(
                rows.iter().map(|r| r.hour_of_week.into_inner()),
            )),
            Arc::new(UInt32Array::from_iter_values(rows.iter().map(|r| r.count))),
            Arc::new(UInt32Array::from_iter_values(
                rows.iter().map(|r| r.queued_seconds),
            )),
        ]
    }

    fn rows_of(batch: &RecordBatch) -> Result<Vec<Self>, StorageError> {
        let c = Columns {
            table: Self::TABLE,
            batch,
        };
        (0..batch.num_rows())
            .map(|i| {
                Ok(Self {
                    cell: c.cell(i)?,
                    control: c.named(i, "control", &Control::ALL, Control::name)?,
                    movement: c.named(i, "movement", &Movement::ALL, Movement::name)?,
                    hour_of_week: c.hour(i)?,
                    count: c.u32("count").value(i),
                    queued_seconds: c.u32("queued_seconds").value(i),
                })
            })
            .collect()
    }
}

/// The Arrow schema of the stored speed rows.
#[must_use]
pub fn speed_schema() -> SchemaRef {
    SpeedRow::schema()
}

/// The Arrow schema of the stored control rows.
#[must_use]
pub fn control_schema() -> SchemaRef {
    ControlRow::schema()
}

/// Rows filed in a week, as a batch of their table, after checking every row.
///
/// The rows keep their order; [`write_parquet`] sorts them.
///
/// # Errors
///
/// Fails if a row fails its check (naming it), or if Arrow does.
pub fn to_batch<R: StoredTable>(
    week: IsoWeek,
    rows: &[Released<R>],
) -> Result<RecordBatch, StorageError> {
    for (index, released) in rows.iter().enumerate() {
        released
            .row
            .check_row()
            .map_err(|problem| StorageError::Row {
                table: R::TABLE,
                index,
                problem,
            })?;
    }
    let week = week.to_string();
    let plain: Vec<R> = rows.iter().map(|r| r.row).collect();
    let mut columns: Vec<ArrayRef> = vec![
        Arc::new(StringArray::from_iter_values(
            rows.iter().map(|_| week.as_str()),
        )),
        Arc::new(StringArray::from_iter_values(
            rows.iter().map(|r| r.routing_release.to_string()),
        )),
    ];
    columns.extend(R::columns(&plain));
    Ok(RecordBatch::try_new(R::schema(), columns)?)
}

/// Checks a batch's schema against its table's: the same fields, types, and nullability, in
/// order, and the same schema version in its metadata.
fn check_schema<R: StoredTable>(schema: &Schema) -> Result<(), StorageError> {
    let version = schema.metadata().get(SCHEMA_VERSION_METADATA);
    if version.map(String::as_str) != Some(SCHEMA_VERSION.to_string().as_str()) {
        return Err(StorageError::Schema {
            table: R::TABLE,
            detail: format!("they are of schema version {version:?}, not {SCHEMA_VERSION}"),
        });
    }
    check_fields::<R>(schema)
}

/// Checks a schema's fields against its table's: the same names, types, and nullability, in
/// order.
fn check_fields<R: StoredTable>(schema: &Schema) -> Result<(), StorageError> {
    let expected = R::schema();
    let fail = |detail: String| StorageError::Schema {
        table: R::TABLE,
        detail,
    };
    let names = |s: &Schema| {
        s.fields()
            .iter()
            .map(|f| {
                format!(
                    "{}: {}{}",
                    f.name(),
                    f.data_type(),
                    if f.is_nullable() { "?" } else { "" }
                )
            })
            .collect::<Vec<_>>()
    };
    let (found, want) = (names(schema), names(&expected));
    if found != want {
        return Err(fail(format!(
            "their columns are [{}], not [{}]",
            found.join(", "),
            want.join(", ")
        )));
    }
    Ok(())
}

/// The rows of a batch of their table, each with its week, after checking the schema, every
/// value, and every row.
///
/// # Errors
///
/// Fails if the schema isn't the table's, or a value or a row is bad (naming it).
pub fn from_batch<R: StoredTable>(batch: &RecordBatch) -> Result<Vec<Stored<R>>, StorageError> {
    check_schema::<R>(&batch.schema())?;
    rows_of_batch(batch)
}

/// The rows of a batch whose schema version was checked: its fields, every value, and every row.
fn rows_of_batch<R: StoredTable>(batch: &RecordBatch) -> Result<Vec<Stored<R>>, StorageError> {
    // With the fields checked, only `district` may hold nulls: a `RecordBatch` can't hold a null
    // in a column its schema says can't (Arrow checks that whenever one is built or read).
    check_fields::<R>(&batch.schema())?;
    let rows = R::rows_of(batch)?;
    let weeks = batch.column(0).as_string::<i32>();
    let releases = batch.column(1).as_string::<i32>();
    rows.into_iter()
        .enumerate()
        .map(|(index, row)| {
            let bad = |column, e: crate::date::DateError| StorageError::Value {
                table: R::TABLE,
                index,
                column,
                detail: format!("{e}"),
            };
            let week = weeks.value(index).parse().map_err(|e| bad("week", e))?;
            let routing_release = releases
                .value(index)
                .parse()
                .map_err(|e| bad("routing_release", e))?;
            row.check_row().map_err(|problem| StorageError::Row {
                table: R::TABLE,
                index,
                problem,
            })?;
            Ok(Stored {
                week,
                routing_release,
                row,
            })
        })
        .collect()
}

/// Writes rows filed in a week as a Parquet file of their table, sorted (by key, then by their
/// numbers, then by routing release), with zstd compression, and returns the writer.
///
/// # Errors
///
/// Fails as [`to_batch`] does, or if writing fails.
pub fn write_parquet<R: StoredTable, W: Write + Send>(
    week: IsoWeek,
    rows: &[Released<R>],
    writer: W,
) -> Result<W, StorageError> {
    let mut sorted = rows.to_vec();
    sorted.sort_unstable_by(|a, b| {
        R::order(&a.row, &b.row).then(a.routing_release.cmp(&b.routing_release))
    });
    let batch = to_batch(week, &sorted)?;
    let properties = WriterProperties::builder()
        .set_compression(Compression::ZSTD(ZstdLevel::default()))
        .build();
    let mut parquet = ArrowWriter::try_new(writer, R::schema(), Some(properties))?;
    parquet.write(&batch)?;
    Ok(parquet.into_inner()?)
}

/// Reads a Parquet file of a table's rows, each with its week, checked as [`from_batch`] checks
/// them.
///
/// # Errors
///
/// Fails if the file can't be read, or as [`from_batch`] does.
pub fn read_parquet<R: StoredTable, C: ChunkReader + 'static>(
    reader: C,
) -> Result<Vec<Stored<R>>, StorageError> {
    let builder = ParquetRecordBatchReaderBuilder::try_new(reader)?;
    // The file's schema carries the metadata; the batches read from it may not.
    check_schema::<R>(builder.schema())?;
    let mut rows = Vec::new();
    for batch in builder.build()? {
        rows.extend(rows_of_batch::<R>(&batch?)?);
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;
    use proptest::prelude::*;

    use super::*;
    use crate::rows::tests::{
        any_control_key, any_control_row, any_speed_key, any_speed_row, control_row, speed_row,
    };
    use crate::upload::tests::example;

    fn week() -> IsoWeek {
        "2026-W48".parse().expect("week")
    }

    fn release() -> RoutingRelease {
        "2026-11-11".parse().expect("release")
    }

    /// Rows of the example's release.
    fn released<R: Copy>(rows: &[R]) -> Vec<Released<R>> {
        rows.iter()
            .map(|&row| Released {
                routing_release: release(),
                row,
            })
            .collect()
    }

    fn part() -> PartName {
        PartName::try_new("0123456789abcdef".to_owned()).expect("part")
    }

    /// A schema as one line a field, with its metadata.
    fn describe(schema: &Schema) -> String {
        let mut lines: Vec<String> = schema
            .fields()
            .iter()
            .map(|f| {
                format!(
                    "{}: {}{}",
                    f.name(),
                    f.data_type(),
                    if f.is_nullable() { " (nullable)" } else { "" }
                )
            })
            .collect();
        let mut metadata: Vec<_> = schema.metadata().iter().collect();
        metadata.sort();
        lines.extend(
            metadata
                .into_iter()
                .map(|(k, v)| format!("metadata {k} = {v}")),
        );
        lines.join("\n")
    }

    #[test]
    fn schemas() {
        insta::assert_snapshot!("speed_schema", describe(&speed_schema()));
        insta::assert_snapshot!("control_schema", describe(&control_schema()));
    }

    #[test]
    fn object_keys() {
        let key = ObjectKey::new(Table::Speed, week(), part());
        let text = key.to_string();
        assert_eq!(
            text,
            "trace-priors/rows/v1/speed/week=2026-W48/part-0123456789abcdef.parquet"
        );
        assert_eq!(text.parse(), Ok(key.clone()));
        assert!(text.starts_with(&week_prefix(Table::Speed, week())));
        assert!(text.starts_with(&table_prefix(Table::Speed)));
        assert_eq!(
            week_prefix(Table::Control, week()),
            "trace-priors/rows/v1/control/week=2026-W48/"
        );
        // Another version's key reads, for listings, and says so.
        let v2: ObjectKey =
            "trace-priors/rows/v2/control/week=2027-W01/part-ffffffffffffffff.parquet"
                .parse()
                .expect("a key");
        assert_eq!((v2.schema_version(), v2.table()), (2, Table::Control));
        for bad in [
            "trace-priors/rows/v01/speed/week=2026-W48/part-0123456789abcdef.parquet",
            "trace-priors/rows/v/speed/week=2026-W48/part-0123456789abcdef.parquet",
            "trace-priors/rows/v1/speeds/week=2026-W48/part-0123456789abcdef.parquet",
            "trace-priors/rows/v1/speed/week=2026-W54/part-0123456789abcdef.parquet",
            "trace-priors/rows/v1/speed/week=2026-W48/part-0123456789ABCDEF.parquet",
            "trace-priors/rows/v1/speed/week=2026-W48/part-0123.parquet",
            "trace-priors/rows/v1/speed/week=2026-W48/part-0123456789abcdef.csv",
            "trace-priors/rows/v1/speed/week=2026-W48/x/part-0123456789abcdef.parquet",
            "rows/v1/speed/week=2026-W48/part-0123456789abcdef.parquet",
        ] {
            assert_eq!(
                bad.parse::<ObjectKey>(),
                Err(ObjectKeyError(bad.to_owned())),
                "{bad}"
            );
        }
        assert!(PartName::try_new("a".repeat(64)).is_ok());
        assert!(PartName::try_new("a".repeat(65)).is_err());
        assert!(PartName::try_new("a".repeat(15)).is_err());
        assert!(PartName::try_new("../../etc/passwd".to_owned()).is_err());
    }

    #[test]
    fn writes_sorted_and_reads_back() {
        let u = example();
        let mut rows = u.speed_rows.clone();
        rows.reverse();
        let file = write_parquet(week(), &released(&rows), Vec::new()).expect("writes");
        let back: Vec<Stored<SpeedRow>> = read_parquet(Bytes::from(file)).expect("reads");
        assert_eq!(
            back,
            u.speed_rows
                .iter()
                .map(|&row| Stored {
                    week: week(),
                    routing_release: release(),
                    row,
                })
                .collect::<Vec<_>>()
        );
        let file = write_parquet(week(), &released(&u.control_rows), Vec::new()).expect("writes");
        let back: Vec<Stored<ControlRow>> = read_parquet(Bytes::from(file)).expect("reads");
        assert_eq!(back.len(), 1);
        // The wrong table's file is refused by its schema.
        let file = write_parquet(week(), &released(&u.control_rows), Vec::new()).expect("writes");
        assert!(matches!(
            read_parquet::<SpeedRow, _>(Bytes::from(file)),
            Err(StorageError::Schema {
                table: Table::Speed,
                ..
            })
        ));
        // An empty file is fine.
        let file = write_parquet::<SpeedRow, _>(week(), &[], Vec::new()).expect("writes");
        assert!(
            read_parquet::<SpeedRow, _>(Bytes::from(file))
                .expect("reads")
                .is_empty()
        );
    }

    #[test]
    fn rows_keep_their_routing_releases() {
        // The same row from two releases is two rows, sorted by release after the row.
        let row = example().speed_rows[0];
        let later: RoutingRelease = "2026-11-11.1".parse().expect("release");
        let rows = [
            Released {
                routing_release: later,
                row,
            },
            Released {
                routing_release: release(),
                row,
            },
        ];
        let file = write_parquet(week(), &rows, Vec::new()).expect("writes");
        let back: Vec<Stored<SpeedRow>> = read_parquet(Bytes::from(file)).expect("reads");
        let releases: Vec<_> = back.iter().map(|s| s.routing_release).collect();
        assert_eq!(releases, [release(), later]);
        assert!(back.iter().all(|s| s.row == row && s.week == week()));
        // A value that isn't a release is refused on reading.
        let batch = with_column(
            "routing_release",
            Arc::new(StringArray::from(vec!["2026-11-11", "routing/2026-11-11"])),
            false,
        );
        assert!(matches!(
            from_batch::<SpeedRow>(&batch),
            Err(StorageError::Value {
                index: 1,
                column: "routing_release",
                ..
            })
        ));
    }

    #[test]
    fn refuses_implausible_rows_both_ways() {
        let mut rows = example().speed_rows;
        rows[1].seconds = 1;
        assert!(matches!(
            to_batch(week(), &released(&rows)),
            Err(StorageError::Row {
                table: Table::Speed,
                index: 1,
                problem: RowProblem::Speed(SpeedRowProblem::Pace { .. })
            })
        ));
        // A batch built around the checks is refused on reading.
        let mut columns = vec![
            Arc::new(StringArray::from(vec!["2026-W48"; 2])) as ArrayRef,
            Arc::new(StringArray::from(vec!["2026-11-11"; 2])) as ArrayRef,
        ];
        columns.extend(<SpeedRow as sealed::Sealed>::columns(&rows));
        let batch = RecordBatch::try_new(speed_schema(), columns).expect("a batch");
        assert!(matches!(
            from_batch::<SpeedRow>(&batch),
            Err(StorageError::Row { index: 1, .. })
        ));
    }

    /// The good example batch, with one column swapped for another.
    fn with_column(name: &str, column: ArrayRef, nullable: bool) -> RecordBatch {
        let rows = example().speed_rows;
        let batch = to_batch(week(), &released(&rows)).expect("a batch");
        let schema = batch.schema();
        let index = schema.index_of(name).expect("a column");
        let mut fields: Vec<Field> = schema.fields().iter().map(|f| f.as_ref().clone()).collect();
        fields[index] = Field::new(name, column.data_type().clone(), nullable);
        let mut columns = batch.columns().to_vec();
        columns[index] = column;
        RecordBatch::try_new(
            Arc::new(Schema::new_with_metadata(fields, schema.metadata().clone())),
            columns,
        )
        .expect("a batch")
    }

    #[test]
    fn refuses_bad_values_and_schemas() {
        let bad =
            |name, column: ArrayRef| from_batch::<SpeedRow>(&with_column(name, column, false));
        assert!(matches!(
            bad("hour_of_week", Arc::new(UInt8Array::from(vec![41, 168]))),
            Err(StorageError::Value {
                index: 1,
                column: "hour_of_week",
                ..
            })
        ));
        assert!(matches!(
            bad(
                "tile",
                Arc::new(UInt32Array::from(vec![792_230, 1_036_800]))
            ),
            Err(StorageError::Value { column: "tile", .. })
        ));
        assert!(matches!(
            bad(
                "class",
                Arc::new(StringArray::from(vec!["primary", "Primary"]))
            ),
            Err(StorageError::Value {
                index: 1,
                column: "class",
                ..
            })
        ));
        assert!(matches!(
            bad(
                "week",
                Arc::new(StringArray::from(vec!["2026-W48", "2026-48"]))
            ),
            Err(StorageError::Value {
                index: 1,
                column: "week",
                ..
            })
        ));
        assert!(matches!(
            bad("pace_bin", Arc::new(UInt8Array::from(vec![2, 7]))),
            Err(StorageError::Value {
                column: "pace_bin",
                ..
            })
        ));
        // A district column that can't be null isn't the table's.
        assert!(matches!(
            bad("district", Arc::new(UInt8Array::from(vec![6, 6]))),
            Err(StorageError::Schema { .. })
        ));
        // A district column that can be null reads, and an out-of-range district is refused.
        let nullable =
            |column: ArrayRef| from_batch::<SpeedRow>(&with_column("district", column, true));
        assert!(matches!(
            nullable(Arc::new(UInt8Array::from(vec![Some(6), Some(16)]))),
            Err(StorageError::Value {
                column: "district",
                ..
            })
        ));
        assert!(nullable(Arc::new(UInt8Array::from(vec![Some(6), None]))).is_ok());
        // Other types, and nulls where the table has none.
        assert!(matches!(
            bad("metres", Arc::new(UInt8Array::from(vec![1, 2]))),
            Err(StorageError::Schema { .. })
        ));
        assert!(matches!(
            from_batch::<SpeedRow>(&with_column(
                "seconds",
                Arc::new(UInt32Array::from(vec![Some(162), None])),
                true
            )),
            Err(StorageError::Schema { .. })
        ));
        // The schema version in the metadata must be this build's.
        let batch = to_batch(week(), &released(&example().speed_rows)).expect("a batch");
        let schema = Schema::new(batch.schema().fields().clone());
        let stripped =
            RecordBatch::try_new(Arc::new(schema), batch.columns().to_vec()).expect("a batch");
        let err = from_batch::<SpeedRow>(&stripped).expect_err("no version");
        assert!(err.to_string().contains("schema version"), "{err}");
    }

    proptest! {
        #[test]
        fn batches_round_trip(
            speed in proptest::collection::vec(any_speed_row(), 0..40),
            control in proptest::collection::vec(any_control_row(), 0..40),
        ) {
            // Only plausible rows are stored.
            let speed: Vec<_> = speed.into_iter().filter(|r| r.check().is_ok()).collect();
            let control: Vec<_> = control.into_iter().filter(|r| r.check().is_ok()).collect();
            let back =
                from_batch::<SpeedRow>(&to_batch(week(), &released(&speed)).expect("a batch"))
                    .expect("reads");
            prop_assert_eq!(back.iter().map(|s| s.row).collect::<Vec<_>>(), speed);
            prop_assert!(back.iter().all(|s| s.week == week() && s.routing_release == release()));
            let back =
                from_batch::<ControlRow>(&to_batch(week(), &released(&control)).expect("a batch"))
                    .expect("reads");
            prop_assert_eq!(back.iter().map(|s| s.row).collect::<Vec<_>>(), control);
        }

        #[test]
        fn parquet_round_trips_sorted(
            keys in proptest::collection::vec((any_speed_key(), 1u32..=1000), 0..40),
            controls in proptest::collection::vec(
                (any_control_key(), 1u32..=50, 0u32..=600), 0..40),
            year in 1970u16..=9999,
            w in 1u8..=52,
        ) {
            let week = IsoWeek::new(year, w).expect("every year has 52 weeks");
            // Rows at the slowest pace bin with plenty of time are plausible at most speeds.
            let speed: Vec<SpeedRow> = keys
                .into_iter()
                .map(|(mut k, metres)| {
                    k.pace_bin = PaceBin::try_new(6).expect("bin");
                    speed_row(k, metres, 7200)
                })
                .filter(|r| r.check().is_ok())
                .collect();
            let control: Vec<ControlRow> = controls
                .into_iter()
                .map(|(k, count, q)| control_row(k, count, q))
                .collect();
            let mut sorted = speed.clone();
            sorted.sort_by(<SpeedRow as sealed::Sealed>::order);
            let file = write_parquet(week, &released(&speed), Vec::new()).expect("writes");
            let back: Vec<Stored<SpeedRow>> = read_parquet(Bytes::from(file)).expect("reads");
            prop_assert_eq!(back.iter().map(|s| s.row).collect::<Vec<_>>(), sorted);
            prop_assert!(back.iter().all(|s| s.week == week));
            let mut sorted = control.clone();
            sorted.sort_by(<ControlRow as sealed::Sealed>::order);
            let file = write_parquet(week, &released(&control), Vec::new()).expect("writes");
            let back: Vec<Stored<ControlRow>> = read_parquet(Bytes::from(file)).expect("reads");
            prop_assert_eq!(back.iter().map(|s| s.row).collect::<Vec<_>>(), sorted);
        }

        #[test]
        fn object_keys_round_trip(
            table in proptest::sample::select(vec![Table::Speed, Table::Control]),
            year in 1970u16..=9999,
            w in 1u8..=52,
            part in "[0-9a-f]{16,64}",
        ) {
            let key = ObjectKey::new(
                table,
                IsoWeek::new(year, w).expect("week"),
                PartName::try_new(part).expect("part"),
            );
            prop_assert_eq!(key.to_string().parse::<ObjectKey>(), Ok(key));
        }
    }
}
