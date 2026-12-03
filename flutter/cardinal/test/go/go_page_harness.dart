/// Go mode's screen over fakes: the app's sheet with a [GoController] of fakes, its
/// clock minute 0 of go mode's test journeys ([at]) plus what the test moves it on.
library;

import 'dart:async';

import 'package:cardinal/directions/connections.dart';
import 'package:cardinal/directions/transit_plan.dart' show TransitAccess;
import 'package:cardinal/go/go_controller.dart';
import 'package:cardinal/go/go_hero.dart';
import 'package:cardinal/go/go_page.dart';
import 'package:cardinal/go/go_signals.dart';
import 'package:cardinal/navigation/navigation_controller.dart';
import 'package:cardinal/navigation/shared_fixes.dart';
import 'package:cardinal/routes.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';
import 'package:routing/routing.dart' show NavLocation;

import '../fakes/fake_app.dart';
import '../fakes/fake_map.dart';
import '../fakes/fake_navigation.dart';
import '../fakes/fake_routes.dart';
import '../fakes/fake_transit.dart';
import 'go_fakes.dart';
import 'go_journey.dart';

/// Meters in a degree of latitude.
const metersPerDegree = 111195.0;

class GoScreen {
  GoScreen() {
    controller = GoController(
      location: SharedFixes(source),
      planner: planner,
      source: transit,
      clock: () => now,
    );
  }

  final planner = FakePlanner();
  final transit = FakeTransit();
  final source = FakeNavigationLocation();
  final map = FakeMap()..hasGround = true;
  final routes = FakeRoutes();
  final sessions = FakeSessions();
  late final NavigationController navigation = fakeNavigationController(
    sessions: sessions,
  );
  late final GoController controller;
  late GoTrip trip;
  late GoRouter router;

  /// What the controller and the screen take the time to be.
  DateTime now = at(0);

  GoState get state => controller.state;
  ConnectionChain get chain => controller.chain!;

  /// Starts go mode on [trip], where the rider is [from] if given, and opens its
  /// screen, at [scale] of the text, on [platform], in [brightness].
  Future<void> open(
    WidgetTester tester,
    GoTrip trip, {
    (double, double)? from,
    double scale = 1,
    TargetPlatform? platform,
    Brightness brightness = Brightness.light,
    Size size = appScreen,
  }) async {
    this.trip = trip;
    tester.platformDispatcher.textScaleFactorTestValue = scale;
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    router = await pumpFakeApp(
      tester,
      go: controller,
      transit: transit,
      routes: routes,
      map: map,
      navigation: navigation,
      clock: () => now,
      platform: platform,
      brightness: brightness,
      size: size,
    );
    controller.start(
      ConnectionChain(trip.journey),
      destination: trip.destination,
      access: TransitAccess.walking,
      at: from == null ? null : fix(from),
      startName: 'Maple Court',
      destinationName: 'Linden Books',
    );
    unawaited(router.push(goLocation));
    await tester.pumpAndSettle();
  }

  /// Ends go mode, so no timer outlives the test.
  Future<void> finish(WidgetTester tester) async {
    // Its fixes' fake may never say it's stopped them.
    unawaited(controller.end());
    await tester.pumpAndSettle();
  }

  /// A fix at [p] now.
  NavLocation fix((double, double) p, {double? speed = 0}) => NavLocation(
    lat: p.$1,
    lng: p.$2,
    horizontalAccuracy: 5,
    speed: speed,
    timestampMs: now.millisecondsSinceEpoch,
  );

  Future<void> send(
    WidgetTester tester,
    (double, double) p, {
    double? speed = 0,
  }) async {
    source.send(fix(p, speed: speed));
    await tester.pump();
  }

  /// Moves the clock on by [by], and the test's timers with it: in steps no longer than
  /// go mode's checks of its estimates ([estimateEvery]), so each check reads the
  /// clock as it is when it runs.
  Future<void> wait(WidgetTester tester, Duration by) async {
    var left = by;
    while (left > Duration.zero) {
      final step = left < estimateEvery ? left : estimateEvery;
      now = now.add(step);
      await tester.pump(step);
      left -= step;
    }
  }

  /// Moves the clock on to [time].
  Future<void> until(WidgetTester tester, DateTime time) =>
      wait(tester, time.difference(now));

  /// At [stop], then moving north from it like a bus, a second a fix, until boarding
  /// is noticed.
  Future<void> board(WidgetTester tester, (double, double) stop) async {
    await send(tester, stop);
    for (var i = 1; i <= boardedFixes; i++) {
      await wait(tester, const Duration(seconds: 1));
      await send(tester, (stop.$1 + 0.0001 * i * i, stop.$2), speed: 8);
    }
  }

  /// Waiting at A, from the start at minute 4.
  Future<void> waitAtA(WidgetTester tester, {double scale = 1}) async {
    await until(tester, at(4));
    await send(tester, stopA);
    expect(state, GoState.waiting);
  }
}

Finder get goPage => find.byType(GoPage);
Finder get hero => find.byType(GoHero);

/// The text of the hero, whatever its parts.
Finder inHero(String text) =>
    find.descendant(of: hero, matching: find.textContaining(text));
