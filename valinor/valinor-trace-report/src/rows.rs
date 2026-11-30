//! Rows: what the phone reports and the server stores, one row per key.
//!
//! A [`SpeedRow`] says how much driving happened at what pace; a [`ControlRow`] says how often
//! the car approached a kind of control, and how long it queued there. Each has a key
//! ([`SpeedKey`], [`ControlKey`]), and an upload holds at most one row per key, in the keys'
//! order, which is the canonical order of rows everywhere: by cell (see [`Cell`]'s order),
//! then by the other fields in the order they are declared.
//!
//! # Numbers
//!
//! Metres, seconds, counts, and queued seconds are whole numbers (`u32`).
//! The phone sums exact values and rounds each total once ([`crate::SessionTotals`]):
//! a decimal total of edge lengths could single out which edges were driven, and whole metres
//! and seconds are as precise as the nightly job can use. Whole numbers also make the stored
//! columns exact and their bounds simple. Because each total is rounded, the checks below allow
//! half a unit either way.
//!
//! # Checks
//!
//! Every field is range-checked by its type, so a row can't hold an hour of 168 or a pace bin
//! of 7. [`SpeedRow::check`] and [`ControlRow::check`] check what the types can't:
//! that the numbers are positive, bounded, and agree with each other.
//! The ingest service runs them on every row it receives, and the readers of stored rows run
//! them again, so a row that fails them is never used.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::cell::{Cell, DistrictIndex, TileId};
use crate::keys::{Control, DefaultKph, HourOfWeek, Movement, PaceBin, RoadClass};

/// The most seconds a speed row may hold. Provisional.
///
/// A row is one hour of the week, and a session lasts less than a week, so a session drives at
/// most an hour in a row's key, plus the edge it entered just before the hour ended
/// (edges count in the hour they were entered). Twice an hour is room for that.
pub const MAX_ROW_SECONDS: u32 = 7200;
/// The most metres a speed row may hold: [`MAX_ROW_SECONDS`] at 255 km/h, the fastest default
/// speed a tile can hold (faster drives are censored to the default speed).
pub const MAX_ROW_METRES: u32 = 510_000;
/// The most approaches a control row may count. Provisional: one approach every 7 seconds for
/// [`MAX_ROW_SECONDS`].
pub const MAX_CONTROL_COUNT: u32 = 1000;
/// The longest an approach may queue, in seconds. Provisional: the phone leaves out an edge
/// where the car stands still for over 5 minutes, and a queue creeps forward, so twice that.
pub const MAX_QUEUED_SECONDS_PER_APPROACH: u32 = 600;
/// The most queued seconds a control row may hold, for the same reason as [`MAX_ROW_SECONDS`].
pub const MAX_ROW_QUEUED_SECONDS: u32 = MAX_ROW_SECONDS;
/// The relative slack in [`SpeedRow::check`]'s pace test, beyond rounding.
///
/// Provisional. The phone computes both a drive's pace bin and the row's totals from the same
/// numbers, so only floating-point error separates them; 1% is far more than that, and far less
/// than a pace bin's width (10% and up), so it can't hide a row in the wrong bin.
pub const PACE_TOLERANCE: f64 = 0.01;

/// The key of a speed row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SpeedKey {
    pub cell: Cell,
    pub class: RoadClass,
    pub default_kph: DefaultKph,
    pub hour_of_week: HourOfWeek,
    pub pace_bin: PaceBin,
}

/// How much driving happened at a pace, in a cell, on a class of road, at an hour of the week.
///
/// In JSON, the cell is two fields, `tile` and `district` (left out for a whole tile):
///
/// ```json
/// {"tile": 792230, "district": 6, "class": "primary", "default_kph": 56,
///  "hour_of_week": 41, "pace_bin": 2, "metres": 1840, "seconds": 162}
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "RawSpeedRow", into = "RawSpeedRow")]
pub struct SpeedRow {
    pub cell: Cell,
    pub class: RoadClass,
    pub default_kph: DefaultKph,
    pub hour_of_week: HourOfWeek,
    pub pace_bin: PaceBin,
    /// Distance driven, in whole metres.
    pub metres: u32,
    /// Time spent moving over that distance, in whole seconds, after censoring:
    /// never less than the default travel time, and without time queued at controls.
    pub seconds: u32,
}

