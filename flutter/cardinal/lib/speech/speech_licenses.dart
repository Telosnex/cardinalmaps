/// Speech synthesis's credits on the licenses page: Kyutai's Pocket TTS, whose model
/// the app downloads, and the built-in voices, from `crates/speech/voices.json`. They're
/// bundled, so they're there offline and before the speech data is downloaded.
library;

import 'dart:convert';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

import 'navigation_voice.dart' show builtinVoiceLabel;

/// `crates/speech/voices.json`, linked into the app's assets: what the release's
/// voices are made from, and the credit and licence of each.
const speechVoicesAsset = 'assets/speech/voices.json';

/// The licences the built-in voices' recordings are under, as `voices.json` names
/// them, and where each one's text is.
const voiceLicenceUrls = {
  'CC BY 4.0': 'https://creativecommons.org/licenses/by/4.0/',
  'CC0': 'https://creativecommons.org/publicdomain/zero/1.0/',
};

/// Puts speech synthesis's credits on the licenses page, read when it opens.
void registerSpeechLicenses() {
  LicenseRegistry.addLicense(() async* {
    yield pocketTtsLicense;
    try {
      yield voicesLicense(await rootBundle.loadString(speechVoicesAsset));
    } on Object catch (e) {
      // The page goes on without them; the tests read the same file.
      debugPrint("speech: couldn't read the voices' credits: $e");
    }
  });
}

/// Kyutai's model and the code from pocket-tts and xn-ptts credited in
/// `crates/speech/NOTICE.md`.
const pocketTtsLicense = SpeechLicense(
  ['Pocket TTS'],
  [
    LicenseParagraph(
      'Speech synthesis on the device uses Kyutai\'s Pocket TTS model, which '
      'the app downloads with its speech data.',
      0,
    ),
    LicenseParagraph(
      'Model weights © Kyutai (https://huggingface.co/kyutai/pocket-tts), '
      'licensed under CC BY 4.0: https://creativecommons.org/licenses/by/4.0/',
      0,
    ),
    LicenseParagraph(
      'Changes: the weights are converted for the app: the flow model\'s '
      'transformer layers are quantized to int8, and the weights and the '
      'tokenizer are repacked into other file formats.',
      0,
    ),
    LicenseParagraph(
      'Parts of the app\'s speech code are adapted from Kyutai\'s pocket-tts, '
      'https://github.com/kyutai-labs/pocket-tts.',
      0,
    ),
    LicenseParagraph(
      'The audio resampling code comes from xn-ptts '
      '(https://github.com/gabrieldemarmiesse/xn-ptts), a fork of '
      'https://github.com/gradium-ai/xn-ptts.',
      0,
    ),
    LicenseParagraph(
      'The app uses code from both projects under the MIT License.',
      0,
    ),
    LicenseParagraph(
      'Permission is hereby granted, free of charge, to any person obtaining a '
      'copy of this software and associated documentation files (the '
      '"Software"), to deal in the Software without restriction, including '
      'without limitation the rights to use, copy, modify, merge, publish, '
      'distribute, sublicense, and/or sell copies of the Software, and to '
      'permit persons to whom the Software is furnished to do so, subject to '
      'the following conditions:',
      0,
    ),
    LicenseParagraph(
      'The above copyright notice and this permission notice shall be '
      'included in all copies or substantial portions of the Software.',
      0,
    ),
    LicenseParagraph(
      'THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS '
      'OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF '
      'MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. '
      'IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY '
      'CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, '
      'TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE '
      'SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.',
      0,
    ),
  ],
);

/// The built-in voices' credits, from [voicesJson] (`voices.json`'s text): where they
/// come from, then each voice by name, with its credit, its recording's licence, and
/// the recording it's derived from, in the file's order. A licence not in
/// [voiceLicenceUrls] is named without a link.
SpeechLicense voicesLicense(String voicesJson) {
  final json = jsonDecode(voicesJson) as Map<String, Object?>;
  final repository = json['repository'] as String;
  final voices = (json['voices'] as List<Object?>).cast<Map<String, Object?>>();
  return SpeechLicense(
    ['Pocket TTS voices'],
    [
      LicenseParagraph(
        'The built-in voices come with the app\'s speech data. Each is made '
        'from a recording in Kyutai\'s tts-voices: $repository',
        0,
      ),
      for (final voice in voices) ...[
        LicenseParagraph(builtinVoiceLabel(voice['name'] as String), 0),
        LicenseParagraph(_voiceCredit(voice), 1),
      ],
    ],
  );
}

/// The voice's credit, the recording it's derived from, and its licence with the
/// licence's link, the link last so that no full stop follows it.
String _voiceCredit(Map<String, Object?> voice) {
  final credit = voice['credit'] as String;
  final licence = voice['licence'] as String;
  final url = voiceLicenceUrls[licence];
  final file = voice['file'] as String;
  return '${credit.endsWith('.') ? credit : '$credit.'} '
      'The app uses a voice embedding derived from the recording $file. '
      '${url == null ? licence : '$licence: $url'}';
}

/// A licenses page entry of paragraphs as they're written, without
/// [LicenseEntryWithLineBreaks]'s guessing at line breaks and indents.
class SpeechLicense extends LicenseEntry {
  const SpeechLicense(this.packages, this.paragraphs);

  @override
  final List<String> packages;

  @override
  final List<LicenseParagraph> paragraphs;
}
