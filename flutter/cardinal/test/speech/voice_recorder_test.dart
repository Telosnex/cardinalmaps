import 'dart:async';

import 'package:cardinal/speech/voice_recorder.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

/// `cardinal/speech/recorder` and its levels faked as the native recorder answers them:
/// what's asked, in one log, `start` answered as [answer] says (or held, as while the
/// system's question is up), and levels sent as a test says.
class Harness {
  Harness() {
    messenger.setMockMethodCallHandler(PlatformVoiceRecorder.defaultChannel, (
      call,
    ) async {
      switch (call.method) {
        case 'start':
          final arguments = call.arguments as Map;
          id = arguments['id'] as int;
          log.add('start ${arguments['maxMillis']}');
          if (holdStart) {
            asking = Completer<String>();
            return asking!.future;
          }
          if (startError) throw PlatformException(code: 'failed');
          return answer;
        case 'stop':
          log.add('stop');
          return recorded;
        default:
          log.add(call.method);
          return null;
      }
    });
    messenger.setMockStreamHandler(
      PlatformVoiceRecorder.defaultLevelChannel,
      MockStreamHandler.inline(
        onListen: (arguments, events) {
          log.add('listen');
          sink = events;
        },
        onCancel: (arguments) {
          log.add('unlisten');
          sink = null;
        },
      ),
    );
  }

  final messenger =
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
  final recorder = PlatformVoiceRecorder();
  final log = <String>[];

  /// What `start` answers.
  String answer = 'started';
  bool startError = false;

  /// Whether `start` waits for [asking], as while the system asks for the microphone.
  bool holdStart = false;
  Completer<String>? asking;

  /// The last recording's id, as Dart gave it.
  int? id;

  /// What `stop` answers.
  Map<String, Object?>? recorded = {
    'samples': Float32List.fromList([0.1, -0.1, 0.2]),
    'sampleRate': 24000,
    'interrupted': false,
  };

  MockStreamHandlerEventSink? sink;

  void dispose() {
    messenger.setMockMethodCallHandler(
      PlatformVoiceRecorder.defaultChannel,
      null,
    );
    messenger.setMockStreamHandler(
      PlatformVoiceRecorder.defaultLevelChannel,
      null,
    );
  }
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  late Harness h;
  setUp(() => h = Harness());
  tearDown(() => h.dispose());

  test('records, shows its levels, and stops with the samples', () async {
    expect(
      await h.recorder.start(maxDuration: const Duration(seconds: 20)),
      RecordStart.started,
    );
    final levels = <double>[];
    var done = false;
    h.recorder.levels.listen(levels.add, onDone: () => done = true);
    h.sink!.success(1.0);
    h.sink!.success(0.01);
    h.sink!.success(0.0);
    await pumpEventQueue();
    expect(levels, [1.0, closeTo(1 / 3, 1e-9), 0.0]);

    final recording = await h.recorder.stop();
    expect(recording!.samples, [0.1, -0.1, 0.2].map(_float32).toList());
    expect(recording.sampleRate, 24000);
    expect(recording.interrupted, isFalse);
    await pumpEventQueue();
    expect(done, isTrue);
    expect(h.log, ['listen', 'start 20000', 'stop', 'unlisten']);
  });

  for (final (answer, outcome) in [
    ('denied', RecordStart.denied),
    ('permanentlyDenied', RecordStart.permanentlyDenied),
    ('busy', RecordStart.busy),
    ('unavailable', RecordStart.unavailable),
  ]) {
    test('a start answered $answer records nothing', () async {
      h.answer = answer;
      expect(await h.recorder.start(), outcome);
      var done = false;
      h.recorder.levels.listen((_) {}, onDone: () => done = true);
      await pumpEventQueue();
      expect(done, isTrue);
      expect(await h.recorder.stop(), isNull);
      expect(h.log, ['listen', 'start 8000', 'unlisten']);
    });
  }

  test('a start that fails on the platform is unavailable', () async {
    h.startError = true;
    expect(await h.recorder.start(), RecordStart.unavailable);
    expect(await h.recorder.stop(), isNull);
  });

  test(
    'stopping by itself ends the levels; stop still gives the samples',
    () async {
      await h.recorder.start();
      var done = false;
      h.recorder.levels.listen((_) {}, onDone: () => done = true);
      h.sink!.success({'id': h.id, 'end': 'interrupted'});
      await pumpEventQueue();
      expect(done, isTrue);
      h.recorded = {...h.recorded!, 'interrupted': true};
      final recording = await h.recorder.stop();
      expect(recording!.interrupted, isTrue);
      expect(recording.samples, hasLength(3));
    },
  );

