/// A place's OSM tags read into what the place sheet says about it: heads-up notes,
/// its menu, good-to-know facts, how to pay, and details. Data only; how each looks is
/// the sheet's.
///
/// Every reader follows the same honesty rule: an unknown is absent, never a guess, and
/// a "no" is said only where it changes a decision. Those are:
///
/// | Tag                         | Said as                                        |
/// |-----------------------------|------------------------------------------------|
/// | `wheelchair=no`             | Not wheelchair accessible (or a steps note)    |
/// | `payment:cash=no`           | Heads-up: Cards only, or No cash               |
/// | `highchair=no`              | No high chairs                                 |
/// | `dog=no`                    | No dogs                                        |
/// | `reservation=no`            | No reservations                                |
/// | `diet:*=no`                 | The menu's diet marked as not catered for      |
/// | `tactile_paving=no`         | No tactile paving                              |
/// | `covered=no`, `shelter=no`  | Not covered, No shelter                        |
/// | `changing_table=no`         | No changing table, on toilets only             |
///
/// Any other `no` (`outdoor_seating=no`, `toilets=no`) is left out, as if untagged.
library;

import 'package:material_ui/material_ui.dart';

import 'kinds.dart';
import 'opening_hours.dart';
import 'place_links.dart';

/// How a heads-up note reads: [warn] can stop a visit (reservation required, cards
/// only), [info] changes how it goes (QR menu, no tipping).
enum NoteLevel { warn, info }

/// Something about a place that would catch a visitor out: shown before the rest.
@immutable
class HeadsUp {
  const HeadsUp(this.level, this.icon, this.title, [this.detail]);

  final NoteLevel level;
  final IconData icon;
  final String title;
  final String? detail;

  @override
  bool operator ==(Object other) =>
      other is HeadsUp &&
      other.level == level &&
      other.icon == icon &&
      other.title == title &&
      other.detail == detail;

  @override
  int get hashCode => Object.hash(level, icon, title, detail);

  @override
  String toString() => 'HeadsUp($level, $title, $detail)';
}

/// The heads-up notes for [tags], most pressing first.
///
/// | Tags                                     | Note                                     |
/// |------------------------------------------|------------------------------------------|
/// | `reservation=required`                   | warn: Reservation required               |
/// | `payment:cash=no`, a card method `yes`   | warn: Cards only · Cash isn't accepted   |
/// | `payment:cash=no` alone                  | warn: No cash                            |
/// | `access=private`                         | warn: Private · Not open to the public   |
/// | `access=customers`                       | warn: Customers only                     |
/// | `step_count=n`, `wheelchair=no`          | warn: n steps · No step-free access      |
/// | `menu:qr=only`                           | info: Menu by QR code · No printed menu  |
/// | `tipping=no` (`service_charge=no`)       | info: No tipping (· No service charge)   |
/// | `fee=yes` (`charge=…`)                   | info: Admission fee, or Fee (· the charge) |
List<HeadsUp> headsUpNotes(Map<String, String> tags) {
  final notes = <HeadsUp>[];
  if (tags['reservation'] == 'required') {
    notes.add(
      const HeadsUp(
        NoteLevel.warn,
        Icons.event_available,
        'Reservation required',
      ),
    );
  }
  if (tags['payment:cash'] == 'no') {
    final cards = _cardMethods.any((m) => tags['payment:$m'] == 'yes');
    notes.add(
      cards
          ? const HeadsUp(
              NoteLevel.warn,
              Icons.credit_card,
              'Cards only',
              'Cash isn’t accepted',
            )
          : const HeadsUp(NoteLevel.warn, Icons.money_off, 'No cash'),
    );
  }
  switch (tags['access']) {
    case 'private':
      notes.add(
        const HeadsUp(
          NoteLevel.warn,
          Icons.lock,
          'Private',
          'Not open to the public',
        ),
      );
    case 'customers':
      notes.add(const HeadsUp(NoteLevel.warn, Icons.lock, 'Customers only'));
  }
  if (_count(tags['step_count']) case final steps?
      when tags['wheelchair'] == 'no') {
    notes.add(
      HeadsUp(
        NoteLevel.warn,
        Icons.stairs,
        steps == 1 ? '1 step' : '$steps steps',
        'No step-free access',
      ),
    );
  }
  if (tags['menu:qr'] == 'only') {
    notes.add(
      const HeadsUp(
        NoteLevel.info,
        Icons.qr_code_2,
        'Menu by QR code',
        'No printed menu',
      ),
    );
  }
  if (tags['tipping'] == 'no') {
    notes.add(
      HeadsUp(
        NoteLevel.info,
        Icons.payments,
        'No tipping',
        tags['service_charge'] == 'no' ? 'No service charge' : null,
      ),
    );
  }
  if (tags['fee'] == 'yes') {
    final group = kindGroup(tags);
    final admission = const {
      KindGroup.tourism,
      KindGroup.nature,
      KindGroup.historic,
    }.contains(group);
    final charge = tags['charge']?.trim();
    notes.add(
      HeadsUp(
        NoteLevel.info,
        Icons.confirmation_number,
        admission ? 'Admission fee' : 'Fee',
        charge == null || charge.isEmpty ? null : charge,
      ),
    );
  }
  return notes;
}

