import 'package:cardinal/directions/transit_plan.dart';
import 'package:cardinal/go/go_planner.dart';
import 'package:cardinal/store/store.dart' show LngLat;
import 'package:flutter_test/flutter_test.dart';

import '../fakes/fake_transit.dart';

/// A journey leaving [departs] and arriving [arrives] minutes after [fakeStart], on
/// [trips] vehicles.
Map<String, Object?> _journey(int departs, int arrives, {int trips = 1}) => {
  'departure': fakeStart + departs * 60,
  'arrival': fakeStart + arrives * 60,
  'duration_seconds': (arrives - departs) * 60,
  'trips': trips,
  'legs': <Object>[],
};

/// A plan of [journeys], by departure as the router lists them.
TransitPlan _plan(List<Map<String, Object?>> journeys) =>
    TransitPlan.fromJson({'journeys': journeys});

void main() {
  const to = LngLat(-122.33, 47.61);
  const access = TransitAccess.walking;

  test('takes the earliest arrival, then fewer transfers, then the later '
      'departure, whatever the plan lists first', () async {
    final transit = FakeTransit();
    final planner = TransitGoPlanner(transit);
    final plan = _plan([
      _journey(0, 40),
      _journey(2, 35, trips: 3),
      _journey(4, 35, trips: 2),
      _journey(6, 35, trips: 2),
      _journey(8, 50),
    ]);
    final here = planner.fromHere(
      from: const LngLat(-122.32, 47.60),
      to: to,
      access: access,
    );
    transit.asked.single.answer.complete(plan);
    expect(await here, same(plan.journeys[3]));

    final ride = planner.fromRide(
      from: (
        feed: 'metro',
        tripId: '44a',
        startDate: '20261109',
        nextStopId: 'A1',
        nextStopArrival: null,
      ),
      to: to,
      access: access,
    );
    final asked = transit.ridePlansAsked.single;
    expect(asked.ride.tripId, '44a');
    expect(asked.access, access);
    asked.answer.complete(plan);
    expect(await ride, same(plan.journeys[3]));
  });

  test('none of none', () async {
    final transit = FakeTransit(immediately: _plan([]));
    final planner = TransitGoPlanner(transit);
    expect(
      await planner.fromHere(
        from: const LngLat(-122.32, 47.60),
        to: to,
        access: access,
      ),
      isNull,
    );
  });
}
