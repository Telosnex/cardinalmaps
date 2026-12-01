import 'dart:io';

import 'package:cardinal/navigation/trace_report.dart';
import 'package:cardinal/offline/offline_mode.dart';
import 'package:cardinal/store/store.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';

/// Uploads waiting, in memory.
class MemoryStore implements PendingTraceStore {
  final traces = <PendingTrace>[];
  int _next = 0;

  @override
  Future<List<PendingTrace>> list() async => List.of(traces);

  @override
  Future<void> add(String json, DateTime at) async =>
      traces.add(PendingTrace(id: '${_next++}', queuedAt: at, json: json));

  @override
  Future<void> remove(PendingTrace trace) async =>
      traces.removeWhere((t) => t.id == trace.id);
}

/// A server that answers each upload with the next of [statuses] (204 once they run out),
/// or throws for a status of 0 (no network), and records what it was sent.
class Server {
  Server([List<int>? statuses]) : statuses = statuses ?? [];

  final List<int> statuses;
  final requests = <http.Request>[];

  late final client = MockClient((request) async {
    requests.add(request);
    final status = statuses.isEmpty ? 204 : statuses.removeAt(0);
    if (status == 0) throw const SocketException('no network');
    return http.Response('', status);
  });

  List<String> get bodies => [for (final r in requests) r.body];
}

