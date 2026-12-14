// The app's speech engine on the real synthesizer: the host build of `speech_flutter`. Build
// it first, from `crates/`:
//
//   cargo build --release -p speech_flutter
//
// then, from `flutter/cardinal`:
//
//   timeout 45 flutter test --timeout 10s test_rust/speech_engine_test.dart
//
// The tests that speak need an English speech release, which isn't in the repository: they
// read its files from the directory CARDINAL_SPEECH_TEST_RELEASE names, a release's `eng/`
// as the phone downloads it (`model.gguf`, `tokenizer.json`, `encoder.gguf` and
// `voices/alba.safetensors`), and are skipped without it.
import 'dart:async';
import 'dart:io';
import 'dart:typed_data';

import 'package:cardinal/speech/enhanced_voices.dart';
import 'package:cardinal/speech/navigation_voice.dart';
import 'package:cardinal/speech/speech_engine.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:speech/speech.dart' as native;

final release = Platform.environment['CARDINAL_SPEECH_TEST_RELEASE'];
final needsRelease = release == null
    ? 'set CARDINAL_SPEECH_TEST_RELEASE to an English speech release'
    : false;

const short = 'In two hundred feet, turn left onto Pine Street.';
const long =
    'In two hundred feet, turn left onto Pine Street, then keep right at the fork '
    'toward the ferry terminal. Continue for half a mile past the market and the '
    'library. Your destination is on the left, after the second traffic light, '
    'across from the park.';

Future<SpeechEngine> open() => RustSpeechEngine.open(
  model: englishSpeechModel,
  weights: '$release/model.gguf',
  tokenizer: '$release/tokenizer.json',
);

/// Every sample of [chunks].
Future<Float32List> collect(Stream<Float32List> chunks) async {
  final all = <double>[];
  await for (final chunk in chunks) {
    all.addAll(chunk);
  }
  return Float32List.fromList(all);
}

