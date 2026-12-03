/// "Facts about this place": what a place's Wikidata entity says of it, from a curated
/// set of properties that make sense for a place, read from its `claims` and said as
/// the card says things.
///
/// The properties, in the order the facts page lists them ([WikiProperty]):
///
/// | Property | Label               | Kind   | Values               |
/// |----------|---------------------|--------|----------------------|
/// | P571     | Established         | time   | one                  |
/// | P1619    | Opened              | time   | one                  |
/// | P112     | Founded by          | item   | all                  |
/// | P88      | Commissioned by     | item   | all                  |
/// | P84      | Architect           | item   | all                  |
/// | P631     | Structural engineer | item   | all                  |
/// | P193     | Builder             | item   | all                  |
/// | P170     | Created by          | item   | all                  |
/// | P149     | Style               | item   | all                  |
/// | P186     | Made of             | item   | all                  |
/// | P2048    | Height              | length | one                  |
/// | P1101    | Floors              | count  | one                  |
/// | P2043    | Length              | length | one                  |
/// | P2044    | Elevation           | length | one                  |
/// | P2046    | Area                | area   | one                  |
/// | P1083    | Capacity            | count  | one                  |
/// | P1174    | Visitors a year     | count  | one (the latest)     |
/// | P127     | Owner               | item   | all                  |
/// | P137     | Operator            | item   | all                  |
/// | P466     | Home of             | item   | all                  |
/// | P138     | Named after         | item   | all                  |
/// | P547     | Commemorates        | item   | all                  |
/// | P361     | Part of             | item   | all                  |
/// | P1435    | Heritage status     | item   | all                  |
/// | P793     | Significant events  | item   | all                  |
/// | P856     | Website             | url    | one; not counted     |
///
/// Left out on purpose: images and other Commons media (the app shows no unrestricted
/// external content), what the card already says from OpenStreetMap (what it is, its
/// address, phone, hours), and identifiers and catalog codes, which mean nothing to a
/// reader.
///
/// A statement is read if its rank isn't deprecated and it has a value; a property
/// with preferred statements reads only those. A value is displayable if it's of its
/// property's kind: an item (its label is fetched when the facts page opens), a date
/// to the century or finer, a length or an area in a unit known here ([WikiUnit]), a
/// count with no unit, or a web address. "One" properties show the statement with the
/// latest point in time (P585), as visitor counts come one a year.
///
/// The entity is [WikiFacts.populated] when at least [WikiFacts.enough] of the
/// properties have a displayable value, not counting the website, which the card
/// already shows from OpenStreetMap.
library;

import 'package:intl/intl.dart' show NumberFormat;

import '../units.dart';

/// What a property's values are.
enum WikiKind { item, time, length, area, count, url }

/// A property the facts page shows, with its [label] there.
enum WikiProperty {
  established('P571', 'Established', WikiKind.time),
  opened('P1619', 'Opened', WikiKind.time),
  foundedBy('P112', 'Founded by', WikiKind.item),
  commissionedBy('P88', 'Commissioned by', WikiKind.item),
  architect('P84', 'Architect', WikiKind.item),
  structuralEngineer('P631', 'Structural engineer', WikiKind.item),
  builder('P193', 'Builder', WikiKind.item),
  createdBy('P170', 'Created by', WikiKind.item),
  style('P149', 'Style', WikiKind.item),
  madeOf('P186', 'Made of', WikiKind.item),
  height('P2048', 'Height', WikiKind.length),
  floors('P1101', 'Floors', WikiKind.count),
  length('P2043', 'Length', WikiKind.length),
  elevation('P2044', 'Elevation', WikiKind.length),
  area('P2046', 'Area', WikiKind.area),
  capacity('P1083', 'Capacity', WikiKind.count),
  visitors('P1174', 'Visitors a year', WikiKind.count),
  owner('P127', 'Owner', WikiKind.item),
  operator('P137', 'Operator', WikiKind.item),
  homeOf('P466', 'Home of', WikiKind.item),
  namedAfter('P138', 'Named after', WikiKind.item),
  commemorates('P547', 'Commemorates', WikiKind.item),
  partOf('P361', 'Part of', WikiKind.item),
  heritage('P1435', 'Heritage status', WikiKind.item),
  events('P793', 'Significant events', WikiKind.item),
  website('P856', 'Website', WikiKind.url, counts: false);

