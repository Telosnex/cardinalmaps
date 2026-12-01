import 'dart:async';

import 'package:cardinal/directions/connections.dart';
import 'package:cardinal/directions/directions_page.dart';
import 'package:cardinal/directions/route_source.dart';
import 'package:cardinal/directions/transit_plan.dart' show TransitAccess;
import 'package:cardinal/directions/trip_details_page.dart';
import 'package:cardinal/go/go_auto_start.dart';
import 'package:cardinal/go/go_controller.dart';
import 'package:cardinal/go/go_page.dart';
import 'package:cardinal/go/go_prompts.dart';
import 'package:cardinal/navigation/shared_fixes.dart';
import 'package:cardinal/settings/settings_page.dart';
import 'package:cupertino_ui/cupertino_ui.dart' show CupertinoAlertDialog;
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';
import 'package:routing/routing.dart' show NavLocation;

import '../directions/picker_harness.dart';
import '../fakes/fake_navigation.dart';
import 'go_fakes.dart';
import 'go_journey.dart';

/// About 100 m north of [p], along the 40's line from stop A.
Point _north(Point p, [double meters = 100]) => (p.$1 + meters / 111195, p.$2);

/// About 100 m east of [p], off the 40's line.
Point _east(Point p, [double meters = 100]) =>
    (p.$1, p.$2 + meters / (111195 * 0.6743));

/// A fix at [p] taken at [time].
NavLocation _fix(Point p, DateTime time, {double? speed}) =>
    fakeFix(p.$1, p.$2, speed: speed, timestampMs: time.millisecondsSinceEpoch);

typedef _Harness = ({
  Picker picker,
  FakeNavigationLocation location,
  FakePlanner planner,
});

/// Directions to [goTrip]'s journey alone, with go mode on fixes the test sends, at
/// minute [minute].
_Harness _harness({int minute = 4}) {
  final location = FakeNavigationLocation();
  final planner = FakePlanner();
  final picker = Picker()..transit.immediately = planOf(goTrip().journey);
  picker.now = at(minute);
  picker.go = GoController(
    location: SharedFixes(location),
    planner: planner,
    source: picker.transit,
    clock: () => picker.now,
  );
  addTearDown(picker.go!.dispose);
  return (picker: picker, location: location, planner: planner);
}

/// Opens Trip details of the journey.
Future<GoRouter> _openTripDetails(
  WidgetTester tester,
  Picker picker, {
  TargetPlatform? platform,
}) async {
  final router = await picker.open(tester, platform: platform);
  await showMode(tester, TravelMode.transit);
  await tester.tap(
    find.descendant(of: footer, matching: find.text('Trip details')),
  );
  await tester.pumpAndSettle();
  expect(find.byType(TripDetailsPage), findsOneWidget);
  return router;
}

/// The rider at stop A (or [at]), then [to], at the picker's time.
Future<void> _leaveStop(
  WidgetTester tester,
  _Harness h,
  Point to, {
  double? speed,
  Point at = stopA,
}) async {
  h.location.send(_fix(at, h.picker.now));
  h.picker.now = h.picker.now.add(const Duration(seconds: 20));
  h.location.send(_fix(to, h.picker.now, speed: speed));
  await tester.pumpAndSettle();
}

Finder _inSheet(String text) => find.descendant(
  of: find.byType(ChangeLineSheet),
  matching: find.text(text),
);

Finder get _dialog => find.textContaining('Looks like you boarded');

Future<void> _end(WidgetTester tester, Picker picker) async {
  unawaited(picker.go!.end());
  await tester.pumpAndSettle();
}

