/// Recording a voice for navigation's spoken directions to speak in: a short clip from
/// the microphone or a file, kept in memory, through the app's native code.
library;

import 'dart:async';
import 'dart:math' as math;

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

/// How [VoiceRecorder.start] went.
enum RecordStart {
  /// Recording.
  started,

  /// The person said no to the microphone, and the system will ask them again next time
  /// (Android, after a first refusal).
  denied,

  /// The app may not use the microphone, and the system won't ask again: only its
  /// settings can allow it. On Android, after "Don't ask again" or a second refusal; on
  /// iOS, after any refusal, as iOS asks only once.
  permanentlyDenied,

  /// Navigation's voice is speaking (`PcmPlayer` has an utterance under way).
  busy,

  /// The microphone couldn't be opened: none, or another app or a call has it.
  unavailable,
}

/// A recording from [VoiceRecorder.stop] or [pickVoiceFile].
class VoiceRecording {
  const VoiceRecording({
    required this.samples,
    required this.sampleRate,
    this.interrupted = false,
  });

  /// Mono samples, from -1 to 1.
  final Float32List samples;

  /// The file's decoded rate or the microphone's recording rate in Hz.
  final int sampleRate;

  /// Whether it was cut short, by a call or another app taking the microphone: the
  /// samples are those from before.
  final bool interrupted;

  Duration get duration =>
      Duration(microseconds: samples.length * 1000000 ~/ sampleRate);
}

/// How long a recording runs at most, unless [VoiceRecorder.start] says otherwise.
///
/// A voice is cloned from about 6 s of speech, and the cloning step's memory grows with
/// the square of the recording's length, so the Rust side takes at most 8 s too: more
/// would only be cut off there.
const defaultMaxRecording = Duration(seconds: 8);

/// Opens the system picker. Only the decoded mono clip crosses into Dart.
/// A cancelled picker returns null. Unreadable files throw.
Future<VoiceRecording?> pickVoiceFile() async {
  const channel = MethodChannel('cardinal/speech/audio_file');
  final clip = await channel.invokeMapMethod<String, Object?>('pick');
  if (clip == null) return null;
  final rate = clip['sampleRate'] as int;
  final samples = clip['samples'] as Float32List;
  if (rate <= 0) throw const FormatException('Invalid sample rate');
  final end = math.min(samples.length, rate * defaultMaxRecording.inSeconds);
  return VoiceRecording(
    samples: Float32List.sublistView(samples, 0, end),
    sampleRate: rate,
  );
}

/// What records a voice: [start] it, show its [levels], then [stop] it for the samples,
/// or [cancel] it. One recording at a time; nothing is written to disk.
abstract interface class VoiceRecorder {
  /// Asks for the microphone, if the app hasn't it yet, then starts recording, for at
  /// most [maxDuration]. Starting again while recording cancels the recording first.
  /// Fails as [RecordStart.busy] while navigation's voice speaks.
  Future<RecordStart> start({Duration maxDuration = defaultMaxRecording});

  /// How loud the microphone is while recording, from 0 (quiet: -60 dB or less) to 1
  /// (full scale), about ten to twenty times a second. Listen once [start] says
  /// [RecordStart.started]. Done as the recording ends: by [stop] or [cancel], at
  /// `maxDuration`, or cut short ([VoiceRecording.interrupted]), when [stop] still
  /// gives what was recorded.
  Stream<double> get levels;

  /// Stops recording; the recording, or null if none was started.
  Future<VoiceRecording?> stop();

  /// Stops recording, and drops what was recorded.
  Future<void> cancel();
}

/// [VoiceRecorder] on the app's native code: `VoiceRecorder.kt` (an `AudioRecord`) on
/// Android, `VoiceRecorder.swift` (an `AVAudioEngine`) on iOS.
///
/// Methods, on `cardinal/speech/recorder`:
/// - `start` `{id, maxMillis}`: asks for the microphone if need be, then records;
///   answers `started`, `denied`, `permanentlyDenied`, `busy` or `unavailable`
///   ([RecordStart]). Always answered, as later starts wait for it: on Android, where
///   the system's answer is lost if the activity that asked is destroyed with the
///   question up, it's answered then, as the permission stands (recording if it's
///   allowed and an activity is left; `unavailable` if none is; `denied` if it isn't).
/// - `stop`: answers `{samples, sampleRate, interrupted}` (a `Float32List`, an int and a
///   bool), or null with nothing recorded.
/// - `cancel`: stops, and drops the samples.
///
/// Events, on `cardinal/speech/recorder/levels`, while listened to: the RMS of each
/// stretch recorded, from 0 to 1; and `{id, end}`, `end` being `limit` or
/// `interrupted`, when recording [id] stops by itself.
class PlatformVoiceRecorder implements VoiceRecorder {
  PlatformVoiceRecorder({MethodChannel? channel, EventChannel? levelChannel})
    : _channel = channel ?? defaultChannel,
      _levelChannel = levelChannel ?? defaultLevelChannel;

