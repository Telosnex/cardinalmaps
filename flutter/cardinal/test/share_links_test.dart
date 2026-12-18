import 'dart:convert';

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

// Also exercised by deploy/cardinal-place/worker.test.js.
const _addressUrl =
    'https://cardinal.place/address/'
    'eyJhZGRyZXNzIjoiQmFobmhvZnN0cmFzc2UgNCwgVW5pdCAzLCA4MDAxIFrDvHJpY2giLCJsYXQiOjQ3LjM3LCJsb24iOjguNTR9';
const _address = Place(
  id: 'osm:way/42',
  kind: 'address',
  center: LngLat(8.54, 47.37),
  countryCode: 'CH',
  address: Address(
    street: 'Bahnhofstrasse',
    housenumber: '4',
    unit: '3',
    postcode: '8001',
  ),
  admins: [AdminRef(id: 'wof:1', placetype: 'locality', name: 'Zürich')],
  tags: {'note': 'private'},
);

String _addressLink(Object? value) =>
    'https://cardinal.place/address/${base64Url.encode(utf8.encode(jsonEncode(value))).replaceAll('=', '')}';

class _NoLookup extends FakeGeocoder {
  @override
  Future<Place?> place(String id, {String? lang, Future<void>? abort}) =>
      fail('Unexpected lookup of $id');
}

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
  const pinUrl = 'https://cardinal.place/pin/47.620500,-122.349300';
  final pin = droppedPin(const LngLat(-122.3493, 47.6205))!;

  testWidgets('a saved pin sends only coordinates to the share sheet', (
    tester,
  ) async {
    final store = fakeStore();
    await store.places.put(pin);
    await store.saved.savePlace(pin.id);
    final copy = (await store.saved.watch().first).allPlaces.single;
    await store.saved.edit(copy, name: 'Private name', note: 'Private note');
    const channel = MethodChannel('dev.fluttercommunity.plus/share');
    final messenger = tester.binding.defaultBinaryMessenger;
    MethodCall? share;
    messenger.setMockMethodCallHandler(channel, (call) async {
      share = call;
      return 'shared';
    });
    addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
    await pumpFakeApp(tester, store: store, location: placeLocation(pin.id));
    await tester.tap(find.byTooltip('Share place'));
    await tester.pumpAndSettle();
    expect(share?.arguments['uri'], pinUrl);
    expect(share?.arguments.toString(), isNot(contains('Private')));
  });

  testWidgets('pin links open offline and ignore query and fragment labels', (
    tester,
  ) async {
    final store = fakeStore();
    final named = pointPlace(pin.center, name: 'Imported');
    await store.places.put(named);
    final router = await pumpFakeApp(
      tester,
      store: store,
      online: _NoLookup(),
      offline: _NoLookup(),
    );
    for (final host in ['cardinal.place', 'open.cardinal.place']) {
      await _open(
        tester,
        "${pinUrl.replaceFirst('cardinal.place', host)}?name=Private#name=Secret",
      );
      expect(router.state.uri.toString(), placeLocation(pin.id));
      expect(find.text('Dropped pin'), findsOneWidget);
      expect(find.text('47.620500, -122.349300'), findsOneWidget);
      expect(store.places.cached(pin.id), pin);
      expect(store.places.cached(named.id), named);
      expect(sharePlaceLink(store.places.cached(pin.id)!).toString(), pinUrl);
      router.pop();
      await tester.pumpAndSettle();
    }
  });

  testWidgets('only canonical, in-range coordinate pairs open pins', (
    tester,
  ) async {
    final router = await pumpFakeApp(tester);
    for (final value in [
      'NaN,0.000000',
      '0.000000,Infinity',
      '90.000001,0.000000',
      '0.000000,-180.000001',
      '01.000000,2.000000',
      '-0.000000,0.000000',
      '1e2,2',
      '1.000000,2.000000,Name',
      '1.000000,2.000000/Name',
      '1.000000,2.000000%20',
    ]) {
      await _open(tester, 'https://cardinal.place/pin/$value');
      expect(router.state.uri.path, '/', reason: value);
    }
    await _open(tester, 'https://cardinal.place/pin/-90.000000,-180.000000');
    expect(find.text('-90.000000, -180.000000'), findsOneWidget);
  });

  testWidgets(
    'addresses share the formatted address and pin and open offline',
    (tester) async {
      expect(sharePlaceLink(_address).toString(), _addressUrl);
      final store = fakeStore();
      await store.places.put(_address);
      final pin = pointPlace(_address.center, name: 'My pin');
      await store.places.put(pin);
      final geocoder = FakeGeocoder([_address]);
      final router = await pumpFakeApp(
        tester,
        store: store,
        location: placeLocation(_address.id),
        online: _NoLookup(),
        offline: geocoder,
      );
      expect(find.byTooltip('Share place'), findsOneWidget);
      expect(find.text('Bahnhofstrasse 4, Unit 3'), findsOneWidget);
      await _open(tester, _addressUrl);
      final id = router.state.pathParameters['id']!;
      final received = store.places.cached(id)!;
      expect(received.center, _address.center);
      expect(received.name, 'Bahnhofstrasse 4, Unit 3, 8001 Zürich');
      expect(find.text(received.name!), findsOneWidget);
      expect(find.textContaining('Shared address'), findsOneWidget);
      expect(sharePlaceLink(received).toString(), _addressUrl);
      expect(router.state.uri.toString(), placeLocation(id));
      expect(id, isNot(contains(Uri.parse(_addressUrl).pathSegments.last)));
      geocoder.results = [
        _address,
        const Place(
          id: 'poi:5',
          name: 'Not the label',
          kind: 'poi',
          countryCode: 'CH',
          address: Address(
            street: 'Bahnhofstrasse',
            housenumber: '4',
            unit: '5',
          ),
          center: LngLat(8.5401, 47.37),
        ),
      ];
      final other = _addressLink({
        'address': 'Bahnhofstrasse 4, Unit 5',
        'lat': 47.37,
        'lon': 8.54,
      });
      await _open(
        tester,
        other.replaceFirst('cardinal.place', 'open.cardinal.place'),
      );
      expect(find.text('Bahnhofstrasse 4, Unit 5'), findsOneWidget);
      expect(store.places.cached(id), received);
      expect(store.places.cached(pin.id), pin);
      expect(geocoder.asked, [received.name, 'Bahnhofstrasse 4, Unit 5']);
    },
  );

  testWidgets('only exact nearby matches become shared addresses online', (
    tester,
  ) async {
    final store = fakeStore();
    final online = FakeGeocoder([_address]);
    final offline = FakeGeocoder();
    final router = await pumpFakeApp(
      tester,
      store: store,
      online: online,
      offline: offline,
      offlineMode: OfflineMode.fixed(false),
    );
    const canonical = 'Bahnhofstrasse 4, Unit 3, 8001 Zürich';
    for (final (text, lat) in [
      ('Private label', 47.37),
      ('Private label, $canonical', 47.37),
      ('Bahnhofstrasse 4, Unit 5, 8001 Zürich', 47.37),
      ('Bahnhofstrasse 4, Unit 3, 8001 Zürich ', 47.37),
      (canonical, 47.371),
    ]) {
      await _open(
        tester,
        _addressLink({'address': text, 'lat': lat, 'lon': 8.54}),
      );
      final pin = droppedPin(LngLat(8.54, lat))!;
      expect(router.state.uri.toString(), placeLocation(pin.id));
      expect(find.text('Dropped pin'), findsOneWidget);
      expect(find.textContaining('Private'), findsNothing);
      expect(
        sharePlaceLink(store.places.cached(pin.id)!)!.path,
        startsWith('/pin/'),
      );
      router.pop();
      await tester.pumpAndSettle();
    }
    await _open(tester, _addressUrl);
    expect(find.text(canonical), findsOneWidget);
    expect(online.asked, hasLength(6));
    expect(offline.asked, isEmpty);
  });

  testWidgets('an offline miss falls back to a pin without an online lookup', (
    tester,
  ) async {
    final online = FakeGeocoder([_address]);
    final offline = FakeGeocoder();
    await pumpFakeApp(tester, online: online, offline: offline);
    await _open(tester, _addressUrl);
    expect(find.text('Dropped pin'), findsOneWidget);
    expect(offline.asked, hasLength(1));
    expect(online.asked, isEmpty);
  });

  testWidgets('invalid addresses do not open cards', (tester) async {
    final router = await pumpFakeApp(tester);
    const valid = {'address': '4 Main St', 'lat': 0, 'lon': 0};
    for (final link in [
      'https://cardinal.place/address/!bad',
      'https://cardinal.place/address/_w',
      'https://cardinal.place/address/${'A' * 1537}',
      '$_addressUrl/extra',
      _addressLink(null),
      _addressLink({'address': '4 Main St'}),
      _addressLink({...valid, 'address': 123}),
      _addressLink({...valid, 'address': ' '}),
      _addressLink({...valid, 'address': 'A' * 321}),
      _addressLink({...valid, 'address': 'A\nB'}),
      _addressLink({...valid, 'address': 'A\u202eB'}),
      _addressLink({...valid, 'lat': '1'}),
      _addressLink({...valid, 'lat': -91}),
      _addressLink({...valid, 'lon': 181}),
    ]) {
      await _open(tester, link);
      expect(router.state.uri.path, '/');
    }
  });

  test('addresses need display text and valid coordinates to share', () {
    for (final point in [const LngLat(0, double.nan), const LngLat(-181, 1)]) {
      expect(
        sharePlaceLink(
          Place(
            id: 'local:1',
            kind: 'address',
            address: _address.address,
            center: point,
          ),
        ),
        isNull,
      );
    }
    expect(
      sharePlaceLink(
        Place(id: 'local:2', kind: 'address', center: _address.center),
      ),
      isNull,
    );
  });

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
    expect(find.textContaining('Alex'), findsNothing);
    expect(find.text('Report voice'), findsOneWidget);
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
    expect(find.textContaining('Alex'), findsNothing);
    expect(find.text('Report voice'), findsOneWidget);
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