const _cardMethods = [
  'cards',
  'credit_cards',
  'debit_cards',
  'contactless',
  'visa',
  'mastercard',
  'american_express',
  'apple_pay',
  'google_pay',
  'android_pay',
];

/// How far a place caters for a diet, from `diet:*`.
enum DietAvailability {
  /// `only`: everything on the menu is.
  only,

  /// `yes`: there are options.
  yes,

  /// `limited`: there are a few options.
  limited,

  /// `no`: there are none.
  no,
}

/// A diet and how far a place caters for it.
typedef DietOption = ({String label, DietAvailability availability});

/// What a place serves: its diets, cuisines and drinks.
@immutable
class Menu {
  const Menu({
    this.diets = const [],
    this.cuisines = const [],
    this.drinks = const [],
  });

  /// The diets tagged, in a fixed order: vegan, vegetarian, gluten-free, ….
  final List<DietOption> diets;

  /// Its cuisines, each capitalized: "American", "Burgers".
  final List<String> cuisines;

  /// The drinks it serves: "Beer", "Cocktails", "Malört".
  final List<String> drinks;

  bool get isEmpty => diets.isEmpty && cuisines.isEmpty && drinks.isEmpty;

  @override
  bool operator ==(Object other) =>
      other is Menu &&
      _listEquals(other.diets, diets) &&
      _listEquals(other.cuisines, cuisines) &&
      _listEquals(other.drinks, drinks);

  @override
  int get hashCode =>
      Object.hash(Object.hashAll(diets), Object.hashAll(cuisines), drinks);

  @override
  String toString() => 'Menu($diets, $cuisines, $drinks)';
}

const _diets = [
  ('vegan', 'Vegan'),
  ('vegetarian', 'Vegetarian'),
  ('gluten_free', 'Gluten-free'),
  ('halal', 'Halal'),
  ('kosher', 'Kosher'),
  ('lactose_free', 'Lactose-free'),
  ('pescetarian', 'Pescatarian'),
];

/// Drinks that read differently from their values.
const _drinks = {
  'cocktail': 'Cocktails',
  'mocktail': 'Mocktails',
  'malort': 'Malört',
  'soft_drink': 'Soft drinks',
  'bubble_tea': 'Bubble tea',
};

/// What [tags] say a place serves: `diet:*` (`only`, `yes`, `limited`, `no`),
/// `cuisine` (with `pizza:style`), and `drink:*` and `cocktails` (`yes` or `served`).
/// Empty ([Menu.isEmpty]) if none are tagged.
Menu menuOf(Map<String, String> tags) {
  final diets = <DietOption>[
    for (final (key, label) in _diets)
      if (_dietAvailability(tags['diet:$key']) case final availability?)
        (label: label, availability: availability),
  ];
  final drinks = <String>[];
  if (const {'yes', 'served'}.contains(tags['cocktails'])) {
    drinks.add('Cocktails');
  }
  final drinkKeys = tags.keys.where((k) => k.startsWith('drink:')).toList()
    ..sort();
  for (final key in drinkKeys) {
    if (!const {'yes', 'served'}.contains(tags[key])) continue;
    final drink = key.substring('drink:'.length);
    final label = _drinks[drink] ?? humanizeTagValue(drink);
    if (!drinks.contains(label)) drinks.add(label);
  }
  return Menu(
    diets: diets,
    cuisines: [
      for (final c in cuisineLabels(tags)) c[0].toUpperCase() + c.substring(1),
    ],
    drinks: drinks,
  );
}

