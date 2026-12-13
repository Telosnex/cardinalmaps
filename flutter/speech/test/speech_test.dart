// Speaks with the host build of `speech_flutter`.
//
// Build the library first, from `crates/`:
//
//   cargo build --release -p speech_flutter
//
// then run `timeout 45 flutter test --timeout 10s` here (with SPEECH_LIBRARY set to the
// library's path if it was built elsewhere, as with CARGO_TARGET_DIR).
//
// The tests that speak need an English speech release, which isn't in the repository: they
// read its files from the directory CARDINAL_SPEECH_TEST_RELEASE names, a release's `eng/`
// as the phone downloads it (`model.gguf`, `tokenizer.json`, `encoder.gguf` and
// `voices/alba.safetensors`), and are skipped without it.

import 'dart:async';
import 'dart:io';

import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:speech/speech.dart';
import 'package:speech/src/rust/frb_generated.dart';

const model = 'english_18m_2026-10';

/// A short announcement, and three sentences.
const short = 'In two hundred feet, turn left onto Pine Street.';
const long =
    'In two hundred feet, turn left onto Pine Street, then keep right at the fork '
    'toward the ferry terminal. Continue for half a mile past the market and the '
    'library. Your destination is on the left, after the second traffic light, '
    'across from the park.';

final release = Platform.environment['CARDINAL_SPEECH_TEST_RELEASE'];
final needsRelease = release == null
    ? 'set CARDINAL_SPEECH_TEST_RELEASE to an English speech release'
    : false;

Future<Synthesizer> open() => Synthesizer.open(
  model: model,
  weights: '$release/model.gguf',
  tokenizer: '$release/tokenizer.json',
);

/// What an utterance sent: each chunk's length, and when it came.
class Heard {
  final chunks = <(Duration, int)>[];
  final clock = Stopwatch()..start();
  int samples = 0;

  double get seconds => samples / 24000;

  void add(Float32List chunk) {
    chunks.add((clock.elapsed, chunk.length));
    samples += chunk.length;
  }
}

/// Speaks [text] whole, at [speed] and [pitch]: what was heard, and the samples.
Future<(Heard, Float32List)> speak(
  Synthesizer synthesizer,
  SynthesizerVoice voice,
  String text, {
  double speed = 1.0,
  double pitch = 0.0,
}) async {
  final heard = Heard();
  final all = <double>[];
  final utterance = Utterance();
  await for (final chunk in synthesizer.speak(
    voice: voice,
    text: text,
    speed: speed,
    pitch: pitch,
    utterance: utterance,
  )) {
    heard.add(chunk);
    all.addAll(chunk);
  }
  expect(utterance.takeError(), isNull);
  utterance.dispose();
  return (heard, Float32List.fromList(all));
}

TypeMatcher<SpeechError> isSpeechError(SpeechErrorKind kind) =>
    isA<SpeechError>().having((e) => e.kind, 'kind', kind);

