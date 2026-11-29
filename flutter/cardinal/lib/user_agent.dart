/// The `User-Agent` every HTTP request the app makes is sent with: `Cardinal/<version>`,
/// from the version the build was given (`version:` in `pubspec.yaml`), such as
/// `Cardinal/0.2.0+2`, so servers can tell the app's requests apart.
///
/// Every client goes through here: [cardinalHttpClient] for `package:http`,
/// [userAgent] for `dart:io`'s `HttpClient` and background_downloader's tasks, and the
/// map's `--user-agent` for sparkle's tile client. `test/user_agent_test.dart` checks
/// that no client is made any other way.
library;

import 'package:flutter/foundation.dart';
import 'package:http/http.dart' as http;
import 'package:package_info_plus/package_info_plus.dart';

/// The `User-Agent` for [version] and [buildNumber] as package_info gives them:
/// `Cardinal/<version>+<build>`, or `Cardinal/<version>` without a build number. A
/// build number that isn't [_plain] is left out, and a version that isn't gives
/// [fallbackUserAgent], so the header is always well formed.
String cardinalUserAgent(String version, String buildNumber) {
  if (!_plain.hasMatch(version)) return fallbackUserAgent;
  return _plain.hasMatch(buildNumber)
      ? 'Cardinal/$version+$buildNumber'
      : 'Cardinal/$version';
}

/// Letters, digits, dots and hyphens, as versions and build numbers are written.
final _plain = RegExp(r'^[0-9A-Za-z.-]+$');

/// What's sent if the app's version can't be read.
const fallbackUserAgent = 'Cardinal/0.0.0';

/// The app's `User-Agent`, read from the platform once.
Future<String> userAgent() async => _userAgent ??= await _read();
String? _userAgent;

Future<String> _read() async {
  try {
    final info = await PackageInfo.fromPlatform();
    return cardinalUserAgent(info.version, info.buildNumber);
  } on Object catch (e) {
    debugPrint('user agent: no version: $e');
    return fallbackUserAgent;
  }
}

/// Makes [userAgent] answer [agent], for tests; null reads the platform's again.
@visibleForTesting
set debugUserAgent(String? agent) => _userAgent = agent;

/// [headers] with the app's `User-Agent`, for background_downloader's tasks.
Future<Map<String, String>> withUserAgent(Map<String, String> headers) async =>
    {...headers, 'User-Agent': await userAgent()};

/// A `package:http` client that sends every request with the app's `User-Agent`, over
/// [inner] (a new platform client if null).
http.Client cardinalHttpClient([http.Client? inner]) =>
    _UserAgentClient(inner ?? http.Client());

class _UserAgentClient extends http.BaseClient {
  _UserAgentClient(this._inner);

  final http.Client _inner;

  @override
  Future<http.StreamedResponse> send(http.BaseRequest request) async {
    request.headers['User-Agent'] = await userAgent();
    return _inner.send(request);
  }

  @override
  void close() => _inner.close();
}