DietAvailability? _dietAvailability(String? value) => switch (value) {
  'only' => DietAvailability.only,
  'yes' => DietAvailability.yes,
  'limited' => DietAvailability.limited,
  'no' => DietAvailability.no,
  _ => null,
};

/// Whether a place has what a fact says: [yes], [partly] (wheelchair `limited`), or
/// [no] (only for the decisions in the library's table).
enum FactState { yes, partly, no }

/// A good-to-know fact: "Wheelchair accessible", "Free Wi‑Fi · kcls.org Wireless".
@immutable
class Fact {
  const Fact(this.icon, this.label, this.state, [this.detail]);

  final IconData icon;
  final String label;
  final FactState state;
  final String? detail;

  @override
  bool operator ==(Object other) =>
      other is Fact &&
      other.icon == icon &&
      other.label == label &&
      other.state == state &&
      other.detail == detail;

  @override
  int get hashCode => Object.hash(icon, label, state, detail);

  @override
  String toString() => 'Fact($label, $state, $detail)';
}

/// Tag, value, icon, label and state of the accessibility facts, which come first.
const _accessFacts = <(String, String, IconData, String, FactState)>[
  (
    'wheelchair',
    'yes',
    Icons.accessible,
    'Wheelchair accessible',
    FactState.yes,
  ),
  (
    'wheelchair',
    'designated',
    Icons.accessible,
    'Wheelchair accessible',
    FactState.yes,
  ),
  (
    'wheelchair',
    'limited',
    Icons.accessible,
    'Partly wheelchair accessible',
    FactState.partly,
  ),
  (
    'wheelchair',
    'no',
    Icons.not_accessible,
    'Not wheelchair accessible',
    FactState.no,
  ),
  ('toilets:wheelchair', 'yes', Icons.wc, 'Accessible toilet', FactState.yes),
];

