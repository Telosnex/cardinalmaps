import 'dart:async';
import 'dart:typed_data';

import 'package:cardinal/directions/directions.dart';
import 'package:cardinal/directions/route_source.dart';
import 'package:cardinal/directions/traffic.dart';
import 'package:cardinal/offline/offline_mode.dart';
import 'package:cardinal/premium/entitlements.dart';
import 'package:cardinal/premium/purchases.dart';
import 'package:cardinal/store/store.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:routing/routing.dart';

import '../fakes/fake_location.dart';
import '../fakes/fake_purchases.dart';
import '../fakes/fake_routes.dart';
import '../fakes/fake_transit.dart';

const _from = LngLat(-122.35, 47.62);
const _to = LngLat(-122.30, 47.66);

final _traffic = fakeRoute([
  [-122.35, 47.62],
  [-122.30, 47.66],
], duration: 900);
final _local = fakeRoute([
  [-122.35, 47.62],
  [-122.30, 47.66],
], duration: 700);

/// A relay that answers, or fails, as the test says.
class _Relay implements TrafficRelay {
  /// Thrown, if set; otherwise [_traffic].
  Object? error;
  int asked = 0;
  int rerouted = 0;
  Future<void>? abort;

  @override
  Future<List<DirectionsRoute>> routes({
    required LngLat from,
    required LngLat to,
    Future<void>? abort,
  }) async {
    asked++;
    this.abort = abort;
    if (error case final error?) throw error;
    return [_traffic];
  }

  @override
  Future<DirectionsRoute> reroute({
    required LngLat from,
    required LngLat to,
    required Future<DirectionsRequest> Function(DirectionsAdapter adapter)
    request,
  }) async {
    rerouted++;
    if (error case final error?) throw error;
    return _traffic;
  }
}

