/// Where a place's tags point: ways to reach it (phone, website, email, menu, social
/// accounts), its Wikipedia and Wikidata entries, and the OSM element it comes from,
/// for fixing it. Data only; how each looks is the place sheet's.
library;

import 'package:material_ui/material_ui.dart';

import '../store/store.dart';
import 'kinds.dart';

/// What a contact link does.
enum LinkKind { phone, website, email, menu, reservation, orders, social }

/// A way to reach a place: a [uri] to open, [label] for what it is ("Call",
/// "Website", "Instagram"), and [display], the address itself as it reads ("(206)
/// 524-0204", "thewaywardcafe.com").
@immutable
class ContactLink {
  const ContactLink({
    required this.kind,
    required this.icon,
    required this.label,
    required this.display,
    required this.uri,
  });

  final LinkKind kind;
  final IconData icon;
  final String label;
  final String display;
  final Uri uri;

  @override
  bool operator ==(Object other) =>
      other is ContactLink &&
      other.kind == kind &&
      other.icon == icon &&
      other.label == label &&
      other.display == display &&
      other.uri == uri;

  @override
  int get hashCode => Object.hash(kind, icon, label, display, uri);

  @override
  String toString() => 'ContactLink($kind, $label, $display, $uri)';
}

/// Social networks: `contact:<key>` to name, and how to make a link from a bare
/// handle, if there's a way. A value that's a URL is used as it is.
const _socials = <String, (String, String Function(String)?)>{
  'instagram': ('Instagram', _instagram),
  'facebook': ('Facebook', _facebook),
  'twitter': ('X', _x),
  'x': ('X', _x),
  'tiktok': ('TikTok', _tiktok),
  'threads': ('Threads', _threads),
  'bluesky': ('Bluesky', _bluesky),
  'mastodon': ('Mastodon', _mastodon),
  'yelp': ('Yelp', _yelp),
  'tripadvisor': ('Tripadvisor', null),
  'youtube': ('YouTube', null),
  'linkedin': ('LinkedIn', null),
  'pinterest': ('Pinterest', null),
  'snapchat': ('Snapchat', null),
  'telegram': ('Telegram', _telegram),
  'whatsapp': ('WhatsApp', _whatsapp),
  'vk': ('VK', null),
  'foursquare': ('Foursquare', null),
  'flickr': ('Flickr', null),
  'webcam': ('Webcam', null),
  'ok': ('OK', null),
};

String _instagram(String h) => 'https://www.instagram.com/$h';
String _facebook(String h) => 'https://www.facebook.com/$h';
String _x(String h) => 'https://x.com/$h';
String _tiktok(String h) => 'https://www.tiktok.com/@$h';
String _threads(String h) => 'https://www.threads.net/@$h';
String _bluesky(String h) => 'https://bsky.app/profile/$h';
String _yelp(String h) => 'https://www.yelp.com/biz/$h';
String _telegram(String h) => 'https://t.me/$h';
String _whatsapp(String h) =>
    'https://wa.me/${h.replaceAll(RegExp(r'\D'), '')}';

/// `user@host.social` as `https://host.social/@user`.
String _mastodon(String h) {
  final parts = h.split('@');
  if (parts.length != 2 || parts.any((p) => p.isEmpty)) return '';
  return 'https://${parts[1]}/@${parts[0]}';
}

/// `contact:*` keys that aren't social accounts: read as phone, website and email, or
/// parts of an address, or not links.
const _notSocial = {
  'phone',
  'mobile',
  'website',
  'email',
  'fax',
  'sms',
  'housenumber',
  'street',
  'city',
  'postcode',
  'country',
  'state',
  'name',
};

