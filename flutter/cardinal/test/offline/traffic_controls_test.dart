import 'dart:async';
import 'dart:io';
import 'dart:ui' show SemanticsAction;

import 'package:cardinal/map/location.dart';
import 'package:cardinal/offline/downloads/database.dart';
import 'package:cardinal/offline/historical_traffic.dart';
import 'package:cardinal/offline/offline_mode.dart';
import 'package:cardinal/offline/traffic_controls.dart';
import 'package:cardinal/premium/entitlements.dart';
import 'package:cardinal/premium/purchases.dart';
import 'package:cardinal/store/store.dart' show LngLat;
import 'package:cardinal/ui/adaptive.dart' show AppSwitch;
import 'package:flutter/rendering.dart' show RenderParagraph;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:geolocator/geolocator.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../fakes/fake_app.dart';
import '../fakes/fake_downloads.dart';
import '../fakes/fake_location.dart';
import '../fakes/fake_purchases.dart';
import '../screenshots/render.dart' show materialFonts;

const _here = Fix(lng: -122.33, lat: 47.61, accuracy: 15);

class _Location extends FakeLocation {
  _Location() : super(now: _here);

  int reads = 0;
  Completer<Fix?>? pending;

  @override
  Future<Fix?> current({bool recentOnly = false}) async {
    reads++;
    expect(recentOnly, isTrue);
    if (pending != null) return pending!.future;
    return now;
  }
}

class _Traffic extends Fake with ChangeNotifier implements HistoricalTraffic {
  @override
  bool enabled = false;
  @override
  bool get needsConsent => false;

  final checks = <bool>[];
  LngLat? checked;
  bool missing = false;
  bool failed = false;
  bool supported = true;

  @override
  Future<TrafficCoverage> checkCoverage({
    required Future<LngLat?> Function() locate,
    bool downloadOnce = false,
  }) async {
    checks.add(downloadOnce);
    if (missing && !downloadOnce) return TrafficCoverage.needsDownload;
    if (failed) return TrafficCoverage.unavailable;
    checked = await locate();
    if (checked == null) return TrafficCoverage.noLocation;
    return supported ? TrafficCoverage.covered : TrafficCoverage.outside;
  }

  @override
  Future<void> setEnabled(bool on) async {
    enabled = on;
    notifyListeners();
  }
}

