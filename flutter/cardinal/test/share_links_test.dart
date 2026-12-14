import 'package:cardinal/offline/offline_mode.dart';
import 'package:cardinal/routes.dart';
import 'package:cardinal/share_links.dart';
import 'package:cardinal/store/store.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import 'fakes/fake_app.dart';
import 'fakes/fake_geocoder.dart';

const _poi = Place(
  id: 'poi:28349',
  kind: 'poi',
  name: 'Bookshop',
  center: LngLat(-122.3, 47.6),
  osm: OsmElement(OsmType.node, 1),
);
const _url = 'https://cardinal.place/poi/28349';

Future<void> _open(WidgetTester tester, String link) async {
  await tester.binding.defaultBinaryMessenger.handlePlatformMessage(
    'flutter/navigation',
    SystemChannels.navigation.codec.encodeMethodCall(
      MethodCall('pushRouteInformation', {'location': link}),
    ),
    (_) {},
  );
  await tester.pumpAndSettle();
}

void main() {
  test('a POI needs a stable POI ID to share', () {
    expect(sharePlaceLink(_poi).toString(), _url);
    for (final id in [
      'osm:node/1',
      'wof:1',
      'point:1,2',
      'local:1',
      'poi:-1',
      'poi:0',
      'poi:123/456',
      'poi:18446744073709551616',
    ]) {
      expect(
        sharePlaceLink(Place(id: id, kind: 'poi', center: _poi.center)),
        isNull,
      );
    }
  });

  testWidgets('Seattle shares and opens by its Who’s On First ID', (
    tester,
  ) async {
    const seattle = Place(
      id: 'wof:101730401',
      kind: 'admin',
      name: 'Seattle',
      center: LngLat(-122.331537, 47.673455),
    );
    const url = 'https://cardinal.place/wof/101730401';
    expect(sharePlaceLink(seattle).toString(), url);
    final router = await pumpFakeApp(tester, offline: FakeGeocoder([seattle]));
    await _open(tester, url);
    expect(router.state.uri.toString(), placeLocation(seattle.id));
    expect(find.text('Seattle'), findsOneWidget);
    expect(find.byTooltip('Share place'), findsOneWidget);
  });

  testWidgets('the share sheet gets the stable link and the button bounds', (
    tester,
  ) async {
    const channel = MethodChannel('dev.fluttercommunity.plus/share');
    final messenger = tester.binding.defaultBinaryMessenger;
    MethodCall? share;
    messenger.setMockMethodCallHandler(channel, (call) async {
      share = call;
      return 'shared';
    });
    addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
    await pumpFakeApp(
      tester,
      location: placeLocation(_poi.id),
      offline: FakeGeocoder([_poi]),
    );
    await tester.tap(find.byTooltip('Share place'));
    await tester.pumpAndSettle();
    expect(share?.method, 'share');
    expect(share?.arguments['uri'], _url);
    expect(share?.arguments['originWidth'], greaterThan(0));
  });

  testWidgets(
    'a public link resolves through the geocoder and opens a normal card',
    (tester) async {
      final router = await pumpFakeApp(
        tester,
        online: FakeGeocoder([_poi]),
        offlineMode: OfflineMode.fixed(false),
      );
      await _open(tester, '$_url?from=link#fragment');
      expect(router.state.uri.toString(), placeLocation(_poi.id));
      expect(find.text(_poi.name!), findsOneWidget);
      await _open(tester, 'https://cardinal.place/poi/999');
      expect(find.text('Place not found'), findsOneWidget);
      expect(find.byTooltip('Share place'), findsNothing);
      router.pop();
      await tester.pumpAndSettle();
      expect(router.state.uri.path, '/');
    },
  );

  testWidgets('the website handoff opens POIs and areas on the same map', (
    tester,
  ) async {
    const area = Place(
      id: 'wof:101730401',
      kind: 'admin',
      name: 'Seattle',
      center: LngLat(-122.331537, 47.673455),
    );
    final router = await pumpFakeApp(
      tester,
      offline: FakeGeocoder([_poi, area]),
    );
    for (final place in [_poi, area]) {
      final handoff = sharePlaceLink(place)!
          .replace(host: 'open.cardinal.place');
      await _open(tester, handoff.toString());
      expect(router.state.uri.toString(), placeLocation(place.id));
      expect(find.text(place.name!), findsOneWidget);
    }
  });

  testWidgets('a launch link waits for the first frame of the router', (
    tester,
  ) async {
    final router = GoRouter(
      routes: [
        GoRoute(path: '/', builder: (_, _) => const Text('Home')),
        GoRoute(
          path: '/place/:id',
          builder: (_, state) => Text(state.pathParameters['id']!),
        ),
      ],
    );
    addTearDown(router.dispose);
    final links = ShareLinkObserver(router);
    await links.didPushRouteInformation(RouteInformation(uri: Uri.parse(_url)));
    // Restoration can leave the navigator unmounted for the first frame.
    await tester.pumpWidget(const SizedBox());
    await tester.pumpWidget(MaterialApp.router(routerConfig: router));
    await tester.pumpAndSettle();
    expect(find.text(_poi.id), findsOneWidget);
  });

  testWidgets('a cold voice link survives a frame before restoration', (
    tester,
  ) async {
    final router = GoRouter(
      routes: [GoRoute(path: '/', builder: (_, _) => const Text('Home'))],
    );
    addTearDown(router.dispose);
    final uri = Uri.parse(
      "https://cardinal.place/voice/${'0' * 32}#${'A' * 43}&name=Alex",
    );
    await ShareLinkObserver(router)
        .didPushRouteInformation(RouteInformation(uri: uri));
    await tester.pumpWidget(const SizedBox());
    await tester.pumpWidget(MaterialApp.router(routerConfig: router));
    await tester.pumpAndSettle();
    expect(find.textContaining('Alex'), findsOneWidget);
    expect(router.state.uri.toString(), '/');
    await tester.pageBack();
    await tester.pumpAndSettle();
    expect(find.text('Home'), findsOneWidget);
  });

  testWidgets('the voice key never enters router state', (tester) async {
    final router = await pumpFakeApp(tester);
    final path = "https://cardinal.place/voice/${'0' * 32}";
    await _open(tester, "$path#${'A' * 43}");
    expect(find.textContaining('Ride with \u2068a friend'), findsOneWidget);
    expect(router.state.uri.toString(), '/');
    Navigator.of(tester.element(find.text('Shared voice'))).pop();
    await tester.pumpAndSettle();
    await _open(
      tester,
      "${path.replaceFirst('cardinal.place', 'open.cardinal.place')}#${'A' * 43}&name=Alex",
    );
    expect(find.textContaining('Alex'), findsOneWidget);
    expect(router.state.uri.toString(), '/');
    Navigator.of(tester.element(find.text('Shared voice'))).pop();
    await tester.pumpAndSettle();
    await _open(tester, path);
    expect(find.textContaining('incomplete'), findsOneWidget);
    expect(router.state.uri.toString(), '/');
  });

  testWidgets('unrecognized web links cannot open internal routes', (
    tester,
  ) async {
    final router = await pumpFakeApp(tester);
    for (final link in [
      'https://cardinal.place/voice/abc#key',
      'https://cardinal.place/poi/001',
      'https://cardinal.place/poi/28349/directions',
      'https://cardinal.place/place/local%3A1',
      'https://cardinal.place.example/poi/28349',
      'http://cardinal.place/poi/28349',
    ]) {
      await _open(tester, link);
      expect(router.state.uri.path, '/');
    }
  });
}
