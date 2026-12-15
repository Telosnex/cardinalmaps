/// On-device text to speech: Kyutai's Pocket TTS on the phone's CPU, in process through
/// flutter_rust_bridge.
///
/// [Synthesizer.open] loads the model from the downloaded release's model file and
/// tokenizer. [Synthesizer.loadVoice] reads one of the release's voices, or one saved with
/// [SynthesizerVoice.save]; once [Synthesizer.attachEncoder] has the release's encoder,
/// [Synthesizer.cloneVoice] makes a voice from a recording. [Synthesizer.speak] speaks a text
/// as a stream of samples at [Synthesizer.sampleRate], at a speed from [minSpeed] to
/// [maxSpeed] and a pitch from [minPitch] to [maxPitch] (with [defaultSpeed] and
/// [defaultPitch] the app's defaults), which an [Utterance] stops; its stream ends once
/// synthesis has stopped, when [Utterance.takeError] says why it failed, if it did. Failures
/// are [SpeechError]s. The range is read from the native library: call [initSpeech] first.
library;

import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart'
    show ExternalLibraryLoaderConfig, loadExternalLibrary;

import 'src/rust/frb_generated.dart';

export 'src/rust/api/earcon.dart' show reroutingEarcon;
export 'src/rust/api/identity.dart' show signVoiceRequest;
export 'src/rust/api/synthesizer.dart'
    show
        SpeechError,
        SpeechErrorKind,
        Synthesizer,
        SynthesizerVoice,
        Utterance,
        defaultPitch,
        defaultSpeed,
        maxPitch,
        maxSpeed,
        minPitch,
        minSpeed;

/// Loads the native library. Call once (it is safe to call again) before using it, in each
/// isolate that does. A host test that loaded its own build of the library first keeps
/// that one.
Future<void> initSpeech() => _init ??= _initialize();
Future<void>? _init;

Future<void> _initialize() async {
  if (RustLib.instance.initialized) return;
  // Cargo puts host builds in the workspace target directory. The generated
  // loader assumes the crate has its own target directory.
  const defaults = RustLib.kDefaultExternalLibraryLoaderConfig;
  final library = await loadExternalLibrary(
    ExternalLibraryLoaderConfig(
      stem: defaults.stem,
      ioDirectory: '../../crates/target/release/',
      webPrefix: defaults.webPrefix,
    ),
  );
  await RustLib.init(externalLibrary: library);
}
