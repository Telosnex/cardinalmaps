/// The tones a route's graph is drawn in: one for each of the three kinds of way a
/// route of its mode can be on, best first, and what they're called in the legend; and
/// the tones traffic's slowdowns are marked in, on the graph and on the map.
library;

import 'dart:math' as math;

import 'package:material_ui/material_ui.dart';
import 'package:routing/routing.dart';

/// The tones traffic's slowdowns are marked in, wherever a route is drawn: its line on
/// the map, in the directions and while navigating, and its graph. Light and unknown
/// traffic, and a route without traffic data, are drawn as they'd be without them.
/// Only routes whose router reports congestion have any (our own, once Valinor has
/// GTFS-RT traffic); no router does yet, so every route is drawn without them today.
///
/// [light] is for light map styles and sheets, [dark] for dark ones: on a dark one the
/// tones are lighter, so the darkest still stands out from the ground. Streets and Topo
/// share them, since a route is drawn alike on both.
@immutable
class TrafficTones {
  const TrafficTones({
    required this.moderate,
    required this.heavy,
    required this.severe,
  });

  /// Amber: slower than usual.
  final Color moderate;

  /// Red: much slower.
  final Color heavy;

  /// A deeper red: about stopped.
  final Color severe;

  static const light = TrafficTones(
    moderate: Color(0xfff08c00),
    heavy: Color(0xffe03131),
    severe: Color(0xffa61e1e),
  );

  static const dark = TrafficTones(
    moderate: Color(0xffffa94d),
    heavy: Color(0xffff6b6b),
    severe: Color(0xffd63b3b),
  );

  /// [light] or [dark], for [brightness].
  static TrafficTones forBrightness(Brightness brightness) =>
      brightness == Brightness.dark ? dark : light;

  /// The tone of [congestion], or null for one that doesn't slow the way down.
  Color? of(DirectionsCongestion? congestion) => switch (congestion) {
    DirectionsCongestion.moderate => moderate,
    DirectionsCongestion.heavy => heavy,
    DirectionsCongestion.severe => severe,
    DirectionsCongestion.low || DirectionsCongestion.unknown || null => null,
  };

  @override
  bool operator ==(Object other) =>
      other is TrafficTones &&
      moderate == other.moderate &&
      heavy == other.heavy &&
      severe == other.severe;

  @override
  int get hashCode => Object.hash(moderate, heavy, severe);
}

/// Whether [congestion] slows the way down: moderate, heavy or severe.
bool isSlowdown(DirectionsCongestion? congestion) => switch (congestion) {
  DirectionsCongestion.moderate ||
  DirectionsCongestion.heavy ||
  DirectionsCongestion.severe => true,
  _ => false,
};

/// What the readout calls the traffic of a slowdown: "Heavy traffic"; null for one
/// that isn't.
String? trafficLabel(DirectionsCongestion? congestion) => switch (congestion) {
  DirectionsCongestion.moderate => 'Moderate traffic',
  DirectionsCongestion.heavy => 'Heavy traffic',
  DirectionsCongestion.severe => 'Severe traffic',
  _ => null,
};

/// The tones of a route's graph, all of its primary color's hue but [ferry], [ground]
/// and [traffic]'s.
///
/// [best], [middle] and [worst] are the mode's best kind of way to its worst: freeway,
/// main road and street for a drive. On a light sheet they go from dark to light; on a
/// dark one from light to dark, so the best is the one that stands out either way.
/// Without the kinds of way, a drive's freeways are [best] and its other roads
/// [worst].
@immutable
class ProfileTones {
  const ProfileTones({
    required this.best,
    required this.middle,
    required this.worst,
    required this.ferry,
    required this.ground,
    this.traffic = TrafficTones.light,
  });

  final Color best;
  final Color middle;
  final Color worst;

  /// A ferry crossing: a quiet grey, not one of the ways at all.
  final Color ferry;

  /// The silhouette of the ground a ride or a walk goes over.
  final Color ground;

  /// What a stretch slowed by traffic is filled in, in place of its kind of way's tone.
  final TrafficTones traffic;

  /// The tone of [rank], 0 for the best kind of way and 2 for the worst.
  Color ofRank(int rank) => switch (rank) {
    0 => best,
    1 => middle,
    _ => worst,
  };

