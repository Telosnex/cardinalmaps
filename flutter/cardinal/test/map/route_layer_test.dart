import 'package:cardinal/directions/route_tones.dart';
import 'package:cardinal/map/route_layer.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:routing/routing.dart';

import '../fakes/fake_routes.dart';

const _low = DirectionsCongestion.low;
const _unknown = DirectionsCongestion.unknown;
const _moderate = DirectionsCongestion.moderate;
const _heavy = DirectionsCongestion.heavy;
const _severe = DirectionsCongestion.severe;

/// Six points eastward, a tenth of a degree apart: five segments.
final _points = [
  for (var i = 0; i < 6; i++) [i / 10, 0.0],
];

List<Map> _features(Map<String, Object?> json, String role) => [
  for (final f in (json['features']! as List).cast<Map>())
    if ((f['properties'] as Map)['role'] == role) f,
];

List<double> _lngs(Map feature) => [
  for (final p in (feature['geometry'] as Map)['coordinates'] as List)
    (p as List).first as double,
];

void main() {
  group('a route\'s slowdowns', () {
    final line = [
      for (final p in _points) DirectionsPoint(lat: p[1], lng: p[0]),
    ];

    test('are its runs of moderate, heavy or severe segments, end to end', () {
      final stretches = trafficStretches(line, [
        _low,
        _moderate,
        _moderate,
        _heavy,
        _unknown,
      ]);
      expect(stretches.map((s) => s.level), [_moderate, _heavy]);
      expect(stretches[0].points.map((p) => p.lng), [0.1, 0.2, 0.3]);
      expect(stretches[1].points.map((p) => p.lng), [0.3, 0.4]);
      expect(trafficStretches(line, List.filled(5, _severe)), hasLength(1));
    });

    test('are none without traffic data, or with too little to place', () {
      expect(trafficStretches(line, const []), isEmpty);
      expect(trafficStretches(line, [_heavy, _heavy]), isEmpty);
      // Light and unknown traffic draws as no traffic.
      expect(trafficStretches(line, [_low, _unknown, _low, _low, _low]), []);
    });

    test('are drawn for the selected route only', () {
      final congestion = [_low, _heavy, _heavy, _severe, _low];
      final routes = [
        fakeRoute(_points, congestion: congestion),
        fakeRoute(_points, congestion: List.filled(5, _moderate)),
      ];
      final json = routesGeoJson(
        routes,
        selected: 0,
        destination: null,
        dark: false,
      );
      final traffic = _features(json, 'traffic');
      expect(traffic.map((f) => (f['properties'] as Map)['level']), [
        'heavy',
        'severe',
      ]);
      expect(_lngs(traffic[0]), [0.1, 0.2, 0.3]);
      expect(_lngs(traffic[1]), [0.3, 0.4]);
      // The lines themselves are as they were.
      expect(_features(json, 'line'), hasLength(2));
      final other = routesGeoJson(
        routes,
        selected: 1,
        destination: null,
        dark: false,
      );
      expect(_features(other, 'traffic'), hasLength(1));
      // A route without traffic data draws none.
      expect(
        _features(
          routesGeoJson(
            [fakeRoute(_points)],
            selected: 0,
            destination: null,
            dark: false,
          ),
          'traffic',
        ),
        isEmpty,
      );
    });

    test('are drawn ahead while navigating, under the part traveled', () {
      final json = navigationGeoJson(
        line,
        line.take(3).toList(),
        congestion: [_moderate, _low, _low, _low, _low],
      );
      expect(
        (json['features']! as List).map(
          (f) => ((f as Map)['properties'] as Map)['role'],
        ),
        ['traffic', 'ahead', 'traveled'],
      );
    });
  });

  group('the layers', () {
    Map<String, Object?> style() => {
      'sources': <String, Object?>{},
      'layers': <Object?>[
        {'id': 'road', 'type': 'line'},
        {'id': 'label', 'type': 'symbol'},
      ],
    };
    List<String> ids(Map<String, Object?> style) => [
      for (final l in style['layers']! as List) (l as Map)['id'] as String,
    ];
    Map layer(Map<String, Object?> style, String id) =>
        (style['layers']! as List).cast<Map>().firstWhere((l) => l['id'] == id);

    test('put the slowdowns over the selected route, as wide and under the '
        'labels, and the ones ahead under the part traveled', () {
      final light = style();
      addRouteLayers(light);
      final order = ids(light);
      expect(
        order.indexOf('route-selected-traffic'),
        order.indexOf('route-selected') + 1,
      );
      expect(
        order.indexOf('route-selected-traffic'),
        lessThan(order.indexOf('label')),
      );
      expect(
        order.indexOf('navigation-ahead-traffic'),
        allOf(
          greaterThan(order.indexOf('navigation-ahead')),
          lessThan(order.indexOf('navigation-traveled-casing')),
        ),
      );
      final traffic = layer(light, 'route-selected-traffic');
      expect(
        (traffic['paint'] as Map)['line-width'],
        (layer(light, 'route-selected')['paint'] as Map)['line-width'],
      );
      expect((traffic['paint'] as Map)['line-color'], [
        'match',
        ['get', 'level'],
        'moderate',
        '#f08c00',
        'heavy',
        '#e03131',
        '#a61e1e',
      ]);
    });

    test('use the dark tones in a dark style', () {
      final dark = style();
      addRouteLayers(dark, dark: true);
      final color =
          (layer(dark, 'route-selected-traffic')['paint'] as Map)['line-color']
              as List;
      String css(int argb) =>
          '#${(argb & 0xffffff).toRadixString(16).padLeft(6, '0')}';
      expect(color[3], css(TrafficTones.dark.moderate.toARGB32()));
      expect(color[5], css(TrafficTones.dark.heavy.toARGB32()));
      expect(color[6], css(TrafficTones.dark.severe.toARGB32()));
    });
  });
}
