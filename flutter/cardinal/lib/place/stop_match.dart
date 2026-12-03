/// Which of the app's GTFS stops an OpenStreetMap transit stop or station is, for its
/// card's departures: OSM and GTFS are mapped by different people, so names, positions
/// and numbers don't always agree, and a stop's card showing another stop's departures
/// (the one across the street, going the other way) is far worse than showing none.
///
/// The OSM side is [OsmStop.of], from a place's tags; the GTFS side is the stops a
/// nearby answer asked from the place lists ([stopCandidates]), each with the routes
/// that leave it. [matchStop] decides, by one rule, in order:
///
/// | Step | Candidates considered                        | Accepted when                    | Outcome      |
/// |------|----------------------------------------------|----------------------------------|--------------|
/// | 0    | every candidate                              | it runs a mode the OSM kind has  | the rest are |
/// |      |                                              | ([OsmStop.modes]) and, for a     | never chosen |
/// |      |                                              | stop, isn't contradicted: if OSM |              |
/// |      |                                              | has numbers and the candidate a  |              |
/// |      |                                              | `stop_code`, one must agree      |              |
/// | 1    | within [identifierReach] whose `stop_code`   | at most one stop (a stop) or one | [StopMatchReason.identifier], |
/// |      | or `stop_id` (a station's: or its parent's)  | station (a station) per feed;    | a station    |
/// |      | is one of OSM's numbers ([OsmStop.numbers])  | two in one feed is a conflict    | with its     |
/// |      |                                              |                                  | platforms    |
/// | 2a   | a stop: within [stopReach], names not        | the nearest is clear (the next   | [StopMatchReason.nearest] |
/// |      | unlike ([namesAlike] when both have names),  | is [clearRatio] times as far and |              |
/// |      | sharing a route with `route_ref` when both   | [clearMargin] further), and      |              |
/// |      | list routes                                  | something besides distance       |              |
/// |      |                                              | agrees: name, route, network or  |              |
/// |      |                                              | platform                         |              |
/// | 2b   | a station: within [stationReach], its        | at most one station per feed     | [StopMatchReason.stationName], |
/// |      | station's name (else its own) alike, routes  | (platforms without a parent      | all of them  |
/// |      | as for a stop                                | count as one)                    |              |
/// | -    | anything else                                |                                  | no match     |
///
/// A stop is never merged with another of its feed: two stops on opposite curbs, one
/// for each direction, are two GTFS stops, and only one of them is the OSM stop. Stops
/// of different feeds at one pole, each named by its own number, are one stop served
/// by two agencies, and are merged.
///
/// Network and operator never rule a candidate out (agencies' names in GTFS rarely
/// match OSM's), they only count as agreeing.
library;

import 'dart:math' as math;

import 'package:flutter/foundation.dart';

import '../directions/transit_plan.dart';
import '../store/store.dart';
import '../transit/nearby_transit.dart';

/// Whether an OSM transit place is one stop (a pole, a platform, a stop position) or a
/// station whose platforms are each a GTFS stop.
enum StopShape { stop, station }

/// What a route runs, coarsely, for telling a bus stop from a station's platforms.
enum TransitMode {
  bus,

  /// Light rail, streetcar, subway, train, monorail, funicular.
  rail,
  ferry,

  /// Gondolas and aerial trams.
  aerial;

  /// The mode of a GTFS `route_type`, extended values included; null for one that's
  /// none of these. A trolleybus (11) is a bus.
  static TransitMode? ofRouteType(int type) => switch (type) {
    3 || 11 || >= 200 && < 300 || >= 700 && < 900 => bus,
    0 ||
    1 ||
    2 ||
    5 ||
    7 ||
    12 ||
    >= 100 && < 200 ||
    >= 400 && < 500 ||
    >= 900 && < 1000 ||
    >= 1400 && < 1500 => rail,
    4 || >= 1000 && < 1300 => ferry,
    6 || >= 1300 && < 1400 => aerial,
    _ => null,
  };
}

/// How far a stop's numbers are trusted to name a candidate.
const identifierReach = 400.0;

/// How far from an OSM stop its GTFS stop may be, matched without numbers.
const stopReach = 40.0;

/// How far from an OSM station its platforms may be.
const stationReach = 400.0;

/// The nearest stop is clear when the next is at least this many times as far...
const clearRatio = 2.0;

/// ...and at least this many meters further.
const clearMargin = 10.0;

