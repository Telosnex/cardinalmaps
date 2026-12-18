import 'dart:math' as math;

import 'cardinal_address.dart';

const _radians = math.pi / 180;
const _radius = 100 / 6371008.8; // 100 metres on the mean Earth sphere.

typedef AddressCandidate = ({
  String kind,
  double lon,
  double lat,
  PostalAddress address,
});

/// The text in a shared link is an untrusted search query. Only a nearby
/// result's own postal components may become a display label.
class AddressLookup {
  const AddressLookup(this.text, this.lat, this.lon);

  final String text;
  final double lat;
  final double lon;
  static const limit = 20;

  /// Airmail understands west > east across the antimeridian.
  List<double> get bbox {
    final dy = _radius / _radians;
    final south = math.max(-90.0, lat - dy);
    final north = math.min(90.0, lat + dy);
    if (south == -90 || north == 90) {
      return [-180, south, 180, north];
    }
    final dx =
        math.asin(math.sin(_radius) / math.cos(lat * _radians)) / _radians;
    return [
      lon - dx < -180 ? lon - dx + 360 : lon - dx,
      south,
      lon + dx > 180 ? lon + dx - 360 : lon + dx,
      north,
    ];
  }

  Map<String, String> get parameters => {
    'q': text,
    'bbox': bbox.join(','),
    'kind': 'address,poi',
    'prefix': 'false',
    'typos': 'false',
    'geometry': 'point',
    'limit': '$limit',
  };

  // bbox filters intersecting shapes. Check the representative point too,
  // including results in the corners of the box.
  bool _near(double x, double y) {
    if (!(x.abs() <= 180 && y.abs() <= 90)) return false;
    double hav(double angle) {
      final s = math.sin(angle / 2);
      return s * s;
    }

    return hav((y - lat) * _radians) +
            math.cos(lat * _radians) *
                math.cos(y * _radians) *
                hav((x - lon) * _radians) <=
        hav(_radius);
  }

  String? resolve(Iterable<AddressCandidate> results) {
    for (final result in results) {
      if (result.kind != 'address' && result.kind != 'poi') continue;
      if (!_near(result.lon, result.lat) || !result.address.hasStreet) continue;
      // Airmail can ignore extra words and units. Require the entire
      // rendered address, including the unit, even for a single hit.
      final label = result.address.lines(includeUnit: true).join(', ');
      if (label == text) return label;
    }
    return null;
  }
}