  const WikiProperty(this.id, this.label, this.kind, {this.counts = true});

  /// Its Wikidata ID, `P571`.
  final String id;

  /// What the facts page calls it.
  final String label;

  final WikiKind kind;

  /// Whether it counts toward [WikiFacts.populated].
  final bool counts;

  /// Whether it shows one value, the latest, rather than all of them.
  bool get single => kind != WikiKind.item;
}

/// A unit a length or an area is given in, with how many meters (or square meters)
/// one is.
enum WikiUnit {
  metre('Q11573', 1, area: false),
  centimetre('Q174728', 0.01, area: false),
  kilometre('Q828224', 1000, area: false),
  foot('Q3710', 0.3048, area: false),
  mile('Q253276', 1609.344, area: false),
  squareMetre('Q25343', 1, area: true),
  hectare('Q35852', 10000, area: true),
  squareKilometre('Q712226', 1e6, area: true),
  squareFoot('Q857027', 0.09290304, area: true),
  acre('Q81292', 4046.8564224, area: true),
  squareMile('Q232291', 2589988.110336, area: true);

  const WikiUnit(this.id, this.si, {required this.area});

  final String id;
  final double si;
  final bool area;

  /// The unit a quantity's `unit` (`http://www.wikidata.org/entity/Q11573`) names, or
  /// null if it's not one of these.
  static WikiUnit? named(String unit) {
    final id = unit.split('/').last;
    for (final u in values) {
      if (u.id == id) return u;
    }
    return null;
  }
}

/// A statement's value.
sealed class WikiValue {
  const WikiValue();
}

/// Another entity, said by its label.
final class WikiItem extends WikiValue {
  const WikiItem(this.id);
  final String id;

  @override
  bool operator ==(Object other) => other is WikiItem && other.id == id;
  @override
  int get hashCode => id.hashCode;
}

/// A date, to [precision] as Wikidata gives it: 11 a day, 10 a month, 9 a year, 8 a
/// decade, 7 a century. Years before the common era are negative.
final class WikiTime extends WikiValue {
  const WikiTime(this.year, {this.month, this.day, required this.precision});
  final int year;
  final int? month;
  final int? day;
  final int precision;

  @override
  bool operator ==(Object other) =>
      other is WikiTime &&
      other.year == year &&
      other.month == month &&
      other.day == day &&
      other.precision == precision;
  @override
  int get hashCode => Object.hash(year, month, day, precision);
}

/// An amount, in [unit], or a count if [unit] is null.
final class WikiQuantity extends WikiValue {
  const WikiQuantity(this.amount, [this.unit]);
  final double amount;
  final WikiUnit? unit;

  @override
  bool operator ==(Object other) =>
      other is WikiQuantity && other.amount == amount && other.unit == unit;
  @override
  int get hashCode => Object.hash(amount, unit);
}

/// A web address.
final class WikiUrl extends WikiValue {
  const WikiUrl(this.uri);
  final Uri uri;

  @override
  bool operator ==(Object other) => other is WikiUrl && other.uri == uri;
  @override
  int get hashCode => uri.hashCode;
}

/// A property and its displayable values, most important first.
class WikiFact {
  const WikiFact(this.property, this.values);
  final WikiProperty property;
  final List<WikiValue> values;
}

/// The curated facts of the Wikidata entity [id], in [WikiProperty]'s order.
class WikiFacts {
  const WikiFacts(this.id, this.facts);

  /// How many counted properties make an entity worth a page.
  static const enough = 3;

  /// The entity's ID, `Q1816301`.
  final String id;

  /// Each property with at least one displayable value.
  final List<WikiFact> facts;

  /// The facts read from an entity's `claims` as `wbgetentities` gives them.
  factory WikiFacts.fromEntity(String id, Map<String, Object?> entity) {
    final claims = entity['claims'];
    final facts = <WikiFact>[];
    if (claims is Map) {
      for (final property in WikiProperty.values) {
        final statements = claims[property.id];
        if (statements is! List) continue;
        final values = _values(property, statements);
        if (values.isNotEmpty) facts.add(WikiFact(property, values));
      }
    }
    return WikiFacts(id, facts);
  }

