//! Uploads: the JSON a phone sends once per navigation session, and its validation.
//!
//! ```json
//! {
//!   "schema_version": 1,
//!   "routing_release": "2026-11-11",
//!   "speed_rows": [
//!     {"tile": 792230, "district": 6, "class": "primary", "default_kph": 56,
//!      "hour_of_week": 41, "pace_bin": 2, "metres": 1840, "seconds": 162}
//!   ],
//!   "control_rows": [
//!     {"tile": 792230, "district": 6, "control": "signal", "movement": "left",
//!      "hour_of_week": 41, "count": 2, "queued_seconds": 71}
//!   ]
//! }
//! ```
//!
//! `routing_release` names the routing release whose tiles gave the rows' road classes and default
//! speeds (see [`RoutingRelease`]). Nothing else is in an upload: no user or device identifier,
//! no date, and no start or end point. Unknown keys are errors.
//!
//! # Order
//!
//! Rows must be in strictly ascending key order ([`crate::rows`]): sorted, with no key twice.
//! The ingest service stores rows as they come, so an upload in the order the car drove would
//! store that order; requiring one canonical order means the order can never say anything.
//! [`crate::SessionTotals`] produces it by construction.
//!
//! # Validation
//!
//! [`ValidUpload::from_json`] is the ingest service's way in: it reads the schema version first
//! (so a later version is refused as such, not as unknown keys), then the rows one by one,
//! then checks every row ([`SpeedRow::check`], [`ControlRow::check`]) and the order.
//! A [`ValidUpload`] can only come from those checks, and errors name the offending row.

use core::cell::Cell;
use core::fmt;
use core::marker::PhantomData;

use serde::de::{
    DeserializeOwned, DeserializeSeed, Error as _, IgnoredAny, MapAccess, SeqAccess, Visitor,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::date::RoutingRelease;
use crate::rows::{ControlRow, ControlRowProblem, SpeedRow, SpeedRowProblem};

/// The upload schema this build writes and reads.
///
/// A new version is needed whenever what a row means changes: its fields, a bin's bounds,
/// how hours are numbered, or the cells. The plausibility bounds of [`crate::rows`] can change
/// without one, since they decide only what is accepted.
pub const SCHEMA_VERSION: u32 = 1;
/// The most speed rows an upload may have. Provisional: a long day's drive through a few
/// hundred districts makes a few thousand.
pub const MAX_SPEED_ROWS: usize = 20_000;
/// The most control rows an upload may have. Provisional, as [`MAX_SPEED_ROWS`].
pub const MAX_CONTROL_ROWS: usize = 20_000;
/// The largest upload [`ValidUpload::from_json`] reads, in bytes: the most rows, at about
/// 170 bytes a row, with room to spare.
pub const MAX_UPLOAD_BYTES: usize = 8 << 20;

/// A table of rows: speed rows or control rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Table {
    Speed,
    Control,
}

impl Table {
    /// The table's name in messages and object keys.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Speed => "speed",
            Self::Control => "control",
        }
    }
}

impl core::fmt::Display for Table {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.name())
    }
}

/// An upload as sent, not yet checked. See the [module documentation](self).
///
/// Only a [`ValidUpload`] is stored; get one with [`Upload::validate`] or
/// [`ValidUpload::from_json`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Upload {
    pub schema_version: u32,
    pub routing_release: RoutingRelease,
    pub speed_rows: Vec<SpeedRow>,
    pub control_rows: Vec<ControlRow>,
}

/// An upload that passed every check: the schema version is [`SCHEMA_VERSION`], it has rows but
/// not too many, every row passes its check, and each table is in strictly ascending key order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct ValidUpload(Upload);

