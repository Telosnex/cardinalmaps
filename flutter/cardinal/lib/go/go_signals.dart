/// What go mode reads from fixes and the plan: whether the rider is at a stop, has
/// boarded or got off, how far along a ride they are, and how many stops are left.
///
/// Each is a pure function of a fix, a ride and the time, so it can be tested apart
/// from the states that use it (`GoController`).
library;

import 'dart:math' as math;

import 'package:routing/routing.dart' show DirectionsPoint, NavLocation;

import '../directions/connections.dart';
import '../directions/transit_plan.dart';

/// How close to a stop the rider must be to be at it, in meters, before the fix's own
/// accuracy is added.
///
/// A stop is a pole or a platform's middle, and riders wait a few meters off it, in a
/// shelter or out of the rain; 40 m takes in a stop's surroundings without reaching the
/// next stop along a street, which is rarely closer than 150 m.
const atStopRadius = 40.0;

/// The worst accuracy a fix may have for go mode to read anything from it, in meters.
///
/// The radii go mode tests a fix against grow by its accuracy, so a fix hundreds of
/// meters off, from cell towers or Wi-Fi as the location service starts or underground,
/// would put the rider at every stop around. 50 m tells a stop from the next one along
/// a street, and is what GPS gives with a view of the sky.
const goFixAccuracy = 50.0;

/// How old a fix may be, by the clock, for go mode to read anything from it.
///
/// Fixes come about once a second while go mode runs. One older than this is the last
/// that came before they stopped, as underground or with location turned off, and says
/// where the rider was, not where they are: nothing is assumed from it, least of all
/// that they missed a vehicle.
const freshFix = Duration(seconds: 10);

/// The fastest a rider is taken to move on foot, in meters per second.
///
/// A brisk walk is 1.5 to 2 m/s; a vehicle is past 3 m/s within a few seconds of
/// pulling away. Faster than this, past the alighting stop, is riding on past it.
const walkingSpeed = 3.0;

/// How many fixes in a row must be well past the alighting stop, faster than
/// [walkingSpeed], for the rider to have ridden on past it: a few seconds, so one fix
/// thrown off by a building doesn't count.
const boardedFixes = 3;

/// How far past the boarding stop, along the ride's line and on it, the rider must be
/// to have boarded, in meters: at any speed, the vehicle's way from the stop.
///
/// Farther than a stop's surroundings ([atStopRadius]), so waiting a few meters up the
/// street doesn't count, and well short of the next stop. Moving off sideways, or back
/// the way the vehicle comes, never counts. A rider who walks on along the line is
/// taken to have boarded; they'll see it, and can plan again from where they are.
const boardedDistance = 60.0;

/// How far before the alighting stop, along the ride's line, the rider is taken to
/// have got off there, in meters: as soon as they're this close to it, or past it,
/// while on the line.
///
/// It's an assumption, made without waiting: a vehicle pulling in is within 30 m of
/// the stop's point, while one held at a stoplight is usually farther back, at the
/// corner before; a slowdown or a stop for a few fixes can't be told from a light, so
/// nothing else is asked of the fixes. A rider who in fact stayed on is caught by
/// riding on past the stop ([missedStopDistance]).
const gotOffDistance = 30.0;

/// How far past the alighting stop, along the trip's line on past it (or, until that's
/// known, the ride's line carried on straight past its end), the rider must be, still
/// on it and moving faster than [walkingSpeed] for [boardedFixes] fixes, to have
/// missed the stop, in meters, before the fix's accuracy is added.
///
/// Well past where the vehicle stops: the next stop is usually 150 m to 400 m on, and
/// a rider who's carried that far has stayed on.
const missedStopDistance = 200.0;

/// How far from a ride's line the rider must be, in meters before the fix's accuracy
/// is added, to be surely not on its vehicle, wherever it is.
///
/// A line's shape follows the street's middle, and a fix on a vehicle stays within a
/// street's width of it; 100 m is a block away.
const offLineDistance = 100.0;

/// How old a vehicle's real-time position may be to count stops from it, when the
/// rider's own fixes have stopped: feeds report every 15 to 30 s, and one missing a
/// few reports has likely lost the vehicle.
const vehicleFresh = Duration(minutes: 2);

