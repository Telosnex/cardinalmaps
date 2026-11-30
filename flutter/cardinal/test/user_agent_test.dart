import 'dart:io';

import 'package:cardinal/user_agent.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';

void main() {
  test("the User-Agent is the build's version", () {
    expect(cardinalUserAgent('0.2.0', '2'), 'Cardinal/0.2.0+2');
    expect(cardinalUserAgent('0.3.0', ''), 'Cardinal/0.3.0');
    expect(cardinalUserAgent('1.0.0-beta.1', '7'), 'Cardinal/1.0.0-beta.1+7');
    // What wouldn't make a well-formed header is left out.
    expect(cardinalUserAgent('0.3.0', 'a b'), 'Cardinal/0.3.0');
    expect(cardinalUserAgent('0.3 beta', '1'), fallbackUserAgent);
    expect(cardinalUserAgent('', '1'), fallbackUserAgent);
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
      if (RegExp(r'\bHttpClient\(\)').hasMatch(text) &&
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
    for (final path in ['lib/map/map.dart', 'lib/car/car_screen.dart']) {
      expect(
        File(path).readAsStringSync(),
        contains("'--user-agent'"),
        reason: path,
      );
    }
  });
}
