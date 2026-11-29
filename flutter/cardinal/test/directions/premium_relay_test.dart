// The relay's client against a fake relay: a real HTTP server on the loopback, so what
// goes over the wire is what's checked. Never the real relay.
import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:cardinal/directions/premium_relay.dart';
import 'package:cardinal/directions/traffic.dart';
import 'package:cardinal/store/store.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:routing/routing.dart';

import '../fakes/fake_routes.dart';

const _from = LngLat(-122.35, 47.62);
const _to = LngLat(-122.30, 47.66);

/// Ferrostar's adapter as far as the relay's client uses it: a request like its, and
/// an answer read as it reads OSRM's.
class _Adapter implements DirectionsAdapter {
  _Adapter(this.endpointUrl, this.alternates);

  final String endpointUrl;
  final int alternates;

  /// The bodies it was given to read.
  static final read = <List<int>>[];

  @override
  DirectionsRequest request({
    required DirectionsPoint from,
    required DirectionsPoint to,
  }) => DirectionsRequest(
    url: endpointUrl,
    headers: {'Content-Type': 'application/json'},
    body: utf8.encode(
      jsonEncode({
        'costing': 'auto',
        'format': 'osrm',
        'alternates': alternates,
        'locations': [
          {'lat': from.lat, 'lon': from.lng},
          {'lat': to.lat, 'lon': to.lng},
        ],
      }),
    ),
  );

  @override
  Future<List<DirectionsRoute>> parse({required List<int> body}) async {
    read.add(body);
    final Object? json;
    try {
      json = jsonDecode(utf8.decode(body));
    } on FormatException catch (e) {
      throw DirectionsError(kind: DirectionsErrorKind.failed, message: '$e');
    }
    if (json case {'routes': final List<Object?> routes}
        when routes.isNotEmpty) {
      return [
        for (final _ in routes)
          fakeRoute([
            [_from.lon, _from.lat],
            [_to.lon, _to.lat],
          ]),
      ];
    }
    final code = json is Map ? json['code'] : null;
    throw DirectionsError(
      kind: const ['NoRoute', 'NoSegment', 'DistanceExceeded'].contains(code)
          ? DirectionsErrorKind.noRoute
          : DirectionsErrorKind.failed,
      message: '$code',
    );
  }

  @override
  void dispose() {}

  @override
  bool get isDisposed => false;
}

/// A fake relay: answers each request with [answer], and keeps what it was sent.
class _FakeRelay {
  late HttpServer server;
  final requests = <({HttpHeaders headers, String path, String body})>[];
  Future<void> Function(HttpResponse response) answer = (response) async {
    response.headers.contentType = ContentType.json;
    response.write(
      jsonEncode({
        'code': 'Ok',
        'routes': [{}, {}],
      }),
    );
  };

  Future<void> start() async {
    server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    server.listen((request) async {
      requests.add((
        headers: request.headers,
        path: request.uri.path,
        body: await utf8.decodeStream(request),
      ));
      await answer(request.response);
      await request.response.close();
    });
  }

  Uri get url => Uri.parse('http://127.0.0.1:${server.port}');

  /// Answers with [status] and the JSON [body], and [headers].
  void reply(
    int status,
    Object? body, {
    Map<String, String> headers = const {},
  }) => answer = (response) async {
    response.statusCode = status;
    headers.forEach(response.headers.set);
    response.headers.contentType = ContentType.json;
    response.write(jsonEncode(body));
  };
}

