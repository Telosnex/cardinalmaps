// The request the premium relay is sent, made by Ferrostar's real adapter in the
// routing library: every key it has must be one the relay keeps or drops
// (`validate` in `deploy/premium-relay/src/route_request.rs`, branch premium-relay),
// or the relay refuses it (400 `option`) and every drive falls back to the device.
//
// And Mapbox's traffic-aware answer, as the relay passes it on, read by the same real
// adapter through the relay's client, from a fake relay on the loopback.
//
// Build the host library first, as for `navigation_test.dart`.
import 'dart:convert';
import 'dart:io';

import 'package:cardinal/directions/premium_relay.dart';
import 'package:cardinal/directions/route_source.dart';
import 'package:cardinal/store/store.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:routing/routing.dart';
// ignore: implementation_imports
import 'package:routing/src/rust/frb_generated.dart';

String library() {
  final name = Platform.isMacOS
      ? 'librouting_flutter.dylib'
      : Platform.isWindows
      ? 'routing_flutter.dll'
      : 'librouting_flutter.so';
  return '../../crates/target/release/$name';
}

/// The top-level keys the relay keeps, and the one it drops.
const _relayKeys = {
  'costing',
  'locations',
  'costing_options',
  'alternates',
  'format',
  'banner_instructions',
  'voice_instructions',
  'filters',
  'language',
  'units',
  'directions_type',
  'date_time',
  'elevation_interval',
  'valinor_leg_details',
};

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  setUpAll(() async {
    await RustLib.init(externalLibrary: ExternalLibrary.open(library()));
  });

  test(
    "the relay takes Ferrostar's driving request as the app makes it",
    () async {
      final made = <(String, int)>[];
      late DirectionsRequest request;
      final relay = PremiumRelay.withSettings(
        Uri.parse('https://relay.example.org'),
        settings: SettingsStore.inMemory(),
      );
      for (final alternates in [ValhallaAdapters.alternates, 0]) {
        // As `ValhallaAdapters.of` makes it for driving (which loads the library its own
        // way, so it can't be called here).
        final adapter = DirectionsAdapter.valhalla(
          endpointUrl: relay.routeUrl.toString(),
          costing: TravelMode.driving.costing!,
          alternates: alternates,
          language: 'en-US',
          units: DistanceUnits.miles,
          wheelchair: false,
        );
        request = adapter.request(
          from: const DirectionsPoint(lat: 47.62, lng: -122.35),
          to: const DirectionsPoint(lat: 47.66, lng: -122.30),
        );
        made.add((request.url, alternates));
        final body =
            jsonDecode(utf8.decode(request.body)) as Map<String, Object?>;
        expect(
          _relayKeys.containsAll(body.keys),
          isTrue,
          reason: '${body.keys}',
        );
        expect(body['costing'], 'auto');
        expect(body['format'], 'osrm');
        expect(body['locations'], hasLength(2));
        expect(body.containsKey('costing_options'), isFalse);
      }
      expect(made.map((m) => m.$1).toSet(), {
        'https://relay.example.org/route',
      });
      // What goes with it is Ferrostar's: nothing a browser would send.
      for (final name in request.headers.keys) {
        expect(
          name.toLowerCase(),
          isNot(anyOf('origin', 'referer', 'user-agent')),
        );
      }
    },
  );

  test("Mapbox's traffic-aware answer, through the relay's client, has its "
      'congestion along each route', () async {
    final answer = File(
      '../../crates/routing_flutter/fixtures/synthetic_mapbox_driving_traffic.json',
    ).readAsBytesSync();
    final json = jsonDecode(utf8.decode(answer)) as Map<String, Object?>;
    // The test binding answers every HTTP request with a 400; this one is real, to
    // the loopback.
    final overrides = HttpOverrides.current;
    HttpOverrides.global = null;
    addTearDown(() => HttpOverrides.global = overrides);
    final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    addTearDown(() => server.close(force: true));
    server.listen((request) async {
      await request.drain<void>();
      request.response.headers.contentType = ContentType.json;
      request.response.add(answer);
      await request.response.close();
    });
    final relay = PremiumRelay(
      Uri.parse('http://127.0.0.1:${server.port}'),
      adapters: (endpointUrl, alternates) async => DirectionsAdapter.valhalla(
        endpointUrl: endpointUrl,
        costing: TravelMode.driving.costing!,
        alternates: alternates,
        language: 'en-US',
        units: DistanceUnits.miles,
        wheelchair: false,
      ),
    );
    final routes = await relay.routes(
      from: const LngLat(1.0, 1.0),
      to: const LngLat(1.002875, 1.008624),
    );
    expect(routes, hasLength(2));
    for (final (i, route) in routes.indexed) {
      final leg =
          ((json['routes']! as List)[i] as Map)['legs'] as List<Object?>;
      final words = [
        for (final l in leg)
          ...(((l as Map)['annotation'] as Map)['congestion'] as List)
              .cast<String>(),
      ];
      expect(route.congestion, hasLength(route.geometry.length - 1));
      expect(route.congestion.map((c) => c.name), words);
      expect(route.congestion, contains(DirectionsCongestion.moderate));
      // Its runs say their traffic, and some are slowed.
      expect(route.runs, isNotEmpty);
      expect(route.runs.every((run) => run.congestion != null), isTrue);
      expect(
        route.runs.where(
          (run) => run.congestion == DirectionsCongestion.moderate,
        ),
        isNotEmpty,
      );
    }
  });
}