  static const defaultChannel = MethodChannel('cardinal/speech/recorder');
  static const defaultLevelChannel = EventChannel(
    'cardinal/speech/recorder/levels',
  );

  final MethodChannel _channel;
  final EventChannel _levelChannel;

  /// Numbers recordings, so the end of one that's gone isn't taken for the end of the
  /// next.
  int _ids = 0;

  /// The recording started (or starting) and not yet stopped or cancelled.
  int? _recording;

  /// The levels of [_recording], closed as it ends.
  StreamController<double>? _levels;
  StreamSubscription<Object?>? _events;

  /// A [start] in progress, including cancellation of the previous recording. A stop or
  /// cancel meanwhile is then followed by a cancel of what it started, before anything
  /// else is started.
  Future<void>? _starting;

  @override
  Stream<double> get levels => _levels?.stream ?? const Stream.empty();

  @override
  Future<RecordStart> start({
    Duration maxDuration = defaultMaxRecording,
  }) async {
    while (_starting != null) {
      await _starting;
    }
    final starting = Completer<void>();
    _starting = starting.future;
    try {
      if (_recording != null) await cancel();
      final id = ++_ids;
      _recording = id;
      _levels = StreamController<double>.broadcast();
      _events = _levelChannel.receiveBroadcastStream().listen(
        (event) => _heard(id, event),
        onError: (Object e) => debugPrint('speech: recorder: levels: $e'),
      );
      final outcome = await _start(id, maxDuration);
      if (_recording != id) {
        // Stopped or cancelled while asking: what it started goes too. The answer is
        // still how asking went.
        if (outcome == RecordStart.started) await _cancelNative();
      } else if (outcome != RecordStart.started) {
        _end(id);
      }
      return outcome;
    } finally {
      _starting = null;
      starting.complete();
    }
  }

  Future<RecordStart> _start(int id, Duration maxDuration) async {
    try {
      final answer = await _channel.invokeMethod<String>('start', {
        'id': id,
        'maxMillis': maxDuration.inMilliseconds,
      });
      return RecordStart.values.firstWhere(
        (o) => o.name == answer,
        orElse: () => RecordStart.unavailable,
      );
    } on Object catch (e) {
      debugPrint('speech: recorder: start: $e');
      return RecordStart.unavailable;
    }
  }

  void _heard(int id, Object? event) {
    if (_recording != id) return;
    switch (event) {
      case num rms:
        _levels?.add(levelOf(rms.toDouble()));
      case {'id': final int of, 'end': final String end} when of == id:
        debugPrint('speech: recorder: stopped by itself: $end');
        // Still there for [stop] to take; just no more levels.
        unawaited(_events?.cancel());
        _events = null;
        unawaited(_levels?.close());
    }
  }

  @override
  Future<VoiceRecording?> stop() async {
    final id = _recording;
    if (id == null) return null;
    Map<Object?, Object?>? answer;
    try {
      answer = await _channel.invokeMapMethod<Object?, Object?>('stop');
    } on Object catch (e) {
      debugPrint('speech: recorder: stop: $e');
    } finally {
      _end(id);
    }
    final samples = answer?['samples'];
    final rate = answer?['sampleRate'];
    if (samples is! Float32List || rate is! int || rate <= 0) return null;
    return VoiceRecording(
      samples: samples,
      sampleRate: rate,
      interrupted: answer?['interrupted'] == true,
    );
  }

  @override
  Future<void> cancel() async {
    final id = _recording;
    if (id == null) return;
    _end(id);
    await _cancelNative();
  }

  Future<void> _cancelNative() async {
    try {
      await _channel.invokeMethod<void>('cancel');
    } on Object catch (e) {
      debugPrint('speech: recorder: cancel: $e');
    }
  }

  /// Done with recording [id]: its levels end.
  void _end(int id) {
    if (_recording != id) return;
    _recording = null;
    unawaited(_events?.cancel());
    _events = null;
    unawaited(_levels?.close());
    _levels = null;
  }

  /// [rms], from 0 to 1, as [VoiceRecorder.levels] gives it: on a scale of decibels from
  /// -60 to 0, as meters show sound.
  @visibleForTesting
  static double levelOf(double rms) {
    if (rms <= 0) return 0;
    final db = 20 * math.log(rms) / math.ln10;
    return ((db + 60) / 60).clamp(0.0, 1.0);
  }
}