void main() {
  late FakeRoutes local;
  late _Relay relay;

  setUp(() {
    local = FakeRoutes(immediately: [_local]);
    relay = _Relay();
  });

  Future<TrafficRouteSource> source({
    bool active = true,
    bool unavailable = false,
    bool offline = false,
    bool withRelay = true,
  }) async => TrafficRouteSource(
    local: local,
    entitlements: unavailable
        ? Entitlements(const NoPurchases())
        : active
        ? await activeEntitlements()
        : await fakeEntitlements(),
    relay: withRelay ? relay : null,
    offlineMode: OfflineMode.fixed(offline),
  );

  Future<TrafficAnswer> drive(
    TrafficRouteSource routes, {
    TravelMode mode = TravelMode.driving,
    Future<void>? abort,
  }) => routes.trafficRoutes(
    mode: mode,
    wheelchair: false,
    from: _from,
    to: _to,
    abort: abort,
  );

  test('premium, online, with a relay: traffic-aware routes', () async {
    final answer = await drive(await source());
    expect(answer.routes, [_traffic]);
    expect(answer.withoutTraffic, isFalse);
    expect(local.asked, isEmpty);
  });

  for (final (name, error) in [
    ('no network', const RelayFailure('no answer (SocketException)')),
    ('a timeout', const RelayFailure('timed out')),
    ('a 5xx', const RelayFailure('status 503: busy')),
    ('a 4xx refusal', const RelayFailure('status 400: option')),
    ('rate-limited', const RelayFailure('status 429: rate_limited')),
  ]) {
    test('$name: the device\'s routes, without traffic', () async {
      relay.error = error;
      final answer = await drive(await source());
      expect(answer.routes, [_local]);
      expect(answer.withoutTraffic, isTrue);
      expect(local.asked, hasLength(1));
    });
  }

  test('a failure outside the downloaded regions shows that error', () async {
    relay.error = const RelayFailure('timed out');
    final routes = await source();
    final outside = TrafficRouteSource(
      local: _Throwing(const OutsideOfflineArea()),
      entitlements: routes.entitlements,
      relay: relay,
      offlineMode: OfflineMode.fixed(false),
    );
    await expectLater(drive(outside), throwsA(isA<OutsideOfflineArea>()));
  });

  test("the router's no is the answer: no fallback", () async {
    relay.error = const DirectionsError(
      kind: DirectionsErrorKind.noRoute,
      message: 'NoRoute',
    );
    await expectLater(drive(await source()), throwsA(isA<DirectionsError>()));
    expect(local.asked, isEmpty);
  });

  test('an abort is passed on, and nothing falls back', () async {
    relay.error = http.RequestAbortedException();
    final abort = Completer<void>().future;
    await expectLater(
      drive(await source(), abort: abort),
      throwsA(isA<http.RequestAbortedException>()),
    );
    expect(relay.abort, same(abort));
    expect(local.asked, isEmpty);
  });

  test('offline mode on: the device only, and no note', () async {
    final answer = await drive(await source(offline: true));
    expect(relay.asked, 0);
    expect(answer.routes, [_local]);
    expect(answer.withoutTraffic, isFalse);
  });

  test('premium inactive or unavailable: the device, no note', () async {
    for (final routes in [
      await source(active: false),
      await source(unavailable: true),
    ]) {
      final answer = await drive(routes);
      expect(answer.withoutTraffic, isFalse);
    }
    expect(relay.asked, 0);
    expect(local.asked, hasLength(2));
  });

  test('no relay configured: the device, no note', () async {
    final answer = await drive(await source(withRelay: false));
    expect(answer.routes, [_local]);
    expect(answer.withoutTraffic, isFalse);
  });

  test('other modes never ask the relay', () async {
    final routes = await source();
    for (final mode in [TravelMode.walking, TravelMode.cycling]) {
      expect((await drive(routes, mode: mode)).withoutTraffic, isFalse);
    }
    expect(relay.asked, 0);
  });

  test(
    'offline mode toggled mid-session counts from the next request',
    () async {
      final mode = OfflineMode(SettingsStore.inMemory());
      final routes = TrafficRouteSource(
        local: local,
        entitlements: await activeEntitlements(),
        relay: relay,
        offlineMode: mode,
      );
      await drive(routes);
      expect(relay.asked, 1);
      await mode.set(true);
      await drive(routes);
      expect(relay.asked, 1);
      await mode.set(false);
      await drive(routes);
      expect(relay.asked, 2);
    },
  );

  group('reroutes', () {
    Future<DirectionsRoute> reroute(TrafficRouteSource routes) {
      final answer = routes.reroute(
        mode: TravelMode.driving,
        wheelchair: false,
        from: _from,
        to: _to,
        request: (_) async =>
            DirectionsRequest(url: 'x', headers: const {}, body: Uint8List(0)),
      );
      return answer;
    }

    test('go to the relay', () async {
      relay.error = null;
      final routes = await source();
      unawaited(reroute(routes));
      await pumpEventQueue();
      expect(relay.rerouted, 1);
      expect(local.rerouted, isEmpty);
    });

    test('fall back to the device silently', () async {
      relay.error = const RelayFailure('timed out');
      final routes = await source();
      unawaited(reroute(routes));
      await pumpEventQueue();
      expect(relay.rerouted, 1);
      expect(local.rerouted, hasLength(1));
    });

    test('in offline mode, stay on the device', () async {
      final routes = await source(offline: true);
      unawaited(reroute(routes));
      await pumpEventQueue();
      expect(relay.rerouted, 0);
      expect(local.rerouted, hasLength(1));
    });
  });

  group('directions', () {
    test(
      'say a fallback is without traffic, and a relay route is not',
      () async {
        final routes = await source();
        final directions = Directions(
          routes: routes,
          transit: FakeTransit(),
          location: FakeLocation(),
        );
        directions
          ..setEndpoint(RouteField.from, const RouteEndpoint.myLocation(_from))
          ..setEndpoint(RouteField.to, const RouteEndpoint.myLocation(_to));
        await pumpEventQueue();
        expect(directions.routes, [_traffic]);
        expect(directions.withoutTraffic, isFalse);

        relay.error = const RelayFailure('timed out');
        directions.swap();
        await pumpEventQueue();
        expect(directions.routes, [_local]);
        expect(directions.withoutTraffic, isTrue);
        // Selecting keeps it.
        directions.select(0);
        expect(directions.withoutTraffic, isTrue);
        directions.dispose();
      },
    );
  });

  test('the premium feature is traffic routing', () {
    expect(PremiumFeature.trafficRouting.online, isFalse);
    expect(PremiumFeature.satellite.online, isTrue);
  });
}

/// A device router that can't route the trip.
class _Throwing implements RouteSource {
  _Throwing(this.error);

  final Object error;

  @override
  Future<List<DirectionsRoute>> routes({
    required TravelMode mode,
    required bool wheelchair,
    required LngLat from,
    required LngLat to,
    Future<void>? abort,
  }) async => throw error;

  @override
  Future<DirectionsRoute> reroute({
    required TravelMode mode,
    required bool wheelchair,
    required LngLat from,
    required LngLat to,
    required Future<DirectionsRequest> Function(DirectionsAdapter adapter)
    request,
  }) async => throw error;
}
