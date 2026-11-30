//! What the phone measures, before it is added up: one drive along an edge, one approach to a
//! control, and the rules applied to them in one place.
//!
//! The phone decides what counts (whole edges only, confidently matched, not near the start,
//! the end, or a waypoint, not a long standstill; see "What the phone leaves out"),
//! and then gives each drive and approach to [`crate::SessionTotals`].
//! Two rules belong here instead, so that they can't be applied twice or forgotten:
//!
//! - **Censoring** ([`Pace::censored`]): a drive faster than the edge's default speed counts as a
//!   drive at the default speed.
//! - **The cell** ([`reporting_cell`]): a district with too little road of a class is reported
//!   by its tile, and a tile with too little by no cell at all. Control rows have their own
//!   test ([`control_reporting_cell`]), on the number of controls of the kind.
//!
//! # Which edges are reported
//!
//! Only ordinary roads: edges whose `use` is road or service road, under their road class.
//! These are exactly the edges costing's regional speed profiles give a road-class row
//! (`valinor_sif::speed_profile::Row::of_edge`), so what the phone measures is what costing
//! applies it to. Everything else is left out: motorway ramps (which costing profiles apart
//! from motorways, and which would otherwise count as motorway), turn channels, ferries, and
//! any other `use`. With the `valhalla-graphtile` feature, [`reportable_class`] answers the
//! question for an edge, and costing asks it too, so the two can't disagree.

use core::num::NonZeroU8;

use thiserror::Error;

use crate::cell::{Cell, DistrictIndex, TileId};
use crate::keys::{Control, DefaultKph, HourOfWeek, Movement, PaceBin, RoadClass};
use crate::rows::{MAX_QUEUED_SECONDS_PER_APPROACH, MAX_ROW_METRES, MAX_ROW_SECONDS};

/// A drive or approach the phone can't count.
#[derive(Clone, Copy, Debug, Error, PartialEq)]
pub enum DriveError {
    /// The distance isn't a positive number, or is longer than a row may hold.
    #[error("count a drive: its distance of {0} m isn't above 0 and at most {MAX_ROW_METRES} m")]
    Metres(f64),
    /// The time isn't a positive number, or is longer than a row may hold.
    #[error("count a drive: its time of {0} s isn't above 0 and at most {MAX_ROW_SECONDS} s")]
    Seconds(f64),
    /// The queue isn't a number from 0 to [`MAX_QUEUED_SECONDS_PER_APPROACH`].
    #[error(
        "count an approach: its queue of {0} s isn't from 0 to {MAX_QUEUED_SECONDS_PER_APPROACH} s"
    )]
    QueuedSeconds(f64),
}

/// A drive's pace after censoring: its pace bin, and the seconds it counts for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pace {
    /// The bin of the drive's ratio of travel time over default travel time.
    pub bin: PaceBin,
    /// The drive's moving seconds, or its default seconds if it was faster than that.
    pub seconds: f64,
}

impl Pace {
    /// A drive's pace, censored: a drive of `metres` in `seconds` of moving time along an edge
    /// whose default speed is `default_kph`, where a ratio of time over default time below 1 is
    /// recorded as 1, and its seconds as the default seconds (`metres / (default_kph / 3.6)`).
    ///
    /// # Errors
    ///
    /// Fails if `metres` or `seconds` isn't a positive, finite number within a row's bounds.
    pub fn censored(metres: f64, seconds: f64, default_kph: NonZeroU8) -> Result<Self, DriveError> {
        // `!(x > 0)` refuses NaN as well as 0 and negatives.
        if !(metres > 0.0 && metres <= f64::from(MAX_ROW_METRES)) {
            return Err(DriveError::Metres(metres));
        }
        if !(seconds > 0.0 && seconds <= f64::from(MAX_ROW_SECONDS)) {
            return Err(DriveError::Seconds(seconds));
        }
        let default_seconds = metres * 3.6 / f64::from(default_kph.get());
        let (ratio, seconds) = if seconds < default_seconds {
            (1.0, default_seconds)
        } else {
            (seconds / default_seconds, seconds)
        };
        // A finite ratio of at least 1 always has a bin.
        let Some(bin) = PaceBin::of_ratio(ratio) else {
            unreachable!("a ratio of {ratio} has no pace bin");
        };
        Ok(Self { bin, seconds })
    }
}