  /// The tone [run] is drawn in: its traffic's, if traffic slows it down; else, with
  /// [detailed], by its kind of way, or as a ferry; otherwise [best] for a motorway and
  /// [worst] for anything else.
  Color of(DirectionsRun run, {required bool detailed}) {
    if (traffic.of(run.congestion) case final slowed?) return slowed;
    if (!detailed) return run.motorway ? best : worst;
    final kind = run.kind;
    if (kind == null) return run.ferry ? ferry : worst;
    return ofRank(WayKinds.rankOf(kind));
  }

  @override
  bool operator ==(Object other) =>
      other is ProfileTones &&
      best == other.best &&
      middle == other.middle &&
      worst == other.worst &&
      ferry == other.ferry &&
      ground == other.ground &&
      traffic == other.traffic;

  @override
  int get hashCode => Object.hash(best, middle, worst, ferry, ground, traffic);
}

/// The graph's tones for [scheme], well apart in lightness: 0.28, 0.48 and 0.68 on a
/// light sheet, 0.82, 0.62 and 0.44 on a dark one.
ProfileTones profileTones(ColorScheme scheme) {
  final primary = HSLColor.fromColor(scheme.primary);
  // Enough color to tell the tones from the greys around them, whatever the seed.
  final hue = primary.withSaturation(math.max(primary.saturation, 0.35));
  final dark = scheme.brightness == Brightness.dark;
  Color tone(double light, double dim) =>
      hue.withLightness(dark ? dim : light).toColor();
  return ProfileTones(
    best: tone(0.28, 0.82),
    middle: tone(0.48, 0.62),
    worst: tone(0.68, 0.44),
    ferry: scheme.onSurfaceVariant.withValues(alpha: 0.4),
    ground: scheme.onSurfaceVariant.withValues(alpha: 0.22),
    traffic: TrafficTones.forBrightness(scheme.brightness),
  );
}

/// Black or white, whichever reads better on [background].
Color labelColorOn(Color background) {
  final luminance = background.computeLuminance();
  // Where white's contrast with it and black's are equal.
  return luminance > 0.179 ? Colors.black : Colors.white;
}

/// The three kinds of way the routes of a mode are among, best first, and what the
/// legend calls each.
enum WayKinds {
  driving(
    [
      DirectionsRunKind.freeway,
      DirectionsRunKind.mainRoad,
      DirectionsRunKind.street,
    ],
    ['Freeway', 'Main roads', 'Streets'],
  ),
  cycling(
    [
      DirectionsRunKind.trail,
      DirectionsRunKind.bikeLane,
      DirectionsRunKind.sharedRoad,
    ],
    ['Trail', 'Bike lane', 'Shared road'],
  ),
  walking(
    [
      DirectionsRunKind.path,
      DirectionsRunKind.sidewalk,
      DirectionsRunKind.stairs,
    ],
    ['Path', 'Sidewalk', 'Stairs'],
  );

  const WayKinds(this.kinds, this.names);

  /// The kinds, best first.
  final List<DirectionsRunKind> kinds;

  /// What the legend calls each of [kinds].
  final List<String> names;

  /// Which of its mode's three [kind] is: 0 for the best, 2 for the worst.
  static int rankOf(DirectionsRunKind kind) => switch (kind) {
    DirectionsRunKind.freeway ||
    DirectionsRunKind.trail ||
    DirectionsRunKind.path => 0,
    DirectionsRunKind.mainRoad ||
    DirectionsRunKind.bikeLane ||
    DirectionsRunKind.sidewalk => 1,
    DirectionsRunKind.street ||
    DirectionsRunKind.sharedRoad ||
    DirectionsRunKind.stairs => 2,
  };

  /// The mode [kind] is a kind of way for.
  static WayKinds ofKind(DirectionsRunKind kind) =>
      values.firstWhere((family) => family.kinds.contains(kind));

  /// The kinds [route]'s runs are among, or null if the router didn't say what any
  /// of its roads are.
  static WayKinds? of(DirectionsRoute route) {
    for (final run in route.runs) {
      final kind = run.kind;
      if (kind != null) return ofKind(kind);
    }
    return null;
  }

  /// The kinds the first of [routes] that says is among, or null if none does.
  static WayKinds? ofAll(List<DirectionsRoute> routes) {
    for (final route in routes) {
      final kinds = of(route);
      if (kinds != null) return kinds;
    }
    return null;
  }
}

/// Whether the router said what [runs]' roads are: then each run's kind of way, and
/// whether it's tolled, are true to the stretch itself.
bool hasWayKinds(List<DirectionsRun> runs) =>
    runs.any((run) => run.kind != null);
