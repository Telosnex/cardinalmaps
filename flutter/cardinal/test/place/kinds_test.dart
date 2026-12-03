import 'package:cardinal/place/kinds.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

import 'samples.dart';

/// WCAG's contrast ratio between two colors.
double _contrast(Color a, Color b) {
  final la = a.computeLuminance(), lb = b.computeLuminance();
  return (la > lb ? la + 0.05 : lb + 0.05) / (la > lb ? lb + 0.05 : la + 0.05);
}

void main() {
  group('placeKind', () {
    test(
      'names the samples by their top-level tags, sharpened by sub-tags',
      () {
        for (final (tags, label) in [
          (wayward, 'Restaurant'),
          (seattleArtMuseum, 'Art museum'),
          (mopop, 'Music museum'),
          (broadcastCoffee, 'Café'),
          (canon, 'Bar'),
          (beaconHill, 'Light rail station'),
          (kingStreet, 'Train station'),
          (toilets, 'Public toilets'),
          (volunteerPark, 'Park'),
          (fairmont, 'Hotel'),
          (waterTower, 'Observation tower'),
          (viewpoint, 'Viewpoint'),
          (queenAnneHill, 'Peak'),
          (bikeParking, 'Bike parking'),
          (longBrothers, 'Bookshop'),
          (cvs, 'Pharmacy'),
          (busStop, 'Trolleybus stop'),
          (drinkingWater, 'Drinking water'),
          (uwajimaya, 'Supermarket'),
          (zoomCare, 'Urgent care clinic'),
          (chevron, 'Gas station'),
          (mcGrawStatue, 'Statue'),
          (playground, 'Playground'),
          (supercharger, 'EV charging'),
          (boulevardParkLibrary, 'Library'),
        ]) {
          expect(placeKind(tags)?.label, label);
        }
      },
    );

    test('takes the first known key: healthcare before amenity', () {
      final kind = placeKind(cvs)!;
      expect((kind.key, kind.value), ('healthcare', 'pharmacy'));
      expect(kind.group, KindGroup.health);
      expect(kind.icon, Icons.local_pharmacy);
    });

    test('takes a stop from highway over public_transport', () {
      expect(placeKind(busStop)!.key, 'highway');
      expect(placeKind(busStop)!.group, KindGroup.transit);
    });

    test('a known value under a later key beats an unknown one first', () {
      final kind = placeKind({'highway': 'street_lamp', 'amenity': 'bench'});
      expect(kind!.label, 'Bench');
    });

    test("names a value the registry doesn't know from the value, in its key's "
        'color', () {
      final kind = placeKind({'amenity': 'hookah_lounge'})!;
      expect(kind.label, 'Hookah lounge');
      expect(kind.group, KindGroup.amenity);
      expect(placeKind({'shop': 'kitchen'})!.icon, Icons.storefront);
    });

    test('lets a weak tag lose to any other', () {
      expect(
        placeKind({'tourism': 'attraction', 'amenity': 'pub'})!.label,
        'Pub',
      );
      expect(placeKind({'tourism': 'attraction'})!.label, 'Attraction');
    });

    test('has no kind for yes, no, or no kind key at all', () {
      expect(placeKind({'building': 'yes'}), isNull);
      expect(placeKind({'amenity': 'yes'}), isNull);
      expect(placeKind({'shop': 'no'}), isNull);
      expect(placeKind(const {}), isNull);
      expect(kindGroup(const {}), KindGroup.other);
    });

    test('makes food vegan or vegetarian when that is all it serves', () {
      expect(
        placeKind({'amenity': 'cafe', 'diet:vegan': 'only'})!.label,
        'Vegan café',
      );
      expect(
        placeKind({'amenity': 'restaurant', 'diet:vegetarian': 'only'})!.label,
        'Vegetarian restaurant',
      );
      expect(
        placeKind({'amenity': 'restaurant', 'diet:vegan': 'yes'})!.label,
        'Restaurant',
      );
      // Not food: a vegan-only shop is still a shop.
      expect(
        placeKind({'shop': 'clothes', 'diet:vegan': 'only'})!.label,
        'Clothing store',
      );
    });

    test('uses the light rail icon for light rail stations', () {
      expect(placeKind(beaconHill)!.icon, Icons.tram);
      expect(placeKind(kingStreet)!.icon, Icons.train);
    });
  });

  group('colors', () {
    test('come from the top-level key', () {
      expect(kindGroupOfKey('amenity'), KindGroup.amenity);
      expect(kindGroupOfKey('shop'), KindGroup.shop);
      expect(kindGroupOfKey('tourism'), KindGroup.tourism);
      expect(kindGroupOfKey('leisure'), KindGroup.nature);
      expect(kindGroupOfKey('natural'), KindGroup.nature);
      expect(kindGroupOfKey('healthcare'), KindGroup.health);
      expect(kindGroupOfKey('railway'), KindGroup.transit);
      expect(kindGroupOfKey('highway'), KindGroup.transit);
      expect(kindGroupOfKey('public_transport'), KindGroup.transit);
      expect(kindGroupOfKey('historic'), KindGroup.historic);
      expect(kindGroupOfKey('craft'), KindGroup.work);
      expect(kindGroupOfKey('office'), KindGroup.work);
      expect(kindGroupOfKey('building'), KindGroup.other);
    });

    test('give every key a kind comes from a group of its own', () {
      for (final key in kindKeys) {
        expect(kindGroupOfKey(key), isNot(KindGroup.other), reason: key);
      }
    });

    test('pick the theme', () {
      expect(kindColor(wayward, Brightness.light), KindGroup.amenity.light);
      expect(kindColor(wayward, Brightness.dark), KindGroup.amenity.dark);
      expect(kindColor(const {}, Brightness.dark), KindGroup.other.dark);
    });

    test('carry what is drawn on them legibly in both themes', () {
      for (final group in KindGroup.values) {
        expect(
          _contrast(group.light, KindGroup.onLight),
          greaterThanOrEqualTo(4.5),
          reason: '$group light',
        );
        expect(
          _contrast(group.dark, KindGroup.onDark),
          greaterThanOrEqualTo(7),
          reason: '$group dark',
        );
        expect(group.onColor(Brightness.light), KindGroup.onLight);
        expect(group.onColor(Brightness.dark), KindGroup.onDark);
      }
    });
  });

  group('kindTitle', () {
    test('titles an unnamed place by its kind', () {
      expect(kindTitle(toilets), 'Public toilets');
      expect(kindTitle(viewpoint), 'Viewpoint');
      expect(kindTitle(playground), 'Playground');
    });

    test('is null for a named place, or one with no kind', () {
      expect(kindTitle(wayward), isNull);
      expect(kindTitle(const {'building': 'yes'}), isNull);
    });
  });

  group('kindLine', () {
    test('says what a named restaurant is and serves', () {
      expect(
        kindLine(wayward, named: true),
        'Restaurant · American, burgers, sandwiches',
      );
    });

    test('puts the pizza style first', () {
      expect(
        kindLine(windyCityPie, named: true),
        'Restaurant · Chicago-style pizza',
      );
    });

    test('keeps nationalities capitalized after the first', () {
      expect(
        kindLine({
          'amenity': 'restaurant',
          'cuisine': 'pizza;italian',
        }, named: true),
        'Restaurant · Pizza, Italian',
      );
    });

    test('for an unnamed place, says who runs it and which way it looks', () {
      expect(kindLine(toilets, named: false), 'Peer Seattle');
      expect(kindLine(viewpoint, named: false), 'Looks west-southwest');
      expect(kindLine(playground, named: false), 'Wedgwood Community Church');
    });

    test('is null when there is nothing to say', () {
      expect(kindLine(drinkingWater, named: false), isNull);
      expect(kindLine(const {}, named: true), isNull);
    });
  });

  group('compassPoint', () {
    test('reads degrees and abbreviations', () {
      expect(compassPoint('250')!.name, 'west-southwest');
      expect(compassPoint('250')!.abbreviation, 'WSW');
      expect(compassPoint('250')!.degrees, 250);
      expect(compassPoint('0')!.name, 'north');
      expect(compassPoint('359')!.name, 'north');
      expect(compassPoint('360')!.degrees, 0);
      expect(compassPoint('NE')!.degrees, 45);
      expect(compassPoint('wsw')!.name, 'west-southwest');
    });

    test('rejects ranges, words and out-of-range numbers', () {
      expect(compassPoint('90-180'), isNull);
      expect(compassPoint('forward'), isNull);
      expect(compassPoint('400'), isNull);
      expect(compassPoint(''), isNull);
      expect(compassPoint(null), isNull);
    });
  });

  test('humanizes values and splits lists', () {
    expect(humanizeTagValue('fast_food'), 'Fast food');
    expect(splitValues(' a; ;b '), ['a', 'b']);
    expect(splitValues(null), isEmpty);
    expect(cuisineLabels(wayward), [
      'American',
      'burgers',
      'sandwiches',
      'breakfast',
    ]);
  });
}
