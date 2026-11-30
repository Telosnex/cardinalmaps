//! Reading stored rows from a local mirror of the bucket.
//!
//! The job never talks to storage: it reads a directory laid out exactly as the bucket's object
//! keys (`valinor_trace_report::storage`), which a separate sync keeps up to date:
//!
//! ```text
//! <root>/trace-priors/rows/v{schema}/{speed|control}/week={YYYY-Www}/part-{hex}.parquet
//! ```
//!
//! Every file under `<root>/trace-priors/rows/` must be a part file's key, and of this build's
//! schema version: anything else is an error, so a newer schema's rows, or a file left behind by
//! an interrupted sync, can't be read as if it were rows or silently left out.
//!
//! Part files are streamed batch by batch, each checked as `storage::read_parquet` checks a
//! file (schema, version, every value, every row), so memory doesn't grow with a file's size.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use arrow_array::RecordBatch;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use thiserror::Error;
use valinor_trace_report::storage::{
    self, ObjectKey, ROWS_PREFIX, StorageError, Stored, StoredTable,
};
use valinor_trace_report::{IsoWeek, RoutingRelease, SCHEMA_VERSION};

/// A failure to read the stored rows.
#[derive(Debug, Error)]
pub enum ReadError {
    /// The rows directory isn't there.
    #[error("find the stored rows: {0} isn't a directory")]
    NoRows(PathBuf),
    /// Listing the directory failed.
    #[error("list the stored rows: {0}")]
    List(#[from] walkdir::Error),
    /// A file that isn't a part file's key.
    #[error("list the stored rows: {path} isn't a part file ({reason})")]
    NotAPart { path: PathBuf, reason: String },
    /// A part file of another schema version than this build's.
    #[error(
        "read {key}: its rows are of schema version {version}, and this build reads only \
         version {SCHEMA_VERSION}"
    )]
    UnsupportedSchema { key: String, version: u32 },
    /// A row filed in another week than its file's.
    #[error("read {key}: a row is filed in {found}, not the file's week")]
    WrongWeek { key: String, found: IsoWeek },
    /// Opening a file failed.
    #[error("open {path}: {source}")]
    Open {
        path: PathBuf,
        source: std::io::Error,
    },
    /// Reading a part file failed, or a row in it is bad.
    #[error("read {key}: {source}")]
    Part { key: String, source: StorageError },
}

/// A part file in the mirror.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Part {
    pub key: ObjectKey,
    pub path: PathBuf,
}

/// Every part file under `<root>/trace-priors/rows/`, in key order (by schema version, table,
/// week, and name), so the job always reads them in the same order.
///
/// # Errors
///
/// Fails if the directory is missing or can't be listed, or holds a file that isn't a part
/// file of this build's schema version.
pub fn list_parts(root: &Path) -> Result<Vec<Part>, ReadError> {
    let rows = root.join(ROWS_PREFIX);
    if !rows.is_dir() {
        return Err(ReadError::NoRows(rows));
    }
    let mut parts = Vec::new();
    for entry in walkdir::WalkDir::new(&rows).follow_links(true) {
        let entry = entry?;
        if entry.file_type().is_dir() {
            continue;
        }
        let path = entry.path().to_owned();
        let not_a_part = |reason: &str| ReadError::NotAPart {
            path: path.clone(),
            reason: reason.to_owned(),
        };
        // The key is the path below the root, with `/` between its parts on every platform.
        let relative = path
            .strip_prefix(root)
            .map_err(|_| not_a_part("it isn't under the root"))?;
        let components: Option<Vec<&str>> = relative
            .components()
            .map(|c| c.as_os_str().to_str())
            .collect();
        let key = components
            .ok_or_else(|| not_a_part("its name isn't UTF-8"))?
            .join("/");
        let key: ObjectKey = key.parse().map_err(|e| not_a_part(&format!("{e}")))?;
        if key.schema_version() != SCHEMA_VERSION {
            return Err(ReadError::UnsupportedSchema {
                key: key.to_string(),
                version: key.schema_version(),
            });
        }
        parts.push(Part { key, path });
    }
    parts.sort();
    Ok(parts)
}

