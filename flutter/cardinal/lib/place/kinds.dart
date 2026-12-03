/// What kind of place a set of OSM tags describes: its name for people ("Art museum",
/// "Bus stop"), its icon, and the color its pin and badge are drawn in. The one place
/// the app keeps this knowledge; the map's selection pin and the place sheet both read
/// it from here.
///
/// A place's kind comes from its top-level tag: the first of [kindKeys] whose value the
/// registry knows, so `amenity=pharmacy` with `healthcare=pharmacy` is a healthcare
/// place. Sub-tags then sharpen the name: `museum=art` makes a museum an art museum,
/// `station=light_rail` a station a light rail station, `artwork_type=statue` public art
/// a statue. A top-level tag whose value the registry doesn't know still gives a kind,
/// named from the value itself (`amenity=ice_cream` is "Ice cream"), in its key's color.
///
/// | Tags                                         | Label                  | Group       |
/// |----------------------------------------------|------------------------|-------------|
/// | `amenity=restaurant`                         | Restaurant             | amenity     |
/// | `amenity=restaurant`, `diet:vegan=only`      | Vegan restaurant       | amenity     |
/// | `tourism=museum`, `museum=art`               | Art museum             | tourism     |
/// | `railway=station`, `station=light_rail`      | Light rail station     | transit     |
/// | `amenity=pharmacy`, `healthcare=pharmacy`    | Pharmacy               | health      |
/// | `tourism=artwork`, `artwork_type=statue`     | Statue                 | tourism     |
/// | `amenity=ice_cream` (not in the registry)    | Ice cream              | amenity     |
/// | `building=yes` only                          | none: [placeKind] null | [KindGroup.other] |
library;

import 'package:material_ui/material_ui.dart';

/// The color families pins and kind badges are drawn in, one per top-level OSM key or
/// a few related keys: see [kindGroupOfKey].
///
/// Each has a [light] color, for light themes, dark enough to carry white ([onLight])
/// at 5:1 or better, and a [dark] color, for dark themes, light enough to carry
/// [onDark] (the dark pin's outline) at 7.5:1 or better, and to stand out on a dark map.
enum KindGroup {
  /// `amenity`: food and drink, and everyday services.
  amenity(Color(0xFFC2461B), Color(0xFFF4A27E)),

  /// `shop`.
  shop(Color(0xFFB02A6B), Color(0xFFF59BC6)),

  /// `tourism`: museums, art, hotels, viewpoints.
  tourism(Color(0xFF7F4BB0), Color(0xFFCDA8EE)),

  /// `leisure` and `natural`: parks, playgrounds, peaks.
  nature(Color(0xFF2E7D32), Color(0xFF86CF8D)),

  /// `healthcare` and `emergency`.
  health(Color(0xFFC62828), Color(0xFFF59A94)),

  /// `railway`, `public_transport`, `highway`, `aeroway` and `aerialway`.
  transit(Color(0xFF1A65B8), Color(0xFF8AB8F5)),

  /// `historic`.
  historic(Color(0xFF85582A), Color(0xFFDDB287)),

  /// `craft`, `office` and `man_made`.
  work(Color(0xFF4E6878), Color(0xFFA3BCCB)),

  /// Anything else, and places with no kind.
  other(Color(0xFF5F6368), Color(0xFFB0B5BA));

  const KindGroup(this.light, this.dark);

  /// The color in light themes.
  final Color light;

  /// The color in dark themes.
  final Color dark;

  /// What's drawn on [light]: the pin's outline and dot, a badge's icon.
  static const onLight = Color(0xFFFFFFFF);

  /// What's drawn on [dark].
  static const onDark = Color(0xFF202124);

  /// The color for a theme of [brightness].
  Color color(Brightness brightness) =>
      brightness == Brightness.dark ? dark : light;

  /// What's drawn on [color] for a theme of [brightness].
  Color onColor(Brightness brightness) =>
      brightness == Brightness.dark ? onDark : onLight;
}

/// The top-level keys a kind can come from, first to last: where a place has two (a
/// pharmacy tagged with both `amenity` and `healthcare`), the first known one wins.
const kindKeys = [
  'healthcare',
  'emergency',
  'railway',
  'highway',
  'public_transport',
  'aeroway',
  'aerialway',
  'amenity',
  'shop',
  'tourism',
  'leisure',
  'historic',
  'natural',
  'craft',
  'office',
  'man_made',
  // Last: a gate on a farm is a gate, but a shop with a barrier tag is a shop.
  'barrier',
];

