// An answer with congestion, from a router that reports it (our own, once Valinor has
// GTFS-RT traffic), read by Ferrostar's real adapter in the routing library, has its
// congestion along each route. The answer is the routing crate's synthetic one.
//
// Build the host library first, as for `navigation_test.dart`.
import 'dart:convert';
import 'dart:io';

import 'package:cardinal/directions/route_source.dart';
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

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  setUpAll(() async {
    await RustLib.init(externalLibrary: ExternalLibrary.open(library()));
  });

  test('an answer with congestion has it along each route', () async {
    final answer = File(
      '../../crates/routing_flutter/fixtures/synthetic_osrm_congestion.json',
    ).readAsBytesSync();
    final json = jsonDecode(utf8.decode(answer)) as Map<String, Object?>;
    // As `OfflineRouteSource` reads its router's answers for driving.
    final adapter = DirectionsAdapter.valhalla(
      endpointUrl: 'offline:route',
      costing: TravelMode.driving.costing!,
      alternates: 3,
      language: 'en-US',
      units: DistanceUnits.miles,
      wheelchair: false,
    );
    final routes = await adapter.parse(body: answer);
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
