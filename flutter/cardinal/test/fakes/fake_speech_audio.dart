import 'dart:async';
import 'dart:typed_data';

import 'package:cardinal/navigation/speech.dart';
import 'package:cardinal/speech/pcm_player.dart';
import 'package:cardinal/speech/voice_recorder.dart';

/// The device's focus, faked: what's asked of it.
class FakeFocus implements SpeechFocus {
  final log = <String>[];

  @override
  Future<void> request() async => log.add('request');

  @override
  Future<void> abandon() async => log.add('abandon');
}

/// The platform's voice, faked: writes `platform: <text>` into [log] as it's told to
/// speak, and holds its share of focus while it has anything to say, as
/// [PlatformSpeaker] does. Says each announcement at once, unless it isn't [instant]:
/// then each is said when a test calls [finish].
class FakePlatformSpeaker implements FallbackSpeaker {
  FakePlatformSpeaker(this.log, SpeechFocus focus)
    : _batch = SpeechFocusBatch(focus, timeout: speechFocusTimeout);

  final List<String> log;
  final SpeechFocusBatch _batch;
  final languages = <String>[];
  bool instant = true;
  Future<void>? speakReply;
  int stops = 0;

  /// Announcements it's been given and not yet said.
  int get saying => _batch.queued;

  @override
  Future<void> prepare(String language) async => languages.add(language);

  @override
  Future<void> speak(String text) async {
    log.add('platform: $text');
    _batch.add();
    if (speakReply case final reply?) await reply;
    if (instant) _batch.done();
  }

  @override
  void playRerouting() => throw StateError('unexpected platform earcon');

  /// The announcement being said has been said.
  void finish() => _batch.done();

  @override
  Future<void> stop() async {
    stops++;
    _batch.clear();
    _batch.letGo();
  }

  @override
  Future<void> get idle => _batch.idle;
}

/// A player that writes down what it's told, and plays each utterance instantly or when
/// a test says ([played]).
class FakePcmPlayer implements PcmPlayer {
  /// What's asked, in order: `prepare`, `start <rate>`, `write <samples>`, `finish`,
  /// `stop`. Writes dropped (with no utterance open) aren't written down.
  final log = <String>[];

  /// The samples of each utterance started, as written.
  final utterances = <List<double>>[];

  /// What [start] answers: false as while a voice is being recorded.
  bool starts = true;

  /// Whether [finish] completes at once, as if played instantly; otherwise it waits for
  /// [played] (or [stop]).
  bool playsInstantly = true;

  bool _open = false;
  Completer<bool>? _finishing;

  /// Whether an utterance is under way: started, and not yet played or stopped.
  bool get active => _open || _finishing != null;

  @override
  Future<void> prepare() async => log.add('prepare');

  @override
  Future<bool> start(int sampleRate) async {
    log.add('start $sampleRate');
    _cutOff();
    if (!starts) return false;
    _open = true;
    utterances.add([]);
    return true;
  }

  @override
  Future<void> write(Float32List samples) async {
    if (!_open) return;
    log.add('write ${samples.length}');
    utterances.last.addAll(samples);
  }

  @override
  Future<bool> finish() {
    if (!_open) return Future.value(false);
    _open = false;
    log.add('finish');
    if (playsInstantly) return Future.value(true);
    return (_finishing = Completer<bool>()).future;
  }

  /// The last sample of the utterance finishing has been played.
  void played() {
    _finishing!.complete(true);
    _finishing = null;
  }

  @override
  Future<void> stop() async {
    log.add('stop');
    _cutOff();
  }

  void _cutOff() {
    _open = false;
    _finishing?.complete(false);
    _finishing = null;
  }
}

/// A recorder that answers [start] as [answer] says, sends the levels a test gives it
/// ([level]), and stops with [recording].
class FakeVoiceRecorder implements VoiceRecorder {
  /// What [start] answers.
  RecordStart answer = RecordStart.started;

  /// What [stop] gives, once something was recorded.
  VoiceRecording recording = VoiceRecording(
    samples: Float32List(24000),
    sampleRate: 24000,
  );

  /// What's asked, in order: `start <max ms>`, `stop`, `cancel`.
  final log = <String>[];

  StreamController<double>? _levels;
  bool _recorded = false;

  /// Whether it's recording: started, and not yet stopped, cancelled or [ended].
  bool get isRecording => _levels != null;

  @override
  Future<RecordStart> start({
    Duration maxDuration = defaultMaxRecording,
  }) async {
    log.add('start ${maxDuration.inMilliseconds}');
    _close();
    _recorded = false;
    if (answer != RecordStart.started) return answer;
    _levels = StreamController<double>.broadcast();
    _recorded = true;
    return answer;
  }

  @override
  Stream<double> get levels => _levels?.stream ?? const Stream.empty();

  /// Sends [value] as the microphone's level.
  void level(double value) => _levels?.add(value);

  /// The recording stops by itself, as at its longest or cut off by a call; [stop] still
  /// gives [recording].
  void ended() => _close();

  @override
  Future<VoiceRecording?> stop() async {
    log.add('stop');
    _close();
    final recorded = _recorded;
    _recorded = false;
    return recorded ? recording : null;
  }

  @override
  Future<void> cancel() async {
    log.add('cancel');
    _close();
    _recorded = false;
  }

  void _close() {
    unawaited(_levels?.close());
    _levels = null;
  }
}