  /// Whether there's enough to be worth opening (see the library's documentation).
  bool get populated => facts.where((f) => f.property.counts).length >= enough;

  /// The items the facts name, whose labels the page needs.
  Set<String> get items => {
    for (final fact in facts)
      for (final value in fact.values)
        if (value is WikiItem) value.id,
  };

  /// The entity's page on wikidata.org.
  Uri get uri => Uri.https('www.wikidata.org', '/wiki/$id');
}

/// [property]'s displayable values among [statements].
List<WikiValue> _values(WikiProperty property, List<Object?> statements) {
  final live = [
    for (final s in statements)
      if (s is Map && s['rank'] != 'deprecated')
        if (_value(property, s['mainsnak']) case final value?) (s, value),
  ];
  final preferred = [
    for (final pair in live)
      if (pair.$1['rank'] == 'preferred') pair,
  ];
  final pool = preferred.isEmpty ? live : preferred;
  if (pool.isEmpty) return const [];
  if (!property.single) return [for (final (_, v) in pool) v];
  // The latest, by when it held; those that don't say come last, in their order.
  var best = pool.first;
  var bestWhen = _pointInTime(best.$1);
  for (final pair in pool.skip(1)) {
    final when = _pointInTime(pair.$1);
    if (when != null && (bestWhen == null || when > bestWhen)) {
      best = pair;
      bestWhen = when;
    }
  }
  return [best.$2];
}

/// A statement's point in time (P585) as a sortable number, or null.
int? _pointInTime(Map<Object?, Object?> statement) {
  final qualifiers = statement['qualifiers'];
  if (qualifiers is! Map) return null;
  final snaks = qualifiers['P585'];
  if (snaks is! List || snaks.isEmpty) return null;
  final time = _time(snaks.first);
  if (time == null) return null;
  return time.year * 10000 + (time.month ?? 0) * 100 + (time.day ?? 0);
}

/// [snak]'s value, if it has one of [property]'s kind.
WikiValue? _value(WikiProperty property, Object? snak) {
  if (snak is! Map || snak['snaktype'] != 'value') return null;
  final data = snak['datavalue'];
  if (data is! Map) return null;
  final value = data['value'];
  switch (property.kind) {
    case WikiKind.item:
      if (data['type'] != 'wikibase-entityid' || value is! Map) return null;
      final id = value['id'];
      return id is String && RegExp(r'^Q\d+$').hasMatch(id)
          ? WikiItem(id)
          : null;
    case WikiKind.time:
      return _time(snak);
    case WikiKind.length || WikiKind.area || WikiKind.count:
      if (data['type'] != 'quantity' || value is! Map) return null;
      final amount = double.tryParse('${value['amount']}');
      final unit = value['unit'];
      if (amount == null || amount <= 0 || unit is! String) return null;
      if (property.kind == WikiKind.count) {
        return unit == '1' ? WikiQuantity(amount) : null;
      }
      final known = WikiUnit.named(unit);
      if (known == null || known.area != (property.kind == WikiKind.area)) {
        return null;
      }
      return WikiQuantity(amount, known);
    case WikiKind.url:
      if (data['type'] != 'string' || value is! String) return null;
      final uri = Uri.tryParse(value.trim());
      return uri != null &&
              (uri.scheme == 'https' || uri.scheme == 'http') &&
              uri.host.isNotEmpty
          ? WikiUrl(uri)
          : null;
  }
}

/// A time snak's value, to a century or finer, or null.
WikiTime? _time(Object? snak) {
  if (snak is! Map || snak['snaktype'] != 'value') return null;
  final data = snak['datavalue'];
  if (data is! Map || data['type'] != 'time') return null;
  final value = data['value'];
  if (value is! Map) return null;
  final precision = value['precision'];
  final match = RegExp(r'^([+-])(\d+)-(\d\d)-(\d\d)T')
      .firstMatch('${value['time']}');
  if (match == null || precision is! int || precision < 7) return null;
  final year = int.parse(match[2]!) * (match[1] == '-' ? -1 : 1);
  if (year == 0) return null;
  final month = int.parse(match[3]!);
  final day = int.parse(match[4]!);
  return WikiTime(
    year,
    month: precision >= 10 && month > 0 ? month : null,
    day: precision >= 11 && month > 0 && day > 0 ? day : null,
    precision: precision.clamp(7, 11),
  );
}

