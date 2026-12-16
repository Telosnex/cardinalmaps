import 'package:cardinal/developer/developer_mode.dart';
import 'package:cardinal/store/store.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  group('sessionLogWindow', () {
    test('reads each of the choices', () {
      for (final window in [3, 10, 30, 100]) {
        expect(sessionLogWindow.decode(window), window);
      }
      expect(sessionLogWindows, [3, 10, 30, 100]);
    });

    test('reads anything else as 3', () {
      for (final json in <Object?>[7, 'x', null, 10.0, '10', -3]) {
        expect(sessionLogWindow.decode(json), 3, reason: '$json');
      }
      expect(sessionLogWindow.defaultValue, 3);
      expect(defaultSessionLogWindow, 3);
    });

    test('round-trips through the settings store', () async {
      final settings = SettingsStore.inMemory();
      expect(await settings.get(sessionLogWindow), 3);
      await settings.set(sessionLogWindow, 30);
      expect(await settings.get(sessionLogWindow), 30);
      await settings.set(sessionLogWindow, 7);
      expect(await settings.get(sessionLogWindow), 3);
    });
  });

  test('developer mode is off until it is turned on', () async {
    final settings = SettingsStore.inMemory();
    expect(await settings.get(developerMode), isFalse);
    await settings.set(developerMode, true);
    expect(await settings.get(developerMode), isTrue);
  });

  test('only an explicit true setting enables developer mode', () {
    for (final value in [null, false, 'true', 1]) {
      expect(developerMode.decode(value), isFalse);
    }
  });

  test('off-route estimates default on and respect existing choices', () async {
    final settings = SettingsStore.inMemory();
    expect(await settings.get(useOffRouteEstimate), isTrue);
    final previous = Setting.flag('experimentalOffRouteDetection', false);
    await settings.set(previous, false);
    expect(await settings.get(useOffRouteEstimate), isFalse);
    await settings.set(previous, true);
    expect(await settings.get(useOffRouteEstimate), isTrue);
  });

  test('only developer mode can disable off-route estimates', () {
    for (final stored in [false, true]) {
      expect(
        effectiveUseOffRouteEstimate(developerMode: false, stored: stored),
        isTrue,
      );
      expect(
        effectiveUseOffRouteEstimate(developerMode: true, stored: stored),
        stored,
      );
    }
  });
}