void main() {
  setUpAll(native.initSpeech);

  test("the speed and pitch settings' ranges and defaults are the native "
      "library's", () {
    expect(
      [minVoiceSpeed, defaultVoiceSpeed, maxVoiceSpeed],
      [native.minSpeed(), native.defaultSpeed(), native.maxSpeed()],
    );
    expect(
      [minVoicePitch, defaultVoicePitch, maxVoicePitch],
      [native.minPitch(), native.defaultPitch(), native.maxPitch()],
    );
  });

  test(
    'enhanced English checks speed and shares voices and encoder with standard',
    () async {
      final engine = await RustSpeechEngine.open(
        model: enhancedEnglishSpeechModel,
        weights: '$release/enhanced/model.gguf',
        tokenizer: '$release/enhanced/tokenizer.json',
      );
      final alba = await engine.loadVoice('$release/voices/alba.safetensors');
      // A slow host is a valid result too. Either outcome needs actual audio.
      await checkVoiceSpeed(
        engine,
        alba,
        stallTimeout: const Duration(seconds: 10),
        cancelled: () => false,
      );
      final recording = await collect(engine.speak(alba, short));
      await engine.attachEncoder('$release/encoder.gguf');
      final cloned = await engine.cloneVoice(recording, engine.sampleRate);
      final dir = await Directory.systemTemp.createTemp('enhanced_voice_test');
      addTearDown(() => dir.delete(recursive: true));
      final path = '${dir.path}/mine.safetensors';
      await cloned.save(path);
      cloned.dispose();
      alba.dispose();
      engine.dispose();
      final standard = await open();
      final mine = await standard.loadVoice(path);
      expect(await collect(standard.speak(mine, short)), isNotEmpty);
      mine.dispose();
      standard.dispose();
    },
    skip: release == null || !File('$release/enhanced/model.gguf').existsSync()
        ? 'needs an English release with enhanced speech'
        : false,
  );

  test('a model that is not there fails as a SpeechError', () async {
    await expectLater(
      RustSpeechEngine.open(
        model: englishSpeechModel,
        weights: '/nonexistent/model.gguf',
        tokenizer: '/nonexistent/tokenizer.json',
      ),
      throwsA(
        isA<SpeechError>().having((e) => e.kind, 'kind', SpeechErrorKind.io),
      ),
    );
  });

  test('speaks utterances in turn, and a cancelled one stops before the next '
      'starts', () async {
    final engine = await open();
    expect(engine.sampleRate, 24000);
    final voice = await engine.loadVoice('$release/voices/alba.safetensors');

    final clock = Stopwatch()..start();
    final events = <String>[];
    var firstSamples = 0;
    Duration? cancelledAt;
    late final StreamSubscription<Float32List> first;
    first = engine.speak(voice, long).listen((chunk) {
      firstSamples += chunk.length;
      if (cancelledAt == null && firstSamples >= 24000) {
        events.add('cancel first');
        cancelledAt = clock.elapsed;
        unawaited(first.cancel());
      }
    });
    final second = Completer<Duration>();
    final secondSamples = collect(
      engine.speak(voice, short).map((chunk) {
        if (!second.isCompleted) {
          events.add('second speaks');
          second.complete(clock.elapsed);
        }
        return chunk;
      }),
    );
    final began = await second.future;
    // ignore: avoid_print
    print(
      'the second utterance began ${(began - cancelledAt!).inMilliseconds} '
      'ms after the first was cancelled',
    );
    expect(events, ['cancel first', 'second speaks']);
    expect(began - cancelledAt!, lessThan(const Duration(seconds: 1)));
    expect((await secondSamples).length, greaterThan(24000));

    await expectLater(
      engine.speak(voice, ' '),
      emitsError(
        isA<SpeechError>().having(
          (e) => e.kind,
          'kind',
          SpeechErrorKind.emptyText,
        ),
      ),
    );
    voice.dispose();
    await expectLater(
      engine.speak(voice, short),
      emitsError(isA<StateError>()),
    );
    engine.dispose();
  }, skip: needsRelease);

  test('clones a voice once the encoder is attached', () async {
    final engine = await open();
    final alba = await engine.loadVoice('$release/voices/alba.safetensors');
    await expectLater(
      engine.cloneVoice(Float32List(24000), 24000),
      throwsA(
        isA<SpeechError>().having(
          (e) => e.kind,
          'kind',
          SpeechErrorKind.cloningUnsupported,
        ),
      ),
    );
    await engine.attachEncoder('$release/encoder.gguf');
    expect(engine.canClone, isTrue);
    await expectLater(
      engine.cloneVoice(Float32List(24000), -1),
      throwsA(
        isA<SpeechError>().having(
          (e) => e.kind,
          'kind',
          SpeechErrorKind.invalidAudio,
        ),
      ),
    );
    final recording = await collect(engine.speak(alba, long));
    final cloned = await engine.cloneVoice(recording, engine.sampleRate);
    final dir = await Directory.systemTemp.createTemp('speech_engine_test');
    addTearDown(() => dir.delete(recursive: true));
    await cloned.save('${dir.path}/mine.safetensors');
    final mine = await engine.loadVoice('${dir.path}/mine.safetensors');
    expect((await collect(engine.speak(mine, short))).length, greaterThan(0));
    for (final voice in [alba, cloned, mine]) {
      voice.dispose();
    }
    engine.dispose();
  }, skip: needsRelease);

  test('disposing stops the utterance under way', () async {
    final engine = await open();
    final voice = await engine.loadVoice('$release/voices/alba.safetensors');
    final ended = Completer<void>();
    var disposed = false;
    engine.speak(voice, long).listen((_) {
      if (!disposed) {
        disposed = true;
        engine.dispose();
      }
    }, onDone: ended.complete);
    final waiting = expectLater(
      engine.speak(voice, short).toList(),
      throwsA(isA<StateError>()),
    );
    await ended.future;
    await waiting;
    voice.dispose();
  }, skip: needsRelease);
}