/// Whether the job learns from rows measured against a routing release.
///
/// The one place this is decided ("Routing releases" in the design's "Not yet decided"): rows
/// of an older release use that release's road classes and default speeds. For now every release
/// is accepted, and the file's source description counts rows by release, so a policy can be
/// chosen from what the data holds.
#[inline]
#[must_use]
pub const fn accepts_release(release: RoutingRelease) -> bool {
    let _ = release;
    true
}

/// Streams a part file's rows to `each` (each with its week and routing release), every row
/// checked, and returns how many there were.
///
/// # Errors
///
/// Fails if the file isn't its key's table, can't be read, or holds a bad row, or a row of
/// another week than its key's.
pub fn read_part<R: StoredTable>(
    part: &Part,
    mut each: impl FnMut(Stored<R>),
) -> Result<u64, ReadError> {
    let key = || part.key.to_string();
    let wrap = |source: StorageError| ReadError::Part { key: key(), source };
    if part.key.table() != R::TABLE {
        return Err(wrap(StorageError::Schema {
            table: R::TABLE,
            detail: format!("the file holds {} rows", part.key.table()),
        }));
    }
    let file = File::open(&part.path).map_err(|source| ReadError::Open {
        path: part.path.clone(),
        source,
    })?;
    let builder = ParquetRecordBatchReaderBuilder::try_new(file)
        .map_err(|e| wrap(StorageError::Parquet(e)))?;
    // The file's schema carries the schema version; batches read from it may not, so each is
    // given the file's schema (which holds its fields) before it is checked.
    let schema = Arc::clone(builder.schema());
    let reader = builder
        .build()
        .map_err(|e| wrap(StorageError::Parquet(e)))?;
    let mut count = 0;
    for batch in reader {
        let batch: RecordBatch = batch
            .and_then(|b| b.with_schema(Arc::clone(&schema)))
            .map_err(|e| wrap(StorageError::Arrow(e)))?;
        for stored in storage::from_batch::<R>(&batch).map_err(wrap)? {
            if stored.week != part.key.week() {
                return Err(ReadError::WrongWeek {
                    key: key(),
                    found: stored.week,
                });
            }
            count += 1;
            each(stored);
        }
    }
    Ok(count)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::fs;

    use valinor_trace_report::storage::{PartName, Released, write_parquet};
    use valinor_trace_report::{
        Cell, ControlRow, DefaultKph, HourOfWeek, PaceBin, RoadClass, SpeedRow, Table, TileId,
    };

    use super::*;

    /// The routing release test rows are measured against.
    pub(crate) fn release() -> RoutingRelease {
        "2026-11-11".parse().expect("a release")
    }

    /// Writes rows as a part, all of [`release`].
    pub(crate) fn write_part<R: StoredTable>(root: &Path, week: IsoWeek, name: &str, rows: &[R]) {
        let rows: Vec<Released<R>> = rows
            .iter()
            .map(|&row| Released {
                routing_release: release(),
                row,
            })
            .collect();
        write_released(root, week, name, &rows);
    }

    /// Writes rows with their releases as a part.
    pub(crate) fn write_released<R: StoredTable>(
        root: &Path,
        week: IsoWeek,
        name: &str,
        rows: &[Released<R>],
    ) {
        let key = ObjectKey::new(
            R::TABLE,
            week,
            PartName::try_new(name.to_owned()).expect("a name"),
        );
        let path = root.join(key.to_string());
        fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
        let file = write_parquet(week, rows, Vec::new()).expect("writes");
        fs::write(path, file).expect("write");
    }

    fn row(metres: u32) -> SpeedRow {
        SpeedRow {
            cell: Cell::Tile(TileId::try_new(792_230).expect("tile")),
            class: RoadClass::Primary,
            default_kph: DefaultKph::try_new(56).expect("a speed"),
            hour_of_week: HourOfWeek::try_new(41).expect("hour"),
            pace_bin: PaceBin::try_new(6).expect("bin"),
            metres,
            seconds: 7200,
        }
    }

    fn week(text: &str) -> IsoWeek {
        text.parse().expect("week")
    }

    #[test]
    fn lists_and_reads_parts_in_key_order() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        write_part(
            root,
            week("2026-W48"),
            "bbbbbbbbbbbbbbbb",
            &[row(10), row(20)],
        );
        write_part(root, week("2026-W47"), "aaaaaaaaaaaaaaaa", &[row(30)]);
        write_part::<ControlRow>(root, week("2026-W47"), "cccccccccccccccc", &[]);
        let parts = list_parts(root).expect("lists");
        let names: Vec<_> = parts.iter().map(|p| p.key.to_string()).collect();
        assert_eq!(
            names,
            [
                "trace-priors/rows/v1/speed/week=2026-W47/part-aaaaaaaaaaaaaaaa.parquet",
                "trace-priors/rows/v1/speed/week=2026-W48/part-bbbbbbbbbbbbbbbb.parquet",
                "trace-priors/rows/v1/control/week=2026-W47/part-cccccccccccccccc.parquet",
            ]
        );
        let mut metres = Vec::new();
        let n = read_part::<SpeedRow>(&parts[1], |s| {
            assert_eq!(s.routing_release, release());
            metres.push(s.row.metres);
        })
        .expect("reads");
        assert_eq!((n, metres), (2, vec![10, 20]));
        // The wrong table is refused.
        assert!(matches!(
            read_part::<ControlRow>(&parts[0], |_| {}),
            Err(ReadError::Part { .. })
        ));
    }

    #[test]
    fn refuses_what_isn_t_this_build_s_rows() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        assert!(matches!(list_parts(root), Err(ReadError::NoRows(_))));
        write_part(root, week("2026-W48"), "bbbbbbbbbbbbbbbb", &[row(10)]);
        assert_eq!(list_parts(root).expect("lists").len(), 1);
        // A stray file.
        let stray = root.join("trace-priors/rows/v1/speed/week=2026-W48/part-x.parquet.partial");
        fs::write(&stray, b"").expect("write");
        let err = list_parts(root).expect_err("a stray file");
        assert!(matches!(err, ReadError::NotAPart { .. }), "{err}");
        fs::remove_file(&stray).expect("rm");
        // Another schema version.
        let v2 =
            root.join("trace-priors/rows/v2/speed/week=2026-W48/part-0123456789abcdef.parquet");
        fs::create_dir_all(v2.parent().expect("parent")).expect("mkdir");
        fs::write(&v2, b"").expect("write");
        let err = list_parts(root).expect_err("v2");
        assert!(
            matches!(err, ReadError::UnsupportedSchema { version: 2, .. }),
            "{err}"
        );
        assert!(err.to_string().contains("schema version 2"), "{err}");
        fs::remove_file(&v2).expect("rm");
        // A part filed under the wrong week.
        let wrong = root.join(
            ObjectKey::new(
                Table::Speed,
                week("2026-W47"),
                PartName::try_new("dddddddddddddddd".to_owned()).expect("name"),
            )
            .to_string(),
        );
        fs::create_dir_all(wrong.parent().expect("parent")).expect("mkdir");
        fs::write(
            &wrong,
            write_parquet(
                week("2026-W48"),
                &[Released {
                    routing_release: release(),
                    row: row(5),
                }],
                Vec::new(),
            )
            .expect("writes"),
        )
        .expect("write");
        let parts = list_parts(root).expect("lists");
        let part = parts
            .iter()
            .find(|p| p.key.week() == week("2026-W47"))
            .expect("the part");
        assert!(matches!(
            read_part::<SpeedRow>(part, |_| {}),
            Err(ReadError::WrongWeek { .. })
        ));
        // A file that isn't Parquet.
        fs::write(&wrong, b"not parquet").expect("write");
        assert!(matches!(
            read_part::<SpeedRow>(part, |_| {}),
            Err(ReadError::Part { .. })
        ));
    }
}
