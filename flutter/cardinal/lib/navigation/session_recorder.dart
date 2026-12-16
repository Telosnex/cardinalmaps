/// Recording turn-by-turn trips to session logs (`developer/session_logs.dart`): what
/// the navigation controller tells [SessionRecorder] of a trip goes, through the
/// routing library, into the trip's file. The library records each route and what
/// navigation made of each fix itself.
library;

import 'dart:async';
import 'dart:io';

import 'package:package_info_plus/package_info_plus.dart';
import 'package:routing/routing.dart';

import '../developer/developer_mode.dart';
import '../developer/session_logs.dart';
import '../store/store.dart';

/// What the navigation controller records of a trip, so tests can fake it.
/// Every call returns at once and never throws.
abstract class SessionRecorder {
  bool get recording;

  /// Starts recording a trip, ending the one being recorded first.
  void start({required NavigationMode mode, required bool wheelchair});
  void fix(NavLocation fix);
  void command(SessionCommand command, {String detail = ''});
  void locationProblem(String problem);
  void state(String from, String to);
  void rerouteRequest(NavLocation origin);
  void spoken(String text);
  void text(SessionLogLevel level, SessionLogSource source, String message);

  /// Stops recording; does nothing when not recording.
  void end();
}

/// The routing library's session log calls, so the recorder can be tested without the
/// library.
abstract class SessionLogBridge {
  String start({
    required String dir,
    required int? keep,
    required SessionLogHeader header,
  });
  Future<bool> prune({required String dir, required int keep});
  void end();
  Future<bool> finished({required String path});
  void fix({required NavLocation fix});
  void command({required SessionCommand command, required String detail});
  void locationProblem({required String problem});
  void state({required String from, required String to});
  void rerouteRequest({required NavLocation origin});
  void spoken({required String text});
  void text({
    required SessionLogLevel level,
    required SessionLogSource source,
    required String message,
  });
}

/// [SessionLogBridge] on the routing library, which must be loaded.
class RustSessionLogBridge implements SessionLogBridge {
  const RustSessionLogBridge();

  @override
  String start({
    required String dir,
    required int? keep,
    required SessionLogHeader header,
  }) => sessionLogStart(
    dir: dir,
    // Keep everything until the retention limit is known. The bridge takes a u32.
    keep: keep ?? 0xffffffff,
    header: header,
  );

  @override
  Future<bool> prune({required String dir, required int keep}) =>
      sessionLogPrune(dir: dir, keep: keep);

  @override
  void end() => sessionLogEnd();

  @override
  Future<bool> finished({required String path}) =>
      sessionLogFinished(path: path);

  @override
  void fix({required NavLocation fix}) => sessionLogFix(fix: fix);

  @override
  void command({required SessionCommand command, required String detail}) =>
      sessionLogCommand(command: command, detail: detail);

  @override
  void locationProblem({required String problem}) =>
      sessionLogLocationProblem(problem: problem);

  @override
  void state({required String from, required String to}) =>
      sessionLogState(from: from, to: to);

  @override
  void rerouteRequest({required NavLocation origin}) =>
      sessionLogRerouteRequest(origin: origin);

  @override
  void spoken({required String text}) => sessionLogSpoken(text: text);

  @override
  void text({
    required SessionLogLevel level,
    required SessionLogSource source,
    required String message,
  }) => sessionLogText(level: level, source: source, message: message);
}

/// Records only trips that start in developer mode, keeping [sessionLogWindow]
/// files in [SessionLogs]' directory.
///
/// [start] can't wait, so all it needs is looked up ahead: the directory, the app's
/// package, the routing release (looked up again after each trip starts and ends, for
/// the next) and the settings. A trip started before developer mode and the
/// directory are known isn't recorded. Nothing here logs, as the app's log is
/// recorded through [text].
class RustSessionRecorder implements SessionRecorder {
  RustSessionRecorder({
    required this._logs,
    required SettingsStore settings,
    required Future<PackageInfo> package,
    required this._routingRelease,
    required this._simulated,
    this._bridge = const RustSessionLogBridge(),
    this._clock = DateTime.now,
    String? platform,
    String? osVersion,
  }) : _platform = platform ?? Platform.operatingSystem,
       _osVersion = osVersion ?? Platform.operatingSystemVersion {
    _resolve(() => package, (info) => _package = info);
    _subscriptions = [
      settings
          .watchEveryChange(developerMode)
          .listen(_modeChanged, onError: (Object _) => _modeChanged(null)),
      settings.watch(sessionLogWindow).listen((stored) {
        _window = stored;
        _pruneIfReady();
      }, onError: _ignore),
    ];
  }

  final SessionLogs _logs;
  final Future<String> Function() _routingRelease;
  final bool _simulated;
  final SessionLogBridge _bridge;
  final DateTime Function() _clock;
  final String _platform;
  final String _osVersion;
  late final List<StreamSubscription<Object?>> _subscriptions;

  Directory? _dir;
  PackageInfo? _package;
  String _release = '';
  bool _developerMode = false;
  int? _window;

  ({String path, void Function() release, bool deferred})? _active;

  // A previous trip can still be opening or flushing its file when the
  // current trip ends. Wait for all of them, including deferred pruning.
  final _finishing = <Future<void>>{};
  bool _clearRequired = false;
  bool _preparing = false;

