/// How far along a ride's line the rider is, from their fixes: a Kalman filter in one
/// dimension, distance along the line and speed, with a rule to start over when the
/// fixes agree it's wrong.
///
/// Each usable fix is put on the line ([progressAlong]) and checked against where the
/// filter expects the rider: one that fits, its accuracy and the filter's own
/// uncertainty taken together, moves the estimate; one that doesn't is held. Two held
/// fixes that agree with each other, as far apart as the rider could have gone between
/// them, start the filter over from the second: after a tunnel, or when the estimate
/// was on the wrong pass of a line that comes back on itself. One stray fix changes
/// nothing.
///
/// | Fix | Decision | The estimate |
/// |---|---|---|
/// | more than [routeCorridor] and its accuracy off the line | [ProgressDecision.offLine] | as it was |
/// | the first on the line, or the first in [freshFix] | [ProgressDecision.started] | the fix, standing still |
/// | where the filter expects it ([gate] standard deviations) | [ProgressDecision.accepted] | moves toward the fix, never back ([along]) |
/// | elsewhere, nothing held or not agreeing with what is | [ProgressDecision.held] | as it was |
/// | elsewhere, agreeing with the fix held | [ProgressDecision.restarted] | the fix, at the speed between the two |
library;

import 'dart:math' as math;

import 'package:routing/routing.dart' show DirectionsPoint;

import 'go_signals.dart';

/// How far off a ride's line a fix may be, in meters, before its accuracy is added, to
/// be put on it: a street's width and a fix's wander, without taking in the next
/// street over.
const routeCorridor = 60.0;

/// How many standard deviations from where the filter expects it a fix may be.
const gate = 3.0;

/// How hard a vehicle speeds up or slows down, as the filter allows for it, in meters
/// per second squared: a bus pulling away or braking for a stop.
const _acceleration = 1.5;

/// How unsure the filter is of the speed it starts with, in meters per second.
const _startSpeedDeviation = 10.0;

/// The fewest meters a fix's accuracy counts for: a fix reports a few meters at best,
/// and putting it on the line adds a few more.
const _leastAccuracy = 5.0;

/// How far back of the line a fix near the estimate is looked for, in meters: on a line
/// that comes back on itself, a fix is put on the pass the rider is on.
const _lookBack = 300.0;

/// What the filter did with a fix ([RideProgress.update]).
enum ProgressDecision { offLine, started, accepted, held, restarted }

/// A fix as the filter has it: where it is along the line, how sure, and when.
typedef _Measure = ({double along, double accuracy, DateTime at});

/// How far along a ride's [line] the rider is: see the library's description. One per
/// ride and line: a new line starts a new one.
class RideProgress {
  RideProgress(this.line, {required this.topSpeed});

  /// The ride's line, as its leg has it.
  final List<DirectionsPoint> line;

  /// The fastest the vehicle goes, in meters per second: how far apart two fixes
  /// may be and still agree.
  final double topSpeed;

  // The estimate: meters along, meters per second, and their covariance.
  double _s = 0, _v = 0;
  double _pss = 0, _psv = 0, _pvv = 0;
  DateTime? _at;

  /// The furthest the estimate has reached since the filter started: what [along]
  /// says, so noise never moves the rider back.
  double _reached = 0;

  _Measure? _held;

  /// How far along [line] the rider is, in meters, as of the last fix the filter
  /// took ([at]); null before the first. Never less than it's been since the filter
  /// last (re)started.
  double? get along => _at == null ? null : _reached;

  /// When the filter last took a fix.
  DateTime? get at => _at;

  /// The rider's speed along the line, in meters per second, as the filter has it.
  double? get speed => _at == null ? null : _v;

  /// [along] while the filter's last fix is no older than [freshFix] at [now]; else
  /// null, for the caller to fall back on what else it knows.
  double? alongAt(DateTime now) {
    final at = _at;
    if (at == null || now.difference(at) > freshFix) return null;
    return _reached;
  }

