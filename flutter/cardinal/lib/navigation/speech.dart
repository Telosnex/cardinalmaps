/// Speaking announcements and keeping the screen on while navigating, behind interfaces so
/// tests can count what's said without a speech engine.
library;

import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter_tts/flutter_tts.dart';
import 'package:wakelock_plus/wakelock_plus.dart';

/// What speaks navigation's announcements.
abstract class Speaker {
  /// Gets ready to speak in [language], a BCP-47 tag such as `pt-PT`. Speaking without a
  /// voice for it is left to the platform, which falls back to its own.
  Future<void> prepare(String language);

  /// Says [text], after anything still being said.
  Future<void> speak(String text);

  /// Queues the two-note rerouting sound, independent of the voice or language.
  void playRerouting();

  /// Stops speech and earcons, and drops anything queued.
  Future<void> stop();
}

/// What holds audio focus while navigation speaks, so other audio is turned down under
/// the announcements and back up once they're done.
abstract class SpeechFocus {
  /// Takes focus; nothing if it's held.
  Future<void> request();

  /// Gives focus back; nothing if it isn't held.
  Future<void> abandon();
}

/// [SpeechFocus] on iOS: the audio session, through the app's native code on
/// `cardinal/navigation/speech` (`SpeechSession.swift`), which activates and lets go of
/// it off the main thread. Letting go takes a good half second, as iOS lets the audio
/// turned down under it come back up, and `flutter_tts`'s own, as each announcement
/// finishes, did it on the main thread: both of the app's screens, the phone's and a
/// car's, stopped for it.
class IosSpeechFocus implements SpeechFocus {
  const IosSpeechFocus();

  static const channel = MethodChannel('cardinal/navigation/speech');

  @override
  Future<void> request() => _quietly('activate');

  @override
  Future<void> abandon() => _quietly('deactivate');

  static Future<void> _quietly(String method) async {
    try {
      await channel.invokeMethod<Object?>(method);
    } on Object catch (e) {
      debugPrint('navigation: speech session: $e');
    }
  }
}

/// [SpeechFocus] on Android, through the app's native code on `cardinal/navigation`
/// (`SpeechFocus.kt`), which holds one focus request, tagged as navigation guidance.
class AndroidSpeechFocus implements SpeechFocus {
  const AndroidSpeechFocus();

  static const channel = MethodChannel('cardinal/navigation');

  @override
  Future<void> request() => _quietly('requestSpeechFocus');

  @override
  Future<void> abandon() => _quietly('abandonSpeechFocus');

  static Future<void> _quietly(String method) async {
    try {
      await channel.invokeMethod<Object?>(method);
    } on Object catch (e) {
      // Speech goes on, just without turning other audio down.
      debugPrint('navigation: speech focus: $e');
    }
  }
}

/// The device's [SpeechFocus], for each speaker to hold through a share of its own: on
/// Android and iOS, a share of the one [SharedSpeechFocus] over [AndroidSpeechFocus] or
/// [IosSpeechFocus]; null elsewhere, where `flutter_tts` sees to it.
///
/// Shared, as the platform holds one focus request for the app: the platform's voice and
/// on-device synthesis (`PocketSpeaker`, which falls back to it) each count their own
/// announcements, and the device's focus is held while either holds its share.
SpeechFocus? defaultSpeechFocus() => switch (defaultTargetPlatform) {
  TargetPlatform.android => _androidFocus.share(),
  TargetPlatform.iOS => _iosFocus.share(),
  _ => null,
};

final _androidFocus = SharedSpeechFocus(const AndroidSpeechFocus());
final _iosFocus = SharedSpeechFocus(const IosSpeechFocus());

/// One [SpeechFocus] held for several speakers, each through a [share] of its own: taken
/// as the first share asks for it, and given back once the last share holding it lets
/// go. So a speaker that finishes its batch while another is still speaking doesn't
/// bring other audio back up under the other.
class SharedSpeechFocus {
  SharedSpeechFocus(this._focus);

  final SpeechFocus _focus;

  /// Shares holding focus.
  int _holding = 0;