  void _modeChanged(bool? on) {
    _developerMode = on == true;
    if (_developerMode) {
      _refreshRelease();
    } else {
      // Stop native capture synchronously. A settings error also stops
      // recording, but only a known off setting authorizes deletion.
      if (on == false) _clearRequired = true;
      _pendingPrune = false;
      end();
      _logs.enabled = false;
    }
    unawaited(_prepare());
  }

  /// The first off value also clears recordings left by earlier versions.
  /// Turning developer mode back on while waiting for the directory or a
  /// writer must neither cancel that deletion nor race it with a new file.
  Future<void> _prepare() async {
    if (_preparing) return;
    _preparing = true;
    try {
      final dir = _dir ??= await _logs.directory();
      if (_clearRequired) {
        await Future.wait(_finishing);
        await _logs.clear(dir);
        _clearRequired = false;
      }
      _logs.enabled = _developerMode;
    } on Object {
      // Stay closed. Retry on the next trip, mode change or app launch.
    } finally {
      _preparing = false;
    }
  }

  void _track(Future<void> work) {
    _finishing.add(work);
    unawaited(work.whenComplete(() => _finishing.remove(work)));
  }

  // For trips that began before the limit loaded, wait for both a successful
  // recording and a known window, regardless of which happens first.
  bool _pendingPrune = false;

  void _pruneIfReady() {
    final keep = _window;
    if (!_pendingPrune || keep == null || !_logs.enabled) return;
    _pendingPrune = false;
    _track(_prune(keep));
  }

  Future<void> _prune(int keep) async {
    try {
      await _bridge.prune(dir: _dir!.path, keep: keep);
      _logs.refresh();
    } on Object {
      // The next recording applies the retention limit again.
    }
  }

  static void _ignore(Object _) {}

  /// Calls [then] with what [lookup] gives, unless it fails.
  static void _resolve<T>(
    Future<T> Function() lookup,
    void Function(T value) then,
  ) {
    try {
      unawaited(lookup().then(then, onError: _ignore));
    } on Object {
      // Not known, so not used.
    }
  }

  void _refreshRelease() =>
      _resolve(_routingRelease, (release) => _release = release);

  @override
  bool get recording => _active != null;

  @override
  void start({required NavigationMode mode, required bool wheelchair}) {
    if (recording) end();
    final dir = _dir;
    if (!_developerMode || _clearRequired || dir == null) {
      if (_clearRequired || _developerMode) unawaited(_prepare());
      return;
    }
    final package = _package;
    final header = SessionLogHeader(
      startedUnixMs: _clock().millisecondsSinceEpoch,
      appVersion: package?.version ?? '',
      buildNumber: package?.buildNumber ?? '',
      packageName: package?.packageName ?? '',
      platform: _platform,
      osVersion: _osVersion,
      routingRelease: _release,
      mode: mode,
      wheelchair: wheelchair,
      simulated: _simulated,
    );
    final keep = _window;
    final String path;
    try {
      path = _bridge.start(dir: dir.path, keep: keep, header: header);
    } on Object {
      _endBridge();
      return;
    }
    _active = (
      path: path,
      release: _logs.markWriting(path),
      deferred: keep == null,
    );
    _refreshRelease();
  }

  @override
  void end() {
    final active = _active;
    if (active == null) return;
    _active = null;
    _endBridge();
    _track(_finish(active.path, active.release, active.deferred));
    if (_developerMode) _refreshRelease();
  }

  Future<void> _finish(
    String path,
    void Function() release,
    bool deferred,
  ) async {
    try {
      final written = await _bridge.finished(path: path);
      if (written && deferred && _logs.enabled) {
        _pendingPrune = true;
        _pruneIfReady();
      }
    } on Object {
      // A bridge failure must not interrupt navigation.
    } finally {
      release();
    }
  }

  void _endBridge() {
    try {
      _bridge.end();
    } on Object {
      // Ended as far as this recorder is concerned.
    }
  }

  /// Makes [call] while recording; if it throws, the rest of the trip isn't recorded.
  void _record(void Function() call) {
    if (!recording) return;
    try {
      call();
    } on Object {
      end();
    }
  }

  @override
  void fix(NavLocation fix) => _record(() => _bridge.fix(fix: fix));

  @override
  void command(SessionCommand command, {String detail = ''}) =>
      _record(() => _bridge.command(command: command, detail: detail));

  @override
  void locationProblem(String problem) =>
      _record(() => _bridge.locationProblem(problem: problem));

  @override
  void state(String from, String to) =>
      _record(() => _bridge.state(from: from, to: to));

  @override
  void rerouteRequest(NavLocation origin) =>
      _record(() => _bridge.rerouteRequest(origin: origin));

  @override
  void spoken(String text) => _record(() => _bridge.spoken(text: text));

  @override
  void text(SessionLogLevel level, SessionLogSource source, String message) =>
      _record(
        () => _bridge.text(level: level, source: source, message: message),
      );

  /// Stops recording and following the settings.
  void dispose() {
    _developerMode = false;
    end();
    _logs.enabled = false;
    for (final subscription in _subscriptions) {
      unawaited(subscription.cancel());
    }
  }
}