  test('the end of an earlier recording is not taken for this one', () async {
    await h.recorder.start();
    final earlier = h.id!;
    await h.recorder.cancel();
    await h.recorder.start();
    var done = false;
    h.recorder.levels.listen((_) {}, onDone: () => done = true);
    h.sink!.success({'id': earlier, 'end': 'limit'});
    await pumpEventQueue();
    expect(done, isFalse);
    await h.recorder.cancel();
  });

  test('cancel drops the recording and ends the levels', () async {
    await h.recorder.start();
    var done = false;
    h.recorder.levels.listen((_) {}, onDone: () => done = true);
    await h.recorder.cancel();
    await pumpEventQueue();
    expect(done, isTrue);
    expect(await h.recorder.stop(), isNull);
    expect(h.log, ['listen', 'start 8000', 'unlisten', 'cancel']);
  });

  test('starting again cancels the recording first', () async {
    await h.recorder.start();
    await h.recorder.start();
    expect(h.log, [
      'listen',
      'start 8000',
      'unlisten',
      'cancel',
      'listen',
      'start 8000',
    ]);
  });

  test('overlapping restarts leave the newest recording active', () async {
    await h.recorder.start();
    final first = h.recorder.start(maxDuration: const Duration(seconds: 2));
    final second = h.recorder.start(maxDuration: const Duration(seconds: 3));
    expect(await first, RecordStart.started);
    expect(await second, RecordStart.started);
    expect(h.log, [
      'listen',
      'start 8000',
      'unlisten',
      'cancel',
      'listen',
      'start 2000',
      'unlisten',
      'cancel',
      'listen',
      'start 3000',
    ]);
    await h.recorder.cancel();
  });

  test('cancel while the system asks cancels what the answer starts', () async {
    h.holdStart = true;
    final started = h.recorder.start();
    await pumpEventQueue();
    await h.recorder.cancel();
    h.asking!.complete('started');
    // How asking went.
    expect(await started, RecordStart.started);
    expect(await h.recorder.stop(), isNull);
    expect(h.log, ['listen', 'start 8000', 'unlisten', 'cancel', 'cancel']);
  });

  test('a start waits for one still asking', () async {
    h.holdStart = true;
    final first = h.recorder.start();
    await pumpEventQueue();
    final second = h.recorder.start();
    await pumpEventQueue();
    expect(h.log.where((e) => e.startsWith('start')), hasLength(1));
    h.holdStart = false;
    h.asking!.complete('denied');
    expect(await first, RecordStart.denied);
    expect(await second, RecordStart.started);
    expect(h.log.where((e) => e.startsWith('start')), hasLength(2));
  });

  for (final answer in ['denied', 'unavailable']) {
    test('a question the system lost, answered $answer as its activity goes, '
        'holds up no later start', () async {
      h.holdStart = true;
      final first = h.recorder.start();
      await pumpEventQueue();
      final second = h.recorder.start();
      await pumpEventQueue();
      expect(h.log, ['listen', 'start 8000']);
      // The platform settles it when the activity that asked is destroyed.
      h.holdStart = false;
      h.asking!.complete(answer);
      expect(await first, RecordStart.values.byName(answer));
      expect(await second, RecordStart.started);
      expect(h.log, [
        'listen',
        'start 8000',
        'unlisten',
        'listen',
        'start 8000',
      ]);
      await h.recorder.cancel();
    });
  }

  test('the longest recording is 8 s unless asked otherwise', () async {
    await h.recorder.start();
    expect(h.log, contains('start 8000'));
    await h.recorder.cancel();
  });

  test('levels run from -60 dB to full scale', () {
    expect(PlatformVoiceRecorder.levelOf(0), 0);
    expect(PlatformVoiceRecorder.levelOf(0.0001), 0);
    expect(PlatformVoiceRecorder.levelOf(0.001), closeTo(0, 1e-9));
    expect(PlatformVoiceRecorder.levelOf(0.1), closeTo(2 / 3, 1e-9));
    expect(PlatformVoiceRecorder.levelOf(1), 1);
    expect(PlatformVoiceRecorder.levelOf(2), 1);
  });

  test('a recording knows how long it is', () {
    final recording = VoiceRecording(
      samples: Float32List(36000),
      sampleRate: 24000,
    );
    expect(recording.duration, const Duration(milliseconds: 1500));
  });
}

double _float32(double value) => (Float32List(1)..[0] = value)[0];
