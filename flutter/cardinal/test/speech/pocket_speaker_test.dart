import 'dart:async';
import 'dart:io';
import 'dart:typed_data';

import 'package:cardinal/navigation/speech.dart';
import 'package:cardinal/offline/downloads/database.dart';
import 'package:cardinal/speech/enhanced_voices.dart';
import 'package:cardinal/speech/navigation_voice.dart';
import 'package:cardinal/speech/navigation_voice_samples.dart';
import 'package:cardinal/speech/pocket_speaker.dart';
import 'package:cardinal/speech/speech_engine.dart';
import 'package:cardinal/store/store.dart';
import 'package:fake_async/fake_async.dart';
import 'package:flutter/foundation.dart'
    show TargetPlatform, ValueNotifier, debugDefaultTargetPlatformOverride;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:flutter_tts/flutter_tts.dart';

import '../fakes/fake_downloads.dart';
import '../fakes/fake_speech_audio.dart';
import '../fakes/fake_speech_engine.dart';
import '../fakes/voice_settings.dart';

/// A [FakeSpeechEngine] that writes into a log shared with the engines opened before it,
/// and won't load the voices named in [refused].
class TestEngine extends FakeSpeechEngine {
  TestEngine(this._log, this.refused);

  final List<String> _log;

  @override
  List<String> get log => _log;

  final Set<String> refused;
  Future<void>? refusalDelay;

  @override
  Future<SpeechVoice> loadVoice(String path) async {
    if (refused.any((name) => path.endsWith('/$name.safetensors'))) {
      if (refusalDelay case final delay?) await delay;
      log.add('loadVoice $path');
      throw const SpeechError(
        kind: SpeechErrorKind.invalidVoice,
        message: 'not a voice',
      );
    }
    return super.loadVoice(path);
  }
}

const _dir = '/offline/speech/2026-12-11/eng';

class Harness {
  Harness({
    List<String> voices = const ['alba'],
    Duration focusTimeout = speechFocusTimeout,
  }) {
    downloads.readySpeechFiles = fakeSpeechFiles(voices: voices);
    speaker = PocketSpeaker(
      platform: platform,
      downloads: Future.value(downloads),
      settings: settings,
      userVoicePath: (id) async => userVoices[id],
      canUseUserVoices: () => premium.value,
      userVoicesAllowance: premium,
      player: player,
      earcon: () async => (24000, Float32List.fromList([0, .25, 0])),
      open: _open,
      focus: shared.share(),
      focusTimeout: focusTimeout,
    );
  }

  /// What the engines and the platform's voice did, in order: see [said].
  final log = <String>[];
  final engines = <TestEngine>[];
  final player = FakePcmPlayer();
  final focus = FakeFocus();
  late final shared = SharedSpeechFocus(focus);
  late final platform = FakePlatformSpeaker(log, shared.share());
  final downloads = FakeOfflineDownloads();
  final settings = VoiceSettings();
  final userVoices = <String, String>{};

  /// Whether premium allows the user's voices: it does unless a test says otherwise.
  final premium = ValueNotifier(true);
  late final PocketSpeaker speaker;

  /// What engines opened from now on fail with.
  SpeechError? openFailure;
  SpeechError? enhancedOpenFailure;

  /// Voices engines opened from now on won't load, by name.
  final refusedVoices = <String>{};

  /// While set, an engine opens once it's completed.
  Completer<void>? opening;

  /// The engine opened last.
  TestEngine get engine => engines.last;

  Future<SpeechEngine> _open({
    required String model,
    required String weights,
    required String tokenizer,
  }) async {
    await opening?.future;
    final engine = TestEngine(log, refusedVoices)
      ..openFailure = model == enhancedEnglishSpeechModel
          ? enhancedOpenFailure ?? openFailure
          : openFailure;
    engines.add(engine);
    return engine.open(model: model, weights: weights, tokenizer: tokenizer);
  }

  /// Speech's data, ready.
  void ready({int id = 200}) => downloads.emit([
    fakeRegion(id, kind: RegionKind.speech, state: RegionState.ready),
  ]);

  void prepare(FakeAsync async, [String language = 'en-US']) {
    unawaited(speaker.prepare(language));
    async.flushMicrotasks();
  }

  void say(FakeAsync async, String text) {
    unawaited(speaker.speak(text));
    async.flushMicrotasks();
  }

  void stop(FakeAsync async) {
    unawaited(speaker.stop());
    async.flushMicrotasks();
  }

  /// Settings' sample of [choice], as the page asks for it.
  void sample(FakeAsync async, String? choice, [String text = 'Sample']) {
    unawaited(speaker.sample(text, choice: choice, language: 'en-US'));
    async.flushMicrotasks();
  }

  /// What was said, in order: `pocket <voice>: <text>` as synthesis started each, and
  /// `platform: <text>` as the platform's voice was told each. Synthesis's at other than
  /// the app's default speed and pitch have them after the text ([spokenAtAppDefaults]).
  List<String> get said => [
    for (final e in log)
      if (e.startsWith('speak '))
        _spoken(e)
      else if (e.startsWith('platform: '))
        e,
  ];

  static String _spoken(String e) {
    final rest = e.substring('speak '.length);
    final space = rest.indexOf(' ');
    final path = rest.substring(0, space);
    final file = path.substring(path.lastIndexOf('/') + 1);
    return 'pocket ${file.replaceAll('.safetensors', '')}: '
        '${spokenAtAppDefaults(rest.substring(space + 1))}';
  }

  int count(String prefix) => log.where((e) => e.startsWith(prefix)).length;
}

const _failure = SpeechError(kind: SpeechErrorKind.runtime, message: 'boom');

