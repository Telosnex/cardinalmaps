//! One of a ride's departures as a leg of its own, for a client to draw and list the departure a
//! rider picked instead of the journey's own.
//!
//! A ride's departures (see [`super::departures`]) say when each leaves and arrives; this
//! describes one as a plan's leg on it would be: every stop with its times, the shape, the
//! segments of a stay-seated ride, the vehicle, and the alerts, from the boarding stop to the
//! alighting stop. The departure is found as the ride's list finds it, by the same patterns
//! between the two stops, lanes, and rules of the travel mode, from the same kind of pinned
//! snapshot, so the leg agrees with what the list said of it.
//!
//! # Performance
//!
//! The patterns between the two stops are found from the boarding stop's occurrences, as for a
//! ride's departures. Every row of those patterns on the requested service date is resolved to
//! its `trip_id`, as a ride's departure is described, without a time bound; only the one
//! chosen is described in full.

use valinor_transit::{Ride, ServiceDate, StopId};

use crate::error::{Missing, NotRunning};
use crate::plan::DepartureRange;
use crate::response::build::{RideDescriber, realtime_status};
use crate::response::departures::{Candidate, DepartureSearch, Found, Serving, pairs_for};
use crate::response::nearby::boardings;
use crate::response::{RideResponse, TransitLeg};
use crate::ride::RideRequest;
use crate::state::TransitSnapshot;

/// Why a ride lookup couldn't be answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RideLookupError {
    /// The request's feed isn't loaded.
    UnknownFeed(String),
    /// A stop it names isn't in the feed, or no departure between the two is the trip.
    NotFound(Missing),
    /// The departure is listed between the stops, but doesn't run between them.
    NotRunning(NotRunning),
}

/// Why the two stops a lookup names couldn't be found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StopPairError {
    /// The request's feed isn't loaded.
    UnknownFeed(String),
    /// A stop it names isn't in the feed.
    UnknownStop,
}

impl From<StopPairError> for RideLookupError {
    fn from(error: StopPairError) -> Self {
        match error {
            StopPairError::UnknownFeed(feed) => Self::UnknownFeed(feed),
            StopPairError::UnknownStop => Self::NotFound(Missing::Stop),
        }
    }
}

/// Describes the departure a request names on `date`, its `start_date`.
pub(crate) fn build_ride(
    snapshot: &TransitSnapshot,
    request: &RideRequest,
    date: ServiceDate,
) -> Result<RideResponse, RideLookupError> {
    // A ride's own departures are the plan's to list; the leg is the departure alone.
    let rides = RideDescriber::new(snapshot, request.mode, DepartureRange::NONE);
    let ride = rides.departure_ride(request, date)?;
    Ok(RideResponse {
        generated_at: request.now,
        realtime: realtime_status(snapshot, request.now),
        ride,
    })
}

impl RideDescriber<'_> {
    /// A stop of `feed` by its `stop_id`: the feed's own, or one real-time data added to it.
    pub(super) fn stop_of_feed(&self, feed: &str, stop_id: &str) -> Result<StopId, StopPairError> {
        let part = self
            .set()
            .part_of_feed(feed)
            .ok_or_else(|| StopPairError::UnknownFeed(feed.to_owned()))?;
        self.feed_stop(part, feed, stop_id)
            .ok_or(StopPairError::UnknownStop)
    }

    /// The boarding and alighting stops a lookup names by their `stop_id`s in `feed`:
    /// the feed's own, or ones real-time data added to it.
    pub(super) fn stop_pair(
        &self,
        feed: &str,
        board_stop_id: &str,
        alight_stop_id: &str,
    ) -> Result<(StopId, StopId), StopPairError> {
        Ok((
            self.stop_of_feed(feed, board_stop_id)?,
            self.stop_of_feed(feed, alight_stop_id)?,
        ))
    }

    /// The leg of the departure a request names: found among those between its two stops,
    /// or without an alighting stop, among those from its boarding stop, and ridden to where
    /// its vehicle stops carrying riders.
    fn departure_ride(
        &self,
        request: &RideRequest,
        date: ServiceDate,
    ) -> Result<TransitLeg, RideLookupError> {
        let (board_stop, alight_stop) = match &request.alight_stop_id {
            Some(alight_stop_id) => {
                let (board, alight) =
                    self.stop_pair(&request.feed, &request.board_stop_id, alight_stop_id)?;
                (board, Some(alight))
            }
            None => (
                self.stop_of_feed(&request.feed, &request.board_stop_id)?,
                None,
            ),
        };
        let filter = self.mode.route_filter();
        let (pairs, serving) = match alight_stop {
            Some(alight_stop) => (
                pairs_for(&self.snapshot.snapshot, filter, (board_stop, alight_stop)),
                Serving::BoardAndAlight,
            ),
            None => (
                boardings(&self.snapshot.snapshot, filter, board_stop),
                Serving::Board,
            ),
        };
        // A departure's `trip_id` is the trip it boards, as a ride's list names it.
        let mut found = self.candidates(
            &DepartureSearch {
                pairs: &pairs,
                filter,
                serving,
                bounds: (i32::MIN, i32::MAX),
            },
            None,
            &mut |key, pair| {
                key.date == date
                    && self
                        .trip_view(key, pair.route, (pair.board, pair.alight))
                        .trip_id
                        == request.trip_id
            },
        );
        found.sort_unstable_by_key(Candidate::order);
        // The runs of a frequency trip share their `trip_id` and `start_date`: the one leaving
        // nearest the requested time is meant, the earliest of two as near.
        let origin = self.origin();
        let chosen = match request.departure {
            Some(wanted) => found.iter().min_by_key(|candidate| {
                (origin + i64::from(candidate.board.departure.into_inner())).abs_diff(wanted)
            }),
            None => found.first(),
        }
        .ok_or(RideLookupError::NotFound(Missing::Trip))?;
        match chosen.found {
            Found::Runs => {}
            Found::Canceled => return Err(RideLookupError::NotRunning(NotRunning::Canceled)),
            Found::Skipped => return Err(RideLookupError::NotRunning(NotRunning::Skipped)),
        }
        let ride = match alight_stop {
            Some(alight_stop) => Ride {
                route: chosen.pair.route,
                lane: chosen.lane,
                row: chosen.row,
                trip: chosen.key,
                board_stop,
                board_position: chosen.pair.board,
                board_time: chosen.board.departure,
                alight_stop,
                alight_position: chosen.pair.alight,
                alight_time: chosen.alight.arrival,
            },
            // As a route detail's ride: on through a stay-seated chain while it carries riders.
            None => self
                .ride_to_end(board_stop, chosen)
                .ok_or(RideLookupError::NotFound(Missing::Trip))?,
        };
        // Nothing says when the rider gets to the stop, so nothing is waited.
        Ok(self.transit_leg(&ride, 0, &|_| {}))
    }
}