/// One drive along a whole edge, as the phone matched it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EdgeDrive {
    /// The cell to report the edge under, from [`reporting_cell`] at the edge's position.
    pub cell: Cell,
    /// The edge's road class.
    pub class: RoadClass,
    /// The edge's default speed in its tile (`DirectedEdge::speed`): edges without one (0) have
    /// no default travel time and are never reported.
    pub default_kph: NonZeroU8,
    /// The local hour of the week when the car entered the edge.
    pub hour_of_week: HourOfWeek,
    /// The edge's length.
    pub metres: f64,
    /// The time the car took along the edge, less any time queued at a control at its end
    /// (which goes into a [`ControlApproach`]).
    pub moving_seconds: f64,
}

impl EdgeDrive {
    /// The drive's default speed, as rows key it.
    #[inline]
    #[must_use]
    pub const fn default_speed(&self) -> DefaultKph {
        DefaultKph::of(self.default_kph)
    }
}

/// One approach to a signal or stop sign, as the phone matched it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ControlApproach {
    /// The cell to report the control under.
    pub cell: Cell,
    pub control: Control,
    pub movement: Movement,
    /// The local hour of the week when the car reached the control.
    pub hour_of_week: HourOfWeek,
    /// Time spent below walking pace on the approach (0 if the car didn't queue).
    pub queued_seconds: f64,
}

impl ControlApproach {
    /// Checks the queue is a number from 0 to [`MAX_QUEUED_SECONDS_PER_APPROACH`].
    pub(crate) fn check(&self) -> Result<(), DriveError> {
        let q = self.queued_seconds;
        if q >= 0.0 && q <= f64::from(MAX_QUEUED_SECONDS_PER_APPROACH) {
            Ok(())
        } else {
            Err(DriveError::QueuedSeconds(q))
        }
    }
}

/// The least road of a class a cell must hold to be reported under, in metres. Provisional.
pub const MIN_CLASS_METRES: f64 = 10_000.0;
/// The fewest distinct named roads of a class a cell must hold to be reported under.
/// Provisional.
pub const MIN_CLASS_NAMED_ROADS: u32 = 5;

/// How much road of a class a cell holds, from the phone's map.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClassCoverage {
    /// The length of the class's edges in the cell (each road once, not each direction).
    pub metres: f64,
    /// The number of distinct road names among them.
    pub named_roads: u32,
}

impl ClassCoverage {
    /// Whether a row for the class names no single road in the cell: at least
    /// [`MIN_CLASS_METRES`] of road and [`MIN_CLASS_NAMED_ROADS`] named roads.
    #[inline]
    #[must_use]
    pub fn is_enough(&self) -> bool {
        self.metres >= MIN_CLASS_METRES && self.named_roads >= MIN_CLASS_NAMED_ROADS
    }
}

/// The cell to report a class of road in a district under: the district if it holds enough road
/// of the class, else its tile if that does, else none (the rows are not reported).
///
/// The test reads only the map, so which cell a row is reported under says nothing about the
/// driver (see "Cells" in the design).
#[must_use]
pub fn reporting_cell(
    tile: TileId,
    district: DistrictIndex,
    in_district: ClassCoverage,
    in_tile: ClassCoverage,
) -> Option<Cell> {
    if in_district.is_enough() {
        Some(Cell::District(tile, district))
    } else if in_tile.is_enough() {
        Some(Cell::Tile(tile))
    } else {
        None
    }
}

