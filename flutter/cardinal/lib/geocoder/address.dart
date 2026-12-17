import 'package:address_formatter/address_formatter.dart';

import '../place/kinds.dart';
import '../store/store.dart';

/// The OpenCage address component each Who's On First placetype fills.
const _components = {
  'neighbourhood': 'neighbourhood',
  'microhood': 'neighbourhood',
  'macrohood': 'suburb',
  'borough': 'city_district',
  'locality': 'city',
  'localadmin': 'municipality',
  'county': 'county',
  'macrocounty': 'state_district',
  'region': 'state',
  'country': 'country',
};

/// [place]'s address formatted by its country's conventions (OpenCage's templates),
/// one line per element, without the country. Empty if it has no street address.
List<String> addressLines(Place place) {
  final address = place.address;
  if (address == null ||
      (address.street == null && address.housenumber == null)) {
    return const [];
  }
  final formatted = formatAddress(
    {
      ..._adminComponents(place),
      'house_number': address.housenumber,
      'road': address.street,
      'postcode': address.postcode,
    },
    fallbackCountryCode: place.countryCode,
    appendCountry: false,
  );
  final lines = formatted.split('\n').where((l) => l.isNotEmpty).toList();
  // Make the unit visible before someone shares this address.
  final unit = address.unit?.trim();
  if (place.kind == 'address' &&
      lines.isNotEmpty &&
      unit != null &&
      unit.isNotEmpty) {
    lines.first = '${lines.first}, Unit $unit';
  }
  return lines;
}

/// The first line of a place's search result or card: its name; for a POI without
/// one, its kind ("Public toilets", see `kindTitle`), or else its street address, or
/// else "Unnamed place"; for an address, its street address.
String placeTitle(Place place) {
  if (place.isDroppedPin) return 'Dropped pin';
  final name = place.name;
  if (name != null && name.isNotEmpty) return name;
  if (_kindTitle(place) case final kind?) return kind;
  final lines = addressLines(place);
  if (lines.isNotEmpty) return lines.first;
  // A POI of no kind the app knows, unnamed and with no address: never its ID.
  return place.kind == 'poi' ? 'Unnamed place' : place.id;
}

/// The kind an unnamed POI is titled by, or null if it has a name or no kind, or isn't
/// a POI: an address searched for keeps its street address as its title, and a street
/// isn't a kind of place.
String? _kindTitle(Place place) =>
    place.kind == 'poi' && !(place.name?.isNotEmpty ?? false)
    ? kindTitle(place.tags)
    : null;

/// The second line: where the place is.
///
/// Its street address by its country's conventions (the rest of it, for an address
/// titled by its first line); else for an administrative area the areas containing
/// it, and for anything else its city and region, also by its country's conventions.
String? placeSubtitle(Place place) {
  if (place.isDroppedPin || place.isSharedAddress) {
    final point = place.center;
    final coordinates =
        '${point.lat.toStringAsFixed(6)}, ${point.lon.toStringAsFixed(6)}';
    return place.isDroppedPin ? coordinates : 'Shared address · $coordinates';
  }
  final lines = addressLines(place);
  // Titled by its name or kind, all its address goes here.
  final named =
      (place.name != null && place.name!.isNotEmpty) ||
      _kindTitle(place) != null;
  if (lines.isNotEmpty) {
    final rest = named ? lines : lines.skip(1);
    return rest.isEmpty ? null : rest.join(', ');
  }
  final admins = place.admins ?? const [];
  if (admins.isEmpty) return null;
  if (place.kind == 'admin') {
    return admins.map((a) => a.name).join(', ');
  }
  final formatted = formatAddressSingleLine(
    _adminComponents(place),
    fallbackCountryCode: place.countryCode,
    appendCountry: false,
  );
  return formatted.isEmpty ? null : formatted;
}

Map<String, String> _adminComponents(Place place) => {
  'country_code': ?place.countryCode,
  for (final admin in (place.admins ?? const <AdminRef>[]).reversed)
    ?_components[admin.placetype]: admin.name,
};