/// A failure to read or check an upload.
#[derive(Debug, Error)]
pub enum UploadError {
    /// The upload is larger than [`MAX_UPLOAD_BYTES`].
    #[error("read the upload: it is {0} bytes, more than {MAX_UPLOAD_BYTES}")]
    TooLarge(usize),
    /// The JSON doesn't parse, or doesn't have an upload's shape.
    #[error("parse the upload: {0}")]
    Json(#[source] serde_json::Error),
    /// The upload is of a schema version this build doesn't read.
    #[error("read the upload: schema version {0} isn't supported (only {SCHEMA_VERSION})")]
    SchemaVersion(u32),
    /// The upload has no rows: a phone has nothing to send.
    #[error("read the upload: it has no rows")]
    Empty,
    /// A table has more rows than an upload may.
    #[error("read the upload: it has {count} {table} rows, more than {max}")]
    TooManyRows {
        table: Table,
        count: usize,
        max: usize,
    },
    /// A row doesn't parse (an unknown key, a missing one, or a value out of range).
    #[error("parse the upload's {table} row {index}: {source}")]
    RowJson {
        table: Table,
        index: usize,
        #[source]
        source: serde_json::Error,
    },
    /// A speed row fails its check.
    #[error("check the upload's speed row {index}: {problem}")]
    SpeedRow {
        index: usize,
        problem: SpeedRowProblem,
    },
    /// A control row fails its check.
    #[error("check the upload's control row {index}: {problem}")]
    ControlRow {
        index: usize,
        problem: ControlRowProblem,
    },
    /// A row has the same key as the row before it.
    #[error("check the upload's {table} row {index}: its key is row {previous}'s too")]
    DuplicateKey {
        table: Table,
        index: usize,
        previous: usize,
    },
    /// A row's key sorts before the row before it.
    #[error(
        "check the upload's {table} row {index}: its key sorts before row {previous}'s \
         (rows must be in key order)"
    )]
    OutOfOrder {
        table: Table,
        index: usize,
        previous: usize,
    },
}

/// Checks a table's rows, then their order.
fn check_table<R, K: Ord>(
    table: Table,
    rows: &[R],
    key: impl Fn(&R) -> K,
    check: impl Fn(usize, &R) -> Result<(), UploadError>,
) -> Result<(), UploadError> {
    for (index, row) in rows.iter().enumerate() {
        check(index, row)?;
        if let Some(previous) = index.checked_sub(1) {
            match key(&rows[previous]).cmp(&key(row)) {
                core::cmp::Ordering::Less => {}
                core::cmp::Ordering::Equal => {
                    return Err(UploadError::DuplicateKey {
                        table,
                        index,
                        previous,
                    });
                }
                core::cmp::Ordering::Greater => {
                    return Err(UploadError::OutOfOrder {
                        table,
                        index,
                        previous,
                    });
                }
            }
        }
    }
    Ok(())
}

impl Upload {
    /// Checks the upload (see [`ValidUpload`]).
    ///
    /// # Errors
    ///
    /// Names the first problem found, and the row it is in.
    pub fn validate(self) -> Result<ValidUpload, UploadError> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(UploadError::SchemaVersion(self.schema_version));
        }
        if self.speed_rows.is_empty() && self.control_rows.is_empty() {
            return Err(UploadError::Empty);
        }
        for (table, count, max) in [
            (Table::Speed, self.speed_rows.len(), MAX_SPEED_ROWS),
            (Table::Control, self.control_rows.len(), MAX_CONTROL_ROWS),
        ] {
            if count > max {
                return Err(UploadError::TooManyRows { table, count, max });
            }
        }
        check_table(Table::Speed, &self.speed_rows, SpeedRow::key, |index, r| {
            r.check()
                .map_err(|problem| UploadError::SpeedRow { index, problem })
        })?;
        check_table(
            Table::Control,
            &self.control_rows,
            ControlRow::key,
            |index, r| {
                r.check()
                    .map_err(|problem| UploadError::ControlRow { index, problem })
            },
        )?;
        Ok(ValidUpload(self))
    }
}

/// The first key of an upload, read alone.
#[derive(Deserialize)]
struct Header {
    schema_version: u32,
}

/// What went wrong inside a table while reading an upload, which serde's error can't carry.
#[derive(Clone, Copy, Debug)]
enum TableFailure {
    /// A row didn't parse.
    Row { table: Table, index: usize },
    /// A table had more rows than an upload may.
    TooMany { table: Table, count: usize },
}

/// Reads an upload's keys, with each table's rows read by [`RowsSeed`].
///
/// Rows are parsed straight from the JSON, one at a time, so reading never holds more than the
/// most rows an upload may have: an 8 MiB array of anything else costs nothing to refuse.
struct UploadSeed<'a> {
    failure: &'a Cell<Option<TableFailure>>,
}

/// The keys of an upload.
const UPLOAD_KEYS: &[&str] = &[
    "schema_version",
    "routing_release",
    "speed_rows",
    "control_rows",
];