/// The fewest controls of a kind (signals, or stop signs) a cell must hold, by the map, to have
/// control rows reported under it. Provisional.
pub const MIN_CONTROLS: u32 = 5;

/// How many controls of a kind (signals, or stop signs) a cell holds, from the phone's map.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControlCoverage {
    /// The number of controlled intersections of the kind in the cell.
    pub controls: u32,
}

impl ControlCoverage {
    /// Whether a control row for the kind names no single control in the cell: at least
    /// [`MIN_CONTROLS`] of them.
    #[inline]
    #[must_use]
    pub const fn is_enough(&self) -> bool {
        self.controls >= MIN_CONTROLS
    }
}

/// The cell to report approaches to a kind of control in a district under: the district if it
/// holds enough controls of the kind, else its tile if that does, else none.
///
/// A district with one signal would make "signals, this district" a row about that signal,
/// and so about who drove through it; this is the speed rows' test ([`reporting_cell`]) for
/// controls. It reads only the map, so the cell says nothing about the driver.
#[must_use]
pub fn control_reporting_cell(
    tile: TileId,
    district: DistrictIndex,
    in_district: ControlCoverage,
    in_tile: ControlCoverage,
) -> Option<Cell> {
    if in_district.is_enough() {
        Some(Cell::District(tile, district))
    } else if in_tile.is_enough() {
        Some(Cell::Tile(tile))
    } else {
        None
    }
}

