import 'dart:async';

import 'package:cardinal/speech/pcm_player.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

/// `cardinal/speech/player` faked as the native player answers it: what's asked, in one
/// log, with `write`s by how many samples they carry, and `finish` answered only when a
/// test says the last sample has been played.
class Harness {
  Harness() {
    messenger.setMockMethodCallHandler(PlatformPcmPlayer.defaultChannel, (
      call,
    ) async {
      switch (call.method) {
        case 'start':
          final rate = (call.arguments as Map)['sampleRate'];
          log.add('start $rate');
          if (startError != null) {
            throw PlatformException(code: startError!);
          }
          return null;
        case 'write':
          final samples = call.arguments as Float32List;
          log.add('write ${samples.length}');
          written.addAll(samples);
          if (holdWrites) {
            final held = Completer<void>();
            pendingWrites.add(held);
            await held.future;
          }
          return null;
        case 'finish':
          log.add('finish');
          final played = Completer<bool>();
          finishing = played;
          return played.future;
        case 'stop':
          log.add('stop');
          // As the platform does: a waiting finish is answered first.
          finishing?.complete(false);
          finishing = null;
          return null;
        default:
          log.add(call.method);
          return null;
      }
    });
  }

  final messenger =
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
  final player = PlatformPcmPlayer();
  final log = <String>[];
  final written = <double>[];

  /// Error code `start` fails with, if any.
  String? startError;

  /// Whether `write`s wait for [pendingWrites] to be completed, as ones still on their
  /// way to the platform.
  bool holdWrites = false;
  final pendingWrites = <Completer<void>>[];

  /// The `finish` waiting for the last sample to be played.
  Completer<bool>? finishing;

  /// The platform's word that the last sample has been played.
  void played() {
    finishing!.complete(true);
    finishing = null;
  }

  void releaseWrites() {
    for (final held in pendingWrites) {
      held.complete();
    }
    pendingWrites.clear();
  }

  void dispose() => messenger.setMockMethodCallHandler(
    PlatformPcmPlayer.defaultChannel,
    null,
  );
}

Float32List samples(int count, [double value = 0.25]) =>
    Float32List(count)..fillRange(0, count, value);

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  late Harness h;
  setUp(() => h = Harness());
  tearDown(() => h.dispose());

  test('an utterance is started, written and finished in order', () async {
    expect(await h.player.start(24000), isTrue);
    await h.player.write(samples(1920));
    await h.player.write(samples(1920));
    final finished = h.player.finish();
    await pumpEventQueue();
    expect(h.log, ['start 24000', 'write 1920', 'write 1920', 'finish']);
    expect(h.written, hasLength(3840));
    h.played();
    expect(await finished, isTrue);
  });

  test('finish completes only when the platform says the last sample was '
      'played', () async {
    await h.player.start(24000);
    await h.player.write(samples(1920));
    var done = false;
    unawaited(h.player.finish().then((_) => done = true));
    await pumpEventQueue();
    expect(h.log.last, 'finish');
    expect(done, isFalse);
    h.played();
    await pumpEventQueue();
    expect(done, isTrue);
  });

  test('writes made while one is on its way go as one, after it', () async {
    h.holdWrites = true;
    await h.player.start(24000);
    final writes = [
      for (var i = 0; i < 4; i++) h.player.write(samples(1920, i / 10)),
    ];
    await pumpEventQueue();
    // The first goes at once; the rest wait for it.
    expect(h.log, ['start 24000', 'write 1920']);
    h.releaseWrites();
    await pumpEventQueue();
    expect(h.log, ['start 24000', 'write 1920', 'write 5760']);
    h.releaseWrites();
    await Future.wait(writes);
    // In the order written.
    expect(h.written, [
      for (var i = 0; i < 4; i++) ...List.filled(1920, (i / 10).toFloat32()),
    ]);
  });

  test('finish goes after the writes waiting to go', () async {
    h.holdWrites = true;
    await h.player.start(24000);
    unawaited(h.player.write(samples(1920)));
    unawaited(h.player.write(samples(1920)));
    final finished = h.player.finish();
    await pumpEventQueue();
    expect(h.log, ['start 24000', 'write 1920']);
    h.releaseWrites();
    await pumpEventQueue();
    expect(h.log, ['start 24000', 'write 1920', 'write 1920']);
    h.releaseWrites();
    await pumpEventQueue();
    expect(h.log.last, 'finish');
    h.played();
    expect(await finished, isTrue);
  });

  test('stop during a write drops what waits, and what comes after', () async {
    h.holdWrites = true;
    await h.player.start(24000);
    final first = h.player.write(samples(1920));
    final waiting = h.player.write(samples(1920));
    await pumpEventQueue();
    await h.player.stop();
    // Dropped, and complete as dropped writes do.
    await waiting;
    await h.player.write(samples(1920));
    expect(await h.player.finish(), isFalse);
    h.releaseWrites();
    await first;
    await pumpEventQueue();
    expect(h.log, ['start 24000', 'write 1920', 'stop']);
  });

  test('stop while finishing answers finish false, promptly', () async {
    await h.player.start(24000);
    await h.player.write(samples(1920));
    final finished = h.player.finish();
    await pumpEventQueue();
    await h.player.stop();
    expect(await finished, isFalse);
    expect(h.log, ['start 24000', 'write 1920', 'finish', 'stop']);
  });

  test('stop before finish is sent: finish is never sent', () async {
    h.holdWrites = true;
    await h.player.start(24000);
    unawaited(h.player.write(samples(1920)));
    final finished = h.player.finish();
    await pumpEventQueue();
    await h.player.stop();
    h.releaseWrites();
    expect(await finished, isFalse);
    await pumpEventQueue();
    expect(h.log, ['start 24000', 'write 1920', 'stop']);
  });

  test('a start the platform refuses plays nothing', () async {
    h.startError = 'busy';
    expect(await h.player.start(24000), isFalse);
    await h.player.write(samples(1920));
    expect(await h.player.finish(), isFalse);
    expect(h.log, ['start 24000']);
  });

  test('starting again cuts off the utterance finishing', () async {
    await h.player.start(24000);
    await h.player.write(samples(1920));
    final first = h.player.finish();
    await pumpEventQueue();
    expect(await h.player.start(24000), isTrue);
    await h.player.write(samples(960));
    // The platform cut it off, as it does on a start, and says so.
    h.finishing!.complete(false);
    h.finishing = null;
    expect(await first, isFalse);
    final second = h.player.finish();
    await pumpEventQueue();
    h.played();
    expect(await second, isTrue);
    expect(h.log, [
      'start 24000',
      'write 1920',
      'finish',
      'start 24000',
      'write 960',
      'finish',
    ]);
  });

  test('a write with no utterance started sends nothing', () async {
    await h.player.write(samples(1920));
    expect(await h.player.finish(), isFalse);
    expect(h.log, isEmpty);
  });

  test('prepare asks the platform, and is quiet without it', () async {
    await h.player.prepare();
    expect(h.log, ['prepare']);
    h.dispose();
    await h.player.prepare();
    await h.player.stop();
  });
}

extension on double {
  /// As a [Float32List] holds it.
  double toFloat32() => (Float32List(1)..[0] = this)[0];
}
