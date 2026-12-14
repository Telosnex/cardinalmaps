import 'dart:async';

import 'package:flutter/foundation.dart';

import '../offline/downloads/database.dart' show RegionState;
import '../offline/downloads/engine.dart';
import '../store/store.dart';
import 'speech_engine.dart';

/// Only completed checks are stored. Tying them to an installation prevents a
/// re-download from reactivating an old preference before it has been tested.
enum VoiceCheck { enabled, disabled, tooSlow }

typedef VoiceCheckResult = ({String installation, VoiceCheck result});

final enhancedVoiceCheck = Setting<VoiceCheckResult?>(
  'navigation.enhancedVoices',
  null,
  encode: (value) => value == null
      ? null
      : {'installation': value.installation, 'result': value.result.name},
  decode: (json) {
    if (json case {
      'installation': final String id,
      'result': final String name,
    }) {
      for (final result in VoiceCheck.values) {
        if (result.name == name) return (installation: id, result: result);
      }
    }
    return null;
  },
);

/// Time only synthesis, at normal speed and pitch. Consume exactly the same
/// stream as navigation, without acquiring audio focus or buffering the audio.
Future<bool> checkVoiceSpeed(
  SpeechEngine engine,
  SpeechVoice voice, {
  required Duration stallTimeout,
  required bool Function() cancelled,
}) async {
  Future<int> count(String text) async {
    var samples = 0;
    await for (final chunk in engine.speak(voice, text).timeout(stallTimeout)) {
      if (cancelled()) throw StateError('speed check interrupted');
      samples += chunk.length;
    }
    if (samples == 0) throw StateError('no speech generated');
    return samples;
  }

  try {
    await count('Turn left ahead.');
    final timer = Stopwatch()..start();
    final samples =
        await count('In two hundred feet, turn left onto Pine Street.') +
        await count(
          'At the roundabout, take the second exit and continue for half a mile.',
        );
    timer.stop();
    return fastEnoughForDirections(samples, engine.sampleRate, timer.elapsed);
  } on TimeoutException {
    // A stall long enough to miss a direction also fails the speed requirement.
    return false;
  }
}

@visibleForTesting
bool fastEnoughForDirections(int samples, int rate, Duration elapsed) {
  if (rate <= 0 || elapsed.inMicroseconds <= 0) {
    throw StateError('invalid speech timing');
  }
  // Compare durations at 1.5x without rounding either one at the boundary.
  return samples * Duration.microsecondsPerSecond * 2 >=
      rate * elapsed.inMicroseconds * 3;
}

enum VoiceSetup {
  idle,
  downloading,
  downloadFailed,
  checking,
  saving,
  unavailable,
  interrupted,
  failed,
}

typedef _CheckSpeed = Future<bool> Function(
  OfflineDownloads downloads,
  SpeechFiles files,
  bool Function() cancelled,
);

/// Setup belongs to the speaker so leaving Settings does not lose a download
/// or start a second speed check. An interrupted check needs another tap.
class EnhancedVoices extends ChangeNotifier {
  EnhancedVoices(this._settings, this._check, this._release);

  final SettingsStore _settings;
  final _CheckSpeed _check;
  final VoidCallback _release;

  VoiceSetup _state = VoiceSetup.idle;
  VoiceSetup get state => _state;
  bool get busy => switch (_state) {
    VoiceSetup.downloading || VoiceSetup.checking || VoiceSetup.saving => true,
    _ => false,
  };
  VoiceCheck? _result;
  VoiceCheck? get result => _result;
  bool get enabled => _result == VoiceCheck.enabled;
  bool _installed = false;
  bool get installed => _installed;
  bool _interrupted = false;
  Completer<void>? _checking;
  int? _percent;
  int? get percent => _percent;

  void _show(VoiceSetup state) {
    _state = state;
    notifyListeners();
  }

  Future<VoiceCheck?> _read(SpeechFiles files) async {
    final id = files.enhanced?.installation;
    if (id == null) return null;
    final saved = await _settings.get(enhancedVoiceCheck);
    return saved?.installation == id ? saved?.result : null;
  }

  Future<bool> useEnhanced(SpeechFiles files) async =>
      files.language == 'eng' && await _read(files) == VoiceCheck.enabled;

