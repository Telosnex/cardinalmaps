/// Which voice speaks navigation's announcements, as Settings chooses it and
/// `PocketSpeaker` honours it.
library;

import '../store/store.dart';

/// The voice that speaks navigation's announcements, stored as a string:
///
/// - [systemVoice] (`system`): the platform's voice, always.
/// - `builtin:<name>` ([builtinVoice]): a voice downloaded with speech synthesis's data,
///   its file `voices/<name>.safetensors`.
/// - `user:<id>` ([userVoice]): a voice the user made, found by its ID. It's spoken in
///   only while premium allows it; otherwise [defaultBuiltinVoice] speaks, and the
///   setting is kept, so the voice comes back with premium.
///
/// Unset (null), it's [defaultBuiltinVoice] once speech synthesis's data is downloaded.
/// Any but `system` is spoken by speech synthesis only once its data is downloaded and
/// only in its language; the platform's voice speaks otherwise. A voice whose file is
/// missing is [defaultBuiltinVoice], and the platform's voice if that's missing too.
final navigationVoice = Setting<String?>(
  'navigation.voice',
  null,
  encode: (value) => value,
  decode: (json) => json is String && json.isNotEmpty ? json : null,
);

/// How fast speech synthesis speaks navigation's announcements, as a factor of the
/// model's own pace: [minVoiceSpeed] to [maxVoiceSpeed], [defaultVoiceSpeed] unset. A
/// stored value outside the range reads as the end it's past.
///
/// Only speech synthesis's voices (built-in and the user's) speak at it: the platform's
/// voice speaks at its own rate.
final navigationVoiceSpeed = Setting<double>(
  'navigation.voiceSpeed',
  defaultVoiceSpeed,
  encode: (value) => value,
  decode: (json) => json is num
      ? json.toDouble().clamp(minVoiceSpeed, maxVoiceSpeed)
      : defaultVoiceSpeed,
);

/// How many semitones higher (lower if negative) than its own each of speech synthesis's
/// voices speaks navigation's announcements: whole semitones, [minVoicePitch] to
/// [maxVoicePitch], [defaultVoicePitch] unset. A stored value outside the range reads as
/// the end it's past.
///
/// As [navigationVoiceSpeed], not for the platform's voice.
final navigationVoicePitch = Setting<double>(
  'navigation.voicePitch',
  defaultVoicePitch,
  encode: (value) => value,
  decode: (json) => json is num
      ? json.toDouble().clamp(minVoicePitch, maxVoicePitch)
      : defaultVoicePitch,
);

// The ranges and defaults of [navigationVoiceSpeed] and [navigationVoicePitch]: the
// native library's own, which it clamps to, as `crates/speech/src/delivery.rs` has them
// (MIN_SPEED, MAX_SPEED, DEFAULT_SPEED, MIN_PITCH, MAX_PITCH, DEFAULT_PITCH). Constants
// here rather than read from the library, which isn't loaded in widget tests;
// `test_rust/speech_engine_test.dart` checks they're the library's.

/// The slowest speed: 0.8 times the model's pace.
const minVoiceSpeed = 0.8;

/// The fastest speed: 1.6 times the model's pace. On the slowest phone tried, synthesis
/// at 2 times only just keeps ahead of playback, so the top is lower, with room to spare.
const maxVoiceSpeed = 1.6;

/// The speed unless the user picks another.
const defaultVoiceSpeed = 1.1;

/// The lowest pitch, in semitones from the voice's own.
const minVoicePitch = -6.0;

/// The highest pitch.
const maxVoicePitch = 6.0;

/// The pitch unless the user picks another: the voice's own.
const defaultVoicePitch = 0.0;

/// [navigationVoice]'s value for the platform's voice.
const systemVoice = 'system';

/// The built-in voice speech synthesis speaks in unless another is chosen.
const defaultBuiltinVoice = 'alba';

/// [navigationVoice]'s value for the built-in voice [name], as in
/// `voices/<name>.safetensors`.
String builtinVoice(String name) => 'builtin:$name';

/// [navigationVoice]'s value for the user's voice [id].
String userVoice(String id) => 'user:$id';

/// The built-in voice [value] names, if it's a `builtin:` value.
String? builtinVoiceOf(String? value) =>
    value != null && value.startsWith('builtin:')
    ? value.substring('builtin:'.length)
    : null;

/// The user's voice [value] names, if it's a `user:` value.
String? userVoiceOf(String? value) => value != null && value.startsWith('user:')
    ? value.substring('user:'.length)
    : null;

/// A built-in voice's name, from its file: the file's name, less `.safetensors`.
String builtinVoiceName(String path) {
  final file = path.substring(path.lastIndexOf('/') + 1);
  const suffix = '.safetensors';
  return file.endsWith(suffix)
      ? file.substring(0, file.length - suffix.length)
      : file;
}

/// A built-in voice's name as people read it: Kyutai's name with each word
/// capitalised, and underscores as spaces (`bill_boerst` is "Bill Boerst").
String builtinVoiceLabel(String name) => name
    .split('_')
    .where((word) => word.isNotEmpty)
    .map((word) => word[0].toUpperCase() + word.substring(1))
    .join(' ');

/// The voice navigation speaks in when [choice] (a value of [navigationVoice]) is
/// chosen, as a value of it, decided as `PocketSpeaker` decides it: [systemVoice]
/// without the data ([builtins] null, else the names of its voices) or when it's
/// chosen; the voice chosen if it's there to speak in (a user's voice only while
/// [canUseUserVoices]); else [defaultBuiltinVoice], or the system voice if that's
/// missing too.
String spokenVoice(
  String? choice, {
  required Set<String>? builtins,
  required Set<String> userVoices,
  required bool canUseUserVoices,
}) {
  if (builtins == null || choice == systemVoice) return systemVoice;
  if (builtinVoiceOf(choice) case final name? when builtins.contains(name)) {
    return choice!;
  }
  if (userVoiceOf(choice) case final id?
      when canUseUserVoices && userVoices.contains(id)) {
    return choice!;
  }
  return builtins.contains(defaultBuiltinVoice)
      ? builtinVoice(defaultBuiltinVoice)
      : systemVoice;
}