impl<'de> DeserializeSeed<'de> for UploadSeed<'_> {
    type Value = Upload;

    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<Upload, D::Error> {
        d.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for UploadSeed<'_> {
    type Value = Upload;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an upload")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Upload, A::Error> {
        let mut schema_version = None;
        let mut routing_release = None;
        let mut speed_rows = None;
        let mut control_rows = None;
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "schema_version" if schema_version.is_none() => {
                    schema_version = Some(map.next_value()?);
                }
                "routing_release" if routing_release.is_none() => {
                    routing_release = Some(map.next_value()?);
                }
                "speed_rows" if speed_rows.is_none() => {
                    speed_rows = Some(map.next_value_seed(RowsSeed::new(
                        Table::Speed,
                        MAX_SPEED_ROWS,
                        self.failure,
                    ))?);
                }
                "control_rows" if control_rows.is_none() => {
                    control_rows = Some(map.next_value_seed(RowsSeed::new(
                        Table::Control,
                        MAX_CONTROL_ROWS,
                        self.failure,
                    ))?);
                }
                "schema_version" | "routing_release" | "speed_rows" | "control_rows" => {
                    return Err(A::Error::custom(format_args!("duplicate field `{key}`")));
                }
                other => return Err(A::Error::unknown_field(other, UPLOAD_KEYS)),
            }
        }
        Ok(Upload {
            schema_version: schema_version
                .ok_or_else(|| A::Error::missing_field("schema_version"))?,
            routing_release: routing_release
                .ok_or_else(|| A::Error::missing_field("routing_release"))?,
            speed_rows: speed_rows.ok_or_else(|| A::Error::missing_field("speed_rows"))?,
            control_rows: control_rows.ok_or_else(|| A::Error::missing_field("control_rows"))?,
        })
    }
}

/// Reads a table's rows one by one, keeping at most `max`; past that it only counts.
struct RowsSeed<'a, R> {
    table: Table,
    max: usize,
    failure: &'a Cell<Option<TableFailure>>,
    rows: PhantomData<R>,
}

impl<'a, R> RowsSeed<'a, R> {
    const fn new(table: Table, max: usize, failure: &'a Cell<Option<TableFailure>>) -> Self {
        Self {
            table,
            max,
            failure,
            rows: PhantomData,
        }
    }
}

impl<'de, R: DeserializeOwned> DeserializeSeed<'de> for RowsSeed<'_, R> {
    type Value = Vec<R>;

    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<Vec<R>, D::Error> {
        d.deserialize_seq(self)
    }
}

impl<'de, R: DeserializeOwned> Visitor<'de> for RowsSeed<'_, R> {
    type Value = Vec<R>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "an array of {} rows", self.table)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<R>, A::Error> {
        let mut rows = Vec::new();
        while rows.len() < self.max {
            match seq.next_element::<R>() {
                Ok(Some(row)) => rows.push(row),
                Ok(None) => return Ok(rows),
                Err(e) => {
                    self.failure.set(Some(TableFailure::Row {
                        table: self.table,
                        index: rows.len(),
                    }));
                    return Err(e);
                }
            }
        }
        // At the most: count the rest without reading them into anything.
        let mut count = rows.len();
        while seq.next_element::<IgnoredAny>()?.is_some() {
            count += 1;
        }
        if count > self.max {
            self.failure.set(Some(TableFailure::TooMany {
                table: self.table,
                count,
            }));
            return Err(A::Error::custom("too many rows"));
        }
        Ok(rows)
    }
}

impl ValidUpload {
    /// Reads and checks an upload's JSON (see the [module documentation](self)).
    ///
    /// # Errors
    ///
    /// Names the first problem found, and the row it is in.
    ///
    /// # Performance
    ///
    /// Refuses anything over [`MAX_UPLOAD_BYTES`] before parsing; the rest is linear. Rows are
    /// parsed straight into their types, and a table's rows past its maximum are only counted,
    /// so memory stays within the rows an upload may have, whatever the JSON holds.
    pub fn from_json(json: &[u8]) -> Result<Self, UploadError> {
        if json.len() > MAX_UPLOAD_BYTES {
            return Err(UploadError::TooLarge(json.len()));
        }
        let header: Header = serde_json::from_slice(json).map_err(UploadError::Json)?;
        if header.schema_version != SCHEMA_VERSION {
            return Err(UploadError::SchemaVersion(header.schema_version));
        }
        let failure = Cell::new(None);
        let mut deserializer = serde_json::Deserializer::from_slice(json);
        let upload = UploadSeed { failure: &failure }
            .deserialize(&mut deserializer)
            .and_then(|upload| deserializer.end().map(|()| upload))
            .map_err(|source| match failure.take() {
                Some(TableFailure::Row { table, index }) => UploadError::RowJson {
                    table,
                    index,
                    source,
                },
                Some(TableFailure::TooMany { table, count }) => UploadError::TooManyRows {
                    table,
                    count,
                    max: match table {
                        Table::Speed => MAX_SPEED_ROWS,
                        Table::Control => MAX_CONTROL_ROWS,
                    },
                },
                None => UploadError::Json(source),
            })?;
        upload.validate()
    }