/// At most this many values of a property are listed; the rest are counted.
const _listed = 5;

/// [fact] as its row on the facts page says it, or null if nothing of it can be: its
/// items by their [labels] (those without one left out), its lengths and areas in
/// [units] (resolved already).
String? factText(
  WikiFact fact, {
  required UnitSystem units,
  Map<String, String> labels = const {},
}) {
  final said = [
    for (final value in fact.values)
      ?switch (value) {
        WikiItem(:final id) => labels[id],
        WikiTime() => formatWikiTime(value),
        WikiQuantity(:final amount, :final unit) => switch (fact
            .property
            .kind) {
          WikiKind.length => formatWikiLength(amount * unit!.si, units: units),
          WikiKind.area => formatWikiArea(amount * unit!.si, units: units),
          _ => _count(amount),
        },
        WikiUrl(:final uri) => uri.host.replaceFirst(RegExp(r'^www\.'), ''),
      },
  ];
  if (said.isEmpty) return null;
  if (said.length <= _listed) return said.join(', ');
  return '${said.take(_listed).join(', ')} and ${said.length - _listed} more';
}

const _months = [
  'January',
  'February',
  'March',
  'April',
  'May',
  'June',
  'July',
  'August',
  'September',
  'October',
  'November',
  'December',
];

/// A date to its precision, in words: "June 23, 1933", "June 1933", "1933", "the
/// 1930s", "the 19th century"; "500 BC".
String formatWikiTime(WikiTime time) {
  final bc = time.year < 0;
  final year = time.year.abs();
  String era(String s) => bc ? '$s BC' : s;
  return switch (time.precision) {
    >= 11 when time.day != null => era(
      '${_months[time.month! - 1]} ${time.day}, $year',
    ),
    >= 10 when time.month != null => era('${_months[time.month! - 1]} $year'),
    >= 9 => era('$year'),
    8 => era('the ${year ~/ 10 * 10}s'),
    _ => era('the ${_ordinal((year - 1) ~/ 100 + 1)} century'),
  };
}

String _ordinal(int n) {
  final teen = n % 100 >= 11 && n % 100 <= 13;
  final suffix = teen
      ? 'th'
      : switch (n % 10) {
          1 => 'st',
          2 => 'nd',
          3 => 'rd',
          _ => 'th',
        };
  return '$n$suffix';
}

/// A length of [meters] in [units]: whole feet or meters ("604 ft", "184 m"), or past
/// a mile (or 10 km), miles or kilometers to a tenth.
String formatWikiLength(double meters, {required UnitSystem units}) {
  assert(units != UnitSystem.locale, 'resolve the units for a locale first');
  if (units == UnitSystem.imperial) {
    final miles = meters / 1609.344;
    return miles >= 1
        ? '${_number(miles, 1)} mi'
        : '${_number(meters * 3.28084, 0)} ft';
  }
  return meters >= 10000
      ? '${_number(meters / 1000, 1)} km'
      : '${_number(meters, 0)} m';
}

/// An area of [squareMeters] in [units]: square feet, acres or square miles; or square
/// meters, hectares or square kilometers.
String formatWikiArea(double squareMeters, {required UnitSystem units}) {
  assert(units != UnitSystem.locale, 'resolve the units for a locale first');
  if (units == UnitSystem.imperial) {
    final acres = squareMeters / 4046.8564224;
    if (acres < 1) return '${_number(squareMeters / 0.09290304, 0)} sq ft';
    if (acres < 640) return '${_number(acres, acres < 10 ? 1 : 0)} acres';
    return '${_number(squareMeters / 2589988.110336, 1)} sq mi';
  }
  if (squareMeters < 10000) return '${_number(squareMeters, 0)} m²';
  final hectares = squareMeters / 10000;
  if (hectares < 100) return '${_number(hectares, hectares < 10 ? 1 : 0)} ha';
  return '${_number(squareMeters / 1e6, 1)} km²';
}

String _count(double amount) => _number(amount, 0);

/// [value] with grouping, to [digits] places at most.
String _number(double value, int digits) => (NumberFormat.decimalPattern(
  'en_US',
)..maximumFractionDigits = digits).format(value);
