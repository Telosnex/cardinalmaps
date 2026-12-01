/// Driving measured for traffic priors (Part 1 of
/// `valinor/docs/traffic-priors-from-traces.md`): each driving navigation session is
/// measured as it's matched to the roads, and its totals are uploaded once, at its end.
///
/// There is no switch for it. Offline mode is the only thing that stops it: a session
/// doesn't start measuring in offline mode, stops measuring (and uploads nothing) as soon
/// as offline mode is on, even for a moment, and uploads that failed aren't retried while
/// it is.
/// A build without `CARDINAL_TRACE_REPORT_URL` measures nothing.
///
/// An upload carries no user or device identifier and sets no cookie; it is the rows'
/// JSON, and the headers the app's HTTP client sends.
library;

import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:http/http.dart' as http;
import 'package:routing/routing.dart';

import '../directions/route_source.dart';
import '../offline/offline_mode.dart';
import 'road_matcher.dart';

/// The measurement of one driving session, as navigation uses it.
abstract class DriveMeasurement {
  /// Where the last of [fixes] (oldest first) was, matched to the roads for a car as
  /// [RoadMatcher.match] matches it, and measured with the same match. Null if it couldn't
  /// be matched. Never throws.
  Future<MatchedPosition?> match(List<NavLocation> fixes);

  /// Ends the session and uploads what it measured, if anything. Nothing else may be
  /// called after. Never throws.
  Future<void> finish();
}

/// Starts measuring a driving session of [route] that started at [started]; null if it
/// isn't to be measured. Fixes from before [started] (free drive's, still in the match
/// window) aren't measured, and no road near one of [route]'s stops or ends counts,
/// whenever navigation says it passed them: [route] is the one the trip started with.
typedef DriveMeasurementStarter = Future<DriveMeasurement?> Function(
  DateTime started,
  NavigableRoute route,
);

/// Whether offline mode has been on at any moment since this was made, from its
/// notifications, not by asking now and then: a session that saw offline mode, even between
/// two fixes, measures and uploads nothing. [dispose] stops following it.
class OfflineSince {
  OfflineSince(this._mode) : _seen = _mode.value ?? false {
    _mode.addListener(_changed);
  }

  final OfflineMode _mode;
  bool _seen;

  /// Whether offline mode has been on.
  bool get seen => _seen;

  void _changed() {
    if (_mode.value ?? false) _seen = true;
  }

  void dispose() => _mode.removeListener(_changed);
}

/// [DriveMeasurement]s in the routing library, over the offline area's streets.
class OfflineDriveMeasurements {
  OfflineDriveMeasurements({
    required this._area,
    required this._matcher,
    required this._uploads,
    required this._offline,
    required this._cacheDirectory,
  });

  final OfflineAreaSource _area;
  final RoadMatcher _matcher;
  final TraceUploads _uploads;
  final OfflineMode _offline;
  final Future<String> Function() _cacheDirectory;

  /// A [DriveMeasurementStarter]: a session's measurement, or null without an upload URL,
  /// in offline mode (or if it was on while starting), or without an offline area to
  /// measure on.
  Future<DriveMeasurement?> start(
    DateTime started,
    NavigableRoute route,
  ) async {
    if (!_uploads.enabled) return null;
    final offline = OfflineSince(_offline);
    TraceMeasurement? measurement;
    try {
      if (await _offline.current() || offline.seen) {
        offline.dispose();
        return null;
      }
      final area = await _area();
      if (area == null) {
        offline.dispose();
        return null;
      }
      await initRouting();
      measurement = TraceMeasurement.start(
        routingRelease: area.routingRelease,
        cacheDir: await _cacheDirectory(),
        startedMs: started.millisecondsSinceEpoch,
        route: route,
      );
      if (offline.seen) {
        measurement.dispose();
        offline.dispose();
        return null;
      }
      return _RustDriveMeasurement(
        measurement,
        area: _area,
        matcher: _matcher,
        uploads: _uploads,
        offline: offline,
      );
    } on Object catch (e) {
      debugPrint(
        'trace report: not measuring: ${e is TraceReportError ? e.message : e}',
      );
      measurement?.dispose();
      offline.dispose();
      return null;
    }
  }
}

class _RustDriveMeasurement implements DriveMeasurement {
  _RustDriveMeasurement(
    this._measurement, {
    required this._area,
    required this._matcher,
    required this._uploads,
    required this._offline,
  });

  /// Null once finished, or stopped by offline mode.
  TraceMeasurement? _measurement;
  final OfflineAreaSource _area;
  final RoadMatcher _matcher;
  final TraceUploads _uploads;

  /// Followed until the session is finished or stopped.
  final OfflineSince _offline;