/// What is wrong with a speed row.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum SpeedRowProblem {
    /// Metres are 0 or above [`MAX_ROW_METRES`].
    #[error("its {0} metres aren't from 1 to {MAX_ROW_METRES}")]
    Metres(u32),
    /// Seconds are 0 or above [`MAX_ROW_SECONDS`].
    #[error("its {0} seconds aren't from 1 to {MAX_ROW_SECONDS}")]
    Seconds(u32),
    /// The row's pace at its default speed isn't in its pace bin.
    #[error(
        "its {metres} m in {seconds} s isn't a pace in pace bin {pace_bin} \
         at a default speed of {default_kph} km/h"
    )]
    Pace {
        metres: u32,
        seconds: u32,
        pace_bin: PaceBin,
        default_kph: DefaultKph,
    },
}

impl SpeedRow {
    /// The row's key.
    #[inline]
    #[must_use]
    pub const fn key(&self) -> SpeedKey {
        SpeedKey {
            cell: self.cell,
            class: self.class,
            default_kph: self.default_kph,
            hour_of_week: self.hour_of_week,
            pace_bin: self.pace_bin,
        }
    }

    /// Checks that the row's numbers are positive, bounded, and agree with its pace bin.
    ///
    /// The pace test: every drive in the row had a ratio `r` of time over default time in the
    /// pace bin's `[low, high)`, at the row's default speed `v`, so the row's true totals satisfy
    /// `low · metres / v ≤ seconds < high · metres / v`.
    /// The reported totals are rounded, so the test passes if some true totals within half a
    /// metre and half a second of them satisfy it, with [`PACE_TOLERANCE`] of slack.
    ///
    /// # Errors
    ///
    /// Names the first problem found.
    pub fn check(&self) -> Result<(), SpeedRowProblem> {
        if !(1..=MAX_ROW_METRES).contains(&self.metres) {
            return Err(SpeedRowProblem::Metres(self.metres));
        }
        if !(1..=MAX_ROW_SECONDS).contains(&self.seconds) {
            return Err(SpeedRowProblem::Seconds(self.seconds));
        }
        let v = self.default_kph.metres_per_second();
        let (ratio_low, ratio_high) = self.pace_bin.ratio_range();
        let (metres, seconds) = (f64::from(self.metres), f64::from(self.seconds));
        let fastest = ratio_low * (metres - 0.5) / v * (1.0 - PACE_TOLERANCE);
        let slowest = ratio_high.map(|high| high * (metres + 0.5) / v * (1.0 + PACE_TOLERANCE));
        if seconds + 0.5 < fastest || slowest.is_some_and(|slowest| seconds - 0.5 > slowest) {
            return Err(SpeedRowProblem::Pace {
                metres: self.metres,
                seconds: self.seconds,
                pace_bin: self.pace_bin,
                default_kph: self.default_kph,
            });
        }
        Ok(())
    }
}

/// The key of a control row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ControlKey {
    pub cell: Cell,
    pub control: Control,
    pub movement: Movement,
    pub hour_of_week: HourOfWeek,
}

/// How often the car approached a kind of control, in a cell, making a movement, at an hour of
/// the week, and how long it queued.
///
/// In JSON, the cell is two fields, as in [`SpeedRow`]:
///
/// ```json
/// {"tile": 792230, "district": 6, "control": "signal", "movement": "left",
///  "hour_of_week": 41, "count": 2, "queued_seconds": 71}
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "RawControlRow", into = "RawControlRow")]
pub struct ControlRow {
    pub cell: Cell,
    pub control: Control,
    pub movement: Movement,
    pub hour_of_week: HourOfWeek,
    /// Times the car approached such a control.
    pub count: u32,
    /// Time spent below walking pace on the approaches, in whole seconds.
    pub queued_seconds: u32,
}