/// The distance between two points along the ground, in meters.
double metersBetween(double lat1, double lng1, double lat2, double lng2) {
  const earthRadius = 6371008.8;
  double rad(double d) => d * math.pi / 180;
  final dLat = rad(lat2 - lat1);
  final dLng = rad(lng2 - lng1);
  final h =
      math.pow(math.sin(dLat / 2), 2) +
      math.cos(rad(lat1)) *
          math.cos(rad(lat2)) *
          math.pow(math.sin(dLng / 2), 2);
  return 2 * earthRadius * math.asin(math.sqrt(h));
}

/// How far [fix] is from [point], in meters.
double fixMeters(NavLocation fix, DirectionsPoint point) =>
    metersBetween(fix.lat, fix.lng, point.lat, point.lng);

/// When [fix] was taken.
DateTime fixTime(NavLocation fix) =>
    DateTime.fromMillisecondsSinceEpoch(fix.timestampMs.toInt());

/// Whether [fix] is good enough to read anything from at [now]: no more than
/// [freshFix] old, and within [goFixAccuracy].
bool usable(NavLocation fix, DateTime now) =>
    fix.horizontalAccuracy <= goFixAccuracy &&
    now.difference(fixTime(fix)) <= freshFix;

/// Whether [fix] puts the rider at [stop]: within [atStopRadius] of it, and the fix's
/// accuracy. Never for a stop whose place isn't known.
bool atStop(NavLocation fix, StopRef stop) {
  final point = stop.point;
  return point != null &&
      fixMeters(fix, point) <= atStopRadius + fix.horizontalAccuracy;
}

/// How fast [fix] is moving, in meters per second: as it measured, or else from
/// [before], the fix before it, if that's no more than [freshFix] older. Null when
/// neither says.
double? speedOf(NavLocation fix, NavLocation? before) {
  final measured = fix.speed;
  if (measured != null) return measured;
  if (before == null) return null;
  final seconds =
      fixTime(fix).difference(fixTime(before)).inMilliseconds / 1000;
  if (seconds <= 0 || seconds > freshFix.inSeconds) return null;
  return metersBetween(before.lat, before.lng, fix.lat, fix.lng) / seconds;
}

/// Where a point is along a line: how far along it, and how far off it.
typedef LineProgress = ({double along, double off, double length});

/// Where the point at [lat], [lng] is along [line]: at the nearest point on it, how
/// far that is from the line's start, and how far the point is from it, in meters.
/// Only from the [from] meters along on, if that's given: the line before it isn't
/// there, for how far off it the point is either; nor past [to] meters along, if that's
/// given. Of places on the line within [tie] meters as near the point, the one nearest
/// [expected] meters along, if that's given: which pass of a line that comes back on
/// itself the point is on, when the two are as near it. Null for a line of fewer than
/// two points.
///
/// With [extend], the line carries on straight past its end, as its last segment
/// heads, so a point past the end is that far along beyond [LineProgress.length], and
/// off it by how far it is to the side.
///
/// Each segment is flattened about its start, which over a segment's few hundred
/// meters is off by much less than a fix's accuracy.
LineProgress? progressAlong(
  List<DirectionsPoint> line,
  double lat,
  double lng, {
  double from = 0,
  double to = double.infinity,
  double? expected,
  double tie = 0,
  bool extend = false,
}) {
  if (line.length < 2) return null;
  ({double along, double off})? best;
  var start = 0.0;
  for (var i = 0; i + 1 < line.length; i++) {
    final a = line[i], b = line[i + 1];
    final length = metersBetween(a.lat, a.lng, b.lat, b.lng);
    final end = start + length;
    // Past [to], the line still counts toward its length, but nothing on it is a
    // candidate.
    if (end >= from && start <= to) {
      // Meters east and north of a.
      final cos = math.cos(a.lat * math.pi / 180);
      const perDegree = 6371008.8 * math.pi / 180;
      final bx = (b.lng - a.lng) * cos * perDegree;
      final by = (b.lat - a.lat) * perDegree;
      final px = (lng - a.lng) * cos * perDegree;
      final py = (lat - a.lat) * perDegree;
      final squared = bx * bx + by * by;
      var t = squared == 0 ? 0.0 : (px * bx + py * by) / squared;
      final last = extend && i + 2 == line.length;
      t = last ? math.max(t, 0.0) : t.clamp(0.0, 1.0);
      // No nearer the start than [from], for how far off it is as well: on a line
      // that comes back on itself, a point the way out passes before [from] is off
      // it by how far it is from there, so the way back is the nearer.
      if (from > start && length > 0) {
        t = math.max(t, (from - start) / length);
      }
      if (to < end && length > 0) {
        t = math.min(t, math.max(0.0, (to - start) / length));
      }
      final along = math.max(start + t * length, from);
      final off = math.sqrt(
        math.pow(px - t * bx, 2) + math.pow(py - t * by, 2),
      );
      if (best == null ||
          off < best.off - tie ||
          (expected != null &&
              off <= best.off + tie &&
              (along - expected).abs() < (best.along - expected).abs())) {
        best = (along: along, off: off);
      }
    }
    start = end;
  }
  if (best == null) return null;
  return (along: best.along, off: best.off, length: start);
}

