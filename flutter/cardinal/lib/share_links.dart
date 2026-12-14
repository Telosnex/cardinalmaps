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

  // Restoration can leave the first frame without a navigator. Wait for the
  // frame that mounts it, without requesting more frames while waiting.
  void _whenReady(void Function(NavigatorState) open) {
    final binding = WidgetsBinding.instance;
    void afterFrame(Duration _) {
      final navigator = router.routerDelegate.navigatorKey.currentState;
      if (navigator == null) {
        binding.addPostFrameCallback(afterFrame);
      } else {
        open(navigator);
      }
    }

    binding.addPostFrameCallback(afterFrame);
    binding.ensureVisualUpdate();
  }

  @override
  Future<bool> didPushRouteInformation(
    RouteInformation routeInformation,
  ) async {
    var uri = routeInformation.uri;
    if (uri.scheme != 'https' && uri.scheme != 'http') return false;
    if (uri.scheme != 'https') return true;
    // The website hands off to either mobile platform on a second host.
    if (uri.authority == 'open.cardinal.place') uri = uri.replace(host: _host);
    if (uri.authority != _host) return true;
    if (uri.path.startsWith('/voice/')) {
      final link = VoiceLink.parse(uri);
      _whenReady((navigator) {
        navigator.push(
          MaterialPageRoute<void>(builder: (_) => SharedVoicePage(link: link)),
        );
      });
      return true;
    }
    if (uri.path.split('/') case ['', final prefix, final digits]
        when (prefix == 'poi' || prefix == 'wof') && _valid(digits)) {
      _whenReady((_) => openPlaceFromMap(router, '$prefix:$digits'));
    }
    return true;
  }
}