  /// Takes the fix at [lat], [lng], [accuracy] meters accurate, taken [at]: see the
  /// library's description.
  ProgressDecision update(
    double lat,
    double lng, {
    required double accuracy,
    required DateTime at,
  }) {
    final sigma = math.max(accuracy, _leastAccuracy);
    final last = _at;
    final fresh = last != null && at.difference(last) <= freshFix;
    // Near the estimate first, from a little behind it to as far as the vehicle
    // could have gone, give or take how sure the filter and the fix are, so a line that comes back on itself puts the fix on the pass
    // the rider is on; else anywhere on the line.
    final seconds = fresh ? at.difference(last).inMilliseconds / 1000 : 0.0;
    final near = fresh
        ? progressAlong(
            line,
            lat,
            lng,
            from: math.max(0.0, _s - _lookBack),
            to:
                _s +
                topSpeed * math.max(0.0, seconds) +
                gate * (math.sqrt(_pss) + sigma),
            expected: _s + _v * math.max(0.0, seconds),
            tie: sigma,
          )
        : null;
    final onLine = near != null && near.off <= routeCorridor + sigma
        ? near
        : progressAlong(line, lat, lng);
    if (onLine == null || onLine.off > routeCorridor + sigma) {
      return ProgressDecision.offLine;
    }
    final measure = (along: onLine.along, accuracy: sigma, at: at);
    if (!fresh) {
      _start(measure, 0, _startSpeedDeviation * _startSpeedDeviation);
      return ProgressDecision.started;
    }
    // Predicted to [at], at the speed the filter has, unsure by as much as the
    // vehicle could have sped up or slowed down.
    final dt = math.max(0.0, seconds);
    final s = _s + _v * dt;
    final q = _acceleration * _acceleration;
    final pss =
        _pss + 2 * dt * _psv + dt * dt * _pvv + q * dt * dt * dt * dt / 4;
    final psv = _psv + dt * _pvv + q * dt * dt * dt / 2;
    final pvv = _pvv + q * dt * dt;
    final r = sigma * sigma;
    final innovation = measure.along - s;
    final spread = pss + r;
    if (innovation * innovation <= gate * gate * spread) {
      final ks = pss / spread, kv = psv / spread;
      _s = s + ks * innovation;
      // A vehicle along its line goes forward or stands.
      _v = math.max(0.0, _v + kv * innovation);
      _pss = (1 - ks) * pss;
      _psv = (1 - ks) * psv;
      _pvv = pvv - kv * psv;
      _at = at;
      _reached = math.max(_reached, _s);
      _held = null;
      return ProgressDecision.accepted;
    }
    final held = _held;
    _held = measure;
    if (held != null && _agree(held, measure)) {
      final seconds = measure.at.difference(held.at).inMilliseconds / 1000;
      final speed = seconds <= 0
          ? 0.0
          : ((measure.along - held.along) / seconds).clamp(0.0, topSpeed);
      final deviation =
          (held.accuracy + measure.accuracy) / math.max(1, seconds);
      _start(measure, speed, deviation * deviation);
      return ProgressDecision.restarted;
    }
    return ProgressDecision.held;
  }

  /// Whether [later] is where the rider could have got to from [earlier]: no further
  /// behind it than the two fixes' accuracies, nor ahead of it than [topSpeed] goes in
  /// the time between them, and that much again. Never for [later] more than
  /// [freshFix] after [earlier].
  bool _agree(_Measure earlier, _Measure later) {
    final seconds = later.at.difference(earlier.at).inMilliseconds / 1000;
    if (seconds < 0 || seconds > freshFix.inSeconds) return false;
    final tolerance = earlier.accuracy + later.accuracy;
    final moved = later.along - earlier.along;
    return moved >= -tolerance && moved <= topSpeed * seconds + tolerance;
  }

  void _start(_Measure measure, double speed, double speedVariance) {
    _s = measure.along;
    _v = speed;
    _pss = measure.accuracy * measure.accuracy;
    _psv = 0;
    _pvv = speedVariance;
    _at = measure.at;
    _reached = _s;
    _held = null;
  }
}

/// The fastest a vehicle of a ride goes, in meters per second, for [RideProgress]: a
/// train's or a ferry's, else a bus's on a highway.
double topSpeedOf({required bool rail}) => rail ? 45.0 : 35.0;