/// How alike two names must be, by [nameSimilarity], to be the same stop's.
const namesAlike = 0.6;

/// An OpenStreetMap transit stop or station, as [matchStop] reads its tags.
@immutable
class OsmStop {
  const OsmStop({
    required this.shape,
    required this.point,
    this.modes,
    this.names = const [],
    this.numbers = const {},
    this.routeRefs = const {},
    this.networks = const [],
    this.localRef,
  });

  /// The stop [tags] describe at [point], or null if they aren't a transit stop or
  /// station:
  ///
  /// | Tags                                                       | Shape   |
  /// |------------------------------------------------------------|---------|
  /// | `highway=bus_stop`, `railway=tram_stop`/`platform`/`stop`, | stop    |
  /// | `public_transport=platform`/`stop_position`                |         |
  /// | `railway=station`/`halt`/`subway_entrance`/                | station |
  /// | `train_station_entrance`, `public_transport=station`,      |         |
  /// | `amenity=bus_station`/`ferry_terminal`, `aerialway=station` |        |
  ///
  /// A place with both is a station.
  static OsmStop? of(Map<String, String> tags, LngLat point) {
    final shape = _shape(tags);
    if (shape == null) return null;
    String? tag(String key) {
      final value = tags[key]?.trim();
      return value == null || value.isEmpty ? null : value;
    }

    return OsmStop(
      shape: shape,
      point: point,
      modes: _modes(tags),
      names: [
        for (final key in const [
          'name',
          'official_name',
          'short_name',
          'alt_name',
        ])
          ..._split(tag(key)),
      ],
      numbers: {
        for (final MapEntry(:key, :value) in tags.entries)
          if (_isNumberKey(key))
            for (final v in _split(value)) v.toLowerCase(),
      },
      routeRefs: {for (final r in _split(tag('route_ref'))) _routeName(r)},
      networks: [..._split(tag('network')), ..._split(tag('operator'))],
      localRef: tag('local_ref'),
    );
  }

  final StopShape shape;
  final LngLat point;

  /// The modes it serves, or null when its tags don't say (a bare
  /// `public_transport=platform`), when any will do.
  final Set<TransitMode>? modes;

  /// Its names: `name`, `official_name`, `short_name`, then each `alt_name`.
  final List<String> names;

  /// The numbers it's known by, lowercase: each value of `ref`, `ref:*`,
  /// `gtfs:stop_id`, `gtfs:stop_id:*`, `gtfs:stop_code`, `gtfs:stop_code:*` and
  /// `gtfs_id`, split at `;`.
  final Set<String> numbers;

  /// Its `route_ref`, each as [_routeName] reads it.
  final Set<String> routeRefs;

  /// Its `network` and `operator`.
  final List<String> networks;

  /// Its `local_ref`: a platform's letter or number.
  final String? localRef;

  static StopShape? _shape(Map<String, String> tags) {
    final railway = tags['railway'];
    final pt = tags['public_transport'];
    final amenity = tags['amenity'];
    if (railway == 'station' ||
        railway == 'halt' ||
        railway == 'subway_entrance' ||
        railway == 'train_station_entrance' ||
        pt == 'station' ||
        amenity == 'bus_station' ||
        amenity == 'ferry_terminal' ||
        tags['aerialway'] == 'station') {
      return StopShape.station;
    }
    if (tags['highway'] == 'bus_stop' ||
        railway == 'tram_stop' ||
        railway == 'platform' ||
        railway == 'stop' ||
        pt == 'platform' ||
        pt == 'stop_position') {
      return StopShape.stop;
    }
    return null;
  }

  static Set<TransitMode>? _modes(Map<String, String> tags) {
    final modes = <TransitMode>{};
    bool yes(String key) => tags[key] == 'yes';
    if (yes('bus') || yes('trolleybus') || tags['highway'] == 'bus_stop') {
      modes.add(TransitMode.bus);
    }
    if (tags['amenity'] == 'bus_station') modes.add(TransitMode.bus);
    if (const [
          'tram',
          'light_rail',
          'train',
          'subway',
          'monorail',
          'funicular',
        ].any(yes) ||
        tags.containsKey('railway') ||
        const {
          'subway',
          'light_rail',
          'train',
          'monorail',
          'funicular',
        }.contains(tags['station'])) {
      modes.add(TransitMode.rail);
    }
    if (yes('ferry') || tags['amenity'] == 'ferry_terminal') {
      modes.add(TransitMode.ferry);
    }
    if (yes('aerialway') || tags['aerialway'] == 'station') {
      modes.add(TransitMode.aerial);
    }
    return modes.isEmpty ? null : modes;
  }

