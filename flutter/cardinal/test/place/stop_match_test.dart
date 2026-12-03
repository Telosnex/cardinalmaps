import 'dart:math' as math;

import 'package:cardinal/directions/transit_plan.dart';
import 'package:cardinal/place/stop_match.dart';
import 'package:cardinal/store/store.dart';
import 'package:flutter_test/flutter_test.dart';

import '../fakes/fake_nearby.dart';
import 'samples.dart' as samples;

/// Where the OSM stops are: a made-up corner.
const _here = LngLat(-122.3000, 47.6000);

/// [meters] east and [north] meters north of [_here].
LngLat _at(double meters, [double north = 0]) => LngLat(
  _here.lon + meters / (111320 * math.cos(_here.lat * math.pi / 180)),
  _here.lat + north / 110574,
);

const _metro = 'metro';
const _sound = 'sound';

TransitRoute _route(String name, {int type = 3}) => TransitRoute.fromJson({
  'route_id': 'r$name',
  'short_name': name,
  'route_type': type,
});

StopCandidate _stop(
  String id, {
  required LngLat at,
  String feed = _metro,
  String? name,
  String? code,
  String? platform,
  String? parent,
  String? parentName,
  List<TransitRoute>? routes,
  Set<String> agencies = const {'Metro Transit'},
}) => StopCandidate(
  feed: feed,
  stopId: id,
  point: at,
  name: name,
  code: code,
  platform: platform,
  parentStation: parent,
  parentStationName: parentName,
  routes: routes ?? [_route('8')],
  agencies: agencies,
);

OsmStop _osm(Map<String, String> tags, [LngLat at = _here]) =>
    OsmStop.of(tags, at)!;

