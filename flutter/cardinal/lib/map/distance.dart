import 'dart:math' as math;

import '../store/store.dart';

/// Haversine distance between [a] and [b] in meters.
double metersBetween(LngLat a, LngLat b) {
  const r = 6371008.8;
  double rad(double deg) => deg * math.pi / 180;
  final dLat = rad(b.lat - a.lat), dLon = rad(b.lon - a.lon);
  final h =
      math.pow(math.sin(dLat / 2), 2) +
      math.cos(rad(a.lat)) *
          math.cos(rad(b.lat)) *
          math.pow(math.sin(dLon / 2), 2);
  return 2 * r * math.asin(math.sqrt(h.clamp(0, 1)));
}
