// As for navigation_test.dart, build the host routing library first.
import 'dart:io';

import 'package:cardinal/developer/developer_mode.dart';
import 'package:cardinal/developer/session_logs.dart';
import 'package:cardinal/navigation/session_recorder.dart';
import 'package:cardinal/store/store.dart';
import 'package:drift/native.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:package_info_plus/package_info_plus.dart';
import 'package:routing/routing.dart';
// ignore: implementation_imports
import 'package:routing/src/rust/frb_generated.dart';

import '../test/fakes/fake_navigation.dart';
import '../test/fakes/fake_session_recorder.dart';
import 'navigation_test.dart' show library;

void main() {
  test('developer mode controls the native writer and its files', () async {
    await RustLib.init(externalLibrary: ExternalLibrary.open(library()));
    final dir = await Directory.systemTemp.createTemp('cardinal_sessions');
    addTearDown(() => dir.delete(recursive: true));
    final old = await File('${dir.path}/nav-1765400000000.cnavlog').create();
    final store = Store(CardinalDatabase(NativeDatabase.memory()));
    addTearDown(store.close);
    final logs = SessionLogs(
      directory: () async => dir,
      sharer: const PlatformSessionLogSharer(),
    );
    var ms = 1765400000000;
    final recorder = RustSessionRecorder(
      logs: logs,
      settings: store.settings,
      package: Future.value(
        PackageInfo(
          appName: 'Test',
          packageName: 'test',
          version: '1',
          buildNumber: '1',
        ),
      ),
      routingRelease: () async => 'test',
      simulated: true,
      clock: () => DateTime.fromMillisecondsSinceEpoch(++ms),
    );
    addTearDown(recorder.dispose);
    void start() => recorder
      ..start(mode: NavigationMode.driving, wheelchair: false)
      ..fix(fakeFix(42.5, 1.52))
      ..text(SessionLogLevel.info, SessionLogSource.dart, 'test');

    await waitForSessionLogs(() => !old.existsSync());
    start();
    expect(sessionLogGeneration(), isNull);
    expect(await dir.list().toList(), isEmpty);

    await store.settings.set(developerMode, true);
    await waitForSessionLogs(() => logs.enabled);
    for (var i = 0; i < 4; i++) {
      start();
      expect(sessionLogGeneration(), isNotNull);
      recorder.end();
      await waitForSessionLogs(() => !logs.isWriting('nav-$ms.cnavlog'));
    }
    final retained = await logs.list();
    expect(retained, hasLength(3));
    expect(retained.every((log) => log.bytes > 0), isTrue);

    // Stop while a writer is still active and another may still be draining.
    start();
    start();
    await store.settings.set(developerMode, false);
    expect(sessionLogGeneration(), isNull);
    expect(recorder.recording, isFalse);
    await waitForSessionLogs(() => dir.listSync().isEmpty);
    start();
    expect(sessionLogGeneration(), isNull);
    expect(await dir.list().toList(), isEmpty);

    await store.settings.set(developerMode, true);
    await waitForSessionLogs(() => logs.enabled);
    expect(sessionLogGeneration(), isNull);
    start();
    recorder.end();
    await waitForSessionLogs(() => !logs.isWriting('nav-$ms.cnavlog'));
    expect((await logs.list()).single.bytes, greaterThan(0));

    // Even a quick return to developer mode must lose the previous log.
    await Future.wait([
      store.settings.set(developerMode, false),
      store.settings.set(developerMode, true),
    ]);
    await waitForSessionLogs(() => logs.enabled && dir.listSync().isEmpty);
  });
}
