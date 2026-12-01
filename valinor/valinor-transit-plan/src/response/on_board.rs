//! Finding the ride a plan from a ride starts on: a trip, by its `trip_id` and `start_date`, at
//! the next stop it reaches, in the pinned snapshot.
//!
//! The trip is looked for where routing would find it: in the lanes of every pattern serving the
//! next stop on its service date, the overlay's included, so its times are real-time ones when
//! there are any. A run the overlay took away from that stop is found in the schedule's block,
//! to say why it isn't there.
//!
//! # Performance
//!
//! Every row of those patterns' lanes on the date is resolved to its trip, without a time bound,
//! as a ride lookup resolves the departures between two stops.

use valinor_gtfs::LatLon;
use valinor_gtfs_rt::TripState;
use valinor_transit::{DaySlot, LaneRef, OnBoard, RouteId, ServiceDate, Snapshot, TripKey};

use crate::error::{Missing, NotRunning};
use crate::plan::{DepartureRange, TravelMode};
use crate::plan_from_ride::RideOrigin;
use crate::response::build::RideDescriber;
use crate::response::ride::RideLookupError;
use crate::state::TransitSnapshot;

/// The ride a plan from a ride starts on, as the search takes it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LocatedRide {
    /// The trip's lane and row, the stop the vehicle left last, and the next it reaches.
    pub(crate) on_board: OnBoard,
    /// When the trip left the position a journey's first ride boards at, in POSIX seconds:
    /// every journey's departure.
    pub(crate) departure: i64,
    /// Where the next stop is, when the timetable or real-time data places it.
    pub(crate) next_stop_at: Option<LatLon>,
}

/// One visit of the trip to the next stop, in a lane of the snapshot.
#[derive(Debug, Clone, Copy)]
struct Visit {
    lane: LaneRef,
    row: u32,
    position: u32,
    /// When the trip reaches the stop there, in POSIX seconds.
    arrival: i64,
}

/// Finds the ride `ride` names on `date` in a pinned snapshot; see
/// [`RideDescriber::locate_ride`].
pub(crate) fn locate_ride(
    snapshot: &TransitSnapshot,
    ride: &RideOrigin,
    date: ServiceDate,
    now: i64,
) -> Result<LocatedRide, RideLookupError> {
    // Finding the ride reads no travel mode's rules: whichever trip it is, the rider is on it.
    RideDescriber::new(snapshot, TravelMode::Walking, DepartureRange::NONE)
        .locate_ride(ride, date, now)
}

impl RideDescriber<'_> {
    /// Finds the ride `ride` names on `date`, its `start_date`, in the pinned snapshot.
    ///
    /// Of several visits to the next stop (a loop's, or a frequency trip's runs), the one
    /// arriving nearest `ride.next_stop_arrival` is meant, or without one, nearest `now`;
    /// the earlier of two as near.
    pub(crate) fn locate_ride(
        &self,
        ride: &RideOrigin,
        date: ServiceDate,
        now: i64,
    ) -> Result<LocatedRide, RideLookupError> {
        let next_stop = self.stop_of_feed(&ride.feed, &ride.next_stop_id)?;
        let snapshot: &Snapshot = &self.snapshot.snapshot;
        let day = snapshot
            .days()
            .iter()
            .position(|day| day.date == date)
            .and_then(|slot| u8::try_from(slot).ok())
            .map(DaySlot::new)
            .ok_or(RideLookupError::NotFound(Missing::Trip))?;
        let occurrences: Vec<(RouteId, u32)> = snapshot.route_occurrences(next_stop).collect();
        let origin = self.origin();
        let mut visits = Vec::new();
        for &(route, position) in &occurrences {
            for lane in snapshot.block_lanes(route, day).unwrap_or_default() {
                for row in 0..snapshot.lane_trip_count(lane).unwrap_or(0) {
                    let Some(key) = snapshot.trip_key(lane, row) else {
                        continue;
                    };
                    if key.date != date || !self.names_trip(key, &ride.trip_id) {
                        continue;
                    }
                    let Some(event) = snapshot.lane_event(lane, row, position) else {
                        continue;
                    };
                    visits.push(Visit {
                        lane,
                        row,
                        position,
                        arrival: origin + i64::from(event.arrival.into_inner()),
                    });
                }
            }
        }
        let wanted = ride.next_stop_arrival.unwrap_or(now);
        let Some(visit) = visits.iter().min_by_key(|visit| {
            (
                visit.arrival.abs_diff(wanted),
                visit.arrival,
                visit.position,
            )
        }) else {
            return Err(self.why_not_there(ride, &occurrences, day, date));
        };
        // The ride a journey begins with boards at the stop the vehicle left last, so every way
        // of leaving it, the next stop included, is a ride of at least one stop. A vehicle yet to
        // leave its first stop is boarded there, and can be left from the stop after.
        let (board_position, first_alight) = match visit.position.checked_sub(1) {
            Some(previous) => (previous, visit.position),
            None => (0, 1),
        };
        let board = snapshot
            .lane_event(visit.lane, visit.row, board_position)
            .ok_or(RideLookupError::NotFound(Missing::Trip))?;
        if snapshot
            .lane_event(visit.lane, visit.row, first_alight)
            .is_none()
        {
            // A trip of one stop goes nowhere.
            return Err(RideLookupError::NotFound(Missing::Trip));
        }
        Ok(LocatedRide {
            on_board: OnBoard {
                lane: visit.lane,
                row: visit.row,
                board_position,
                first_alight,
            },
            departure: origin + i64::from(board.departure.into_inner()),
            next_stop_at: self.stop_coordinate(next_stop),
        })
    }

    /// Whether a run is the trip a request names by `trip_id`: its own, or on a stay-seated
    /// combined trip, any of its original trips', since a rider who boarded one rides on as the
    /// next; or for a trip only real-time data has, that data's.
    fn names_trip(&self, key: TripKey, trip_id: &str) -> bool {
        match self.set().trip_part(key.trip) {
            Some((part, local)) => {
                let compiled = part.compiled();
                compiled
                    .trip(local)
                    .is_some_and(|info| info.gtfs_id == trip_id)
                    || compiled
                        .trip_segments(local)
                        .iter()
                        .any(|segment| segment.gtfs_id == trip_id)
            }
            None => self
                .snapshot
                .rider
                .trip_by_key(key)
                .is_some_and(|details| details.trip_id == trip_id),
        }
    }

    /// Why a trip isn't at the next stop in the snapshot: canceled or skipped there, when the
    /// schedule has it there and real-time data took it away, or else not there at all.
    fn why_not_there(
        &self,
        ride: &RideOrigin,
        occurrences: &[(RouteId, u32)],
        day: DaySlot,
        date: ServiceDate,
    ) -> RideLookupError {
        let snapshot: &Snapshot = &self.snapshot.snapshot;
        for &(route, _) in occurrences {
            if !snapshot.block_changed(route, day) {
                continue;
            }
            for lane in snapshot.base_block_lanes(route, day).unwrap_or_default() {
                for row in 0..snapshot.lane_trip_count(lane).unwrap_or(0) {
                    let Some(key) = snapshot.trip_key(lane, row) else {
                        continue;
                    };
                    if key.date != date || !self.names_trip(key, &ride.trip_id) {
                        continue;
                    }
                    return RideLookupError::NotRunning(
                        match self.snapshot.rider.trip_state(key) {
                            TripState::Canceled | TripState::NoService => NotRunning::Canceled,
                            _ => NotRunning::Skipped,
                        },
                    );
                }
            }
        }
        RideLookupError::NotFound(Missing::Trip)
    }
}
