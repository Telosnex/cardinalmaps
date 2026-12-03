/// What Wikipedia and Wikidata say of a place, for its card's "About" section and its
/// "Facts about this place" page, asked for just in time as the card opens.
///
/// A place is looked up by its `wikidata` tag (`Q1816301`; tiles carry it, so a map
/// pin has it at the tap) and its `wikipedia` tag (`en:Seattle Art Museum`), whichever
/// it has ([WikiQuery.fromTags]). Each lookup is at most two requests, each with the
/// app's `User-Agent` ([cardinalHttpClient]) and carrying only the entity's ID or the
/// article's title, and the languages read in:
///
/// | Request | Endpoint and parameters                                                   |
/// |---------|---------------------------------------------------------------------------|
/// | entity  | `https://www.wikidata.org/w/api.php?action=wbgetentities&format=json`     |
/// |         | `&formatversion=2&props=sitelinks\|claims&sitefilter=<wikis>` with        |
/// |         | `&ids=<Q-id>`, or with only a `wikipedia` tag,                            |
/// |         | `&sites=<lang>wiki&titles=<title>&normalize=1`                            |
/// | summary | `https://<lang>.wikipedia.org/api/rest_v1/page/summary/<Title_with_underscores>` |
/// | labels  | `https://www.wikidata.org/w/api.php?action=wbgetentities&format=json`     |
/// |         | `&formatversion=2&props=labels&ids=<Q-ids, 50 at most>`                   |
/// |         | `&languages=<langs>\|mul&languagefallback=1`; only when the facts page opens |
///
/// The article is the entity's sitelink in the first of [WikiQuery.languages] that has
/// one ([wikiLanguages]: the device's languages in order, then the `wikipedia` tag's,
/// then English); the tag's own article stands for its language. If the tag's article
/// is in the reader's first language, its summary is asked for alongside the entity
/// rather than after it. If the entity can't be had, the tag's article is used alone.
///
/// | Outcome                              | [Wikimedia.about]                 | Cached |
/// |--------------------------------------|-----------------------------------|--------|
/// | article and entity found             | summary and facts                 | yes    |
/// | no article in any of the languages,  | facts only, or neither            | yes    |
/// | or a disambiguation page, or no text |                                   |        |
/// | no entity (unlinked, or missing)     | summary only, or neither          | yes    |
/// | one request failed, the other didn't | what came                         | no     |
/// | every request failed or timed out    | throws                            | no     |
///
/// Results are kept for the session ([Wikimedia.cached]), and a lookup under way is
/// shared, so reopening a card asks nothing again. Failures aren't kept: the next
/// opening tries again.
library;

import 'dart:async';
import 'dart:convert';

import 'package:flutter/widgets.dart';
import 'package:http/http.dart' as http;

import '../user_agent.dart';
import 'place_links.dart';
import 'wiki_facts.dart';

/// What to look up for a place.
@immutable
class WikiQuery {
  const WikiQuery({this.wikidata, this.article, required this.languages})
    : assert(wikidata != null || article != null);

  /// The place's Wikidata item, `Q1816301`.
  final String? wikidata;

  /// The article its `wikipedia` tag names.
  final WikipediaArticle? article;

  /// Wikipedia language codes, most wanted first.
  final List<String> languages;

  /// The lookup for a place with [tags], read in [device]'s languages; null if it has
  /// neither a `wikidata` nor a `wikipedia` tag that names something.
  static WikiQuery? fromTags(
    Map<String, String> tags, {
    required List<Locale> device,
  }) {
    final item = wikidataItem(tags);
    final article = wikipediaArticle(tags);
    if (item == null && article == null) return null;
    return WikiQuery(
      wikidata: item?.id,
      article: article,
      languages: wikiLanguages(device, tagged: article?.language),
    );
  }

  String get _key =>
      '${wikidata ?? ''}|${article?.language ?? ''}:${article?.title ?? ''}|'
      '${languages.join(',')}';

  @override
  bool operator ==(Object other) => other is WikiQuery && other._key == _key;

  @override
  int get hashCode => _key.hashCode;
}

/// The Wikipedias to read, most wanted first: [device]'s languages in order, then
/// [tagged] (the `wikipedia` tag's), then English, each once.
///
/// Languages are Wikipedia's codes: Norwegian Bokmål reads `no`, Filipino `tl`, and
/// the old Hebrew, Indonesian and Yiddish codes their current ones.
List<String> wikiLanguages(List<Locale> device, {String? tagged}) {
  final out = <String>[];
  void add(String? code) {
    if (code == null) return;
    var lang = code.toLowerCase().replaceAll('_', '-');
    lang = _aliases[lang] ?? lang;
    if (lang == 'und' || !_language.hasMatch(lang) || out.contains(lang)) {
      return;
    }
    out.add(lang);
  }

  for (final locale in device) {
    add(locale.languageCode);
  }
  add(tagged);
  add('en');
  return out;
}

