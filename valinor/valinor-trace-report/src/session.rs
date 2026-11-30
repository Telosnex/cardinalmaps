//! The phone's running totals for one navigation session, and the upload made from them.

use std::collections::BTreeMap;

use crate::date::RoutingRelease;
use crate::drive::{ControlApproach, DriveError, EdgeDrive, Pace};
use crate::rows::{ControlKey, ControlRow, SpeedKey, SpeedRow};
use crate::upload::{SCHEMA_VERSION, Upload, UploadError, ValidUpload};

/// A speed key's totals: exact until the upload rounds them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct SpeedSums {
    metres: f64,
    seconds: f64,
}

/// A control key's totals.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct ControlSums {
    count: u32,
    queued_seconds: f64,
}

/// The totals of one navigation session, keyed by row key, and the only way the phone makes an
/// upload.
///
/// Each drive is censored as it is added ([`Pace::censored`]), and each key holds one running
/// total, so an upload can't have two rows with the same key, and its rows come out in key
/// order, which says nothing about the order of the drive.
///
/// ```
/// use core::num::NonZeroU8;
/// use valinor_trace_report::{
///     Cell, CellSize, EdgeDrive, HourOfWeek, RoadClass, SessionTotals, Weekday,
/// };
///
/// let mut totals = SessionTotals::new();
/// totals.add_drive(EdgeDrive {
///     cell: Cell::containing(-122.33, 47.6, CellSize::District)?,
///     class: RoadClass::Primary,
///     default_kph: NonZeroU8::new(56).expect("nonzero"),
///     hour_of_week: HourOfWeek::from_day_hour(Weekday::Monday, 17).expect("an hour"),
///     metres: 412.5,
///     moving_seconds: 41.0,
/// })?;
/// let upload = totals.finish("2026-11-11".parse()?)?;
/// assert_eq!(upload.speed_rows().len(), 1);
/// # Ok::<(), Box<dyn core::error::Error>>(())
/// ```
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionTotals {
    speed: BTreeMap<SpeedKey, SpeedSums>,
    control: BTreeMap<ControlKey, ControlSums>,
}

/// A total rounded to a whole number, saturating far above any bound a row is checked against.
#[inline]
fn whole(total: f64) -> u32 {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "totals are non-negative; float to int casts saturate, and the row checks \
                  refuse anything near u32::MAX"
    )]
    let whole = total.round() as u32;
    whole
}