void main() {
  final start = DateTime.utc(2026, 11, 30, 9);
  late DateTime now;
  late bool offline;
  late MemoryStore store;

  setUp(() {
    now = start;
    offline = false;
    store = MemoryStore();
  });

  TraceUploads uploads(
    Server server, {
    String base = 'https://example.org/traces/',
  }) => TraceUploads(
    base: base,
    client: server.client,
    store: store,
    offline: () async => offline,
    now: () => now,
  );

  test(
    'an upload is posted as JSON to the endpoint, and nothing else',
    () async {
      final server = Server();
      await uploads(server).send('{"a": 1}');
      final request = server.requests.single;
      expect(request.method, 'POST');
      expect(
        request.url,
        Uri.parse('https://example.org/traces/v1/trace-report'),
      );
      expect(request.body, '{"a": 1}');
      expect(request.headers['Content-Type'], startsWith('application/json'));
      expect(
        request.headers.keys.map((k) => k.toLowerCase()),
        isNot(contains('cookie')),
      );
      expect(store.traces, isEmpty);
    },
  );

  test('without an endpoint, nothing is sent or kept', () async {
    final server = Server();
    final none = uploads(server, base: '');
    expect(none.enabled, isFalse);
    await none.send('{}');
    await none.retry();
    expect(server.requests, isEmpty);
    expect(store.traces, isEmpty);
  });

  test('an upload that may go later is kept, and sent with the next', () async {
    for (final status in [0, 408, 429, 500, 502, 503]) {
      store = MemoryStore();
      final server = Server([status, status]);
      final u = uploads(server);
      await u.send('first');
      expect(store.traces.single.json, 'first', reason: '$status');
      // The next session's upload goes, and so does the one kept, oldest first.
      await u.send('second');
      expect(store.traces, isEmpty, reason: '$status');
      expect(server.bodies.sublist(server.bodies.length - 2), [
        'second',
        'first',
      ]);
    }
  });

  test('an upload the server refuses is dropped', () async {
    for (final status in [400, 413, 422]) {
      store = MemoryStore();
      final server = Server([status]);
      await uploads(server).send('bad');
      expect(store.traces, isEmpty, reason: '$status');
      expect(server.requests, hasLength(1));
    }
  });

  test('retrying stops at the first that still can\'t go', () async {
    final server = Server([0, 0, 0, 0]);
    final u = uploads(server);
    await u.send('a');
    now = now.add(const Duration(minutes: 1));
    await u.send('b');
    expect(store.traces.map((t) => t.json), ['a', 'b']);
    // At the app's start, with the network back: both go, oldest first.
    server.requests.clear();
    await u.retry();
    expect(server.bodies, ['a', 'b']);
    expect(store.traces, isEmpty);
  });

  test(
    'in offline mode an upload is kept, and not retried until it ends',
    () async {
      final server = Server();
      final u = uploads(server);
      offline = true;
      await u.send('kept');
      await u.retry();
      expect(server.requests, isEmpty);
      expect(store.traces.single.json, 'kept');
      offline = false;
      await u.retry();
      expect(server.bodies, ['kept']);
      expect(store.traces, isEmpty);
    },
  );

  test('offline mode coming on during a retry stops the uploads after the one under way', () async {
    final server = Server([0, 0, 0, 0]);
    final u = uploads(server);
    await u.send('a');
    now = now.add(const Duration(minutes: 1));
    await u.send('b');
    expect(store.traces.map((t) => t.json), ['a', 'b']);
    // The first goes; while it's under way, offline mode comes on.
    final sent = <String>[];
    final v = TraceUploads(
      base: 'https://example.org/traces/',
      client: MockClient((request) async {
        sent.add(request.body);
        offline = true;
        return http.Response('', 204);
      }),
      store: store,
      offline: () async => offline,
      now: () => now,
    );
    await v.retry();
    expect(sent, ['a']);
    expect(store.traces.map((t) => t.json), ['b']);
  });

  group('OfflineSince', () {
    test('sees offline mode that came on and went off between looks', () async {
      final mode = OfflineMode(SettingsStore.inMemory());
      expect(await mode.current(), isFalse);
      final since = OfflineSince(mode);
      expect(since.seen, isFalse);
      await mode.set(true);
      await mode.set(false);
      expect(await mode.current(), isFalse);
      expect(since.seen, isTrue);
      since.dispose();
    });

    test('is seen at once when made in offline mode', () {
      expect(OfflineSince(OfflineMode.fixed(true)).seen, isTrue);
      expect(OfflineSince(OfflineMode.fixed(false)).seen, isFalse);
    });

    test('stops following once disposed', () async {
      final mode = OfflineMode(SettingsStore.inMemory());
      await mode.current();
      final since = OfflineSince(mode)..dispose();
      await mode.set(true);
      expect(since.seen, isFalse);
    });
  });

  test('uploads waiting over a week, or past ten, are dropped', () async {
    final server = Server();
    final u = uploads(server);
    offline = true;
    for (var i = 0; i < 12; i++) {
      await u.send('$i');
      now = now.add(const Duration(hours: 1));
    }
    // The ten newest wait.
    expect(store.traces.map((t) => t.json), [
      for (var i = 2; i < 12; i++) '$i',
    ]);
    // Over a week after the third was kept (at 02:00), it goes; the fourth, a week old
    // to the second, stays.
    now = start.add(maxPendingAge + const Duration(hours: 3));
    offline = false;
    await u.retry();
    expect(server.bodies, [for (var i = 3; i < 12; i++) '$i']);
  });

  test('uploads waiting are pruned in offline mode too', () async {
    final server = Server();
    final u = uploads(server);
    offline = true;
    await u.send('old');
    now = now.add(maxPendingAge + const Duration(seconds: 1));
    await u.retry();
    expect(store.traces, isEmpty);
    expect(server.requests, isEmpty);
  });

  test('uploads wait in files, oldest first, across restarts', () async {
    final dir = await Directory.systemTemp.createTemp('trace-uploads');
    addTearDown(() => dir.delete(recursive: true));
    final files = FilePendingTraceStore(() async => '${dir.path}/pending');
    expect(await files.list(), isEmpty);
    await files.add('{"b": 2}', start.add(const Duration(seconds: 1)));
    await files.add('{"a": 1}', start);
    // Another store over the same folder, as after a restart.
    final again = FilePendingTraceStore(() async => '${dir.path}/pending');
    final listed = await again.list();
    expect(listed.map((t) => t.json), ['{"a": 1}', '{"b": 2}']);
    expect(listed.first.queuedAt.isAtSameMomentAs(start), isTrue);
    await again.remove(listed.first);
    expect((await files.list()).map((t) => t.json), ['{"b": 2}']);
    // Nothing half written is read, and it's deleted.
    final part = File('${dir.path}/pending/1-0.json.part')
      ..writeAsStringSync('{');
    expect(await files.list(), hasLength(1));
    expect(part.existsSync(), isFalse);
  });
}
