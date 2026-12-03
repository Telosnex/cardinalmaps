import 'dart:math' as math;

import 'package:cardinal/go/go_signals.dart';
import 'package:cardinal/go/ride_progress.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:routing/routing.dart' show DirectionsPoint;

/// Meters per degree of latitude, as [progressAlong] measures.
const _perDegree = 6371008.8 * math.pi / 180;

/// A line due north from 47.6, -122.3, [meters] long, a point every 100 m.
List<DirectionsPoint> _north(double meters) => [
  for (var m = 0.0; m <= meters; m += 100)
    DirectionsPoint(lat: 47.6 + m / _perDegree, lng: -122.3),
];

/// The point [meters] north of the line's start, [east] meters east of it.
(double, double) _at(double meters, {double east = 0}) => (
  47.6 + meters / _perDegree,
  -122.3 + east / (_perDegree * math.cos(47.6 * math.pi / 180)),
);

final _t0 = DateTime.utc(2026, 12, 2, 18);
DateTime _sec(num s) => _t0.add(Duration(milliseconds: (s * 1000).round()));

ProgressDecision _fix(
  RideProgress p,
  double meters,
  num second, {
  double accuracy = 10,
  double east = 0,
}) {
  final (lat, lng) = _at(meters, east: east);
  return p.update(lat, lng, accuracy: accuracy, at: _sec(second));
}

/// Fixes once a second at [speed] m/s from [from] meters, [seconds] of them from
/// [start], each off by up to [noise] meters along the line, as a fixed pattern.
void _drive(
  RideProgress p, {
  required double from,
  required double speed,
  required int start,
  required int seconds,
  double noise = 0,
  void Function(int second, double truth, ProgressDecision d)? each,
}) {
  for (var i = 0; i < seconds; i++) {
    final truth = from + speed * i;
    final wobble = noise * math.sin(i * 2.3);
    final d = _fix(p, truth + wobble, start + i);
    each?.call(start + i, truth, d);
  }
}

