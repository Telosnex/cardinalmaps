//! Finding the ride a plan from a ride starts on: a trip, by its `trip_id` and `start_date`, at
//! the next stop it reaches, in the pinned snapshot.
//!
//! The trip is looked for where routing would find it: in the lanes of every pattern serving the
//! next stop on its service date, the overlay's included, so its times are real-time ones when
//! there are any. A run the overlay took away from that stop, canceling it or moving it off the
//! stop, is found in the schedule's block instead and ridden on its scheduled times: the rider
//! is aboard, so the vehicle runs whatever real-time data says. Only that ride ignores
//! real-time data; every other trip of the plan keeps it.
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
    /// What real-time data said of the run that its ride ignores, riding it on the schedule:
    /// that the run was canceled, or moved off the next stop. `None` when the ride is the run
    /// routing has, real-time times and all.
    pub(crate) realtime_ignored: Option<NotRunning>,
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

/// Where a ride whose next stop is at `next_position` boards, and the first position it can be
/// left at.
///
/// The ride a journey begins with boards at the stop the vehicle left last, so every way of
/// leaving it, the next stop included, is a ride of at least one stop. A vehicle yet to leave
/// its first stop is boarded there, and can be left from the stop after.
fn boarding(next_position: u32) -> (u32, u32) {
    match next_position.checked_sub(1) {
        Some(previous) => (previous, next_position),
        None => (0, 1),
    }
}

/// Whether a trip state is real-time data or an alert taking the trip away.
fn is_canceled(state: TripState) -> bool {
    matches!(state, TripState::Canceled | TripState::NoService)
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
    /// the earlier of two as near. A run real-time data canceled or moved off the next stop,
    /// or a combined run whose original trip the rider is on real-time data canceled, is
    /// looked for among the schedule's runs, and is the ride, with what was ignored.
    ///
    /// The error is never [`RideLookupError::NotRunning`].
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
        let mut visits = self.visits_in(ride, &occurrences, date, |route| {
            snapshot.block_lanes(route, day)
        });
        let mut realtime_ignored = None;
        if visits.is_empty() {
            // Real-time data may have taken the run away from the stop. The rider is aboard,
            // so it runs: ride the schedule's run instead, and say what was ignored.
            let why = self.why_not_there(ride, &occurrences, day, date);
            let RideLookupError::NotRunning(ignored) = why else {
                return Err(why);
            };
            visits = self.visits_in(ride, &occurrences, date, |route| {
                snapshot
                    .block_changed(route, day)
                    .then(|| snapshot.base_block_lanes(route, day))
                    .flatten()
            });
            realtime_ignored = Some(ignored);
        }
        let wanted = ride.next_stop_arrival.unwrap_or(now);
        let nearest = |visits: &[Visit]| {
            visits
                .iter()
                .min_by_key(|visit| {
                    (
                        visit.arrival.abs_diff(wanted),
                        visit.arrival,
                        visit.position,
                    )
                })
                .copied()
        };
        let Some(mut visit) = nearest(&visits) else {
            return Err(RideLookupError::NotFound(Missing::Trip));
        };
        // On a combined run, real-time data may cancel the original trip the rider is on and
        // keep the rest, the canceled stretch staying in the lanes with nowhere to get off.
        // The rider is aboard, so it runs: ride the schedule's run, the whole of it, since one
        // vehicle's ride is read from one row of times.
        if realtime_ignored.is_none()
            && self.has_canceled_stretch(&visit)
            && let Some(scheduled) = nearest(&self.visits_in(ride, &occurrences, date, |route| {
                snapshot
                    .block_changed(route, day)
                    .then(|| snapshot.base_block_lanes(route, day))
                    .flatten()
            }))
            && self.boards_canceled_stretch(&scheduled)
        {
            visit = scheduled;
            realtime_ignored = Some(NotRunning::Canceled);
        }
        let (board_position, first_alight) = boarding(visit.position);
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
            departure: self.origin() + i64::from(board.departure.into_inner()),
            next_stop_at: self.stop_coordinate(next_stop),
            realtime_ignored,
        })
    }

    /// The original trips of a visit's combined run, by their first positions on the run's own
    /// pattern, with what real-time data did to each; empty for a plain trip.
    fn stretches(&self, visit: &Visit) -> Vec<(u32, u32, TripState)> {
        let snapshot: &Snapshot = &self.snapshot.snapshot;
        let Some(key) = snapshot.trip_key(visit.lane, visit.row) else {
            return Vec::new();
        };
        let Some((part, local)) = self.set().trip_part(key.trip) else {
            return Vec::new();
        };
        part.compiled()
            .trip_segments(local)
            .iter()
            .map(|segment| {
                (
                    segment.first_position,
                    segment.last_position,
                    self.snapshot
                        .rider
                        .stretch_state(key, segment.first_position),
                )
            })
            .collect()
    }

    /// Whether real-time data canceled any original trip of a visit's combined run.
    fn has_canceled_stretch(&self, visit: &Visit) -> bool {
        self.stretches(visit)
            .iter()
            .any(|&(.., state)| is_canceled(state))
    }

    /// Whether the original trip a rider on this visit of the schedule's run is on, the one
    /// with the stop the vehicle left last, is one real-time data canceled.
    ///
    /// The visit must be on the run's own pattern, the schedule's, whose positions the
    /// original trips are numbered by.
    fn boards_canceled_stretch(&self, visit: &Visit) -> bool {
        let (board_position, _) = boarding(visit.position);
        self.stretches(visit).iter().any(|&(first, last, state)| {
            first <= board_position && board_position <= last && is_canceled(state)
        })
    }

    /// Every visit of the trip `ride` names, on `date`, to the next stop, at each of its
    /// `occurrences` in a pattern, among the lanes `lanes_of` gives that pattern.
    fn visits_in(
        &self,
        ride: &RideOrigin,
        occurrences: &[(RouteId, u32)],
        date: ServiceDate,
        lanes_of: impl Fn(RouteId) -> Option<Vec<LaneRef>>,
    ) -> Vec<Visit> {
        let snapshot: &Snapshot = &self.snapshot.snapshot;
        let origin = self.origin();
        let mut visits = Vec::new();
        for &(route, position) in occurrences {
            for lane in lanes_of(route).unwrap_or_default() {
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
        visits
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
