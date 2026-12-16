import 'dart:async';
import 'dart:io';
import 'dart:ui';

import 'package:cardinal/developer/developer_mode.dart';
import 'package:cardinal/developer/session_logs.dart';
import 'package:cardinal/navigation/session_recorder.dart';
import 'package:cardinal/store/store.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:package_info_plus/package_info_plus.dart';
import 'package:routing/routing.dart';

import '../fakes/fake_navigation.dart';
import '../fakes/fake_session_recorder.dart';

class _NoSharer implements SessionLogSharer {
  @override
  Future<void> share(String path, {Rect? origin}) async {}
}

final _package = PackageInfo(
  appName: 'Cardinal',
  packageName: 'com.cardinalcarto.cardinal',
  version: '0.5.0',
  buildNumber: '42',
);

class _DelayedSettings implements SettingsStore {
  final mode = StreamController<bool>();
  final window = StreamController<int>();

  @override
  Stream<T> watch<T>(Setting<T> setting) =>
      (setting == developerMode ? mode.stream : window.stream).cast<T>();

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

late Directory _folder;

String _path(int index) => '${_folder.path}/nav-$index.cnavlog';

/// A recorder over fakes, and the fakes.
class _Harness {
  _Harness({
    bool enabled = true,
    SettingsStore? delayed,
    Future<Directory> Function()? directory,
    Future<PackageInfo>? package,
    Future<String> Function()? routingRelease,
  }) : logs = SessionLogs(
         directory: directory ?? () async => _folder,
         sharer: _NoSharer(),
       ) {
    if (enabled && delayed == null) {
      unawaited(settings.set(developerMode, true));
    }
    recorder = RustSessionRecorder(
      logs: logs,
      settings: delayed ?? settings,
      package: package ?? Future.value(_package),
      routingRelease: routingRelease ?? () async => '2026-12-01',
      simulated: true,
      bridge: bridge,
      clock: () => DateTime.fromMillisecondsSinceEpoch(1765400000000),
      platform: 'android',
      osVersion: 'OS 16',
    );
  }

  final SessionLogs logs;
  final settings = SettingsStore.inMemory();
  final bridge = FakeSessionLogBridge();
  late final RustSessionRecorder recorder;