  static bool _isNumberKey(String key) =>
      key == 'ref' ||
      key.startsWith('ref:') ||
      key == 'gtfs_id' ||
      key == 'gtfs:stop_id' ||
      key.startsWith('gtfs:stop_id:') ||
      key == 'gtfs:stop_code' ||
      key.startsWith('gtfs:stop_code:');
}

/// Which GTFS stop: a `stop_id` is only unique within its feed.
typedef StopKey = ({String feed, String stopId});

/// A GTFS stop a nearby answer lists, with the routes that leave it.
@immutable
class StopCandidate {
  const StopCandidate({
    required this.feed,
    required this.stopId,
    required this.point,
    this.name,
    this.code,
    this.platform,
    this.parentStation,
    this.parentStationName,
    this.routes = const [],
    this.agencies = const {},
  });

  final String feed;
  final String stopId;
  final LngLat? point;
  final String? name;
  final String? code;
  final String? platform;
  final String? parentStation;
  final String? parentStationName;

  /// The routes that leave it within the answer's horizon.
  final List<TransitRoute> routes;

  /// Their agencies' names.
  final Set<String> agencies;

  StopKey get key => (feed: feed, stopId: stopId);
}

/// Each stop [answer]'s pages leave from, once, with the routes that leave it.
List<StopCandidate> stopCandidates(NearbyTransit answer) {
  final stops = <StopKey, StopRef>{};
  final routes = <StopKey, Map<String, TransitRoute>>{};
  final agencies = <StopKey, Set<String>>{};
  for (final route in answer.routes) {
    for (final page in route.pages) {
      final key = (feed: page.stop.feed ?? route.feed, stopId: page.stop.id);
      stops[key] ??= page.stop;
      (routes[key] ??= {})[route.route.id] = route.route;
      if (route.agency case final agency?) (agencies[key] ??= {}).add(agency);
    }
  }
  return [
    for (final MapEntry(:key, value: stop) in stops.entries)
      StopCandidate(
        feed: key.feed,
        stopId: key.stopId,
        point: switch (stop.point) {
          final p? => LngLat(p.lng, p.lat),
          null => null,
        },
        name: stop.name == stop.id ? null : stop.name,
        code: stop.code,
        platform: stop.platform,
        parentStation: stop.parentStation,
        parentStationName: stop.parentStationName,
        routes: routes[key]!.values.toList(),
        agencies: agencies[key] ?? const {},
      ),
  ];
}

/// Why [matchStop] decided as it did.
enum StopMatchReason {
  /// One of the OSM stop's numbers names it.
  identifier,

  /// The nearest, clearly, with its name, route, network or platform agreeing.
  nearest,

  /// A station's platforms, by the station's name.
  stationName,

  /// Nothing fits.
  none,

  /// Numbers name two stops (or stations) of one feed.
  conflicting,

  /// More than one fits, none clearly.
  ambiguous,

  /// The nearest fits, but only distance says so.
  unsupported;

  bool get matched =>
      this == identifier || this == nearest || this == stationName;
}

/// Which GTFS stops an OSM stop is: empty unless [reason] is a match.
@immutable
class StopMatch {
  const StopMatch(this.reason, [this.stops = const {}]);

  final StopMatchReason reason;
  final Set<StopKey> stops;

  bool get matched => stops.isNotEmpty;

  @override
  String toString() => 'StopMatch(${reason.name}, $stops)';
}

/// Which of [candidates] [osm] is, by the rule in the library's documentation.
StopMatch matchStop(OsmStop osm, List<StopCandidate> candidates) {
  final station = osm.shape == StopShape.station;
  final usable = <(StopCandidate, double)>[
    for (final c in candidates)
      if (c.point case final point?
          when _modeFits(osm, c) && (station || !_contradicted(osm, c)))
        (c, metersBetween(osm.point, point)),
  ]..sort((a, b) => a.$2.compareTo(b.$2));

  // 1: by number.
  final numbered = [
    for (final (c, d) in usable)
      if (d <= identifierReach && _numbered(osm, c, station: station)) c,
  ];
  if (numbered.isNotEmpty) {
    final stops = station
        ? [
            for (final (c, d) in usable)
              if (d <= stationReach &&
                  numbered.any(
                    (n) =>
                        identical(n, c) ||
                        (n.parentStation != null &&
                            n.feed == c.feed &&
                            n.parentStation == c.parentStation),
                  ))
                c,
          ]
        : numbered;
    if (!_onePerFeed(stops, station: station)) {
      return const StopMatch(StopMatchReason.conflicting);
    }
    return StopMatch(StopMatchReason.identifier, {
      for (final c in stops) c.key,
    });
  }
  return station ? _byStationName(osm, usable) : _byNearest(osm, usable);
}