  Future<MatchedPosition?> _plain(List<NavLocation> fixes) =>
      _matcher.match(NavigationMode.driving, fixes, wheelchair: false);

  @override
  Future<MatchedPosition?> match(List<NavLocation> fixes) async {
    final measurement = _measurement;
    if (measurement == null || fixes.isEmpty) return _plain(fixes);
    try {
      if (_offline.seen) {
        // Offline mode stops the measuring at once, and nothing measured is uploaded.
        _stop();
        return await _plain(fixes);
      }
      final area = await _area();
      if (area == null) return null;
      final newest = DateTime.fromMillisecondsSinceEpoch(
        fixes.last.timestampMs.toInt(),
      );
      return await area.useRouter(
        (router) => measurement.matchPosition(
          router: router,
          fixes: fixes,
          utcOffsetSeconds: newest.timeZoneOffset.inSeconds,
        ),
      );
    } on Object catch (e) {
      debugPrint('trace report: match: $e');
      return null;
    }
  }

  void _stop() {
    final measurement = _measurement;
    _measurement = null;
    if (measurement == null) return;
    measurement.dispose();
    _offline.dispose();
  }

  @override
  Future<void> finish() async {
    final measurement = _measurement;
    _measurement = null;
    if (measurement == null) return;
    try {
      if (_offline.seen) return;
      final area = await _area();
      if (area == null) return;
      final json = await area.useRouter(
        (router) => measurement.finish(router: router),
      );
      // Offline mode may have come on while it finished.
      if (json != null && !_offline.seen) await _uploads.send(json);
    } on Object catch (e) {
      debugPrint('trace report: finish: $e');
    } finally {
      measurement.dispose();
      _offline.dispose();
    }
  }
}

/// An upload that couldn't be sent yet: its JSON, and when it was first tried.
@immutable
class PendingTrace {
  const PendingTrace({
    required this.id,
    required this.queuedAt,
    required this.json,
  });

  /// Its key in its [PendingTraceStore].
  final String id;
  final DateTime queuedAt;
  final String json;
}

/// Where uploads that couldn't be sent wait, across restarts.
abstract class PendingTraceStore {
  /// Every pending upload, oldest first.
  Future<List<PendingTrace>> list();

  /// Keeps [json], first tried at [at].
  Future<void> add(String json, DateTime at);

  /// Forgets [trace].
  Future<void> remove(PendingTrace trace);
}

/// [PendingTraceStore] as files in a directory: `<milliseconds>-<n>.json`, named for when
/// each was first tried, which only the phone ever reads.
class FilePendingTraceStore implements PendingTraceStore {
  FilePendingTraceStore(this._directory);

  final Future<String> Function() _directory;
  int _added = 0;

  Future<Directory> get _dir async => Directory(await _directory());

  /// Every pending upload, oldest first. Files left half written, by a crash between
  /// writing one and moving it into place, are deleted: nothing else writes here while
  /// this lists, since [TraceUploads] makes one call at a time.
  @override
  Future<List<PendingTrace>> list() async {
    final dir = await _dir;
    if (!await dir.exists()) return const [];
    final traces = <PendingTrace>[];
    await for (final entity in dir.list()) {
      if (entity is File && entity.path.endsWith('.part')) {
        try {
          await entity.delete();
        } on FileSystemException catch (e) {
          debugPrint('trace report: part: $e');
        }
        continue;
      }
      if (entity is! File || !entity.path.endsWith('.json')) continue;
      final name = entity.uri.pathSegments.last;
      final ms = int.tryParse(name.split('-').first);
      if (ms == null) continue;
      try {
        traces.add(
          PendingTrace(
            id: entity.path,
            queuedAt: DateTime.fromMillisecondsSinceEpoch(ms),
            json: await entity.readAsString(),
          ),
        );
      } on FileSystemException catch (e) {
        debugPrint('trace report: pending: $e');
      }
    }
    traces.sort((a, b) => a.id.compareTo(b.id));
    traces.sort((a, b) => a.queuedAt.compareTo(b.queuedAt));
    return traces;
  }

  @override
  Future<void> add(String json, DateTime at) async {
    final dir = await _dir;
    await dir.create(recursive: true);
    final name = '${at.millisecondsSinceEpoch}-${_added++}.json';
    // Whole or not at all: written aside, then moved into place.
    final part = File('${dir.path}/$name.part');
    await part.writeAsString(json, flush: true);
    await part.rename('${dir.path}/$name');
  }

  @override
  Future<void> remove(PendingTrace trace) async {
    try {
      await File(trace.id).delete();
    } on FileSystemException catch (e) {
      debugPrint('trace report: remove: $e');
    }
  }
}

/// How long an upload that couldn't be sent is kept. Provisional.
const maxPendingAge = Duration(days: 7);