/// How far along [leg]'s line each of its stops is, in order, in meters: each is
/// placed no earlier than the one before, so a line that comes back on itself, as a
/// loop does, puts each stop on the right pass. Null when the line or a stop's place
/// isn't known.
List<double>? stopsAlong(TransitLeg leg) {
  final shape = leg.shape;
  final along = <double>[];
  var from = 0.0;
  for (final visit in leg.stops) {
    final point = visit.stop.point;
    if (point == null) return null;
    final at = progressAlong(shape, point.lat, point.lng, from: from);
    if (at == null) return null;
    along.add(at.along);
    from = at.along;
  }
  return along;
}

/// The stops [leg] still stops at past [along] meters along its line, the alighting
/// stop included: those the rider isn't yet within [atStopRadius] of, skipped ones
/// not counted. Null when where its stops are isn't known.
int? stopsLeftAlong(TransitLeg leg, double along) {
  final stops = stopsAlong(leg);
  if (stops == null) return null;
  var left = 0;
  for (var i = 1; i < leg.stops.length; i++) {
    if (leg.stops[i].skipped) continue;
    if (stops[i] - atStopRadius > along) left++;
  }
  return left;
}

/// The stops [leg] still stops at by the clock at [now], when its run leaves the
/// boarding stop [shift] later than [leg]'s does: those it reaches after [now], the
/// alighting stop included, skipped ones not counted.
int stopsLeftBySchedule(
  TransitLeg leg,
  DateTime now, {
  Duration shift = Duration.zero,
}) {
  var left = 0;
  for (var i = 1; i < leg.stops.length; i++) {
    final visit = leg.stops[i];
    if (visit.skipped) continue;
    if (visit.arrival.add(shift).isAfter(now)) left++;
  }
  return left;
}

/// What's left of [street], the leg on the streets the rider is on, at [fix]: its
/// seconds and meters by how far along its line they are ([streetDone]), and that
/// progress; all of it, with no progress, where that isn't known.
///
/// The one reckoning of a walk left: go mode's top, its notification, and its
/// estimate of when the rider reaches a stop or the destination all use it.
({int seconds, double? meters, double? done}) streetLeft(
  StreetLeg street,
  NavLocation? fix,
  DateTime now,
) {
  final done = streetDone(street, fix, now);
  final fraction = 1 - (done ?? 0);
  final distance = street.walk?.distance;
  return (
    seconds: (street.duration * fraction).round(),
    meters: distance == null ? null : distance * fraction,
    done: done,
  );
}

/// Whole minutes to spare of [seconds] to spare: rounded down, so a minute is only
/// promised when it's all there, and below zero when the rider is short.
int spareMinutes(int seconds) => (seconds / 60).floor();

/// How much of [street], the leg on the streets the rider is on, they've done at
/// [fix]: how far along its line they are, as a share of its length, from 0 to 1.
/// Null when that isn't known: no fix [usable] at [now], or no line to measure along.
///
/// What the bubble's ring and the notification's bar fill to while transferring, and
/// what the time left of the leg is worked out from.
double? streetDone(StreetLeg street, NavLocation? fix, DateTime now) {
  if (fix == null || !usable(fix, now)) return null;
  final at = progressAlong(street.shape, fix.lat, fix.lng);
  if (at == null || at.length <= 0) return null;
  return (at.along / at.length).clamp(0.0, 1.0);
}