/// The tag of the one kind registered for [value], when only one key has a kind of that
/// value: `leisure=playground` for `playground`. OpenMapTiles' `subclass` is the value of
/// the tag a POI was mapped from, so this finds the tag of a map pin whose tile doesn't
/// carry its key. Null when no key, or more than one, has it.
(String, String)? kindTagOfValue(String value) {
  final keys = _keysByValue[value];
  return keys != null && keys.length == 1 ? (keys.single, value) : null;
}

final Map<String, List<String>> _keysByValue = () {
  final keys = <String, List<String>>{};
  for (final tag in _registry.keys) {
    final at = tag.indexOf('=');
    (keys[tag.substring(at + 1)] ??= []).add(tag.substring(0, at));
  }
  return keys;
}();

/// Values that say little on their own, so another key's kind wins over them:
/// `tourism=attraction` on a pub is still a pub.
const _weak = {'tourism=attraction'};

/// The color family of places whose kind comes from [key].
KindGroup kindGroupOfKey(String key) => switch (key) {
  'amenity' => KindGroup.amenity,
  'shop' => KindGroup.shop,
  'tourism' => KindGroup.tourism,
  'leisure' || 'natural' => KindGroup.nature,
  'healthcare' || 'emergency' => KindGroup.health,
  'railway' ||
  'public_transport' ||
  'highway' ||
  'aeroway' ||
  'aerialway' => KindGroup.transit,
  'historic' => KindGroup.historic,
  'craft' || 'office' || 'man_made' || 'barrier' => KindGroup.work,
  _ => KindGroup.other,
};

/// A place's kind, from its tags: see the library's documentation.
@immutable
class PlaceKind {
  const PlaceKind({
    required this.key,
    required this.value,
    required this.label,
    required this.icon,
  });

  /// The top-level tag it comes from, such as `amenity` and `restaurant`.
  final String key;
  final String value;

  /// Its name, sharpened by sub-tags: "Art museum", "Light rail station". Sentence
  /// case; also the title of a place with no name ([kindTitle]).
  final String label;

  /// A Material icon for it.
  final IconData icon;

  /// The color family its pin and badge are drawn in.
  KindGroup get group => kindGroupOfKey(key);

  @override
  bool operator ==(Object other) =>
      other is PlaceKind &&
      other.key == key &&
      other.value == value &&
      other.label == label &&
      other.icon == icon;

  @override
  int get hashCode => Object.hash(key, value, label, icon);

  @override
  String toString() => 'PlaceKind($key=$value, $label)';
}

/// The kind [tags] describe, or null if none of [kindKeys] has a value that names one
/// (`yes` and `no` don't).
PlaceKind? placeKind(Map<String, String> tags) {
  (String, String)? known, unknown, weak;
  for (final key in kindKeys) {
    final value = tags[key];
    if (value == null || value.isEmpty || value == 'yes' || value == 'no') {
      continue;
    }
    if (_weak.contains('$key=$value')) {
      weak ??= (key, value);
    } else if (_registry.containsKey('$key=$value')) {
      known = (key, value);
      break;
    } else {
      unknown ??= (key, value);
    }
  }
  final (key, value) = known ?? unknown ?? weak ?? (null, null);
  if (key == null || value == null) return null;
  final entry = _registry['$key=$value'];
  var label = entry?.$1 ?? humanizeTagValue(value);
  var icon = entry?.$2 ?? _keyIcons[key] ?? Icons.place;
  // Sub-tags that sharpen the kind.
  switch ((key, value)) {
    case ('tourism', 'museum'):
      if (_museumTypes[tags['museum']] case final type?) label = type;
    case ('railway', 'station' || 'halt') || ('public_transport', 'station'):
      switch (tags['station']) {
        case 'light_rail':
          (label, icon) = ('Light rail station', Icons.tram);
        case 'subway':
          (label, icon) = ('Subway station', Icons.subway);
        case 'monorail':
          (label, icon) = ('Monorail station', Icons.tram);
        case 'funicular':
          label = 'Funicular station';
      }
    case ('tourism', 'artwork'):
      if (tags['artwork_type'] case final type? when type.isNotEmpty) {
        label = humanizeTagValue(type);
      }
    case ('highway', 'bus_stop'):
      if (tags['trolleybus'] == 'yes') label = 'Trolleybus stop';
    case ('amenity' || 'healthcare', 'clinic'):
      if (tags['urgent_care'] == 'yes') label = 'Urgent care clinic';
    case ('tourism', 'viewpoint'):
      if (tags['tower:type'] == 'observation') label = 'Observation tower';
    case ('amenity', final food) when _servesFood.contains(food):
      for (final diet in const ['vegan', 'vegetarian']) {
        if (tags['diet:$diet'] == 'only') {
          label = '${_capitalize(diet)} ${label.toLowerCase()}';
          break;
        }
      }
  }
  return PlaceKind(key: key, value: value, label: label, icon: icon);
}

