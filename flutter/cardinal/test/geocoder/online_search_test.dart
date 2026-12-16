import 'dart:async';

import 'package:cardinal/directions/map_requests.dart';
import 'package:cardinal/geocoder/geocoder.dart';
import 'package:cardinal/map/location.dart';
import 'package:cardinal/offline/offline_mode.dart';
import 'package:cardinal/routes.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';
import 'package:material_ui/material_ui.dart';

import '../directions/picker_harness.dart' show destination, viaFreeway;
import '../fakes/fake_app.dart';
import '../fakes/fake_geocoder.dart';
import '../fakes/fake_location.dart';
import '../fakes/fake_map.dart';
import '../fakes/fake_routes.dart';
import '../fakes/fake_transit.dart';

/// A close zoom around the point My Location moved the map to. Sparkle wraps
/// each corner's longitude independently.
class _Map extends FakeMap {
  @override
  ({double lng, double lat})? screenToLngLat(Offset position) {
    final center = flownTo;
    if (center == null) return null;
    final lng = center.lng + (position.dx - appScreen.width / 2) * 1e-6;
    return (
      lng: lng > 180 ? lng - 360 : lng,
      lat: center.lat - position.dy * 1e-6,
    );
  }
}

void main() {
  const here = Fix(lng: -122.332146, lat: 47.606289, accuracy: 3);
  const area = '-122.35,47.6,-122.3,47.65';
  late OnlineGeocoder online;
  late List<Uri> requests;

  setUp(() {
    requests = [];
    online = OnlineGeocoder(
      Uri.parse('https://example.org'),
      client: MockClient((request) async {
        requests.add(request.url);
        return http.Response('{"results":[]}', 200);
      }),
    );
  });
  tearDown(() => online.close());

  void expectSearch(String text, String viewport) {
    final uri = requests.single;
    expect(uri.path, '/v1/search');
    expect(uri.queryParameters['q'], text);
    expect(uri.queryParameters['viewport'], viewport);
    expect(uri.queryParameters, isNot(contains('focus')));
  }

  for (final offline in [false, true]) {
    testWidgets('search after My Location, offline mode $offline', (
      tester,
    ) async {
      final map = _Map();
      const dateLine = Fix(lng: 179.99995, lat: 47.606289, accuracy: 3);
      final fix = offline ? dateLine : here;
      await pumpFakeApp(
        tester,
        map: map,
        mapButtons: true,
        locationSource: FakeLocation(now: fix),
        online: online,
        offlineMode: OfflineMode.fixed(offline),
      );
      await tester.pumpAndSettle();
      await tester.tap(find.byTooltip('My location'));
      await tester.pumpAndSettle();
      expect(map.flownTo?.lng, fix.lng);
      await tester.tap(find.byType(SearchBar));
      await tester.enterText(find.byType(TextField), 'coffee');
      await tester.pump(const Duration(milliseconds: 300));
      await tester.pumpAndSettle();
      if (offline) {
        expect(requests, isEmpty);
        await tester.tap(find.text('Search online'));
        await tester.pumpAndSettle();
      }
      expectSearch('coffee', offline ? '179.95,47.6,180.0,47.65' : area);
    });
  }

  testWidgets('Directions from My Location only sends the origin cell', (
    tester,
  ) async {
    const origin = Fix(lng: 0.512345, lat: 2.009175, accuracy: 3);
    final store = fakeStore();
    await store.places.put(destination);
    final router = await pumpFakeApp(
      tester,
      store: store,
      online: online,
      offlineMode: OfflineMode.fixed(false),
      locationSource: FakeLocation(now: origin),
      routes: FakeRoutes(immediately: [viaFreeway]),
      transit: FakeTransit(immediately: fakePlan(journeys: 1)),
    );
    await tester.pumpAndSettle();
    unawaited(router.push(directionsLocation(destination.id)));
    await tester.pumpAndSettle();
    await tester.tap(find.text('To'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(EditableText), 'museum');
    await tester.pump(const Duration(milliseconds: 300));
    await tester.pumpAndSettle();
    expectSearch('museum', '0.5,2.0,0.55,2.05');
  });

  testWidgets('an incoming address only sends the current cell', (
    tester,
  ) async {
    final store = fakeStore();
    final router = await pumpFakeApp(tester, store: store);
    final maps = MapRequests(
      router: router,
      places: store.places,
      offline: FakeGeocoder(),
      online: online,
      offlineMode: OfflineMode.fixed(false),
      location: FakeLocation(now: here),
      endTrip: () async {},
    );
    await maps.open(const PlaceRequest(RequestedPlace.query('Main St')));
    await tester.pump();
    expectSearch('Main St', area);
    await tester.pump(const Duration(seconds: 10));
    await tester.pumpAndSettle();
  });
}
