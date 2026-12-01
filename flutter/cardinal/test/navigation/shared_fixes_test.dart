import 'dart:async';

import 'package:cardinal/navigation/location_activity.dart';
import 'package:cardinal/navigation/navigation_location.dart';
import 'package:cardinal/navigation/shared_fixes.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:routing/routing.dart';

import '../fakes/fake_navigation.dart';

/// What one stream of [SharedFixes] got: fixes by latitude, and errors.
class Taken {
  Taken(Stream<NavLocation> fixes) {
    subscription = fixes.listen(
      (fix) => lats.add(fix.lat),
      onError: (Object error) => errors.add(error),
      onDone: () => done = true,
    );
  }

  late final StreamSubscription<NavLocation> subscription;
  final lats = <double>[];
  final errors = <Object>[];
  bool done = false;

  Iterable<LocationProblem?> get problems =>
      errors.map((e) => e is NavigationLocationError ? e.problem : null);

  Future<void> cancel() => subscription.cancel();
}

/// Lets the current task end, and its microtasks run.
Future<void> pumpTask() => Future<void>.delayed(Duration.zero);

void main() {
  late FakeNavigationLocation source;
  late SharedFixes shared;

  setUp(() {
    source = FakeNavigationLocation();
    shared = SharedFixes(source);
  });

  test('nothing is listened to until a stream is', () {
    final fixes = shared.fixes(LocationActivity.walking);
    expect(source.listening, isFalse);
    expect(shared.activity, isNull);
    Taken(fixes);
    expect(source.listening, isTrue);
    expect(shared.activity, LocationActivity.walking);
  });

  test('two streams share the fixes, from one listen', () {
    final a = Taken(shared.fixes(LocationActivity.walking));
    final b = Taken(shared.fixes(LocationActivity.walking));
    expect(source.activities, [LocationActivity.walking]);
    source.send(fakeFix(1, 1));
    source.send(fakeFix(2, 2));
    expect(a.lats, [1, 2]);
    expect(b.lats, [1, 2]);
  });

  test('one leaving, the other keeps getting them', () async {
    final a = Taken(shared.fixes(LocationActivity.walking));
    final b = Taken(shared.fixes(LocationActivity.walking));
    source.send(fakeFix(1, 1));
    await a.cancel();
    expect(source.listening, isTrue);
    expect(source.cancelled, 0);
    source.send(fakeFix(2, 2));
    expect(a.lats, [1]);
    expect(b.lats, [1, 2]);
  });

  test('the last leaving stops the source', () async {
    final a = Taken(shared.fixes(LocationActivity.driving));
    final b = Taken(shared.fixes(LocationActivity.driving));
    await b.cancel();
    await a.cancel();
    expect(source.listening, isFalse);
    expect(source.cancelled, 1);
    expect(shared.activity, isNull);
    // And a stream after that listens again.
    Taken(shared.fixes(LocationActivity.driving));
    expect(source.listening, isTrue);
    expect(source.activities, hasLength(2));
  });

  test('problems reach every stream, and a fix clears them', () async {
    final a = Taken(shared.fixes(LocationActivity.walking));
    final b = Taken(shared.fixes(LocationActivity.walking));
    source.fail(const NavigationLocationError(LocationProblem.off));
    expect(a.problems, [LocationProblem.off]);
    expect(b.problems, [LocationProblem.off]);
    source.send(fakeFix(1, 1));
    // A stream that comes after the fix isn't told of what was put right.
    final c = Taken(shared.fixes(LocationActivity.walking));
    await Future<void>.delayed(Duration.zero);
    expect(c.errors, isEmpty);
  });

  test('a stream that comes while fixes have stopped is told why', () async {
    Taken(shared.fixes(LocationActivity.walking));
    source.fail(const NavigationLocationError(LocationProblem.off));
    final latecomer = Taken(shared.fixes(LocationActivity.walking));
    // Told just after it's listened to.
    await Future<void>.delayed(Duration.zero);
    expect(latecomer.problems, [LocationProblem.off]);
    expect(source.activities, hasLength(1));
  });

  test(
    "the source's stream ending is a failure on each, which never end",
    () async {
      final a = Taken(shared.fixes(LocationActivity.walking));
      final b = Taken(shared.fixes(LocationActivity.walking));
      await source.close();
      expect(a.problems, [LocationProblem.failed]);
      expect(b.problems, [LocationProblem.failed]);
      expect(a.done, isFalse);
      expect(shared.activity, isNull);
    },
  );

  test('ending after an error adds no failure of its own', () async {
    final a = Taken(shared.fixes(LocationActivity.walking));
    source.fail(const NavigationLocationError(LocationProblem.denied));
    await source.close();
    expect(a.problems, [LocationProblem.denied]);
  });

  test('resuming starts the source over for every stream', () async {
    final a = Taken(shared.fixes(LocationActivity.walking));
    final b = Taken(shared.fixes(LocationActivity.walking));
    source.fail(const NavigationLocationError(LocationProblem.denied));
    await source.close();
    expect(source.listening, isFalse);
    shared.resume();
    expect(source.listening, isTrue);
    expect(source.activities, [
      LocationActivity.walking,
      LocationActivity.walking,
    ]);
    source.send(fakeFix(1, 1));
    expect(a.lats, [1]);
    expect(b.lats, [1]);
  });

  test('resuming with no stream listened to does nothing', () {
    shared.resume();
    expect(source.listening, isFalse);
  });

  test('one leaving while fixes have stopped starts nothing', () async {
    final a = Taken(shared.fixes(LocationActivity.walking));
    final b = Taken(shared.fixes(LocationActivity.driving));
    await source.close();
    await a.cancel();
    expect(source.listening, isFalse);
    expect(b.problems, [LocationProblem.failed]);
  });

  group('the activity', () {
    test('walking if any walks, else cycling, else transit, else driving', () {
      final (walk, cycle, transit, drive) = (
        LocationActivity.walking,
        LocationActivity.cycling,
        LocationActivity.transit,
        LocationActivity.driving,
      );
      expect(SharedFixes.activityFor([drive]), drive);
      expect(SharedFixes.activityFor([drive, transit]), transit);
      expect(SharedFixes.activityFor([transit, cycle]), cycle);
      expect(SharedFixes.activityFor([drive, cycle]), cycle);
      expect(SharedFixes.activityFor([drive, walk]), walk);
      expect(SharedFixes.activityFor([cycle, walk, transit, drive]), walk);
      expect(SharedFixes.activityFor([cycle, cycle]), cycle);
      expect(SharedFixes.activityFor([transit]), transit);
    });

    test('transit over driving starts the source over, and back', () async {
      final drive = Taken(shared.fixes(LocationActivity.driving));
      final ride = Taken(shared.fixes(LocationActivity.transit));
      expect(source.activities, [
        LocationActivity.driving,
        LocationActivity.transit,
      ]);
      expect(shared.activity, LocationActivity.transit);
      await ride.cancel();
      expect(source.activities.last, LocationActivity.driving);
      source.send(fakeFix(1, 1));
      expect(drive.lats, [1]);
      expect(ride.lats, isEmpty);
    });

    test('changing it as streams come and go starts the source over', () async {
      final drive = Taken(shared.fixes(LocationActivity.driving));
      final walk = Taken(shared.fixes(LocationActivity.walking));
      expect(source.activities, [
        LocationActivity.driving,
        LocationActivity.walking,
      ]);
      expect(source.cancelled, 1);
      expect(shared.activity, LocationActivity.walking);
      source.send(fakeFix(1, 1));
      expect(drive.lats, [1]);
      expect(walk.lats, [1]);

      // One more driving doesn't change it.
      Taken(shared.fixes(LocationActivity.driving));
      expect(source.activities, hasLength(2));

      await walk.cancel();
      expect(source.activities.last, LocationActivity.driving);
      expect(source.activities, hasLength(3));
      expect(source.listening, isTrue);
      source.send(fakeFix(2, 2));
      expect(drive.lats, [1, 2]);
      expect(walk.lats, [1]);
    });
  });
  group('with the screen off', () {
    test('held from the first background stream, not by others', () async {
      final drive = Taken(shared.fixes(LocationActivity.driving));
      await pumpTask();
      expect(shared.background.value, isFalse);
      final trip = Taken(
        shared.fixes(LocationActivity.walking, background: true),
      );
      // At once, not at the end of the task.
      expect(shared.background.value, isTrue);
      await trip.cancel();
      await pumpTask();
      expect(shared.background.value, isFalse);
      // Free drive still has its fixes.
      expect(source.listening, isTrue);
      await drive.cancel();
    });

    test('released only once the last background stream leaves', () async {
      final go = Taken(
        shared.fixes(LocationActivity.walking, background: true),
      );
      final turns = Taken(
        shared.fixes(LocationActivity.walking, background: true),
      );
      await turns.cancel();
      await pumpTask();
      expect(shared.background.value, isTrue);
      unawaited(go.cancel());
      expect(shared.background.value, isTrue, reason: 'until the task ends');
      await pumpTask();
      expect(shared.background.value, isFalse);
    });

    test('a stream let go of and taken again at once never releases it', () async {
      final changes = <bool>[];
      shared.background.addListener(() => changes.add(shared.background.value));
      final walk = Taken(
        shared.fixes(LocationActivity.walking, background: true),
      );
      // As go mode does when its activity changes: let go of, and taken again.
      unawaited(walk.cancel());
      final ride = Taken(
        shared.fixes(LocationActivity.transit, background: true),
      );
      await pumpTask();
      expect(shared.background.value, isTrue);
      expect(changes, [true]);
      await ride.cancel();
      await pumpTask();
      expect(changes, [true, false]);
    });
  });
}
