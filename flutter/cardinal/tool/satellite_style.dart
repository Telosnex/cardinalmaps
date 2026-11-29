// Derives the Satellite style from the dark streets style:
//
//     dart run tool/satellite_style.dart [dark-streets.json] [satellite.json]
//
// Rerun it whenever the streets style changes. Satellite is imagery with our own roads
// and labels on top (a hybrid): the imagery is a raster layer at the bottom, from the
// `satellite` source, whose tiles and attribution the app gives sparkle from the imagery
// provider's TileJSON (`--tiles-on-demand`, `CARDINAL_SATELLITE_TILEJSON`). Over it,
// from the streets style's own layers:
//
// - roads as thin, semi-transparent lines, with no casings, fills, buildings or
//   landcover;
// - place, road and water names, POI icons and labels (transit stops among them),
//   highway shields and borders.
//
// The dark streets style already has light labels on dark halos; here the halos are
// made heavier and the text lighter, to read over any imagery. One look serves light
// and dark mode. Every layer is either kept (and listed here) or dropped by rule, and a
// layer the rules don't cover stops the script, so a new one can't slip in unseen.
import 'dart:convert';
import 'dart:io';

const _defaultStreets = 'assets/map/headway-dark.json';
const _defaultSatellite = 'assets/map/cardinal-satellite.json';

void main(List<String> args) {
  final streets = args.isNotEmpty ? args[0] : _defaultStreets;
  final out = args.length > 1 ? args[1] : _defaultSatellite;
  final style =
      jsonDecode(File(streets).readAsStringSync()) as Map<String, Object?>;
  satellite(style);
  // Through a symlink, as assets/map's styles are, write the file it points at.
  final file = File(out);
  final target = FileSystemEntity.isLinkSync(out)
      ? File(file.resolveSymbolicLinksSync())
      : file;
  target.writeAsStringSync(
    '${const JsonEncoder.withIndent('  ').convert(style)}\n',
  );
}

/// The imagery's source: the app gives its tiles (see the comment at the top).
const satelliteSource = 'satellite';

/// The ground where imagery hasn't loaded, or is missing: as dark as the streets style's.
const _ground = '#1a1d21';

/// Road lines kept, by id after `road_` or `bridge_`, and how each is drawn: a color,
/// an opacity, and a share of the streets style's width.
const _roads = <String, (String, double, double)>{
  'motorway': ('#ffd98a', 0.6, 0.4),
  'trunk': ('#ffd98a', 0.6, 0.4),
  'motorway_ramp': ('#ffd98a', 0.5, 0.4),
  'primary': ('#ffffff', 0.5, 0.4),
  'secondary_tertiary': ('#ffffff', 0.45, 0.4),
  'ramp': ('#ffffff', 0.4, 0.4),
  'minor': ('#ffffff', 0.35, 0.35),
  'service_track': ('#ffffff', 0.3, 0.35),
  'path_pedestrian': ('#ffffff', 0.3, 0.6),
  'rail': ('#e0e0e0', 0.45, 1.0),
};

/// Borders, ferries: kept, lighter.
const _lines = <String, (String, double)>{
  'boundary_3': ('#e8dcf2', 0.6),
  'boundary_2_z0-4': ('#f0e8f8', 0.75),
  'boundary_2_z5-': ('#f0e8f8', 0.75),
  'route_ferry': ('#b8d0ff', 0.8),
};

/// Each label color of the dark streets style and its satellite one: lighter still.
const labelPalette = <String, String>{
  '#a6aeff': '#c8d0ff', // water names
  '#68b9ff': '#a8d8ff', // transit and airports
  '#bcbcbc': '#f0f0f0', // POIs
  '#cab7a5': '#f6ebdf', // road names
  '#f9bab8': '#ffd6d4', // neighborhoods, states, continents
  '#d5d5d5': '#ffffff', // cities, towns, villages
  '#d1d2e7': '#eef0ff', // countries
};

/// The halo every label gets: near-black, heavy, so light text reads over snow and
/// surf as well as forest.
const _halo = {
  'text-halo-color': 'rgba(0,0,0,0.85)',
  'text-halo-width': 1.6,
  'text-halo-blur': 0.5,
};

/// Labels kept as they are but for color and halo.
const _labels = {
  'water_name_line',
  'water_name_lake_line',
  'water_name_point',
  'poi',
  'road_label',
  'place_other',
  'place_village',
  'place_town',
  'place_city',
  'state',
  'country_3',
  'country_2',
  'country_1',
  'continent',
};

