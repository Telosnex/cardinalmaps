//! Staying seated: moving where a journey from a ride leaves it to the latest stop that still
//! makes the same connection.
//!
//! A search from a ride takes the first stop of the ride where the next trip can be caught,
//! as any forward search takes the earliest label. A later stop of the same ride often catches
//! that same next trip too, at the same stop or another, with less walking or waiting. This pass
//! runs over the journeys the search found, never in the route scan: for each journey whose ride
//! is followed by another, it looks for the latest stop of the ride from which the rider still
//! boards the same next trip, under the rules the search keeps, and moves the change there.
//! The journey's departure, arrival, and trips are unchanged, since everything from the next
//! ride's alighting on is.
//!
//! A journey that leaves the ride and walks to the destination is left as the search found it:
//! there, the stop decides the arrival.

use crate::error::SearchError;
use crate::ids::{Direction, Seconds, StopId, Time};
use crate::journey::{Journey, Leg, Ride};
use crate::snapshot::Snapshot;
use crate::stop_table::RouteFilter;
use crate::timetable::NO_CHANGE;
use crate::transfer::{
    Clock, TransferArrival, TransferOutcome, TransferRequest, TransferSearch, TransferSeed,
    TransferSink, WalkRules,
};

/// A way to change from the ride, left at one stop, to the next ride.
#[derive(Debug, Clone, Copy)]
struct Change<P> {
    /// Where the next ride is boarded.
    board_position: u32,
    board_stop: StopId,
    board_time: Time,
    /// The walk there and its cost, or `None` for a change at the stop the ride is left at.
    walk: Option<(Seconds, P)>,
    /// Seconds from when the rider can board until the next ride leaves.
    wait: i32,
}

impl<P> Change<P> {
    /// The order changes are preferred in: the least walking, then the least waiting, then the
    /// earliest position.
    fn rank(&self) -> (i32, i32, u32) {
        (
            self.walk.as_ref().map_or(0, |(cost, _)| cost.as_i32()),
            self.wait,
            self.board_position,
        )
    }
}

/// Where the next ride can be boarded: each position before it alights that lets the rider on,
/// with its stop and departure.
struct Boardings {
    positions: Vec<(u32, StopId, Time)>,
}

/// Collects the cheapest walk to each stop a single-seed transfer search reports.
struct WalkSink<P> {
    /// Per wanted stop: the earliest clock reported and the walk's handle.
    best: Vec<(StopId, Option<(i32, P)>)>,
}

impl<P: Copy> TransferSink<P> for WalkSink<P> {
    fn reach(&mut self, arrival: TransferArrival<P>) {
        for (stop, best) in &mut self.best {
            if *stop == arrival.stop
                && best.is_none_or(|(clock, _)| arrival.clock.seconds() < clock)
            {
                *best = Some((arrival.clock.seconds(), arrival.parent));
            }
        }
    }
}

/// Moves where each journey from a ride leaves it to the latest stop from which the rider still
/// boards the same next trip; see the module's documentation.
///
/// # Errors
///
/// If `interrupt` asks to stop, or a transfer search fails.
///
/// # Performance
///
/// One single-seed transfer search per stop of the ride that is tried and needs a walk, from the
/// ride's last stop back to where the search left it, stopping at the first that works. Only
/// stops the ride reaches before the next trip's last useful departure are tried.
pub(super) fn stay_seated<S: TransferSearch>(
    snapshot: &Snapshot,
    filter: RouteFilter,
    journeys: &mut [Journey<S::Walk>],
    transfers: &mut S,
    interrupt: &dyn Fn() -> bool,
) -> Result<(), SearchError<S::Error>> {
    for journey in journeys {
        seat_journey(snapshot, filter, journey, transfers, interrupt)?;
    }
    Ok(())
}

fn seat_journey<S: TransferSearch>(
    snapshot: &Snapshot,
    filter: RouteFilter,
    journey: &mut Journey<S::Walk>,
    transfers: &mut S,
    interrupt: &dyn Fn() -> bool,
) -> Result<(), SearchError<S::Error>> {
    let Some(Leg::Ride(ride)) = journey.legs.first() else {
        return Ok(());
    };
    let ride = *ride;
    // The next ride, after a change at the stop or a walk; none when the rider walks to the
    // destination from the ride.
    let next_index = match journey.legs.get(1) {
        Some(Leg::Ride(_)) => 1,
        Some(Leg::Transfer { .. }) => 2,
        _ => return Ok(()),
    };
    let Some(Leg::Ride(next)) = journey.legs.get(next_index) else {
        return Ok(());
    };
    let next = *next;
    if (next.lane, next.row) == (ride.lane, ride.row) {
        // Getting back on the same trip: there is nothing to stay seated through.
        return Ok(());
    }
    let boardings = boardings(snapshot, filter, &next);
    let Some(last_departure) = boardings
        .positions
        .iter()
        .map(|&(_, _, time)| time.into_inner())
        .max()
    else {
        return Ok(());
    };
    let Some(lane) = snapshot.lane(ride.lane) else {
        return Ok(());
    };
    let stop_count = lane.stop_count;
    let route_stops = snapshot.arena(ride.lane.arena()).lane_stops(lane);

    // From the ride's last stop back, the first that still makes the change is the latest.
    for position in (ride.alight_position + 1..stop_count).rev() {
        let Some(event) = snapshot.lane_event(ride.lane, ride.row, position) else {
            continue;
        };
        let Some(&stop) = route_stops.get(position as usize) else {
            continue;
        };
        let arrival = event.arrival.into_inner();
        if arrival > last_departure {
            continue;
        }
        let Some(rules) = snapshot.lane_rules(ride.lane, position, filter) else {
            continue;
        };
        if !rules.drop_off {
            continue;
        }
        let change = best_change(snapshot, &boardings, (stop, arrival), transfers, interrupt)?;
        if let Some(change) = change {
            let walk = change
                .walk
                .map(|(cost, parent)| (cost, transfers.walk(parent)));
            apply(
                journey,
                (ride, next, next_index),
                (position, stop, event.arrival),
                &change,
                walk,
            );
            return Ok(());
        }
    }
    Ok(())
}