List<Float32List> _threeFrames() => [
  for (var i = 0; i < 3; i++) Float32List(1920),
];

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  for (final enhanced in [false, true]) {
    test(
      'shared voice uses the selected engine without the encoder (enhanced $enhanced)',
      () async {
        final h = Harness()..ready();
        h.premium.value = false;
        if (enhanced) {
          h.downloads.enhanced(RegionState.ready);
          await h.settings.set(enhancedVoiceCheck, (
            installation: '202',
            result: VoiceCheck.enabled,
          ));
        }
        final voice = await h.speaker.loadSharedVoice(
          '/tmp/shared.safetensors',
        );
        await h.speaker.previewSharedVoice(voice, nextNavigationVoiceSample());
        await pumpEventQueue();
        final model = enhanced
            ? enhancedEnglishSpeechModel
            : englishSpeechModel;
        expect(h.log, contains(startsWith('open $model ')));
        expect(h.log, contains('loadVoice /tmp/shared.safetensors'));
        expect(h.log, contains(startsWith('speak /tmp/shared.safetensors ')));
        h.speaker.discard(voice);
      },
    );
  }

  group('enhanced voices', () {
    test('a failed settings write releases the tested engine and leaves standard selected', () async {
      final h = Harness()..ready();
      h.downloads.enhanced(RegionState.ready);
      h.settings.beforeWrite = (key) {
        if (key == enhancedVoiceCheck.key) throw StateError('full');
        return null;
      };
      final quality = h.speaker.enhancedVoices;
      await quality.change(h.downloads, true, offline: true);
      expect(quality.state, VoiceSetup.failed);
      expect(await h.settings.get(enhancedVoiceCheck), isNull);
      await h.speaker.prepare('en-US');
      expect(h.engines.first.disposed, isTrue);
      expect(h.log, contains(startsWith('open $englishSpeechModel ')));
    });

    test(
      'an enhanced pack that fails to reopen falls back to standard',
      () async {
        final h = Harness()..ready();
        h.downloads.enhanced(RegionState.ready);
        await h.settings.set(enhancedVoiceCheck, (
          installation: '202',
          result: VoiceCheck.enabled,
        ));
        h.enhancedOpenFailure = const SpeechError(
          kind: SpeechErrorKind.io,
          message: 'missing weights',
        );
        await h.speaker.prepare('en-US');
        expect(await h.settings.get(enhancedVoiceCheck), isNull);
        expect(
          h.log,
          containsAllInOrder([
            startsWith('open $enhancedEnglishSpeechModel '),
            startsWith('open $englishSpeechModel '),
          ]),
        );
        expect(h.log, contains('loadVoice $_dir/voices/alba.safetensors'));
      },
    );

    test(
      'a different installation cannot inherit a successful check',
      () async {
        final h = Harness()..ready();
        h.downloads.enhanced(RegionState.ready, id: 203);
        await h.settings.set(enhancedVoiceCheck, (
          installation: '202',
          result: VoiceCheck.enabled,
        ));
        await h.speaker.prepare('en-US');
        expect(h.engines, hasLength(1));
        expect(h.log, contains(startsWith('open $englishSpeechModel ')));
      },
    );

    test('enhanced voices require at least twice real time', () {
      const twoSeconds = Duration(seconds: 2);
      expect(fastEnoughForDirections(95999, 24000, twoSeconds), isFalse);
      expect(fastEnoughForDirections(96000, 24000, twoSeconds), isTrue);
      expect(fastEnoughForDirections(96001, 24000, twoSeconds), isTrue);
    });

    test('a failed speed check saves only the negative result', () async {
      final h = Harness()..ready();
      h.downloads.enhanced(RegionState.ready);
      var released = false;
      final quality = EnhancedVoices(
        h.settings,
        (_, _, _) async => false,
        () => released = true,
      );
      await quality.change(h.downloads, true, offline: true);
      expect(quality.enabled, isFalse);
      expect(released, isTrue);
      expect(
        (await h.settings.get(enhancedVoiceCheck))!.result,
        VoiceCheck.tooSlow,
      );
      await h.speaker.prepare('en-US');
      expect(h.log, contains(startsWith('open $englishSpeechModel ')));
    });

    test('a trip interrupts setup before loading and uses standard voices', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.downloads.enhanced(RegionState.ready);
        h.opening = Completer<void>();
        final quality = h.speaker.enhancedVoices;
        unawaited(quality.change(h.downloads, true, offline: true));
        async.flushMicrotasks();
        expect(quality.state, VoiceSetup.checking);
        h.prepare(async);
        h.opening!.complete();
        async.flushMicrotasks();
        expect(quality.state, VoiceSetup.interrupted);
        expect(h.engines.first.disposed, isTrue);
        expect(h.log, contains(startsWith('open $englishSpeechModel ')));
        h.say(async, 'Turn left');
        expect(h.said, ['pocket alba: Turn left']);
      });
    });

    test(
      'a crash before the first check leaves an inert download on restart',
      () async {
        final h = Harness()..ready();
        h.downloads.enhanced(RegionState.ready);
        await h.speaker.prepare('en-US');
        expect(h.log, contains(startsWith('open $englishSpeechModel ')));
        expect(
          h.log,
          isNot(contains(startsWith('open $enhancedEnglishSpeechModel '))),
        );
        expect(h.engine.utterances, isEmpty);
        expect(await h.settings.get(enhancedVoiceCheck), isNull);
      },
    );

    test('the checked pack is reused for clones and retired when disabled', () async {
      final h = Harness()..ready();
      h.downloads.enhanced(RegionState.ready);
      h.userVoices['me'] = '/voices/me.safetensors';
      await h.settings.set(navigationVoice, userVoice('me'));
      final quality = h.speaker.enhancedVoices;
      await quality.change(h.downloads, true, offline: true);
      expect(quality.enabled, isTrue);
      await h.speaker.prepare('en-US');
      expect(h.engines, hasLength(1));
      expect(
        h.log,
        contains(
          'open $enhancedEnglishSpeechModel $_dir/enhanced/model.gguf $_dir/enhanced/tokenizer.json',
        ),
      );
      expect(h.log, contains('loadVoice /voices/me.safetensors'));
      await quality.change(h.downloads, false, offline: true);
      await Future<void>.delayed(Duration.zero);
      expect(h.engine.disposed, isTrue);
      await h.speaker.prepare('en-US');
      expect(h.log, contains(startsWith('open $englishSpeechModel ')));
      expect((await h.settings.get(navigationVoice)), userVoice('me'));
      h.downloads.enhanced(RegionState.ready, id: 203);
      expect(
        await quality.useEnhanced((await h.downloads.speechFiles())!),
        isFalse,
      );
    });
  });

  group('which voice speaks', () {
    test('with no speech data, the platform voice speaks, and synthesis is '
        'never opened', () {
      fakeAsync((async) {
        final h = Harness();
        h.prepare(async);
        h.say(async, 'Turn left');
        h.say(async, 'Then turn right');
        expect(h.said, ['platform: Turn left', 'platform: Then turn right']);
        expect(h.platform.languages, ['en-US']);
        expect(h.engines, isEmpty);
        expect(h.player.log, isEmpty);
      });
    });

    test('while the data downloads, the platform voice speaks', () {
      fakeAsync((async) {
        final h = Harness();
        h.downloads.emit([
          fakeRegion(
            200,
            kind: RegionKind.speech,
            state: RegionState.downloading,
          ),
        ]);
        h.prepare(async);
        h.say(async, 'Turn left');
        expect(h.said, ['platform: Turn left']);
        expect(h.engines, isEmpty);
      });
    });

    test('with the data ready, an English trip is spoken by synthesis in the '
        'default voice', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.prepare(async);
        expect(h.log, [
          'open $englishSpeechModel $_dir/model.gguf $_dir/tokenizer.json',
          'loadVoice $_dir/voices/alba.safetensors',
        ]);
        expect(h.player.log, ['prepare']);
        // The platform's voice is ready too, to fall back to.
        expect(h.platform.languages, ['en-US']);

        h.say(async, 'Turn left');
        expect(h.said, ['pocket alba: Turn left']);
        expect(h.player.log, [
          'prepare',
          'start 24000',
          'write 1920',
          'write 1920',
          'write 1920',
          'finish',
        ]);
      });
    });

    test('a trip in another language is spoken by the platform voice', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.prepare(async, 'de-DE');
        h.say(async, 'Links abbiegen');
        expect(h.said, ['platform: Links abbiegen']);
        expect(h.platform.languages, ['de-DE']);
        expect(h.engines, isEmpty);
      });
    });

    test("data in another language than the trip's leaves it to the platform "
        'voice', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.downloads.readySpeechFiles = fakeSpeechFiles(language: 'deu');
        h.prepare(async);
        h.say(async, 'Turn left');
        expect(h.said, ['platform: Turn left']);
        expect(h.engines, isEmpty);
      });
    });

    test('with the system voice chosen, the platform voice speaks', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        unawaited(h.settings.set(navigationVoice, systemVoice));
        h.prepare(async);
        h.say(async, 'Turn left');
        expect(h.said, ['platform: Turn left']);
        expect(h.engines, isEmpty);
      });
    });

    test('a built-in voice chosen is spoken in', () {
      fakeAsync((async) {
        final h = Harness(voices: ['alba', 'marius'])..ready();
        unawaited(h.settings.set(navigationVoice, builtinVoice('marius')));
        h.prepare(async);
        h.say(async, 'Turn left');
        expect(h.said, ['pocket marius: Turn left']);
      });
    });

    test('a built-in voice that is missing is the default one', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        unawaited(h.settings.set(navigationVoice, builtinVoice('nobody')));
        h.prepare(async);
        h.say(async, 'Turn left');
        expect(h.said, ['pocket alba: Turn left']);
      });
    });

    test("a user's voice is spoken in", () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.userVoices['me'] = '/support/voices/me.safetensors';
        unawaited(h.settings.set(navigationVoice, userVoice('me')));
        h.prepare(async);
        expect(h.count('loadVoice /support/voices/me.safetensors'), 1);
        h.say(async, 'Turn left');
        expect(h.said, ['pocket me: Turn left']);
      });
    });

    test("a user's voice that is missing is the default one", () {
      fakeAsync((async) {
        final h = Harness()..ready();
        unawaited(h.settings.set(navigationVoice, userVoice('gone')));
        h.prepare(async);
        h.say(async, 'Turn left');
        expect(h.said, ['pocket alba: Turn left']);
      });
    });

    test('with the default voice missing too, the platform voice speaks, and '
        'nothing is opened', () {
      fakeAsync((async) {
        final h = Harness(voices: ['marius'])..ready();
        unawaited(h.settings.set(navigationVoice, builtinVoice('nobody')));
        h.prepare(async);
        h.say(async, 'Turn left');
        expect(h.said, ['platform: Turn left']);
        expect(h.engines, isEmpty);
      });
    });

    test("a voice that won't load is the default one", () {
      fakeAsync((async) {
        final h = Harness(voices: ['alba', 'marius'])..ready();
        h.refusedVoices.add('marius');
        unawaited(h.settings.set(navigationVoice, builtinVoice('marius')));
        h.prepare(async);
        h.say(async, 'Turn left');
        expect(h.said, ['pocket alba: Turn left']);
      });
    });

    test("with the default voice won't load either, the platform voice "
        'speaks', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.refusedVoices.add('alba');
        h.prepare(async);
        h.say(async, 'Turn left');
        expect(h.said, ['platform: Turn left']);
      });
    });

    test('the engine is opened once, and kept with its voice from trip to '
        'trip', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.prepare(async);
        h.say(async, 'Turn left');
        h.stop(async);
        h.prepare(async);
        h.say(async, 'Turn right');
        expect(h.engines, hasLength(1));
        expect(h.count('loadVoice'), 1);
        expect(h.said, ['pocket alba: Turn left', 'pocket alba: Turn right']);
        expect(h.count('dispose'), 0);
      });
    });

    test('an engine that fails to open leaves the trip to the platform voice, '
        'and is tried again at the next', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.openFailure = _failure;
        h.prepare(async);
        h.say(async, 'Turn left');
        expect(h.said, ['platform: Turn left']);

        h.openFailure = null;
        h.stop(async);
        h.prepare(async);
        h.say(async, 'Turn right');
        expect(h.count('open '), 2);
        expect(h.said, ['platform: Turn left', 'pocket alba: Turn right']);
      });
    });

    test('a late load failure leaves the newer selection alone', () {
      fakeAsync((async) {
        final h = Harness(voices: ['alba', 'broken', 'marius'])..ready();
        h.prepare(async);
        final delay = Completer<void>();
        h.engine.refusalDelay = delay.future;
        h.refusedVoices.add('broken');
        unawaited(h.settings.set(navigationVoice, builtinVoice('broken')));
        async.flushMicrotasks();
        unawaited(h.settings.set(navigationVoice, builtinVoice('marius')));
        async.flushMicrotasks();

        delay.complete();
        async.flushMicrotasks();
        h.say(async, 'Turn left');
        expect(h.said, ['pocket marius: Turn left']);
      });
    });

    test('a changed setting is spoken in from the next announcement', () {
      fakeAsync((async) {
        final h = Harness(voices: ['alba', 'marius'])..ready();
        h.prepare(async);
        h.say(async, 'Turn left');

        unawaited(h.settings.set(navigationVoice, builtinVoice('marius')));
        async.flushMicrotasks();
        h.say(async, 'Turn right');

        unawaited(h.settings.set(navigationVoice, systemVoice));
        async.flushMicrotasks();
        h.say(async, 'Keep left');

        unawaited(h.settings.set(navigationVoice, null));
        async.flushMicrotasks();
        h.say(async, 'Arrive');

        expect(h.said, [
          'pocket alba: Turn left',
          'pocket marius: Turn right',
          'platform: Keep left',
          'pocket alba: Arrive',
        ]);
        expect(h.engines, hasLength(1));
      });
    });
  });

  group('getting ready', () {
    test('what comes before synthesis is ready is said by the platform voice, '
        'and synthesis waits for it to finish', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.platform.instant = false;
        h.opening = Completer();
        h.prepare(async);
        h.say(async, 'Head north');
        expect(h.said, ['platform: Head north']);

        h.opening!.complete();
        async.flushMicrotasks();
        h.say(async, 'Turn left');
        // Not over the platform's voice.
        expect(h.said, ['platform: Head north']);
        expect(h.player.log, ['prepare']);

        h.platform.finish();
        async.flushMicrotasks();
        expect(h.said, ['platform: Head north', 'pocket alba: Turn left']);
      });
    });

    test('a prepare for another language goes back to the platform voice at '
        'once', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.prepare(async);
        unawaited(h.speaker.prepare('fr-FR'));
        h.say(async, 'Tournez à gauche');
        async.flushMicrotasks();
        expect(h.said, ['platform: Tournez à gauche']);
        expect(h.platform.languages, ['en-US', 'fr-FR']);
      });
    });
  });

  group('announcements', () {
    test('queued announcements are said one after another, in order', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.player.playsInstantly = false;
        h.prepare(async);
        h.say(async, 'In 500 m, turn left');
        h.say(async, 'Then turn right');
        h.say(async, 'Then keep left');
        expect(h.said, ['pocket alba: In 500 m, turn left']);

        h.player.played();
        async.flushMicrotasks();
        expect(h.said, [
          'pocket alba: In 500 m, turn left',
          'pocket alba: Then turn right',
        ]);

        h.player.played();
        async.flushMicrotasks();
        h.player.played();
        async.flushMicrotasks();
        expect(h.said, [
          'pocket alba: In 500 m, turn left',
          'pocket alba: Then turn right',
          'pocket alba: Then keep left',
        ]);
        expect(h.player.utterances, hasLength(3));
      });
    });

    test('a batch asks for focus once, and gives it back after the last', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.player.playsInstantly = false;
        h.prepare(async);
        h.say(async, 'Turn left');
        h.say(async, 'Then turn right');
        expect(h.focus.log, ['request']);

        h.player.played();
        async.flushMicrotasks();
        expect(h.focus.log, ['request']);

        h.player.played();
        async.flushMicrotasks();
        expect(h.focus.log, ['request', 'abandon']);

        // The next batch asks again.
        h.say(async, 'Arrive');
        expect(h.focus.log, ['request', 'abandon', 'request']);
      });
    });

    test('the platform voice saying one in the middle of a batch leaves focus '
        'held for the rest', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.player.playsInstantly = false;
        h.platform.instant = false;
        h.prepare(async);
        h.say(async, 'Turn left');
        h.say(async, 'Then turn right');
        h.say(async, 'Then keep left');

        // The second fails before any of it is made.
        h.engine
          ..chunks = []
          ..failure = _failure;
        h.player.played();
        async.flushMicrotasks();
        expect(h.said, [
          'pocket alba: Turn left',
          'pocket alba: Then turn right',
          'platform: Then turn right',
        ]);

        h.engine
          ..chunks = _threeFrames()
          ..failure = null;
        h.platform.finish();
        async.flushMicrotasks();
        expect(h.said.last, 'pocket alba: Then keep left');
        expect(h.focus.log, ['request']);

        h.player.played();
        async.flushMicrotasks();
        expect(h.focus.log, ['request', 'abandon']);
      });
    });

    test('focus is given back after the focus timeout with no progress, and '
        'the late end gives nothing more back', () {
      fakeAsync((async) {
        final h = Harness(focusTimeout: const Duration(seconds: 2))..ready();
        h.player.playsInstantly = false;
        h.prepare(async);
        h.say(async, 'Turn left');
        async.elapse(const Duration(milliseconds: 1900));
        expect(h.focus.log, ['request']);
        async.elapse(const Duration(milliseconds: 100));
        expect(h.focus.log, ['request', 'abandon']);

        // The player never says it's done: it's stopped, and the queue goes on.
        async.elapse(speechFinishGrace);
        expect(h.player.log.last, 'stop');
        expect(h.focus.log, ['request', 'abandon']);

        h.say(async, 'Turn right');
        expect(h.said.last, 'pocket alba: Turn right');
        expect(h.focus.log, ['request', 'abandon', 'request']);
      });
    });

    test('stop cuts off the announcement being made, drops the rest, and '
        'gives focus back', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.prepare(async);
        h.engine.stalls = true;
        h.say(async, 'Turn left');
        h.say(async, 'Then turn right');
        h.engine.utterances.single.say(Float32List(1920));
        async.flushMicrotasks();

        unawaited(h.speaker.stop());
        // At once: the engine's utterance and the player.
        expect(h.engine.utterances.single.cancelled, isTrue);
        expect(h.player.log.last, 'stop');
        async.flushMicrotasks();
        expect(h.platform.stops, 1);
        expect(h.focus.log, ['request', 'abandon']);

        async.elapse(const Duration(minutes: 1));
        expect(h.said, ['pocket alba: Turn left']);
        expect(h.player.log.where((e) => e == 'start 24000'), hasLength(1));
        expect(h.focus.log, ['request', 'abandon']);
      });
    });

    test('a reroute cuts off synthesis and holds focus through the earcon', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.player.playsInstantly = false;
        h.prepare(async);
        h.engine.stalls = true;
        h.say(async, 'In 2 km, take exit 12');

        unawaited(h.speaker.stop());
        h.speaker.playRerouting();
        async.flushMicrotasks();
        expect(h.said, ['pocket alba: In 2 km, take exit 12']);
        expect(h.player.utterances.last, [0, .25, 0]);
        expect(h.focus.log, ['request']);

        h.player.played();
        async.flushMicrotasks();
        expect(h.focus.log, ['request', 'abandon']);
      });
    });

    test('without speech data, the system voice waits for the earcon', () {
      fakeAsync((async) {
        final h = Harness();
        h.prepare(async, 'de-DE');
        h.player.playsInstantly = false;
        h.speaker.playRerouting();
        h.say(async, 'Links abbiegen');
        expect(h.said, isEmpty);
        expect(h.engines, isEmpty);
        expect(h.player.log, ['prepare', 'start 24000', 'write 3', 'finish']);
        expect(h.focus.log, ['request']);
        h.player.played();
        async.flushMicrotasks();
        expect(h.said, ['platform: Links abbiegen']);
        expect(h.focus.log, ['request', 'abandon']);
      });
    });

    test('stop cuts off the earcon and drops the following guidance', () {
      fakeAsync((async) {
        final h = Harness();
        h.prepare(async);
        h.player.playsInstantly = false;
        h.speaker.playRerouting();
        h.say(async, 'Turn left');
        expect(h.player.active, isTrue);
        h.stop(async);
        expect(h.player.active, isFalse);
        expect(h.said, isEmpty);
        expect(h.focus.log, ['request', 'abandon']);
      });
    });

    test('a failed earcon has no spoken fallback and guidance continues', () {
      fakeAsync((async) {
        final h = Harness();
        h.prepare(async);
        h.player.starts = false;
        h.speaker.playRerouting();
        h.say(async, 'Turn right');
        expect(h.said, ['platform: Turn right']);
        expect(h.focus.log, ['request', 'abandon']);
      });
    });

    test('stop while the platform voice says one stops it too, and gives '
        'focus back', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.platform.instant = false;
        h.player.starts = false;
        h.prepare(async);
        h.say(async, 'Turn left');
        h.say(async, 'Then turn right');
        expect(h.said, ['platform: Turn left']);

        h.stop(async);
        expect(h.platform.stops, 1);
        expect(h.platform.saying, 0);
        expect(h.focus.log, ['request', 'abandon']);
        async.elapse(const Duration(minutes: 1));
        expect(h.said, ['platform: Turn left']);
      });
    });

    test('stop releases a fallback still waiting for a platform reply', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.prepare(async);
        h.platform.speakReply = Completer<void>().future;
        h.player.starts = false;
        h.say(async, 'Turn left');
        h.stop(async);
        h.player.starts = true;
        h.say(async, 'Turn right');
        expect(h.said, ['platform: Turn left', 'pocket alba: Turn right']);
      });
    });

    test('a missing platform reply times out and the queue continues', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.prepare(async);
        h.platform.speakReply = Completer<void>().future;
        h.player.starts = false;
        h.say(async, 'Turn left');
        h.player.starts = true;
        h.say(async, 'Turn right');
        expect(h.said, ['platform: Turn left']);
        async.elapse(speechFocusTimeout);
        expect(h.said, ['platform: Turn left', 'pocket alba: Turn right']);
      });
    });

    test('an error before any audio has the platform voice say it instead', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.prepare(async);
        h.engine
          ..chunks = []
          ..failure = _failure;
        h.say(async, 'Turn left');
        expect(h.said, ['pocket alba: Turn left', 'platform: Turn left']);
        expect(h.player.log, ['prepare', 'start 24000', 'stop']);
        expect(h.focus.log, ['request', 'abandon']);
      });
    });

    test('an error part way is not said again; what was made is played', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.prepare(async);
        h.engine.failure = _failure;
        h.say(async, 'Turn left');
        expect(h.said, ['pocket alba: Turn left']);
        expect(h.player.log.last, 'finish');
      });
    });

    test('synthesis that ends having said nothing has the platform voice say '
        'it', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.prepare(async);
        h.engine.chunks = [];
        h.say(async, 'Turn left');
        expect(h.said, ['pocket alba: Turn left', 'platform: Turn left']);
      });
    });

    test('no audio for the stall timeout has the platform voice say it', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.prepare(async);
        h.engine.stalls = true;
        h.say(async, 'Turn left');
        async.elapse(speechStallTimeout - const Duration(milliseconds: 100));
        expect(h.said, ['pocket alba: Turn left']);

        async.elapse(const Duration(milliseconds: 100));
        expect(h.engine.utterances.single.cancelled, isTrue);
        expect(h.player.log.last, 'stop');
        expect(h.said, ['pocket alba: Turn left', 'platform: Turn left']);
      });
    });

    test('each chunk starts the stall timeout again', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.prepare(async);
        h.engine.stalls = true;
        h.say(async, 'Turn left');
        final utterance = h.engine.utterances.single;
        for (var i = 0; i < 3; i++) {
          async.elapse(speechStallTimeout - const Duration(milliseconds: 100));
          utterance.say(Float32List(1920));
          async.flushMicrotasks();
        }
        utterance.end();
        async.flushMicrotasks();
        expect(utterance.cancelled, isFalse);
        expect(h.player.log.last, 'finish');
        expect(h.said, ['pocket alba: Turn left']);
      });
    });

    test('a stall part way is not said again; what was made is played', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.prepare(async);
        h.engine.stalls = true;
        h.say(async, 'Turn left');
        h.engine.utterances.single.say(Float32List(1920));
        async.flushMicrotasks();
        async.elapse(speechStallTimeout);
        expect(h.engine.utterances.single.cancelled, isTrue);
        expect(h.player.log.last, 'finish');
        expect(h.said, ['pocket alba: Turn left']);
        expect(h.focus.log, ['request', 'abandon']);
      });
    });

    test("a player that doesn't start has the platform voice say it", () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.prepare(async);
        h.player.starts = false;
        h.say(async, 'Turn left');
        expect(h.said, ['platform: Turn left']);
        // Synthesis wasn't asked for anything.
        expect(h.count('speak '), 0);
      });
    });
  });

  group('playback startup', () {
    setUp(() => debugDefaultTargetPlatformOverride = TargetPlatform.iOS);
    tearDown(() => debugDefaultTargetPlatformOverride = null);

    Harness start(FakeAsync async) {
      final h = Harness()..ready();
      h.prepare(async);
      h.engine.stalls = true;
      h.say(async, 'Turn right');
      return h;
    }

    test('iOS joins small chunks for the first 80 ms, then streams', () {
      fakeAsync((async) {
        final h = start(async);
        final utterance = h.engine.utterances.single;
        utterance.say(Float32List(269)..first = 0.25);
        async.flushMicrotasks();
        async.elapse(const Duration(milliseconds: 40));
        utterance.say(Float32List(1086)..first = 0.5);
        async.flushMicrotasks();
        expect(h.player.utterances.single, isEmpty);
        async.elapse(const Duration(milliseconds: 40));
        utterance.say(Float32List(1086)..first = 0.75);
        async.flushMicrotasks();
        expect(h.player.log.last, 'write 2441');
        final audio = h.player.utterances.single;
        expect([audio.first, audio[269], audio[1355]], [0.25, 0.5, 0.75]);
        utterance.say(Float32List(360));
        async.flushMicrotasks();
        expect(h.player.log.last, 'write 360');
        utterance.end();
        async.flushMicrotasks();
        expect(h.player.log.last, 'finish');
        expect(audio, hasLength(2801));
      });
    });

    test('iOS plays a short utterance as soon as it ends', () {
      fakeAsync((async) {
        final h = start(async);
        h.engine.utterances.single
          ..say(Float32List(269))
          ..end();
        async.flushMicrotasks();
        expect(h.player.log, ['prepare', 'start 24000', 'write 269', 'finish']);
      });
    });

    test('stop drops buffered audio before the next announcement', () {
      fakeAsync((async) {
        final h = start(async);
        h.engine.utterances.single.say(Float32List(269));
        async.flushMicrotasks();
        h.stop(async);
        expect(h.player.utterances.single, isEmpty);
        expect(h.player.log.last, 'stop');
        h.say(async, 'Turn right');
        h.engine.utterances.last.say(Float32List(1920));
        async.flushMicrotasks();
        expect(h.player.log.last, 'write 1920');
        h.stop(async);
      });
    });

    test('failure before the first write still uses the platform voice', () {
      fakeAsync((async) {
        final h = start(async);
        h.engine.utterances.single
          ..say(Float32List(269))
          ..fail(_failure);
        async.flushMicrotasks();
        expect(h.player.utterances.single, isEmpty);
        expect(h.said, ['pocket alba: Turn right', 'platform: Turn right']);
      });
    });

    test('Android gets even the shortest first chunk immediately', () {
      debugDefaultTargetPlatformOverride = TargetPlatform.android;
      fakeAsync((async) {
        final h = start(async);
        h.engine.utterances.single.say(Float32List(269));
        async.flushMicrotasks();
        expect(h.player.log.last, 'write 269');
        h.stop(async);
      });
    });
  });

  group('the data changing', () {
    test('deleting the data closes the engine, and the platform voice speaks '
        'from then on', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.prepare(async);
        h.say(async, 'Turn left');
        final voice = h.engine.utterances.single.voice;

        h.downloads.emit([
          fakeRegion(200, kind: RegionKind.speech, state: RegionState.deleting),
        ]);
        async.flushMicrotasks();
        expect(h.engine.disposed, isTrue);
        expect(voice.disposed, isTrue);

        h.say(async, 'Turn right');
        h.downloads.emit([]);
        async.flushMicrotasks();
        h.say(async, 'Arrive');
        expect(h.said, [
          'pocket alba: Turn left',
          'platform: Turn right',
          'platform: Arrive',
        ]);
      });
    });

    test('the utterance under way as the data goes is made before the engine '
        'is closed', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.prepare(async);
        h.engine.stalls = true;
        h.say(async, 'Turn left');
        h.say(async, 'Then turn right');
        final utterance = h.engine.utterances.single;
        utterance.say(Float32List(1920));
        async.flushMicrotasks();

        h.downloads.emit([]);
        async.flushMicrotasks();
        expect(h.engine.disposed, isFalse);

        utterance
          ..say(Float32List(1920))
          ..end();
        async.flushMicrotasks();
        expect(h.engine.disposed, isTrue);
        expect(h.player.utterances.first, hasLength(3840));
        // The one queued behind it is the platform's.
        expect(h.said, ['pocket alba: Turn left', 'platform: Then turn right']);
      });
    });

    test('data replaced by another download closes the engine; the next trip '
        'opens the new one', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.prepare(async);
        h.say(async, 'Turn left');

        h.downloads.readySpeechFiles = fakeSpeechFiles(release: '2026-12-20');
        h.ready(id: 201);
        async.flushMicrotasks();
        expect(h.engines.single.disposed, isTrue);
        h.say(async, 'Turn right');

        h.stop(async);
        h.prepare(async);
        h.say(async, 'Arrive');
        expect(h.engines, hasLength(2));
        expect(
          h.log,
          contains(
            'open $englishSpeechModel /offline/speech/2026-12-20/eng/model.gguf '
            '/offline/speech/2026-12-20/eng/tokenizer.json',
          ),
        );
        expect(h.said, [
          'pocket alba: Turn left',
          'platform: Turn right',
          'pocket alba: Arrive',
        ]);
      });
    });

    test('the same data seen again keeps the engine', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.prepare(async);
        h.ready();
        async.flushMicrotasks();
        h.say(async, 'Turn left');
        expect(h.engines.single.disposed, isFalse);
        expect(h.said, ['pocket alba: Turn left']);
      });
    });
  });

  group("premium and the user's voices", () {
    test("without premium, a user's voice chosen is the default one, and the "
        'setting is kept', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.premium.value = false;
        h.userVoices['me'] = '/support/voices/me.safetensors';
        unawaited(h.settings.set(navigationVoice, userVoice('me')));
        h.prepare(async);
        h.say(async, 'Turn left');
        expect(h.said, ['pocket alba: Turn left']);
        expect(h.count('loadVoice /support/voices/me.safetensors'), 0);
        var kept = '';
        unawaited(h.settings.get(navigationVoice).then((v) => kept = v!));
        async.flushMicrotasks();
        expect(kept, userVoice('me'));
      });
    });

    test('premium coming during a trip speaks in the voice from the next '
        'announcement, and its going speaks in the default one again', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.premium.value = false;
        h.userVoices['me'] = '/support/voices/me.safetensors';
        unawaited(h.settings.set(navigationVoice, userVoice('me')));
        h.prepare(async);
        h.say(async, 'Turn left');

        h.premium.value = true;
        async.flushMicrotasks();
        h.say(async, 'Turn right');

        h.premium.value = false;
        async.flushMicrotasks();
        h.say(async, 'Arrive');
        expect(h.said, [
          'pocket alba: Turn left',
          'pocket me: Turn right',
          'pocket alba: Arrive',
        ]);
        expect(h.engines, hasLength(1));
      });
    });

    test("premium changing with a built-in voice chosen changes nothing", () {
      fakeAsync((async) {
        final h = Harness(voices: ['alba', 'marius'])..ready();
        unawaited(h.settings.set(navigationVoice, builtinVoice('marius')));
        h.prepare(async);
        h.premium.value = false;
        async.flushMicrotasks();
        h.say(async, 'Turn left');
        expect(h.said, ['pocket marius: Turn left']);
        expect(h.count('loadVoice'), 1);
      });
    });

    test('before any trip, premium changing gets nothing ready', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.premium.value = false;
        async.flushMicrotasks();
        expect(h.engines, isEmpty);
      });
    });
  });

  group('samples', () {
    test('starting a trip cancels a sample still opening the engine', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.opening = Completer<void>();
        h.sample(async, null);
        h.prepare(async);
        h.say(async, 'Turn right');
        h.opening!.complete();
        async.flushMicrotasks();
        h.say(async, 'Arrive');
        expect(h.said, ['platform: Turn right', 'pocket alba: Arrive']);
      });
    });

    test('starting a trip cuts off a sample still playing', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.player.playsInstantly = false;
        h.sample(async, null);
        expect(h.player.active, isTrue);
        h.prepare(async);
        expect(h.player.active, isFalse);
        h.say(async, 'Turn right');
        expect(h.said.last, 'pocket alba: Turn right');
      });
    });

    test('losing premium cancels a user sample still loading', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.userVoices['me'] = '/support/voices/me.safetensors';
        h.opening = Completer<void>();
        h.sample(async, userVoice('me'));
        h.premium.value = false;
        h.opening!.complete();
        async.flushMicrotasks();
        expect(h.said, isEmpty);
        h.sample(async, null);
        expect(h.said, ['pocket alba: Sample']);
      });
    });

    test('a sample is said at once in the voice given, through the player and '
        'with focus, opening the engine', () {
      fakeAsync((async) {
        final h = Harness(voices: ['alba', 'marius'])..ready();
        h.sample(async, builtinVoice('marius'));
        expect(h.said, ['pocket marius: Sample']);
        expect(h.player.log, [
          'prepare',
          'start 24000',
          'write 1920',
          'write 1920',
          'write 1920',
          'finish',
        ]);
        expect(h.focus.log, ['request', 'abandon']);
        // The platform's voice is ready to say what synthesis can't.
        expect(h.platform.languages, ['en-US']);
      });
    });

    test('the engine a trip opened is the one samples use, and the one kept '
        'for the next trip', () {
      fakeAsync((async) {
        final h = Harness(voices: ['alba', 'marius'])..ready();
        h.prepare(async);
        h.say(async, 'Turn left');
        h.stop(async);
        h.sample(async, builtinVoice('marius'));
        h.sample(async, null);
        h.prepare(async);
        h.say(async, 'Arrive');
        expect(h.engines, hasLength(1));
        expect(h.said, [
          'pocket alba: Turn left',
          'pocket marius: Sample',
          'pocket alba: Sample',
          'pocket alba: Arrive',
        ]);
      });
    });

    test('the system voice, or no data, has the platform voice say it', () {
      fakeAsync((async) {
        final h = Harness();
        h.sample(async, null);
        h.ready();
        h.sample(async, systemVoice);
        expect(h.said, ['platform: Sample', 'platform: Sample']);
        expect(h.engines, isEmpty);
        expect(h.player.log, isEmpty);
      });
    });

    test('the next sample cuts off the one being said', () {
      fakeAsync((async) {
        final h = Harness(voices: ['alba', 'marius'])..ready();
        h.sample(async, builtinVoice('marius'), 'First');
        h.engine.stalls = true;
        h.sample(async, builtinVoice('marius'), 'Second');
        final first = h.engine.utterances.last;
        first.say(Float32List(1920));
        async.flushMicrotasks();

        h.engine.stalls = false;
        h.sample(async, null, 'Third');
        expect(first.cancelled, isTrue);
        expect(h.said, [
          'pocket marius: First',
          'pocket marius: Second',
          'pocket alba: Third',
        ]);
        expect(h.player.log, contains('stop'));
        expect(h.player.utterances.last, hasLength(3 * 1920));
      });
    });

    test('a sample asked for while the one before is still getting its voice '
        'ready is the only one said', () {
      fakeAsync((async) {
        final h = Harness(voices: ['alba', 'marius'])..ready();
        h.opening = Completer();
        h.sample(async, builtinVoice('marius'), 'First');
        h.sample(async, null, 'Second');
        h.opening!.complete();
        async.flushMicrotasks();
        expect(h.said, ['pocket alba: Second']);
      });
    });

    test("without premium, a sample of a user's voice is the default one", () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.premium.value = false;
        h.userVoices['me'] = '/support/voices/me.safetensors';
        h.sample(async, userVoice('me'));
        expect(h.said, ['pocket alba: Sample']);
      });
    });
  });

  group('making voices', () {
    /// Six seconds at 24 kHz.
    final recording = Float32List(6 * 24000);
    const encoder = '$_dir/encoder.gguf';

    Harness withEncoder() => Harness()
      ..downloads.readySpeechFiles = fakeSpeechFiles(encoder: true)
      ..ready();

    SpeechVoice clone(FakeAsync async, Harness h) {
      SpeechVoice? voice;
      unawaited(h.speaker.cloneVoice(recording, 24000).then((v) => voice = v));
      async.flushMicrotasks();
      return voice!;
    }

    test('a voice is cloned with the engine announcements use, its encoder '
        'attached once', () {
      fakeAsync((async) {
        final h = withEncoder();
        h.prepare(async);
        h.say(async, 'Turn left');
        clone(async, h);
        clone(async, h);
        expect(h.engines, hasLength(1));
        expect(h.count('attachEncoder $encoder'), 1);
        expect(h.count('cloneVoice ${6 * 24000} 24000'), 2);
      });
    });

    test('without the encoder, cloning fails and opens nothing', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        Object? error;
        unawaited(
          h.speaker
              .cloneVoice(recording, 24000)
              .then<void>((_) {}, onError: (Object e) => error = e),
        );
        async.flushMicrotasks();
        expect(error, isA<StateError>());
        expect(h.engines, isEmpty);
      });
    });

    test("an encoder that won't attach is tried again next time", () {
      fakeAsync((async) {
        final h = withEncoder();
        h.prepare(async);
        h.engine.attachFailure = _failure;
        Object? error;
        unawaited(
          h.speaker
              .cloneVoice(recording, 24000)
              .then<void>((_) {}, onError: (Object e) => error = e),
        );
        async.flushMicrotasks();
        expect(error, _failure);
        h.engine.attachFailure = null;
        clone(async, h);
        expect(h.count('attachEncoder $encoder'), 2);
        expect(h.count('cloneVoice'), 1);
      });
    });

    test('a trip cuts off a playing preview before the first turn', () {
      fakeAsync((async) {
        final h = withEncoder();
        final voice = clone(async, h);
        h.player.playsInstantly = false;
        unawaited(h.speaker.preview('Preview', voice));
        async.flushMicrotasks();
        expect(h.player.active, isTrue);
        h.prepare(async);
        expect(h.player.active, isFalse);
        h.say(async, 'Turn right');
        expect(h.said.last, 'pocket alba: Turn right');
      });
    });

    test('a trip cancels a preview before playback starts', () {
      fakeAsync((async) {
        final h = withEncoder();
        final voice = clone(async, h);
        unawaited(h.speaker.preview('Preview', voice));
        h.prepare(async);
        expect(h.said, isEmpty);
      });
    });

    test('a preview is said at once in the voice made, through the player and '
        'with focus', () {
      fakeAsync((async) {
        final h = withEncoder();
        final voice = clone(async, h);
        unawaited(h.speaker.preview('Preview', voice));
        async.flushMicrotasks();
        expect(
          h.log,
          contains(
            'speak cloned 1 Preview (speed $defaultVoiceSpeed, pitch 0.0)',
          ),
        );
        expect(h.said.where((e) => e.startsWith('platform:')), isEmpty);
        expect(h.player.log, [
          'prepare',
          'start 24000',
          'write 1920',
          'write 1920',
          'write 1920',
          'finish',
        ]);
        expect(h.focus.log, ['request', 'abandon']);
      });
    });

    test('a preview synthesis fails on is not said by the platform voice', () {
      fakeAsync((async) {
        final h = withEncoder();
        final voice = clone(async, h);
        h.engine
          ..chunks = []
          ..failure = _failure;
        unawaited(h.speaker.preview('Preview', voice));
        async.flushMicrotasks();
        expect(
          h.log,
          contains(
            'speak cloned 1 Preview (speed $defaultVoiceSpeed, pitch 0.0)',
          ),
        );
        expect(h.said.where((e) => e.startsWith('platform:')), isEmpty);
      });
    });

    test('discarding a voice cuts off its preview, and nothing else, and '
        'disposes of it once its utterance has stopped', () {
      fakeAsync((async) {
        final h = withEncoder();
        final voice = clone(async, h) as FakeSpeechVoice;
        h.engine.stalls = true;
        unawaited(h.speaker.preview('Preview', voice));
        async.flushMicrotasks();
        h.engine.utterances.last.say(Float32List(1920));
        async.flushMicrotasks();
        // An announcement waits behind it.
        h.say(async, 'Turn left');

        h.speaker.discard(voice);
        async.flushMicrotasks();
        expect(h.log, contains('cancel Preview'));
        expect(h.player.log, contains('stop'));
        expect(voice.disposed, isTrue);
        expect(h.said, contains('platform: Turn left'));

        // It's no longer previewed.
        unawaited(h.speaker.preview('Again', voice));
        async.flushMicrotasks();
        expect(h.count('speak cloned 1 Again'), 0);
      });
    });

    test('the engine closing as a voice is cloned waits for the cloning', () {
      fakeAsync((async) {
        final h = withEncoder();
        h.prepare(async);
        final cloning = Completer<void>();
        h.engine.cloneWaitsFor = cloning.future;
        SpeechVoice? voice;
        unawaited(
          h.speaker.cloneVoice(recording, 24000).then((v) => voice = v),
        );
        async.flushMicrotasks();

        h.downloads.emit([]);
        async.flushMicrotasks();
        expect(h.engine.disposed, isFalse);

        cloning.complete();
        async.flushMicrotasks();
        expect(voice, isNotNull);
        expect(h.engine.disposed, isTrue);
      });
    });
  });

  group('speed and pitch', () {
    test('a stalled pitch read falls back to both defaults', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.prepare(async);
        unawaited(h.settings.set(navigationVoiceSpeed, 1.5));
        h.settings.beforeRead = (key) =>
            key == navigationVoicePitch.key ? Completer<void>().future : null;
        h.say(async, 'Turn left');
        expect(h.said, isEmpty);
        async.elapse(speechStallTimeout);
        expect(
          h.log,
          contains(
            'speak $_dir/voices/alba.safetensors Turn left (speed $defaultVoiceSpeed, pitch 0.0)',
          ),
        );
      });
    });

    test('a stopped announcement with a stuck read releases the queue', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.prepare(async);
        h.settings.beforeRead = (key) =>
            key == navigationVoiceSpeed.key ? Completer<void>().future : null;
        h.say(async, 'Turn left');
        h.stop(async);
        h.settings.beforeRead = null;
        h.say(async, 'Turn right');
        async.elapse(speechStallTimeout);
        expect(h.log.where((e) => e.startsWith('speak ')), [
          'speak $_dir/voices/alba.safetensors Turn right (speed $defaultVoiceSpeed, pitch 0.0)',
        ]);
      });
    });

    Harness withEncoder() => Harness()
      ..downloads.readySpeechFiles = fakeSpeechFiles(encoder: true)
      ..ready();

    /// A trip's announcement, a sample, then a preview of a voice just made.
    void sayEachKind(FakeAsync async, Harness h) {
      h.prepare(async);
      h.say(async, 'Turn left');
      h.stop(async);
      h.sample(async, null);
      SpeechVoice? voice;
      unawaited(
        h.speaker
            .cloneVoice(Float32List(6 * 24000), 24000)
            .then((v) => voice = v),
      );
      async.flushMicrotasks();
      unawaited(h.speaker.preview('Preview', voice!));
      async.flushMicrotasks();
    }

    test('unset, announcements, samples and previews are spoken at the '
        "default speed and the voice's own pitch", () {
      fakeAsync((async) {
        final h = withEncoder();
        sayEachKind(async, h);
        expect(h.log.where((e) => e.startsWith('speak ')), [
          'speak $_dir/voices/alba.safetensors Turn left '
              '(speed $defaultVoiceSpeed, pitch 0.0)',
          'speak $_dir/voices/alba.safetensors Sample '
              '(speed $defaultVoiceSpeed, pitch 0.0)',
          'speak cloned 1 Preview (speed $defaultVoiceSpeed, pitch 0.0)',
        ]);
      });
    });

    test('announcements, samples and previews are spoken at the speed and '
        'pitch stored', () {
      fakeAsync((async) {
        final h = withEncoder();
        unawaited(h.settings.set(navigationVoiceSpeed, 1.5));
        unawaited(h.settings.set(navigationVoicePitch, -3.0));
        sayEachKind(async, h);
        expect(h.log.where((e) => e.startsWith('speak ')), [
          'speak $_dir/voices/alba.safetensors Turn left (speed 1.5, pitch -3.0)',
          'speak $_dir/voices/alba.safetensors Sample (speed 1.5, pitch -3.0)',
          'speak cloned 1 Preview (speed 1.5, pitch -3.0)',
        ]);
      });
    });

    test('a change is heard from the next announcement, with nothing opened '
        'or loaded again', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.player.playsInstantly = false;
        h.prepare(async);
        h.say(async, 'Turn left');
        h.say(async, 'Then turn right');
        // Stored while the first is said: the second, not yet started, is at it.
        unawaited(h.settings.set(navigationVoiceSpeed, maxVoiceSpeed));
        unawaited(h.settings.set(navigationVoicePitch, 6.0));
        async.flushMicrotasks();
        h.player.played();
        async.flushMicrotasks();
        h.player.played();
        async.flushMicrotasks();
        expect(h.said, [
          'pocket alba: Turn left',
          'pocket alba: Then turn right (speed $maxVoiceSpeed, pitch 6.0)',
        ]);
        expect(h.count('open '), 1);
        expect(h.count('loadVoice'), 1);
      });
    });

    test('a stored speed or pitch past the range is spoken at its end', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        h.prepare(async);
        unawaited(h.settings.set(navigationVoiceSpeed, 3.0));
        unawaited(h.settings.set(navigationVoicePitch, -12.0));
        h.say(async, 'Turn left');
        unawaited(h.settings.set(navigationVoiceSpeed, 0.1));
        unawaited(h.settings.set(navigationVoicePitch, 99.0));
        h.say(async, 'Turn right');
        expect(h.said, [
          'pocket alba: Turn left (speed $maxVoiceSpeed, pitch -6.0)',
          'pocket alba: Turn right (speed $minVoiceSpeed, pitch 6.0)',
        ]);
      });
    });

    test('the platform voice is told nothing of them', () {
      fakeAsync((async) {
        final calls = <MethodCall>[];
        final messenger =
            TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
        const channel = MethodChannel('flutter_tts');
        messenger.setMockMethodCallHandler(channel, (call) async {
          calls.add(call);
          return 1;
        });
        addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
        final settings = SettingsStore.inMemory();
        unawaited(settings.set(navigationVoiceSpeed, maxVoiceSpeed));
        unawaited(settings.set(navigationVoicePitch, 6.0));
        unawaited(settings.set(navigationVoice, systemVoice));
        final downloads = FakeOfflineDownloads()
          ..readySpeechFiles = fakeSpeechFiles();
        downloads.emit([
          fakeRegion(200, kind: RegionKind.speech, state: RegionState.ready),
        ]);
        final engine = FakeSpeechEngine();
        final speaker = PocketSpeaker(
          platform: PlatformSpeaker(tts: FlutterTts(), focus: FakeFocus()),
          downloads: Future.value(downloads),
          settings: settings,
          userVoicePath: (_) async => null,
          canUseUserVoices: () => true,
          player: FakePcmPlayer(),
          open: engine.open,
          focus: FakeFocus(),
        );
        unawaited(speaker.prepare('en-US'));
        async.flushMicrotasks();
        unawaited(speaker.speak('Turn left'));
        async.flushMicrotasks();
        // And when synthesis fails, with a built-in voice chosen.
        unawaited(settings.set(navigationVoice, null));
        async.flushMicrotasks();
        engine
          ..chunks = []
          ..failure = _failure;
        // Once the platform voice has said the first, or after the focus timeout, as
        // the fake channel never says it has.
        unawaited(speaker.speak('Turn right'));
        async.elapse(speechFocusTimeout + const Duration(seconds: 1));
        expect(
          [
            for (final call in calls)
              if (call.method == 'speak') call.arguments,
          ],
          ['Turn left', 'Turn right'],
        );
        expect(engine.log, contains(startsWith('speak ')));
        expect(
          calls.map((call) => call.method),
          isNot(anyOf(contains('setSpeechRate'), contains('setPitch'))),
        );
      });
    });

    test('at the fastest speed, audio made no faster than it plays is played '
        'out, however long the player waits for the next of it', () {
      fakeAsync((async) {
        final h = Harness()..ready();
        unawaited(h.settings.set(navigationVoiceSpeed, maxVoiceSpeed));
        h.player.playsInstantly = false;
        h.prepare(async);
        h.engine.stalls = true;
        h.say(async, 'Turn left');
        final utterance = h.engine.utterances.single;
        // Each chunk 40 ms of audio, a second after the one before: the player has run
        // dry long before each comes.
        for (var i = 0; i < 5; i++) {
          async.elapse(const Duration(seconds: 1));
          utterance.say(Float32List(960));
          async.flushMicrotasks();
        }
        utterance.end();
        async.flushMicrotasks();
        expect(utterance.cancelled, isFalse);
        expect(h.player.log.last, 'finish');
        // Its 200 ms of audio and the grace, from the last of it.
        async.elapse(speechFinishGrace + const Duration(milliseconds: 150));
        expect(h.player.log.last, 'finish');
        h.player.played();
        async.flushMicrotasks();
        expect(h.said, [
          'pocket alba: Turn left (speed $maxVoiceSpeed, pitch 0.0)',
        ]);
        expect(h.player.utterances.single, hasLength(5 * 960));
      });
    });
  });

  group('PlatformSpeaker.idle', () {
    const channel = MethodChannel('flutter_tts');
    late TestDefaultBinaryMessenger messenger;
    setUp(() {
      messenger =
          TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
      messenger.setMockMethodCallHandler(channel, (call) async => 1);
    });
    tearDown(() => messenger.setMockMethodCallHandler(channel, null));

    test('completes once all it was given has been said, cut off, or not '
        'heard of for the focus timeout', () {
      fakeAsync((async) {
        final tts = FlutterTts();
        final speaker = PlatformSpeaker(tts: tts, focus: FakeFocus());
        void engine(String event) {
          unawaited(tts.platformCallHandler(MethodCall('speak.$event')));
          async.flushMicrotasks();
        }

        var idle = 0;
        void follow() {
          unawaited(speaker.idle.then((_) => idle++));
          async.flushMicrotasks();
        }

        // Nothing to say.
        follow();
        expect(idle, 1);

        unawaited(speaker.speak('Turn left'));
        unawaited(speaker.speak('Then turn right'));
        follow();
        engine('onStart');
        engine('onComplete');
        expect(idle, 1);
        engine('onStart');
        engine('onComplete');
        expect(idle, 2);

        unawaited(speaker.speak('Keep left'));
        follow();
        unawaited(speaker.stop());
        async.flushMicrotasks();
        expect(idle, 3);

        unawaited(speaker.speak('Arrive'));
        follow();
        async.elapse(speechFocusTimeout);
        expect(idle, 4);
      });
    });
  });

  group('SharedSpeechFocus', () {
    test('is taken by the first share and given back by the last', () {
      fakeAsync((async) {
        final focus = FakeFocus();
        final shared = SharedSpeechFocus(focus);
        final a = shared.share();
        final b = shared.share();
        unawaited(a.request());
        unawaited(a.request());
        unawaited(b.request());
        unawaited(a.abandon());
        async.flushMicrotasks();
        expect(focus.log, ['request']);
        unawaited(b.abandon());
        unawaited(b.abandon());
        async.flushMicrotasks();
        expect(focus.log, ['request', 'abandon']);
      });
    });
  });

  group('userVoiceFile', () {
    late Directory dir;
    setUp(() => dir = Directory.systemTemp.createTempSync('voices'));
    tearDown(() => dir.deleteSync(recursive: true));

    test('finds a voice by its ID, and nothing else', () async {
      File('${dir.path}/me.safetensors').writeAsBytesSync([0]);
      expect(await userVoiceFile(dir.path, 'me'), '${dir.path}/me.safetensors');
      expect(await userVoiceFile(dir.path, 'gone'), isNull);
      expect(await userVoiceFile(dir.path, '../me'), isNull);
      expect(await userVoiceFile(dir.path, ''), isNull);
    });
  });
}