  /// A share of it, for one speaker: asking while the share holds it, or letting go
  /// while it doesn't, does nothing, as with the device's focus itself.
  SpeechFocus share() => _Share(this);
}

class _Share implements SpeechFocus {
  _Share(this._shared);

  final SharedSpeechFocus _shared;
  bool _held = false;

  @override
  Future<void> request() async {
    if (_held) return;
    _held = true;
    if (_shared._holding++ == 0) await _shared._focus.request();
  }

  @override
  Future<void> abandon() async {
    if (!_held) return;
    _held = false;
    if (--_shared._holding == 0) await _shared._focus.abandon();
  }
}

/// How long [PlatformSpeaker] holds focus with announcements queued and no word from the
/// speech engine, before letting go anyway: an announcement that's started or finished
/// (or one more queued) starts it again.
///
/// Announcements take a few seconds each, and an engine starting up cold a few more, so
/// half a minute of silence means an event was lost, not a long announcement; letting go
/// then brings other audio back up, rather than leaving it turned down for the rest of the
/// trip. Too short, and the rest of an announcement would be said without ducking.
const speechFocusTimeout = Duration(seconds: 30);

/// Audio focus held around a batch of announcements, as a speaker counts them: taken as
/// the first is queued ([add]), held while any is queued or being said, and given back as
/// the last is [done], once a stop has [clear]ed the count and the speaker [letGo] (unless
/// more were queued since), or after [timeout] without word of progress ([wait]).
///
/// Without a [SpeechFocus], it only counts.
class SpeechFocusBatch {
  SpeechFocusBatch(this._focus, {required this.timeout, this.onTimeout});

  final SpeechFocus? _focus;

  /// How long focus is held with nothing heard of the announcements.
  final Duration timeout;

  /// Told as focus is let go for lack of progress, with how many announcements were still
  /// counted, before the count is dropped.
  final void Function(int queued)? onTimeout;

  int _queued = 0;

  /// Whether focus has been asked for and not given back.
  bool _held = false;

  Timer? _timeout;

  /// Completed as focus is let go, for [idle].
  Completer<void>? _idle;

  /// Announcements queued and not yet done, since the last [clear].
  int get queued => _queued;

  /// Completes once focus is let go: the last announcement done, a stop's [letGo], or the
  /// [timeout]. At once if nothing is counted or held.
  Future<void> get idle {
    if (_queued == 0 && !_held) return Future.value();
    return (_idle ??= Completer<void>()).future;
  }

  /// One more announcement queued: takes focus if it isn't held, and starts [timeout]
  /// again.
  void add() {
    _queued++;
    _hold();
    wait();
  }

  /// One announcement fewer to wait for; focus goes with the last.
  void done() {
    if (_queued > 0) _queued--;
    if (_queued == 0) {
      letGo();
    } else {
      wait();
    }
  }

  /// Drops the count, as a stop does, keeping focus until [letGo]: what's queued right
  /// after the stop, before it's through, joins the batch rather than asking again.
  void clear() {
    _queued = 0;
    _timeout?.cancel();
  }

  /// Gives focus back, if it's held.
  void letGo() {
    _timeout?.cancel();
    _timeout = null;
    final idle = _idle;
    _idle = null;
    idle?.complete();
    if (!_held) return;
    _held = false;
    unawaited(_focus?.abandon());
  }

  void _hold() {
    if (_held) return;
    _held = true;
    unawaited(_focus?.request());
  }

  /// Starts [timeout] again: word of progress.
  void wait() {
    _timeout?.cancel();
    _timeout = Timer(timeout, () {
      onTimeout?.call(_queued);
      _queued = 0;
      letGo();
    });
  }
}

/// A [Speaker] another can fall back to for announcements it can't say itself, which
/// says when it has said all it was given ([idle]), so that the other doesn't talk over
/// it: [PlatformSpeaker], for `PocketSpeaker`.
abstract class FallbackSpeaker implements Speaker {
  /// [speak] must count an announcement before its first await.
  /// Completes once nothing given to [speak] is left to say: the last announcement has
  /// finished or failed, or [stop] has cut them off, or it gave up waiting for word of
  /// them. At once if it has nothing to say, or can't tell.
  Future<void> get idle;
}

