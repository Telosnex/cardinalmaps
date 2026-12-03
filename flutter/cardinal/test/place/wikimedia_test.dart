import 'dart:async';
import 'dart:convert';
import 'dart:ui' show Locale;

import 'package:cardinal/place/wiki_facts.dart';
import 'package:cardinal/place/wikimedia.dart';
import 'package:cardinal/units.dart';
import 'package:cardinal/user_agent.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';

/// A statement with [value] (a `datavalue`), as `wbgetentities` gives one.
Map<String, Object?> _statement(
  Map<String, Object?> value, {
  String rank = 'normal',
  Map<String, Object?>? qualifiers,
}) => {
  'mainsnak': {'snaktype': 'value', 'datavalue': value},
  'type': 'statement',
  'rank': rank,
  'qualifiers': ?qualifiers,
};

Map<String, Object?> _item(String id) => {
  'value': {'entity-type': 'item', 'numeric-id': 1, 'id': id},
  'type': 'wikibase-entityid',
};

Map<String, Object?> _time(String time, int precision) => {
  'value': {
    'time': time,
    'timezone': 0,
    'before': 0,
    'after': 0,
    'precision': precision,
    'calendarmodel': 'http://www.wikidata.org/entity/Q1985727',
  },
  'type': 'time',
};

Map<String, Object?> _quantity(String amount, String unit) => {
  'value': {'amount': amount, 'unit': unit},
  'type': 'quantity',
};

Map<String, Object?> _string(String value) => {
  'value': value,
  'type': 'string',
};

const _metre = 'http://www.wikidata.org/entity/Q11573';
const _foot = 'http://www.wikidata.org/entity/Q3710';

/// The Seattle Art Museum's entity, cut down: sitelinks in English and German (the
/// German title differs, to tell them apart), and claims of the curated properties
/// and others.
Map<String, Object?> _samEntity({Map<String, Object?>? sitelinks}) => {
  'type': 'item',
  'id': 'Q1816301',
  'sitelinks':
      sitelinks ??
      {
        'enwiki': {
          'site': 'enwiki',
          'title': 'Seattle Art Museum',
          'badges': <String>[],
        },
        'dewiki': {
          'site': 'dewiki',
          'title': 'Seattle Art Museum (Museum)',
          'badges': <String>[],
        },
      },
  'claims': {
    // Instance of: not curated.
    'P31': [_statement(_item('Q207694'))],
    // Image: never read.
    'P18': [_statement(_string('Seattle Art Museum 01.jpg'))],
    'P571': [_statement(_time('+1933-00-00T00:00:00Z', 9))],
    'P84': [
      _statement(_item('Q7349386')),
      _statement(_item('Q4733016')),
      // Deprecated: left out.
      _statement(_item('Q999'), rank: 'deprecated'),
    ],
    'P1174': [
      _statement(
        _quantity('+600000', '1'),
        qualifiers: {
          'P585': [
            {
              'snaktype': 'value',
              'datavalue': _time('+2018-00-00T00:00:00Z', 9),
            },
          ],
        },
      ),
      _statement(
        _quantity('+750000', '1'),
        qualifiers: {
          'P585': [
            {
              'snaktype': 'value',
              'datavalue': _time('+2019-00-00T00:00:00Z', 9),
            },
          ],
        },
      ),
      _statement(_quantity('+1', '1')),
    ],
    'P856': [_statement(_string('https://www.seattleartmuseum.org/'))],
  },
};

Map<String, Object?> _entities(Map<String, Object?> entity) => {
  'entities': {entity['id'] as String: entity},
  'success': 1,
};

Map<String, Object?> _summary(String title, String extract, {String? type}) => {
  'type': type ?? 'standard',
  'title': title,
  'displaytitle': title,
  'lang': 'en',
  'dir': 'ltr',
  'extract': extract,
  'content_urls': {
    'desktop': {
      'page': 'https://en.wikipedia.org/wiki/${title.replaceAll(' ', '_')}',
    },
    'mobile': {
      'page': 'https://en.m.wikipedia.org/wiki/${title.replaceAll(' ', '_')}',
    },
  },
};

const _samText =
    'The Seattle Art Museum (SAM) is an art museum in downtown Seattle.';

/// A server that answers by [answer], recording each request.
class _Server {
  _Server(this.answer);

