import 'dart:async';
import 'dart:typed_data';

import 'package:cardinal/speech/navigation_voice.dart';
import 'package:cardinal/speech/speech_engine.dart';

/// What a `speak` line of [FakeSpeechEngine.log] says after the voice (the text, and the
/// speed and pitch unless they're 1 and 0) as the app's tests compare it: the text alone
/// at the app's default speed and pitch ([defaultVoiceSpeed], [defaultVoicePitch]), and
/// with ` (speed <speed>, pitch <pitch>)` after it at any other, the engine's own 1 and 0
/// included.
String spokenAtAppDefaults(String spoken) {
  const defaults = ' (speed $defaultVoiceSpeed, pitch $defaultVoicePitch)';
  if (spoken.endsWith(defaults)) {
    return spoken.substring(0, spoken.length - defaults.length);
  }
  if (_delivery.hasMatch(spoken)) return spoken;
  return '$spoken (speed 1.0, pitch 0.0)';
}

final _delivery = RegExp(r' \(speed [^,]+, pitch [^)]+\)$');

/// A speech engine that speaks scripted chunks, or stalls for a test to drive it, fails as a
/// test says, and writes down what it's asked. Its utterances take turns as the real
/// engine's do ([UtteranceQueue]).
///
/// Give [open] where an [OpenSpeechEngine] is wanted: it opens this engine.
class FakeSpeechEngine implements SpeechEngine {
  /// What's asked, in order: `open <model> <weights> <tokenizer>`, `loadVoice <path>`,
  /// `speak <voice> <text>` (as its turn comes, and then `(speed <speed>, pitch <pitch>)`
  /// unless at speed 1 and pitch 0), `cancel <text>`, `attachEncoder <path>`,
  /// `cloneVoice <samples> <rate>`, `save <voice> <path>`, `dispose`.
  final log = <String>[];

  /// What each utterance says, unless [stalls]: these chunks, one at a time, then its end,
  /// or [failure]. Three 80 ms frames of silence unless a test says otherwise.
  List<Float32List> chunks = [for (var i = 0; i < 3; i++) Float32List(1920)];

  /// What utterances fail with after their [chunks]; null to end well. A blank text always
  /// fails, with [SpeechErrorKind.emptyText], as the real engine's does.
  SpeechError? failure;

  /// Whether utterances stall: they say nothing and don't end until a test drives them
  /// through [utterances], or they're cancelled.
  bool stalls = false;

  /// What [open], [loadVoice], [attachEncoder] and [cloneVoice] fail with; null to succeed.
  SpeechError? openFailure;
  SpeechError? loadFailure;
  SpeechError? attachFailure;
  SpeechError? cloneFailure;

  /// If set, [cloneVoice] answers once it completes, as a phone takes seconds to clone.
  Future<void>? cloneWaitsFor;

  /// The utterances started, in order.
  final utterances = <FakeUtterance>[];

  bool _canClone = false;
  bool disposed = false;
  final _queue = UtteranceQueue();
  int _cloned = 0;

  /// Opens this engine, as [OpenSpeechEngine] does.
  Future<SpeechEngine> open({
    required String model,
    required String weights,
    required String tokenizer,
  }) async {
    log.add('open $model $weights $tokenizer');
    if (openFailure case final failure?) throw failure;
    return this;
  }

  @override
  int get sampleRate => 24000;

  @override
  Future<SpeechVoice> loadVoice(String path) async {
    log.add('loadVoice $path');
    if (loadFailure case final failure?) throw failure;
    return FakeSpeechVoice(this, path);
  }

  @override
  Stream<Float32List> speak(
    SpeechVoice voice,
    String text, {
    double speed = 1.0,
    double pitch = 0.0,
  }) {
    final speaking = voice as FakeSpeechVoice;
    return _queue.speak(() {
      if (speaking.disposed) throw StateError('the voice was disposed');
      log.add(
        'speak ${speaking.name} $text'
        '${speed == 1 && pitch == 0 ? '' : ' (speed $speed, pitch $pitch)'}',
      );
      final utterance = FakeUtterance._(this, speaking, text, speed, pitch);
      utterances.add(utterance);
      if (text.trim().isEmpty) {
        utterance.fail(
          const SpeechError(
            kind: SpeechErrorKind.emptyText,
            message: 'there is no text to speak',
          ),
        );
      } else if (!stalls) {
        unawaited(utterance._sayAll(chunks, failure));
      }
      return (chunks: utterance._chunks.stream, cancel: utterance._cancel);
    });
  }

  @override
  Future<void> attachEncoder(String path) async {
    log.add('attachEncoder $path');
    if (attachFailure case final failure?) throw failure;
    _canClone = true;
  }

  @override
  bool get canClone => _canClone;

  @override
  Future<SpeechVoice> cloneVoice(Float32List samples, int sampleRate) async {
    log.add('cloneVoice ${samples.length} $sampleRate');
    await cloneWaitsFor;
    if (!_canClone) {
      throw const SpeechError(
        kind: SpeechErrorKind.cloningUnsupported,
        message: 'no speaker encoder is attached, so voices cannot be cloned',
      );
    }
    if (cloneFailure case final failure?) throw failure;
    return FakeSpeechVoice(this, 'cloned ${++_cloned}');
  }

  @override
  void dispose() {
    log.add('dispose');
    disposed = true;
    _queue.close();
  }
}

/// A [FakeSpeechEngine]'s voice, named for the path it was loaded from, or `cloned <n>`.
class FakeSpeechVoice implements SpeechVoice {
  FakeSpeechVoice(this.engine, this.name);

  final FakeSpeechEngine engine;
  final String name;
  bool disposed = false;

  @override
  Future<void> save(String path) async {
    engine.log.add('save $name $path');
  }

  @override
  void dispose() => disposed = true;
}

/// An utterance a [FakeSpeechEngine] started: it says its chunks by itself, or, when the
/// engine [FakeSpeechEngine.stalls], as a test says.
class FakeUtterance {
  FakeUtterance._(this._engine, this.voice, this.text, this.speed, this.pitch);

  final FakeSpeechEngine _engine;
  final FakeSpeechVoice voice;
  final String text;

  /// The speed and pitch it was asked to speak at.
  final double speed;
  final double pitch;
  final _chunks = StreamController<Float32List>();

  /// Whether it was cancelled: its listener left, or the engine was disposed.
  bool cancelled = false;

  /// Whether it has ended: spoken, failed or cancelled.
  bool get ended => _chunks.isClosed;

  /// Says [samples], unless it has ended.
  void say(Float32List samples) {
    if (!ended) _chunks.add(samples);
  }

  /// Ends it, spoken.
  void end() {
    if (!ended) unawaited(_chunks.close());
  }

  /// Ends it with [error].
  void fail(SpeechError error) {
    if (ended) return;
    _chunks.addError(error);
    end();
  }

  Future<void> _sayAll(List<Float32List> chunks, SpeechError? failure) async {
    for (final chunk in chunks) {
      // A turn of the event loop between chunks, as synthesis takes time.
      await Future<void>.value();
      if (ended) return;
      say(chunk);
    }
    await Future<void>.value();
    if (failure != null) {
      fail(failure);
    } else {
      end();
    }
  }

  /// As the real engine, it stops at once.
  void _cancel() {
    if (ended) return;
    cancelled = true;
    _engine.log.add('cancel $text');
    end();
  }
}