/// Dropped: what the imagery shows already, or what would cover it.
bool _dropped(String id) =>
    id == 'terrain' ||
    id.startsWith('landcover') ||
    id.startsWith('landuse') ||
    id.startsWith('park') ||
    (id.startsWith('water') && !id.startsWith('water_name')) ||
    id.startsWith('aeroway') ||
    id.startsWith('tunnel_') ||
    id.endsWith('_casing') ||
    id.endsWith('_hatching') ||
    id.contains('roundabout') ||
    id.contains('one_way') ||
    const {
      'pier',
      'road_area_pattern',
      'road_sidewalk',
      'road_crosswalk',
      'building_3d',
    }.contains(id);

/// Makes [style], the dark streets style, the Satellite style.
void satellite(Map<String, Object?> style) {
  style['id'] = 'cardinal-satellite';
  style['name'] = 'Cardinal Satellite';
  final metadata = (style['metadata'] ??= <String, Object?>{}) as Map;
  metadata['cardinal:satellite'] = 'Derived from the dark streets style by tool/satellite_style.dart; edit that, not this.';
  final layers = <Map<String, Object?>>[];
  for (final layer in (style['layers'] as List).cast<Map<String, Object?>>()) {
    final id = layer['id'] as String;
    final paint = (layer['paint'] ??= <String, Object?>{}) as Map;
    if (id == 'background') {
      paint['background-color'] = _ground;
      layers
        ..add(layer)
        ..add({
          'id': satelliteSource,
          'type': 'raster',
          'source': satelliteSource,
        });
    } else if (_labels.contains(id)) {
      paint['text-color'] = _label(paint['text-color'], id);
      paint.addAll(_halo);
      layers.add(layer);
    } else if (id == 'road_shield') {
      // Its text is drawn on the shield sprites, which read on anything.
      layers.add(layer);
    } else if (_road(id) case final road?) {
      final (color, opacity, share) = road;
      paint['line-color'] = color;
      paint['line-opacity'] = opacity;
      paint['line-width'] = _scaled(paint['line-width'], share, id);
      layers.add(layer);
    } else if (_lines[id] case (final color, final opacity)) {
      paint['line-color'] = color;
      // The ferry fades in at its zoom; keep that, at this opacity.
      paint['line-opacity'] = _scaled(paint['line-opacity'] ?? 1, opacity, id);
      layers.add(layer);
    } else if (!_dropped(id)) {
      throw StateError('$id: neither kept nor dropped by satellite_style.dart');
    }
  }
  style['layers'] = layers;
  final sources = style['sources'] as Map<String, Object?>;
  final used = {for (final l in layers) l['source']};
  sources.removeWhere((id, _) => !used.contains(id));
  // The app gives its tiles from the provider's TileJSON, which also says their zoom
  // range and attribution, and may say their size. Stadia Maps' doesn't, and its tiles
  // are 512 pixels, so the style says so rather than leave it to the default (also 512,
  // in the style spec and in sparkle): taken as 256, every view would ask for four
  // times the tiles, a zoom deeper. A TileJSON that does say wins.
  sources[satelliteSource] = {'type': 'raster', 'tileSize': 512};
}

/// How a road layer is drawn, if it's one kept.
(String, double, double)? _road(String id) {
  for (final prefix in const ['road_', 'bridge_']) {
    if (id.startsWith(prefix)) return _roads[id.substring(prefix.length)];
  }
  return null;
}

Object? _label(Object? value, String where) => switch (value) {
  final String s when s.startsWith('#') =>
    labelPalette[s.toLowerCase()] ??
        (throw StateError('$where: $s has no satellite color')),
  final List<Object?> l => [for (final v in l) _label(v, where)],
  _ => value,
};

/// [value], a number or a `{stops}` function of numbers, times [share].
Object _scaled(Object? value, double share, String where) => switch (value) {
  final num n => _round(n * share),
  {'stops': final List<Object?> stops} => {
    ...(value as Map<String, Object?>),
    'stops': [
      for (final stop in stops.cast<List<Object?>>())
        [stop[0], _round((stop[1]! as num) * share)],
    ],
  },
  _ => throw StateError('$where: $value is not a number or {stops}'),
};

num _round(num n) => (n * 1000).round() / 1000;
