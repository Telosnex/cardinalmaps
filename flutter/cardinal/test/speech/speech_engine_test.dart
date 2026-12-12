import 'dart:async';

import 'package:cardinal/speech/speech_engine.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter_test/flutter_test.dart';

import '../fakes/fake_speech_engine.dart';

/// An utterance as native code would run it, for [UtteranceQueue]: a test says its chunks
/// and when it ends, and sees whether it was cancelled.
class Native {
  Native(this.name);

  final String name;
  final chunks = StreamController<Float32List>();
  bool cancelled = false;

  StartedUtterance get started =>
      (chunks: chunks.stream, cancel: () => cancelled = true);

  void say(int samples) => chunks.add(Float32List(samples));

  Future<void> end() => chunks.close();
}

/// What a listener of [UtteranceQueue.speak] heard: chunks by length, errors and the end.
class Listener {
  Listener(Stream<Float32List> stream) {
    subscription = stream.listen(
      (chunk) => heard.add('${chunk.length}'),
      onError: (Object e) => heard.add('error $e'),
      onDone: () => heard.add('done'),
    );
  }

  final heard = <String>[];
  late final StreamSubscription<Float32List> subscription;
}

/// Lets queued work run.
Future<void> settle() => Future<void>.delayed(Duration.zero);

