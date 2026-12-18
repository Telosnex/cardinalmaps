import 'dart:async';

import 'package:flutter/foundation.dart';

import '../store/store.dart';
import 'downloads/engine.dart';
import 'format.dart';
import 'offline_mode.dart';

/// One check for the whole app. Remember a deferred update even on a later
/// offline launch, but always get fresh release metadata before replacing areas.
class ReleaseUpdates extends ChangeNotifier {
  ReleaseUpdates({
    required this.downloads,
    required this.mode,
    required this.settings,
    required this.changed,
    required this.freeBytes,
  });

  final Future<OfflineDownloads?> downloads;
  final OfflineMode mode;
  final SettingsStore settings;
  final Future<void> Function(String? oldMap) changed;
  final Future<int> Function() freeBytes;

  static final _deferred = Setting.flag('offline.updateAvailable', false);
  StreamSubscription<bool>? _watch;
  bool _hasAreas = false;
  bool _pending = false;
  bool _disposed = false;
  bool _checking = false;
  bool _again = false;

  bool get available => _hasAreas && _pending;
  bool get online => mode.value == false;
  bool preparing = false;
  String? error;

  Future<void> start() async {
    try {
      final engine = await downloads;
      if (engine == null) return;
      _pending = await settings.get(_deferred);
      await mode.current();
      if (_disposed) return;
      mode.addListener(_modeChanged);
      _watch = engine.watchHasAreas().listen((hasAreas) {
        _hasAreas = hasAreas;
        notifyListeners();
        // Also handles deleting the last area after deferring an update.
        unawaited(check());
      });
    } on Object catch (e) {
      debugPrint('offline: starting update checks: $e');
    }
  }

  void _modeChanged() {
    notifyListeners();
    if (online) unawaited(check());
  }

  Future<void> check() async {
    if (_disposed || !online) return;
    if (_checking || preparing) {
      _again = true;
      return;
    }
    _checking = true;
    try {
      await _refresh(false);
    } finally {
      _checking = false;
      _checkAgain();
    }
  }

  void _checkAgain() {
    if (!_again) return;
    _again = false;
    unawaited(check());
  }

  Future<void> update() async {
    if (!available || !online || preparing || _disposed) return;
    preparing = true;
    error = null;
    notifyListeners();
    try {
      await _refresh(true);
    } finally {
      preparing = false;
      if (!_disposed) notifyListeners();
      _checkAgain();
    }
  }

  Future<void> _refresh(bool approved) async {
    try {
      final engine = await downloads;
      if (engine == null || _disposed || !online) return;
      final status = await engine.refreshPins(
        online: () => !_disposed && online,
        changed: changed,
        updateAreas: approved,
        checkSpace: (bytes, mapBytes) async {
          final needed = deviceBytes(bytes, mapBytes: mapBytes).most;
          if (needed > 0 && await freeBytes() < needed) {
            throw const _NoSpace();
          }
        },
      );
      if (_disposed || !online && status != PinStatus.updated) return;
      final pending = status == PinStatus.available;
      if (_pending == pending) return;
      _pending = pending;
      error = null;
      notifyListeners();
      await settings.set(_deferred, pending);
    } on Object catch (e) {
      debugPrint('offline: release update: $e');
      if (approved) {
        error = e is _NoSpace ? 'Free up space on this device and try again.' : 'Couldn’t update offline maps. Check your connection and try again.';
      }
    }
  }

  @override
  void dispose() {
    _disposed = true;
    mode.removeListener(_modeChanged);
    unawaited(_watch?.cancel());
    super.dispose();
  }
}

class _NoSpace implements Exception {
  const _NoSpace();
}
