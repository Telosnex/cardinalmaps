/// Fakes for go mode's tests.
library;

import 'dart:async';

import 'package:cardinal/directions/route_source.dart';
import 'package:cardinal/directions/transit_plan.dart';
import 'package:cardinal/go/go_controller.dart';
import 'package:cardinal/store/store.dart' show LngLat;

import '../fakes/fake_transit.dart';

/// Plans answered with [answer], or failing with [error], noting what was asked.
class FakePlanner implements GoPlanner {
  final fromHereAsked = <({LngLat from, LngLat to, TransitAccess access})>[];
  final fromRideAsked =
      <({RideOrigin from, LngLat to, TransitAccess access})>[];
  Journey? answer;
  Object? error;

  /// When set, what the next plans from here answer, once the test completes it.
  Completer<Journey?>? fromHereReply;

  /// When set, what the next plans from a ride answer, once the test completes it.
  Completer<Journey?>? fromRideReply;

  @override
  Future<Journey?> fromHere({
    required LngLat from,
    required LngLat to,
    required TransitAccess access,
  }) async {
    fromHereAsked.add((from: from, to: to, access: access));
    if (fromHereReply case final reply?) return reply.future;
    if (error case final error?) throw error;
    return answer;
  }

  @override
  Future<Journey?> fromRide({
    required RideOrigin from,
    required LngLat to,
    required TransitAccess access,
  }) async {
    fromRideAsked.add((from: from, to: to, access: access));
    if (fromRideReply case final reply?) return reply.future;
    if (error case final error?) throw error;
    return answer;
  }
}

/// The stop departures lookups [transit] was asked that aren't answered yet.
Iterable<StopDeparturesQuestion> pendingStopDepartures(FakeTransit transit) =>
    transit.stopDeparturesAsked.where((q) => !q.answer.isCompleted);

/// Answers every stop departures lookup [transit] has pending with none, and each
/// that leads to, [settle] letting the next be asked: as the device's timetable has
/// nothing more that day.
Future<void> answerNoStopDepartures(
  FakeTransit transit,
  FutureOr<void> Function() settle,
) async {
  for (var i = 0; i < 100; i++) {
    final pending = pendingStopDepartures(transit).toList();
    if (pending.isEmpty) return;
    for (final q in pending) {
      q.answer.complete(const []);
    }
    await settle();
  }
  throw StateError('stop departures kept being asked');
}

/// [answerNoStopDepartures] under `fakeAsync`, [flush] flushing its microtasks.
void answerNoStopDeparturesNow(FakeTransit transit, void Function() flush) {
  for (var i = 0; i < 100; i++) {
    final pending = pendingStopDepartures(transit).toList();
    if (pending.isEmpty) return;
    for (final q in pending) {
      q.answer.complete(const []);
    }
    flush();
  }
  throw StateError('stop departures kept being asked');
}

/// How soon after it's due the approach alert comes: once its reason has held over
/// two of go mode's checks of its estimates.
final alertWithin = approachConfirm + estimateEvery;