void main() {
  group('reads OSM stops', () {
    test('of every transit kind, and nothing else', () {
      expect(_osm({'highway': 'bus_stop'}).shape, StopShape.stop);
      expect(_osm({'railway': 'tram_stop'}).shape, StopShape.stop);
      expect(_osm({'public_transport': 'platform'}).shape, StopShape.stop);
      expect(_osm({'public_transport': 'stop_position'}).shape, StopShape.stop);
      expect(_osm(samples.beaconHill).shape, StopShape.station);
      expect(_osm({'railway': 'halt'}).shape, StopShape.station);
      expect(_osm({'railway': 'subway_entrance'}).shape, StopShape.station);
      expect(_osm({'amenity': 'ferry_terminal'}).shape, StopShape.station);
      expect(_osm({'amenity': 'bus_station'}).shape, StopShape.station);
      expect(OsmStop.of(samples.wayward, _here), isNull);
      expect(OsmStop.of(const {}, _here), isNull);
    });

    test('with the modes their tags say', () {
      expect(_osm(samples.busStop).modes, {TransitMode.bus});
      expect(_osm(samples.beaconHill).modes, {TransitMode.rail});
      expect(_osm({'amenity': 'ferry_terminal'}).modes, {TransitMode.ferry});
      expect(
        _osm({'public_transport': 'platform', 'bus': 'yes', 'tram': 'yes'})
            .modes,
        {TransitMode.bus, TransitMode.rail},
      );
      // A bare platform could be anything.
      expect(_osm({'public_transport': 'platform'}).modes, isNull);
    });

    test('with every number, names and routes', () {
      final stop = _osm(samples.busStop);
      expect(stop.numbers, {'10001', '2001'});
      expect(stop.names, ['Main Street & 1st Avenue']);
      expect(stop.routeRefs, {'8'});
      expect(stop.networks, ['King County Metro', 'King County Metro']);
      expect(
        _osm({
          'highway': 'bus_stop',
          'gtfs:stop_id': 'A1;A2',
          'gtfs:stop_code:metro': ' 77 ',
          'route_ref': '1 Line; 44',
        }).numbers,
        {'a1', 'a2', '77'},
      );
      expect(
        _osm({'highway': 'bus_stop', 'route_ref': '1 Line; 44'}).routeRefs,
        {'1', '44'},
      );
    });
  });

  group('names', () {
    test('compare in any order and spelling', () {
      expect(
        nameSimilarity('Main Street & 1st Avenue', 'Main St & 1st Ave'),
        1,
      );
      expect(nameSimilarity('1st Ave and Main St', 'Main St & 1st Ave'), 1);
      expect(
        nameSimilarity(
          'Northeast 45th Street @ Roosevelt Way NE',
          'NE 45th St & Roosevelt Way NE',
        ),
        1,
      );
      expect(nameSimilarity('Mount Baker Station', 'Mt Baker'), 1);
      expect(
        nameSimilarity('Beacon Hill', 'Beacon Hill Station - Northbound'),
        1,
      );
    });

    test("don't match another corner", () {
      expect(
        nameSimilarity('Pine St & 9th Ave', 'Pike St & Boren Ave'),
        lessThan(namesAlike),
      );
      expect(nameSimilarity('', 'Main St'), 0);
    });
  });

  group('a bus stop', () {
    // A Metro stop with its number in `ref`, and the stop across the street, the
    // other way, named the same.
    final here = _stop(
      '10001',
      at: _at(0, 4),
      name: 'Main St & 1st Ave',
      code: '10001',
    );
    final across = _stop(
      '10002',
      at: _at(0, -16),
      name: 'Main St & 1st Ave',
      code: '10002',
    );

    test('is the one its number names', () {
      expect(
        matchStop(_osm(samples.busStop), [across, here]),
        isA<StopMatch>()
            .having((m) => m.reason, 'reason', StopMatchReason.identifier)
            .having((m) => m.stops, 'stops', {here.key}),
      );
    });

    test('is the one its number names, even when the other is nearer', () {
      final m = matchStop(_osm(samples.busStop, _at(0, -14)), [across, here]);
      expect(m.reason, StopMatchReason.identifier);
      expect(m.stops, {here.key});
    });

    test('whose number names neither is neither', () {
      final tags = {...samples.busStop, 'ref': '10003'}
        ..remove('gtfs:stop_id:US-WA-KCM')
        ..remove('ref:community_transit');
      final m = matchStop(_osm(tags), [across, here]);
      expect(m.matched, isFalse);
      expect(m.reason, StopMatchReason.none);
    });

    test('is too far for its number past $identifierReach m', () {
      final far = _stop('10001', at: _at(500), code: '10001');
      expect(matchStop(_osm(samples.busStop), [far]).matched, isFalse);
    });

    test('of two agencies at one pole is both', () {
      final community = _stop(
        '2001',
        feed: 'community',
        at: _at(2),
        name: 'Main St & 1st Ave',
        code: '2001',
      );
      final m = matchStop(_osm(samples.busStop), [here, community, across]);
      expect(m.reason, StopMatchReason.identifier);
      expect(m.stops, {here.key, community.key});
    });

    test('whose numbers name two stops of one feed is none', () {
      final tags = {'highway': 'bus_stop', 'ref': '10001;10002'};
      final m = matchStop(_osm(tags), [here, across]);
      expect(m.reason, StopMatchReason.conflicting);
      expect(m.matched, isFalse);
    });

    test('by gtfs:stop_id, where there are no codes', () {
      final a = _stop('A1', at: _at(30));
      final b = _stop('B7', at: _at(1));
      final m = matchStop(
        _osm({'highway': 'bus_stop', 'gtfs:stop_id:metro': 'X9;A1'}),
        [b, a],
      );
      expect(m.stops, {a.key});
    });

    group('without numbers', () {
      final unnumbered = {
        'highway': 'bus_stop',
        'name': 'Main Street & 1st Avenue',
        'route_ref': '8',
      };
      final near = _stop('10001', at: _at(0, 3), name: 'Main St & 1st Ave');
      final opposite = _stop(
        '10002',
        at: _at(0, -17),
        name: 'Main St & 1st Ave',
      );

      test('is the nearest, when it clearly is', () {
        final m = matchStop(_osm(unnumbered), [opposite, near]);
        expect(m.reason, StopMatchReason.nearest);
        expect(m.stops, {near.key});
      });

      test('in the middle of the street, is neither', () {
        final m = matchStop(_osm(unnumbered, _at(0, -6)), [opposite, near]);
        expect(m.reason, StopMatchReason.ambiguous);
        expect(m.matched, isFalse);
      });

      test('never merges the two directions', () {
        for (final north in [-20.0, -10.0, -7.0, -4.0, 0.0, 3.0, 6.0]) {
          final m = matchStop(_osm(unnumbered, _at(0, north)), [
            opposite,
            near,
          ]);
          expect(m.stops.length, lessThanOrEqualTo(1), reason: '$north');
        }
      });

      test('with another name, is none', () {
        final pike = _stop('20001', at: _at(0, 2), name: 'Pike St & Boren Ave');
        final m = matchStop(
          _osm({'highway': 'bus_stop', 'name': 'Pine St & 9th Ave'}),
          [pike],
        );
        expect(m.matched, isFalse);
        expect(m.reason, StopMatchReason.none);
      });

      test('with other routes, is none', () {
        final other = _stop(
          '10001',
          at: _at(0, 3),
          name: 'Main St & 1st Ave',
          routes: [_route('44')],
        );
        expect(matchStop(_osm(unnumbered), [other]).matched, isFalse);
      });

      test('a train passing by is not its stop', () {
        final rail = _stop(
          'R1',
          at: _at(0, 3),
          name: 'Main St & 1st Ave',
          routes: [_route('1 Line', type: 0)],
        );
        expect(matchStop(_osm(unnumbered), [rail]).matched, isFalse);
      });

      test('unnamed and without routes, only distance agrees: none', () {
        final m = matchStop(_osm({'highway': 'bus_stop'}), [near]);
        expect(m.reason, StopMatchReason.unsupported);
        expect(m.matched, isFalse);
      });

      test('unnamed, with its route, is the nearest', () {
        final m = matchStop(_osm({'highway': 'bus_stop', 'route_ref': '8'}), [
          near,
        ]);
        expect(m.stops, {near.key});
      });

      test('with no GTFS stop near it, is none', () {
        final far = _stop('10009', at: _at(0, 60), name: 'Main St & 1st Ave');
        expect(matchStop(_osm(unnumbered), [far]).matched, isFalse);
        expect(matchStop(_osm(unnumbered), const []).matched, isFalse);
      });
    });
  });

  group('a light rail station', () {
    // Its two platforms, one each way, a block off, and a bus stop by the entrance
    // named for it.
    final north = _stop(
      'L-N',
      feed: _sound,
      at: _at(-80, 90),
      name: 'Beacon Hill Station - Northbound',
      parent: 'L-BH',
      parentName: 'Beacon Hill Station',
      routes: [_route('1 Line', type: 0)],
      agencies: {'Sound Transit'},
    );
    final south = _stop(
      'L-S',
      feed: _sound,
      at: _at(-80, 70),
      name: 'Beacon Hill Station - Southbound',
      parent: 'L-BH',
      parentName: 'Beacon Hill Station',
      routes: [_route('1 Line', type: 0)],
      agencies: {'Sound Transit'},
    );
    final bus = _stop(
      '30001',
      at: _at(10),
      name: 'Beacon Hill Station',
      code: '30001',
      routes: [_route('36')],
    );

    test('is both its platforms, and not the bus stop', () {
      final m = matchStop(_osm(samples.beaconHill), [bus, north, south]);
      expect(m.reason, StopMatchReason.stationName);
      expect(m.stops, {north.key, south.key});
    });

    test('by the platforms of the parent its gtfs:stop_id names', () {
      final m = matchStop(
        _osm({'railway': 'station', 'gtfs:stop_id': 'L-BH'}),
        [north, south, bus],
      );
      expect(m.reason, StopMatchReason.identifier);
      expect(m.stops, {north.key, south.key});
    });

    test('named otherwise, is none', () {
      final m = matchStop(
        _osm({
          'railway': 'station',
          'station': 'light_rail',
          'name': 'Mount Baker',
        }),
        [north, south],
      );
      expect(m.matched, isFalse);
    });

    test('unnamed, is none', () {
      expect(
        matchStop(_osm({'railway': 'station'}), [north, south]).matched,
        isFalse,
      );
    });

    test('near two stations of its name in one feed, is none', () {
      final other = _stop(
        'X-1',
        feed: _sound,
        at: _at(100),
        name: 'Beacon Hill',
        parent: 'X',
        parentName: 'Beacon Hill',
        routes: [_route('2 Line', type: 0)],
      );
      final m = matchStop(_osm(samples.beaconHill), [north, south, other]);
      expect(m.reason, StopMatchReason.ambiguous);
    });

    test('of two railroads is both of theirs', () {
      final amtrak = _stop(
        'BHS',
        feed: 'amtrak',
        at: _at(-60, 80),
        name: 'Beacon Hill',
        routes: [_route('Cascades', type: 2)],
      );
      final m = matchStop(_osm(samples.beaconHill), [north, south, amtrak]);
      expect(m.stops, {north.key, south.key, amtrak.key});
    });

    test('past $stationReach m is none', () {
      final far = _stop(
        'L-F',
        feed: _sound,
        at: _at(-500),
        name: 'Beacon Hill',
        routes: [_route('1 Line', type: 0)],
      );
      expect(matchStop(_osm(samples.beaconHill), [far]).matched, isFalse);
    });
  });

  test("reads a nearby answer's stops, each with its routes", () {
    final answer = fakeNearby([
      nearbyRouteJson('8', stop: 'A'),
      nearbyRouteJson('44', stop: 'A'),
      nearbyRouteJson('62', stop: 'B'),
    ]);
    final stops = stopCandidates(answer);
    expect([for (final s in stops) s.stopId], ['A', 'B']);
    expect([for (final r in stops.first.routes) r.name], ['8', '44']);
    expect(stops.first.feed, 'us-wa-Metro-Transit');
    expect(stops.first.agencies, {'Metro Transit'});
    expect(stops.first.point, const LngLat(-122.35, 47.65));
  });
}
