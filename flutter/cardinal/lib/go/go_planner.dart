import '../directions/route_source.dart';
import '../directions/transit_plan.dart';
import '../store/store.dart' show LngLat;
import 'go_controller.dart';

/// Plans go mode's trip again on the transit source, as directions plan transit: on
/// the device ([OfflineTransitSource]).
///
/// Each takes the plan's best journey ([bestJourney]): a plan lists them by
/// departure, not best first.
class TransitGoPlanner implements GoPlanner {
  TransitGoPlanner(this._source);

  final TransitSource _source;

  @override
  Future<Journey?> fromHere({
    required LngLat from,
    required LngLat to,
    required TransitAccess access,
  }) async {
    final plan = await _source.plan(access: access, from: from, to: to);
    return bestJourney(plan.journeys);
  }

  @override
  Future<Journey?> fromRide({
    required RideOrigin from,
    required LngLat to,
    required TransitAccess access,
  }) async {
    final plan = await _source.planFromRide(ride: from, to: to, access: access);
    return bestJourney(plan.journeys);
  }
}

/// Of [journeys], the one that arrives first; on a tie, the one with fewer transfers;
/// then the one that leaves later, so the rider waits less. Null for none.
Journey? bestJourney(Iterable<Journey> journeys) {
  Journey? best;
  for (final journey in journeys) {
    if (best == null || _better(journey, best)) best = journey;
  }
  return best;
}

bool _better(Journey a, Journey b) {
  if (a.arrival != b.arrival) return a.arrival.isBefore(b.arrival);
  if (a.transfers != b.transfers) return a.transfers < b.transfers;
  return a.departure.isAfter(b.departure);
}