/// Whether [at], where [fix] is along a line, is off it: farther from it than
/// [offLineDistance] and the fix's accuracy.
bool offLine(LineProgress at, NavLocation fix) =>
    at.off > offLineDistance + fix.horizontalAccuracy;

/// Whether [fix] has the rider aboard [leg]'s vehicle, having been at its boarding
/// stop: on its line ([offLine]), more than [boardedDistance] past the boarding stop
/// along it, at any speed. Moving off sideways, or back the way the vehicle comes,
/// never counts.
///
/// Go mode's boarding rule while waiting (`GoController`), and the auto-start's on
/// Trip details, so the two never disagree.
bool pastBoardingStop(TransitLeg leg, NavLocation fix) {
  final at = progressAlong(leg.shape, fix.lat, fix.lng);
  if (at == null || offLine(at, fix)) return false;
  final stop = stopsAlong(leg)?.first ?? 0;
  return at.along - stop > boardedDistance;
}

/// Whether [taken]'s own vehicle, the leg of the departure a ride takes, is reported,
/// within [vehicleFresh] of [now], before its boarding stop along its line or no more
/// than [past] meters after it; [boarding] is the stop, for a leg without a line.
bool vehicleWithin(
  TransitLeg? taken,
  StopRef boarding,
  DateTime now,
  double past,
) {
  final vehicle = taken?.vehicle;
  final point = vehicle?.point;
  final seen = vehicle?.timestamp;
  if (taken == null ||
      point == null ||
      seen == null ||
      now.difference(seen) > vehicleFresh ||
      (vehicle!.tripId != null && vehicle.tripId != taken.tripId)) {
    return false;
  }
  // The line starts at the boarding stop, so a vehicle before it is at its start.
  final at = progressAlong(taken.shape, point.lat, point.lng);
  if (at != null) return at.along <= past;
  final stop = boarding.point;
  return stop != null &&
      metersBetween(point.lat, point.lng, stop.lat, stop.lng) <= past;
}

/// Which of [choice]'s departures the rider boarded at [at], by index, when it isn't
/// the one taken; null to keep that one. [taken] is the leg of the departure taken,
/// with its vehicle, if it's known.
///
/// - the departure taken, if its own vehicle is reported, within [vehicleFresh] of
///   [now], at the stop or near it: before it along the line, or no more than
///   [atStopRadius] and [boardedDistance] past it;
/// - otherwise the departure of the same line whose time (real-time if known,
///   otherwise scheduled) is closest to [at], one that already left included, as a
///   late bus without real-time data has; the earlier on a tie.
///
/// Go mode's pick on boarding (`GoController`), and the boarding dialog's line.
int? boardedDeparture(
  RideChoice choice, {
  required TransitLeg? taken,
  required DateTime at,
  required DateTime now,
}) {
  if (!choice.made || choice.departures.isEmpty) return null;
  if (vehicleWithin(
    taken,
    choice.ride.boarding.stop,
    now,
    atStopRadius + boardedDistance,
  )) {
    return null;
  }
  final line = choice.route?.id;
  int? best;
  Duration? off;
  for (final (i, d) in choice.departures.indexed) {
    if (!d.status.runs || (d.route ?? choice.ride.route)?.id != line) {
      continue;
    }
    final by = d.departure.difference(at).abs();
    if (off == null || by < off) {
      best = i;
      off = by;
    }
  }
  return best == choice.index ? null : best;
}

/// Where go mode's ride bar puts [leg]'s stops and the rider ([rideTimelineOf]).
///
/// [ticks] are the stops [leg] stops at after boarding, the alighting stop last, each
/// as how far along the bar it is, from 0 at boarding to 1 at the alighting stop.
/// [passed] of them are behind the rider, as [stopsLeftAlong] or
/// [stopsLeftBySchedule] count them, and the rider is [you] of the way along.
typedef RideTimeline = ({List<double> ticks, int passed, double you});

