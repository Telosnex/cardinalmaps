import 'package:material_ui/material_ui.dart';
import 'package:go_router/go_router.dart';

import 'routes.dart';
import 'speech/shared_voice_page.dart';
import 'speech/voice_share.dart';
import 'store/store.dart';

const _host = 'cardinal.place';

// Airmail's poi:<u64> and wof:<u64>. Keep the digits as text, including on the web.
final _number = RegExp(r'^[1-9][0-9]{0,19}$');
bool _valid(String digits) =>
    _number.hasMatch(digits) &&
    (digits.length < 20 || digits.compareTo('18446744073709551615') <= 0);

/// Stable POI and Who's On First IDs. No local name, note or coordinates.
Uri? sharePlaceLink(Place place) {
  final prefix = switch (place.kind) {
    'poi' => 'poi',
    'admin' => 'wof',
    _ => null,
  };
  if (prefix == null || !place.id.startsWith('$prefix:')) return null;
  final digits = place.id.substring(prefix.length + 1);
  return _valid(digits) ? Uri.https(_host, '/$prefix/$digits') : null;
}

/// Take public links before the router can treat their paths as internal routes.
/// Only place IDs enter router state. Never persist a voice key.
class ShareLinkObserver with WidgetsBindingObserver {
  ShareLinkObserver(this.router);

  final GoRouter router;

  @override
  Future<bool> didPushRouteInformation(
    RouteInformation routeInformation,
  ) async {
    var uri = routeInformation.uri;
    if (uri.scheme != 'https' && uri.scheme != 'http') return false;
    if (uri.scheme != 'https') return true;
    // Safari opens the associated link from a different host than the page.
    if (uri.authority == 'open.cardinal.place') uri = uri.replace(host: _host);
    if (uri.authority != _host) return true;
    if (uri.path.startsWith('/voice/')) {
      final link = VoiceLink.parse(uri);
      final binding = WidgetsBinding.instance;
      binding.addPostFrameCallback((_) {
        router.routerDelegate.navigatorKey.currentState?.push(
          MaterialPageRoute<void>(builder: (_) => SharedVoicePage(link: link)),
        );
      });
      binding.ensureVisualUpdate();
      return true;
    }
    if (uri.path.split('/') case ['', final prefix, final digits]
        when (prefix == 'poi' || prefix == 'wof') && _valid(digits)) {
      // On cold launch the engine can receive the link before the first
      // frame restores the router. As with a map tap, leave navigation alone.
      final binding = WidgetsBinding.instance;
      binding.addPostFrameCallback(
        (_) => openPlaceFromMap(router, '$prefix:$digits'),
      );
      binding.ensureVisualUpdate();
    }
    return true;
  }
}
