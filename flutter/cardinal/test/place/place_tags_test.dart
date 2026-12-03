import 'package:cardinal/place/place_tags.dart';
import 'package:flutter_test/flutter_test.dart';

import 'samples.dart';

List<String> titles(Map<String, String> tags) => [
  for (final note in headsUpNotes(tags)) note.title,
];

List<String> labels(Map<String, String> tags) => [
  for (final fact in goodToKnow(tags)) fact.label,
];

Fact fact(Map<String, String> tags, String label) =>
    goodToKnow(tags).singleWhere((f) => f.label == label);

void main() {
  group('headsUpNotes', () {
    test('warns of what would stop a visit, before what changes it', () {
      final notes = headsUpNotes(windyCityPie);
      expect(
        [for (final n in notes) (n.level, n.title, n.detail)],
        [
          (NoteLevel.warn, 'Reservation required', null),
          (NoteLevel.info, 'Menu by QR code', 'No printed menu'),
          (NoteLevel.info, 'No tipping', 'No service charge'),
        ],
      );
    });

    test('says cards only when cash is out and cards are in', () {
      final note = headsUpNotes(wayward).single;
      expect(
        (note.level, note.title, note.detail),
        (NoteLevel.warn, 'Cards only', 'Cash isn’t accepted'),
      );
      expect(titles({'payment:cash': 'no'}), ['No cash']);
    });

    test('says who may come in', () {
      expect(titles(toilets), ['Customers only']);
      final private = headsUpNotes(playground).single;
      expect(
        (private.title, private.detail),
        ('Private', 'Not open to the public'),
      );
      expect(titles({'access': 'yes'}), isEmpty);
    });

    test('turns steps without a step-free way into one plain warning', () {
      final note = headsUpNotes(waterTower).single;
      expect(
        (note.level, note.title, note.detail),
        (NoteLevel.warn, '139 steps', 'No step-free access'),
      );
      expect(titles({'step_count': '139'}), isEmpty);
      expect(titles({'step_count': '1', 'wheelchair': 'no'}), ['1 step']);
    });

    test('notes a fee, with the charge, as admission where it is one', () {
      expect(titles(seattleArtMuseum), ['Admission fee']);
      final zigZagFee = headsUpNotes(zigZag).single;
      expect((zigZagFee.title, zigZagFee.detail), ('Fee', '21%'));
      expect(
        titles(supercharger),
        // Customers only, and charging costs money.
        ['Customers only', 'Fee'],
      );
    });

    test('has nothing to say about a sparse place', () {
      expect(headsUpNotes(elSombrero), isEmpty);
      expect(headsUpNotes(const {}), isEmpty);
    });
  });

  group('menuOf', () {
    test('reads diets, cuisines and drinks', () {
      final menu = menuOf(windyCityPie);
      expect(menu.diets, [
        (label: 'Vegan', availability: DietAvailability.yes),
        (label: 'Vegetarian', availability: DietAvailability.yes),
        (label: 'Gluten-free', availability: DietAvailability.no),
      ]);
      expect(menu.cuisines, ['Chicago-style pizza']);
      expect(menu.drinks, [
        'Beer',
        'Cider',
        'Cocktails',
        'Malört',
        'Whisky',
        'Wine',
      ]);
    });

    test('capitalizes each cuisine for a list of its own', () {
      expect(menuOf(wayward).cuisines, [
        'American',
        'Burgers',
        'Sandwiches',
        'Breakfast',
      ]);
    });

    test('lists cocktails once, from either tag', () {
      expect(menuOf(canon).drinks, ['Cocktails', 'Beer', 'Cider', 'Whisky']);
      expect(menuOf(zigZag).drinks, ['Cocktails', 'Mocktails']);
    });

    test('leaves out diets it cannot read, and non-vegetarian', () {
      expect(menuOf(wayward).diets.map((d) => d.label), [
        'Vegan',
        'Vegetarian',
        'Gluten-free',
      ]);
      expect(menuOf({'diet:vegan': 'maybe'}).diets, isEmpty);
      expect(menuOf({'diet:halal': 'only', 'diet:kosher': 'limited'}).diets, [
        (label: 'Halal', availability: DietAvailability.only),
        (label: 'Kosher', availability: DietAvailability.limited),
      ]);
    });

    test('is empty when nothing is tagged', () {
      expect(menuOf(elSombrero).isEmpty, isTrue);
      expect(menuOf(elSombrero), const Menu());
    });
  });

  group('goodToKnow', () {
    test("lists a well-mapped restaurant's facts in order", () {
      expect(labels(wayward), [
        'Wheelchair accessible',
        'Accessible toilet',
        'Changing table',
        'No high chairs',
        'No reservations',
        'Wi‑Fi for customers',
        'LGBTQ+ welcome',
      ]);
      expect(fact(wayward, 'LGBTQ+ welcome').detail, 'Signposted');
      expect(fact(wayward, 'No high chairs').state, FactState.no);
    });

    test('gives Wi‑Fi its terms and network', () {
      expect(
        fact(broadcastCoffee, 'Wi‑Fi for customers').detail,
        'Two hour access windows.',
      );
      final library = fact(boulevardParkLibrary, 'Free Wi‑Fi');
      expect(library.detail, 'kcls.org Wireless');
      expect(labels({'internet_access': 'terminal'}), ['Internet terminals']);
      expect(labels({'internet_access': 'yes'}), ['Internet access']);
      expect(labels({'internet_access': 'no'}), isEmpty);
    });

    test("lists a library's services", () {
      expect(labels(boulevardParkLibrary), [
        'Public computers',
        'Printing',
        'Copying',
        'Scanning',
        'Fax',
        'Free Wi‑Fi',
      ]);
    });

    test('says what matters at a stop, including no tactile paving', () {
      expect(labels(busStop), [
        'Wheelchair accessible',
        'Shelter',
        'Bench',
        'Lit at night',
        'Real-time departures board',
        'No tactile paving',
      ]);
    });

    test('says what matters at the toilets, and that one has no changing '
        'table', () {
      expect(labels(toilets), [
        'Free',
        'Wheelchair accessible',
        'No changing table',
        'Flush toilets',
        'Handwashing',
      ]);
      // Elsewhere, no changing table goes unsaid.
      expect(labels({'amenity': 'cafe', 'changing_table': 'no'}), isEmpty);
    });

    test('says toilets are for customers once', () {
      expect(labels(broadcastCoffee), [
        'Toilets for customers',
        'Outdoor seating',
        'Laptop friendly',
        'Air conditioning',
        'Dogs welcome',
        'Wi‑Fi for customers',
      ]);
      expect(labels({'toilets': 'yes'}), ['Toilets']);
      expect(labels({'toilets': 'yes', 'unisex': 'yes'}), [
        'Toilets',
        'All-gender toilets',
      ]);
    });

    test('leaves wheelchair=no to the steps warning', () {
      expect(labels(waterTower), ['Free']);
      expect(labels(supercharger), [
        'Not wheelchair accessible',
        'No reservations',
        'Not covered',
      ]);
    });

    test('says only the noes that change a decision', () {
      expect(
        labels({
          'outdoor_seating': 'no',
          'toilets': 'no',
          'takeaway': 'no',
          'delivery': 'no',
          'laptop': 'no',
          'air_conditioning': 'no',
          'lit': 'no',
          'bench': 'no',
        }),
        isEmpty,
      );
      expect(labels(canon), [
        'Partly wheelchair accessible',
        'Takes reservations',
        'No dogs',
      ]);
      expect(
        fact(canon, 'Partly wheelchair accessible').state,
        FactState.partly,
      );
      expect(labels({'shelter': 'no', 'covered': 'no'}), [
        'No shelter',
        'Not covered',
      ]);
    });

    test('says live music, with its genre', () {
      expect(labels(zigZag), ['Outdoor seating', 'Live jazz']);
      expect(labels({'live_music': 'yes'}), ['Live music']);
    });

    test('reads the rest of the samples', () {
      expect(labels(drinkingWater), [
        'Free',
        'Wheelchair accessible',
        'Bottle refill',
        'Bubbler',
      ]);
      expect(labels(chevron), ['Air for tires']);
      expect(labels(cvs), ['Wheelchair accessible', 'Fills prescriptions']);
      expect(labels(uwajimaya), ['Organic selection']);
      expect(labels(discoveryPark), ['Dogs on leash']);
      expect(labels(bikeParking), ['Not covered']);
      expect(labels(elSombrero), isEmpty);
    });
  });

  group('paymentMethods', () {
    test('lists the common ones in a fixed order, each once', () {
      expect(paymentMethods(windyCityPie), [
        'Cash',
        'Cards',
        'Apple Pay',
        'Google Pay',
      ]);
      expect(paymentMethods(uwajimaya), [
        'Cash',
        'Credit cards',
        'Apple Pay',
        'Google Pay',
        'Visa',
        'Mastercard',
      ]);
      expect(paymentMethods(supercharger), ['Tesla app']);
    });

    test('lists others after, as words, and leaves out noes', () {
      expect(
        paymentMethods({
          'payment:coins': 'yes',
          'payment:cash': 'no',
          'payment:ebt': 'yes',
        }),
        ['EBT', 'Coins'],
      );
      expect(paymentMethods(elSombrero), isEmpty);
    });
  });

  group('detailsOf', () {
    List<(String, String)> rows(Map<String, String> tags) => [
      for (final d in detailsOf(tags)) (d.label, d.value),
    ];

    test("reads an artwork's details", () {
      expect(rows(mcGrawStatue), [
        ('Artist', 'Richard Brooks'),
        ('Material', 'Bronze'),
        ('Made', '1912'),
      ]);
    });

    test("reads a hotel's, leaving the brand to the name when it's in it", () {
      expect(rows(fairmont), [
        ('Opened', '1924'),
        ('Rooms', '450'),
        ('Brand', 'Fairmont'),
        ('Elevation', '50 m'),
      ]);
    });

    test("reads a station's networks as a list", () {
      expect(rows(kingStreet), [
        ('Run by', 'Seattle Department of Transportation'),
        ('Network', 'Amtrak, Sound Transit'),
        ('Also called', 'Seattle Amtrak Station'),
      ]);
    });

    test('calls a stop number a stop number, and skips a network that is the '
        'operator', () {
      expect(rows(busStop), [
        ('Run by', 'King County Metro'),
        ('Stop number', '10001'),
      ]);
      expect(rows(beaconHill), [('Run by', 'Sound Transit'), ('Number', '56')]);
    });

    test('gives lengths in meters, to show in the reader’s units', () {
      final height = detailsOf(waterTower)
          .singleWhere((d) => d.kind == DetailKind.height);
      expect((height.value, height.meters), ('23 m', 23.0));
      expect(rows(waterTower), [
        ('Run by', 'Seattle Department of Parks and Recreation'),
        ('Height', '23 m'),
        ('Steps', '139'),
      ]);
      expect(rows({'height': '75 ft'}), isEmpty);
      expect(rows({'ele': '133.5 m'}), [('Elevation', '133.5 m')]);
    });

    test('reads the rest of the samples', () {
      expect(rows(mopop), [
        ('Opened', '2000'),
        ('Elevation', '35 m'),
        ('Formerly', 'EMP Museum'),
      ]);
      expect(rows(supercharger), [
        ('Opened', '2021'),
        // The brand is its name.
        ('Run by', 'Tesla'),
        ('Network', 'Supercharger'),
        ('Elevation', '85 m'),
        ('Charging spaces', '16'),
      ]);
      expect(rows(bikeParking), [('Capacity', '6')]);
      expect(rows(playground), [
        ('Run by', 'Wedgwood Community Church'),
        ('Surface', 'Woodchips'),
      ]);
      expect(rows(zigZag), [
        ('Opened', '1999'),
        ('Also called', 'Zig Zag Cafe'),
      ]);
    });

    test('leaves out values that do not read as their kind', () {
      expect(
        rows({'start_date': 'C19', 'rooms': 'many', 'capacity': '~20'}),
        isEmpty,
      );
      expect(rows({'start_date': '2011-09-13'}), [('Opened', '2011')]);
    });
  });

  group('sparselyMapped', () {
    test('a name and a kind alone is sparse', () {
      expect(sparselyMapped(elSombrero), isTrue);
      expect(sparselyMapped(viewpoint), isTrue);
    });

    test('a well-mapped place is not', () {
      expect(sparselyMapped(wayward), isFalse);
      expect(sparselyMapped(seattleArtMuseum), isFalse);
    });

    test('one thing known is still sparse; two is not', () {
      const hours = {'amenity': 'cafe', 'opening_hours': '08:00-16:00'};
      expect(sparselyMapped(hours), isTrue);
      expect(sparselyMapped({...hours, 'wheelchair': 'yes'}), isFalse);
    });
  });
}