/// Step 2a: the nearest stop, if it's clearly the nearest and more than distance
/// agrees.
StopMatch _byNearest(OsmStop osm, List<(StopCandidate, double)> usable) {
  final fits = [
    for (final (c, d) in usable)
      if (d <= stopReach && _namesFit(osm, [c.name]) && _routesFit(osm, c))
        (c, d),
  ];
  if (fits.isEmpty) return const StopMatch(StopMatchReason.none);
  final (nearest, d) = fits.first;
  if (fits.length > 1) {
    final next = fits[1].$2;
    if (next < d * clearRatio || next < d + clearMargin) {
      return const StopMatch(StopMatchReason.ambiguous);
    }
  }
  final agrees =
      _bestSimilarity(osm.names, [nearest.name]) >= namesAlike ||
      _routesShared(osm, nearest) ||
      _networkAgrees(osm, nearest) ||
      (osm.localRef != null &&
          nearest.platform?.toLowerCase() == osm.localRef!.toLowerCase());
  if (!agrees) return const StopMatch(StopMatchReason.unsupported);
  return StopMatch(StopMatchReason.nearest, {nearest.key});
}

/// Step 2b: a station's platforms, by its name.
StopMatch _byStationName(OsmStop osm, List<(StopCandidate, double)> usable) {
  if (osm.names.isEmpty) return const StopMatch(StopMatchReason.unsupported);
  final fits = [
    for (final (c, d) in usable)
      if (d <= stationReach &&
          _bestSimilarity(osm.names, [c.parentStationName, c.name]) >=
              namesAlike &&
          _routesFit(osm, c))
        c,
  ];
  if (fits.isEmpty) return const StopMatch(StopMatchReason.none);
  if (!_onePerFeed(fits, station: true)) {
    return const StopMatch(StopMatchReason.ambiguous);
  }
  return StopMatch(StopMatchReason.stationName, {for (final c in fits) c.key});
}

/// Whether [stops] have at most one stop of each feed, or for [station], at most one
/// station of each feed (platforms without a parent counting as one).
bool _onePerFeed(List<StopCandidate> stops, {required bool station}) {
  final seen = <String, String?>{};
  for (final c in stops) {
    final which = station ? c.parentStation : c.stopId;
    if (seen.containsKey(c.feed) && seen[c.feed] != which) return false;
    seen[c.feed] = which;
  }
  return true;
}

bool _modeFits(OsmStop osm, StopCandidate c) {
  final modes = osm.modes;
  if (modes == null) return true;
  return c.routes.any((r) => modes.contains(TransitMode.ofRouteType(r.type)));
}

/// Whether [osm]'s numbers say it isn't [c]: it has some, [c] has a code, and neither
/// [c]'s code nor its `stop_id` is among them.
bool _contradicted(OsmStop osm, StopCandidate c) =>
    osm.numbers.isNotEmpty &&
    c.code != null &&
    !osm.numbers.contains(c.code!.toLowerCase()) &&
    !osm.numbers.contains(c.stopId.toLowerCase());

bool _numbered(OsmStop osm, StopCandidate c, {required bool station}) {
  bool named(String? id) =>
      id != null && osm.numbers.contains(id.toLowerCase());
  return named(c.code) ||
      named(c.stopId) ||
      (station && named(c.parentStation));
}

/// Whether [names] (a candidate's) aren't unlike [osm]'s: alike, or one side has none.
bool _namesFit(OsmStop osm, List<String?> names) {
  if (osm.names.isEmpty || names.nonNulls.isEmpty) return true;
  return _bestSimilarity(osm.names, names) >= namesAlike;
}

