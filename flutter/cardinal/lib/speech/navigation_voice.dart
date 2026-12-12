/// Which voice speaks navigation's announcements, as Settings chooses it and
/// `PocketSpeaker` honours it.
library;

import '../store/store.dart';

/// The voice that speaks navigation's announcements, stored as a string:
///
/// - [systemVoice] (`system`): the platform's voice, always.
/// - `builtin:<name>` ([builtinVoice]): a voice downloaded with speech synthesis's data,
///   its file `voices/<name>.safetensors`.
/// - `user:<id>` ([userVoice]): a voice the user made, found by its ID.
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

/// [navigationVoice]'s value for the platform's voice.
const systemVoice = 'system';

/// The built-in voice speech synthesis speaks in unless another is chosen.
const defaultBuiltinVoice = 'alba';

/// [navigationVoice]'s value for the built-in voice [name], as in
/// `voices/<name>.safetensors`.
String builtinVoice(String name) => 'builtin:$name';

/// [navigationVoice]'s value for the user's voice [id].
String userVoice(String id) => 'user:$id';
