/// Each gated surface in each entitlement state, as `docs/premium.md` lists them.
library;

import 'dart:async';

import 'package:cardinal/map/layers.dart';
import 'package:cardinal/offline/offline_mode.dart';
import 'package:cardinal/premium/entitlements.dart';
import 'package:cardinal/premium/paywall.dart';
import 'package:cardinal/premium/premium_badge.dart';
import 'package:cardinal/premium/purchases.dart';
import 'package:cardinal/store/store.dart';
import 'package:cardinal/transit/nearby_page.dart';
import 'package:fake_async/fake_async.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../fakes/fake_place_store.dart';
import '../fakes/fake_purchases.dart';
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
            // Topo's, the first.
            of: find.byType(PremiumBadge).first,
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
      expect(
        tester.getSize(find.byType(PremiumBadge).first).width,
        greaterThan(0),
      );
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
          find.byType(PremiumBadge).first,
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
                  of: find.byType(PremiumBadge).first,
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

  test('Nearby Transit from GPS is free; from elsewhere it is premium', () {
    expect(NearbyOrigin.here.feature, isNull);
    expect(NearbyOrigin.elsewhere.feature, PremiumFeature.nearbyElsewhere);
  });

  test(
    'Topo and Satellite are the premium styles; Satellite is online only',
    () {
      expect(MapStyle.streets.premium, isNull);
      expect(MapStyle.topo.premium, PremiumFeature.topo);
      expect(MapStyle.satellite.premium, PremiumFeature.satellite);
      expect(
        [
          for (final s in MapStyle.values)
            if (s.online) s,
        ],
        [MapStyle.satellite],
      );
    },
  );

  group('the Satellite row', () {
    /// The picker in a build with Satellite unless [built] is false, with offline mode
    /// as [mode] has it (off without one).
    Future<SettingsStore> pumpPicker(
      WidgetTester tester,
      Entitlements entitlements, {
      SettingsStore? stored,
      OfflineMode? mode,
      bool built = true,
      Brightness brightness = Brightness.light,
    }) async {
      final settings = stored ?? SettingsStore.inMemory();
      await tester.pumpWidget(
        OfflineModeScope(
          mode: mode ?? OfflineMode.fixed(false),
          child: PremiumScope(
            entitlements: entitlements,
            child: MaterialApp(
              theme: ThemeData(brightness: brightness),
              home: Scaffold(
                body: Align(
                  alignment: Alignment.bottomCenter,
                  child: LayerPicker(
                    settings: settings,
                    saved: FakeSavedStore(FakePlaceStore()),
                    satellite: built,
                  ),
                ),
              ),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      return settings;
    }

    Finder row(String label) => find
        .ancestor(of: find.text(label), matching: find.byType(Semantics))
        .first;

    bool selected(WidgetTester tester, String label) =>
        isSemantics(isSelected: true)
            .matches(tester.getSemantics(row(label)), {});

    bool enabled(WidgetTester tester, String label) => isSemantics(
      hasEnabledState: true,
      isEnabled: true,
    ).matches(tester.getSemantics(row(label)), {});

    double badgeOpacity(WidgetTester tester) => tester
        .widget<AnimatedOpacity>(
          find
              .descendant(
                of: find.byType(PremiumBadge),
                matching: find.byType(AnimatedOpacity),
              )
              .last,
        )
        .opacity;

    testWidgets('unavailable build: disabled, says so, and takes no taps', (
      tester,
    ) async {
      final settings = await pumpPicker(
        tester,
        await fakeEntitlements(),
        built: false,
      );
      expect(find.text('Not available in this build'), findsOneWidget);
      expect(enabled(tester, 'Satellite'), isFalse);
      await tester.tap(find.text('Satellite'));
      await tester.pumpAndSettle();
      expect(find.byType(PaywallSheet), findsNothing);
      expect(await settings.get(mapStyleChoice), MapStyle.streets);
    });

    testWidgets('locked: a badge, the paywall, and buying chooses it', (
      tester,
    ) async {
      final service = FakePurchases();
      final settings = await pumpPicker(
        tester,
        await fakeEntitlements(service),
      );
      expect(badgeOpacity(tester), 1);
      expect(enabled(tester, 'Satellite'), isTrue);
      expect(find.text('Needs internet'), findsNothing);
      await tester.tap(find.text('Satellite'));
      await tester.pumpAndSettle();
      expect(find.text(PremiumFeature.satellite.pitch), findsOneWidget);
      await tester.tap(find.text('Start free trial'));
      await tester.pump();
      service.purchaseSucceeds();
      await tester.pumpAndSettle();
      expect(find.byType(PaywallSheet), findsNothing);
      expect(await settings.get(mapStyleChoice), MapStyle.satellite);
      expect(selected(tester, 'Satellite'), isTrue);
      expect(badgeOpacity(tester), 0);
    });

    testWidgets('locked, closing the paywall chooses nothing', (tester) async {
      final settings = await pumpPicker(tester, await fakeEntitlements());
      await tester.tap(find.text('Satellite'));
      await tester.pumpAndSettle();
      await tester.tapAt(const Offset(10, 10));
      await tester.pumpAndSettle();
      expect(await settings.get(mapStyleChoice), MapStyle.streets);
    });

    testWidgets('locked, without a store: the paywall says so', (tester) async {
      await pumpPicker(tester, Entitlements(const NoPurchases()));
      await tester.tap(find.text('Satellite'));
      await tester.pumpAndSettle();
      expect(
        find.text("Subscriptions aren't available in this build."),
        findsOneWidget,
      );
    });

    testWidgets('available: no badge, and it is chosen at once', (
      tester,
    ) async {
      final settings = await pumpPicker(tester, await activeEntitlements());
      expect(badgeOpacity(tester), 0);
      await tester.tap(find.text('Satellite'));
      await tester.pump();
      expect(find.byType(PaywallSheet), findsNothing);
      expect(await settings.get(mapStyleChoice), MapStyle.satellite);
      expect(selected(tester, 'Satellite'), isTrue);
    });

    for (final (name, entitlements) in [
      ('active', activeEntitlements),
      ('inactive', () => fakeEntitlements()),
    ]) {
      testWidgets('offline mode, $name: disabled, needs internet, no paywall', (
        tester,
      ) async {
        final settings = await pumpPicker(
          tester,
          await entitlements(),
          mode: OfflineMode.fixed(true),
        );
        expect(find.text('Needs internet'), findsOneWidget);
        expect(enabled(tester, 'Satellite'), isFalse);
        await tester.tap(find.text('Satellite'));
        await tester.pumpAndSettle();
        expect(find.byType(PaywallSheet), findsNothing);
        expect(await settings.get(mapStyleChoice), MapStyle.streets);
      });
    }

    testWidgets('chosen, then offline mode: Streets shows, Satellite stays '
        'stored and comes back, and nothing moves', (tester) async {
      final stored = SettingsStore.inMemory();
      await stored.set(mapStyleChoice, MapStyle.satellite);
      final mode = OfflineMode(SettingsStore.inMemory());
      await mode.current();
      final settings = await pumpPicker(
        tester,
        await activeEntitlements(),
        stored: stored,
        mode: mode,
      );
      Rect at(Finder f) => tester.getRect(f);
      final watched = [
        find.byType(LayerPicker),
        row('Streets'),
        row('Topo'),
        row('Satellite'),
        find.text('m'),
      ];
      final before = [for (final f in watched) at(f)];
      expect(selected(tester, 'Satellite'), isTrue);

      await mode.set(true);
      await tester.pumpAndSettle();
      expect(selected(tester, 'Streets'), isTrue);
      expect(selected(tester, 'Satellite'), isFalse);
      expect(find.text('Needs internet'), findsOneWidget);
      expect(await settings.get(mapStyleChoice), MapStyle.satellite);
      expect([for (final f in watched) at(f)], before);

      await mode.set(false);
      await tester.pumpAndSettle();
      expect(selected(tester, 'Satellite'), isTrue);
      expect(find.text('Needs internet'), findsNothing);
      expect([for (final f in watched) at(f)], before);
    });

    testWidgets('choosing Streets in offline mode stores Streets', (
      tester,
    ) async {
      final stored = SettingsStore.inMemory();
      await stored.set(mapStyleChoice, MapStyle.satellite);
      final settings = await pumpPicker(
        tester,
        await activeEntitlements(),
        stored: stored,
        mode: OfflineMode.fixed(true),
      );
      await tester.tap(find.text('Streets'));
      await tester.pump();
      expect(await settings.get(mapStyleChoice), MapStyle.streets);
    });

    testWidgets('the store answering moves nothing', (tester) async {
      final service = FakePurchases(holdInfo: true);
      final entitlements = Entitlements(service);
      final starting = entitlements.start();
      await pumpPicker(tester, entitlements);
      Rect at(Finder f) => tester.getRect(f);
      final watched = [find.byType(LayerPicker), row('Satellite')];
      final before = [for (final f in watched) at(f)];
      service.answerInfo(const PremiumInfo(active: false));
      await starting;
      await tester.pumpAndSettle();
      expect([for (final f in watched) at(f)], before);
    });

    testWidgets('the sheet is as tall before the rows arrive as after', (
      tester,
    ) async {
      final settings = SettingsStore.inMemory();
      await tester.pumpWidget(
        OfflineModeScope(
          mode: OfflineMode.fixed(true),
          child: PremiumScope(
            entitlements: await activeEntitlements(),
            child: MaterialApp(
              home: Scaffold(
                body: Align(
                  alignment: Alignment.bottomCenter,
                  child: LayerPicker(
                    settings: settings,
                    saved: FakeSavedStore(FakePlaceStore()),
                    satellite: true,
                  ),
                ),
              ),
            ),
          ),
        ),
      );
      final placeholder = tester.getSize(find.byType(LayerPicker)).height;
      expect(find.text('Satellite'), findsNothing);
      await tester.pumpAndSettle();
      expect(find.text('Satellite'), findsOneWidget);
      expect(tester.getSize(find.byType(LayerPicker)).height, placeholder);
    });
  });

  group('Satellite at launch', () {
    const satellite = MapLayers(style: MapStyle.satellite);

    test('active keeps it', () async {
      final settings = SettingsStore.inMemory();
      await settings.set(mapStyleChoice, MapStyle.satellite);
      expect(
        await launchLayers(
          satellite,
          await activeEntitlements(),
          settings,
          satellite: true,
        ),
        satellite,
      );
      expect(await settings.get(mapStyleChoice), MapStyle.satellite);
    });

    test('inactive falls back to Streets, and stores it', () async {
      final settings = SettingsStore.inMemory();
      await settings.set(mapStyleChoice, MapStyle.satellite);
      final layers = await launchLayers(
        satellite,
        await fakeEntitlements(),
        settings,
        satellite: true,
      );
      expect(layers.style, MapStyle.streets);
      expect(await settings.get(mapStyleChoice), MapStyle.streets);
    });

    test(
      'a build without it falls back to Streets without asking the store',
      () {
        fakeAsync((async) {
          final entitlements = Entitlements(FakePurchases(holdInfo: true));
          entitlements.start();
          final settings = SettingsStore.inMemory();
          MapLayers? got;
          launchLayers(
            satellite,
            entitlements,
            settings,
            satellite: false,
          ).then((l) => got = l);
          async.flushMicrotasks();
          expect(got?.style, MapStyle.streets);
        });
      },
    );
  });
}