/// The color family of [tags]' kind, or [KindGroup.other] if it has none.
KindGroup kindGroup(Map<String, String> tags) =>
    placeKind(tags)?.group ?? KindGroup.other;

/// The color of [tags]' pin and kind badge in a theme of [brightness].
Color kindColor(Map<String, String> tags, Brightness brightness) =>
    kindGroup(tags).color(brightness);

/// The title of a place without a name: its kind ("Public toilets", "Viewpoint"), or
/// null if it has none or does have a name.
String? kindTitle(Map<String, String> tags) {
  if (tags['name']?.isNotEmpty ?? false) return null;
  return placeKind(tags)?.label;
}

/// The line under a place's title saying what it is: for a named place its kind, then
/// for food what it serves ("Restaurant · American, burgers, sandwiches"); for a place
/// whose title is its kind already, who runs it and, for a viewpoint, which way it
/// looks ("Peer Seattle", "Looks west-southwest"). Null if there's nothing to say.
/// [named] is whether the title is the place's own name.
String? kindLine(Map<String, String> tags, {required bool named}) {
  final kind = placeKind(tags);
  final parts = <String>[];
  if (named && kind != null) parts.add(kind.label);
  final cuisine = cuisineLabels(tags);
  if (cuisine.isNotEmpty) parts.add(_capitalize(cuisine.take(3).join(', ')));
  if (!named) {
    if (tags['operator'] case final operator? when operator.isNotEmpty) {
      parts.add(operator);
    }
    if (compassPoint(tags['direction']) case final point?) {
      parts.add('Looks ${point.name}');
    }
  }
  return parts.isEmpty ? null : parts.join(' · ');
}

/// What a place serves, from `cuisine` (and `pizza:style`), in the case each word has
/// in a sentence: "American", "burgers", "Chicago-style pizza". Capitalize the first
/// for a list of its own.
List<String> cuisineLabels(Map<String, String> tags) {
  final cuisines = splitValues(tags['cuisine']).map(_cuisineLabel).toList();
  final styles = splitValues(tags['pizza:style']);
  if (styles.isNotEmpty) {
    // The style says it's pizza.
    cuisines
      ..remove('pizza')
      ..insert(0, '${_capitalize(humanizeTagValue(styles.first))}-style pizza');
  }
  return cuisines;
}

/// A compass point: its name ("west-southwest"), abbreviation ("WSW") and the bearing it
/// stands for, in degrees clockwise from north.
typedef CompassPoint = ({String name, String abbreviation, double degrees});

const _compassNames = [
  ('north', 'N'),
  ('north-northeast', 'NNE'),
  ('northeast', 'NE'),
  ('east-northeast', 'ENE'),
  ('east', 'E'),
  ('east-southeast', 'ESE'),
  ('southeast', 'SE'),
  ('south-southeast', 'SSE'),
  ('south', 'S'),
  ('south-southwest', 'SSW'),
  ('southwest', 'SW'),
  ('west-southwest', 'WSW'),
  ('west', 'W'),
  ('west-northwest', 'WNW'),
  ('northwest', 'NW'),
  ('north-northwest', 'NNW'),
];

/// The nearest of the 16 compass points to a `direction` tag: degrees clockwise from
/// north (`250`) or a compass abbreviation (`WSW`), whose [CompassPoint.degrees] is
/// what was tagged. Null for anything else, such as a range (`90-180`) or
/// `forward`, rather than a guess.
CompassPoint? compassPoint(String? direction) {
  if (direction == null) return null;
  final text = direction.trim();
  final abbreviation = _compassNames.indexWhere(
    (c) => c.$2 == text.toUpperCase(),
  );
  final double degrees;
  if (abbreviation >= 0) {
    degrees = abbreviation * 22.5;
  } else if (RegExp(r'^\d+(\.\d+)?$').hasMatch(text)) {
    degrees = double.parse(text);
    if (degrees > 360) return null;
  } else {
    return null;
  }
  final (name, short) = _compassNames[(degrees / 22.5).round() % 16];
  return (name: name, abbreviation: short, degrees: degrees % 360);
}

/// A tag's values: split at semicolons, trimmed, without empties.
List<String> splitValues(String? value) => value == null
    ? const []
    : [
        for (final part in value.split(';'))
          if (part.trim().isNotEmpty) part.trim(),
      ];

/// An OSM value as words, in sentence case: `fast_food` is "Fast food",
/// `woodchips` "Woodchips".
String humanizeTagValue(String value) =>
    _capitalize(value.replaceAll('_', ' ').trim());