/// The ways [tags] give to reach a place, in order:
///
/// | Tags                                         | Link                         |
/// |----------------------------------------------|------------------------------|
/// | `phone`, `contact:phone`, `contact:mobile`   | Call · each number           |
/// | `website`, `contact:website`                 | Website · its domain         |
/// | `website:menu`                               | Menu · its domain            |
/// | `website:reservation`                        | Reserve · its domain         |
/// | `website:orders`                             | Order online · its domain    |
/// | `email`, `contact:email`                     | Email · the address          |
/// | every other `contact:<network>`              | the network's name · handle  |
///
/// Several numbers or addresses in one tag (`;`) are a link each. A social account
/// given as a bare handle is linked where the network's URLs are known
/// (`contact:instagram=broadcastcoffee`); otherwise only a URL value is linked, and a
/// handle alone is left out. Values that don't make a link are left out.
List<ContactLink> contactLinks(Map<String, String> tags) {
  final links = <ContactLink>[];
  void add(ContactLink? link) {
    if (link != null && !links.any((l) => l.uri == link.uri)) links.add(link);
  }

  for (final key in const ['phone', 'contact:phone', 'contact:mobile']) {
    for (final number in splitValues(tags[key])) {
      add(_phone(number));
    }
  }
  for (final key in const ['website', 'contact:website']) {
    for (final url in splitValues(tags[key])) {
      add(_web(LinkKind.website, Icons.language, 'Website', url));
    }
  }
  for (final (key, kind, icon, label) in const [
    ('website:menu', LinkKind.menu, Icons.menu_book, 'Menu'),
    (
      'website:reservation',
      LinkKind.reservation,
      Icons.event_available,
      'Reserve',
    ),
    ('website:orders', LinkKind.orders, Icons.shopping_bag, 'Order online'),
  ]) {
    for (final url in splitValues(tags[key])) {
      add(_web(kind, icon, label, url));
    }
  }
  for (final key in const ['email', 'contact:email']) {
    for (final address in splitValues(tags[key])) {
      if (!RegExp(r'^[^@\s]+@[^@\s]+\.[^@\s]+$').hasMatch(address)) continue;
      add(
        ContactLink(
          kind: LinkKind.email,
          icon: Icons.mail,
          label: 'Email',
          display: address,
          uri: Uri(scheme: 'mailto', path: address),
        ),
      );
    }
  }
  final socialKeys = [
    for (final key in tags.keys)
      if (key.startsWith('contact:') &&
          key.split(':').length == 2 &&
          !_notSocial.contains(key.substring('contact:'.length)))
        key.substring('contact:'.length),
  ]..sort();
  for (final network in socialKeys) {
    for (final value in splitValues(tags['contact:$network'])) {
      add(_social(network, value));
    }
  }
  return links;
}

ContactLink? _phone(String number) {
  final dial = number.replaceAll(RegExp(r'[^\d+]'), '');
  if (dial.replaceAll('+', '').length < 3) return null;
  return ContactLink(
    kind: LinkKind.phone,
    icon: Icons.call,
    label: 'Call',
    display: formatPhone(number),
    uri: Uri(scheme: 'tel', path: dial),
  );
}

/// [number] as it's written in North America, `(206) 524-0204`, if it's a `+1`
/// number; otherwise as tagged.
String formatPhone(String number) {
  final match = RegExp(r'^\+1[\s.-]?\(?(\d{3})\)?[\s.-]?(\d{3})[\s.-]?(\d{4})$')
      .firstMatch(number.trim());
  return match == null
      ? number.trim()
      : '(${match[1]}) ${match[2]}-${match[3]}';
}

ContactLink? _web(LinkKind kind, IconData icon, String label, String url) {
  final uri = webUri(url);
  if (uri == null) return null;
  return ContactLink(
    kind: kind,
    icon: icon,
    label: label,
    display: displayDomain(uri),
    uri: uri,
  );
}

/// [url] as an http(s) URI, with `https://` added if it has no scheme; or null if it
/// isn't one.
Uri? webUri(String url) {
  var text = url.trim();
  if (!RegExp(r'^[a-zA-Z][a-zA-Z0-9+.-]*://').hasMatch(text)) {
    text = 'https://$text';
  }
  final uri = Uri.tryParse(text);
  if (uri == null ||
      !(uri.scheme == 'http' || uri.scheme == 'https') ||
      !uri.host.contains('.')) {
    return null;
  }
  return uri;
}

/// A website's domain as it reads, without `www.`: `thewaywardcafe.com`.
String displayDomain(Uri uri) =>
    uri.host.startsWith('www.') ? uri.host.substring(4) : uri.host;

