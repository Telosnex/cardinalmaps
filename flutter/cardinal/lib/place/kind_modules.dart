/// What a few kinds of place have that others don't, read from their tags for the
/// place sheet's kind modules: a charging station's sockets, a gas station's fuels, a
/// viewpoint's direction. Data only.
library;

import 'package:flutter/foundation.dart';

import 'kinds.dart';

/// One kind of socket at a charging station: "NACS", 16 of them, at 250 kW.
@immutable
class ChargingSocket {
  const ChargingSocket({
    required this.type,
    required this.label,
    this.count,
    this.outputKw,
  });

  /// The `socket:<type>` it comes from, such as `type1_combo`.
  final String type;

  /// Its name: "CCS1", "J1772", "NACS".
  final String label;

  /// How many there are; null if tagged as just being there (`yes`).
  final int? count;

  /// The most each delivers, in kilowatts, from `socket:<type>:output`; null if
  /// untagged or in other units.
  final double? outputKw;

  @override
  bool operator ==(Object other) =>
      other is ChargingSocket &&
      other.type == type &&
      other.label == label &&
      other.count == count &&
      other.outputKw == outputKw;

  @override
  int get hashCode => Object.hash(type, label, count, outputKw);

  @override
  String toString() => 'ChargingSocket($label × $count, $outputKw kW)';
}

const _sockets = {
  'type1_combo': 'CCS1',
  'type2_combo': 'CCS2',
  'chademo': 'CHAdeMO',
  'type1': 'J1772',
  'type2': 'Type 2',
  'type2_cable': 'Type 2 (cable)',
  'nacs': 'NACS',
  'tesla_supercharger': 'Tesla Supercharger',
  'tesla_destination': 'Tesla Destination',
  'tesla_standard': 'Tesla',
  'gb_dc': 'GB/T DC',
  'gb_ac': 'GB/T AC',
  'schuko': 'Schuko',
  'nema_5_15': 'NEMA 5-15',
  'nema_5_20': 'NEMA 5-20',
  'nema_14_50': 'NEMA 14-50',
  'cee_blue': 'CEE blue',
  'cee_red_16a': 'CEE red 16 A',
  'cee_red_32a': 'CEE red 32 A',
};

/// The sockets [tags] list (`socket:<type>`, with `:output`), by type. A count of `0`
/// or `no` is left out; one that's neither a number nor `yes` is too.
List<ChargingSocket> chargingSockets(Map<String, String> tags) {
  final types =
      tags.keys
          .where((k) => k.startsWith('socket:') && k.split(':').length == 2)
          .map((k) => k.substring('socket:'.length))
          .toList()
        ..sort();
  return [
    for (final type in types)
      if (_socketCount(tags['socket:$type']!) case (final count,))
        ChargingSocket(
          type: type,
          label: _sockets[type] ?? humanizeTagValue(type),
          count: count,
          outputKw: kilowatts(tags['socket:$type:output']),
        ),
  ];
}

/// A socket count: `(n,)` for a number above 0, `(null,)` for `yes`, and null to leave
/// it out.
(int?,)? _socketCount(String value) {
  final text = value.trim();
  if (text == 'yes') return (null,);
  final n = int.tryParse(text);
  return n == null || n <= 0 ? null : (n,);
}

/// A power output in kilowatts: `250`, `250 kW`, `7.2kW` or `11000 W`; a bare number
/// is kilowatts, as chargers are commonly tagged. Null for anything else (`kVA`,
/// several values).
double? kilowatts(String? value) {
  final match = RegExp(
    r'^(\d+(?:\.\d+)?)\s*(kW|W)?$',
    caseSensitive: false,
  ).firstMatch(value?.trim() ?? '');
  if (match == null) return null;
  final n = double.parse(match[1]!);
  return match[2]?.toLowerCase() == 'w' ? n / 1000 : n;
}

const _fuels = {
  'diesel': 'Diesel',
  'octane_87': 'Regular 87',
  'octane_89': 'Midgrade 89',
  'octane_91': 'Premium 91',
  'octane_92': 'Premium 92',
  'octane_93': 'Premium 93',
  'octane_95': '95',
  'octane_98': '98',
  'octane_100': '100',
  'e85': 'E85',
  'e10': 'E10',
  'e15': 'E15',
  'lpg': 'Propane (LPG)',
  'cng': 'CNG',
  'lng': 'LNG',
  'biodiesel': 'Biodiesel',
  'hgv_diesel': 'Truck diesel',
  'adblue': 'DEF (AdBlue)',
  'h70': 'Hydrogen',
  'electricity': 'EV charging',
};

/// The fuels [tags] say a station sells (`fuel:*=yes`): octanes in order, then the
/// rest by name.
List<String> fuels(Map<String, String> tags) {
  final keys =
      tags.keys
          .where((k) => k.startsWith('fuel:') && tags[k] == 'yes')
          .map((k) => k.substring('fuel:'.length))
          .where((k) => !k.contains(':'))
          .toList()
        ..sort((a, b) {
          final octaneA = _octane(a), octaneB = _octane(b);
          if (octaneA != null && octaneB != null) return octaneA - octaneB;
          if (octaneA != null) return -1;
          if (octaneB != null) return 1;
          return a.compareTo(b);
        });
  return [for (final k in keys) _fuels[k] ?? humanizeTagValue(k)];
}

int? _octane(String fuel) => fuel.startsWith('octane_')
    ? int.tryParse(fuel.substring('octane_'.length))
    : null;

/// Which way a viewpoint looks, from its `direction`: degrees clockwise from north and
/// the nearest compass point, or null if it isn't one direction (see [compassPoint]).
CompassPoint? viewDirection(Map<String, String> tags) =>
    compassPoint(tags['direction']);