    /// The upload as JSON.
    ///
    /// # Errors
    ///
    /// Only if `serde_json` fails to write, which it doesn't for these types.
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    /// The routing release the rows were measured against.
    #[inline]
    #[must_use]
    pub const fn routing_release(&self) -> RoutingRelease {
        self.0.routing_release
    }

    /// The speed rows, in key order.
    #[inline]
    #[must_use]
    pub fn speed_rows(&self) -> &[SpeedRow] {
        &self.0.speed_rows
    }

    /// The control rows, in key order.
    #[inline]
    #[must_use]
    pub fn control_rows(&self) -> &[ControlRow] {
        &self.0.control_rows
    }

    /// The checked upload's parts.
    #[inline]
    #[must_use]
    pub fn into_upload(self) -> Upload {
        self.0
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use proptest::prelude::*;
    use serde_json::json;

    use super::*;
    use crate::keys::{Control, HourOfWeek, Movement, PaceBin};
    use crate::rows::tests::{control_row, seattle_key, speed_row};
    use crate::rows::{ControlKey, MAX_CONTROL_COUNT};

    /// A small valid upload: two speed rows and a control row in Seattle's district 6.
    pub(crate) fn example() -> Upload {
        let k = seattle_key(56, 2);
        let mut slower = k;
        slower.pace_bin = PaceBin::try_new(4).expect("bin");
        Upload {
            schema_version: SCHEMA_VERSION,
            routing_release: "2026-11-11".parse().expect("release"),
            speed_rows: vec![speed_row(k, 1840, 162), speed_row(slower, 420, 75)],
            control_rows: vec![control_row(
                ControlKey {
                    cell: k.cell,
                    control: Control::Signal,
                    movement: Movement::Left,
                    hour_of_week: k.hour_of_week,
                },
                2,
                71,
            )],
        }
    }

    fn json_of(u: &Upload) -> Vec<u8> {
        serde_json::to_vec(u).expect("serializes")
    }

    fn from_value(v: &serde_json::Value) -> Result<ValidUpload, UploadError> {
        ValidUpload::from_json(v.to_string().as_bytes())
    }

    #[test]
    fn the_example_upload() {
        let u = example();
        let valid = ValidUpload::from_json(&json_of(&u)).expect("valid");
        assert_eq!(valid.clone().into_upload(), u);
        assert_eq!(valid.speed_rows().len(), 2);
        assert_eq!(valid.routing_release().to_string(), "2026-11-11");
        insta::assert_json_snapshot!(valid);
        // What the phone writes is what the server reads.
        let json = valid.to_json().expect("serializes");
        assert_eq!(
            ValidUpload::from_json(json.as_bytes()).expect("valid"),
            valid
        );
    }

    #[test]
    fn refuses_other_versions_first() {
        let mut v = serde_json::to_value(example()).expect("serializes");
        v["schema_version"] = json!(2);
        // A later version may have other keys: it is refused for its version, not for them.
        v["new_table"] = json!([]);
        assert!(matches!(from_value(&v), Err(UploadError::SchemaVersion(2))));
        v["schema_version"] = json!(0);
        assert!(matches!(from_value(&v), Err(UploadError::SchemaVersion(0))));
        let mut u = example();
        u.schema_version = 2;
        assert!(matches!(u.validate(), Err(UploadError::SchemaVersion(2))));
        assert!(matches!(
            ValidUpload::from_json(b"{}"),
            Err(UploadError::Json(_))
        ));
        assert!(matches!(
            ValidUpload::from_json(b"not json"),
            Err(UploadError::Json(_))
        ));
    }

    #[test]
    fn refuses_unknown_and_missing_keys() {
        let good = serde_json::to_value(example()).expect("serializes");
        let mut v = good.clone();
        v["device_id"] = json!("abc");
        assert!(matches!(from_value(&v), Err(UploadError::Json(_))));
        for key in ["routing_release", "speed_rows", "control_rows"] {
            let mut v = good.clone();
            v.as_object_mut().expect("object").remove(key);
            assert!(matches!(from_value(&v), Err(UploadError::Json(_))), "{key}");
        }
        let mut v = good.clone();
        v["routing_release"] = json!("routing/2026-11-11");
        let err = from_value(&v).expect_err("not a release");
        assert!(err.to_string().contains("release"), "{err}");
        // A row's problems name the row.
        let mut v = good.clone();
        v["speed_rows"][1]["started_at"] = json!(0);
        assert!(matches!(
            from_value(&v),
            Err(UploadError::RowJson {
                table: Table::Speed,
                index: 1,
                ..
            })
        ));
        let mut v = good;
        v["control_rows"][0]["hour_of_week"] = json!(168);
        let err = from_value(&v).expect_err("out of range");
        assert!(matches!(
            err,
            UploadError::RowJson {
                table: Table::Control,
                index: 0,
                ..
            }
        ));
        assert!(
            err.to_string()
                .starts_with("parse the upload's control row 0: "),
            "{err}"
        );
    }

    #[test]
    fn refuses_empty_large_and_overfull_uploads() {
        let mut u = example();
        u.speed_rows.clear();
        u.control_rows.clear();
        assert!(matches!(u.validate(), Err(UploadError::Empty)));
        // Control rows alone are fine, and speed rows alone.
        let mut u = example();
        u.speed_rows.clear();
        assert!(u.validate().is_ok());
        let mut u = example();
        u.control_rows.clear();
        assert!(u.validate().is_ok());
        assert!(matches!(
            ValidUpload::from_json(&vec![b' '; MAX_UPLOAD_BYTES + 1]),
            Err(UploadError::TooLarge(_))
        ));
        // Too many rows, by count, before anything else about them.
        let mut u = example();
        u.control_rows = vec![u.control_rows[0]; MAX_CONTROL_ROWS + 1];
        assert!(matches!(
            u.clone().validate(),
            Err(UploadError::TooManyRows {
                table: Table::Control,
                count,
                max: MAX_CONTROL_ROWS,
            }) if count == MAX_CONTROL_ROWS + 1
        ));
        assert!(matches!(
            ValidUpload::from_json(&json_of(&u)),
            Err(UploadError::TooManyRows {
                table: Table::Control,
                ..
            })
        ));
        let mut u = example();
        u.speed_rows = vec![u.speed_rows[0]; MAX_SPEED_ROWS + 1];
        assert!(matches!(
            u.validate(),
            Err(UploadError::TooManyRows {
                table: Table::Speed,
                ..
            })
        ));
    }

    #[test]
    fn refuses_junk_tables_without_reading_them_whole() {
        // An array of anything but rows fails at its first element.
        let zeros = format!(
            r#"{{"schema_version": 1, "routing_release": "2026-11-11",
                "speed_rows": [{}], "control_rows": []}}"#,
            vec!["0"; 1 << 20].join(",")
        );
        assert!(zeros.len() < MAX_UPLOAD_BYTES);
        assert!(matches!(
            ValidUpload::from_json(zeros.as_bytes()),
            Err(UploadError::RowJson {
                table: Table::Speed,
                index: 0,
                ..
            })
        ));
        // One huge element is refused as a row, not built as a value.
        let nested = zeros
            .replacen("\"speed_rows\": [", "\"speed_rows\": [[", 1)
            .replacen("], \"control_rows\"", "]], \"control_rows\"", 1);
        assert!(matches!(
            ValidUpload::from_json(nested.as_bytes()),
            Err(UploadError::RowJson { index: 0, .. })
        ));
        // Past the most rows, the rest are only counted, whatever they are.
        let mut v = serde_json::to_value(example()).expect("serializes");
        let row = v["control_rows"][0].clone();
        let mut rows = vec![row; MAX_CONTROL_ROWS];
        rows.extend([json!(0), json!("x"), json!([1, 2])]);
        v["control_rows"] = json!(rows);
        assert!(matches!(
            from_value(&v),
            Err(UploadError::TooManyRows {
                table: Table::Control,
                count,
                max: MAX_CONTROL_ROWS,
            }) if count == MAX_CONTROL_ROWS + 3
        ));
        // Keys twice are refused, as are missing ones.
        let twice = br#"{"schema_version": 1, "routing_release": "2026-11-11",
            "speed_rows": [], "speed_rows": [], "control_rows": []}"#;
        let err = ValidUpload::from_json(twice).expect_err("duplicate");
        assert!(err.to_string().contains("duplicate field"), "{err}");
    }

    #[test]
    fn refuses_implausible_rows() {
        let mut u = example();
        u.speed_rows[1].seconds = 1;
        assert!(matches!(
            ValidUpload::from_json(&json_of(&u)),
            Err(UploadError::SpeedRow {
                index: 1,
                problem: SpeedRowProblem::Pace { .. }
            })
        ));
        let mut u = example();
        u.speed_rows[0].metres = 0;
        let err = u.validate().expect_err("no metres");
        assert_eq!(
            err.to_string(),
            "check the upload's speed row 0: its 0 metres aren't from 1 to 510000"
        );
        let mut u = example();
        u.control_rows[0].count = MAX_CONTROL_COUNT + 1;
        assert!(matches!(
            u.validate(),
            Err(UploadError::ControlRow {
                index: 0,
                problem: ControlRowProblem::Count(_)
            })
        ));
        let mut u = example();
        u.control_rows[0].queued_seconds = 2 * 600 + 1;
        assert!(matches!(
            u.validate(),
            Err(UploadError::ControlRow {
                index: 0,
                problem: ControlRowProblem::QueuedSeconds { .. }
            })
        ));
    }

    #[test]
    fn refuses_duplicates_and_disorder() {
        let mut u = example();
        u.speed_rows.swap(0, 1);
        let err = u.validate().expect_err("out of order");
        assert!(matches!(
            err,
            UploadError::OutOfOrder {
                table: Table::Speed,
                index: 1,
                previous: 0
            }
        ));
        assert_eq!(
            err.to_string(),
            "check the upload's speed row 1: its key sorts before row 0's (rows must be in key \
             order)"
        );
        let mut u = example();
        // Same key, other numbers: still a duplicate.
        let mut again = u.speed_rows[1];
        again.metres += 10;
        again.seconds += 2;
        u.speed_rows.push(again);
        let err = u.validate().expect_err("duplicate");
        assert!(matches!(
            err,
            UploadError::DuplicateKey {
                table: Table::Speed,
                index: 2,
                previous: 1
            }
        ));
        let mut u = example();
        let mut later = u.control_rows[0];
        later.hour_of_week = HourOfWeek::try_new(0).expect("hour");
        u.control_rows.push(later);
        assert!(matches!(
            u.validate(),
            Err(UploadError::OutOfOrder {
                table: Table::Control,
                index: 1,
                ..
            })
        ));
        let mut u = example();
        u.control_rows.push(u.control_rows[0]);
        assert!(matches!(
            u.validate(),
            Err(UploadError::DuplicateKey {
                table: Table::Control,
                ..
            })
        ));
    }

    proptest! {
        #[test]
        fn valid_uploads_round_trip_through_json(
            rows in proptest::collection::btree_map(
                crate::rows::tests::any_speed_key(), (1u32..=5000, 0.0f64..1.0), 1..50),
        ) {
            // Plausible rows from keys: seconds somewhere in the pace bin.
            let speed_rows: Vec<_> = rows.into_iter().map(|(k, (metres, at))| {
                let kph = f64::from(k.default_kph.into_inner());
                let (r_low, r_high) = k.pace_bin.ratio_range();
                let ratio = r_low + at * (r_high.unwrap_or(r_low + 1.0) - r_low);
                let seconds = (ratio * f64::from(metres) * 3.6 / kph).round().clamp(1.0, 7200.0);
                #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "1 to 7200")]
                let seconds = seconds as u32;
                speed_row(k, metres, seconds)
            }).filter(|r| r.check().is_ok()).collect();
            prop_assume!(!speed_rows.is_empty());
            let u = Upload {
                schema_version: SCHEMA_VERSION,
                routing_release: "2026-11-11.2".parse().expect("release"),
                speed_rows,
                control_rows: Vec::new(),
            };
            let valid = u.clone().validate().expect("valid");
            let json = valid.to_json().expect("serializes");
            let back = ValidUpload::from_json(json.as_bytes()).expect("reads back");
            prop_assert_eq!(back.into_upload(), u);
        }
    }
}
