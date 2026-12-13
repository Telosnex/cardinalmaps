/// Speech synthesis on the device: the model, loaded from the downloaded files
/// (`OfflineDownloads.speechFiles`), speaking texts in voices as samples for `PcmPlayer`,
/// and making voices from recordings (`VoiceRecorder`).
library;

import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:speech/speech.dart' as native;

export 'package:speech/speech.dart' show SpeechError, SpeechErrorKind;

/// Kyutai's name for the English model, the only one speech releases have so far. Another
/// language's model will come with its name.
const englishSpeechModel = 'english_18m_2026-10';

/// The rerouting sound needs only the native library, even with the system voice.
Future<(int, Float32List)> loadReroutingEarcon() async {
  await native.initSpeech();
  return native.reroutingEarcon();
}

/// What opens a [SpeechEngine] on the model Kyutai calls `model` (such as
/// [englishSpeechModel]), from `weights` (a speech release's model file) and `tokenizer`:
/// [RustSpeechEngine.open] on the device, a fake's in tests. Fails with a [SpeechError].
typedef OpenSpeechEngine = Future<SpeechEngine> Function({
  required String model,
  required String weights,
  required String tokenizer,
});

/// A voice of a [SpeechEngine]'s model, loaded or cloned by it. It holds a few megabytes:
/// [dispose] of it once it's no longer spoken in.
abstract interface class SpeechVoice {
  /// Writes it to [path], for [SpeechEngine.loadVoice]: a cloned voice is a few kilobytes.
  Future<void> save(String path);

  void dispose();
}

/// Speech synthesis's model, loaded: it speaks texts in voices, and once its encoder is
/// attached it clones voices from recordings. Open one and keep it: opening takes a fraction
/// of a second, and the model stays in memory.
///
/// It does one thing at a time. Utterances are spoken one after another, in the order
/// they're listened to ([speak]); loading or cloning a voice, or attaching the encoder,
/// waits for the utterance under way, and an utterance for them (cloning takes some 5 s on
/// a phone). Each fails with a [SpeechError].
abstract interface class SpeechEngine {
  /// The samples per second of what [speak] makes: 24000.
  int get sampleRate;

  /// Reads a voice file: one of the release's, or one [SpeechVoice.save] wrote. Takes up to
  /// half a second on a phone.
  Future<SpeechVoice> loadVoice(String path);

  /// Speaks [text] in [voice], one of this engine's: mono samples at [sampleRate], in chunks
  /// of one or a few 80 ms frames, made two or three times faster than they play on a phone
  /// at speed 1 (at speed 1.6, the fastest, only 1.25 to 1.9 times: each frame plays for
  /// 1/1.6 as long).
  ///
  /// [speed] is how many times faster than the model to speak, and [pitch] how many
  /// semitones higher (lower if negative): the native library's `minSpeed` to `maxSpeed`
  /// (0.8 to 1.6) and `minPitch` to `maxPitch` (-6 to 6), to which others are clamped. At
  /// speed 1 and pitch 0 the chunks are the model's frames as decoded; otherwise they're
  /// stretched and resampled as they come, with the last of the audio in one more chunk at
  /// the end.
  ///
  /// Listen once. Synthesis starts when the stream is listened to, once the utterances
  /// listened to before it have ended, and the stream is done when the text has been
  /// spoken; it fails with a [SpeechError] if it can't be (such as
  /// [SpeechErrorKind.emptyText]). Cancelling the subscription stops synthesis at its next
  /// frame, or keeps it from starting; the next utterance starts once it has stopped.
  /// Pausing the subscription doesn't pause synthesis: the chunks wait.
  Stream<Float32List> speak(
    SpeechVoice voice,
    String text, {
    double speed = 1.0,
    double pitch = 0.0,
  });

  /// Lets voices be cloned with the encoder at [path], a speech release's encoder file,
  /// which must stay there. Checks the file, which takes a moment.
  Future<void> attachEncoder(String path);

  /// Whether [cloneVoice] can clone: once the encoder is attached.
  bool get canClone;

  /// A voice cloned from a recording: mono [samples] at [sampleRate] Hz, of which the first
  /// 8 s are used; about 6 s of clear speech is enough. Takes some 5 s and 250 MB on a
  /// phone. Fails with [SpeechErrorKind.cloningUnsupported] until the encoder is attached.
  Future<SpeechVoice> cloneVoice(Float32List samples, int sampleRate);

  /// Stops the utterance under way, if any, and lets the model go once it has stopped.
  /// Utterances listened to and not yet started fail with a [StateError] when their turn
  /// comes, as do new ones; nothing else may be asked of it.
  void dispose();
}

/// An utterance started in native code ([UtteranceQueue]): its [chunks], which end once
/// synthesis has stopped (with an error if it failed), and what [cancel]s it.
typedef StartedUtterance = ({
  Stream<Float32List> chunks,
  void Function() cancel,
});

