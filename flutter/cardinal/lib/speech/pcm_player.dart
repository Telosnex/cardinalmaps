/// Playing navigation's voice from on-device synthesis: float samples, a few at a time,
/// through the app's native code, as navigation guidance.
library;

import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

/// What plays synthesized speech, one utterance at a time: [start] it, [write] its
/// samples as they're made, then [finish] it, or [stop] it.
///
/// It plays as `flutter_tts`'s voice does towards the rest of the system: as navigation
/// guidance, over a car's speakers and with other audio turned down. It never takes
/// audio focus (or, on iOS, activates the audio session) itself: whoever speaks holds a
/// `SpeechFocus` around a batch of utterances, as `PlatformSpeaker` does, asking before
/// the first [start] and letting go once the last [finish] or [stop] has completed.
abstract interface class PcmPlayer {
  /// Sets the platform up for navigation's voice, before the first utterance and before
  /// focus is first asked for: on iOS, the audio session's category, as
  /// `PlatformSpeaker` has `flutter_tts` set it; nothing elsewhere.
  Future<void> prepare();

  /// Begins an utterance of mono samples at [sampleRate], stopping any still playing;
  /// whether it began. It doesn't while a voice is being recorded (`VoiceRecorder`), or
  /// when the platform can't play.
  Future<bool> start(int sampleRate);

  /// Adds [samples] to the utterance, to be played after those written before. Never
  /// fails: writes with no utterance open, as after [stop], are dropped, so a synthesis
  /// loop a reroute cut off needs no check of its own. Completes once the samples are
  /// with the platform, which keeps all it's given, however far ahead of playback.
  Future<void> write(Float32List samples);

  /// Marks the utterance's end; completes once its last sample has been played, as
  /// true, or as false if it was cut off first, by [stop], a call or a route change.
  Future<bool> finish();

  /// Stops the utterance at once, dropping what's left of it; completes once it's quiet.
  Future<void> stop();
}

/// [PcmPlayer] on the app's native code, on `cardinal/speech/player`: `PcmPlayer.kt`
/// (an `AudioTrack`) on Android, `PcmPlayer.swift` (an `AVAudioEngine`) on iOS.
///
/// Methods, to the platform:
/// - `prepare`: sets the platform up (see [PcmPlayer.prepare]).
/// - `start` `{sampleRate}`: begins an utterance, stopping any still playing; answers
///   once the platform's player is ready, or with error `busy` while a voice is being
///   recorded, or `unavailable` when it can't play.
/// - `write`, the samples as a `Float32List`: adds them to the utterance; answers as
///   soon as they're queued. Dropped without an utterance.
/// - `finish`: answers true once the last sample has been played, or false if the
///   utterance was cut off (stopped, interrupted) or failed.
/// - `stop`: stops the utterance and answers once it's quiet, after answering a waiting
///   `finish` false.
///
/// Synthesis makes samples two or three times faster than they're played, in 80 ms
/// pieces: some 125 for a 10 s announcement. Each is sent as it comes, unless one is
/// still on its way, when what comes meanwhile waits here and goes as one message after
/// it: never more than one write in flight, and pieces waiting here, not messages.
class PlatformPcmPlayer implements PcmPlayer {
  PlatformPcmPlayer({MethodChannel? channel})
    : _channel = channel ?? defaultChannel;

  static const defaultChannel = MethodChannel('cardinal/speech/player');

  final MethodChannel _channel;

  /// The utterance started and not yet finished or stopped.
  _Utterance? _current;

  @override
  Future<void> prepare() async {
    try {
      await _channel.invokeMethod<void>('prepare');
    } on MissingPluginException {
      // A platform without the native player, such as the Linux desktop.
    } on Object catch (e) {
      debugPrint('speech: player: prepare: $e');
    }
  }

  @override
  Future<bool> start(int sampleRate) async {
    // What's still playing is cut off by the platform as this starts; its finish says so.
    _current?.end();
    final utterance = _Utterance();
    _current = utterance;
    try {
      await _channel.invokeMethod<void>('start', {'sampleRate': sampleRate});
    } on Object catch (e) {
      debugPrint('speech: player: start: $e');
      utterance.end();
      if (identical(_current, utterance)) _current = null;
      return false;
    }
    // Unless it was stopped while starting.
    return identical(_current, utterance);
  }

  @override
  Future<void> write(Float32List samples) {
    final utterance = _current;
    if (utterance == null || !utterance.open || samples.isEmpty) {
      return Future.value();
    }
    final batch = utterance.waiting ??= _Batch();
    batch.add(samples);
    if (!utterance.sending) unawaited(_send(utterance));
    return batch.sent.future;
  }

  /// Sends [utterance]'s waiting samples, and what comes while they're on their way,
  /// until none are waiting or it's ended.
  Future<void> _send(_Utterance utterance) async {
    utterance.sending = true;
    while (!utterance.ended) {
      final batch = utterance.waiting;
      if (batch == null) break;
      utterance.waiting = null;
      try {
        await _channel.invokeMethod<void>('write', batch.samples());
      } on Object catch (e) {
        debugPrint('speech: player: write: $e');
      }
      batch.sent.complete();
    }
    utterance.sending = false;
    utterance.drained?.complete();
    utterance.drained = null;
  }

  @override
  Future<bool> finish() async {
    final utterance = _current;
    if (utterance == null || !utterance.open) return false;
    utterance.open = false;
    try {
      // After the last of its samples.
      if (utterance.sending) {
        await (utterance.drained ??= Completer<void>()).future;
      }
      if (utterance.ended) return false;
      return await _channel.invokeMethod<bool>('finish') ?? false;
    } on Object catch (e) {
      debugPrint('speech: player: finish: $e');
      return false;
    } finally {
      if (identical(_current, utterance)) _current = null;
    }
  }

  @override
  Future<void> stop() async {
    _current?.end();
    _current = null;
    try {
      // Even with nothing started here: the platform's player may still be winding
      // down one this has forgotten, as after a hot restart.
      await _channel.invokeMethod<void>('stop');
    } on MissingPluginException {
      // A platform without the native player.
    } on Object catch (e) {
      debugPrint('speech: player: stop: $e');
    }
  }
}

/// An utterance [PlatformPcmPlayer] has started, as its writes go out.
class _Utterance {
  /// Whether it takes writes: until it's finished or ended.
  bool open = true;

  /// Whether it was stopped, or replaced by another: what's waiting is dropped.
  bool ended = false;

  /// Whether a write is on its way to the platform.
  bool sending = false;

  /// Samples written while one was on its way, to go next.
  _Batch? waiting;

  /// Completed as the last write has gone, for [PlatformPcmPlayer.finish] to follow it.
  Completer<void>? drained;

  void end() {
    open = false;
    ended = true;
    // Dropped: their writes complete, as writes after a stop do.
    waiting?.sent.complete();
    waiting = null;
  }
}

/// Writes waiting to go to the platform as one.
class _Batch {
  final _pieces = <Float32List>[];
  int _length = 0;
  final sent = Completer<void>();

  void add(Float32List samples) {
    _pieces.add(samples);
    _length += samples.length;
  }

  Float32List samples() {
    if (_pieces.length == 1) return _pieces.single;
    final all = Float32List(_length);
    var at = 0;
    for (final piece in _pieces) {
      all.setAll(at, piece);
      at += piece.length;
    }
    return all;
  }
}