/// [Speaker] on the platform's speech engine, through `flutter_tts`, set up as navigation
/// apps' voices are: other audio is turned down while it speaks, and it keeps speaking
/// with the screen off.
///
/// On Android, audio focus is held through a [SpeechFocus] rather than `flutter_tts`'s own, which
/// makes a request per announcement and keeps only the last, so queued announcements leak
/// requests and leave other audio ducked after the trip; and whose cancelled
/// announcement gives back the request made for the one said after it. Here focus is taken
/// as the first of a batch of announcements is queued, held while any is queued or being
/// said, and given back as the last finishes, on [stop], or after [speechFocusTimeout]
/// without word from the engine ([SpeechFocusBatch]). On iOS the audio session is held the
/// same way ([IosSpeechFocus]), rather than let go by `flutter_tts` on the main thread as
/// each announcement finishes. Its focus is by default a share of the device's
/// ([defaultSpeechFocus]), which on-device synthesis holds too.
class PlatformSpeaker implements FallbackSpeaker {
  PlatformSpeaker({
    FlutterTts? tts,
    SpeechFocus? focus,
    this.focusTimeout = speechFocusTimeout,
  }) : _given = tts,
       _focus = focus ?? defaultSpeechFocus();

  /// Told of each speech engine event a [PlatformSpeaker] hears, on Android and iOS, as `start`,
  /// `complete`, `cancel` or `error: <message>`: for development tools that watch the
  /// engine, which can't watch it through a `FlutterTts` of their own, as only the one
  /// made last hears its events.
  static void Function(String event)? debugEngineEvents;

  final FlutterTts? _given;

  /// Made as it's first needed, as a trip starts, rather than with the speaker: of the
  /// `FlutterTts` instances made, only the last hears the engine's events.
  late final FlutterTts _tts = _listen(_given ?? FlutterTts());

  FlutterTts _listen(FlutterTts tts) {
    if (_focus == null) return tts;
    void heard(String event) => debugEngineEvents?.call(event);
    return tts
      ..setStartHandler(() {
        heard('start');
        _started();
      })
      ..setCompletionHandler(() {
        heard('complete');
        _finished();
      })
      ..setErrorHandler((message) {
        heard('error: $message');
        debugPrint('navigation: speech: $message');
        _failed();
      })
      // A cancelled announcement is one [stop] dropped, and [stop] has already let go
      // of it: its cancel, which can come after the next announcement is queued, as on
      // a reroute, is left alone.
      ..setCancelHandler(() => heard('cancel'));
  }

  /// Audio focus while speaking (the audio session on iOS); null where `flutter_tts`
  /// sees to it.
  final SpeechFocus? _focus;

  /// How long focus is held without word from the speech engine: [speechFocusTimeout].
  final Duration focusTimeout;

  bool _configured = false;

  /// Announcements queued and not yet finished, since the last [stop], and the focus held
  /// for them.
  late final _batch = SpeechFocusBatch(
    _focus,
    timeout: focusTimeout,
    onTimeout: (queued) {
      debugPrint(
        'navigation: speech: no word from the engine in $focusTimeout, '
        'letting go of focus with $queued queued',
      );
      _playing = false;
    },
  );

  /// Whether one of them has started and not yet finished: a finish without a start is
  /// one from before the last [stop], come late, and isn't counted.
  bool _playing = false;

  /// [stop]s waiting on the engine. What the engine says meanwhile is about what they
  /// stopped, never about announcements queued after them, which it only hears of later.
  int _stopping = 0;

  @override
  Future<void> get idle => _batch.idle;

  /// `flutter_tts`'s Android queue mode that adds to what's being said, rather than cutting
  /// it off: two announcements due close together, at short steps, are both heard.
  static const _queueAdd = 1;

  @override
  Future<void> prepare(String language) async {
    try {
      if (!_configured) {
        _configured = true;
        await _configure();
      }
      // Each platform answers 1 if it has a voice for the language, and 0 if not.
      final set = await _tts.setLanguage(language);
      if (set != 1) {
        debugPrint('navigation: no voice for $language, using the default');
      }
    } on Object catch (e) {
      debugPrint('navigation: speech: $e');
    }
  }