/// The other facts that are a plain lookup, after accessibility and toilets.
const _facts = <(String, String, IconData, String, FactState)>[
  (
    'changing_table',
    'yes',
    Icons.baby_changing_station,
    'Changing table',
    FactState.yes,
  ),
  ('highchair', 'yes', Icons.chair_alt, 'High chairs', FactState.yes),
  ('highchair', 'no', Icons.chair_alt, 'No high chairs', FactState.no),
  ('outdoor_seating', 'yes', Icons.deck, 'Outdoor seating', FactState.yes),
  ('takeaway', 'yes', Icons.takeout_dining, 'Takeout', FactState.yes),
  ('takeaway', 'only', Icons.takeout_dining, 'Takeout only', FactState.yes),
  ('delivery', 'yes', Icons.delivery_dining, 'Delivery', FactState.yes),
  (
    'drive_through',
    'yes',
    Icons.directions_car,
    'Drive-through',
    FactState.yes,
  ),
  (
    'reservation',
    'yes',
    Icons.event_available,
    'Takes reservations',
    FactState.yes,
  ),
  (
    'reservation',
    'recommended',
    Icons.event_available,
    'Reservations recommended',
    FactState.yes,
  ),
  ('reservation', 'no', Icons.event_busy, 'No reservations', FactState.no),
  ('laptop', 'yes', Icons.laptop, 'Laptop friendly', FactState.yes),
  ('air_conditioning', 'yes', Icons.ac_unit, 'Air conditioning', FactState.yes),
  ('dog', 'yes', Icons.pets, 'Dogs welcome', FactState.yes),
  ('dog', 'leashed', Icons.pets, 'Dogs on leash', FactState.yes),
  ('dog', 'no', Icons.pets, 'No dogs', FactState.no),
  ('organic', 'yes', Icons.eco, 'Organic selection', FactState.yes),
  ('organic', 'only', Icons.eco, 'All organic', FactState.yes),
  ('bottle', 'yes', Icons.water_drop, 'Bottle refill', FactState.yes),
  ('shelter', 'yes', Icons.roofing, 'Shelter', FactState.yes),
  ('shelter', 'separate', Icons.roofing, 'Shelter', FactState.yes),
  ('shelter', 'no', Icons.roofing, 'No shelter', FactState.no),
  ('covered', 'yes', Icons.roofing, 'Covered', FactState.yes),
  ('covered', 'no', Icons.roofing, 'Not covered', FactState.no),
  ('bench', 'yes', Icons.chair, 'Bench', FactState.yes),
  ('lit', 'yes', Icons.lightbulb, 'Lit at night', FactState.yes),
  (
    'departures_board',
    'realtime',
    Icons.departure_board,
    'Real-time departures board',
    FactState.yes,
  ),
  (
    'departures_board',
    'timetable',
    Icons.departure_board,
    'Timetable posted',
    FactState.yes,
  ),
  (
    'departures_board',
    'yes',
    Icons.departure_board,
    'Departures board',
    FactState.yes,
  ),
  (
    'passenger_information_display',
    'yes',
    Icons.departure_board,
    'Departures board',
    FactState.yes,
  ),
  ('tactile_paving', 'yes', Icons.blind, 'Tactile paving', FactState.yes),
  ('tactile_paving', 'no', Icons.blind, 'No tactile paving', FactState.no),
  ('toilets:disposal', 'flush', Icons.wc, 'Flush toilets', FactState.yes),
  ('toilets:handwashing', 'yes', Icons.wash, 'Handwashing', FactState.yes),
  ('dispensing', 'yes', Icons.medication, 'Fills prescriptions', FactState.yes),
  ('compressed_air', 'yes', Icons.tire_repair, 'Air for tires', FactState.yes),
  (
    'service:computer',
    'yes',
    Icons.computer,
    'Public computers',
    FactState.yes,
  ),
  ('service:print', 'yes', Icons.print, 'Printing', FactState.yes),
  ('service:copy', 'yes', Icons.content_copy, 'Copying', FactState.yes),
  ('service:scan', 'yes', Icons.scanner, 'Scanning', FactState.yes),
  ('service:fax', 'yes', Icons.fax, 'Fax', FactState.yes),
];