void main() {
  late _FakeRelay fake;
  late PremiumRelay relay;
  final asked = <(String, int)>[];

  setUp(() async {
    fake = _FakeRelay();
    await fake.start();
    asked.clear();
    relay = PremiumRelay(
      fake.url,
      adapters: (endpointUrl, alternates) async {
        asked.add((endpointUrl, alternates));
        return _Adapter(endpointUrl, alternates);
      },
      routeTimeout: const Duration(milliseconds: 500),
      rerouteTimeout: const Duration(milliseconds: 300),
    );
  });

  tearDown(() => fake.server.close(force: true));

  Future<List<DirectionsRoute>> route({Future<void>? abort}) =>
      relay.routes(from: _from, to: _to, abort: abort);

  test(
    "passes Mapbox's traffic-aware answer to the adapter as it came",
    () async {
      // What the relay answers with from Mapbox's `driving-traffic`; the real adapter
      // reads it in `test_rust/relay_request_test.dart`.
      final answer = File(
        '../../crates/routing_flutter/fixtures/synthetic_mapbox_driving_traffic.json',
      ).readAsBytesSync();
      fake.answer = (response) async {
        response.headers.contentType = ContentType.json;
        response.add(answer);
      };
      _Adapter.read.clear();
      final routes = await route();
      expect(routes, hasLength(2));
      expect(_Adapter.read.single, answer);
    },
  );

  test("asks /route with Ferrostar's request, and reads its routes", () async {
    final routes = await route();
    expect(routes, hasLength(2));
    expect(asked, [('${fake.url}/route', 3)]);
    final sent = fake.requests.single;
    expect(sent.path, '/route');
    final body = jsonDecode(sent.body) as Map<String, Object?>;
    expect(body['costing'], 'auto');
    expect(body['format'], 'osrm');
    expect(body['locations'], hasLength(2));
  });

  test("sends the app's User-Agent and nothing a browser would", () async {
    await route();
    final headers = fake.requests.single.headers;
    expect(headers.value(HttpHeaders.userAgentHeader), 'Cardinal/0.2.0+2');
    expect(headers.value('origin'), isNull);
    expect(headers.value('referer'), isNull);
    final names = <String>[];
    headers.forEach((name, _) => names.add(name));
    expect(names.where((n) => n.startsWith('sec-')), isEmpty);
  });

  test("a trailing slash on the relay's URL is fine", () {
    final slashed = PremiumRelay(
      Uri.parse('https://relay.example.org/base/'),
      adapters: (_, _) => throw UnimplementedError(),
    );
    expect(slashed.routeUrl.toString(), 'https://relay.example.org/base/route');
  });

  group("the router's no is the answer", () {
    for (final code in ['NoRoute', 'NoSegment', 'DistanceExceeded']) {
      test(code, () async {
        // As Valhalla passes them through: OSRM's error, with a 4xx.
        fake.reply(400, {'code': code, 'message': 'none'});
        await expectLater(
          route(),
          throwsA(
            isA<DirectionsError>().having(
              (e) => e.kind,
              'kind',
              DirectionsErrorKind.noRoute,
            ),
          ),
        );
      });
    }
  });

  group('failures, which the device can make up for', () {
    Matcher fails(String reason) => throwsA(
      isA<RelayFailure>().having((e) => e.reason, 'reason', contains(reason)),
    );

    test('the relay refusing an option', () async {
      fake.reply(400, {'error': 'option', 'message': 'avoid_polygons'});
      await expectLater(route(), fails('option'));
    });

    test('the relay refusing the User-Agent or a browser', () async {
      fake.reply(403, {'error': 'user_agent', 'message': 'no'});
      await expectLater(route(), fails('user_agent'));
    });

    test('rate-limited', () async {
      fake.reply(
        429,
        {'error': 'rate_limited', 'message': 'slow down'},
        headers: {'retry-after': '10'},
      );
      await expectLater(route(), fails('429'));
    });

    test('busy or not configured', () async {
      fake.reply(
        503,
        {'error': 'busy', 'message': 'later'},
        headers: {'retry-after': '1'},
      );
      await expectLater(route(), fails('503'));
    });

    test('the upstream failing or timing out', () async {
      fake.reply(502, {'error': 'upstream', 'message': 'status_5xx'});
      await expectLater(route(), fails('502'));
      fake.reply(504, {'error': 'upstream', 'message': 'timeout'});
      await expectLater(route(), fails('504'));
    });

    test("an answer of the router's that isn't routes or a no", () async {
      fake.reply(400, {'code': 'InvalidValue', 'message': 'bad'});
      await expectLater(route(), fails('InvalidValue'));
    });

    test("a 200 that isn't the router's", () async {
      fake.answer = (response) async => response.write('<html>');
      await expectLater(route(), fails('200'));
    });

    test('no network: nothing listening', () async {
      final port = fake.server.port;
      await fake.server.close(force: true);
      final gone = PremiumRelay(
        Uri.parse('http://127.0.0.1:$port'),
        adapters: (url, n) async => _Adapter(url, n),
      );
      await expectLater(gone.routes(from: _from, to: _to), fails('no answer'));
    });

    test('no answer in time', () async {
      fake.answer = (_) => Completer<void>().future;
      final watch = Stopwatch()..start();
      await expectLater(route(), fails('timed out'));
      expect(watch.elapsed, lessThan(const Duration(seconds: 3)));
    });

    test('a reroute with no answer in time, sooner', () async {
      fake.answer = (_) => Completer<void>().future;
      await expectLater(
        relay.reroute(
          from: _from,
          to: _to,
          request: (adapter) async => adapter.request(
            from: directionsPointOf(_from),
            to: directionsPointOf(_to),
          ),
        ),
        fails('timed out'),
      );
    });
  });

  test('a reroute asks for the best route alone', () async {
    final route = await relay.reroute(
      from: _from,
      to: _to,
      request: (adapter) async => adapter.request(
        from: directionsPointOf(_from),
        to: directionsPointOf(_to),
      ),
    );
    expect(route, isNotNull);
    expect(asked, [('${fake.url}/route', 0)]);
  });

  test('aborting ends the request, and is no failure', () async {
    fake.answer = (_) => Completer<void>().future;
    final abort = Completer<void>();
    final routes = route(abort: abort.future);
    await Future<void>.delayed(const Duration(milliseconds: 50));
    abort.complete();
    await expectLater(routes, throwsA(isA<http.RequestAbortedException>()));
  });

  test('aborted before it starts', () async {
    await expectLater(
      route(abort: Future.value()),
      throwsA(isA<http.RequestAbortedException>()),
    );
  });
}

DirectionsPoint directionsPointOf(LngLat p) =>
    DirectionsPoint(lat: p.lat, lng: p.lon);