void main() {
  setUpAll(() async {
    if (Platform.environment['SPEECH_LIBRARY'] case final path?) {
      await RustLib.init(externalLibrary: ExternalLibrary.open(path));
    }
    await initSpeech();
  });

  test(
    'Skip plays without a model and matches the two preview knocks',
    () async {
      final (rate, pcm) = await reroutingEarcon();
      expect(rate, 24000);
      expect(pcm, hasLength(8808));
      expect(pcm.first, 0);
      expect(pcm.last, 0);
      expect(pcm.every((value) => value.abs() < 1), isTrue);
      // Samples from the Python preview, including the overlap at 157.5 ms.
      expect(pcm[100], closeTo(0.15567316, 1e-6));
      expect(pcm[3780], closeTo(0.19814610, 1e-6));
      expect(pcm[6300], closeTo(0.07323396, 1e-6));
    },
  );

  test('a model that is not there says which file', () async {
    final dir = await Directory.systemTemp.createTemp('speech_test');
    addTearDown(() => dir.delete(recursive: true));
    await expectLater(
      Synthesizer.open(
        model: model,
        weights: '${dir.path}/model.gguf',
        tokenizer: '${dir.path}/tokenizer.json',
      ),
      throwsA(
        isSpeechError(SpeechErrorKind.io)
            .having((e) => e.message, 'message', contains(dir.path)),
      ),
    );
    await expectLater(
      Synthesizer.open(model: 'klingon_1m', weights: '', tokenizer: ''),
      throwsA(isSpeechError(SpeechErrorKind.invalidModel)),
    );
  });

  test('an utterance is cancelled, and has no error until it fails', () {
    final utterance = Utterance();
    expect(utterance.isCancelled(), isFalse);
    utterance.cancel();
    expect(utterance.isCancelled(), isTrue);
    expect(utterance.takeError(), isNull);
    utterance.dispose();
  });

  test('the speeds and pitches are the native library\'s, as written', () {
    expect([minSpeed(), defaultSpeed(), maxSpeed()], [0.8, 1.1, 1.6]);
    expect([minPitch(), defaultPitch(), maxPitch()], [-6.0, 0.0, 6.0]);
  });

  test('speaks a text in chunks, as they are made', () async {
    final synthesizer = await open();
    expect(synthesizer.sampleRate(), 24000);
    final voice = await synthesizer.loadVoice(
      path: '$release/voices/alba.safetensors',
    );
    for (final text in [short, long]) {
      final (heard, _) = await speak(synthesizer, voice, text);
      final first = heard.chunks.first.$1;
      final elapsed = heard.clock.elapsed;
      // ignore: avoid_print
      print(
        'spoke ${heard.seconds.toStringAsFixed(2)} s of audio in '
        '${elapsed.inMilliseconds} ms, first chunk after '
        '${first.inMilliseconds} ms, in ${heard.chunks.length} chunks',
      );
      expect(heard.seconds, greaterThan(1.5));
      expect(heard.chunks.length, greaterThan(3));
    }
    voice.dispose();
    synthesizer.dispose();
  }, skip: needsRelease);

  test('speaks faster and lower, as it is made', () async {
    final synthesizer = await open();
    final voice = await synthesizer.loadVoice(
      path: '$release/voices/alba.safetensors',
    );
    final (whole, _) = await speak(synthesizer, voice, long);
    final (heard, samples) = await speak(
      synthesizer,
      voice,
      long,
      speed: maxSpeed(),
      pitch: minPitch(),
    );
    // ignore: avoid_print
    print(
      'spoke ${heard.seconds.toStringAsFixed(2)} s of audio at '
      '${maxSpeed()}x and ${minPitch()} semitones, of '
      '${whole.seconds.toStringAsFixed(2)} s, first chunk after '
      '${heard.chunks.first.$1.inMilliseconds} ms of '
      '${heard.clock.elapsed.inMilliseconds} ms',
    );
    // As long over the speed, within the stretcher's frames at each end.
    expect(heard.seconds, closeTo(whole.seconds / maxSpeed(), 0.06));
    expect(heard.chunks.length, greaterThan(3));
    expect(heard.chunks.first.$1 * 2, lessThan(heard.clock.elapsed));
    expect(samples.every((s) => s.isFinite), isTrue);
    voice.dispose();
    synthesizer.dispose();
  }, skip: needsRelease);

  test('cancelling an utterance stops synthesis at its next frame', () async {
    final synthesizer = await open();
    final voice = await synthesizer.loadVoice(
      path: '$release/voices/alba.safetensors',
    );
    final (whole, _) = await speak(synthesizer, voice, long);

    final heard = Heard();
    final utterance = Utterance();
    Duration? cancelled;
    var late = 0;
    await for (final chunk in synthesizer.speak(
      voice: voice,
      text: long,
      speed: 1.0,
      pitch: 0.0,
      utterance: utterance,
    )) {
      heard.add(chunk);
      if (cancelled != null) {
        late++;
      } else if (heard.seconds >= 1) {
        utterance.cancel();
        cancelled = heard.clock.elapsed;
      }
    }
    // The stream ends once synthesis has stopped.
    final stopped = heard.clock.elapsed - cancelled!;
    // ignore: avoid_print
    print(
      'cancelled after ${heard.seconds.toStringAsFixed(2)} s of '
      '${whole.seconds.toStringAsFixed(2)} s of audio: the stream ended '
      '${stopped.inMilliseconds} ms after cancelling, $late chunks after',
    );
    expect(utterance.takeError(), isNull);
    expect(stopped, lessThan(const Duration(milliseconds: 500)));
    expect(late, lessThanOrEqualTo(1));
    expect(heard.seconds, lessThan(whole.seconds / 2));
    utterance.dispose();
    voice.dispose();
    synthesizer.dispose();
  }, skip: needsRelease);

  test('a listener leaving stops synthesis too, and the next utterance '
      'starts', () async {
    final synthesizer = await open();
    final voice = await synthesizer.loadVoice(
      path: '$release/voices/alba.safetensors',
    );
    // Long enough to take seconds on a desktop.
    final longer = List.filled(4, long).join(' ');
    final first = Utterance();
    final clock = Stopwatch()..start();
    final left = Completer<Duration>();
    late final StreamSubscription<Float32List> subscription;
    subscription = synthesizer
        .speak(
          voice: voice,
          text: longer,
          speed: 1.0,
          pitch: 0.0,
          utterance: first,
        )
        .listen((_) {
          if (!left.isCompleted) {
            unawaited(subscription.cancel());
            left.complete(clock.elapsed);
          }
        });
    final leftAt = await left.future;
    // The second waits for the engine, which the first has until it notices.
    final second = Utterance();
    final next = await synthesizer
        .speak(
          voice: voice,
          text: short,
          speed: 1.0,
          pitch: 0.0,
          utterance: second,
        )
        .first;
    final waited = clock.elapsed - leftAt;
    // ignore: avoid_print
    print(
      'the next utterance began ${waited.inMilliseconds} ms after the '
      "first's listener left",
    );
    expect(next, isNotEmpty);
    expect(first.isCancelled(), isFalse);
    expect(waited, lessThan(const Duration(seconds: 1)));
    second.cancel();
    voice.dispose();
    synthesizer.dispose();
  }, skip: needsRelease);

  test('failures are SpeechErrors of their kind', () async {
    final synthesizer = await open();
    final voice = await synthesizer.loadVoice(
      path: '$release/voices/alba.safetensors',
    );
    final utterance = Utterance();
    expect(
      await synthesizer
          .speak(
            voice: voice,
            text: ' \n ',
            speed: 1.0,
            pitch: 0.0,
            utterance: utterance,
          )
          .toList(),
      isEmpty,
    );
    expect(utterance.takeError(), isSpeechError(SpeechErrorKind.emptyText));
    await expectLater(
      synthesizer.loadVoice(path: '$release/voices/nobody.safetensors'),
      throwsA(isSpeechError(SpeechErrorKind.io)),
    );
    await expectLater(
      synthesizer.loadVoice(path: '$release/tokenizer.json'),
      throwsA(isSpeechError(SpeechErrorKind.invalidVoice)),
    );
    await expectLater(
      synthesizer.cloneVoice(samples: Float32List(24000), sampleRate: 24000),
      throwsA(isSpeechError(SpeechErrorKind.cloningUnsupported)),
    );
    utterance.dispose();
    voice.dispose();
    synthesizer.dispose();
  }, skip: needsRelease);

  test('clones a voice from a recording, which saves and speaks', () async {
    final synthesizer = await open();
    final alba = await synthesizer.loadVoice(
      path: '$release/voices/alba.safetensors',
    );
    expect(synthesizer.supportsCloning(), isFalse);
    await synthesizer.attachEncoder(path: '$release/encoder.gguf');
    expect(synthesizer.supportsCloning(), isTrue);

    // A recording: alba speaking, as if into the microphone.
    final (_, recording) = await speak(synthesizer, alba, long);
    for (final rate in [7999, 192001, 24000 + (1 << 32), 24000 - (1 << 32)]) {
      await expectLater(
        synthesizer.cloneVoice(samples: recording, sampleRate: rate),
        throwsA(isSpeechError(SpeechErrorKind.invalidAudio)),
      );
    }
    final clock = Stopwatch()..start();
    final cloned = await synthesizer.cloneVoice(
      samples: recording,
      sampleRate: 24000,
    );
    // ignore: avoid_print
    print(
      'cloned ${(recording.length / 24000).toStringAsFixed(1)} s of '
      'recording (8 s used) in ${clock.elapsedMilliseconds} ms',
    );
    final dir = await Directory.systemTemp.createTemp('speech_test');
    addTearDown(() => dir.delete(recursive: true));
    await Future.wait([
      for (var i = 0; i < 8; i++)
        cloned.save(path: '${dir.path}/mine.safetensors'),
    ]);
    expect(dir.listSync(), hasLength(1));
    expect(File('${dir.path}/mine.safetensors').lengthSync(), lessThan(1e5));
    final loaded = await synthesizer.loadVoice(
      path: '${dir.path}/mine.safetensors',
    );
    final (heard, _) = await speak(synthesizer, loaded, short);
    expect(heard.seconds, greaterThan(1.5));
    for (final voice in [alba, cloned, loaded]) {
      voice.dispose();
    }
    synthesizer.dispose();
  }, skip: needsRelease);
}