/// The good-to-know facts [tags] give, in a fixed order, each said once: `fee=no`
/// first, as Free.
///
/// Accessibility comes first, then toilets, then the other plain lookups (high chairs,
/// outdoor seating, dogs, …), then these:
///
/// | Tags                                         | Fact                                   |
/// |----------------------------------------------|----------------------------------------|
/// | `toilets:access=customers` (no accessible toilet) | Toilets for customers             |
/// | `toilets=yes` (no accessible toilet)         | Toilets                                |
/// | `unisex=yes` or `toilets:unisex=yes`         | All-gender toilets                     |
/// | `changing_table=no` on `amenity=toilets`     | No changing table                      |
/// | `internet_access=wlan`, `…:fee=no`           | Free Wi‑Fi · its SSID or description   |
/// | `internet_access=wlan`, `…:fee=customers`    | Wi‑Fi for customers · …                |
/// | `internet_access=terminal`                   | Internet terminals                     |
/// | `internet_access=yes` or `wired`             | Internet access                        |
/// | `lgbtq=welcome` / `primary` (`…:signed=yes`) | LGBTQ+ welcome / LGBTQ+ venue (· Signposted) |
/// | `live_music=yes` (`music_genre=jazz`)        | Live music (Live jazz)                 |
/// | `fountain=bubbler`                           | Bubbler                                |
///
/// `wheelchair=no` is left to the heads-up note when `step_count` says it louder.
List<Fact> goodToKnow(Map<String, String> tags) {
  final facts = <Fact>[];
  void add(Fact fact) {
    if (!facts.any((f) => f.label == fact.label)) facts.add(fact);
  }

  if (tags['fee'] == 'no') {
    add(const Fact(Icons.money_off, 'Free', FactState.yes));
  }
  void lookUp(List<(String, String, IconData, String, FactState)> table) {
    for (final (key, value, icon, label, state) in table) {
      if (tags[key] == value) add(Fact(icon, label, state));
    }
  }

  final steps = _count(tags['step_count']) != null;
  lookUp([
    for (final fact in _accessFacts)
      if (!(fact.$1 == 'wheelchair' && fact.$2 == 'no' && steps)) fact,
  ]);
  if (tags['toilets:wheelchair'] != 'yes') {
    if (tags['toilets:access'] == 'customers') {
      add(const Fact(Icons.wc, 'Toilets for customers', FactState.yes));
    } else if (tags['toilets'] == 'yes') {
      add(const Fact(Icons.wc, 'Toilets', FactState.yes));
    }
  }
  if (tags['unisex'] == 'yes' || tags['toilets:unisex'] == 'yes') {
    add(const Fact(Icons.wc, 'All-gender toilets', FactState.yes));
  }
  if (tags['changing_table'] == 'no' && tags['amenity'] == 'toilets') {
    add(
      const Fact(
        Icons.baby_changing_station,
        'No changing table',
        FactState.no,
      ),
    );
  }
  lookUp(_facts);
  if (_wifi(tags) case final wifi?) add(wifi);
  switch (tags['lgbtq']) {
    case 'welcome' || 'friendly' || 'primary':
      add(
        Fact(
          Icons.diversity_1,
          tags['lgbtq'] == 'primary' ? 'LGBTQ+ venue' : 'LGBTQ+ welcome',
          FactState.yes,
          tags['lgbtq:signed'] == 'yes' ? 'Signposted' : null,
        ),
      );
  }
  if (tags['live_music'] == 'yes') {
    final genre = splitValues(tags['music_genre']).firstOrNull;
    add(
      Fact(
        Icons.music_note,
        genre == null ? 'Live music' : 'Live ${genre.replaceAll('_', ' ')}',
        FactState.yes,
      ),
    );
  }
  if (tags['fountain'] == 'bubbler') {
    add(const Fact(Icons.water_drop, 'Bubbler', FactState.yes));
  }
  return facts;
}

/// Wi‑Fi from `internet_access`, with `:fee`, and `:ssid` or `:description` as its
/// detail.
Fact? _wifi(Map<String, String> tags) {
  final access = splitValues(tags['internet_access']);
  final detail =
      _nonEmpty(tags['internet_access:ssid']) ??
      _nonEmpty(tags['internet_access:description']);
  if (access.contains('wlan')) {
    final label = switch (tags['internet_access:fee']) {
      'no' => 'Free Wi‑Fi',
      'customers' => 'Wi‑Fi for customers',
      'yes' => 'Paid Wi‑Fi',
      _ => 'Wi‑Fi',
    };
    return Fact(Icons.wifi, label, FactState.yes, detail);
  }
  if (access.contains('terminal')) {
    return Fact(Icons.computer, 'Internet terminals', FactState.yes, detail);
  }
  if (access.isNotEmpty && access.every((a) => a != 'no')) {
    // `yes` or `wired`: some way online, not said how.
    return Fact(Icons.language, 'Internet access', FactState.yes, detail);
  }
  return null;
}

/// Payment methods that read differently from their keys, in the order they're listed.
const _payments = [
  ('cash', 'Cash'),
  ('cards', 'Cards'),
  ('credit_cards', 'Credit cards'),
  ('debit_cards', 'Debit cards'),
  ('contactless', 'Contactless'),
  ('apple_pay', 'Apple Pay'),
  ('google_pay', 'Google Pay'),
  ('android_pay', 'Google Pay'),
  ('visa', 'Visa'),
  ('mastercard', 'Mastercard'),
  ('american_express', 'American Express'),
  ('discover_card', 'Discover'),
  ('cheque', 'Checks'),
  ('ebt', 'EBT'),
  ('snap', 'SNAP'),
  ('wic', 'WIC'),
  ('app:tesla', 'Tesla app'),
  ('lightning', 'Bitcoin (Lightning)'),
  ('onchain', 'Bitcoin'),
  ('alipay', 'Alipay'),
  ('wechat', 'WeChat Pay'),
];

