import 'dart:io';

import 'package:cardinal/user_agent.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';

void main() {
  test("the User-Agent is the build's version, as the relay takes it", () {
    expect(cardinalUserAgent('0.2.0', '2'), 'Cardinal/0.2.0+2');
    expect(cardinalUserAgent('0.3.0', ''), 'Cardinal/0.3.0');
    expect(cardinalUserAgent('1.0.0-beta.1', '7'), 'Cardinal/1.0.0-beta.1+7');
    // A version the relay wouldn't take drops what it can.
    expect(cardinalUserAgent('0.3.0', 'a b'), 'Cardinal/0.3.0');
    expect(cardinalUserAgent('0.3', '1'), fallbackUserAgent);
    for (final agent in [cardinalUserAgent('0.2.0', '2'), fallbackUserAgent]) {
      expect(relayUserAgentPattern.hasMatch(agent), isTrue, reason: agent);
    }
  });

  test("the pattern is the relay's, by its own test cases", () {
    // `the_apps_user_agents_pass` and `other_user_agents_fail` in
    // `deploy/premium-relay/src/guard.rs` (branch premium-relay).
    for (final ua in [
      'Cardinal/0.3.0',
      'Cardinal/0.3.0+12',
      'Cardinal/0.2.0+2',
      'Cardinal/1.0.0-beta.1+7',
      'Cardinal/10.20.30',
      'Cardinal/0.3.0 (Android 15; Pixel 8)',
      'Cardinal/0.3.0+12 (iOS 18.1)',
    ]) {
      expect(relayUserAgentPattern.hasMatch(ua), isTrue, reason: ua);
    }
    for (final ua in [
      '',
      'Cardinal',
      'Cardinal/',
      'Cardinal/0.3',
      'Cardinal/0.3.0.1',
      'Cardinal/v0.3.0',
      'Cardinal/01.2.3',
      'cardinal/0.3.0',
      'Cardinal/0.3.0 ',
      'Cardinal/0.3.0 extra',
      'Cardinal/0.3.0 (a) (b)',
      'Cardinal/0.3.0 (nested (x))',
      'Cardinal/0.3.0+',
      ' Cardinal/0.3.0',
      'Mozilla/5.0 Cardinal/0.3.0',
      'Dart/3.9 (dart:io)',
      'sparkle/0.1.0',
      'Cardinal/0.3.0 (${'x' * 101})',
    ]) {
      expect(relayUserAgentPattern.hasMatch(ua), isFalse, reason: ua);
    }
  });

  test('the client sends it, and nothing a browser would', () async {
    late http.BaseRequest sent;
    final client = cardinalHttpClient(
      MockClient((request) async {
        sent = request;
        return http.Response('', 200);
      }),
    );
    await client.get(Uri.parse('https://example.org/'));
    expect(sent.headers['user-agent'], 'Cardinal/0.2.0+2');
    for (final name in sent.headers.keys) {
      expect(name.toLowerCase(), isNot(anyOf('origin', 'referer')));
      expect(name.toLowerCase(), isNot(startsWith('sec-')));
    }
    expect(await withUserAgent({'range': 'bytes=0-1'}), {
      'range': 'bytes=0-1',
      'User-Agent': 'Cardinal/0.2.0+2',
    });
  });

  test('no HTTP client in lib/ is made without the User-Agent', () {
    // Every client is made through `user_agent.dart`: `package:http`'s and
    // `dart:io`'s clients aren't made anywhere else, `dart:io` requests set it, and
    // every background task carries it.
    final made = RegExp(
      r'\bhttp\.Client\(\)|\bHttpClient\(\)|\bIOClient\(|'
      r'\bhttp\.(get|post|put|delete|head|patch|read|readBytes)\(',
    );
    final problems = <String>[];
    for (final file in Directory('lib').listSync(recursive: true)) {
      if (file is! File || !file.path.endsWith('.dart')) continue;
      final path = file.path.replaceAll(r'\', '/');
      final text = file.readAsStringSync();
      final allowed = {
        'lib/user_agent.dart': ['http.Client()'],
        'lib/offline/downloads/bucket.dart': ['HttpClient()'],
      }[path];
      for (final match in made.allMatches(text)) {
        if (allowed?.contains(match[0]) ?? false) continue;
        problems.add('$path: ${match[0]}');
      }
      if (text.contains('HttpClient()') &&
          !text.contains('HttpHeaders.userAgentHeader, await userAgent()')) {
        problems.add('$path: a dart:io client that never sets the User-Agent');
      }
      if (RegExp(r'\b(DownloadTask|UploadTask|DataTask)\(').hasMatch(text) &&
          !text.contains('withUserAgent(')) {
        problems.add('$path: a background task without withUserAgent');
      }
      if (RegExp(r'\bclient \?\? http\.Client\(\)').hasMatch(text)) {
        problems.add('$path: a client that skips cardinalHttpClient');
      }
    }
    expect(problems, isEmpty);
  });

  test("the map's tile client is told the User-Agent", () {
    // sparkle's own default is `sparkle/<version>`, which the app never sends.
    for (final path in ['lib/map/map.dart', 'lib/carplay/car_screen.dart']) {
      expect(
        File(path).readAsStringSync(),
        contains("'--user-agent'"),
        reason: path,
      );
    }
  });
}