void main() {
  group('BoardingWatch', () {
    final chain = ConnectionChain(goTrip().journey);
    final now = at(5);
    Boarding? leave(Point from, Point to) {
      final watch = BoardingWatch();
      watch.take(_fix(from, now), chain, (_) => null, now);
      return watch.take(_fix(to, now), chain, (_) => null, now);
    }

    test('boarded along the line, past the stop, at any speed', () {
      expect(leave(stopA, _north(stopA)), (ride: 0, at: now));
      final walking = BoardingWatch()
        ..take(_fix(stopA, now), chain, (_) => null, now);
      expect(
        walking.take(
          _fix(_north(stopA), now, speed: 1),
          chain,
          (_) => null,
          now,
        ),
        (ride: 0, at: now),
      );
    });

    test('a later ride boarded from its stop', () {
      expect(leave(stopC, _north(stopC)), (ride: 1, at: now));
    });

    test('quiet sideways, back the way the vehicle comes, and short of '
        'boardedDistance', () {
      expect(leave(stopA, _east(stopA)), isNull);
      expect(leave(stopA, (stopA.$1 - 0.0009, stopA.$2)), isNull);
      expect(leave(stopA, _north(stopA, 50)), isNull);
    });

    test('quiet along the line without having been at the stop', () {
      expect(leave(startPoint, _north(stopA)), isNull);
    });
  });

  testWidgets('boarding on Trip details asks, at walking speed too', (
    tester,
  ) async {
    final h = _harness();
    await _openTripDetails(tester, h.picker);
    expect(h.location.listening, isTrue);
    // Foreground only: no foreground service.
    expect(h.picker.go!.fixes.background.value, isFalse);
    await _leaveStop(tester, h, _north(stopA), speed: 1);
    expect(find.text('Looks like you boarded the 40'), findsOneWidget);
    expect(find.text('Go'), findsWidgets);
    expect(find.text('Change line'), findsOneWidget);
    // Backed out by back or a tap outside, with no button for it.
    expect(find.text('Not now'), findsNothing);
    // The fixes let go of while it asks.
    expect(h.location.listening, isFalse);
  });

  testWidgets('on iOS, Not now backs out: no dialog again this session', (
    tester,
  ) async {
    final h = _harness();
    await _openTripDetails(tester, h.picker, platform: TargetPlatform.iOS);
    await _leaveStop(tester, h, _north(stopA));
    expect(_dialog, findsOneWidget);
    expect(find.byType(CupertinoAlertDialog), findsOneWidget);
    await tester.tap(find.text('Not now'));
    await tester.pumpAndSettle();
    expect(_dialog, findsNothing);
    final go = h.picker.go!;
    expect(go.autoStartDeclined, isTrue);
    expect(go.state, GoState.idle);
    expect(h.location.listening, isFalse);
  });

  testWidgets('moving off sideways asks nothing', (tester) async {
    final h = _harness();
    await _openTripDetails(tester, h.picker);
    await _leaveStop(tester, h, _east(stopA));
    expect(_dialog, findsNothing);
    expect(h.location.listening, isTrue);
  });

  testWidgets('no auto-start while go mode follows another journey', (
    tester,
  ) async {
    final h = _harness();
    final go = h.picker.go!;
    final other = goTrip(secondRide: false);
    go.start(
      ConnectionChain(other.journey),
      destination: other.destination,
      access: TransitAccess.walking,
    );
    await _openTripDetails(tester, h.picker);
    await _leaveStop(tester, h, _north(stopA));
    expect(_dialog, findsNothing);
    expect(go.follows(other.journey), isTrue);
    await _end(tester, h.picker);
  });

  testWidgets('no auto-start while Trip details is not on screen', (
    tester,
  ) async {
    final h = _harness();
    await _openTripDetails(tester, h.picker);
    expect(h.location.listening, isTrue);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
    await tester.pump();
    expect(h.location.listening, isFalse);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pump();
    expect(h.location.listening, isTrue);
    // Back on the directions page, under it: nothing taken.
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(find.byType(DirectionsPage), findsOneWidget);
    expect(h.location.listening, isFalse);
  });

  testWidgets('no auto-start while Settings covers Trip details, and the stop '
      'the rider was at is forgotten', (tester) async {
    final h = _harness();
    final router = await _openTripDetails(tester, h.picker);
    expect(h.location.listening, isTrue);
    h.location.send(_fix(stopA, h.picker.now));
    await tester.pump();
    // Settings, over the sheet on the root navigator.
    unawaited(router.push(settingsLocation));
    await tester.pumpAndSettle();
    expect(find.byType(SettingsPage), findsOneWidget);
    expect(h.location.listening, isFalse);
    router.pop();
    await tester.pumpAndSettle();
    expect(find.byType(TripDetailsPage), findsOneWidget);
    expect(h.location.listening, isTrue);
    // Along the line from stop A, but the stop was forgotten under Settings.
    h.picker.now = h.picker.now.add(const Duration(seconds: 20));
    h.location.send(_fix(_north(stopA), h.picker.now));
    await tester.pumpAndSettle();
    expect(_dialog, findsNothing);
    await _leaveStop(tester, h, _north(stopA));
    expect(_dialog, findsOneWidget);
  });

  testWidgets(
    "Go starts go mode riding the departure boarded, the rest re-timed, with "
    'no "On the 40?" card',
    (tester) async {
      // A minute past the 40's, which Trip details has moved off by the clock.
      final h = _harness(minute: 6);
      await _openTripDetails(tester, h.picker);
      await _leaveStop(tester, h, _north(stopA));
      expect(find.text('Looks like you boarded the 40'), findsOneWidget);
      await tester.tap(find.widgetWithText(TextButton, 'Go'));
      await tester.pumpAndSettle();
      final go = h.picker.go!;
      expect(go.state, GoState.riding);
      expect(go.ride, 0);
      expect(go.chain!.rides[0].departure!.tripId, '40a');
      expect(go.chain!.rides[1].departure!.tripId, '8a');
      expect(go.notices.whereType<LineCorrection>(), isEmpty);
      expect(find.byType(GoPage), findsOneWidget);
      expect(find.byType(TripDetailsPage), findsNothing);
      // The other line that left then is offered from the ride's row.
      expect(go.lineChoices, isNotNull);
      await _end(tester, h.picker);
    },
  );

  testWidgets('a later ride boarded is ridden on the departure boarded, though '
      'the departure chosen before it would arrive too late for it', (
    tester,
  ) async {
    final h = _harness();
    await _openTripDetails(tester, h.picker);
    // The 40 at minute 21 chosen, which reaches C too late for the 8s at 20 and 30.
    final journey = tester
        .widget<GoAutoStart>(find.byType(GoAutoStart))
        .journey;
    journey.select(0, 3);
    await tester.pumpAndSettle();
    expect(journey.chain.rides[0].departure!.tripId, '40c');
    expect(journey.chain.rides[1].departure!.tripId, '8c');
    // The rider went to C another way, and boarded the 8 at minute 20.
    h.picker.now = at(20);
    await _leaveStop(tester, h, _north(stopC), at: stopC);
    expect(find.text('Looks like you boarded the 8'), findsOneWidget);
    await tester.tap(find.widgetWithText(TextButton, 'Go'));
    await tester.pumpAndSettle();
    final go = h.picker.go!;
    expect(go.state, GoState.riding);
    expect(go.ride, 1);
    expect(go.chain!.rides[1].departure!.tripId, '8a');
    await _end(tester, h.picker);
  });

  testWidgets('Change line onto another of the ride\'s departures starts '
      'riding it', (tester) async {
    final h = _harness(minute: 6);
    await _openTripDetails(tester, h.picker);
    await _leaveStop(tester, h, _north(stopA));
    await tester.tap(find.text('Change line'));
    await tester.pump();
    h.picker.transit.stopDeparturesAsked.last.answer.complete(
      stopDepartures([
        stopDeparture('7a', at(6), route: route7, arrives: at(17)),
      ]),
    );
    await tester.pumpAndSettle();
    expect(find.text('Which line are you on?'), findsOneWidget);
    await tester.tap(_inSheet('7'));
    await tester.pumpAndSettle();
    await tester.tap(find.widgetWithText(FilledButton, 'Change line'));
    await tester.pumpAndSettle();
    final go = h.picker.go!;
    expect(go.state, GoState.riding);
    expect(go.chain!.rides[0].departure!.tripId, '7a');
    expect(go.notices.whereType<TripRetimed>(), isEmpty);
    expect(go.replanning, isFalse);
    expect(find.byType(GoPage), findsOneWidget);
    await _end(tester, h.picker);
  });

  testWidgets("Change line onto a line that doesn't stop there plans again "
      'from it', (tester) async {
    final h = _harness(minute: 6);
    await _openTripDetails(tester, h.picker);
    await _leaveStop(tester, h, _north(stopA));
    await tester.tap(find.text('Change line'));
    await tester.pump();
    h.picker.transit.stopDeparturesAsked.last.answer.complete(
      stopDepartures([stopDeparture('44a', at(6, 30), route: route44)]),
    );
    await tester.pumpAndSettle();
    await tester.tap(_inSheet('44'));
    await tester.pumpAndSettle();
    await tester.tap(find.widgetWithText(FilledButton, 'Change line'));
    await tester.pumpAndSettle();
    final go = h.picker.go!;
    expect(go.state, GoState.riding);
    expect(go.chain!.rides[0].departure!.tripId, '40a');
    // Planned again from the 44: its trip on from the stop is looked up first.
    expect(go.replanning, isTrue);
    expect(h.picker.transit.rides.last.query.tripId, '44a');
    expect(find.byType(GoPage), findsOneWidget);
    await _end(tester, h.picker);
  });

  testWidgets('backing out means no dialog again this session, for any '
      'journey', (tester) async {
    final h = _harness();
    await _openTripDetails(tester, h.picker);
    await _leaveStop(tester, h, _north(stopA));
    expect(_dialog, findsOneWidget);
    // Tapping outside the dialog.
    await tester.tapAt(const Offset(8, 8));
    await tester.pumpAndSettle();
    expect(_dialog, findsNothing);
    final go = h.picker.go!;
    expect(go.autoStartDeclined, isTrue);
    expect(go.state, GoState.idle);
    expect(h.location.listening, isFalse);
    // Trip details opened again: no fixes taken, nothing asked.
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    await tester.tap(
      find.descendant(of: footer, matching: find.text('Trip details')),
    );
    await tester.pumpAndSettle();
    expect(find.byType(TripDetailsPage), findsOneWidget);
    expect(h.location.listening, isFalse);
  });
}