/// Utterances one at a time, in the order they're listened to: [RustSpeechEngine]'s, and a
/// fake engine's, so that it behaves the same.
///
/// Each starts once the one before has ended, which for one that was cancelled is once its
/// native synthesis has stopped, not when its listener left: so one native utterance runs
/// at a time, and none waits for another on a native thread. One cancelled before its turn
/// never starts.
class UtteranceQueue {
  /// When the last utterance listened to will have ended.
  Future<void> _last = Future.value();

  /// The utterance started and not yet ended.
  StartedUtterance? _current;

  bool _closed = false;

  /// The stream [SpeechEngine.speak] gives, running [start] at its turn.
  Stream<Float32List> speak(StartedUtterance Function() start) {
    late final StreamController<Float32List> out;
    var cancelled = false;
    StartedUtterance? started;
    out = StreamController<Float32List>(
      onListen: () {
        final previous = _last;
        final ended = Completer<void>();
        _last = ended.future;
        unawaited(() async {
          try {
            await previous;
            if (cancelled) return;
            if (_closed) throw StateError('the speech engine was disposed');
            final utterance = started = _current = start();
            try {
              final done = Completer<void>();
              utterance.chunks.listen(
                (chunk) {
                  if (!cancelled) out.add(chunk);
                },
                onError: (Object e, StackTrace s) {
                  if (!cancelled) out.addError(e, s);
                },
                onDone: done.complete,
              );
              await done.future;
            } finally {
              started = _current = null;
            }
          } on Object catch (e, s) {
            if (!cancelled) out.addError(e, s);
          } finally {
            ended.complete();
            unawaited(out.close());
          }
        }());
      },
      // Also called once the stream is done, when there's nothing left to cancel.
      onCancel: () {
        cancelled = true;
        started?.cancel();
      },
    );
    return out.stream;
  }

  /// Cancels the utterance under way; those whose turn comes after fail with a
  /// [StateError].
  void close() {
    _closed = true;
    _current?.cancel();
  }
}

/// [SpeechEngine] on the device, through `speech_flutter`.
class RustSpeechEngine implements SpeechEngine {
  RustSpeechEngine._(this._synthesizer)
    : sampleRate = _synthesizer.sampleRate();

  /// Opens the engine, as [OpenSpeechEngine] says.
  static Future<SpeechEngine> open({
    required String model,
    required String weights,
    required String tokenizer,
  }) async {
    await native.initSpeech();
    return RustSpeechEngine._(
      await native.Synthesizer.open(
        model: model,
        weights: weights,
        tokenizer: tokenizer,
      ),
    );
  }

  final native.Synthesizer _synthesizer;
  final _utterances = UtteranceQueue();

  @override
  final int sampleRate;

  @override
  Future<SpeechVoice> loadVoice(String path) async =>
      _RustVoice(await _synthesizer.loadVoice(path: path));

  @override
  Stream<Float32List> speak(
    SpeechVoice voice,
    String text, {
    double speed = 1.0,
    double pitch = 0.0,
  }) {
    final speaking = (voice as _RustVoice).voice;
    return _utterances.speak(() {
      // Checked here: a disposed handle given to the bridge fails apart from the stream.
      if (speaking.isDisposed) throw StateError('the voice was disposed');
      final utterance = native.Utterance();
      return (
        chunks: _spoken(
          _synthesizer.speak(
            voice: speaking,
            text: text,
            speed: speed,
            pitch: pitch,
            utterance: utterance,
          ),
          utterance,
        ),
        cancel: () {
          if (!utterance.isDisposed) utterance.cancel();
        },
      );
    });
  }

  /// [chunks], and then the error [utterance] failed with, if it did.
  static Stream<Float32List> _spoken(
    Stream<Float32List> chunks,
    native.Utterance utterance,
  ) async* {
    try {
      yield* chunks;
      if (utterance.takeError() case final error?) throw error;
    } finally {
      utterance.dispose();
    }
  }

  @override
  Future<void> attachEncoder(String path) =>
      _synthesizer.attachEncoder(path: path);

  @override
  bool get canClone => _synthesizer.supportsCloning();

  @override
  Future<SpeechVoice> cloneVoice(Float32List samples, int sampleRate) async {
    if (sampleRate < 8000 || sampleRate > 192000) {
      throw native.SpeechError(
        kind: native.SpeechErrorKind.invalidAudio,
        message: 'Unsupported sample rate: $sampleRate Hz',
      );
    }
    return _RustVoice(
      await _synthesizer.cloneVoice(samples: samples, sampleRate: sampleRate),
    );
  }

  @override
  void dispose() {
    _utterances.close();
    // An utterance under way keeps the model until it has stopped.
    _synthesizer.dispose();
  }
}

class _RustVoice implements SpeechVoice {
  _RustVoice(this.voice);

  final native.SynthesizerVoice voice;

  @override
  Future<void> save(String path) => voice.save(path: path);

  @override
  void dispose() => voice.dispose();
}