/// The ways [tags] say a place takes payment (`payment:*=yes`), each once: the common
/// ones first in a fixed order, then any others by key, as words.
List<String> paymentMethods(Map<String, String> tags) {
  final known = {for (final (key, _) in _payments) key};
  final methods = <String>[];
  void add(String label) {
    if (!methods.contains(label)) methods.add(label);
  }

  for (final (key, label) in _payments) {
    if (tags['payment:$key'] == 'yes') add(label);
  }
  final others =
      tags.keys
          .where((k) => k.startsWith('payment:') && tags[k] == 'yes')
          .map((k) => k.substring('payment:'.length))
          .where((k) => !known.contains(k))
          .toList()
        ..sort();
  for (final other in others) {
    add(humanizeTagValue(other.replaceAll(':', ' ')));
  }
  return methods;
}

/// What a detail row is, for the sheet to pick how to show it.
enum DetailKind {
  opened,
  rooms,
  brand,
  operator,
  network,
  ref,
  elevation,
  height,
  steps,
  capacity,
  altName,
  oldName,
  artist,
  material,
  surface,
}

/// A fact that's a value rather than yes or no: "Opened 1999", "Rooms 450".
@immutable
class Detail {
  const Detail(this.kind, this.icon, this.label, this.value, {this.meters});

  final DetailKind kind;
  final IconData icon;
  final String label;

  /// The value as words. For [DetailKind.elevation] and [DetailKind.height] it's in
  /// meters ("133 m"); show [meters] in the reader's units instead.
  final String value;

  /// For lengths, the value in meters.
  final double? meters;

  @override
  bool operator ==(Object other) =>
      other is Detail &&
      other.kind == kind &&
      other.icon == icon &&
      other.label == label &&
      other.value == value &&
      other.meters == meters;

  @override
  int get hashCode => Object.hash(kind, icon, label, value, meters);

  @override
  String toString() => 'Detail($label: $value)';
}

/// The details [tags] give, in a fixed order.
///
/// | Tag                        | Label                                       | Value       |
/// |----------------------------|---------------------------------------------|-------------|
/// | `artist_name`              | Artist                                      | as tagged   |
/// | `material`                 | Material                                    | as words    |
/// | `start_date`               | Opened (Made, for art)                      | the year    |
/// | `rooms`                    | Rooms                                       | as tagged   |
/// | `brand`, unless the name   | Brand                                       | as tagged   |
/// | `operator`, unless the name or brand | Run by                            | as tagged   |
/// | `network`, unless the operator | Network                                 | as tagged   |
/// | `ref`                      | Stop number at stops; Number elsewhere      | as tagged   |
/// | `ele`                      | Elevation                                   | meters      |
/// | `height`                   | Height                                      | meters      |
/// | `step_count`               | Steps                                       | the number  |
/// | `capacity`                 | Capacity (Charging spaces, for chargers)    | the number  |
/// | `old_name`                 | Formerly                                    | as tagged   |
/// | `alt_name`                 | Also called                                 | as tagged   |
/// | `surface`                  | Surface                                     | as words    |
///
/// Several values (`network=Amtrak;Sound Transit`) are listed with commas. Values that
/// don't read as their kind (a `start_date` of `C19`, a `height` of `tall`) are left
/// out.
List<Detail> detailsOf(Map<String, String> tags) {
  final details = <Detail>[];
  final name = tags['name'];
  void add(DetailKind kind, IconData icon, String label, String? value) {
    final values = splitValues(value);
    if (values.isNotEmpty) {
      details.add(Detail(kind, icon, label, values.join(', ')));
    }
  }

  add(DetailKind.artist, Icons.brush, 'Artist', tags['artist_name']);
  if (_nonEmpty(tags['material']) case final material?) {
    add(
      DetailKind.material,
      Icons.category,
      'Material',
      humanizeTagValue(material),
    );
  }
  if (RegExp(r'^(\d{4})(-\d\d){0,2}$').firstMatch(tags['start_date'] ?? '')
      case final match?) {
    add(
      DetailKind.opened,
      Icons.history,
      tags['tourism'] == 'artwork' ? 'Made' : 'Opened',
      match[1],
    );
  }
  if (_count(tags['rooms']) case final rooms?) {
    add(DetailKind.rooms, Icons.bed, 'Rooms', '$rooms');
  }
  final brand = _nonEmpty(tags['brand']);
  if (brand != name) add(DetailKind.brand, Icons.sell, 'Brand', brand);
  final operator = _nonEmpty(tags['operator']);
  if (operator != name && operator != brand) {
    add(DetailKind.operator, Icons.apartment, 'Run by', operator);
  }
  final network = _nonEmpty(tags['network']);
  if (network != operator) {
    add(DetailKind.network, Icons.hub, 'Network', network);
  }
  final stop =
      tags['highway'] == 'bus_stop' ||
      tags['public_transport'] == 'platform' ||
      tags['railway'] == 'tram_stop';
  add(DetailKind.ref, Icons.tag, stop ? 'Stop number' : 'Number', tags['ref']);
  for (final (kind, key, icon, label) in const [
    (DetailKind.elevation, 'ele', Icons.terrain, 'Elevation'),
    (DetailKind.height, 'height', Icons.height, 'Height'),
  ]) {
    if (_meters(tags[key]) case final meters?) {
      details.add(
        Detail(kind, icon, label, '${_trim(meters)} m', meters: meters),
      );
    }
  }
  if (_count(tags['step_count']) case final steps?) {
    add(DetailKind.steps, Icons.stairs, 'Steps', '$steps');
  }
  if (_count(tags['capacity']) case final capacity?) {
    add(
      DetailKind.capacity,
      Icons.grid_view,
      tags['amenity'] == 'charging_station' ? 'Charging spaces' : 'Capacity',
      '$capacity',
    );
  }
  add(DetailKind.oldName, Icons.history, 'Formerly', tags['old_name']);
  add(DetailKind.altName, Icons.label, 'Also called', tags['alt_name']);
  if (_nonEmpty(tags['surface']) case final surface?) {
    add(
      DetailKind.surface,
      Icons.texture,
      'Surface',
      humanizeTagValue(surface),
    );
  }
  return details;
}