String _capitalize(String s) =>
    s.isEmpty ? s : s[0].toUpperCase() + s.substring(1);

String _cuisineLabel(String cuisine) =>
    _cuisines[cuisine] ??
    (_properCuisine.contains(cuisine)
        ? humanizeTagValue(cuisine)
        : cuisine.replaceAll('_', ' '));

/// Cuisines that read differently from their values.
const _cuisines = {
  'burger': 'burgers',
  'sandwich': 'sandwiches',
  'coffee_shop': 'coffee',
  'donut': 'donuts',
  'bagel': 'bagels',
  'noodle': 'noodles',
  'dumpling': 'dumplings',
  'taco': 'tacos',
  'wings': 'wings',
  'hot_dog': 'hot dogs',
  'steak_house': 'steakhouse',
  'friture': 'fries',
  'tex-mex': 'Tex-Mex',
  'bubble_tea': 'bubble tea',
  'ice_cream': 'ice cream',
  'frozen_yogurt': 'frozen yogurt',
  'fish_and_chips': 'fish and chips',
  'pho': 'phở',
  'bbq': 'barbecue',
  'barbecue': 'barbecue',
  'juice': 'juice',
  'crepe': 'crêpes',
  'pancake': 'pancakes',
  'pastry': 'pastries',
  'cake': 'cakes',
  'cookie': 'cookies',
};

/// Cuisines named for places and peoples, which keep their capital in a sentence.
const _properCuisine = {
  'afghan',
  'african',
  'american',
  'arab',
  'argentinian',
  'armenian',
  'asian', //
  'balkan', 'basque', 'bavarian', 'belgian', 'brazilian', 'british', 'burmese',
  'cajun', 'cambodian', 'cantonese', 'caribbean', 'chinese', 'colombian',
  'creole', 'cuban', 'czech', 'danish', 'dutch', 'eritrean', 'ethiopian',
  'filipino', 'french', 'georgian', 'german', 'greek', 'hawaiian', 'himalayan',
  'hungarian', 'indian', 'indonesian', 'irish', 'italian', 'jamaican',
  'japanese', 'korean', 'laotian', 'latin_american', 'lebanese', 'malaysian',
  'mediterranean', 'mexican', 'middle_eastern', 'mongolian', 'moroccan',
  'nepalese', 'persian', 'peruvian', 'polish', 'portuguese', 'russian',
  'salvadoran', 'scandinavian', 'sichuan', 'somali', 'spanish', 'syrian',
  'szechuan', 'taiwanese', 'thai', 'tibetan', 'turkish', 'ukrainian',
  'vietnamese', 'yemeni',
};

/// Food-serving amenities, which a `diet:*=only` tag can sharpen ("Vegan café").
const _servesFood = {
  'restaurant',
  'cafe',
  'fast_food',
  'food_court',
  'ice_cream',
  'bar',
  'pub',
  'biergarten',
};

/// `museum=*` values that name a kind of museum.
const _museumTypes = {
  'art': 'Art museum',
  'history': 'History museum',
  'local': 'Local history museum',
  'science': 'Science museum',
  'technology': 'Technology museum',
  'natural_history': 'Natural history museum',
  'children': "Children's museum",
  'military': 'Military museum',
  'transport': 'Transport museum',
  'railway': 'Railway museum',
  'aviation': 'Aviation museum',
  'maritime': 'Maritime museum',
  'music': 'Music museum',
  'living_history': 'Living history museum',
};

/// The icon for a key whose value isn't in the registry.
const _keyIcons = {
  'amenity': Icons.place,
  'shop': Icons.storefront,
  'tourism': Icons.attractions,
  'leisure': Icons.park,
  'natural': Icons.landscape,
  'healthcare': Icons.medical_services,
  'emergency': Icons.emergency,
  'railway': Icons.train,
  'highway': Icons.signpost,
  'public_transport': Icons.directions_transit,
  'aeroway': Icons.flight,
  'aerialway': Icons.airline_seat_recline_normal,
  'historic': Icons.account_balance,
  'craft': Icons.handyman,
  'office': Icons.business,
  'man_made': Icons.construction,
  'barrier': Icons.fence,
};

