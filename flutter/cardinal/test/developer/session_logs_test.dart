import 'dart:async';
import 'dart:io';

import 'package:cardinal/developer/session_logs.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

/// A sharer that keeps what it was asked to share.
class _Sharer implements SessionLogSharer {
  final shared = <String>[];
  Completer<void>? pending;

  @override
  Future<void> share(String path, {Rect? origin}) async {
    shared.add(path);
    await pending?.future;
  }
}

void main() {
  group('SessionLogs', () {
    late Directory temp;
    late Directory logs;

    setUp(() async {
      temp = await Directory.systemTemp.createTemp('session_logs_test');
      logs = Directory('${temp.path}/nav-sessions');
    });
    tearDown(() => temp.delete(recursive: true));

    SessionLogs sessionLogs() =>
        SessionLogs(directory: () async => logs, sharer: _Sharer())
          ..enabled = true;

    Future<void> write(String name, int bytes) =>
        File('${logs.path}/$name').writeAsBytes(List.filled(bytes, 0));

    test(
      'clears logs and interrupted writes without following links',
      () async {
        final sessions = sessionLogs();
        await sessions.clear(logs);
        expect(await logs.exists(), isFalse);
        await logs.create();
        final outside = await File('${temp.path}/nav-1765395045123.cnavlog')
            .create();
        await Link('${logs.path}/nav-1765395045124.cnavlog')
            .create(outside.path);
        await Directory('${logs.path}/sub').create();
        await write('sub/nav-1765395045123.cnavlog', 1);
        await write('notes.txt', 1);
        for (final name in [
          'nav-1765395045123.cnavlog',
          'nav-1765395045125.cnavlog',
          'nav-123.cnavlog',
          'nav-1765395045125.cnavlog.tmp',
          '.tmp7A32tc',
        ]) {
          await write(name, 0);
        }
        await sessions.clear(logs);
        await sessions.clear(logs);
        expect(
          await logs.list(followLinks: false).map((e) => e.path).toList(),
          unorderedEquals([
            '${logs.path}/nav-1765395045124.cnavlog',
            '${logs.path}/sub',
            '${logs.path}/notes.txt',
          ]),
        );
        expect(await outside.exists(), isTrue);
        expect(
          await File('${logs.path}/sub/nav-1765395045123.cnavlog').exists(),
          isTrue,
        );
      },
    );

    test('refuses a link in place of the session directory', () async {
      final outside = await Directory('${temp.path}/unrelated').create();
      final file = await File('${outside.path}/nav-1765395045123.cnavlog')
          .create();
      await Link(logs.path).create(outside.path);
      await expectLater(
        sessionLogs().clear(logs),
        throwsA(isA<FileSystemException>()),
      );
      expect(await file.exists(), isTrue);
    });

    test(
      'clears even a late Android share copy and spares other cached files',
      () async {
        await logs.create();
        const name = 'nav-1765395045123.cnavlog';
        await write(name, 1);
        final cache = await Directory('${temp.path}/share_plus').create();
        final unrelated = await File('${cache.path}/.tmpAB1234').create();
        final voice = await File('${cache.path}/voice').create();
        final copy = File('${cache.path}/$name');
        final pending = Completer<void>();
        final sessions = SessionLogs(
          directory: () async => logs,
          sharer: _Sharer()..pending = pending,
          shareCache: () async => cache,
        )..enabled = true;
        final sharing = sessions.share((await sessions.list()).single);
        sessions.enabled = false;
        final clearing = sessions.clear(logs);
        await pumpEventQueue();
        await copy.create();
        pending.complete();
        await sharing;
        await clearing;
        expect(await logs.list().toList(), isEmpty);
        expect(await copy.exists(), isFalse);
        expect(await unrelated.exists(), isTrue);
        expect(await voice.exists(), isTrue);
      },
    );

    test('a restored page cannot list or share while disabled', () async {
      final pending = Completer<List<SessionLogEntry>>();
      final sharer = _Sharer();
      final sessions = SessionLogs(
        directory: () async => logs,
        sharer: sharer,
        lister: (_) => pending.future,
      );
      final file = SessionLogFile(
        path: '${logs.path}/nav-1765395045123.cnavlog',
        started: DateTime.fromMillisecondsSinceEpoch(1765395045123),
        bytes: 1,
      );
      expect(await sessions.list(), isEmpty);
      await expectLater(sessions.share(file), throwsStateError);
      sessions.enabled = true;
      final listing = sessions.list();
      await pumpEventQueue();
      sessions.enabled = false;
      await expectLater(sessions.share(file), throwsStateError);
      expect(sharer.shared, isEmpty);
      sessions.enabled = true;
      pending.complete([(path: file.path, bytes: file.bytes)]);
      expect(await listing, isEmpty);
    });

    test('is the session logs, newest first, and nothing else', () async {
      await logs.create();
      await write('nav-1765395045123.cnavlog', 10);
      await write('nav-1765481445123.cnavlog', 2000);
      await write('nav-1765308645123.cnavlog', 0);
      for (final name in [
        'notes.txt',
        'nav-abc.cnavlog',
        'nav-123.cnavlog',
        'nav-17653950451234.cnavlog',
        'nav-1765395045123.cnavlog.tmp',
        'xnav-1765395045123.cnavlog',
      ]) {
        await write(name, 1);
      }
      await Directory('${logs.path}/nav-1765567845123.cnavlog').create();
      await Directory('${logs.path}/sub').create();

      final files = await sessionLogs().list();
      expect(
        [for (final f in files) f.path],
        [
          '${logs.path}/nav-1765481445123.cnavlog',
          '${logs.path}/nav-1765395045123.cnavlog',
          '${logs.path}/nav-1765308645123.cnavlog',
        ],
      );
      expect([for (final f in files) f.bytes], [2000, 10, 0]);
      expect(
        files[1].started,
        DateTime.fromMillisecondsSinceEpoch(1765395045123),
      );
    });

    test('leaves out the one being recorded', () async {
      await logs.create();
      await write('nav-1765395045123.cnavlog', 10);
      await write('nav-1765481445123.cnavlog', 20);
      final sessions = sessionLogs();
      final release = sessions.markWriting(
        '${logs.path}/nav-1765481445123.cnavlog',
      );
      expect(
        [for (final f in await sessions.list()) f.path],
        ['${logs.path}/nav-1765395045123.cnavlog'],
      );
      release();
      expect(await sessions.list(), hasLength(2));
    });

    test('is empty without the directory', () async {
      expect(await logs.exists(), isFalse);
      expect(await sessionLogs().list(), isEmpty);
    });

    test('a late finish cannot expose a new writer with the same name', () {
      final sessions = sessionLogs();
      final path = '${logs.path}/nav-1765395045123.cnavlog';
      final earlier = sessions.markWriting(path);
      final later = sessions.markWriting(path);
      earlier();
      expect(sessions.isWriting(path), isTrue);
      later();
      expect(sessions.isWriting(path), isFalse);
    });

    test(
      'hides both draining and current files from listing and sharing',
      () async {
        await logs.create();
        await write('nav-1765395045123.cnavlog', 10);
        await write('nav-1765481445123.cnavlog', 20);
        final sessions = sessionLogs();
        final files = await sessions.list();
        final release = sessions.markWriting(files.last.path);
        sessions.markWriting(files.first.path);
        expect(await sessions.list(), isEmpty);
        await expectLater(sessions.share(files.last), throwsStateError);
        release();
        expect((await sessions.list()).single.path, files.last.path);
        await expectLater(sessions.share(files.first), throwsStateError);
      },
    );

    test('shares through its sharer, but not the one being recorded', () async {
      final sharer = _Sharer();
      final sessions = SessionLogs(directory: () async => logs, sharer: sharer)
        ..enabled = true;
      final file = SessionLogFile(
        path: '${logs.path}/nav-1765395045123.cnavlog',
        started: DateTime.fromMillisecondsSinceEpoch(1765395045123),
        bytes: 1,
      );
      await sessions.share(file);
      expect(sharer.shared, [file.path]);
      sessions.markWriting(file.path);
      await expectLater(sessions.share(file), throwsStateError);
      expect(sharer.shared, [file.path]);
    });
  });

  group('sessionLogDirectoryPath', () {
    Future<String> path(TargetPlatform platform) => sessionLogDirectoryPath(
      platform,
      support: () async => '/data/user/0/app/files',
      cache: () async => '/var/mobile/Library/Caches',
    );

    test("on Android is no_backup beside the support directory", () async {
      expect(
        await path(TargetPlatform.android),
        '/data/user/0/app/no_backup/nav-sessions',
      );
    });

    test('on iOS is in the caches directory', () async {
      expect(
        await path(TargetPlatform.iOS),
        '/var/mobile/Library/Caches/nav-sessions',
      );
    });

    test('elsewhere is in the support directory', () async {
      for (final platform in [
        TargetPlatform.linux,
        TargetPlatform.macOS,
        TargetPlatform.windows,
        TargetPlatform.fuchsia,
      ]) {
        expect(
          await path(platform),
          '/data/user/0/app/files/nav-sessions',
          reason: '$platform',
        );
      }
    });

    test('asks only for the directory it needs', () async {
      Future<String> never() => throw StateError('not this one');
      expect(
        await sessionLogDirectoryPath(
          TargetPlatform.android,
          support: () async => '/a/files',
          cache: never,
        ),
        '/a/no_backup/nav-sessions',
      );
      expect(
        await sessionLogDirectoryPath(
          TargetPlatform.iOS,
          support: never,
          cache: () async => '/c',
        ),
        '/c/nav-sessions',
      );
    });
  });
}
