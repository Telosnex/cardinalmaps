/// Each gated surface in each entitlement state, as `docs/premium.md` lists them.
library;

import 'dart:async';

import 'package:cardinal/directions/route_source.dart';
import 'package:cardinal/directions/traffic.dart';
import 'package:cardinal/map/layers.dart';
import 'package:cardinal/premium/entitlements.dart';
import 'package:cardinal/premium/paywall.dart';
import 'package:cardinal/premium/premium_badge.dart';
import 'package:cardinal/premium/purchases.dart';
import 'package:cardinal/store/store.dart';
import 'package:cardinal/transit/nearby_page.dart';
import 'package:fake_async/fake_async.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:routing/routing.dart';

import '../fakes/fake_place_store.dart';
import '../fakes/fake_purchases.dart';
import '../fakes/fake_routes.dart';
import '../fakes/fake_saved_store.dart';

void main() {
  group('the Topo row', () {
    Future<SettingsStore> pumpPicker(
      WidgetTester tester,
      Entitlements entitlements, [
      SettingsStore? stored,
    ]) async {
      final settings = stored ?? SettingsStore.inMemory();
      await tester.pumpWidget(
        PremiumScope(
          entitlements: entitlements,
          child: MaterialApp(
            home: Scaffold(
              body: Align(
                alignment: Alignment.bottomCenter,
                child: LayerPicker(
                  settings: settings,
                  saved: FakeSavedStore(FakePlaceStore()),
                ),
              ),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      return settings;
    }

    double badgeOpacity(WidgetTester tester) => tester
        .widget<AnimatedOpacity>(
          find.descendant(
            of: find.byType(PremiumBadge),
            matching: find.byType(AnimatedOpacity),
          ),
        )
        .opacity;

    testWidgets('active: no badge, and Topo is chosen at once', (tester) async {
      final settings = await pumpPicker(tester, await activeEntitlements());
      expect(badgeOpacity(tester), 0);
      await tester.tap(find.text('Topo'));
      await tester.pump();
      expect(find.byType(PaywallSheet), findsNothing);
      expect(await settings.get(mapStyleChoice), MapStyle.topo);
    });

    testWidgets('inactive: a badge, and Topo opens the paywall', (
      tester,
    ) async {
      final settings = await pumpPicker(tester, await fakeEntitlements());
      expect(badgeOpacity(tester), 1);
      await tester.tap(find.text('Topo'));
      await tester.pumpAndSettle();
      expect(find.byType(PaywallSheet), findsOneWidget);
      expect(await settings.get(mapStyleChoice), MapStyle.streets);
    });

    testWidgets('inactive: closing the paywall chooses nothing', (
      tester,
    ) async {
      final settings = await pumpPicker(tester, await fakeEntitlements());
      await tester.tap(find.text('Topo'));
      await tester.pumpAndSettle();
      await tester.tapAt(const Offset(10, 10));
      await tester.pumpAndSettle();
      expect(find.byType(PaywallSheet), findsNothing);
      expect(await settings.get(mapStyleChoice), MapStyle.streets);
    });

    testWidgets('inactive: buying in the paywall chooses Topo', (tester) async {
      final service = FakePurchases();
      final settings = await pumpPicker(
        tester,
        await fakeEntitlements(service),
      );
      await tester.tap(find.text('Topo'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Start free trial'));
      await tester.pump();
      service.purchaseSucceeds();
      await tester.pumpAndSettle();
      expect(find.byType(PaywallSheet), findsNothing);
      expect(await settings.get(mapStyleChoice), MapStyle.topo);
      expect(badgeOpacity(tester), 0);
    });

    testWidgets("inactive: Topo's units open the paywall too", (tester) async {
      final settings = await pumpPicker(tester, await fakeEntitlements());
      await tester.tap(find.text('m'));
      await tester.pumpAndSettle();
      expect(find.byType(PaywallSheet), findsOneWidget);
      expect(await settings.get(contourUnits), ContourUnits.imperial);
    });

    testWidgets('inactive: Streets needs nothing', (tester) async {
      final stored = SettingsStore.inMemory();
      await stored.set(mapStyleChoice, MapStyle.topo);
      final settings = await pumpPicker(
        tester,
        await fakeEntitlements(),
        stored,
      );
      await tester.tap(find.text('Streets'));
      await tester.pump();
      expect(find.byType(PaywallSheet), findsNothing);
      expect(await settings.get(mapStyleChoice), MapStyle.streets);
    });

    testWidgets('unavailable: a badge, and the paywall says so', (
      tester,
    ) async {
      await pumpPicker(tester, Entitlements(const NoPurchases()));
      expect(badgeOpacity(tester), 1);
      await tester.tap(find.text('Topo'));
      await tester.pumpAndSettle();
      expect(
        find.text("Subscriptions aren't available in this build."),
        findsOneWidget,
      );
    });

    testWidgets('loading: the badge is hidden in its room', (tester) async {
      final service = FakePurchases(holdInfo: true);
      final entitlements = Entitlements(service);
      unawaited(entitlements.start());
      await pumpPicker(tester, entitlements);
      expect(badgeOpacity(tester), 0);
      expect(tester.getSize(find.byType(PremiumBadge)).width, greaterThan(0));
    });

    for (final (name, answer, opacity) in [
      ('inactive', const PremiumInfo(active: false), 1.0),
      ('active', const PremiumInfo(active: true), 0.0),
    ]) {
      testWidgets('loading to $name: nothing moves, the badge fades', (
        tester,
      ) async {
        final service = FakePurchases(holdInfo: true);
        final entitlements = Entitlements(service);
        final starting = entitlements.start();
        await pumpPicker(tester, entitlements);
        Rect at(Finder f) => tester.getRect(f);
        final watched = [
          find.byType(LayerPicker),
          find.text('Topo'),
          find.text('m'),
          find.byType(PremiumBadge),
        ];
        final before = [for (final f in watched) at(f)];
        service.answerInfo(answer);
        await starting;
        await tester.pump();
        expect([for (final f in watched) at(f)], before);
        await tester.pump(const Duration(milliseconds: 75));
        if (opacity == 1) {
          // Halfway: it fades rather than snapping.
          final halfway = tester
              .widget<FadeTransition>(
                find.descendant(
                  of: find.byType(PremiumBadge),
                  matching: find.byType(FadeTransition),
                ),
              )
              .opacity
              .value;
          expect(halfway, inExclusiveRange(0, 1));
        }
        await tester.pumpAndSettle();
        expect(badgeOpacity(tester), opacity);
        expect([for (final f in watched) at(f)], before);
      });
    }

    testWidgets('a lapse mid-session leaves the chosen Topo alone', (
      tester,
    ) async {
      final service = FakePurchases(current: const PremiumInfo(active: true));
      final stored = SettingsStore.inMemory();
      await stored.set(mapStyleChoice, MapStyle.topo);
      final settings = await pumpPicker(
        tester,
        await fakeEntitlements(service),
        stored,
      );
      service.update(const PremiumInfo(active: false));
      await tester.pumpAndSettle();
      expect(await settings.get(mapStyleChoice), MapStyle.topo);
      expect(badgeOpacity(tester), 1);
    });
  });

  group('the style at launch', () {
    const topo = MapLayers(style: MapStyle.topo, units: ContourUnits.metric);

    test('Streets never waits for the store', () async {
      final entitlements = Entitlements(FakePurchases(holdInfo: true));
      final settings = SettingsStore.inMemory();
      expect(
        await launchLayers(const MapLayers(), entitlements, settings),
        const MapLayers(),
      );
    });

    test('active keeps Topo', () async {
      final settings = SettingsStore.inMemory();
      await settings.set(mapStyleChoice, MapStyle.topo);
      expect(
        await launchLayers(topo, await activeEntitlements(), settings),
        topo,
      );
      expect(await settings.get(mapStyleChoice), MapStyle.topo);
    });

    for (final (name, entitlements) in [
      ('inactive', () => fakeEntitlements()),
      ('unavailable', () async => Entitlements(const NoPurchases())),
    ]) {
      test('$name falls back to Streets, and stores it', () async {
        final settings = SettingsStore.inMemory();
        await settings.set(mapStyleChoice, MapStyle.topo);
        final layers = await launchLayers(topo, await entitlements(), settings);
        expect(layers.style, MapStyle.streets);
        expect(layers.units, ContourUnits.metric);
        expect(await settings.get(mapStyleChoice), MapStyle.streets);
      });
    }

    test('offline with a cached active answer keeps Topo', () async {
      final service = FakePurchases(current: const PremiumInfo(active: true));
      final entitlements = await fakeEntitlements(service);
      service.holdInfo = true;
      final refreshing = entitlements.refresh();
      await pumpEventQueue();
      service.failInfo();
      await refreshing;
      expect(entitlements.status.offline, isTrue);
      expect(
        await launchLayers(topo, entitlements, SettingsStore.inMemory()),
        topo,
      );
    });

    test('loading waits for the first answer', () {
      fakeAsync((async) {
        final service = FakePurchases(holdInfo: true);
        final entitlements = Entitlements(service);
        entitlements.start();
        MapLayers? got;
        launchLayers(
          topo,
          entitlements,
          SettingsStore.inMemory(),
        ).then((l) => got = l);
        async.elapse(const Duration(seconds: 1));
        expect(got, isNull);
        service.answerInfo(const PremiumInfo(active: false));
        async.flushMicrotasks();
        expect(got?.style, MapStyle.streets);
      });
    });

    test('no answer in time keeps Topo this session', () {
      fakeAsync((async) {
        final entitlements = Entitlements(FakePurchases(holdInfo: true));
        entitlements.start();
        final settings = SettingsStore.inMemory();
        MapLayers? got;
        launchLayers(topo, entitlements, settings).then((l) => got = l);
        async.elapse(const Duration(seconds: 2));
        expect(got, topo);
      });
    });
  });

  group('traffic-aware routing', () {
    const from = LngLat(-122.35, 47.62);
    const to = LngLat(-122.30, 47.66);

    Future<(TrafficRouteSource, FakeRoutes, _FakeRelay)> source({
      required bool active,
      bool relay = true,
    }) async {
      final local = FakeRoutes(immediately: const []);
      final fake = _FakeRelay();
      final entitlements = active
          ? await activeEntitlements()
          : await fakeEntitlements();
      return (
        TrafficRouteSource(
          local: local,
          entitlements: entitlements,
          relay: relay ? fake : null,
        ),
        local,
        fake,
      );
    }

    Future<void> drive(TrafficRouteSource routes, TravelMode mode) =>
        routes.routes(mode: mode, wheelchair: false, from: from, to: to);

    test('active driving goes to the relay', () async {
      final (routes, local, relay) = await source(active: true);
      await drive(routes, TravelMode.driving);
      expect(relay.asked, 1);
      expect(local.asked, isEmpty);
    });

    test('inactive driving stays local', () async {
      final (routes, local, relay) = await source(active: false);
      await drive(routes, TravelMode.driving);
      expect(relay.asked, 0);
      expect(local.asked, hasLength(1));
    });

    test('other modes stay local', () async {
      final (routes, local, relay) = await source(active: true);
      for (final mode in [TravelMode.walking, TravelMode.cycling]) {
        await drive(routes, mode);
      }
      expect(relay.asked, 0);
      expect(local.asked, hasLength(2));
    });

    test('without a relay, everything stays local', () async {
      final (routes, local, _) = await source(active: true, relay: false);
      await drive(routes, TravelMode.driving);
      expect(local.asked, hasLength(1));
    });

    test('rerouting a drive follows the same gate', () async {
      final (routes, local, relay) = await source(active: true);
      // Never answered: only who was asked matters.
      unawaited(
        routes.reroute(
          mode: TravelMode.driving,
          wheelchair: false,
          from: from,
          to: to,
          request: (_) => throw UnimplementedError(),
        ),
      );
      await pumpEventQueue();
      expect(relay.rerouted, 1);
      expect(local.rerouted, isEmpty);
    });
  });

  test('Nearby Transit from GPS is free; from elsewhere it is premium', () {
    expect(NearbyOrigin.here.feature, isNull);
    expect(NearbyOrigin.elsewhere.feature, PremiumFeature.nearbyElsewhere);
  });

  test('only Topo is a premium style', () {
    expect(MapStyle.streets.premium, isNull);
    expect(MapStyle.topo.premium, PremiumFeature.topo);
  });
}

class _FakeRelay implements TrafficRelay {
  int asked = 0;
  int rerouted = 0;

  @override
  Future<List<DirectionsRoute>> routes({
    required LngLat from,
    required LngLat to,
    Future<void>? abort,
  }) async {
    asked++;
    return const [];
  }

  @override
  Future<DirectionsRoute> reroute({
    required LngLat from,
    required LngLat to,
    required Future<DirectionsRequest> Function(DirectionsAdapter adapter)
    request,
  }) {
    rerouted++;
    return Completer<DirectionsRoute>().future;
  }
}