  Future<void> refresh(SpeechFiles files) async {
    if (busy) return;
    try {
      final result = await _read(files);
      if (busy) return;
      _installed = files.enhanced != null;
      _result = result;
      _show(VoiceSetup.idle);
    } on Object catch (e) {
      debugPrint('speech: reading enhanced voices: $e');
      _show(VoiceSetup.failed);
    }
  }

  /// A trip takes priority. Let a background transfer finish, but never start a
  /// check during navigation. If already synthesizing, stop at the next chunk.
  Future<void> interrupt() async {
    _interrupted = true;
    await _checking?.future;
  }

  Future<void> _save(String installation, VoiceCheck result) async {
    await _settings.set(enhancedVoiceCheck, (
      installation: installation,
      result: result,
    ));
    _result = result;
  }

  /// Disarm an installation that can no longer be opened.
  Future<void> failedToOpen() async {
    await _settings.set(enhancedVoiceCheck, null);
    _result = null;
    _show(VoiceSetup.failed);
  }

  Future<bool> _download(OfflineDownloads downloads) async {
    _percent = null;
    _show(VoiceSetup.downloading);
    final region = await downloads.watchSpeechEnhanced().first;
    final int id;
    if (region == null) {
      final plan = await downloads.planSpeechEnhanced();
      if (plan == null) return false;
      id = await downloads.startSpeechEnhanced(plan);
    } else {
      id = region.id;
      if (region.state == RegionState.failed) await downloads.retry(id);
    }
    await for (final progress in downloads.watchSpeechEnhanced()) {
      if (progress == null ||
          progress.id != id ||
          progress.state == RegionState.failed ||
          progress.state == RegionState.deleting) {
        break;
      }
      if (progress.state == RegionState.ready) return true;
      if (progress.bytesTotal > 0) {
        final percent = progress.bytesDone * 100 ~/ progress.bytesTotal;
        if (percent != _percent) {
          _percent = percent;
          notifyListeners();
        }
      }
    }
    throw StateError('enhanced download did not finish');
  }

  Future<void> change(
    OfflineDownloads downloads,
    bool on, {
    required bool offline,
  }) async {
    if (busy) return;
    _interrupted = false;
    _show(VoiceSetup.saving);
    try {
      var files = await downloads.speechFiles();
      if (files == null || files.language != 'eng') {
        throw StateError('English voices missing');
      }
      if (on && files.enhanced == null) {
        if (offline) throw StateError('offline');
        if (!await _download(downloads)) {
          _show(VoiceSetup.unavailable);
          return;
        }
        files = await downloads.speechFiles();
      }
      final id = files?.enhanced?.installation;
      if (files == null || id == null) {
        throw StateError('enhanced voices missing');
      }
      _installed = true;
      final previous = await _read(files);
      if (_interrupted) {
        _show(VoiceSetup.interrupted);
        return;
      }
      if (!on) {
        if (previous == VoiceCheck.enabled) {
          await _save(id, VoiceCheck.disabled);
        }
        _release();
      } else {
        var passed =
            previous == VoiceCheck.disabled || previous == VoiceCheck.enabled;
        if (!passed) {
          _checking = Completer<void>();
          _show(VoiceSetup.checking);
          passed = await _check(downloads, files, () => _interrupted);
          if ((await downloads.speechFiles())?.enhanced?.installation != id ||
              _interrupted) {
            throw StateError('setup interrupted');
          }
        }
        // No persisted intent before this point, even if the OS killed the app
        // while opening weights, loading the voice or generating either line.
        await _save(id, passed ? VoiceCheck.enabled : VoiceCheck.tooSlow);
        if (!passed) _release();
      }
      _show(VoiceSetup.idle);
    } on Object catch (e) {
      debugPrint('speech: setting up enhanced voices: $e');
      if (_checking != null) _release();
      _show(
        _interrupted
            ? VoiceSetup.interrupted
            : _state == VoiceSetup.downloading
            ? VoiceSetup.downloadFailed
            : VoiceSetup.failed,
      );
    } finally {
      _checking?.complete();
      _checking = null;
    }
  }
}