/// The positions of `next` before its alighting where the rider may board under `filter`.
fn boardings(snapshot: &Snapshot, filter: RouteFilter, next: &Ride) -> Boardings {
    let stops = snapshot.lane(next.lane).map_or(&[][..], |lane| {
        snapshot.arena(next.lane.arena()).lane_stops(lane)
    });
    let positions = (0..next.alight_position)
        .filter_map(|position| {
            let rules = snapshot.lane_rules(next.lane, position, filter)?;
            if !rules.pickup {
                return None;
            }
            let event = snapshot.lane_event(next.lane, next.row, position)?;
            Some((position, *stops.get(position as usize)?, event.departure))
        })
        .collect();
    Boardings { positions }
}

/// The preferred way to board the next ride after leaving the ride at `stop` at `arrival`, if
/// there is any: at the stop itself after its change time, unless changing there is
/// forbidden, or after a walk the transfer search finds, costed as the search costs it.
fn best_change<S: TransferSearch>(
    snapshot: &Snapshot,
    boardings: &Boardings,
    (stop, arrival): (StopId, i32),
    transfers: &mut S,
    interrupt: &dyn Fn() -> bool,
) -> Result<Option<Change<S::Parent>>, SearchError<S::Error>> {
    let mut best: Option<Change<S::Parent>> = None;
    let mut consider = |change: Change<S::Parent>| {
        if best.as_ref().is_none_or(|best| change.rank() < best.rank()) {
            best = Some(change);
        }
    };

    let change_time = snapshot
        .min_change
        .get(stop.index())
        .copied()
        .unwrap_or(NO_CHANGE);
    let mut elsewhere = Vec::new();
    for &(position, board_stop, departure) in &boardings.positions {
        let departs = departure.into_inner();
        if departs < arrival {
            continue;
        }
        if board_stop == stop {
            if change_time != NO_CHANGE && arrival + change_time <= departs {
                consider(Change {
                    board_position: position,
                    board_stop,
                    board_time: departure,
                    walk: None,
                    wait: departs - arrival - change_time,
                });
            }
        } else {
            elsewhere.push((position, board_stop, departure));
        }
    }
    if elsewhere.is_empty() {
        return Ok(best);
    }

    let Some(bound) = elsewhere
        .iter()
        .map(|&(_, _, departure)| departure.into_inner())
        .max()
    else {
        return Ok(best);
    };
    let mut sink = WalkSink {
        best: elsewhere.iter().map(|&(_, stop, _)| (stop, None)).collect(),
    };
    let seeds = [TransferSeed {
        stop,
        clock: Clock(arrival),
    }];
    transfers.begin_run(Direction::Forward);
    let request = TransferRequest {
        direction: Direction::Forward,
        seeds: &seeds,
        // A walk reaching a stop after the next trip's last departure there misses it.
        upper_bound: Clock(bound.saturating_add(1)),
        change_margin: snapshot.change_margin(),
        rules: WalkRules {
            times: &snapshot.transfer_times,
            max_time: snapshot.max_transfer_time,
            pairs: &snapshot.base.pairs,
        },
        interrupt,
    };
    let outcome = transfers
        .search(&request, &mut sink)
        .map_err(SearchError::Transfer)?;
    if outcome == TransferOutcome::Interrupted {
        return Err(SearchError::Interrupted);
    }
    for &(position, board_stop, departure) in &elsewhere {
        let departs = departure.into_inner();
        let Some((_, Some((reached, parent)))) =
            sink.best.iter().find(|(stop, _)| *stop == board_stop)
        else {
            continue;
        };
        if *reached > departs {
            continue;
        }
        let Some(cost) = u32::try_from(reached - arrival)
            .ok()
            .and_then(|cost| Seconds::try_new(cost).ok())
        else {
            continue;
        };
        consider(Change {
            board_position: position,
            board_stop,
            board_time: departure,
            walk: Some((cost, *parent)),
            wait: departs - reached,
        });
    }
    Ok(best)
}

/// Rewrites a journey's ride to be left at `(position, stop, arrival)`, and its change to
/// `next`, the ride at `next_index`, to be `change`, walking `walk` when it walks.
fn apply<W, P>(
    journey: &mut Journey<W>,
    (mut ride, mut next, next_index): (Ride, Ride, usize),
    (position, stop, arrival): (u32, StopId, Time),
    change: &Change<P>,
    walk: Option<(Seconds, W)>,
) {
    ride.alight_position = position;
    ride.alight_stop = stop;
    ride.alight_time = arrival;
    next.board_position = change.board_position;
    next.board_stop = change.board_stop;
    next.board_time = change.board_time;
    let mut legs = vec![Leg::Ride(ride)];
    if let Some((duration, walk)) = walk {
        legs.push(Leg::Transfer {
            from: stop,
            to: change.board_stop,
            duration,
            walk,
        });
    }
    legs.push(Leg::Ride(next));
    journey.legs.splice(..=next_index, legs);
}