/// Whether so little is mapped at a place that its sheet asks for help adding to it:
/// at most one of these is known from [tags].
///
/// | Known                         | From                                  |
/// |-------------------------------|---------------------------------------|
/// | Hours                         | `opening_hours`                       |
/// | Good-to-know facts            | [goodToKnow]                          |
/// | Ways to reach it              | [contactLinks]                        |
/// | Details                       | [detailsOf]                           |
/// | Diets                         | `diet:*` ([menuOf])                   |
/// | A street address              | `addr:street` or `addr:housenumber`   |
bool sparselyMapped(Map<String, String> tags) {
  final known = [
    PlaceHours.fromTags(tags) != null,
    goodToKnow(tags).isNotEmpty,
    contactLinks(tags).isNotEmpty,
    detailsOf(tags).isNotEmpty,
    menuOf(tags).diets.isNotEmpty,
    tags.containsKey('addr:street') || tags.containsKey('addr:housenumber'),
  ].where((k) => k).length;
  return known <= 1;
}

/// A tag that's a whole number of things, or null.
int? _count(String? value) => RegExp(r'^\d+$').hasMatch(value?.trim() ?? '')
    ? int.parse(value!.trim())
    : null;

/// A length tag in meters: a number, or a number and `m`; null for other units (feet
/// would need converting, and are rare enough to leave out than guess at).
double? _meters(String? value) {
  final match = RegExp(r'^(-?\d+(\.\d+)?)\s*(m)?$')
      .firstMatch(value?.trim() ?? '');
  return match == null ? null : double.parse(match[1]!);
}

String _trim(double n) =>
    n == n.roundToDouble() ? n.toInt().toString() : n.toString();

String? _nonEmpty(String? value) {
  final trimmed = value?.trim();
  return trimmed == null || trimmed.isEmpty ? null : trimmed;
}

bool _listEquals<T>(List<T> a, List<T> b) {
  if (a.length != b.length) return false;
  for (var i = 0; i < a.length; i++) {
    if (a[i] != b[i]) return false;
  }
  return true;
}
