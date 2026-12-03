import 'package:cardinal/place/kind_modules.dart';
import 'package:cardinal/place/place_links.dart';
import 'package:cardinal/store/store.dart';
import 'package:flutter_test/flutter_test.dart';

import 'samples.dart';

List<(LinkKind, String, String, String)> links(Map<String, String> tags) => [
  for (final l in contactLinks(tags)) (l.kind, l.label, l.display, '${l.uri}'),
];

void main() {
  group('contactLinks', () {
    test("lists a restaurant's phone, website, email and socials", () {
      expect(links(wayward), [
        (LinkKind.phone, 'Call', '(206) 524-0204', 'tel:+12065240204'),
        (
          LinkKind.website,
          'Website',
          'thewaywardcafe.com',
          'https://thewaywardcafe.com/',
        ),
        (
          LinkKind.email,
          'Email',
          'waywardcafe@gmail.com',
          'mailto:waywardcafe@gmail.com',
        ),
        (
          LinkKind.social,
          'Facebook',
          'WaywardCafe',
          'https://www.facebook.com/WaywardCafe/',
        ),
        (
          LinkKind.social,
          'Instagram',
          'thewaywardcafe_',
          'https://www.instagram.com/thewaywardcafe_/',
        ),
      ]);
    });

    test('links social handles where the network is known', () {
      expect(links(broadcastCoffee), [
        (
          LinkKind.website,
          'Website',
          'broadcastcoffeeroasters.com',
          'https://www.broadcastcoffeeroasters.com/',
        ),
        (
          LinkKind.orders,
          'Order online',
          'broadcastcoffeeroasters.com',
          'https://broadcastcoffeeroasters.com/collections/frontpage',
        ),
        (
          LinkKind.social,
          'Instagram',
          '@broadcastcoffee',
          'https://www.instagram.com/broadcastcoffee',
        ),
        (
          LinkKind.social,
          'Yelp',
          '@broadcast-coffee-roasters-seattle',
          'https://www.yelp.com/biz/broadcast-coffee-roasters-seattle',
        ),
      ]);
      expect(
        links(mopop).where((l) => l.$1 == LinkKind.social).map((l) => l.$4),
        [
          'https://www.facebook.com/MoPOPSeattle',
          'https://www.instagram.com/mopopseattle',
          'https://x.com/mopop',
        ],
      );
    });

    test('names every social account, and its reservation link', () {
      final canonLinks = links(canon);
      expect(canonLinks.map((l) => l.$2), [
        'Website',
        'Reserve',
        'Email',
        'Facebook',
        'Instagram',
        'Threads',
        'TikTok',
        'Tripadvisor',
      ]);
    });

    test("leaves out a handle it can't link, and links a URL for any "
        'network', () {
      expect(links({'contact:tripadvisor': 'canon-seattle'}), isEmpty);
      expect(links({'contact:myspace': 'https://myspace.com/canon'}), [
        (LinkKind.social, 'Myspace', 'canon', 'https://myspace.com/canon'),
      ]);
      expect(links({'contact:myspace': 'canon'}), isEmpty);
    });

    test('reads Mastodon handles and several phone numbers', () {
      expect(
        links({'contact:mastodon': '@cafe@example.social'}).single.$4,
        'https://example.social/@cafe',
      );
      expect(
        links({'phone': '+1 206 555 0100;+44 20 7946 0000'})
            .map((l) => (l.$3, l.$4)),
        [
          ('(206) 555-0100', 'tel:+12065550100'),
          ('+44 20 7946 0000', 'tel:+442079460000'),
        ],
      );
    });

    test('adds a scheme to a bare website, and drops what is not one', () {
      expect(
        links({'website': 'example.com/menu'}).single.$4,
        'https://example.com/menu',
      );
      expect(links({'website': 'not a website'}), isEmpty);
      expect(links({'website': 'ftp://example.com'}), isEmpty);
      expect(links({'email': 'nobody'}), isEmpty);
    });

    test('lists each address once', () {
      expect(
        links({
          'website': 'https://example.com',
          'contact:website': 'https://example.com',
        }).length,
        1,
      );
    });

    test('is empty for a sparse place', () {
      expect(contactLinks(elSombrero), isEmpty);
    });
  });

  group('wiki', () {
    test('links the Wikipedia article, with its language', () {
      final article = wikipediaArticle(volunteerPark)!;
      expect(article.language, 'en');
      expect(article.title, 'Volunteer Park (Seattle)');
      expect(
        '${article.uri}',
        'https://en.wikipedia.org/wiki/Volunteer_Park_(Seattle)',
      );
      expect(wikipediaArticle({'wikipedia': 'Volunteer Park'}), isNull);
      expect(wikipediaArticle(elSombrero), isNull);
    });

    test('links the Wikidata item', () {
      final item = wikidataItem(seattleArtMuseum)!;
      expect(item.id, 'Q1816301');
      expect('${item.uri}', 'https://www.wikidata.org/wiki/Q1816301');
      expect(wikidataItem({'wikidata': 'Q1;Q2'}), isNull);
    });
  });

  group('OSM element', () {
    const park = Place(
      id: 'osm:way/13800188',
      kind: 'poi',
      version: 21,
      center: LngLat(-122.315, 47.63),
      tags: {'leisure': 'park', 'name': 'Volunteer Park'},
    );

    test('comes from an osm: ID, with the version', () {
      final element = osmElementOf(park)!;
      expect(element, const OsmElement(OsmType.way, 13800188, version: 21));
      expect(
        '${element.browseUri}',
        'https://www.openstreetmap.org/way/13800188',
      );
      expect(
        '${element.editUri}',
        'https://www.openstreetmap.org/edit?way=13800188',
      );
    });

    test('comes from what the geocoder sent, for any ID', () {
      const pin = Place(
        id: 'poi:97175',
        kind: 'poi',
        version: 44,
        center: LngLat(0, 0),
        osm: OsmElement(OsmType.node, 7),
      );
      expect(osmElementOf(pin), const OsmElement(OsmType.node, 7, version: 44));
    });

    test("isn't known for other IDs", () {
      for (final id in ['poi:123', 'wof:85', 'local:4', 'osm:area/1']) {
        expect(
          osmElementOf(Place(id: id, kind: 'poi', center: const LngLat(0, 0))),
          isNull,
        );
      }
    });

    test('leaves a note at any place', () {
      expect(
        '${osmNoteUri(park)}',
        'https://www.openstreetmap.org/note/new#map=19/47.630000/-122.315000',
      );
    });

    test('lists all tags by key', () {
      expect(allTags(park).map((e) => e.key), ['leisure', 'name']);
    });
  });

  group('kind modules', () {
    test("reads a charging station's sockets", () {
      expect(chargingSockets(supercharger), [
        const ChargingSocket(
          type: 'nacs',
          label: 'NACS',
          count: 16,
          outputKw: 250,
        ),
      ]);
      expect(
        chargingSockets({
          'socket:type1_combo': '2',
          'socket:type1_combo:output': '62.5 kW',
          'socket:type1': 'yes',
          'socket:type1:output': '7200 W',
          'socket:chademo': '0',
          'socket:schuko': 'some',
        }),
        [
          const ChargingSocket(type: 'type1', label: 'J1772', outputKw: 7.2),
          const ChargingSocket(
            type: 'type1_combo',
            label: 'CCS1',
            count: 2,
            outputKw: 62.5,
          ),
        ],
      );
      expect(kilowatts('22 kVA'), isNull);
      expect(kilowatts('11kw'), 11);
    });

    test("lists a gas station's fuels, octanes in order", () {
      expect(fuels(chevron), ['Regular 87', 'Premium 92', '95', 'Diesel']);
      expect(fuels({'fuel:e85': 'yes', 'fuel:lpg': 'no'}), ['E85']);
    });

    test("reads a viewpoint's direction", () {
      final view = viewDirection(viewpoint)!;
      expect(
        (view.degrees, view.name, view.abbreviation),
        (250.0, 'west-southwest', 'WSW'),
      );
      expect(viewDirection({'direction': '0-90'}), isNull);
    });
  });
}