  Future<void> _configure() async {
    switch (defaultTargetPlatform) {
      case TargetPlatform.android:
        // Marks the speech as navigation guidance, which Android routes and mixes as
        // such: over a car's speakers, and through Do Not Disturb.
        await _tts.setAudioAttributesForNavigation();
        await _tts.setQueueMode(_queueAdd);
      case TargetPlatform.iOS:
        // Playback keeps speaking with the screen locked (with the `audio` background
        // mode); ducking turns other audio down rather than stopping it, and spoken audio
        // such as a podcast pauses instead, so no words are lost under the voice. The
        // session is held and let go as Android's focus is ([IosSpeechFocus]), not by
        // flutter_tts, which let go on the main thread as each announcement finished:
        // letting go brings the other audio back up, after the last of a batch, or on
        // [stop].
        await _tts.autoStopSharedSession(false);
        await _tts.setIosAudioCategory(
          IosTextToSpeechAudioCategory.playback,
          const [
            IosTextToSpeechAudioCategoryOptions.duckOthers,
            IosTextToSpeechAudioCategoryOptions
                .interruptSpokenAudioAndMixWithOthers,
            IosTextToSpeechAudioCategoryOptions.allowBluetoothA2DP,
          ],
          IosTextToSpeechAudioMode.voicePrompt,
        );
      default:
        break;
    }
  }

  @override
  Future<void> speak(String text) async {
    if (_focus != null) _batch.add();
    try {
      // Focus is [_focus]'s on Android, and `flutter_tts` has no say in it elsewhere.
      await _tts.speak(text, focus: false);
    } on Object catch (e) {
      debugPrint('navigation: speech: $e');
      // Not queued, so it won't finish.
      if (_focus != null) _batch.done();
    }
  }

  @override
  Future<void> stop() async {
    if (_focus != null) {
      _batch.clear();
      _playing = false;
      _stopping++;
    }
    try {
      await _tts.stop();
    } on Object catch (e) {
      debugPrint('navigation: speech: $e');
    } finally {
      if (_focus != null) {
        _stopping--;
        // Keep focus if another announcement was queued during the stop.
        if (_batch.queued == 0) _batch.letGo();
      }
    }
  }

  // Used on its own only on desktops without the native PCM player.
  // On phones PocketSpeaker handles earcons even with the system voice.
  @override
  void playRerouting() => debugPrint('cardinal-speech: (rerouting earcon)');

  void _started() {
    if (_stopping > 0) return;
    _playing = true;
    _batch.wait();
  }

  void _finished() {
    if (_stopping > 0 || !_playing) return;
    _playing = false;
    _batch.done();
  }

  void _failed() {
    if (_stopping > 0) return;
    _playing = false;
    _batch.done();
  }
}

/// What keeps the screen on.
abstract class ScreenWake {
  Future<void> keepOn();
  Future<void> release();
}

/// [ScreenWake] through `wakelock_plus`.
class PlatformScreenWake implements ScreenWake {
  const PlatformScreenWake();

  @override
  Future<void> keepOn() => _quietly(WakelockPlus.enable);

  @override
  Future<void> release() => _quietly(WakelockPlus.disable);

  static Future<void> _quietly(Future<void> Function() call) async {
    try {
      await call();
    } on Object catch (e) {
      // A platform without it; navigating with the screen going off still works.
      debugPrint('navigation: wakelock: $e');
    }
  }
}

/// [Speaker] that writes each announcement to the log as `cardinal-speech: <text>`, for
/// the Linux desktop, which `flutter_tts` has no speech engine for: a trip there is for
/// development, and the log shows what would have been said, and when.
class LogSpeaker implements Speaker {
  const LogSpeaker();

  @override
  Future<void> prepare(String language) async =>
      debugPrint('cardinal-speech: (voice for $language)');

  @override
  Future<void> speak(String text) async => debugPrint('cardinal-speech: $text');

  @override
  void playRerouting() => debugPrint('cardinal-speech: (rerouting earcon)');

  @override
  Future<void> stop() async {}
}