  final FutureOr<http.Response> Function(http.Request request) answer;
  final requests = <http.Request>[];

  late final client = MockClient((request) async {
    requests.add(request);
    return answer(request);
  });

  List<Uri> get uris => [for (final r in requests) r.url];
}

http.Response _json(Object json, [int status = 200]) => http.Response.bytes(
  utf8.encode(jsonEncode(json)),
  status,
  headers: {'content-type': 'application/json; charset=utf-8'},
);

WikiQuery _query({
  String? wikidata,
  String? wikipedia,
  List<Locale> device = const [Locale('en', 'US')],
}) => WikiQuery.fromTags({
  'wikidata': ?wikidata,
  'wikipedia': ?wikipedia,
}, device: device)!;

void main() {
  setUp(() => debugUserAgent = 'Cardinal/0.2.0+2');
  tearDown(() => debugUserAgent = null);

  group('languages', () {
    test("the device's, then the tag's, then English, each once", () {
      expect(wikiLanguages(const [Locale('de', 'DE'), Locale('en', 'US')]), [
        'de',
        'en',
      ]);
      expect(wikiLanguages(const [Locale('fr')], tagged: 'en'), ['fr', 'en']);
      expect(wikiLanguages(const [Locale('fr')], tagged: 'sv'), [
        'fr',
        'sv',
        'en',
      ]);
      expect(wikiLanguages(const []), ['en']);
    });

    test("device codes become Wikipedia's", () {
      expect(wikiLanguages(const [Locale('nb', 'NO')]), ['no', 'en']);
      expect(wikiLanguages(const [Locale('fil')]), ['tl', 'en']);
      expect(wikiLanguages(const [Locale('iw')]), ['he', 'en']);
      // Not a language: left out.
      expect(wikiLanguages(const [Locale('und')]), ['en']);
      expect(wikiLanguages(const [Locale('1x')]), ['en']);
    });

    test('site IDs', () {
      expect(wikiSite('en'), 'enwiki');
      expect(wikiSite('zh-yue'), 'zh_yuewiki');
      expect(wikiSite('be-tarask'), 'be_x_oldwiki');
    });

    test('a query needs one of the tags', () {
      expect(
        WikiQuery.fromTags({'name': 'X'}, device: const [Locale('en')]),
        isNull,
      );
      expect(
        WikiQuery.fromTags(
          {'wikidata': 'not an id'},
          device: const [Locale('en')],
        ),
        isNull,
      );
      final query = _query(
        wikipedia: 'sv:Stockholms slott',
        device: const [Locale('de')],
      );
      expect(query.languages, ['de', 'sv', 'en']);
      expect(query.wikidata, isNull);
    });
  });

  group('about', () {
    test('by Wikidata alone: the entity, then the article in the reader\'s '
        'language, each with the app\'s User-Agent', () async {
      final server = _Server((request) {
        if (request.url.host == 'www.wikidata.org') {
          return _json(_entities(_samEntity()));
        }
        return _json(_summary('Seattle Art Museum (Museum)', 'Ein Museum.'));
      });
      final wikimedia = HttpWikimedia(client: server.client);
      final about = await wikimedia.about(
        _query(wikidata: 'Q1816301', device: const [Locale('de', 'DE')]),
      );
      expect(server.uris, [
        Uri.parse(
          'https://www.wikidata.org/w/api.php?action=wbgetentities&format=json'
          '&formatversion=2&props=sitelinks%7Cclaims&sitefilter=dewiki%7Cenwiki'
          '&ids=Q1816301',
        ),
        Uri.parse(
          'https://de.wikipedia.org/api/rest_v1/page/summary/'
          'Seattle_Art_Museum_(Museum)',
        ),
      ]);
      for (final request in server.requests) {
        expect(request.headers['user-agent'], 'Cardinal/0.2.0+2');
        expect(request.method, 'GET');
      }
      expect(about.summary!.text, 'Ein Museum.');
      expect(about.summary!.language, 'de');
      expect(about.facts!.id, 'Q1816301');
      expect(about.isEmpty, isFalse);
    });

    test('falls back to the tag\'s language, then English', () async {
      final server = _Server((request) {
        if (request.url.host == 'www.wikidata.org') {
          return _json(_entities(_samEntity()));
        }
        return _json(_summary('Seattle Art Museum', _samText));
      });
      final wikimedia = HttpWikimedia(client: server.client);
      // No French article: English, the tag's.
      final about = await wikimedia.about(
        _query(
          wikidata: 'Q1816301',
          wikipedia: 'en:Seattle Art Museum',
          device: const [Locale('fr', 'FR')],
        ),
      );
      expect(server.uris.last.host, 'en.wikipedia.org');
      expect(about.summary!.text, _samText);
      expect(
        about.summary!.uri,
        Uri.parse('https://en.wikipedia.org/wiki/Seattle_Art_Museum'),
      );
      // English without a tag at all.
      server.requests.clear();
      await HttpWikimedia(client: server.client)
          .about(_query(wikidata: 'Q1816301', device: const [Locale('ja')]));
      expect(
        server.uris.last,
        Uri.parse(
          'https://en.wikipedia.org/api/rest_v1/page/summary/Seattle_Art_Museum',
        ),
      );
    });

    test('the tag\'s article in the reader\'s language is asked for alongside '
        'the entity, by its own title', () async {
      final entity = Completer<http.Response>();
      final server = _Server((request) {
        if (request.url.host == 'www.wikidata.org') return entity.future;
        return _json(_summary('Seattle Art Museum', _samText));
      });
      final wikimedia = HttpWikimedia(client: server.client);
      final about = wikimedia.about(
        _query(
          wikidata: 'Q1816301',
          wikipedia: 'en:Seattle Art Museum',
          device: const [Locale('en', 'US')],
        ),
      );
      await pumpEventQueue();
      // Both are out before the entity answers.
      expect(server.uris.map((u) => u.host), [
        'en.wikipedia.org',
        'www.wikidata.org',
      ]);
      entity.complete(
        _json(
          _entities(
            _samEntity(
              sitelinks: {
                'enwiki': {'site': 'enwiki', 'title': 'Something else'},
              },
            ),
          ),
        ),
      );
      expect((await about).summary!.title, 'Seattle Art Museum');
      expect(server.requests, hasLength(2));
    });

    test('by a wikipedia tag alone: the entity by its sitelink', () async {
      final server = _Server((request) {
        if (request.url.host == 'www.wikidata.org') {
          return _json(_entities(_samEntity()));
        }
        return _json(_summary('Seattle Art Museum', _samText));
      });
      await HttpWikimedia(client: server.client)
          .about(_query(wikipedia: 'en:Seattle Art Museum'));
      final entity = server.uris.firstWhere(
        (u) => u.host == 'www.wikidata.org',
      );
      expect(entity.queryParameters, {
        'action': 'wbgetentities',
        'format': 'json',
        'formatversion': '2',
        'props': 'sitelinks|claims',
        'sitefilter': 'enwiki',
        'sites': 'enwiki',
        'titles': 'Seattle Art Museum',
        'normalize': '1',
      });
    });

    test('an article no entity links: the summary alone', () async {
      final server = _Server((request) {
        if (request.url.host == 'www.wikidata.org') {
          return _json({
            'entities': {
              '-1': {'site': 'enwiki', 'title': 'Canon (bar)', 'missing': true},
            },
            'success': 1,
          });
        }
        return _json(_summary('Canon (bar)', 'A cocktail bar.'));
      });
      final about = await HttpWikimedia(client: server.client)
          .about(_query(wikipedia: 'en:Canon (bar)'));
      expect(about.summary!.text, 'A cocktail bar.');
      expect(about.facts, isNull);
      // The title's own characters, escaped in its path segment.
      expect(
        server.uris.firstWhere((u) => u.host == 'en.wikipedia.org').toString(),
        'https://en.wikipedia.org/api/rest_v1/page/summary/Canon_(bar)',
      );
    });

    test('titles with slashes stay one segment', () async {
      final server = _Server((request) => _json(_summary('AC/DC', 'A band.')));
      final wikimedia = HttpWikimedia(client: server.client);
      await wikimedia.about(_query(wikipedia: 'en:AC/DC'));
      expect(
        server.uris.firstWhere((u) => u.host == 'en.wikipedia.org').path,
        '/api/rest_v1/page/summary/AC%2FDC',
      );
    });

    test(
      'no summary for a disambiguation page, an empty one, or none',
      () async {
        for (final answer in [
          _json(
            _summary(
              'Mercury',
              'Mercury may refer to:',
              type: 'disambiguation',
            ),
          ),
          _json(_summary('Mercury', '  ')),
          _json({'type': 'not found'}, 404),
        ]) {
          final server = _Server((request) {
            if (request.url.host == 'www.wikidata.org') {
              return _json(_entities(_samEntity()));
            }
            return answer;
          });
          final about = await HttpWikimedia(client: server.client)
              .about(_query(wikidata: 'Q1816301'));
          expect(about.summary, isNull);
          expect(about.facts, isNotNull);
        }
      },
    );

    test('a missing entity is nothing, not a failure', () async {
      final server = _Server(
        (request) => _json({
          'error': {'code': 'no-such-entity', 'info': 'Could not find'},
        }),
      );
      final wikimedia = HttpWikimedia(client: server.client);
      final about = await wikimedia.about(_query(wikidata: 'Q404'));
      expect(about.isEmpty, isTrue);
      expect(wikimedia.cached(_query(wikidata: 'Q404')), isNotNull);
    });

    test('kept for the session, and shared while under way', () async {
      final server = _Server((request) {
        if (request.url.host == 'www.wikidata.org') {
          return _json(_entities(_samEntity()));
        }
        return _json(_summary('Seattle Art Museum', _samText));
      });
      final wikimedia = HttpWikimedia(client: server.client);
      final query = _query(wikidata: 'Q1816301');
      expect(wikimedia.cached(query), isNull);
      final first = wikimedia.about(query);
      final second = wikimedia.about(_query(wikidata: 'Q1816301'));
      await Future.wait([first, second]);
      expect(server.requests, hasLength(2));
      expect(wikimedia.cached(query)!.summary!.text, _samText);
      await wikimedia.about(query);
      expect(server.requests, hasLength(2));
    });

    test('what came of a lookup half failed is shown, not kept', () async {
      var fail = true;
      final server = _Server((request) {
        if (request.url.host == 'www.wikidata.org') {
          return fail
              ? http.Response('busy', 503)
              : _json(_entities(_samEntity()));
        }
        return _json(_summary('Seattle Art Museum', _samText));
      });
      final wikimedia = HttpWikimedia(client: server.client);
      final query = _query(
        wikidata: 'Q1816301',
        wikipedia: 'en:Seattle Art Museum',
      );
      final about = await wikimedia.about(query);
      expect(about.summary!.text, _samText);
      expect(about.facts, isNull);
      expect(wikimedia.cached(query), isNull);
      // Asked again the next time.
      fail = false;
      expect((await wikimedia.about(query)).facts, isNotNull);
      expect(wikimedia.cached(query), isNotNull);
    });

    test('throws if nothing came, and keeps nothing', () async {
      final server = _Server((request) => http.Response('down', 500));
      final wikimedia = HttpWikimedia(client: server.client);
      final query = _query(wikidata: 'Q1816301');
      await expectLater(
        wikimedia.about(query),
        throwsA(isA<WikimediaException>()),
      );
      expect(wikimedia.cached(query), isNull);
    });

    test('times out', () async {
      final server = _Server((request) => Completer<http.Response>().future);
      final wikimedia = HttpWikimedia(
        client: server.client,
        timeout: const Duration(milliseconds: 10),
      );
      await expectLater(
        wikimedia.about(_query(wikidata: 'Q1816301')),
        throwsA(isA<TimeoutException>()),
      );
    });

    test('carries only the ID, the title and the languages', () async {
      final server = _Server((request) {
        if (request.url.host == 'www.wikidata.org') {
          return _json(_entities(_samEntity()));
        }
        return _json(_summary('Seattle Art Museum', _samText));
      });
      await HttpWikimedia(
        client: server.client,
      ).about(_query(wikidata: 'Q1816301', wikipedia: 'en:Seattle Art Museum'));
      for (final request in server.requests) {
        expect(
          request.url.queryParameters.keys.toSet().difference({
            'action',
            'format',
            'formatversion',
            'props',
            'sitefilter',
            'ids',
          }),
          isEmpty,
        );
        expect(request.headers.keys.map((k) => k.toLowerCase()), [
          'user-agent',
        ]);
      }
    });
  });

  group('labels', () {
    test('in the first language each has, then the neutral one', () async {
      final server = _Server(
        (request) => _json({
          'entities': {
            'Q7349386': {
              'id': 'Q7349386',
              'labels': {
                'de': {'language': 'de', 'value': 'Robert Venturi'},
              },
            },
            'Q4733016': {
              'id': 'Q4733016',
              'labels': {
                'de': {
                  'language': 'en',
                  'for-language': 'de',
                  'value': 'Allied Works',
                },
              },
            },
            'Q5': {
              'id': 'Q5',
              'labels': {
                'mul': {'language': 'mul', 'value': 'Neutral'},
              },
            },
            'Q6': {'id': 'Q6', 'labels': <String, Object?>{}},
          },
        }),
      );
      final wikimedia = HttpWikimedia(client: server.client);
      final ids = {'Q7349386', 'Q4733016', 'Q5', 'Q6'};
      final labels = await wikimedia.labels(ids, const ['de', 'en']);
      expect(labels, {
        'Q7349386': 'Robert Venturi',
        'Q4733016': 'Allied Works',
        'Q5': 'Neutral',
      });
      expect(server.uris.single.queryParameters, {
        'action': 'wbgetentities',
        'format': 'json',
        'formatversion': '2',
        'props': 'labels',
        'ids': 'Q7349386|Q4733016|Q5|Q6',
        'languages': 'de|en|mul',
        'languagefallback': '1',
      });
      // Kept, those without one too.
      expect(await wikimedia.labels(ids, const ['de', 'en']), labels);
      expect(server.requests, hasLength(1));
    });

    test('fifty to a request', () async {
      final server = _Server(
        (request) => _json({
          'entities': {
            for (final id in request.url.queryParameters['ids']!.split('|'))
              id: {
                'id': id,
                'labels': {
                  'en': {'language': 'en', 'value': 'Label $id'},
                },
              },
          },
        }),
      );
      final ids = {for (var i = 1; i <= 120; i++) 'Q$i'};
      final labels = await HttpWikimedia(client: server.client)
          .labels(ids, const ['en']);
      expect(labels, hasLength(120));
      expect(
        [
          for (final u in server.uris)
            u.queryParameters['ids']!.split('|').length,
        ],
        [50, 50, 20],
      );
    });
  });

  group('facts', () {
    test('only curated, displayable values; the latest of a count', () {
      final facts = WikiFacts.fromEntity('Q1816301', _samEntity());
      expect(
        [for (final f in facts.facts) f.property],
        [
          WikiProperty.established,
          WikiProperty.architect,
          WikiProperty.visitors,
          WikiProperty.website,
        ],
      );
      expect(facts.facts[0].values, [const WikiTime(1933, precision: 9)]);
      expect(facts.facts[1].values, [
        const WikiItem('Q7349386'),
        const WikiItem('Q4733016'),
      ]);
      expect(facts.facts[2].values, [const WikiQuantity(750000)]);
      expect(facts.facts[3].values, [
        WikiUrl(Uri.parse('https://www.seattleartmuseum.org/')),
      ]);
      expect(facts.items, {'Q7349386', 'Q4733016'});
      expect(facts.uri, Uri.parse('https://www.wikidata.org/wiki/Q1816301'));
    });

    test(
      'populated with three counted properties; the website not counted',
      () {
        final entity = _samEntity();
        // Established, architect, visitors: three.
        expect(WikiFacts.fromEntity('Q1', entity).populated, isTrue);
        final claims = entity['claims']! as Map<String, Object?>;
        claims.remove('P1174');
        // Two and the website.
        expect(WikiFacts.fromEntity('Q1', entity).populated, isFalse);
        claims['P2048'] = [_statement(_quantity('+23', _metre))];
        expect(WikiFacts.fromEntity('Q1', entity).populated, isTrue);
      },
    );

    test('preferred statements stand alone; unknown units and vague dates '
        'are left out', () {
      final facts = WikiFacts.fromEntity('Q1', {
        'claims': {
          'P127': [
            _statement(_item('Q10')),
            _statement(_item('Q11'), rank: 'preferred'),
          ],
          // A light-year: not a unit known here.
          'P2048': [
            _statement(_quantity('+3', 'http://www.wikidata.org/entity/Q531')),
          ],
          // A length for an area: the wrong kind.
          'P2046': [_statement(_quantity('+3', _metre))],
          // A count with a unit.
          'P1083': [_statement(_quantity('+300', _metre))],
          // To the millennium.
          'P571': [_statement(_time('+2000-00-00T00:00:00Z', 6))],
          // An unknown value.
          'P84': [
            {
              'mainsnak': {'snaktype': 'somevalue'},
              'rank': 'normal',
            },
          ],
          'P856': [_statement(_string('ftp://example.org'))],
          'P2044': [_statement(_quantity('+184', _metre))],
          'P2043': [_statement(_quantity('+2000', _foot))],
        },
      });
      expect(
        {for (final f in facts.facts) f.property: f.values},
        {
          WikiProperty.length: [WikiQuantity(2000, WikiUnit.foot)],
          WikiProperty.elevation: [WikiQuantity(184, WikiUnit.metre)],
          WikiProperty.owner: [const WikiItem('Q11')],
        },
      );
    });

    test('say dates in words, to their precision', () {
      expect(
        formatWikiTime(const WikiTime(1933, month: 6, day: 23, precision: 11)),
        'June 23, 1933',
      );
      expect(
        formatWikiTime(const WikiTime(1933, month: 6, precision: 10)),
        'June 1933',
      );
      expect(formatWikiTime(const WikiTime(1933, precision: 9)), '1933');
      expect(formatWikiTime(const WikiTime(1937, precision: 8)), 'the 1930s');
      expect(
        formatWikiTime(const WikiTime(1901, precision: 7)),
        'the 20th century',
      );
      expect(
        formatWikiTime(const WikiTime(1100, precision: 7)),
        'the 11th century',
      );
      expect(formatWikiTime(const WikiTime(-500, precision: 9)), '500 BC');
    });

    test('lengths and areas in the reader\'s units', () {
      expect(formatWikiLength(184, units: UnitSystem.metric), '184 m');
      expect(formatWikiLength(184, units: UnitSystem.imperial), '604 ft');
      expect(formatWikiLength(4392, units: UnitSystem.metric), '4,392 m');
      expect(formatWikiLength(12500, units: UnitSystem.metric), '12.5 km');
      expect(formatWikiLength(2400, units: UnitSystem.imperial), '1.5 mi');
      expect(formatWikiArea(500, units: UnitSystem.metric), '500 m²');
      expect(formatWikiArea(194249, units: UnitSystem.metric), '19 ha');
      expect(formatWikiArea(194249, units: UnitSystem.imperial), '48 acres');
      expect(formatWikiArea(2e7, units: UnitSystem.metric), '20 km²');
      expect(formatWikiArea(2e7, units: UnitSystem.imperial), '7.7 sq mi');
      expect(formatWikiArea(300, units: UnitSystem.imperial), '3,229 sq ft');
    });

    test('a fact\'s row text', () {
      const architects = WikiFact(WikiProperty.architect, [
        WikiItem('Q1'),
        WikiItem('Q2'),
      ]);
      expect(
        factText(
          architects,
          units: UnitSystem.metric,
          labels: {'Q1': 'Robert Venturi', 'Q2': 'Denise Scott Brown'},
        ),
        'Robert Venturi, Denise Scott Brown',
      );
      // Without labels, nothing to say of it.
      expect(factText(architects, units: UnitSystem.metric), isNull);
      final events = WikiFact(WikiProperty.events, [
        for (var i = 1; i <= 8; i++) WikiItem('Q$i'),
      ]);
      expect(
        factText(
          events,
          units: UnitSystem.metric,
          labels: {for (var i = 1; i <= 8; i++) 'Q$i': 'E$i'},
        ),
        'E1, E2, E3, E4, E5 and 3 more',
      );
      expect(
        factText(
          const WikiFact(WikiProperty.area, [WikiQuantity(48, WikiUnit.acre)]),
          units: UnitSystem.metric,
        ),
        '19 ha',
      );
      expect(
        factText(
          const WikiFact(WikiProperty.visitors, [WikiQuantity(750000)]),
          units: UnitSystem.metric,
        ),
        '750,000',
      );
      expect(
        factText(
          WikiFact(WikiProperty.website, [
            WikiUrl(Uri.parse('https://www.seattleartmuseum.org/')),
          ]),
          units: UnitSystem.metric,
        ),
        'seattleartmuseum.org',
      );
    });
  });
}