void main() {
  final label = find.text('Historical traffic');
  final pitch = find.text(PremiumFeature.offlineHistoricalTraffic.pitch);
  late _Traffic traffic;
  late _Location location;
  late Entitlements premium;
  late FakePurchases store;

  Future<GoRouter> start(
    WidgetTester tester, {
    bool active = false,
    bool hasStore = true,
    Size size = appScreen,
    TargetPlatform platform = TargetPlatform.iOS,
  }) async {
    traffic = _Traffic();
    location = _Location();
    store = FakePurchases(
      store: hasStore ? PremiumStore.appStore : null,
      current: PremiumInfo(active: active),
    );
    premium = await fakeEntitlements(store);
    addTearDown(premium.dispose);
    return pumpFakeApp(
      tester,
      location: '/offline',
      downloads: Future.value(
        FakeOfflineDownloads()
          ..emit([fakeRegion(1, kind: RegionKind.geocoderModels)]),
      ),
      traffic: traffic,
      entitlements: premium,
      offlineMode: OfflineMode.fixed(true),
      locationSource: location,
      platform: platform,
      size: size,
    );
  }

  // The test font draws a full square per letter. Use the SDK's body font
  // for both platform styles so a split word is a meaningful failure.
  setUpAll(() async {
    final bytes = File('$materialFonts/Roboto-Regular.ttf').readAsBytesSync();
    for (final family in ['Roboto', 'CupertinoSystemText']) {
      final loader = FontLoader(family)
        ..addFont(Future.value(ByteData.sublistView(bytes)));
      await loader.load();
    }
  });

  void checkWords(WidgetTester tester, Finder finder, double scale) {
    final paragraph = tester.renderObject<RenderParagraph>(finder);
    expect(paragraph.didExceedMaxLines, isFalse);
    expect(paragraph.textScaler.scale(16), closeTo(scale * 16, 0.01));
    final text = paragraph.text.toPlainText();
    for (final word in RegExp(r'\S+').allMatches(text)) {
      final boxes = paragraph.getBoxesForSelection(
        TextSelection(baseOffset: word.start, extentOffset: word.end),
      );
      expect(
        boxes.map((box) => box.top).toSet(),
        hasLength(1),
        reason: 'The word "${word.group(0)}" should fit on one line.',
      );
    }
  }

  for (final platform in [TargetPlatform.iOS, TargetPlatform.android]) {
    for (final width in [320.0, 390.0]) {
      for (final scale in [1.0, 2.4, 3.1]) {
        testWidgets('one readable, tappable switch at $width and ${scale}x', (
          tester,
        ) async {
          tester.platformDispatcher.textScaleFactorTestValue = scale;
          addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
          await start(tester, size: Size(width, 800), platform: platform);
          final tile = find.byType(HistoricalTrafficTile);
          final control = find.descendant(
            of: tile,
            matching: find.byType(AppSwitch),
          );
          await tester.ensureVisible(tile);
          await tester.pumpAndSettle();
          checkWords(tester, label, scale);
          checkWords(tester, find.textContaining('in supported areas'), scale);
          final switchBox = tester.getRect(control);
          final titleBox = tester.getRect(label);
          if (scale > 1) {
            expect(switchBox.bottom, lessThan(titleBox.top));
          } else {
            expect(titleBox.right, lessThanOrEqualTo(switchBox.left));
          }

          traffic.supported = false;
          await tester.tap(control);
          await tester.pumpAndSettle();
          final status = find.text('No traffic data here.');
          checkWords(tester, status, scale);
          final node = tester.getSemantics(label);
          expect(tester.getSemantics(control).id, node.id);
          expect(tester.getSemantics(status).id, node.id);
          expect(
            node,
            isSemantics(
              hasTapAction: true,
              hasToggledState: true,
              isToggled: false,
              isEnabled: true,
              isLiveRegion: true,
            ),
          );
          expect(node.label, contains('Historical traffic'));
          expect(node.label, contains('Premium'));
          expect(node.label, contains('No traffic data here.'));
          expect(node.rect.height, greaterThanOrEqualTo(48));
          expect(traffic.checks, [false]);
          node.owner!.performAction(node.id, SemanticsAction.tap);
          await tester.pumpAndSettle();
          expect(traffic.checks, [false, false]);
        }, variant: TargetPlatformVariant.only(platform));
      }
    }
  }

  testWidgets('one tap checks a recent fix, repeated taps share one offer', (
    tester,
  ) async {
    await start(tester);
    expect(location.reads, 0);
    expect(traffic.checks, isEmpty);
    location.pending = Completer();
    await tester.tap(label);
    await tester.tap(label);
    await tester.pump();
    expect(find.text('Checking coverage at your location…'), findsOneWidget);
    expect(store.offers, 0);
    location.pending!.complete(_here);
    await tester.pumpAndSettle();
    expect(traffic.checks, [false]);
    expect(traffic.checked!.lon, _here.lng);
    expect(traffic.checked!.lat, _here.lat);
    expect(location.reads, 1);
    expect(pitch, findsOneWidget);
    expect(store.offers, 1);
    expect(traffic.enabled, isFalse);
  });

  testWidgets(
    'missing offline image asks first, decline stops, explicit retry offers',
    (tester) async {
      await start(tester);
      traffic.missing = true;
      await tester.tap(label);
      await tester.pumpAndSettle();
      expect(find.text('Download historical traffic?'), findsOneWidget);
      await tester.tap(find.text('Not now'));
      await tester.pumpAndSettle();
      expect(traffic.checks, [false]);
      expect(location.reads, 0);
      expect(store.offers, 0);
      await tester.tap(label);
      await tester.pumpAndSettle();
      await tester.tap(find.text('Download').hitTestable());
      await tester.pumpAndSettle();
      expect(traffic.checks, [false, false, true]);
      expect(location.reads, 1);
      expect(pitch, findsOneWidget);
    },
  );

  testWidgets(
    'failed download and unsupported area stay put and allow a fresh check',
    (tester) async {
      await start(tester);
      traffic.failed = true;
      await tester.tap(label);
      await tester.pumpAndSettle();
      expect(find.textContaining('Tap to retry'), findsOneWidget);
      expect(location.reads, 0);
      traffic.failed = false;
      traffic.supported = false;
      await tester.tap(label);
      await tester.pumpAndSettle();
      expect(find.textContaining('No traffic data here.'), findsOneWidget);
      expect(store.offers, 0);
      expect(traffic.enabled, isFalse);
      traffic.supported = true;
      await tester.tap(label);
      await tester.pumpAndSettle();
      expect(location.reads, 2);
      expect(pitch, findsOneWidget);
    },
  );

  testWidgets(
    'denial, service off or no fix never prompts or substitutes the map',
    (tester) async {
      await start(tester);
      location.permission = LocationPermission.denied;
      await tester.tap(label);
      await tester.pumpAndSettle();
      expect(find.textContaining('Location unavailable'), findsOneWidget);
      location.permission = LocationPermission.whileInUse;
      location.enabled = false;
      await tester.tap(label);
      await tester.pumpAndSettle();
      expect(location.reads, 0);
      location.enabled = true;
      location.now = null;
      await tester.tap(label);
      await tester.pumpAndSettle();
      expect(location.asked, 0);
      expect(location.reads, 1);
      expect(traffic.checked, isNull);
      expect(store.offers, 0);
      expect(find.textContaining('Location unavailable'), findsOneWidget);
    },
  );

  testWidgets('a fix arriving after timeout cannot open checkout', (
    tester,
  ) async {
    await start(tester);
    location.pending = Completer();
    await tester.tap(label);
    await tester.pump();
    await tester.pump(const Duration(seconds: 11));
    location.pending!.complete(_here);
    await tester.pumpAndSettle();
    expect(store.offers, 0);
    expect(find.textContaining('Location unavailable'), findsOneWidget);
  });

  for (final route in ['/', '/settings']) {
    testWidgets(
      'leaving Offline for $route during a check prevents a late paywall',
      (tester) async {
        final router = await start(tester);
        location.pending = Completer();
        await tester.tap(label);
        await tester.pump();
        if (route == '/') {
          router.go(route);
        } else {
          unawaited(router.push<void>(route));
        }
        await tester.pumpAndSettle();
        location.pending!.complete(_here);
        await tester.pumpAndSettle();
        expect(store.offers, 0);
        expect(traffic.enabled, isFalse);
      },
    );
  }

  testWidgets('subscribers can always toggle without checking location', (
    tester,
  ) async {
    await start(tester, active: true);
    location.permission = LocationPermission.deniedForever;
    await tester.tap(label);
    await tester.pumpAndSettle();
    expect(traffic.enabled, isTrue);
    await tester.tap(label);
    await tester.pumpAndSettle();
    expect(traffic.enabled, isFalse);
    expect(traffic.checks, isEmpty);
    expect(store.offers, 0);
  });

  testWidgets('a restore during a check enables traffic without checkout', (
    tester,
  ) async {
    await start(tester);
    location.pending = Completer();
    await tester.tap(label);
    await tester.pump();
    premium.apply(const PremiumInfo(active: true));
    location.pending!.complete(null);
    await tester.pumpAndSettle();
    expect(traffic.enabled, isTrue);
    expect(store.offers, 0);
  });

  testWidgets('without a store there is no location or download check', (
    tester,
  ) async {
    await start(tester, hasStore: false);
    await tester.tap(label);
    await tester.pumpAndSettle();
    expect(find.textContaining('Premium is unavailable'), findsOneWidget);
    expect(traffic.checks, isEmpty);
    expect(store.offers, 0);
  });
}