void main() {
  group('UtteranceQueue', () {
    late UtteranceQueue queue;
    late List<String> started;
    late Map<String, Native> natives;

    Stream<Float32List> speak(String name) => queue.speak(() {
      started.add(name);
      return (natives[name] = Native(name)).started;
    });

    setUp(() {
      queue = UtteranceQueue();
      started = [];
      natives = {};
    });

    test('starts an utterance when it is listened to, not before', () async {
      final stream = speak('a');
      await settle();
      expect(started, isEmpty);
      final a = Listener(stream);
      await settle();
      expect(started, ['a']);
      natives['a']!.say(1920);
      natives['a']!.say(3840);
      await natives['a']!.end();
      await settle();
      expect(a.heard, ['1920', '3840', 'done']);
    });

    test('speaks utterances one at a time, in the order they are listened '
        'to', () async {
      final b = speak('b');
      final a = speak('a');
      final c = speak('c');
      Listener(a);
      Listener(b);
      Listener(c);
      await settle();
      expect(started, ['a']);
      await natives['a']!.end();
      await settle();
      expect(started, ['a', 'b']);
      await natives['b']!.end();
      await settle();
      expect(started, ['a', 'b', 'c']);
    });

    test('a native failure reaches the listener, and the next utterance '
        'still starts', () async {
      final a = Listener(speak('a'));
      final b = Listener(speak('b'));
      await settle();
      natives['a']!.say(1920);
      natives['a']!.chunks.addError(
        const SpeechError(kind: SpeechErrorKind.runtime, message: 'oops'),
      );
      await natives['a']!.end();
      await settle();
      expect(a.heard, ['1920', startsWith('error'), 'done']);
      expect(started, ['a', 'b']);
      await natives['b']!.end();
      await settle();
      expect(b.heard, ['done']);
    });

    test('cancelling stops the native utterance, and the next starts only '
        'once it has stopped', () async {
      final a = Listener(speak('a'));
      Listener(speak('b'));
      await settle();
      natives['a']!.say(1920);
      await settle();
      await a.subscription.cancel();
      expect(natives['a']!.cancelled, isTrue);
      // Native synthesis is still stopping: its last chunk goes nowhere.
      natives['a']!.say(1920);
      await settle();
      expect(started, ['a']);
      await natives['a']!.end();
      await settle();
      expect(started, ['a', 'b']);
      expect(a.heard, ['1920']);
    });

    test('an utterance cancelled before its turn never starts', () async {
      Listener(speak('a'));
      final b = Listener(speak('b'));
      Listener(speak('c'));
      await settle();
      await b.subscription.cancel();
      await natives['a']!.end();
      await settle();
      expect(started, ['a', 'c']);
    });

    test('an utterance that cannot start fails, and the next starts', () async {
      final a = Listener(
        queue.speak(() => throw StateError('the voice was disposed')),
      );
      Listener(speak('b'));
      await settle();
      expect(a.heard, [contains('the voice was disposed'), 'done']);
      expect(started, ['b']);
    });

    test('closing cancels the utterance under way and fails those '
        'waiting', () async {
      final a = Listener(speak('a'));
      final b = Listener(speak('b'));
      await settle();
      queue.close();
      expect(natives['a']!.cancelled, isTrue);
      await natives['a']!.end();
      await settle();
      expect(a.heard, ['done']);
      expect(b.heard, [contains('disposed'), 'done']);
      final c = Listener(speak('c'));
      await settle();
      expect(c.heard, [contains('disposed'), 'done']);
      expect(started, ['a']);
    });
  });

  group('FakeSpeechEngine', () {
    late FakeSpeechEngine engine;

    setUp(() => engine = FakeSpeechEngine());

    Future<List<String>> heard(Stream<Float32List> stream) async {
      final listener = Listener(stream);
      await settle();
      return listener.heard;
    }

    test('opens as an OpenSpeechEngine, and speaks its chunks', () async {
      final OpenSpeechEngine open = engine.open;
      final opened = await open(
        model: englishSpeechModel,
        weights: 'model.gguf',
        tokenizer: 'tokenizer.json',
      );
      final voice = await opened.loadVoice('voices/alba.safetensors');
      expect(await heard(opened.speak(voice, 'Turn left.')), [
        '1920',
        '1920',
        '1920',
        'done',
      ]);
      expect(engine.log, [
        'open english_18m_2026-10 model.gguf tokenizer.json',
        'loadVoice voices/alba.safetensors',
        'speak voices/alba.safetensors Turn left.',
      ]);
      expect(engine.utterances.single.ended, isTrue);
    });

    test('writes down the speed and pitch it is asked to speak at', () async {
      final voice = await engine.loadVoice('alba');
      await heard(engine.speak(voice, 'Turn left.'));
      await heard(engine.speak(voice, 'Then right.', speed: 1.2));
      await heard(engine.speak(voice, 'Arrive.', speed: 2, pitch: -3));
      expect(engine.log.skip(1), [
        'speak alba Turn left.',
        'speak alba Then right. (speed 1.2, pitch 0.0)',
        'speak alba Arrive. (speed 2.0, pitch -3.0)',
      ]);
      expect(
        [
          for (final utterance in engine.utterances)
            (utterance.speed, utterance.pitch),
        ],
        [(1.0, 0.0), (1.2, 0.0), (2.0, -3.0)],
      );
    });

    test('fails as it is told', () async {
      final voice = await engine.loadVoice('alba');
      engine.failure = const SpeechError(
        kind: SpeechErrorKind.runtime,
        message: 'oops',
      );
      engine.chunks = [Float32List(10)];
      expect(await heard(engine.speak(voice, 'Turn left.')), [
        '10',
        startsWith('error'),
        'done',
      ]);
      final blank = Completer<SpeechError>();
      engine
          .speak(voice, '  ')
          .listen(
            null,
            onError: (Object e) => blank.complete(e as SpeechError),
          );
      expect((await blank.future).kind, SpeechErrorKind.emptyText);

      engine.loadFailure = const SpeechError(
        kind: SpeechErrorKind.invalidVoice,
        message: 'not a voice',
      );
      await expectLater(
        engine.loadVoice('nope'),
        throwsA(
          isA<SpeechError>().having(
            (e) => e.kind,
            'kind',
            SpeechErrorKind.invalidVoice,
          ),
        ),
      );
    });

    test('stalls until a test drives it, and stops when cancelled', () async {
      final voice = await engine.loadVoice('alba');
      engine.stalls = true;
      final first = Listener(engine.speak(voice, 'Turn left.'));
      final second = Listener(engine.speak(voice, 'Then right.'));
      await settle();
      expect(first.heard, isEmpty);
      engine.utterances.single.say(Float32List(5));
      await settle();
      expect(first.heard, ['5']);
      await first.subscription.cancel();
      await settle();
      expect(engine.utterances.first.cancelled, isTrue);
      expect(engine.log.last, 'speak alba Then right.');
      expect(engine.log, contains('cancel Turn left.'));
      engine.utterances.last.end();
      await settle();
      expect(second.heard, ['done']);
    });

    test('clones once the encoder is attached, as long as a test '
        'says', () async {
      final samples = Float32List(24000 * 6);
      await expectLater(
        engine.cloneVoice(samples, 24000),
        throwsA(
          isA<SpeechError>().having(
            (e) => e.kind,
            'kind',
            SpeechErrorKind.cloningUnsupported,
          ),
        ),
      );
      expect(engine.canClone, isFalse);
      await engine.attachEncoder('encoder.gguf');
      expect(engine.canClone, isTrue);
      final cloning = Completer<void>();
      engine.cloneWaitsFor = cloning.future;
      var cloned = false;
      final voice = engine.cloneVoice(samples, 48000).whenComplete(() {
        cloned = true;
      });
      await settle();
      expect(cloned, isFalse);
      cloning.complete();
      await (await voice).save('mine.safetensors');
      expect(engine.log, [
        'cloneVoice 144000 24000',
        'attachEncoder encoder.gguf',
        'cloneVoice 144000 48000',
        'save cloned 1 mine.safetensors',
      ]);
    });

    test('disposing stops the utterance under way', () async {
      final voice = await engine.loadVoice('alba');
      engine.stalls = true;
      final listener = Listener(engine.speak(voice, 'Turn left.'));
      await settle();
      engine.dispose();
      await settle();
      expect(engine.utterances.single.cancelled, isTrue);
      expect(listener.heard, ['done']);
      expect(await heard(engine.speak(voice, 'Again.')), [
        contains('disposed'),
        'done',
      ]);
    });
  });
}