/// What a Wikipedia language code looks like, as `wikipediaArticle` reads them.
final _language = RegExp(r'^[a-z]{2,3}(?:-[a-z]+)?$');

/// Device language codes whose Wikipedia goes by another.
const _aliases = {'nb': 'no', 'fil': 'tl', 'iw': 'he', 'in': 'id', 'ji': 'yi'};

/// The Wikidata site ID of [language]'s Wikipedia: `enwiki`, `zh_yuewiki`.
String wikiSite(String language) =>
    '${language == 'be-tarask' ? 'be_x_old' : language.replaceAll('-', '_')}wiki';

/// A Wikipedia article's summary: its first paragraph as plain [text], and its page.
@immutable
class WikiSummary {
  const WikiSummary({
    required this.language,
    required this.title,
    required this.text,
    required this.uri,
  });

  final String language;
  final String title;
  final String text;
  final Uri uri;
}

/// What's known of a place from Wikimedia: its article's [summary] and its entity's
/// [facts], either of which may be missing.
@immutable
class WikiAbout {
  const WikiAbout({this.summary, this.facts});

  final WikiSummary? summary;
  final WikiFacts? facts;

  /// Whether the card has anything to show from it: a summary, or facts worth a page.
  bool get isEmpty => summary == null && !(facts?.populated ?? false);
}

/// Where the place sheet gets what Wikimedia says of a place. [HttpWikimedia] asks
/// Wikipedia and Wikidata; tests give a fake.
abstract interface class Wikimedia {
  /// What [query] found, if it's been looked up this session and didn't fail.
  WikiAbout? cached(WikiQuery query);

  /// Looks [query] up (see the library's documentation); throws if nothing could be
  /// had.
  Future<WikiAbout> about(WikiQuery query);

  /// The labels of the items [ids] in the first of [languages] (then Wikidata's
  /// language-neutral label) each has one in; items with none are left out. Throws if
  /// they couldn't be had.
  Future<Map<String, String>> labels(Set<String> ids, List<String> languages);
}

/// Wikimedia over HTTP, through [cardinalHttpClient].
class HttpWikimedia implements Wikimedia {
  HttpWikimedia({
    http.Client? client,
    this.timeout = const Duration(seconds: 6),
  }) : _client = cardinalHttpClient(client);

  final http.Client _client;

  /// How long each request may take.
  final Duration timeout;

  final _about = <WikiQuery, WikiAbout>{};
  final _asking = <WikiQuery, Future<WikiAbout>>{};

  /// Labels by `<languages>|<id>`; null for an item with none in them.
  final _labels = <String, String?>{};

  static final _api = Uri.https('www.wikidata.org', '/w/api.php');

  @override
  WikiAbout? cached(WikiQuery query) => _about[query];

  @override
  Future<WikiAbout> about(WikiQuery query) {
    if (_about[query] case final known?) return Future.value(known);
    // Not `=> _asking.remove(query)`: whenComplete would wait for what that returns,
    // this very future.
    return _asking[query] ??= _lookUp(query).whenComplete(() {
      _asking.remove(query);
    });
  }

  Future<WikiAbout> _lookUp(WikiQuery query) async {
    final tagged = query.article;
    Object? failed;
    // The tag's article in the reader's first language is the one read whatever the
    // entity says: asked for alongside it.
    Future<WikiSummary?>? early;
    if (tagged != null && tagged.language == query.languages.first) {
      early = _summary(tagged.language, tagged.title);
      // If the entity fails first, this is still awaited below.
      unawaited(early.then((_) {}, onError: (_) {}));
    }
    Map<String, Object?>? entity;
    var entityKnown = false;
    try {
      entity = await _entity(query);
      entityKnown = true;
    } on Object catch (e) {
      debugPrint('wikidata ${query.wikidata ?? tagged?.title}: $e');
      failed = e;
    }
    final article = _choose(query, entity);
    WikiSummary? summary;
    var summaryKnown = article == null;
    if (article != null) {
      try {
        summary = article == (tagged?.language, tagged?.title) && early != null
            ? await early
            : await _summary(article.$1, article.$2);
        summaryKnown = true;
      } on Object catch (e) {
        debugPrint('wikipedia ${article.$1}:${article.$2}: $e');
        failed = e;
      }
    }
    // Without the entity, the tag's article is all there could be.
    if (!entityKnown && (article == null || !summaryKnown)) throw failed!;
    final id = entity?['id'];
    final about = WikiAbout(
      summary: summary,
      facts: entity != null && id is String
          ? WikiFacts.fromEntity(id, entity)
          : null,
    );
    if (entityKnown && summaryKnown) _about[query] = about;
    return about;
  }

  /// The article to read: the first language with one, the tag's own article for its
  /// language; or, without an entity, the tag's article.
  (String, String)? _choose(WikiQuery query, Map<String, Object?>? entity) {
    final tagged = query.article;
    final links = entity?['sitelinks'];
    for (final language in query.languages) {
      if (tagged != null && tagged.language == language) {
        return (language, tagged.title);
      }
      if (links is Map) {
        if (links[wikiSite(language)] case {'title': final String title}) {
          return (language, title);
        }
      }
    }
    return null;
  }