  void start() =>
      recorder.start(mode: NavigationMode.driving, wheelchair: false);
}

void main() {
  setUp(() async {
    _folder = await Directory.systemTemp.createTemp('cardinal_recording_test');
  });
  tearDown(() => _folder.delete(recursive: true));

  test('starts with a header of the trip and the app', () async {
    final h = _Harness();
    await pumpEventQueue();
    h.recorder.start(mode: NavigationMode.walking, wheelchair: true);
    expect(h.recorder.recording, isTrue);
    expect(h.bridge.calls, ['start']);
    expect(h.bridge.dirs.single, _folder.path);
    expect(
      h.bridge.headers.single,
      const SessionLogHeader(
        startedUnixMs: 1765400000000,
        appVersion: '0.5.0',
        buildNumber: '42',
        packageName: 'com.cardinalcarto.cardinal',
        platform: 'android',
        osVersion: 'OS 16',
        routingRelease: '2026-12-01',
        mode: NavigationMode.walking,
        wheelchair: true,
        simulated: true,
      ),
    );
  });

  test('starts with empty fields for what is not known yet', () async {
    final h = _Harness(
      package: Completer<PackageInfo>().future,
      routingRelease: () => Completer<String>().future,
    );
    await pumpEventQueue();
    h.start();
    final header = h.bridge.headers.single;
    expect(header.appVersion, '');
    expect(header.buildNumber, '');
    expect(header.packageName, '');
    expect(header.routingRelease, '');
  });

  test('starts with empty fields for what could not be found', () async {
    final h = _Harness(
      package: Future.error(StateError('no package')),
      routingRelease: () => throw StateError('no area'),
    );
    await pumpEventQueue();
    h.start();
    expect(h.bridge.headers.single.packageName, '');
    expect(h.bridge.headers.single.routingRelease, '');
  });

  test('looks the routing release up again for the next trip', () async {
    var release = 'first';
    final h = _Harness(routingRelease: () async => release);
    await pumpEventQueue();
    release = 'second';
    h.start();
    h.recorder.end();
    await pumpEventQueue();
    h.start();
    expect(
      [for (final header in h.bridge.headers) header.routingRelease],
      ['first', 'second'],
    );
  });

  test('an off startup removes old logs without starting a trip', () async {
    for (var i = 0; i < 2; i++) {
      final legacy = await File(_path(1765400000000)).writeAsString('old');
      final h = _Harness(enabled: false);
      await waitForSessionLogs(() => !legacy.existsSync());
      expect(h.bridge.calls, isEmpty);
      expect(h.logs.enabled, isFalse);
      h.recorder.dispose();
    }
  });

  test('disabled trips send no fixes, messages or commands', () async {
    final h = _Harness(enabled: false);
    await h.settings.set(sessionLogWindow, 30);
    await pumpEventQueue();
    h.start();
    h.recorder
      ..fix(fakeFix(42.5, 1.52))
      ..text(SessionLogLevel.warning, SessionLogSource.kotlin, 'test')
      ..command(SessionCommand.start)
      ..end();
    expect(h.bridge.calls, isEmpty);
    await h.settings.set(developerMode, true);
    await waitForSessionLogs(() => h.logs.enabled);
    expect(h.recorder.recording, isFalse);
    h.start();
    expect(h.bridge.kept.single, 30);

    await h.settings.set(sessionLogWindow, 100);
    await pumpEventQueue();
    h.start();
    expect(h.bridge.kept.last, 100);

    // Disposing ends the active recording and ignores later settings.
    h.recorder.dispose();
    await h.settings.set(developerMode, false);
    await h.settings.set(developerMode, true);
    await pumpEventQueue();
    h.start();
    expect(h.recorder.recording, isFalse);
    expect(h.bridge.kept, [30, 100]);
  });

  test(
    'unknown mode never opens a log or erases a developer recording',
    () async {
      final old = await File(_path(1765400000000)).create();
      final settings = _DelayedSettings();
      final h = _Harness(delayed: settings);
      settings.window.add(30);
      await pumpEventQueue();
      h.start();
      expect(h.bridge.calls, isEmpty);
      settings.mode.addError(StateError('settings unavailable'));
      await pumpEventQueue();
      h.start();
      h.recorder.fix(fakeFix(42.5, 1.52));
      expect(h.bridge.calls, isEmpty);
      expect(h.logs.enabled, isFalse);
      expect(old.existsSync(), isTrue);

      settings.mode.add(true);
      await pumpEventQueue();
      h.recorder.text(SessionLogLevel.info, SessionLogSource.dart, 'too late');
      expect(h.bridge.calls, isEmpty);
      expect((await h.logs.list()).single.path, old.path);
      h.start();
      expect(h.bridge.kept.single, 30);
      settings.mode.addError(StateError('lost settings'));
      await pumpEventQueue();
      expect(h.recorder.recording, isFalse);
      expect(h.logs.enabled, isFalse);
    },
  );

  test('a late directory cannot cancel the startup deletion', () async {
    final old = await File(_path(1765400000000)).create();
    final dir = Completer<Directory>();
    final h = _Harness(enabled: false, directory: () => dir.future);
    await h.settings.set(developerMode, true);
    await pumpEventQueue();
    h.start();
    expect(h.bridge.calls, isEmpty);
    dir.complete(_folder);
    await waitForSessionLogs(() => h.logs.enabled);
    expect(old.existsSync(), isFalse);
    expect(h.recorder.recording, isFalse);
    h.start();
    expect(h.bridge.kept.single, 3);
  });

  test(
    'disable waits for every late writer even through repeated toggles',
    () async {
      final settings = _DelayedSettings();
      final h = _Harness(delayed: settings);
      settings.mode.add(true);
      await pumpEventQueue();
      h.start();
      h.start();
      settings.mode.add(false);
      await pumpEventQueue();
      expect(h.recorder.recording, isFalse);
      expect(h.logs.enabled, isFalse);
      expect(h.bridge.calls, [
        'start',
        'end',
        'finished ${_path(1)}',
        'start',
        'end',
        'finished ${_path(2)}',
      ]);
      h.recorder
        ..fix(fakeFix(42.5, 1.52))
        ..text(SessionLogLevel.info, SessionLogSource.dart, 'stopped')
        ..end();
      settings.mode
        ..add(true)
        ..add(false)
        ..add(true);
      settings.window.add(30);
      await File(_path(2)).writeAsString('partial');
      h.bridge.finishing[_path(2)]!.completeError(StateError('disk'));
      await pumpEventQueue();
      h.start();
      expect(h.logs.enabled, isFalse);
      expect(h.bridge.calls, hasLength(6));
      await File(_path(1)).writeAsString('late publish');
      h.bridge.finishing[_path(1)]!.complete(true);
      await waitForSessionLogs(() => h.logs.enabled);
      expect(await _folder.list().toList(), isEmpty);
      expect(h.bridge.calls, hasLength(6));
      expect(h.recorder.recording, isFalse);
      h.start();
      expect(h.bridge.kept.last, 30);
    },
  );

  test(
    'an earlier prune must finish before a later recording can start',
    () async {
      final settings = _DelayedSettings();
      final h = _Harness(delayed: settings);
      settings.mode.add(true);
      await pumpEventQueue();
      h.start();
      h.recorder.end();
      h.bridge.pruning = Completer<bool>();
      settings.window.add(10);
      h.bridge.finishing[_path(1)]!.complete(true);
      await pumpEventQueue();
      expect(h.bridge.calls.last, 'prune ${_folder.path} 10');
      settings.mode
        ..add(false)
        ..add(true);
      await pumpEventQueue();
      h.start();
      expect(h.recorder.recording, isFalse);
      h.bridge.pruning!.completeError(StateError('disk'));
      await waitForSessionLogs(() => h.logs.enabled);
      h.start();
      expect(h.bridge.kept.last, 10);
    },
  );

  test('directory failure keeps logs closed until deletion succeeds', () async {
    final old = await File(_path(1765400000000)).create();
    var available = false;
    final h = _Harness(
      enabled: false,
      directory: () async {
        if (!available) throw FileSystemException('unavailable');
        return _folder;
      },
    );
    await pumpEventQueue();
    await h.settings.set(developerMode, true);
    await pumpEventQueue();
    expect(h.logs.enabled, isFalse);
    expect(await h.logs.list(), isEmpty);
    available = true;
    h.start();
    expect(h.bridge.calls, isEmpty);
    await waitForSessionLogs(() => h.logs.enabled);
    expect(old.existsSync(), isFalse);
    expect(h.recorder.recording, isFalse);
  });

  for (final settingsFirst in [true, false]) {
    test(
      'late settings prune only after success (settings first: $settingsFirst)',
      () async {
        final settings = _DelayedSettings();
        final h = _Harness(delayed: settings);
        settings.mode.add(true);
        await pumpEventQueue();
        h.start();
        expect(h.bridge.kept.single, isNull);
        h.recorder.end();
        final finished = h.bridge.finishing.values.single;
        if (!settingsFirst) finished.complete(true);
        await pumpEventQueue();
        expect(h.bridge.calls.where((c) => c.startsWith('prune')), isEmpty);
        settings.window.add(100);
        await pumpEventQueue();
        if (settingsFirst) {
          expect(h.bridge.calls.where((c) => c.startsWith('prune')), isEmpty);
          finished.complete(true);
          await pumpEventQueue();
        }
        expect(h.bridge.calls.last, 'prune ${_folder.path} 100');
        h.start();
        expect(h.bridge.kept.last, 100);
      },
    );
  }

  test('a failed startup recording never triggers deferred pruning', () async {
    final settings = _DelayedSettings();
    final h = _Harness(delayed: settings);
    settings.mode.add(true);
    await pumpEventQueue();
    h.start();
    h.recorder.end();
    h.bridge.finishing.values.single.complete(false);
    settings.window.add(3);
    await pumpEventQueue();
    expect(h.bridge.calls.where((c) => c.startsWith('prune')), isEmpty);
    h.start();
    expect(h.bridge.kept.last, 3);
  });

  test('marks the file being recorded until it is finished', () async {
    final h = _Harness();
    await pumpEventQueue();
    h.start();
    final path = _path(1);
    expect(h.logs.isWriting(path), isTrue);

    h.recorder.end();
    expect(h.recorder.recording, isFalse);
    expect(h.bridge.calls, ['start', 'end', 'finished $path']);
    await pumpEventQueue();
    expect(h.logs.isWriting(path), isTrue);

    h.bridge.finishing[path]!.complete(false);
    await pumpEventQueue();
    expect(h.logs.isWriting(_path(1)), isFalse);
  });

  test('a finished file unmarks only itself', () async {
    final h = _Harness();
    await pumpEventQueue();
    h.start();
    h.recorder.end();
    h.start();
    expect(h.logs.isWriting(_path(2)), isTrue);
    expect(h.logs.isWriting(_path(1)), isTrue);
    h.bridge.finishing[_path(1)]!.complete(true);
    await pumpEventQueue();
    expect(h.logs.isWriting(_path(1)), isFalse);
    expect(h.logs.isWriting(_path(2)), isTrue);
  });

  test('a file that failed to finish is unmarked too', () async {
    final h = _Harness();
    await pumpEventQueue();
    h.start();
    h.recorder.end();
    h.bridge.finishing[_path(1)]!.completeError(StateError('disk'));
    await pumpEventQueue();
    expect(h.logs.isWriting(_path(1)), isFalse);
  });

  test('starting while recording ends the trip being recorded', () async {
    final h = _Harness();
    await pumpEventQueue();
    h.start();
    h.start();
    expect(h.bridge.calls, ['start', 'end', 'finished ${_path(1)}', 'start']);
    expect(h.logs.isWriting(_path(2)), isTrue);
  });

  test('passes each call on while recording', () async {
    final h = _Harness();
    await pumpEventQueue();
    h.start();
    h.recorder
      ..fix(fakeFix(42.5, 1.52, timestampMs: 1000))
      ..command(SessionCommand.lifecycle, detail: 'paused')
      ..command(SessionCommand.mute)
      ..locationProblem('denied')
      ..state('onRoute', 'offRoute')
      ..rerouteRequest(fakeFix(42.49, 1.5))
      ..spoken('Turn left')
      ..text(SessionLogLevel.warning, SessionLogSource.kotlin, 'hello');
    expect(h.bridge.calls, [
      'start',
      'fix 1000',
      'command lifecycle paused',
      'command mute',
      'problem denied',
      'state onRoute>offRoute',
      'reroute 42.49,1.5',
      'spoken Turn left',
      'text warning kotlin hello',
    ]);
  });

  test('calls nothing when not recording', () async {
    final h = _Harness();
    await pumpEventQueue();
    void everything() => h.recorder
      ..fix(fakeFix(42.5, 1.52))
      ..command(SessionCommand.lifecycle, detail: 'paused')
      ..locationProblem('denied')
      ..state('onRoute', 'offRoute')
      ..rerouteRequest(fakeFix(42.49, 1.5))
      ..spoken('Turn left')
      ..text(SessionLogLevel.info, SessionLogSource.dart, 'hello')
      ..end();
    everything();
    expect(h.bridge.calls, isEmpty);

    h.start();
    h.recorder.end();
    h.bridge.calls.clear();
    everything();
    expect(h.bridge.calls, isEmpty);
  });

  test(
    'a call that throws stops recording the trip, without throwing',
    () async {
      final h = _Harness();
      await pumpEventQueue();
      h.start();
      h.bridge.throwing.addAll({'fix', 'end', 'finished'});
      h.recorder.fix(fakeFix(42.5, 1.52, timestampMs: 1000));
      expect(h.recorder.recording, isFalse);
      expect(h.bridge.calls, [
        'start',
        'fix 1000',
        'end',
        'finished ${_path(1)}',
      ]);
      h.recorder
        ..spoken('Turn left')
        ..state('onRoute', 'arrived')
        ..end();
      expect(h.bridge.calls, hasLength(4));
      await pumpEventQueue();
      expect(h.logs.isWriting(_path(1)), isFalse);

      // The next trip is recorded.
      h.bridge.throwing.clear();
      h.start();
      h.recorder.spoken('Head north');
      expect(h.recorder.recording, isTrue);
      expect(h.bridge.calls.last, 'spoken Head north');
    },
  );

  test('a start that throws records nothing, without throwing', () async {
    final h = _Harness();
    await pumpEventQueue();
    h.bridge.throwing.addAll({'start', 'end'});
    h.start();
    expect(h.recorder.recording, isFalse);
    expect(h.logs.isWriting(_path(1)), isFalse);
    h.recorder.spoken('Head north');
    expect(h.bridge.calls, ['start', 'end']);
  });

  test('records no trip before the directory is known', () async {
    final h = _Harness(directory: () => Completer<Directory>().future);
    await pumpEventQueue();
    h.start();
    h.recorder.spoken('Head north');
    expect(h.recorder.recording, isFalse);
    expect(h.bridge.calls, isEmpty);
    expect(h.logs.isWriting(_path(1)), isFalse);
  });

  test('records no trip when the directory could not be found', () async {
    final h = _Harness(directory: () async => throw StateError('no folder'));
    await pumpEventQueue();
    h.start();
    expect(h.recorder.recording, isFalse);
    expect(h.bridge.calls, isEmpty);
  });
}