void main() {
  final line = _north(10000);

  test('starts at the first fix on the line, standing', () {
    final p = RideProgress(line, topSpeed: 35);
    expect(p.along, isNull);
    expect(_fix(p, 1000, 0), ProgressDecision.started);
    expect(p.along, closeTo(1000, 1));
    expect(p.speed, 0);
  });

  test('a fix off the line is left out, whatever it would say', () {
    final p = RideProgress(line, topSpeed: 35);
    _fix(p, 1000, 0);
    // 60 m and 10 m of accuracy is the most a fix may be off.
    expect(_fix(p, 1010, 1, east: 69), ProgressDecision.accepted);
    expect(_fix(p, 1020, 2, east: 71), ProgressDecision.offLine);
    expect(_fix(p, 5000, 3, east: 500), ProgressDecision.offLine);
    expect(p.along, closeTo(1010, 15));
  });

  test(
    'noisy fixes: never back, and close to the truth once it has the speed',
    () {
      final p = RideProgress(line, topSpeed: 35);
      var previous = 0.0;
      _drive(
        p,
        from: 500,
        speed: 12,
        start: 0,
        seconds: 120,
        noise: 15,
        each: (second, truth, d) {
          expect(d, isNot(ProgressDecision.held), reason: 'at $second s');
          final along = p.along!;
          expect(along, greaterThanOrEqualTo(previous), reason: 'at $second s');
          previous = along;
          if (second > 20) {
            expect(along, closeTo(truth, 20), reason: 'at $second s');
          }
        },
      );
      expect(p.speed, closeTo(12, 2));
    },
  );

  test('one stray fix far ahead or behind changes nothing', () {
    final p = RideProgress(line, topSpeed: 35);
    _drive(p, from: 2000, speed: 10, start: 0, seconds: 30);
    final before = p.along!;
    expect(_fix(p, 6000, 30), ProgressDecision.held);
    expect(p.along, before);
    expect(_fix(p, 2310, 31), ProgressDecision.accepted);
    expect(_fix(p, 300, 32), ProgressDecision.held);
    expect(_fix(p, 2330, 33), ProgressDecision.accepted);
    expect(p.along, closeTo(2330, 15));
  });

  test('two stray fixes that disagree with each other change nothing', () {
    final p = RideProgress(line, topSpeed: 35);
    _drive(p, from: 2000, speed: 10, start: 0, seconds: 30);
    expect(_fix(p, 6000, 30), ProgressDecision.held);
    expect(_fix(p, 500, 31), ProgressDecision.held);
    expect(p.along, closeTo(2290, 15));
  });

  test('2 miles behind at 15 m/s: the second fix that agrees restarts it', () {
    final p = RideProgress(line, topSpeed: 35);
    _drive(p, from: 6000, speed: 15, start: 0, seconds: 30);
    expect(p.along, closeTo(6435, 15));
    // The estimate was wrong: the rider is 2 miles (3219 m) back, moving at 15 m/s
    // with fixes good to 10 m, so no two fixes are within their accuracy.
    const back = 6450 - 3219.0;
    expect(_fix(p, back, 30), ProgressDecision.held);
    expect(p.along, closeTo(6435, 15));
    expect(_fix(p, back + 15, 31), ProgressDecision.restarted);
    expect(p.along, closeTo(back + 15, 1));
    expect(p.speed, closeTo(15, 0.1));
    // And it carries on from there.
    _drive(
      p,
      from: back + 30,
      speed: 15,
      start: 32,
      seconds: 10,
      each: (second, truth, d) =>
          expect(d, ProgressDecision.accepted, reason: 'at $second s'),
    );
  });

  test('a jump ahead faster than the vehicle goes, then fixes from there: '
      'restarted, as after a short tunnel', () {
    final p = RideProgress(line, topSpeed: 35);
    _drive(p, from: 1000, speed: 10, start: 0, seconds: 20);
    // 8 s without fixes, then 1.5 km on: 190 m/s.
    expect(_fix(p, 2700, 27), ProgressDecision.held);
    expect(_fix(p, 2712, 28), ProgressDecision.restarted);
    expect(p.along, closeTo(2712, 1));
  });

  test(
    'after a tunnel longer than a fix stays fresh: nothing to say during it, '
    'then the first fix out starts it over',
    () {
      final p = RideProgress(line, topSpeed: 45);
      _drive(p, from: 1000, speed: 15, start: 0, seconds: 20);
      expect(p.alongAt(_sec(25)), isNotNull);
      expect(p.alongAt(_sec(40)), isNull);
      expect(_fix(p, 4000, 110), ProgressDecision.started);
      expect(p.alongAt(_sec(110)), closeTo(4000, 1));
    },
  );

  test('a line that comes back on itself: a fix on the shared street is put on '
      'the pass the rider is on', () {
    // Out 2 km north and back down the same street.
    final out = _north(2000);
    final loop = [...out, ...out.reversed.skip(1)];
    final p = RideProgress(loop, topSpeed: 35);
    // With nothing to go on, a first fix 1.5 km north is put on the way out, 1.5 km
    // along, not the way back's 2.5 km.
    _fix(p, 1500, 0);
    expect(p.along, closeTo(1500, 1), reason: 'first fix: the first pass');
    final q = RideProgress(loop, topSpeed: 35);
    // Heading north to the end and back, a fix every second at 10 m/s.
    for (var i = 0; i <= 300; i++) {
      final along = 1000.0 + 10 * i;
      final north = along <= 2000 ? along : 4000 - along;
      final d = _fix(q, north, i);
      expect(d, isNot(ProgressDecision.held), reason: 'at $i s');
    }
    expect(q.along, closeTo(4000, 25), reason: 'the way back');
  });

  test('a line bounded by `to` still says its whole length', () {
    final whole = progressAlong(line, _at(500).$1, _at(500).$2)!;
    final bounded = progressAlong(line, _at(500).$1, _at(500).$2, to: 1000)!;
    expect(bounded.length, whole.length);
    expect(bounded.along, closeTo(500, 1));
    // Past the bound, a point is put at the bound, the nearest it may be.
    final past = progressAlong(line, _at(5000).$1, _at(5000).$2, to: 1000)!;
    expect(past.along, closeTo(1000, 1));
    expect(past.length, whole.length);
  });
}