impl SessionTotals {
    /// No driving yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether nothing has been added.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.speed.is_empty() && self.control.is_empty()
    }

    /// Adds a drive along an edge, censored.
    ///
    /// # Errors
    ///
    /// Fails, adding nothing, if the drive's distance or time isn't a positive number within a
    /// row's bounds.
    pub fn add_drive(&mut self, drive: EdgeDrive) -> Result<(), DriveError> {
        let pace = Pace::censored(drive.metres, drive.moving_seconds, drive.default_kph)?;
        let key = SpeedKey {
            cell: drive.cell,
            class: drive.class,
            default_kph: drive.default_speed(),
            hour_of_week: drive.hour_of_week,
            pace_bin: pace.bin,
        };
        let sums = self.speed.entry(key).or_default();
        sums.metres += drive.metres;
        sums.seconds += pace.seconds;
        Ok(())
    }

    /// Adds an approach to a control.
    ///
    /// # Errors
    ///
    /// Fails, adding nothing, if the queue isn't a number of seconds from 0 to
    /// [`crate::rows::MAX_QUEUED_SECONDS_PER_APPROACH`].
    pub fn add_approach(&mut self, approach: ControlApproach) -> Result<(), DriveError> {
        approach.check()?;
        let key = ControlKey {
            cell: approach.cell,
            control: approach.control,
            movement: approach.movement,
            hour_of_week: approach.hour_of_week,
        };
        let sums = self.control.entry(key).or_default();
        sums.count = sums.count.saturating_add(1);
        sums.queued_seconds += approach.queued_seconds;
        Ok(())
    }

    /// The session's upload: every key's totals rounded to whole metres and seconds, in key
    /// order, checked as the ingest service checks it.
    ///
    /// A speed key whose distance or time rounds to 0 is left out: it holds less than half a
    /// metre or half a second of driving, which tells the nightly job nothing.
    ///
    /// # Errors
    ///
    /// Fails if the upload wouldn't pass the ingest service's checks
    /// ([`Upload::validate`]): with no rows, too many, or a row beyond a bound (more than a
    /// row's hour of driving in one key, say). The phone then has nothing it can send.
    pub fn finish(self, routing_release: RoutingRelease) -> Result<ValidUpload, UploadError> {
        let speed_rows = self
            .speed
            .into_iter()
            .map(|(k, sums)| SpeedRow {
                cell: k.cell,
                class: k.class,
                default_kph: k.default_kph,
                hour_of_week: k.hour_of_week,
                pace_bin: k.pace_bin,
                metres: whole(sums.metres),
                seconds: whole(sums.seconds),
            })
            .filter(|r| r.metres > 0 && r.seconds > 0)
            .collect();
        let control_rows = self
            .control
            .into_iter()
            .map(|(k, sums)| ControlRow {
                cell: k.cell,
                control: k.control,
                movement: k.movement,
                hour_of_week: k.hour_of_week,
                count: sums.count,
                queued_seconds: whole(sums.queued_seconds),
            })
            .collect();
        Upload {
            schema_version: SCHEMA_VERSION,
            routing_release,
            speed_rows,
            control_rows,
        }
        .validate()
    }
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU8;

    use proptest::prelude::*;

    use super::*;
    use crate::cell::tests::any_cell;
    use crate::cell::{Cell, TileId};
    use crate::keys::{Control, HourOfWeek, Movement, RoadClass};
    use crate::rows::tests::{any_class, any_hour};

    fn release() -> RoutingRelease {
        "2026-11-11".parse().expect("release")
    }

    fn drive(metres: f64, moving_seconds: f64, kph: u8, hour: u8) -> EdgeDrive {
        EdgeDrive {
            cell: Cell::Tile(TileId::try_new(792_230).expect("tile")),
            class: RoadClass::Residential,
            default_kph: NonZeroU8::new(kph).expect("nonzero"),
            hour_of_week: HourOfWeek::try_new(hour).expect("hour"),
            metres,
            moving_seconds,
        }
    }

    #[test]
    fn drives_with_one_key_are_one_row() {
        let mut t = SessionTotals::new();
        assert!(t.is_empty());
        // Three edges at 36 km/h (10 m/s), all in pace bin 0 once censored.
        t.add_drive(drive(120.4, 12.5, 36, 40)).expect("counts");
        t.add_drive(drive(80.3, 4.0, 36, 40)).expect("counts"); // censored to 8.03 s
        t.add_drive(drive(300.0, 31.0, 36, 40)).expect("counts");
        // Another hour, and another pace bin (3 times the default, bin 5): rows of their own.
        t.add_drive(drive(100.0, 30.0, 36, 39)).expect("counts");
        t.add_drive(drive(100.0, 30.0, 36, 40)).expect("counts");
        assert!(!t.is_empty());
        let u = t.finish(release()).expect("valid");
        let rows: Vec<_> = u
            .speed_rows()
            .iter()
            .map(|r| {
                (
                    r.hour_of_week.into_inner(),
                    r.pace_bin.into_inner(),
                    r.metres,
                    r.seconds,
                )
            })
            .collect();
        // 120.4 + 80.3 + 300 = 500.7 m, in 12.5 + 8.03 + 31 = 51.53 s.
        assert_eq!(rows, [(39, 5, 100, 30), (40, 0, 501, 52), (40, 5, 100, 30)]);
    }

    #[test]
    fn approaches_count_and_sum() {
        let mut t = SessionTotals::new();
        let approach = |movement, queued_seconds| ControlApproach {
            cell: Cell::Tile(TileId::try_new(5).expect("tile")),
            control: Control::Signal,
            movement,
            hour_of_week: HourOfWeek::try_new(100).expect("hour"),
            queued_seconds,
        };
        t.add_approach(approach(Movement::Left, 30.4))
            .expect("counts");
        t.add_approach(approach(Movement::Left, 0.0))
            .expect("counts");
        t.add_approach(approach(Movement::Straight, 12.0))
            .expect("counts");
        assert_eq!(
            t.add_approach(approach(Movement::Straight, -1.0)),
            Err(DriveError::QueuedSeconds(-1.0))
        );
        let u = t.finish(release()).expect("valid");
        let rows: Vec<_> = u
            .control_rows()
            .iter()
            .map(|r| (r.movement, r.count, r.queued_seconds))
            .collect();
        assert_eq!(rows, [(Movement::Straight, 1, 12), (Movement::Left, 2, 30)]);
        assert!(u.speed_rows().is_empty());
    }

    #[test]
    fn refused_drives_add_nothing_and_empty_sessions_upload_nothing() {
        let mut t = SessionTotals::new();
        assert!(matches!(
            t.add_drive(drive(f64::NAN, 1.0, 36, 0)),
            Err(DriveError::Metres(m)) if m.is_nan()
        ));
        assert_eq!(
            t.add_drive(drive(10.0, 0.0, 36, 0)),
            Err(DriveError::Seconds(0.0))
        );
        assert!(t.is_empty());
        assert!(matches!(t.finish(release()), Err(UploadError::Empty)));
        // A sliver rounds to nothing and is left out.
        let mut t = SessionTotals::new();
        t.add_drive(drive(0.4, 0.04, 36, 0)).expect("counts");
        assert!(matches!(t.finish(release()), Err(UploadError::Empty)));
        // More than a row can hold fails the upload, not the phone.
        let mut t = SessionTotals::new();
        for _ in 0..3 {
            t.add_drive(drive(30_000.0, 3000.0, 36, 0)).expect("counts");
        }
        assert!(matches!(
            t.finish(release()),
            Err(UploadError::SpeedRow { index: 0, .. })
        ));
    }

    /// Any drive with a plausible distance and time, long enough not to round away
    /// (40 m at 255 km/h is 0.56 s).
    fn any_drive() -> impl Strategy<Value = EdgeDrive> {
        (
            any_cell(),
            any_class(),
            1u8..=255,
            any_hour(),
            40.0f64..400.0,
            0.5f64..8.0,
        )
            .prop_map(|(cell, class, kph, hour_of_week, metres, ratio)| {
                let default_seconds = metres * 3.6 / f64::from(kph);
                EdgeDrive {
                    cell,
                    class,
                    default_kph: NonZeroU8::new(kph).expect("nonzero"),
                    hour_of_week,
                    metres,
                    moving_seconds: (default_seconds * ratio).clamp(0.01, 600.0),
                }
            })
    }

    proptest! {
        #[test]
        fn every_session_uploads_valid_rows_in_order(
            drives in proptest::collection::vec(any_drive(), 1..60),
        ) {
            let mut t = SessionTotals::new();
            for d in &drives {
                t.add_drive(*d).expect("counts");
            }
            // A session's rows pass the server's checks, whatever was driven (these drives
            // can't reach a row's bounds: at most 60 × 400 m).
            let u = t.finish(release());
            prop_assert!(u.is_ok(), "{u:?}");
            let Ok(u) = u else { unreachable!() };
            prop_assert!(u.speed_rows().windows(2).all(|w| w[0].key() < w[1].key()));
            let metres: u32 = u.speed_rows().iter().map(|r| r.metres).sum();
            let total: f64 = drives.iter().map(|d| d.metres).sum();
            // Rounded once per row: within half a metre a row.
            let rows = f64::from(u32::try_from(u.speed_rows().len()).expect("small"));
            prop_assert!((f64::from(metres) - total).abs() <= 0.5 * rows + 1e-6);
        }

        #[test]
        fn slivers_never_make_a_row_the_server_refuses(
            drives in proptest::collection::vec(
                (any_drive(), 0.001f64..1.0).prop_map(|(mut d, scale)| {
                    d.metres *= scale;
                    d.moving_seconds *= scale;
                    d
                }),
                1..60,
            ),
        ) {
            // Short, fast edges round to a second or less: whatever survives rounding passes
            // the pace test, so a phone never makes an upload the server would refuse.
            let mut t = SessionTotals::new();
            for d in &drives {
                t.add_drive(*d).expect("counts");
            }
            let u = t.finish(release());
            prop_assert!(matches!(u, Ok(_) | Err(UploadError::Empty)), "{u:?}");
        }

        #[test]
        fn the_order_of_drives_does_not_matter(
            drives in proptest::collection::vec(any_drive(), 1..30),
            rotate in 0usize..30,
        ) {
            let mut a = SessionTotals::new();
            for d in &drives {
                a.add_drive(*d).expect("counts");
            }
            let mut shuffled = drives.clone();
            shuffled.reverse();
            shuffled.rotate_left(rotate % drives.len());
            let mut b = SessionTotals::new();
            for d in &shuffled {
                b.add_drive(*d).expect("counts");
            }
            let (a, b) = (a.finish(release()), b.finish(release()));
            match (a, b) {
                (Ok(a), Ok(b)) => {
                    // Sums in another order can differ in the last bit, so compare rounded rows
                    // by key, allowing one unit where a total sat on a half.
                    prop_assert_eq!(a.speed_rows().len(), b.speed_rows().len());
                    for (x, y) in a.speed_rows().iter().zip(b.speed_rows()) {
                        prop_assert_eq!(x.key(), y.key());
                        prop_assert!(x.metres.abs_diff(y.metres) <= 1);
                        prop_assert!(x.seconds.abs_diff(y.seconds) <= 1);
                    }
                }
                (Err(_), Err(_)) => {}
                (a, b) => prop_assert!(false, "{a:?} vs {b:?}"),
            }
        }
    }
}
