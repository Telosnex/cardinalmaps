/// How the place sheet opens what a place links to: a phone number in the dialer, an
/// address in mail, and web pages (openstreetmap.org among them) in the browser.
library;

import 'package:flutter/foundation.dart';
import 'package:url_launcher/url_launcher.dart';

/// Opens [uri] outside the app, as the rest of the app opens links. Tests replace it to
/// see what would be opened.
@visibleForTesting
Future<void> Function(Uri uri) placeLinkOpener = _launch;

/// Opens [uri] with [placeLinkOpener].
Future<void> openPlaceLink(Uri uri) => placeLinkOpener(uri);

Future<void> _launch(Uri uri) async {
  try {
    await launchUrl(
      uri,
      mode: uri.scheme == 'http' || uri.scheme == 'https'
          ? LaunchMode.externalApplication
          : LaunchMode.platformDefault,
    );
  } on Object catch (e) {
    debugPrint('opening $uri: $e');
  }
}