/// What is wrong with a control row.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum ControlRowProblem {
    /// The count is 0 or above [`MAX_CONTROL_COUNT`].
    #[error("its count of {0} isn't from 1 to {MAX_CONTROL_COUNT}")]
    Count(u32),
    /// More queued seconds than its approaches can hold.
    #[error(
        "its {queued_seconds} queued seconds are more than {count} approaches can hold \
         ({MAX_QUEUED_SECONDS_PER_APPROACH} s each, and {MAX_ROW_QUEUED_SECONDS} s in all)"
    )]
    QueuedSeconds { queued_seconds: u32, count: u32 },
}

impl ControlRow {
    /// The row's key.
    #[inline]
    #[must_use]
    pub const fn key(&self) -> ControlKey {
        ControlKey {
            cell: self.cell,
            control: self.control,
            movement: self.movement,
            hour_of_week: self.hour_of_week,
        }
    }

    /// Checks that the count is positive and bounded, and that the queued seconds fit in it.
    ///
    /// Queued seconds may be 0 (no approach queued). Each approach's queue is at most
    /// [`MAX_QUEUED_SECONDS_PER_APPROACH`], a whole number, so the rounded total is at most
    /// `count` times that, exactly.
    ///
    /// # Errors
    ///
    /// Names the first problem found.
    pub fn check(&self) -> Result<(), ControlRowProblem> {
        if !(1..=MAX_CONTROL_COUNT).contains(&self.count) {
            return Err(ControlRowProblem::Count(self.count));
        }
        // At most 1000 × 600, well inside `u32`.
        let most = (self.count * MAX_QUEUED_SECONDS_PER_APPROACH).min(MAX_ROW_QUEUED_SECONDS);
        if self.queued_seconds > most {
            return Err(ControlRowProblem::QueuedSeconds {
                queued_seconds: self.queued_seconds,
                count: self.count,
            });
        }
        Ok(())
    }
}

const _: () = assert!(
    MAX_CONTROL_COUNT
        .checked_mul(MAX_QUEUED_SECONDS_PER_APPROACH)
        .is_some()
);

/// A speed row as written, with its cell as two fields.
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSpeedRow {
    tile: TileId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    district: Option<DistrictIndex>,
    class: RoadClass,
    default_kph: DefaultKph,
    hour_of_week: HourOfWeek,
    pace_bin: PaceBin,
    metres: u32,
    seconds: u32,
}

impl From<RawSpeedRow> for SpeedRow {
    fn from(r: RawSpeedRow) -> Self {
        Self {
            cell: Cell::new(r.tile, r.district),
            class: r.class,
            default_kph: r.default_kph,
            hour_of_week: r.hour_of_week,
            pace_bin: r.pace_bin,
            metres: r.metres,
            seconds: r.seconds,
        }
    }
}

impl From<SpeedRow> for RawSpeedRow {
    fn from(r: SpeedRow) -> Self {
        Self {
            tile: r.cell.tile(),
            district: r.cell.district(),
            class: r.class,
            default_kph: r.default_kph,
            hour_of_week: r.hour_of_week,
            pace_bin: r.pace_bin,
            metres: r.metres,
            seconds: r.seconds,
        }
    }
}

/// A control row as written, with its cell as two fields.
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawControlRow {
    tile: TileId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    district: Option<DistrictIndex>,
    control: Control,
    movement: Movement,
    hour_of_week: HourOfWeek,
    count: u32,
    queued_seconds: u32,
}

impl From<RawControlRow> for ControlRow {
    fn from(r: RawControlRow) -> Self {
        Self {
            cell: Cell::new(r.tile, r.district),
            control: r.control,
            movement: r.movement,
            hour_of_week: r.hour_of_week,
            count: r.count,
            queued_seconds: r.queued_seconds,
        }
    }
}

