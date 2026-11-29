// Screenshots of the layer picker's Satellite row, for review: see `render.dart`. In
// light and dark, locked and unlocked, and in its disabled states (offline mode, and a
// build without the relay), on Android and on iOS.
import 'dart:io';

import 'package:cardinal/map/layers.dart';
import 'package:cardinal/offline/offline_mode.dart';
import 'package:cardinal/premium/entitlements.dart';
import 'package:cardinal/store/store.dart';
import 'package:cardinal/ui/theme.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../fakes/fake_place_store.dart';
import '../fakes/fake_purchases.dart';
import '../fakes/fake_saved_store.dart';
import 'render.dart';

void main() {
  setUpAll(() async {
    await loadRenderFonts();
    // iOS's system font isn't here: Roboto stands in for it, so the text shows.
    final fonts =
        '${Platform.environment['FLUTTER_ROOT'] ?? '${Platform.environment['HOME']}/src/flutter'}'
        '/bin/cache/artifacts/material_fonts';
    for (final family in ['CupertinoSystemText', 'CupertinoSystemDisplay']) {
      final loader = FontLoader(family);
      for (final weight in ['Regular', 'Medium', 'Bold']) {
        final bytes = File('$fonts/Roboto-$weight.ttf').readAsBytesSync();
        loader.addFont(Future.value(ByteData.sublistView(bytes)));
      }
      await loader.load();
    }
  });

  Future<void> shoot(
    WidgetTester tester,
    String name, {
    required Brightness brightness,
    required bool unlocked,
    bool offline = false,
    bool built = true,
    MapStyle chosen = MapStyle.streets,
    TargetPlatform platform = TargetPlatform.android,
  }) async {
    // iOS's grouped list is taller.
    tester.view.physicalSize = Size(
      1080,
      platform == TargetPlatform.iOS ? 1700 : 1100,
    );
    tester.view.devicePixelRatio = 2.625;
    addTearDown(tester.view.reset);
    final settings = SettingsStore.inMemory();
    await settings.set(mapStyleChoice, chosen);
    final entitlements = unlocked
        ? await activeEntitlements()
        : await fakeEntitlements();
    final theme = appTheme(brightness, platform: platform);
    await tester.pumpWidget(
      OfflineModeScope(
        mode: OfflineMode.fixed(offline),
        child: PremiumScope(
          entitlements: entitlements,
          child: MaterialApp(
            debugShowCheckedModeBanner: false,
            theme: theme,
            home: Scaffold(
              backgroundColor: theme.colorScheme.surfaceContainerLow,
              body: Align(
                alignment: Alignment.bottomCenter,
                child: Material(
                  color: theme.colorScheme.surfaceContainerLow,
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
      ),
    );
    await screenshot(tester, name);
  }

  for (final brightness in Brightness.values) {
    final b = brightness.name;
    testWidgets('locked, $b', (tester) async {
      await shoot(
        tester,
        'picker-locked-$b',
        brightness: brightness,
        unlocked: false,
      );
    });
    testWidgets('unlocked, chosen, $b', (tester) async {
      await shoot(
        tester,
        'picker-unlocked-$b',
        brightness: brightness,
        unlocked: true,
        chosen: MapStyle.satellite,
      );
    });
    testWidgets('offline mode, chosen, $b', (tester) async {
      await shoot(
        tester,
        'picker-offline-$b',
        brightness: brightness,
        unlocked: true,
        offline: true,
        chosen: MapStyle.satellite,
      );
    });
    testWidgets('a build without it, $b', (tester) async {
      await shoot(
        tester,
        'picker-unbuilt-$b',
        brightness: brightness,
        unlocked: false,
        built: false,
      );
    });
    testWidgets('iOS, locked, $b', (tester) async {
      await shoot(
        tester,
        'picker-ios-locked-$b',
        brightness: brightness,
        unlocked: false,
        platform: TargetPlatform.iOS,
      );
    });
    testWidgets('iOS, offline mode, $b', (tester) async {
      await shoot(
        tester,
        'picker-ios-offline-$b',
        brightness: brightness,
        unlocked: true,
        offline: true,
        platform: TargetPlatform.iOS,
      );
    });
  }
}