/// `key=value` to label and icon.
const Map<String, (String, IconData)> _registry = {
  // Food and drink.
  'amenity=restaurant': ('Restaurant', Icons.restaurant),
  'amenity=cafe': ('Café', Icons.local_cafe),
  'amenity=bar': ('Bar', Icons.local_bar),
  'amenity=pub': ('Pub', Icons.sports_bar),
  'amenity=biergarten': ('Beer garden', Icons.sports_bar),
  'amenity=fast_food': ('Fast food', Icons.fastfood),
  'amenity=food_court': ('Food court', Icons.restaurant),
  'amenity=ice_cream': ('Ice cream', Icons.icecream),
  'amenity=nightclub': ('Nightclub', Icons.nightlife),
  // Services.
  'amenity=toilets': ('Public toilets', Icons.wc),
  'amenity=drinking_water': ('Drinking water', Icons.water_drop),
  'amenity=water_point': ('Water point', Icons.water_drop),
  'amenity=shower': ('Showers', Icons.shower),
  'amenity=bench': ('Bench', Icons.chair),
  'amenity=shelter': ('Shelter', Icons.roofing),
  'amenity=waste_basket': ('Trash can', Icons.delete_outline),
  'amenity=recycling': ('Recycling', Icons.recycling),
  'amenity=bicycle_parking': ('Bike parking', Icons.pedal_bike),
  'amenity=bicycle_rental': ('Bike share', Icons.pedal_bike),
  'amenity=bicycle_repair_station': ('Bike repair station', Icons.build),
  'amenity=parking': ('Parking', Icons.local_parking),
  'amenity=motorcycle_parking': ('Motorcycle parking', Icons.two_wheeler),
  'amenity=parking_entrance': ('Parking entrance', Icons.local_parking),
  'amenity=charging_station': ('EV charging', Icons.ev_station),
  'amenity=fuel': ('Gas station', Icons.local_gas_station),
  'amenity=car_wash': ('Car wash', Icons.local_car_wash),
  'amenity=car_rental': ('Car rental', Icons.car_rental),
  'amenity=car_sharing': ('Car share', Icons.car_rental),
  'amenity=taxi': ('Taxi stand', Icons.local_taxi),
  'amenity=ferry_terminal': ('Ferry terminal', Icons.directions_boat),
  'amenity=bus_station': ('Bus station', Icons.directions_bus),
  'amenity=atm': ('ATM', Icons.local_atm),
  'amenity=bank': ('Bank', Icons.account_balance),
  'amenity=bureau_de_change': ('Currency exchange', Icons.currency_exchange),
  'amenity=post_office': ('Post office', Icons.local_post_office),
  'amenity=post_box': ('Mailbox', Icons.mail),
  'amenity=parcel_locker': ('Parcel locker', Icons.inventory_2),
  'amenity=telephone': ('Phone', Icons.phone),
  'amenity=vending_machine': ('Vending machine', Icons.local_convenience_store),
  'amenity=marketplace': ('Market', Icons.storefront),
  'amenity=townhall': ('City hall', Icons.account_balance),
  'amenity=courthouse': ('Courthouse', Icons.gavel),
  'amenity=police': ('Police', Icons.local_police),
  'amenity=fire_station': ('Fire station', Icons.local_fire_department),
  'amenity=community_centre': ('Community center', Icons.groups),
  'amenity=social_facility': ('Social services', Icons.volunteer_activism),
  'amenity=place_of_worship': ('Place of worship', Icons.church),
  'amenity=grave_yard': ('Cemetery', Icons.church),
  'amenity=library': ('Library', Icons.local_library),
  'amenity=public_bookcase': ('Little free library', Icons.menu_book),
  'amenity=school': ('School', Icons.school),
  'amenity=kindergarten': ('Preschool', Icons.child_care),
  'amenity=childcare': ('Childcare', Icons.child_care),
  'amenity=college': ('College', Icons.school),
  'amenity=university': ('University', Icons.school),
  'amenity=theatre': ('Theater', Icons.theater_comedy),
  'amenity=cinema': ('Movie theater', Icons.movie),
  'amenity=arts_centre': ('Arts center', Icons.palette),
  'amenity=events_venue': ('Event venue', Icons.event),
  'amenity=music_venue': ('Music venue', Icons.music_note),
  'amenity=casino': ('Casino', Icons.casino),
  'amenity=fountain': ('Fountain', Icons.water),
  'amenity=clock': ('Clock', Icons.schedule),
  'amenity=bbq': ('Grill', Icons.outdoor_grill),
  'amenity=dog_toilet': ('Dog relief area', Icons.pets),
  'amenity=veterinary': ('Veterinarian', Icons.pets),
  'amenity=pharmacy': ('Pharmacy', Icons.local_pharmacy),
  'amenity=clinic': ('Clinic', Icons.medical_services),
  'amenity=doctors': ('Doctor', Icons.medical_services),
  'amenity=dentist': ('Dentist', Icons.medical_services),
  'amenity=hospital': ('Hospital', Icons.local_hospital),
  'amenity=coworking_space': ('Coworking space', Icons.work),
  'amenity=internet_cafe': ('Internet café', Icons.computer),
  'amenity=driving_school': ('Driving school', Icons.directions_car),
  'amenity=boat_rental': ('Boat rental', Icons.directions_boat),
  'amenity=compressed_air': ('Air for tires', Icons.tire_repair),
  // Healthcare.
  'healthcare=pharmacy': ('Pharmacy', Icons.local_pharmacy),
  'healthcare=clinic': ('Clinic', Icons.medical_services),
  'healthcare=doctor': ('Doctor', Icons.medical_services),
  'healthcare=dentist': ('Dentist', Icons.medical_services),
  'healthcare=hospital': ('Hospital', Icons.local_hospital),
  'healthcare=optometrist': ('Optometrist', Icons.visibility),
  'healthcare=physiotherapist': ('Physical therapist', Icons.accessibility),
  'healthcare=psychotherapist': ('Therapist', Icons.psychology),
  'healthcare=laboratory': ('Medical lab', Icons.biotech),
  'healthcare=blood_donation': ('Blood donation', Icons.bloodtype),
  'healthcare=alternative': ('Alternative medicine', Icons.spa),
  'healthcare=counselling': ('Counseling', Icons.psychology),
  'healthcare=vaccination_centre': ('Vaccination center', Icons.vaccines),
  // Emergency.
  'emergency=defibrillator': ('Defibrillator', Icons.monitor_heart),
  'emergency=phone': ('Emergency phone', Icons.phone_in_talk),
  'emergency=fire_hydrant': ('Fire hydrant', Icons.fire_hydrant_alt),
  'emergency=ambulance_station': ('Ambulance station', Icons.emergency),
  'emergency=assembly_point': ('Assembly point', Icons.groups),
  // Transit.
  'railway=station': ('Train station', Icons.train),
  'railway=halt': ('Train stop', Icons.train),
  'railway=tram_stop': ('Streetcar stop', Icons.tram),
  'railway=subway_entrance': ('Subway entrance', Icons.subway),
  'railway=train_station_entrance': ('Station entrance', Icons.train),
  'railway=platform': ('Platform', Icons.train),
  'highway=bus_stop': ('Bus stop', Icons.directions_bus),
  'highway=elevator': ('Elevator', Icons.elevator),
  'highway=rest_area': ('Rest area', Icons.local_parking),
  'highway=services': ('Service area', Icons.local_gas_station),
  'highway=trailhead': ('Trailhead', Icons.hiking),
  'public_transport=station': ('Transit station', Icons.directions_transit),
  'public_transport=platform': ('Transit stop', Icons.directions_bus),
  'public_transport=stop_position': ('Transit stop', Icons.directions_bus),
  'aeroway=aerodrome': ('Airport', Icons.local_airport),
  'aeroway=terminal': ('Airport terminal', Icons.flight),
  'aeroway=gate': ('Gate', Icons.flight),
  'aeroway=helipad': ('Helipad', Icons.flight),
  'aerialway=station': (
    'Aerial tram station',
    Icons.airline_seat_recline_normal,
  ),
  // Shops.
  'shop=supermarket': ('Supermarket', Icons.shopping_cart),
  'shop=convenience': ('Convenience store', Icons.local_convenience_store),
  'shop=grocery': ('Grocery store', Icons.local_grocery_store),
  'shop=greengrocer': ('Produce market', Icons.local_grocery_store),
  'shop=bakery': ('Bakery', Icons.bakery_dining),
  'shop=butcher': ('Butcher', Icons.set_meal),
  'shop=seafood': ('Seafood market', Icons.set_meal),
  'shop=deli': ('Deli', Icons.lunch_dining),
  'shop=alcohol': ('Liquor store', Icons.liquor),
  'shop=wine': ('Wine shop', Icons.wine_bar),
  'shop=beverages': ('Drinks shop', Icons.local_drink),
  'shop=coffee': ('Coffee shop', Icons.coffee),
  'shop=tea': ('Tea shop', Icons.emoji_food_beverage),
  'shop=confectionery': ('Candy store', Icons.cake),
  'shop=chocolate': ('Chocolate shop', Icons.cake),
  'shop=books': ('Bookshop', Icons.menu_book),
  'shop=clothes': ('Clothing store', Icons.checkroom),
  'shop=shoes': ('Shoe store', Icons.checkroom),
  'shop=second_hand': ('Thrift store', Icons.checkroom),
  'shop=charity': ('Charity shop', Icons.volunteer_activism),
  'shop=jewelry': ('Jewelry store', Icons.diamond),
  'shop=gift': ('Gift shop', Icons.redeem),
  'shop=florist': ('Florist', Icons.local_florist),
  'shop=garden_centre': ('Garden center', Icons.yard),
  'shop=hardware': ('Hardware store', Icons.hardware),
  'shop=doityourself': ('Home improvement store', Icons.hardware),
  'shop=furniture': ('Furniture store', Icons.chair),
  'shop=electronics': ('Electronics store', Icons.devices),
  'shop=mobile_phone': ('Phone store', Icons.phone_iphone),
  'shop=computer': ('Computer store', Icons.computer),
  'shop=bicycle': ('Bike shop', Icons.pedal_bike),
  'shop=car': ('Car dealer', Icons.directions_car),
  'shop=car_repair': ('Auto repair', Icons.car_repair),
  'shop=car_parts': ('Auto parts', Icons.car_repair),
  'shop=tyres': ('Tire shop', Icons.tire_repair),
  'shop=hairdresser': ('Hair salon', Icons.content_cut),
  'shop=barber': ('Barber', Icons.content_cut),
  'shop=beauty': ('Beauty salon', Icons.spa),
  'shop=cosmetics': ('Cosmetics', Icons.spa),
  'shop=optician': ('Optician', Icons.visibility),
  'shop=chemist': ('Drugstore', Icons.local_pharmacy),
  'shop=department_store': ('Department store', Icons.local_mall),
  'shop=mall': ('Mall', Icons.local_mall),
  'shop=variety_store': ('Variety store', Icons.storefront),
  'shop=pet': ('Pet store', Icons.pets),
  'shop=toys': ('Toy store', Icons.toys),
  'shop=games': ('Game store', Icons.sports_esports),
  'shop=video_games': ('Video game store', Icons.sports_esports),
  'shop=music': ('Record store', Icons.album),
  'shop=musical_instrument': ('Music store', Icons.piano),
  'shop=art': ('Art gallery', Icons.palette),
  'shop=craft': ('Craft store', Icons.brush),
  'shop=sports': ('Sporting goods', Icons.sports_basketball),
  'shop=outdoor': ('Outdoor store', Icons.hiking),
  'shop=stationery': ('Stationery store', Icons.edit),
  'shop=laundry': ('Laundromat', Icons.local_laundry_service),
  'shop=dry_cleaning': ('Dry cleaner', Icons.local_laundry_service),
  'shop=tattoo': ('Tattoo shop', Icons.brush),
  'shop=cannabis': ('Cannabis store', Icons.storefront),
  'shop=tobacco': ('Tobacco shop', Icons.smoking_rooms),
  'shop=e-cigarette': ('Vape shop', Icons.smoking_rooms),
  'shop=newsagent': ('Newsstand', Icons.newspaper),
  'shop=copyshop': ('Print shop', Icons.print),
  'shop=photo': ('Photo shop', Icons.photo_camera),
  'shop=travel_agency': ('Travel agency', Icons.flight),
  'shop=massage': ('Massage', Icons.spa),
  'shop=funeral_directors': ('Funeral home', Icons.local_florist),
  // Tourism.
  'tourism=museum': ('Museum', Icons.museum),
  'tourism=gallery': ('Gallery', Icons.palette),
  'tourism=artwork': ('Public art', Icons.palette),
  'tourism=attraction': ('Attraction', Icons.attractions),
  'tourism=viewpoint': ('Viewpoint', Icons.landscape),
  'tourism=information': ('Information', Icons.info),
  'tourism=picnic_site': ('Picnic area', Icons.table_restaurant),
  'tourism=hotel': ('Hotel', Icons.hotel),
  'tourism=motel': ('Motel', Icons.hotel),
  'tourism=hostel': ('Hostel', Icons.hotel),
  'tourism=guest_house': ('Guest house', Icons.bed),
  'tourism=apartment': ('Vacation rental', Icons.bed),
  'tourism=camp_site': ('Campground', Icons.cabin),
  'tourism=caravan_site': ('RV park', Icons.rv_hookup),
  'tourism=theme_park': ('Theme park', Icons.attractions),
  'tourism=zoo': ('Zoo', Icons.pets),
  'tourism=aquarium': ('Aquarium', Icons.water),
  // Leisure.
  'leisure=park': ('Park', Icons.park),
  'leisure=garden': ('Garden', Icons.local_florist),
  'leisure=nature_reserve': ('Nature reserve', Icons.forest),
  'leisure=playground': ('Playground', Icons.toys),
  'leisure=dog_park': ('Dog park', Icons.pets),
  'leisure=pitch': ('Sports field', Icons.sports_soccer),
  'leisure=sports_centre': ('Sports center', Icons.sports_basketball),
  'leisure=fitness_centre': ('Gym', Icons.fitness_center),
  'leisure=fitness_station': ('Outdoor gym', Icons.fitness_center),
  'leisure=swimming_pool': ('Swimming pool', Icons.pool),
  'leisure=stadium': ('Stadium', Icons.stadium),
  'leisure=golf_course': ('Golf course', Icons.golf_course),
  'leisure=miniature_golf': ('Mini golf', Icons.golf_course),
  'leisure=marina': ('Marina', Icons.sailing),
  'leisure=slipway': ('Boat launch', Icons.directions_boat),
  'leisure=beach_resort': ('Beach', Icons.beach_access),
  'leisure=ice_rink': ('Ice rink', Icons.ice_skating),
  'leisure=bowling_alley': ('Bowling alley', Icons.sports),
  'leisure=amusement_arcade': ('Arcade', Icons.sports_esports),
  'leisure=escape_game': ('Escape room', Icons.lock),
  'leisure=picnic_table': ('Picnic table', Icons.table_restaurant),
  'leisure=firepit': ('Fire pit', Icons.local_fire_department),
  'leisure=track': ('Track', Icons.directions_run),
  'leisure=common': ('Common', Icons.park),
  'leisure=water_park': ('Water park', Icons.pool),
  'leisure=sauna': ('Sauna', Icons.hot_tub),
  'leisure=dance': ('Dance hall', Icons.nightlife),
  // Historic.
  'historic=monument': ('Monument', Icons.account_balance),
  'historic=memorial': ('Memorial', Icons.account_balance),
  'historic=building': ('Historic building', Icons.account_balance),
  'historic=castle': ('Castle', Icons.castle),
  'historic=fort': ('Fort', Icons.fort),
  'historic=ruins': ('Ruins', Icons.account_balance),
  'historic=archaeological_site': (
    'Archaeological site',
    Icons.account_balance,
  ),
  'historic=ship': ('Historic ship', Icons.directions_boat),
  'historic=wayside_shrine': ('Shrine', Icons.church),
  'historic=district': ('Historic district', Icons.account_balance),
  'historic=heritage': ('Heritage site', Icons.account_balance),
  // Natural.
  'natural=peak': ('Peak', Icons.landscape),
  'natural=volcano': ('Volcano', Icons.landscape),
  'natural=saddle': ('Mountain pass', Icons.landscape),
  'natural=beach': ('Beach', Icons.beach_access),
  'natural=spring': ('Spring', Icons.water_drop),
  'natural=waterfall': ('Waterfall', Icons.water),
  'natural=cave_entrance': ('Cave', Icons.landscape),
  'natural=tree': ('Tree', Icons.park),
  'natural=rock': ('Rock', Icons.landscape),
  'natural=stone': ('Boulder', Icons.landscape),
  'natural=cliff': ('Cliff', Icons.landscape),
  'natural=glacier': ('Glacier', Icons.ac_unit),
  'natural=bay': ('Bay', Icons.water),
  'natural=wood': ('Woods', Icons.forest),
  // Work.
  'office=company': ('Office', Icons.business),
  'office=government': ('Government office', Icons.account_balance),
  'office=lawyer': ('Law office', Icons.gavel),
  'office=estate_agent': ('Real estate agent', Icons.home_work),
  'office=insurance': ('Insurance office', Icons.business),
  'office=accountant': ('Accountant', Icons.business),
  'office=coworking': ('Coworking space', Icons.work),
  'office=ngo': ('Nonprofit', Icons.volunteer_activism),
  'office=architect': ('Architect', Icons.architecture),
  'craft=brewery': ('Brewery', Icons.sports_bar),
  'craft=winery': ('Winery', Icons.wine_bar),
  'craft=distillery': ('Distillery', Icons.liquor),
  'craft=carpenter': ('Carpenter', Icons.carpenter),
  'craft=electrician': ('Electrician', Icons.electrical_services),
  'craft=plumber': ('Plumber', Icons.plumbing),
  'craft=shoemaker': ('Shoe repair', Icons.handyman),
  'craft=tailor': ('Tailor', Icons.checkroom),
  'craft=photographer': ('Photographer', Icons.photo_camera),
  'man_made=lighthouse': ('Lighthouse', Icons.lightbulb),
  'man_made=tower': ('Tower', Icons.cell_tower),
  'man_made=water_tower': ('Water tower', Icons.water),
  'man_made=pier': ('Pier', Icons.directions_boat),
  'man_made=bridge': ('Bridge', Icons.architecture),
  'man_made=windmill': ('Windmill', Icons.wind_power),
  'man_made=observatory': ('Observatory', Icons.visibility),
};
