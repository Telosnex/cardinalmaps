import 'package:cardinal/go/go_signals.dart';
import 'package:flutter_test/flutter_test.dart';

import 'go_journey.dart';

DateTime _at(int seconds) =>
    DateTime.fromMillisecondsSinceEpoch((t0 + seconds) * 1000, isUtc: true);

void main() {
  // Stops at 0, 1, 2 and 4 km, reached at 0, 60, 300 and 360 s.
  final leg = legWithTimes([
    (meters: 0, seconds: 0),
    (meters: 1000, seconds: 60),
    (meters: 2000, seconds: 300),
    (meters: 4000, seconds: 360),
  ]);

  test(
    'the stops along the bar by when the timetable has the vehicle there',
    () {
      final t = rideTimelineOf(leg, now: _at(0));
      expect(t.ticks, [closeTo(60 / 360, 1e-9), closeTo(300 / 360, 1e-9), 1.0]);
    },
  );

  test('stops given the same time share the stretch to the next time, by '
      'distance; the first keeps it', () {
    final tied = legWithTimes([
      (meters: 0, seconds: 0),
      (meters: 500, seconds: 60),
      (meters: 700, seconds: 60),
      (meters: 900, seconds: 60),
      (meters: 1500, seconds: 240),
    ]);
    final t = rideTimelineOf(tied, now: _at(0));
    // 60 s, then 200 and 400 m of the 1000 m to the stop at 240 s.
    expect(t.ticks, [
      closeTo(60 / 240, 1e-6),
      closeTo(96 / 240, 1e-4),
      closeTo(132 / 240, 1e-4),
      1.0,
    ]);
  });

  test('stops given the same time at the end share the stretch from the stop '
      'before; the last keeps it', () {
    final tied = legWithTimes([
      (meters: 0, seconds: 0),
      (meters: 1000, seconds: 100),
      (meters: 1500, seconds: 200),
      (meters: 2000, seconds: 200),
    ]);
    final t = rideTimelineOf(tied, now: _at(0));
    // To within what the line's six decimal places put the stops.
    expect(t.ticks, [closeTo(0.5, 1e-4), closeTo(0.75, 1e-4), 1.0]);
  });

  test("at a stop, by distance: on its tick, whatever the clock says", () {
    // Within the 40 m a stop takes in, before it.
    for (final along in [2000.0, 1970.0]) {
      final t = rideTimelineOf(leg, along: along, now: _at(30));
      expect(t.passed, 2, reason: '$along m');
      expect(t.you, closeTo(t.ticks[1], 1e-9), reason: '$along m');
    }
  });

  test('between stops, by distance: as far between their ticks as the rider is '
      'along the line between them', () {
    // A quarter of the way from the 2 km stop to the 4 km one.
    final t = rideTimelineOf(leg, along: 2500, now: _at(0));
    expect(t.passed, 2);
    expect(t.you, closeTo(300 / 360 + 0.25 * (60 / 360), 1e-6));
    // Its count agrees with the stops left by distance.
    expect(t.ticks.length - t.passed, stopsLeftAlong(leg, 2500));
  });

  test('without progress along the line, by the clock: between the stops it '
      'says, as far as the time between them, later by the shift', () {
    // Halfway in time from the 60 s stop to the 300 s one.
    var t = rideTimelineOf(leg, now: _at(180));
    expect(t.passed, 1);
    expect(t.you, closeTo((60 / 360 + 300 / 360) / 2, 1e-6));
    expect(t.ticks.length - t.passed, stopsLeftBySchedule(leg, _at(180)));
    // Running 2 minutes late, it leaves at 120 s and is at the first stop at 180 s:
    // at 150 s, halfway there.
    t = rideTimelineOf(leg, now: _at(150), shift: const Duration(minutes: 2));
    expect(t.passed, 0);
    expect(t.you, closeTo(0.5 * 60 / 360, 1e-6));
  });

  test('at or past the alighting stop: the end', () {
    expect(rideTimelineOf(leg, along: 4000, now: _at(0)).you, 1);
    expect(rideTimelineOf(leg, now: _at(400)).you, 1);
  });
}
