// The directions sheet when the relay can't give traffic-aware routes and the device's
// router gives them instead (see `docs/offline-mode.md`).
import 'package:cardinal/directions/option_row.dart';
import 'package:cardinal/directions/traffic.dart';
import 'package:cardinal/map/location.dart';
import 'package:cardinal/offline/offline_mode.dart';
import 'package:cardinal/premium/entitlements.dart';
import 'package:cardinal/routes.dart';
import 'package:cardinal/store/store.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:routing/routing.dart';

import '../fakes/fake_app.dart';
import '../fakes/fake_location.dart';
import '../fakes/fake_purchases.dart';
import '../fakes/fake_routes.dart';
import '../fakes/fake_transit.dart';

final _destination = Place(
  id: 'poi:1',
  kind: 'poi',
  name: 'Chu Minh',
  center: const LngLat(1, 4),
);

final _best = fakeRoute(
  [
    [0.5, 2],
    [1, 4],
  ],
  distance: 10460,
  duration: 672,
);
final _other = fakeRoute(
  [
    [0.5, 2],
    [1.5, 3],
    [1, 4],
  ],
  distance: 12000,
  duration: 900,
);

/// A relay that fails, or answers with [_best] and [_other].
class _Relay implements TrafficRelay {
  _Relay({required this.fails});

  bool fails;
  int asked = 0;

  @override
  Future<List<DirectionsRoute>> routes({
    required LngLat from,
    required LngLat to,
    Future<void>? abort,
  }) async {
    asked++;
    if (fails) throw const RelayFailure('timed out');
    return [_best, _other];
  }

  @override
  Future<DirectionsRoute> reroute({
    required LngLat from,
    required LngLat to,
    required Future<DirectionsRequest> Function(DirectionsAdapter adapter)
    request,
  }) async => throw const RelayFailure('timed out');
}

void main() {
  Future<double> open(
    WidgetTester tester, {
    required _Relay relay,
    required Entitlements entitlements,
  }) async {
    final store = fakeStore();
    await store.places.put(_destination);
    await pumpFakeApp(
      tester,
      store: store,
      routes: TrafficRouteSource(
        local: FakeRoutes(immediately: [_best, _other]),
        entitlements: entitlements,
        relay: relay,
        offlineMode: OfflineMode.fixed(false),
      ),
      transit: FakeTransit(immediately: fakePlan(journeys: 1)),
      locationSource: FakeLocation(
        now: const Fix(lng: 0.5, lat: 2, accuracy: 3),
      ),
      location: placeLocation(_destination.id),
    );
    await tester.tap(find.text('Directions'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 500));
    await tester.pumpAndSettle();
    return tester.getSize(find.byType(OptionRow).first).height;
  }

  testWidgets("the device's routes say, in their captions, they're without "
      'traffic, in rows as tall as traffic-aware ones', (tester) async {
    final entitlements = (await tester.runAsync(activeEntitlements))!;
    final relay = _Relay(fails: false);
    final height = await open(tester, relay: relay, entitlements: entitlements);
    expect(relay.asked, 1);
    expect(find.text('6.5 mi · Fastest · Shortest'), findsOneWidget);
    expect(find.textContaining('Without traffic'), findsNothing);

    relay.fails = true;
    final fallback = await open(
      tester,
      relay: relay,
      entitlements: entitlements,
    );
    expect(relay.asked, 2);
    expect(
      find.text('6.5 mi · Fastest · Shortest · Without traffic'),
      findsOneWidget,
    );
    expect(
      find.text('7.5 mi · 4 min slower · Without traffic'),
      findsOneWidget,
    );
    expect(fallback, height);
  });

  testWidgets('without premium, no note', (tester) async {
    final entitlements = (await tester.runAsync(fakeEntitlements))!;
    final relay = _Relay(fails: true);
    await open(tester, relay: relay, entitlements: entitlements);
    expect(relay.asked, 0);
    expect(find.text('6.5 mi · Fastest · Shortest'), findsOneWidget);
    expect(find.textContaining('Without traffic'), findsNothing);
  });
}
