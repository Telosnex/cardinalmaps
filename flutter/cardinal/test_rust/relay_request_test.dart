// The request the premium relay is sent, made by Ferrostar's real adapter in the
// routing library: every key it has must be one the relay keeps or drops
// (`validate` in `deploy/premium-relay/src/route_request.rs`, branch premium-relay),
// or the relay refuses it (400 `option`) and every drive falls back to the device.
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
}
