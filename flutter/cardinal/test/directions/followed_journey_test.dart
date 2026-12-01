import 'dart:async';

import 'package:cardinal/directions/connections.dart';
import 'package:cardinal/directions/departure_legs.dart';
import 'package:cardinal/directions/directions.dart';
import 'package:cardinal/directions/followed_journey.dart';
import 'package:cardinal/directions/route_source.dart';
import 'package:cardinal/directions/transit_plan.dart';
import 'package:cardinal/store/store.dart';
import 'package:flutter_test/flutter_test.dart';

import '../fakes/fake_location.dart';
import '../fakes/fake_routes.dart';
import '../fakes/fake_transit.dart';

/// [seconds] after the fake plans' first journey leaves.
DateTime at(int seconds) =>
    DateTime.fromMillisecondsSinceEpoch((fakeStart + seconds) * 1000);

final from = RouteEndpoint.place(
  Place(id: 'a', kind: 'poi', name: 'A', center: const LngLat(0.5, 2)),
);
final to = RouteEndpoint.place(
  Place(id: 'b', kind: 'poi', name: 'B', center: const LngLat(1, 3.9)),
);

/// A plan of one journey for each of [tags], which tell their trips apart.
TransitPlan planOf(List<String> tags) =>
    fakePlan(journeys: tags.length, tags: tags);

/// [planOf]'s journeys' JSON, for [tags].
List<Object?> journeysOf(List<String> tags) =>
    fakePlanJson(journeys: tags.length, tags: tags)['journeys']!
        as List<Object?>;

/// A plan of [journeys], as [fakePlanJson] has them.
TransitPlan planOfJourneys(List<Object?> journeys) =>
    TransitPlan.fromJson({...fakePlanJson(), 'journeys': journeys});

/// [fakePlanJson]'s journey, with [tag], as a plan would have it on its 40 twelve
/// minutes later (`t40c`), each ride on one trip, and the same Link.
Map<String, Object?> laterJourneyJson(String tag) {
  final journey =
      (fakePlanJson(tags: [tag])['journeys']! as List).single
          as Map<String, Object?>;
  final bus = (journey['legs']! as List)[1] as Map<String, Object?>;
  (bus['trip']! as Map)['trip_id'] = 't40c$tag';
  bus['segments'] = <Object>[];
  for (final d in (bus['departures']! as List).cast<Map<String, Object?>>()) {
    if (d['trip_id'] == 't40c$tag') {
      d['suggested'] = true;
    } else {
      d.remove('suggested');
    }
  }
  return journey;
}

/// The trips taken, ride by ride, or null where a ride isn't made.
List<String?> trips(ConnectionChain chain) => [
  for (final r in chain.rides) r.made ? r.departure?.tripId : null,
];

/// The index of [trip] among ride [ride]'s departures.
int indexOf(ConnectionChain chain, int ride, String trip) =>
    chain.rides[ride].departures.indexWhere((d) => d.tripId == trip);

