import 'package:address_formatter/address_formatter.dart';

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

/// Airmail's structured address and containing areas, most specific first.
class PostalAddress {
  const PostalAddress({
    required this.countryCode,
    required this.admins,
    this.housenumber,
    this.street,
    this.postcode,
    this.unit,
  });
  final String? countryCode;
  final Iterable<(String, String)> admins;
  final String? housenumber;
  final String? street;
  final String? postcode;
  final String? unit;

  bool get hasStreet =>
      (street?.trim().isNotEmpty ?? false) ||
      (housenumber?.trim().isNotEmpty ?? false);

  List<String> lines({bool includeUnit = false}) {
    final components = <String, String>{
      'country_code': ?countryCode,
      'house_number': ?housenumber,
      'road': ?street,
      if (hasStreet) 'postcode': ?postcode,
    };
    for (final (placetype, name) in admins) {
      final key = _components[placetype];
      if (key != null) components[key] ??= name;
    }
    final formatted = formatAddress(
      components,
      fallbackCountryCode: countryCode,
      appendCountry: false,
    );
    final lines = formatted.split('\n').where((l) => l.isNotEmpty).toList();
    final trimmed = unit?.trim();
    if (includeUnit &&
        hasStreet &&
        lines.isNotEmpty &&
        trimmed != null &&
        trimmed.isNotEmpty) {
      lines.first = '${lines.first}, Unit $trimmed';
    }
    return lines;
  }
}
