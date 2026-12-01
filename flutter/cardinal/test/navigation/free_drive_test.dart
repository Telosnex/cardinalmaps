import 'dart:async';

import 'package:cardinal/navigation/location_activity.dart';
import 'package:cardinal/directions/route_source.dart';
import 'package:cardinal/navigation/navigation_controller.dart';
import 'package:fake_async/fake_async.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:routing/routing.dart';

import '../fakes/fake_navigation.dart';
import '../fakes/fake_routes.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  late FakeNavigationLocation location;
  late FakeRoadMatcher matcher;
  late NavigationController controller;
  var notified = 0;

  setUp(() {
    location = FakeNavigationLocation();
    matcher = FakeRoadMatcher();
    controller = fakeNavigationController(location: location, matcher: matcher)
      ..addListener(() => notified++);
    notified = 0;
  });

  tearDown(() => controller.dispose());

  final route = fakeRoute([
    [1.52, 42.50],
    [1.53, 42.51],
  ]);

  test('takes driving fixes only while it is on', () {
    fakeAsync((async) {
      expect(location.listening, isFalse);
      controller.setFreeDrive(true);
      expect(location.listening, isTrue);
      expect(location.activities, [LocationActivity.driving]);
      controller.setFreeDrive(false);
      async.flushMicrotasks();
      expect(location.listening, isFalse);
      expect(location.cancelled, 1);
    });
  });

  test('puts you where the roads match, heading the way the road goes', () {
    fakeAsync((async) {
      controller.setFreeDrive(true);
      matcher.answer = const MatchedPosition(
        lat: 42.501,
        lng: 1.521,
        kind: MatchKind.matched,
        heading: 80,
      );
      location.send(fakeFix(42.5, 1.52, course: 90, speed: 12));
      async.flushMicrotasks();
      expect(
        controller.freeDrive.value,
        const FreeDrivePosition(
          lat: 42.501,
          lng: 1.521,
          bearing: 80,
          speed: 12,
        ),
      );
      final (mode, fixes, :wheelchair) = matcher.asked.single;
      expect(mode, NavigationMode.driving);
      expect(fixes.single.lat, 42.5);
      expect(wheelchair, isFalse);
      // It's not the trip's: the controller's own listeners aren't told.
      expect(notified, 0);
      expect(controller.state, NavigationState.idle);
    });
  });

  test(
    'puts you at the fix when it can\'t be matched, keeping the bearing',
    () {
      fakeAsync((async) {
        controller.setFreeDrive(true);
        location.send(fakeFix(42.5, 1.52, course: 90, timestampMs: 1000));
        async.flushMicrotasks();
        expect(controller.freeDrive.value?.bearing, 90);
        // Standing still: no course.
        location.send(fakeFix(42.6, 1.6, timestampMs: 2000));
        async.flushMicrotasks();
        expect(
          controller.freeDrive.value,
          const FreeDrivePosition(lat: 42.6, lng: 1.6, bearing: 90),
        );
        // Matched with the fixes before it.
        expect(matcher.asked.last.$2, hasLength(2));
      });
    },
  );

  test('a trip takes its place on the same fixes, and it comes back after', () {
    fakeAsync((async) {
      controller.setFreeDrive(true);
      location.send(fakeFix(42.5, 1.52));
      async.flushMicrotasks();
      expect(controller.freeDrive.value, isNotNull);

      controller.start(
        route: route,
        mode: TravelMode.driving,
        wheelchair: false,
      );
      expect(controller.freeDrive.value, isNull);
      // Both drive, so the location service goes on as it was.
      expect(location.activities, [LocationActivity.driving]);
      expect(location.cancelled, 0);
      // The trip's fixes aren't free drive's to show. Too poor for the trip to start
      // from, it only keeps the trip's time.
      final asked = matcher.asked.length;
      location.send(fakeFix(42.5, 1.525, accuracy: 500));
      async.flushMicrotasks();
      expect(controller.freeDrive.value, isNull);
      expect(matcher.asked, hasLength(asked));
      expect(controller.lastFixAt, isNotNull);

      unawaited(controller.end());
      async.flushMicrotasks();
      expect(location.listening, isTrue);
      expect(location.cancelled, 0);
      location.send(fakeFix(42.5, 1.53));
      async.flushMicrotasks();
      expect(controller.freeDrive.value?.lng, 1.53);
    });
  });

  test('a walking trip has the location service walk, and drive after', () {
    fakeAsync((async) {
      controller.setFreeDrive(true);
      controller.start(
        route: route,
        mode: TravelMode.walking,
        wheelchair: false,
      );
      expect(location.activities, [
        LocationActivity.driving,
        LocationActivity.walking,
      ]);
      unawaited(controller.end());
      async.flushMicrotasks();
      expect(location.activities, [
        LocationActivity.driving,
        LocationActivity.walking,
        LocationActivity.driving,
      ]);
      expect(location.listening, isTrue);
    });
  });

  test('turned on during a trip, it shows nothing until the trip ends', () {
    fakeAsync((async) {
      controller.start(
        route: route,
        mode: TravelMode.driving,
        wheelchair: false,
      );
      controller.setFreeDrive(true);
      location.send(fakeFix(42.5, 1.52, accuracy: 500));
      async.flushMicrotasks();
      expect(controller.freeDrive.value, isNull);
      unawaited(controller.end());
      async.flushMicrotasks();
      expect(location.listening, isTrue);
      location.send(fakeFix(42.5, 1.53));
      async.flushMicrotasks();
      expect(controller.freeDrive.value?.lng, 1.53);
    });
  });

  test('a match that comes after free drive stopped is dropped', () {
    fakeAsync((async) {
      final held = Completer<MatchedPosition?>();
      final slow = _HeldMatcher(held.future);
      final controller = fakeNavigationController(
        location: location,
        matcher: slow,
      );
      controller.setFreeDrive(true);
      location.send(fakeFix(42.5, 1.52));
      async.flushMicrotasks();
      controller.setFreeDrive(false);
      held.complete(null);
      async.flushMicrotasks();
      expect(controller.freeDrive.value, isNull);
      controller.dispose();
    });
  });
}

class _HeldMatcher extends FakeRoadMatcher {
  _HeldMatcher(this.held);

  final Future<MatchedPosition?> held;

  @override
  Future<MatchedPosition?> match(
    NavigationMode mode,
    List<NavLocation> fixes, {
    required bool wheelchair,
  }) => held;
}
