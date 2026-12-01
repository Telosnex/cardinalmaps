//! Every departure from one stop in a span of time, of every route, for a client that needs to
//! know which vehicles left a stop around a moment: a rider who has just boarded one of them.
//!
//! Departures are found by the departure-range code ([`super::departures`]) with
//! [`Serving::Board`], as nearby departures are, and each is described as a nearby departure is
//! (see [`super::nearby`]), with its route stated, since a list from one stop mixes routes.
//! A request may name a later stop as well; a departure that lets the rider off there says when
//! it gets there, found as a ride's departures between the two stops are (see
//! [`super::departures::pairs_for`]).
//!
//! # Performance
//!
//! The patterns serving the stop, per lane a binary search and the rows in the span, and a
//! description of each departure listed; with a later stop, the patterns between the two stops
//! once, and one more stop event per departure.

use std::collections::HashMap;

use serde::Serialize;
use serde_with::skip_serializing_none;
use valinor_transit::{RouteFilter, RouteId, Snapshot};

use crate::plan::DepartureRange;
use crate::response::build::{RideDescriber, realtime_status, route_response};
use crate::response::departures::{Candidate, DepartureSearch, Serving, pairs_for};
use crate::response::nearby::{boarding_ride, boardings, window_clock};
use crate::response::ride::StopPairError;
use crate::response::{AlertResponse, RealtimeStatus, RouteResponse, StopDeparture};
use crate::state::TransitSnapshot;
use crate::stop_departures::StopDeparturesRequest;

/// Every departure from a stop in a span of time.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StopDeparturesResponse {
    /// When the response was generated, in POSIX seconds.
    pub generated_at: i64,
    /// What real-time data this answer used, and how old it was.
    pub realtime: RealtimeStatus,
    /// The departures, in order of departure from the stop.
    ///
    /// Always present; empty when nothing leaves the stop in the span.
    pub departures: Vec<DepartureFromStop>,
    /// The alerts on any of `departures`, each once; a departure's `alerts` index this list.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub alerts: Vec<AlertResponse>,
}

/// One departure from a stop, of any route.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DepartureFromStop {
    /// The departure, as a nearby page lists it.
    #[serde(flatten)]
    pub departure: StopDeparture,
    /// The GTFS route it boards, as a leg's `route`.
    pub route: Option<RouteResponse>,
    /// When it reaches the request's `alight_stop_id`, as routing would use it (the prediction
    /// when there is one), in POSIX seconds: absent without one, or when this departure doesn't
    /// let the rider off there.
    pub arrival: Option<i64>,
    /// Scheduled arrival at the request's `alight_stop_id`, in POSIX seconds.
    pub scheduled_arrival: Option<i64>,
}

/// Lists the departures a request asks for.
pub(crate) fn build_stop_departures(
    snapshot: &TransitSnapshot,
    request: &StopDeparturesRequest,
) -> Result<StopDeparturesResponse, StopPairError> {
    let rides = RideDescriber::new(snapshot, request.mode, DepartureRange::NONE);
    let (departures, alerts) = rides.departures_from_stop(request)?;
    Ok(StopDeparturesResponse {
        generated_at: request.now,
        realtime: realtime_status(snapshot, request.now),
        departures,
        alerts,
    })
}

impl RideDescriber<'_> {
    /// The departures from a request's stop in its span, in order of departure, and the alerts
    /// their `alerts` index.
    fn departures_from_stop(
        &self,
        request: &StopDeparturesRequest,
    ) -> Result<(Vec<DepartureFromStop>, Vec<AlertResponse>), StopPairError> {
        let stop = self.stop_of_feed(&request.feed, &request.stop_id)?;
        let alight_stop = request
            .alight_stop_id
            .as_deref()
            .map(|alight| self.stop_of_feed(&request.feed, alight))
            .transpose()?;
        let snapshot: &Snapshot = &self.snapshot.snapshot;
        let filter = self.mode.route_filter();
        let pairs = boardings(snapshot, filter, stop);
        let origin = self.origin();
        let mut candidates = self.candidates(
            &DepartureSearch {
                pairs: &pairs,
                filter,
                serving: Serving::Board,
                bounds: (
                    window_clock(origin, request.from),
                    window_clock(origin, request.to),
                ),
            },
            None,
            &mut |_, _| true,
        );
        candidates.sort_unstable_by_key(Candidate::order);

        // Where each pattern boarded at the stop first lets riders off at the later stop,
        // as a ride between the two would alight.
        let alight_positions: HashMap<(RouteId, u32), u32> = alight_stop
            .map(|alight_stop| pairs_for(snapshot, filter, (stop, alight_stop)))
            .unwrap_or_default()
            .into_iter()
            .map(|pair| ((pair.route, pair.board), pair.alight))
            .collect();

        let access = self.stop_ref(stop).accessibility;
        let mut pool: Vec<AlertResponse> = Vec::new();
        let departures = candidates
            .iter()
            .map(|candidate| {
                let departure = self.stop_departure(stop, access, candidate, &mut pool);
                let route = self.ride_view(&boarding_ride(stop, candidate)).route;
                let reached = alight_positions
                    .get(&(candidate.pair.route, candidate.pair.board))
                    .and_then(|&position| self.alight_at(candidate, position, filter));
                DepartureFromStop {
                    departure,
                    route: route.map(route_response),
                    arrival: reached.map(|(arrival, _)| arrival),
                    scheduled_arrival: reached.and_then(|(_, scheduled)| scheduled),
                }
            })
            .collect();
        // Alerts are numbered as their departures came to them, which is the list's order.
        Ok((departures, pool))
    }

    /// When a departure lets riders off at `position` of its pattern, as `(arrival, scheduled)`
    /// in POSIX seconds, or `None` when it doesn't.
    ///
    /// A departure that doesn't run is read from the schedule's lane it was found in, as its
    /// departure is, so it is shown at its scheduled times.
    fn alight_at(
        &self,
        candidate: &Candidate,
        position: u32,
        filter: RouteFilter,
    ) -> Option<(i64, Option<i64>)> {
        let snapshot: &Snapshot = &self.snapshot.snapshot;
        let rules = snapshot.lane_rules(candidate.lane, position, filter)?;
        if !rules.drop_off {
            return None;
        }
        let event = snapshot.lane_event(candidate.lane, candidate.row, position)?;
        let view = self.trip_view(
            candidate.key,
            candidate.pair.route,
            (candidate.pair.board, position),
        );
        let context = self.visit_context(&view, candidate.key);
        let index = position as usize;
        let times = self.visit_times(&context, index, self.live_at(candidate.key, index), event);
        Some((times.arrival, times.scheduled.map(|(arrival, _)| arrival)))
    }
}