  /// The entity [query] names, with its sitelinks in [WikiQuery.languages] and its
  /// claims; null if there's none.
  Future<Map<String, Object?>?> _entity(WikiQuery query) async {
    final tagged = query.article;
    final json = await _getJson(
      _api.replace(
        queryParameters: {
          'action': 'wbgetentities',
          'format': 'json',
          'formatversion': '2',
          'props': 'sitelinks|claims',
          'sitefilter': query.languages.map(wikiSite).join('|'),
          if (query.wikidata case final id?)
            'ids': id
          else ...{
            'sites': wikiSite(tagged!.language),
            'titles': tagged.title,
            'normalize': '1',
          },
        },
      ),
    );
    if (json == null) return null;
    if (json['error'] case final Map error) {
      if (error['code'] == 'no-such-entity') return null;
      throw WikimediaException('wikidata: ${error['code']}');
    }
    final entities = json['entities'];
    if (entities is! Map) {
      throw const WikimediaException('wikidata: no entities');
    }
    for (final entity in entities.values) {
      if (entity is Map<String, Object?> &&
          entity['missing'] == null &&
          entity['id'] is String) {
        return entity;
      }
    }
    return null;
  }

  /// The summary of [language]'s article [title]; null if it has none to show (a
  /// disambiguation page, no text, no such article).
  Future<WikiSummary?> _summary(String language, String title) async {
    final json = await _getJson(
      Uri(
        scheme: 'https',
        host: '$language.wikipedia.org',
        pathSegments: [
          'api',
          'rest_v1',
          'page',
          'summary',
          title.replaceAll(' ', '_'),
        ],
      ),
    );
    if (json == null || json['type'] == 'disambiguation') return null;
    final text = json['extract'];
    if (text is! String || text.trim().isEmpty) return null;
    final urls = json['content_urls'];
    final page = urls is Map && urls['desktop'] is Map
        ? Uri.tryParse('${(urls['desktop'] as Map)['page']}')
        : null;
    return WikiSummary(
      language: language,
      title: json['title'] is String ? json['title'] as String : title,
      text: text.trim(),
      uri: page != null && page.scheme == 'https'
          ? page
          : Uri.https(
              '$language.wikipedia.org',
              '/wiki/${title.replaceAll(' ', '_')}',
            ),
    );
  }

  @override
  Future<Map<String, String>> labels(
    Set<String> ids,
    List<String> languages,
  ) async {
    final wanted = [...languages, 'mul'];
    final prefix = '${wanted.join(',')}|';
    final missing = [
      for (final id in ids)
        if (!_labels.containsKey('$prefix$id')) id,
    ];
    for (var i = 0; i < missing.length; i += 50) {
      final batch = missing.sublist(i, (i + 50).clamp(0, missing.length));
      final json = await _getJson(
        _api.replace(
          queryParameters: {
            'action': 'wbgetentities',
            'format': 'json',
            'formatversion': '2',
            'props': 'labels',
            'ids': batch.join('|'),
            'languages': wanted.join('|'),
            'languagefallback': '1',
          },
        ),
      );
      final entities = json?['entities'];
      if (entities is! Map) throw const WikimediaException('labels: none');
      for (final id in batch) {
        final labels = (entities[id] as Map?)?['labels'];
        String? label;
        if (labels is Map) {
          for (final language in wanted) {
            if (labels[language] case {'value': final String value}) {
              label = value;
              break;
            }
          }
        }
        _labels['$prefix$id'] = label;
      }
    }
    return {for (final id in ids) id: ?_labels['$prefix$id']};
  }

  /// [uri]'s JSON object; null if it's not found (404).
  Future<Map<String, Object?>?> _getJson(Uri uri) async {
    final response = await _client.get(uri).timeout(timeout);
    if (response.statusCode == 404) return null;
    if (response.statusCode != 200) {
      throw WikimediaException('${uri.host}: HTTP ${response.statusCode}');
    }
    final json = jsonDecode(utf8.decode(response.bodyBytes));
    if (json is! Map<String, Object?>) {
      throw WikimediaException('${uri.host}: not an object');
    }
    return json;
  }
}

/// A Wikimedia answer that couldn't be read.
class WikimediaException implements Exception {
  const WikimediaException(this.message);
  final String message;

  @override
  String toString() => 'WikimediaException: $message';
}

/// Provides the app's [Wikimedia] to the place sheet. Without one, nothing is looked
/// up.
class WikimediaScope extends InheritedWidget {
  const WikimediaScope({
    super.key,
    required this.wikimedia,
    required super.child,
  });

  final Wikimedia wikimedia;

  static Wikimedia? maybeOf(BuildContext context) =>
      context.getInheritedWidgetOfExactType<WikimediaScope>()?.wikimedia;

  @override
  bool updateShouldNotify(WikimediaScope oldWidget) =>
      wikimedia != oldWidget.wikimedia;
}
