import 'dart:async';

import 'package:cardinal/navigation/location_activity.dart';
import 'package:cardinal/navigation/navigation_location.dart';
import 'package:cardinal/navigation/shared_fixes.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:geolocator/geolocator.dart';
import 'package:routing/routing.dart';

Position position({
  double accuracy = 4,
  double heading = 271.5,
  double headingAccuracy = 8,
  double speed = 12,
  double speedAccuracy = 0.5,
  bool measured = true,
}) => Position(
  longitude: 1.52,
  latitude: 42.5,
  timestamp: DateTime.fromMillisecondsSinceEpoch(1763000001234),
  accuracy: accuracy,
  altitude: 0,
  altitudeAccuracy: 0,
  heading: heading,
  headingAccuracy: headingAccuracy,
  speed: speed,
  speedAccuracy: speedAccuracy,
  hasAccuracy: measured,
  hasHeading: measured,
  hasHeadingAccuracy: measured,
  hasSpeed: measured,
  hasSpeedAccuracy: measured,
);

void main() {
  test('a fix keeps its course, speed, their accuracies, and its time', () {
    final fix = navLocation(position());
    expect(fix.lat, 42.5);
    expect(fix.lng, 1.52);
    expect(fix.horizontalAccuracy, 4);
    expect(fix.course, 271.5);
    expect(fix.courseAccuracy, 8);
    expect(fix.speed, 12);
    expect(fix.speedAccuracy, 0.5);
    expect(fix.timestampMs, 1763000001234);
  });

  test("what wasn't measured is left out, not taken as 0", () {
    final fix = navLocation(position(heading: 0, speed: 0, measured: false));
    expect(fix.horizontalAccuracy, double.infinity);
    expect(fix.course, isNull);
    expect(fix.courseAccuracy, isNull);
    expect(fix.speed, isNull);
    expect(fix.speedAccuracy, isNull);
  });

  test("Core Location's -1 for no course or speed is left out", () {
    final fix = navLocation(
      position(heading: -1, headingAccuracy: -1, speed: -1, speedAccuracy: -1),
    );
    expect(fix.course, isNull);
    expect(fix.courseAccuracy, isNull);
    expect(fix.speed, isNull);
    expect(fix.speedAccuracy, isNull);
  });

  group('on Android and iOS', () {
    TestWidgetsFlutterBinding.ensureInitialized();
    final messenger =
        TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    // geolocator's position channels, which the map's location dot listens on: its
    // Android plugin's, and the default one tests run with.
    const geolocatorUpdates = [
      EventChannel('flutter.baseflow.com/geolocator_updates_android'),
      EventChannel('flutter.baseflow.com/geolocator_updates'),
    ];

    tearDown(() {
      debugDefaultTargetPlatformOverride = null;
      messenger.setMockStreamHandler(PlatformNavigationSource.channel, null);
      messenger.setMockMethodCallHandler(
        PlatformNavigationSource.backgroundChannel,
        null,
      );
      for (final channel in geolocatorUpdates) {
        messenger.setMockStreamHandler(channel, null);
      }
    });

    test("navigation's fixes are its own, not geolocator's", () {
      debugDefaultTargetPlatformOverride = TargetPlatform.android;
      expect(deviceNavigationSource(), isA<PlatformNavigationSource>());
      debugDefaultTargetPlatformOverride = TargetPlatform.iOS;
      expect(deviceNavigationSource(), isA<PlatformNavigationSource>());
      debugDefaultTargetPlatformOverride = TargetPlatform.linux;
      expect(deviceNavigationSource(), isA<GeolocatorNavigationSource>());
    });

    test(
      "listens on its own channel, once a second, with the dot's stream open",
      () async {
        final geolocatorListens = <Object?>[];
        for (final channel in geolocatorUpdates) {
          messenger.setMockStreamHandler(
            channel,
            MockStreamHandler.inline(
              onListen: (arguments, events) => geolocatorListens.add(arguments),
            ),
          );
        }
        final navigationListens = <Object?>[];
        MockStreamHandlerEventSink? sink;
        messenger.setMockStreamHandler(
          PlatformNavigationSource.channel,
          MockStreamHandler.inline(
            onListen: (arguments, events) {
              navigationListens.add(arguments);
              sink = events;
            },
          ),
        );
        debugDefaultTargetPlatformOverride = TargetPlatform.android;
        // The dot, as `GeolocatorSource` asks.
        final dot = Geolocator.getPositionStream(
          locationSettings: AndroidSettings(
            intervalDuration: const Duration(seconds: 5),
            distanceFilter: 2,
          ),
        ).listen((_) {});
        await pumpEventQueue();
        expect(geolocatorListens, hasLength(1));

        final fixes = <NavLocation>[];
        final navigation = PlatformNavigationSource()
            .fixes(LocationActivity.driving)
            .listen(fixes.add);
        await pumpEventQueue();
        expect(navigationListens, [
          {'intervalMs': 1000, 'activity': 'driving', 'background': false},
        ]);
        // Nothing more asked of geolocator.
        expect(geolocatorListens, hasLength(1));

        sink!.success({
          'latitude': 42.5,
          'longitude': 1.52,
          'timestamp': 1763000001234,
          'accuracy': 4.0,
        });
        await pumpEventQueue();
        expect(fixes.single.lat, 42.5);
        expect(fixes.single.horizontalAccuracy, 4);
        await navigation.cancel();
        await dot.cancel();
      },
    );

    group('with the screen off only when asked for', () {
      late List<Object?> listens;
      late List<MethodCall> told;
      late SharedFixes shared;

      setUp(() {
        listens = [];
        told = [];
        messenger.setMockStreamHandler(
          PlatformNavigationSource.channel,
          MockStreamHandler.inline(
            onListen: (arguments, events) => listens.add(arguments),
          ),
        );
        messenger.setMockMethodCallHandler(
          PlatformNavigationSource.backgroundChannel,
          (call) async {
            told.add(call);
            return null;
          },
        );
        shared = SharedFixes(PlatformNavigationSource());
      });

      Object? background(Object? listen) => (listen! as Map)['background'];

      test('on iOS, foreground fixes start without it, and it follows '
          'SharedFixes.background as listeners come and go', () async {
        debugDefaultTargetPlatformOverride = TargetPlatform.iOS;
        // Trip details or go mode's auto-start: the foreground only.
        final details = shared.fixes(LocationActivity.walking).listen((_) {});
        await pumpEventQueue();
        expect(listens.map(background), [false]);
        expect(told, isEmpty);

        // Go tapped: go mode needs them with the screen off, told at once,
        // without listening again (the activity is the same).
        final go = shared
            .fixes(LocationActivity.walking, background: true)
            .listen((_) {});
        await pumpEventQueue();
        expect(listens, hasLength(1));
        expect(told.map((c) => (c.method, c.arguments)), [
          ('setBackground', true),
        ]);

        // Go mode ends with trip details still listening: back to the foreground.
        await go.cancel();
        await pumpEventQueue();
        expect(told.map((c) => c.arguments), [true, false]);
        expect(shared.background.value, isFalse);

        await details.cancel();
        await pumpEventQueue();
        expect(told, hasLength(2));
      });

      test('on iOS, a stream that needs it from the start says so as it '
          'starts, and a restart for another activity keeps it', () async {
        debugDefaultTargetPlatformOverride = TargetPlatform.iOS;
        final navigation = shared
            .fixes(LocationActivity.walking, background: true)
            .listen((_) {});
        await pumpEventQueue();
        expect(listens.map(background), [true]);
        expect(told.map((c) => c.arguments), [true]);
        // Go mode's on board, after the walk's turn-by-turn: transit, the
        // stream started over for it, still with the screen off.
        // Let go of and taken again at once, as go mode does.
        unawaited(navigation.cancel());
        final riding = shared
            .fixes(LocationActivity.transit, background: true)
            .listen((_) {});
        await pumpEventQueue();
        expect(listens.map(background), [true, true]);
        expect(told.map((c) => c.arguments), [true]);
        await riding.cancel();
        await pumpEventQueue();
        expect(told.map((c) => c.arguments), [true, false]);
      });

      test('on Android, nothing more is told: its foreground service follows '
          'SharedFixes.background', () async {
        debugDefaultTargetPlatformOverride = TargetPlatform.android;
        final go = shared
            .fixes(LocationActivity.walking, background: true)
            .listen((_) {});
        await pumpEventQueue();
        expect(listens.map(background), [true]);
        await go.cancel();
        await pumpEventQueue();
        expect(told, isEmpty);
      });
    });

    test('errors say why fixes stopped', () async {
      MockStreamHandlerEventSink? sink;
      messenger.setMockStreamHandler(
        PlatformNavigationSource.channel,
        MockStreamHandler.inline(
          onListen: (arguments, events) => sink = events,
        ),
      );
      final problems = <LocationProblem>[];
      final navigation = PlatformNavigationSource()
          .fixes(LocationActivity.walking)
          .listen(
            (_) {},
            onError: (Object e) =>
                problems.add((e as NavigationLocationError).problem),
          );
      await pumpEventQueue();
      sink!.error(code: 'off');
      sink!.error(code: 'denied');
      sink!.error(code: 'failed');
      await pumpEventQueue();
      expect(problems, [
        LocationProblem.off,
        LocationProblem.denied,
        LocationProblem.failed,
      ]);
      await navigation.cancel();
    });
  });

  group('a fix from Android', () {
    test('keeps what was measured', () {
      final fix = navLocationFromMap({
        'latitude': 42.5,
        'longitude': 1.52,
        'timestamp': 1763000001234,
        'accuracy': 4.0,
        'heading': 271.5,
        'heading_accuracy': 8.0,
        'speed': 12.0,
        'speed_accuracy': 0.5,
      });
      expect(fix.lat, 42.5);
      expect(fix.lng, 1.52);
      expect(fix.horizontalAccuracy, 4);
      expect(fix.course, 271.5);
      expect(fix.courseAccuracy, 8);
      expect(fix.speed, 12);
      expect(fix.speedAccuracy, 0.5);
      expect(fix.timestampMs, 1763000001234);
    });

    test("leaves out what wasn't measured", () {
      final fix = navLocationFromMap({
        'latitude': 42.5,
        'longitude': 1.52,
        'timestamp': 1763000001234,
      });
      expect(fix.horizontalAccuracy, double.infinity);
      expect(fix.course, isNull);
      expect(fix.courseAccuracy, isNull);
      expect(fix.speed, isNull);
      expect(fix.speedAccuracy, isNull);
    });
  });
}