/// The most uploads kept waiting; past it the oldest are dropped. Provisional.
const maxPendingTraces = 10;

/// How long an upload may take before it's tried again later.
const traceUploadTimeout = Duration(seconds: 30);

/// What became of one try at sending an upload.
enum _Sent {
  /// The server stored it.
  stored,

  /// The server will never take it (400: invalid; 413: too large): it's dropped.
  refused,

  /// It may go through later: a timeout, the server unavailable, or no network.
  later,
}

/// Sends session uploads to `POST <base>/v1/trace-report`, keeping those that couldn't be
/// sent in a [PendingTraceStore] to try again: at the next session's end, and when the
/// app starts. Each is kept for [maxPendingAge], and at most [maxPendingTraces] wait.
///
/// Delivery is at least once: an upload whose answer was lost is sent again, and the
/// server takes the copy; there's no identifier to tell them apart, on purpose.
class TraceUploads {
  TraceUploads({
    required String base,
    required this._client,
    required this._store,
    required this._offline,
    DateTime Function()? now,
  }) : _endpoint = base.isEmpty
           ? null
           : Uri.parse(
               '${base.endsWith('/') ? base.substring(0, base.length - 1) : base}'
               '/v1/trace-report',
             ),
       _now = now ?? DateTime.now;

  final Uri? _endpoint;
  final http.Client _client;
  final PendingTraceStore _store;
  final Future<bool> Function() _offline;
  final DateTime Function() _now;

  /// Every send and retry, one at a time, so none is sent twice at once.
  Future<void> _queue = Future.value();

  /// Whether uploads have somewhere to go.
  bool get enabled => _endpoint != null;

  Future<void> _serial(Future<void> Function() work) {
    final done = _queue.then((_) => work());
    _queue = done.then<void>((_) {}, onError: (Object _) {});
    return done;
  }

  /// Sends [json], a session's upload, keeping it to try again if it can't go now; then
  /// tries those waiting. Never throws.
  Future<void> send(String json) => _serial(() async {
    final endpoint = _endpoint;
    if (endpoint == null) return;
    try {
      final offline = await _offline();
      if (offline || await _post(endpoint, json) == _Sent.later) {
        await _store.add(json, _now());
      }
      if (offline) {
        await _prune();
      } else {
        await _retry(endpoint);
      }
    } on Object catch (e) {
      debugPrint('trace report: send: $e');
    }
  });

  /// Drops the uploads waiting too long, or past the most, then tries the rest, oldest
  /// first, unless in offline mode; stops at the first that can't go yet. Never throws.
  Future<void> retry() => _serial(() async {
    try {
      final endpoint = _endpoint;
      if (endpoint == null || await _offline()) {
        // Pruned all the same, so nothing outlives its week, whatever the mode.
        await _prune();
        return;
      }
      await _retry(endpoint);
    } on Object catch (e) {
      debugPrint('trace report: retry: $e');
    }
  });

  /// Drops the uploads waiting past [maxPendingAge], and the oldest past
  /// [maxPendingTraces]; the rest, oldest first.
  Future<List<PendingTrace>> _prune() async {
    final now = _now();
    final kept = <PendingTrace>[];
    for (final trace in await _store.list()) {
      if (now.difference(trace.queuedAt) > maxPendingAge) {
        await _store.remove(trace);
      } else {
        kept.add(trace);
      }
    }
    final over = kept.length - maxPendingTraces;
    if (over <= 0) return kept;
    for (final trace in kept.take(over)) {
      await _store.remove(trace);
    }
    return kept.sublist(over);
  }

  /// Sends the uploads waiting, oldest first, until one can't go yet, or offline mode
  /// comes on: an upload under way then finishes, but no other starts.
  Future<void> _retry(Uri endpoint) async {
    for (final trace in await _prune()) {
      if (await _offline()) return;
      if (await _post(endpoint, trace.json) == _Sent.later) return;
      await _store.remove(trace);
    }
  }

  Future<_Sent> _post(Uri endpoint, String json) async {
    try {
      final response = await _client
          .post(
            endpoint,
            headers: const {'Content-Type': 'application/json'},
            body: json,
          )
          .timeout(traceUploadTimeout);
      final status = response.statusCode;
      if (status >= 200 && status < 300) return _Sent.stored;
      // 408 (timed out) and 429 (too many) may pass later, as may the server's 5xx;
      // any other 4xx never will.
      if (status == 408 || status == 429 || status >= 500) return _Sent.later;
      debugPrint('trace report: refused: $status ${response.body}');
      return _Sent.refused;
    } on Object catch (e) {
      debugPrint('trace report: upload: $e');
      return _Sent.later;
    }
  }
}