/// [leg]'s stops on go mode's ride bar, by when the timetable has its vehicle at each,
/// and the rider among them: see [RideTimeline].
///
/// A stop's place is its scheduled arrival's share of the ride's scheduled time. Stops
/// a timetable gives the same time, as one that lists whole minutes does to stops
/// close together, are spread out by how far apart they are along the line, between
/// the times either side of them: the first of them keeps the time, the others share
/// the stretch to the next time. Without where the stops are, they're spread evenly.
///
/// The rider is put in two steps: which stops they're between, then how far between
/// them. With [along], meters along [leg]'s line, both are by distance: the stops by
/// [stopsLeftAlong]'s rule, the place between them by how much of the line between the
/// two the rider has covered. Without it, both are by the clock at [now], as
/// [stopsLeftBySchedule] has the stops, with [leg]'s times [shift] later. So the rider
/// is on a stop's tick when they're at it, whatever its time says.
RideTimeline rideTimelineOf(
  TransitLeg leg, {
  double? along,
  required DateTime now,
  Duration shift = Duration.zero,
}) {
  // The boarding stop, then those stopped at.
  final served = [
    0,
    for (var i = 1; i < leg.stops.length; i++)
      if (!leg.stops[i].skipped) i,
  ];
  final positions = stopsAlong(leg);
  final meters = positions == null
      ? null
      : [for (final i in served) positions[i]];
  DateTime scheduled(int i) {
    final visit = leg.stops[i];
    return i == 0
        ? visit.scheduledDeparture ?? visit.departure
        : visit.scheduledArrival ?? visit.arrival;
  }

  final seconds = _spreadTies([
    for (final i in served)
      scheduled(i).difference(scheduled(0)).inMilliseconds / 1000,
  ], meters);
  final span = seconds.last - seconds.first;
  final n = served.length;
  final x = [
    for (var k = 0; k < n; k++)
      span > 0
          ? ((seconds[k] - seconds.first) / span).clamp(0.0, 1.0)
          : k / math.max(1, n - 1),
  ];
  final ticks = x.skip(1).toList();

  if (n < 2) return (ticks: ticks, passed: 0, you: 1);
  int passed;
  double between;
  if (along != null && meters != null) {
    passed = 0;
    for (var k = 1; k < n; k++) {
      if (meters[k] - atStopRadius <= along) passed = k;
    }
    if (passed == n - 1) return (ticks: ticks, passed: passed, you: 1);
    final from = meters[passed], to = meters[passed + 1];
    between = to > from ? ((along - from) / (to - from)).clamp(0.0, 1.0) : 0;
  } else {
    final times = [
      for (final i in served)
        (i == 0 ? leg.stops[i].departure : leg.stops[i].arrival).add(shift),
    ];
    passed = 0;
    for (var k = 1; k < n; k++) {
      if (!times[k].isAfter(now)) passed = k;
    }
    if (passed == n - 1) return (ticks: ticks, passed: passed, you: 1);
    final from = times[passed], to = times[passed + 1];
    final total = to.difference(from).inMilliseconds;
    between = total > 0
        ? (now.difference(from).inMilliseconds / total).clamp(0.0, 1.0)
        : 0;
  }
  final you = x[passed] + (x[passed + 1] - x[passed]) * between;
  return (ticks: ticks, passed: passed, you: you);
}

/// [seconds], each stop's scheduled time from the first's, with each run of stops given
/// the same time spread out: the first of the run keeps it, and the others share the
/// stretch to the next stop with a later time by how far along the line they are
/// ([meters]), or evenly without it. A run at the end, with no later time, shares the
/// stretch from the stop before it instead, its last keeping the time.
List<double> _spreadTies(List<double> seconds, List<double>? meters) {
  final out = [...seconds];
  final n = out.length;
  double share(int from, int to, int k) {
    if (meters == null) return (k - from) / (to - from);
    final d = meters[to] - meters[from];
    return d > 0 ? ((meters[k] - meters[from]) / d).clamp(0.0, 1.0) : 0;
  }

  var j = 0;
  while (j < n) {
    var k = j;
    while (k + 1 < n && seconds[k + 1] == seconds[j]) {
      k++;
    }
    if (k > j) {
      if (k + 1 < n) {
        // j keeps its time; j + 1 ..= k share the stretch to k + 1.
        for (var m = j + 1; m <= k; m++) {
          out[m] =
              seconds[j] + (seconds[k + 1] - seconds[j]) * share(j, k + 1, m);
        }
      } else if (j > 0) {
        // At the end: k keeps its time; j ..< k share the stretch from j - 1.
        for (var m = j; m < k; m++) {
          out[m] =
              seconds[j - 1] +
              (seconds[k] - seconds[j - 1]) * share(j - 1, k, m);
        }
      }
    }
    j = k + 1;
  }
  return out;
}
