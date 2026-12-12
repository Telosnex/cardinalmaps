/// On-device text to speech: Kyutai's Pocket TTS on the phone's CPU, in process through
/// flutter_rust_bridge.
///
/// [Synthesizer.open] loads the model from the downloaded release's model file and
/// tokenizer. [Synthesizer.loadVoice] reads one of the release's voices, or one saved with
/// [SynthesizerVoice.save]; once [Synthesizer.attachEncoder] has the release's encoder,
/// [Synthesizer.cloneVoice] makes a voice from a recording. [Synthesizer.speak] speaks a text
/// as a stream of samples at [Synthesizer.sampleRate], which an [Utterance] stops; its
/// stream ends once synthesis has stopped, when [Utterance.takeError] says why it failed, if
/// it did. Failures are [SpeechError]s.
library;

import 'src/rust/frb_generated.dart';

export 'src/rust/api/synthesizer.dart'
    show SpeechError, SpeechErrorKind, Synthesizer, SynthesizerVoice, Utterance;

/// Loads the native library. Call once (it is safe to call again) before using it, in each
/// isolate that does. A host test that loaded its own build of the library first keeps
/// that one.
Future<void> initSpeech() =>
    _init ??= RustLib.instance.initialized ? Future.value() : RustLib.init();
Future<void>? _init;