impl From<ControlRow> for RawControlRow {
    fn from(r: ControlRow) -> Self {
        Self {
            tile: r.cell.tile(),
            district: r.cell.district(),
            control: r.control,
            movement: r.movement,
            hour_of_week: r.hour_of_week,
            count: r.count,
            queued_seconds: r.queued_seconds,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use proptest::prelude::*;
    use serde_json::json;

    use super::*;
    use crate::cell::tests::any_cell;

    pub(crate) fn any_class() -> impl Strategy<Value = RoadClass> {
        proptest::sample::select(RoadClass::ALL.to_vec())
    }

    pub(crate) fn any_hour() -> impl Strategy<Value = HourOfWeek> {
        (0u8..168).prop_map(|h| HourOfWeek::try_new(h).expect("in range"))
    }

    pub(crate) fn any_speed_key() -> impl Strategy<Value = SpeedKey> {
        (any_cell(), any_class(), 1u8..=255, any_hour(), 0u8..7).prop_map(
            |(cell, class, kph, hour_of_week, pace)| SpeedKey {
                cell,
                class,
                default_kph: DefaultKph::try_new(kph).expect("in range"),
                hour_of_week,
                pace_bin: PaceBin::try_new(pace).expect("in range"),
            },
        )
    }

    pub(crate) fn any_control_key() -> impl Strategy<Value = ControlKey> {
        (
            any_cell(),
            proptest::sample::select(Control::ALL.to_vec()),
            proptest::sample::select(Movement::ALL.to_vec()),
            any_hour(),
        )
            .prop_map(|(cell, control, movement, hour_of_week)| ControlKey {
                cell,
                control,
                movement,
                hour_of_week,
            })
    }

    /// Any speed row, plausible or not.
    pub(crate) fn any_speed_row() -> impl Strategy<Value = SpeedRow> {
        (any_speed_key(), any::<u32>(), any::<u32>())
            .prop_map(|(k, metres, seconds)| speed_row(k, metres, seconds))
    }

    /// Any control row, plausible or not.
    pub(crate) fn any_control_row() -> impl Strategy<Value = ControlRow> {
        (any_control_key(), any::<u32>(), any::<u32>())
            .prop_map(|(k, count, queued)| control_row(k, count, queued))
    }

    pub(crate) const fn speed_row(k: SpeedKey, metres: u32, seconds: u32) -> SpeedRow {
        SpeedRow {
            cell: k.cell,
            class: k.class,
            default_kph: k.default_kph,
            hour_of_week: k.hour_of_week,
            pace_bin: k.pace_bin,
            metres,
            seconds,
        }
    }

    pub(crate) const fn control_row(k: ControlKey, count: u32, queued_seconds: u32) -> ControlRow {
        ControlRow {
            cell: k.cell,
            control: k.control,
            movement: k.movement,
            hour_of_week: k.hour_of_week,
            count,
            queued_seconds,
        }
    }

    /// A primary road in Seattle's district 6, on a Monday at 17:00.
    pub(crate) fn seattle_key(kph: u8, pace: u8) -> SpeedKey {
        SpeedKey {
            cell: Cell::District(
                TileId::try_new(792_230).expect("tile"),
                DistrictIndex::try_new(6).expect("district"),
            ),
            class: RoadClass::Primary,
            default_kph: DefaultKph::try_new(kph).expect("a speed"),
            hour_of_week: HourOfWeek::try_new(24 + 17).expect("hour"),
            pace_bin: PaceBin::try_new(pace).expect("bin"),
        }
    }

    #[test]
    fn rows_in_json() {
        let row = speed_row(seattle_key(56, 2), 1840, 162);
        let v = serde_json::to_value(row).expect("serializes");
        assert_eq!(
            v,
            json!({"tile": 792_230, "district": 6, "class": "primary", "default_kph": 56,
                   "hour_of_week": 41, "pace_bin": 2, "metres": 1840, "seconds": 162})
        );
        assert_eq!(
            serde_json::from_value::<SpeedRow>(v.clone()).ok(),
            Some(row)
        );
        // A whole tile leaves the district out.
        let mut tile_row = row;
        tile_row.cell = Cell::Tile(row.cell.tile());
        let t = serde_json::to_value(tile_row).expect("serializes");
        assert!(t.get("district").is_none());
        assert_eq!(serde_json::from_value::<SpeedRow>(t).ok(), Some(tile_row));
        // Unknown fields, missing fields, and out-of-range values are refused.
        for (field, value) in [
            ("cell", json!(1)),
            ("hour_of_week", json!(168)),
            ("pace_bin", json!(7)),
            ("default_kph", json!(0)),
            ("default_kph", json!(256)),
            ("district", json!(16)),
            ("district", json!(null)),
            ("tile", json!(1_036_800)),
            ("class", json!("motorway_ramp")),
            ("metres", json!(-1)),
            ("seconds", json!(1.5)),
        ] {
            let mut bad = v.clone();
            bad[field] = value;
            if field == "district" && bad[field].is_null() {
                // An explicit null is the same as leaving it out.
                assert!(serde_json::from_value::<SpeedRow>(bad).is_ok());
                continue;
            }
            assert!(serde_json::from_value::<SpeedRow>(bad).is_err(), "{field}");
        }
        let mut missing = v;
        missing.as_object_mut().expect("object").remove("seconds");
        assert!(serde_json::from_value::<SpeedRow>(missing).is_err());

        let c = control_row(
            ControlKey {
                cell: row.cell,
                control: Control::Signal,
                movement: Movement::Left,
                hour_of_week: row.hour_of_week,
            },
            2,
            71,
        );
        let v = serde_json::to_value(c).expect("serializes");
        assert_eq!(
            v,
            json!({"tile": 792_230, "district": 6, "control": "signal", "movement": "left",
                   "hour_of_week": 41, "count": 2, "queued_seconds": 71})
        );
        assert_eq!(serde_json::from_value::<ControlRow>(v).ok(), Some(c));
    }

    #[test]
    fn speed_row_bounds() {
        let k = seattle_key(50, 0);
        // 50 km/h at a ratio of 1 to 1.1: 1000 m takes 72 to 79.2 s.
        assert_eq!(speed_row(k, 0, 1).check(), Err(SpeedRowProblem::Metres(0)));
        assert_eq!(
            speed_row(k, MAX_ROW_METRES + 1, 1).check(),
            Err(SpeedRowProblem::Metres(MAX_ROW_METRES + 1))
        );
        assert_eq!(
            speed_row(k, 1000, 0).check(),
            Err(SpeedRowProblem::Seconds(0))
        );
        assert_eq!(
            speed_row(k, 1000, MAX_ROW_SECONDS + 1).check(),
            Err(SpeedRowProblem::Seconds(MAX_ROW_SECONDS + 1))
        );
        assert_eq!(speed_row(k, 1000, 75).check(), Ok(()));
        // The longest and shortest rows are fine where their pace is: 510 km at 255 km/h is
        // two hours.
        let top = seattle_key(255, 0);
        assert_eq!(
            speed_row(top, MAX_ROW_METRES, MAX_ROW_SECONDS).check(),
            Ok(())
        );
        assert_eq!(
            speed_row(seattle_key(1, 6), 1, MAX_ROW_SECONDS).check(),
            Ok(())
        );
        assert_eq!(speed_row(seattle_key(9, 0), 1, 1).check(), Ok(()));
    }

    /// The smallest and largest whole seconds a speed row of `metres` passes the check with.
    fn passing_seconds(k: SpeedKey, metres: u32) -> Option<(u32, u32)> {
        let pass: Vec<u32> = (1..=MAX_ROW_SECONDS)
            .filter(|&s| speed_row(k, metres, s).check().is_ok())
            .collect();
        Some((*pass.first()?, *pass.last()?))
    }

    #[test]
    fn pace_must_match_the_bin_at_the_default_speed() {
        // 1000 m at 50 km/h, ratio 1 to 1.1: from 72 s to 79.2 s, with half a unit and 1%
        // either way: 999.5 m at 50 km/h, less 1%, is 71.24 s, which 71 s (up to 71.5 s)
        // reaches; 1000.5 m × 1.1, plus 1%, is 80.03 s, which 80 s (from 79.5 s) is under.
        let k = seattle_key(50, 0);
        assert_eq!(passing_seconds(k, 1000), Some((71, 80)));
        assert_eq!(
            speed_row(k, 1000, 70).check(),
            Err(SpeedRowProblem::Pace {
                metres: 1000,
                seconds: 70,
                pace_bin: k.pace_bin,
                default_kph: k.default_kph
            })
        );
        assert!(speed_row(k, 1000, 81).check().is_err());
        // A default speed a bin would have held is now wrong: 1000 m at 59 km/h is 61 s.
        assert!(speed_row(seattle_key(59, 0), 1000, 75).check().is_err());
        // The slowest bin has no upper bound.
        let slow = seattle_key(50, 6);
        assert_eq!(
            passing_seconds(slow, 1000).map(|p| p.1),
            Some(MAX_ROW_SECONDS)
        );
        assert!(
            speed_row(slow, 1000, 355).check().is_err(),
            "5 × 72 s, less rounding and 1%, is 356 s"
        );
        assert!(speed_row(slow, 1000, 356).check().is_ok());
        // 255 km/h.
        let fast = seattle_key(255, 0);
        assert!(
            speed_row(fast, 1000, 14).check().is_ok(),
            "1000 m at 255 km/h is 14.1 s"
        );
        assert!(speed_row(fast, 1000, 13).check().is_err());
        // 1 km/h: a finite upper bound.
        let crawl = seattle_key(1, 0);
        assert!(
            speed_row(crawl, 100, 396).check().is_ok(),
            "1.1 × 100 m at 1 km/h is 396 s"
        );
        assert!(speed_row(crawl, 100, 405).check().is_err());
        // Rounding: 40 m is 39.5 to 40.5 m, and 1 s is 0.5 to 1.5 s: at 255 km/h and up to
        // 1.1 times, 40 m takes 0.56 to 0.63 s, which reaches 0.5 s.
        assert!(speed_row(fast, 40, 1).check().is_ok());
        assert!(
            speed_row(fast, 20, 1).check().is_err(),
            "20.5 m is at most 0.32 s, which rounds to 0"
        );
        assert!(
            speed_row(fast, 200, 1).check().is_err(),
            "199.5 m in 1.5 s is too fast"
        );
        assert_eq!(
            SpeedRowProblem::Pace {
                metres: 1000,
                seconds: 70,
                pace_bin: k.pace_bin,
                default_kph: k.default_kph
            }
            .to_string(),
            "its 1000 m in 70 s isn't a pace in pace bin 0 at a default speed of 50 km/h"
        );
    }

    #[test]
    fn control_row_bounds() {
        let k = ControlKey {
            cell: seattle_key(50, 0).cell,
            control: Control::StopSign,
            movement: Movement::Right,
            hour_of_week: HourOfWeek::try_new(0).expect("hour"),
        };
        assert_eq!(
            control_row(k, 0, 0).check(),
            Err(ControlRowProblem::Count(0))
        );
        assert_eq!(
            control_row(k, MAX_CONTROL_COUNT + 1, 0).check(),
            Err(ControlRowProblem::Count(MAX_CONTROL_COUNT + 1))
        );
        assert_eq!(control_row(k, 1, 0).check(), Ok(()));
        assert_eq!(control_row(k, 1, 600).check(), Ok(()));
        assert_eq!(
            control_row(k, 1, 601).check(),
            Err(ControlRowProblem::QueuedSeconds {
                queued_seconds: 601,
                count: 1
            })
        );
        assert_eq!(control_row(k, 3, 1800).check(), Ok(()));
        assert_eq!(control_row(k, 12, MAX_ROW_QUEUED_SECONDS).check(), Ok(()));
        assert!(
            control_row(k, 13, MAX_ROW_QUEUED_SECONDS + 1)
                .check()
                .is_err()
        );
        assert_eq!(control_row(k, MAX_CONTROL_COUNT, 0).check(), Ok(()));
    }

    #[test]
    fn keys_sort_by_cell_then_fields_in_order() {
        let a = seattle_key(56, 2);
        let mut b = a;
        b.class = RoadClass::Secondary;
        let mut c = a;
        c.cell = Cell::Tile(a.cell.tile());
        let mut d = a;
        d.pace_bin = PaceBin::try_new(3).expect("bin");
        let mut keys = vec![b, d, a, c];
        keys.sort();
        assert_eq!(keys, [c, a, d, b]);
    }

    proptest! {
        #[test]
        fn rows_round_trip_through_json(row in any_speed_row(), control in any_control_row()) {
            let json = serde_json::to_string(&row).expect("serializes");
            prop_assert_eq!(serde_json::from_str::<SpeedRow>(&json).ok(), Some(row));
            let json = serde_json::to_string(&control).expect("serializes");
            prop_assert_eq!(serde_json::from_str::<ControlRow>(&json).ok(), Some(control));
        }
    }
}