/// Whether [c]'s routes don't contradict [osm]'s `route_ref`: they share one, or
/// either side lists none.
bool _routesFit(OsmStop osm, StopCandidate c) =>
    osm.routeRefs.isEmpty || c.routes.isEmpty || _routesShared(osm, c);

bool _routesShared(OsmStop osm, StopCandidate c) => c.routes.any(
  (r) =>
      (r.shortName != null &&
          osm.routeRefs.contains(_routeName(r.shortName!))) ||
      (r.longName != null && osm.routeRefs.contains(_routeName(r.longName!))),
);

bool _networkAgrees(OsmStop osm, StopCandidate c) =>
    _bestSimilarity(osm.networks, c.agencies.toList()) >= namesAlike;

double _bestSimilarity(List<String> a, List<String?> b) {
  var best = 0.0;
  for (final x in a) {
    for (final y in b.nonNulls) {
      best = math.max(best, nameSimilarity(x, y));
    }
  }
  return best;
}

/// How alike two stop names are, from 0 to 1: the Dice coefficient of their
/// [nameTokens], so word order doesn't matter ("Main St & 1st Ave" is "1st Avenue and
/// Main Street").
double nameSimilarity(String a, String b) {
  final x = nameTokens(a), y = nameTokens(b);
  if (x.isEmpty || y.isEmpty) return 0;
  final shared = x.intersection(y).length;
  return 2 * shared / (x.length + y.length);
}

/// A stop name's words, lowercase, each in one spelling: "&" and "@" are "and",
/// street types and compass points abbreviated ("Northeast" is "ne", "Avenue" "ave"),
/// ordinals bare ("1st" is "1"), and words every stop name might have dropped
/// ("and", "station", "northbound", "bay").
Set<String> nameTokens(String name) {
  final words = name
      .toLowerCase()
      .replaceAll('&', ' and ')
      .replaceAll('@', ' and ')
      .replaceAll(RegExp(r"['’]"), '')
      .split(RegExp(r'[^\p{L}\p{N}]+', unicode: true));
  return {
    for (final word in words)
      if (word.isNotEmpty)
        if (_normalWord(word) case final w? when w.isNotEmpty) w,
  };
}

String? _normalWord(String word) {
  if (_dropped.contains(word)) return null;
  final ordinal = RegExp(r'^(\d+)(st|nd|rd|th)$').firstMatch(word);
  if (ordinal != null) return ordinal[1];
  return _spellings[word] ?? word;
}

const _dropped = {
  'and',
  'at',
  'the',
  'station',
  'stn',
  'stop',
  'bay',
  'platform',
  'northbound',
  'southbound',
  'eastbound',
  'westbound',
  'inbound',
  'outbound',
  'nb',
  'sb',
  'eb',
  'wb',
};

const _spellings = {
  'street': 'st',
  'avenue': 'ave',
  'av': 'ave',
  'boulevard': 'blvd',
  'road': 'rd',
  'drive': 'dr',
  'place': 'pl',
  'court': 'ct',
  'lane': 'ln',
  'parkway': 'pkwy',
  'highway': 'hwy',
  'terrace': 'ter',
  'square': 'sq',
  'center': 'ctr',
  'centre': 'ctr',
  'mount': 'mt',
  'saint': 'st',
  'north': 'n',
  'south': 's',
  'east': 'e',
  'west': 'w',
  'northeast': 'ne',
  'northwest': 'nw',
  'southeast': 'se',
  'southwest': 'sw',
};

/// A route's name for comparing with `route_ref`: lowercase, without "line" ("1
/// Line" is "1").
String _routeName(String name) => name
    .toLowerCase()
    .replaceAll(RegExp(r'\bline\b'), '')
    .replaceAll(RegExp(r'\s+'), ' ')
    .trim();

List<String> _split(String? value) => [
  if (value != null)
    for (final part in value.split(';'))
      if (part.trim().isNotEmpty) part.trim(),
];

/// Meters between [a] and [b] on the earth's surface.
double metersBetween(LngLat a, LngLat b) {
  const r = 6371008.8;
  double rad(double deg) => deg * math.pi / 180;
  final dLat = rad(b.lat - a.lat), dLon = rad(b.lon - a.lon);
  final h =
      math.pow(math.sin(dLat / 2), 2) +
      math.cos(rad(a.lat)) *
          math.cos(rad(b.lat)) *
          math.pow(math.sin(dLon / 2), 2);
  return 2 * r * math.asin(math.sqrt(h));
}