ContactLink? _social(String network, String value) {
  final (name, fromHandle) =
      _socials[network] ?? (humanizeTagValue(network), null);
  Uri? uri;
  String display;
  if (RegExp(r'^https?://').hasMatch(value)) {
    uri = webUri(value);
    final path = uri?.pathSegments.where((s) => s.isNotEmpty).lastOrNull;
    display = path ?? (uri == null ? value : displayDomain(uri));
  } else {
    final handle = value.startsWith('@') ? value.substring(1) : value;
    if (fromHandle == null || handle.contains(RegExp(r'[\s/]'))) return null;
    final url = fromHandle(handle);
    uri = url.isEmpty ? null : Uri.tryParse(url);
    display = value.startsWith('@') ? value : '@$handle';
  }
  if (uri == null) return null;
  return ContactLink(
    kind: LinkKind.social,
    icon: Icons.public,
    label: name,
    display: display,
    uri: uri,
  );
}

/// A Wikipedia article: its language, title, and where it is.
typedef WikipediaArticle = ({String language, String title, Uri uri});

/// The article a `wikipedia` tag names (`en:Volunteer Park (Seattle)`), or null if
/// it doesn't name one with its language.
WikipediaArticle? wikipediaArticle(Map<String, String> tags) {
  final match = RegExp(r'^([a-z]{2,3}(?:-[a-z]+)?):(.+)$')
      .firstMatch(tags['wikipedia']?.trim() ?? '');
  if (match == null) return null;
  final language = match[1]!;
  final title = match[2]!.trim();
  return (
    language: language,
    title: title,
    uri: Uri.https(
      '$language.wikipedia.org',
      '/wiki/${title.replaceAll(' ', '_')}',
    ),
  );
}

/// A Wikidata item: its ID (`Q1816301`) and page.
typedef WikidataItem = ({String id, Uri uri});

/// The item a `wikidata` tag names, or null if it isn't one item's ID.
WikidataItem? wikidataItem(Map<String, String> tags) {
  final id = tags['wikidata']?.trim() ?? '';
  if (!RegExp(r'^Q\d+$').hasMatch(id)) return null;
  return (id: id, uri: Uri.https('www.wikidata.org', '/wiki/$id'));
}

/// An OSM element's kind.
enum OsmType { node, way, relation }

/// The OSM element a place comes from, and links to fix it.
@immutable
class OsmElement {
  const OsmElement(this.type, this.id, {this.version});

  final OsmType type;
  final int id;

  /// The version the app has, if known.
  final int? version;

  /// The element's page on openstreetmap.org, with its tags and history.
  Uri get browseUri => Uri.https('www.openstreetmap.org', '/${type.name}/$id');

  /// The element in openstreetmap.org's editor.
  Uri get editUri =>
      Uri.https('www.openstreetmap.org', '/edit', {type.name: '$id'});

  @override
  bool operator ==(Object other) =>
      other is OsmElement &&
      other.type == type &&
      other.id == id &&
      other.version == version;

  @override
  int get hashCode => Object.hash(type, id, version);

  @override
  String toString() => 'OsmElement(${type.name}/$id v$version)';
}

/// The OSM element [place] comes from, if its ID says (`osm:way/13800188`); null
/// otherwise. Places with a stable `poi:` ID don't carry their element yet: the
/// geocoder sends it, but [Place] doesn't keep it.
OsmElement? osmElementOf(Place place) {
  final match = RegExp(r'^osm:(node|way|relation)/(\d+)$').firstMatch(place.id);
  if (match == null) return null;
  return OsmElement(
    OsmType.values.byName(match[1]!),
    int.parse(match[2]!),
    version: place.version,
  );
}

/// Where to tell OpenStreetMap something is wrong at [place]: a new note at its
/// location, which anyone can leave without an account or knowing the tags.
Uri osmNoteUri(Place place) =>
    Uri.https('www.openstreetmap.org', '/note/new').replace(
      fragment:
          'map=19/${place.center.lat.toStringAsFixed(6)}/'
          '${place.center.lon.toStringAsFixed(6)}',
    );

/// [place]'s tags, by key, for "All tags".
List<MapEntry<String, String>> allTags(Place place) =>
    place.tags.entries.toList()..sort((a, b) => a.key.compareTo(b.key));