void main() {
  late FakeTransit transit;
  late DepartureLegs legs;
  late DateTime now;

  setUp(() {
    transit = FakeTransit();
    legs = DepartureLegs(transit);
    addTearDown(legs.dispose);
    now = at(0);
  });

  /// Follows the journey at [index] of [plan], counting how often it tells its
  /// listeners.
  (FollowedJourney, List<int>) follow(TransitPlan plan, {int index = 0}) {
    final journey = FollowedJourney(
      plan: plan,
      index: index,
      from: from,
      to: to,
      access: TransitAccess.wheelchair,
      legs: legs,
      source: transit,
      clock: () => now,
    );
    addTearDown(journey.close);
    final told = [0];
    journey.addListener(() => told[0]++);
    return (journey, told);
  }

  test('starts on the plan\'s journey, each ride on its own departure', () {
    final plan = planOf(['-x', '-y']);
    final (journey, _) = follow(plan, index: 1);
    expect(journey.chain.journey, same(plan.journeys[1]));
    expect(journey.key, journeyKeys(plan.journeys)[1]);
    expect(trips(journey.chain), ['t40-y', 'link-y']);
    expect(journey.closed, isFalse);
    // The plan's own departures need no legs.
    expect(transit.rides, isEmpty);
  });

  test('a departure chosen re-times the journey, and has its leg fetched', () {
    final (journey, told) = follow(planOf(['-x']));
    journey.select(0, indexOf(journey.chain, 0, 't40c-x'));
    expect(trips(journey.chain), ['t40c-x', 'link-x']);
    expect(told.single, 1);
    expect(transit.rides.single.query.tripId, 't40c-x');
    expect(transit.rides.single.access, TransitAccess.wheelchair);
  });

  group('following plans', () {
    test('a newer plan with the journey: on the journey as it has it, the '
        'choices kept', () {
      final (journey, told) = follow(planOf(['-x', '-y']));
      journey.select(0, indexOf(journey.chain, 0, 't40c-x'));
      final chosen = trips(journey.chain);
      // The journey, now second.
      final fresh = planOf(['-y', '-x']);
      expect(journey.follow(fresh), isNull);
      expect(journey.chain.journey, same(fresh.journeys[1]));
      expect(journey.plan, same(fresh));
      expect(trips(journey.chain), chosen);
      expect(told.single, 2);
      expect(transit.departuresAsked, isEmpty);
    });

    test('the same plan again changes nothing', () {
      final plan = planOf(['-x']);
      final (journey, told) = follow(plan);
      final chain = journey.chain;
      expect(journey.follow(plan), isNull);
      expect(journey.chain, same(chain));
      expect(told.single, 0);
    });

    test('a newer plan with a journey of the departures taken: on that one, '
        'which is the one followed from then on', () {
      final (journey, _) = follow(planOf(['-x', '-y']));
      journey.select(0, indexOf(journey.chain, 0, 't40c-x'));
      final fresh = planOfJourneys([
        ...journeysOf(['-x']),
        laterJourneyJson('-x'),
        ...journeysOf(['-y']),
      ]);
      expect(journey.follow(fresh), 1);
      expect(journey.chain.journey, same(fresh.journeys[1]));
      expect(journey.key, journeyKeys(fresh.journeys)[1]);
      expect(journey.chain.rides.first.departure?.tripId, 't40c-x');
      expect(journey.chain.rides.first.suggested, isTrue);

      // A later plan without the journey first opened knows the one adopted.
      final later = planOfJourneys([
        ...journeysOf(['-y']),
        laterJourneyJson('-x'),
      ]);
      expect(journey.follow(later), isNull, reason: 'it is the same one');
      expect(journey.chain.journey, same(later.journeys[1]));
    });

    test('by trip and service day: a run of the trip on another day is '
        'another journey', () {
      final (journey, _) = follow(planOf(['-x']));
      final json = journeysOf(['-x']).single! as Map<String, Object?>;
      for (final leg in (json['legs']! as List).cast<Map<String, Object?>>()) {
        if (leg['trip'] case final Map<String, Object?> trip) {
          trip['start_date'] = '20261110';
        }
        for (final d
            in (leg['departures'] as List? ?? const [])
                .cast<Map<String, Object?>>()) {
          d['start_date'] = '20261110';
        }
      }
      final tomorrow = planOfJourneys([json]);
      journey.follow(tomorrow);
      expect(journey.chain.journey, isNot(same(tomorrow.journeys.single)));
      expect(transit.departuresAsked, isNotEmpty);
    });

    test('a newer plan without the journey: on the journey as it was, each '
        'ride\'s departures asked for, and taken once relisted', () async {
      final (journey, told) = follow(planOf(['-x']));
      final was = journey.chain.journey;
      journey.follow(planOf(['-y']));
      expect(journey.chain.journey, same(was));
      expect(told.single, 1);
      expect(transit.departuresAsked, hasLength(2));
      expect(
        transit.departuresAsked.map((q) => q.access),
        everyElement(TransitAccess.wheelchair),
      );

      var lookedUp = 0;
      journey.lookedUp.addListener(() => lookedUp++);
      transit.departuresAsked.first.answer.complete(
        fakeDepartures([('t40-x', 600), ('t40z', 1500)]),
      );
      await pumpEventQueue();
      expect(lookedUp, 1);
      // Waits to be taken, so nothing moves under a finger.
      expect(
        journey.chain.rides.first.departures.map((d) => d.tripId),
        isNot(contains('t40z')),
      );
      expect(told.single, 1);
      journey.relist();
      expect(journey.chain.rides.first.departures.map((d) => d.tripId), [
        't40-x',
        't40z',
      ]);
      expect(told.single, 2);
      // Nothing more to take.
      journey.relist();
      expect(told.single, 2);
    });

    test('a plan with the journey again forgets what was looked up', () async {
      final (journey, _) = follow(planOf(['-x']));
      journey.follow(planOf(['-y']));
      final asked = transit.departuresAsked.toList();
      journey.follow(planOf(['-x']));
      await pumpEventQueue();
      expect(asked.map((q) => q.aborted), everyElement(isTrue));
    });
  });

  test('the clock passing a departure re-times the journey', () {
    final (journey, told) = follow(planOf(['-x']));
    expect(journey.chain.missesAt, isNotNull);
    journey.at();
    expect(told.single, 0, reason: 'nothing changed');
    // The walk to the stop takes five minutes, and the 40 leaves at 600 s.
    now = at(301);
    journey.at();
    expect(told.single, 1);
    expect(journey.chain.rides.first.departure?.tripId, isNot('t40-x'));
  });

  group('planned again by itself', () {
    test(
      'asks for the trip as it was planned, and follows the answer',
      () async {
        final (journey, _) = follow(planOf(['-x']));
        final replanned = journey.replan();
        // Once at a time.
        await journey.replan();
        final question = transit.asked.single;
        expect(question.from, from.point);
        expect(question.to, to.point);
        expect(question.access, TransitAccess.wheelchair);
        final fresh = planOf(['-y', '-x']);
        question.answer.complete(fresh);
        await replanned;
        expect(journey.plan, same(fresh));
        expect(journey.chain.journey, same(fresh.journeys[1]));
      },
    );

    test('a plan that fails changes nothing', () async {
      final (journey, told) = follow(planOf(['-x']));
      final chain = journey.chain;
      final replanned = journey.replan();
      transit.asked.single.answer.completeError(
        const TransitPlanError('internal', 'nope'),
      );
      await replanned;
      expect(journey.chain, same(chain));
      expect(told.single, 0);
      // And it can be asked again.
      unawaited(journey.replan());
      expect(transit.asked, hasLength(2));
    });

    test('closed meanwhile, the answer is given up on', () async {
      final (journey, _) = follow(planOf(['-x']));
      final chain = journey.chain;
      final replanned = journey.replan();
      journey.close();
      transit.asked.single.answer.complete(planOf(['-y', '-x']));
      await replanned;
      expect(journey.chain, same(chain));
    });
  });

  group('held', () {
    test('a newer plan waits, the newest pending one wins, and the last '
        'release follows it', () {
      final (journey, told) = follow(planOf(['-x', '-y']));
      final chain = journey.chain;
      final first = journey.hold();
      final second = journey.hold();
      expect(journey.follow(planOf(['-y', '-x'])), isNull);
      final newest = planOf(['-z', '-x']);
      expect(journey.follow(newest), isNull);
      expect(journey.chain, same(chain));
      expect(told.single, 0);

      first();
      // Calling it again doesn't release the other's hold.
      first();
      expect(journey.chain, same(chain));
      expect(told.single, 0);

      second();
      expect(journey.plan, same(newest));
      expect(journey.chain.journey, same(newest.journeys[1]));
      expect(told.single, 1);
    });

    test('a plan asked for again arrives pending too', () async {
      final (journey, _) = follow(planOf(['-x']));
      final chain = journey.chain;
      final release = journey.hold();
      final replanned = journey.replan();
      final fresh = planOf(['-y', '-x']);
      transit.asked.single.answer.complete(fresh);
      await replanned;
      expect(journey.chain, same(chain));
      release();
      expect(journey.plan, same(fresh));
    });

    test('released with nothing pending, nothing changes', () {
      final (journey, told) = follow(planOf(['-x']));
      final chain = journey.chain;
      journey.hold()();
      expect(journey.chain, same(chain));
      expect(told.single, 0);
    });

    test('closed while held, the pending plan is dropped', () {
      final (journey, told) = follow(planOf(['-x']));
      final chain = journey.chain;
      final release = journey.hold();
      journey.follow(planOf(['-y', '-x']));
      journey.close();
      release();
      expect(journey.chain, same(chain));
      expect(told.single, 1);
    });
  });

  test(
    'closing tells its listeners, gives up what is asked, and ends it',
    () async {
      final (journey, told) = follow(planOf(['-x']));
      journey.follow(planOf(['-y']));
      final asked = transit.departuresAsked.toList();
      final chain = journey.chain;
      journey.close();
      expect(journey.closed, isTrue);
      expect(told.single, 2);
      await pumpEventQueue();
      expect(asked.map((q) => q.aborted), everyElement(isTrue));
      // The journey as it last was, and nothing more taken.
      journey
        ..select(0, 3)
        ..follow(planOf(['-x']))
        ..at()
        ..relist()
        ..close();
      expect(journey.chain, same(chain));
      expect(told.single, 2);
    },
  );

  test('lives on after the directions it was planned with are gone', () async {
    final directions = Directions(
      routes: FakeRoutes(),
      transit: transit,
      location: FakeLocation(),
    );
    directions
      ..setEndpoint(RouteField.from, from)
      ..setEndpoint(RouteField.to, to)
      ..setMode(TravelMode.transit);
    transit.asked.single.answer.complete(planOf(['-x']));
    await pumpEventQueue();
    final journey = FollowedJourney(
      plan: directions.plan!,
      index: directions.selectedJourney,
      from: directions.from!,
      to: directions.to!,
      access: directions.transitAccess,
      legs: legs,
      source: transit,
      clock: () => now,
    );
    addTearDown(journey.close);
    directions.dispose();

    journey.select(0, indexOf(journey.chain, 0, 't40c-x'));
    final replanned = journey.replan();
    final fresh = planOfJourneys([laterJourneyJson('-x')]);
    transit.asked.last.answer.complete(fresh);
    await replanned;
    expect(journey.chain.journey, same(fresh.journeys.single));
    expect(journey.chain.rides.first.departure?.tripId, 't40c-x');
  });
}