/// The road class an edge is reported under, or `None` if the edge isn't reported
/// (see "Which edges are reported" in the module documentation): its class if its `use` is
/// road or service road.
///
/// Costing's speed profiles take an edge's road-class row from this function, so the phone and
/// costing agree on which edges a class's priors are about.
#[cfg(feature = "valhalla-graphtile")]
#[inline]
#[must_use]
pub fn reportable_class(edge: &valhalla_graphtile::graph_tile::DirectedEdge) -> Option<RoadClass> {
    edge.is_road().then(|| edge.classification().into())
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn sparse_districts_report_controls_by_tile() {
        let tile = TileId::try_new(792_230).expect("tile");
        let district = DistrictIndex::try_new(6).expect("district");
        let enough = ControlCoverage {
            controls: MIN_CONTROLS,
        };
        let one = ControlCoverage { controls: 1 };
        let none = ControlCoverage { controls: 0 };
        assert_eq!(
            control_reporting_cell(tile, district, enough, enough),
            Some(Cell::District(tile, district))
        );
        assert_eq!(
            control_reporting_cell(tile, district, one, enough),
            Some(Cell::Tile(tile))
        );
        assert_eq!(control_reporting_cell(tile, district, one, one), None);
        assert_eq!(control_reporting_cell(tile, district, none, none), None);
        assert!(
            !ControlCoverage {
                controls: MIN_CONTROLS - 1
            }
            .is_enough()
        );
    }

    fn kph(k: u8) -> NonZeroU8 {
        NonZeroU8::new(k).expect("nonzero")
    }

    #[test]
    fn censoring() {
        // 1000 m at 36 km/h takes 100 s by default.
        let p = Pace::censored(1000.0, 100.0, kph(36)).expect("a drive");
        assert_eq!((p.bin.into_inner(), p.seconds), (0, 100.0));
        // Faster than that is recorded at the default: ratio 1, 100 s.
        let p = Pace::censored(1000.0, 50.0, kph(36)).expect("a drive");
        assert_eq!((p.bin.into_inner(), p.seconds), (0, 100.0));
        // Just under the next bin, and on it.
        let p = Pace::censored(1000.0, 109.999, kph(36)).expect("a drive");
        assert_eq!((p.bin.into_inner(), p.seconds), (0, 109.999));
        let p = Pace::censored(1000.0, 110.0, kph(36)).expect("a drive");
        assert_eq!(p.bin.into_inner(), 1);
        let p = Pace::censored(1000.0, 500.0, kph(36)).expect("a drive");
        assert_eq!(p.bin.into_inner(), 6);
        let p = Pace::censored(1000.0, 499.0, kph(36)).expect("a drive");
        assert_eq!(p.bin.into_inner(), 5);
        // Nothing that isn't a drive.
        assert!(matches!(
            Pace::censored(f64::NAN, 10.0, kph(36)),
            Err(DriveError::Metres(m)) if m.is_nan()
        ));
        for bad in [0.0, -1.0, f64::INFINITY, 510_001.0] {
            assert_eq!(
                Pace::censored(bad, 10.0, kph(36)),
                Err(DriveError::Metres(bad))
            );
        }
        for bad in [0.0, -1.0, f64::INFINITY, 7200.5] {
            assert_eq!(
                Pace::censored(10.0, bad, kph(36)),
                Err(DriveError::Seconds(bad))
            );
        }
        assert!(matches!(
            Pace::censored(10.0, f64::NAN, kph(36)),
            Err(DriveError::Seconds(s)) if s.is_nan()
        ));
    }

    #[test]
    fn approaches_queue_within_bounds() {
        let a = |q| ControlApproach {
            cell: Cell::Tile(TileId::try_new(0).expect("tile")),
            control: Control::Signal,
            movement: Movement::Straight,
            hour_of_week: HourOfWeek::try_new(0).expect("hour"),
            queued_seconds: q,
        };
        assert_eq!(a(0.0).check(), Ok(()));
        assert_eq!(a(600.0).check(), Ok(()));
        assert_eq!(a(600.5).check(), Err(DriveError::QueuedSeconds(600.5)));
        assert_eq!(a(-0.1).check(), Err(DriveError::QueuedSeconds(-0.1)));
        assert!(a(f64::NAN).check().is_err());
    }

    #[test]
    fn small_districts_report_by_tile() {
        let tile = TileId::try_new(792_230).expect("tile");
        let district = DistrictIndex::try_new(6).expect("district");
        let enough = ClassCoverage {
            metres: MIN_CLASS_METRES,
            named_roads: MIN_CLASS_NAMED_ROADS,
        };
        let short = ClassCoverage {
            metres: MIN_CLASS_METRES - 1.0,
            named_roads: 50,
        };
        let few = ClassCoverage {
            metres: 1e6,
            named_roads: MIN_CLASS_NAMED_ROADS - 1,
        };
        assert_eq!(
            reporting_cell(tile, district, enough, enough),
            Some(Cell::District(tile, district))
        );
        assert_eq!(
            reporting_cell(tile, district, short, enough),
            Some(Cell::Tile(tile))
        );
        assert_eq!(
            reporting_cell(tile, district, few, enough),
            Some(Cell::Tile(tile))
        );
        assert_eq!(reporting_cell(tile, district, few, short), None);
        assert_eq!(reporting_cell(tile, district, short, few), None);
        // A district with enough is reported as such, even if its tile were said to have less.
        assert_eq!(
            reporting_cell(tile, district, enough, few),
            Some(Cell::District(tile, district))
        );
    }

    proptest! {
        #[test]
        fn censored_drives_are_never_faster_than_the_default(
            metres in 0.1f64..5000.0,
            seconds in 0.1f64..7200.0,
            k in 1u8..=255,
        ) {
            let p = Pace::censored(metres, seconds, kph(k)).expect("a drive");
            let default_seconds = metres * 3.6 / f64::from(k);
            prop_assert!(p.seconds >= default_seconds);
            prop_assert!(p.seconds >= seconds);
            let (low, high) = p.bin.ratio_range();
            let ratio = p.seconds / default_seconds;
            // The ratio is in its bin, up to the rounding of the division.
            prop_assert!(ratio >= low * (1.0 - 1e-12));
            prop_assert!(high.is_none_or(|h| ratio < h * (1.0 + 1e-12)));
        }
    }
}
