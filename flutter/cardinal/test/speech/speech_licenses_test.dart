import 'dart:convert';
import 'dart:io';

import 'package:cardinal/speech/navigation_voice.dart' show builtinVoiceLabel;
import 'package:cardinal/speech/speech_licenses.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

/// The one list of the built-in voices, in the repository, read as the tests run from
/// `flutter/cardinal`.
const _source = '../../crates/speech/voices.json';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  test('the voices bundled are crates/speech/voices.json, linked, not a copy '
      'that could drift from it', () async {
    expect(
      FileSystemEntity.isLinkSync(speechVoicesAsset),
      isTrue,
      reason:
          '$speechVoicesAsset should be a link to $_source, as '
          "assets/map's styles are to crates/sparkle_harness's",
    );
    expect(
      File(speechVoicesAsset).resolveSymbolicLinksSync(),
      File(_source).resolveSymbolicLinksSync(),
    );
    expect(
      await rootBundle.loadString(speechVoicesAsset),
      File(_source).readAsStringSync(),
    );
  });

  test('the licenses page has Pocket TTS, and each voice voices.json lists, '
      'by name, with its credit, its recording and its licence', () async {
    registerSpeechLicenses();
    final entries = await LicenseRegistry.licenses.toList();
    String text(LicenseEntry entry) =>
        entry.paragraphs.map((p) => p.text).join('\n');

    final model = entries.singleWhere((e) => e.packages.contains('Pocket TTS'));
    expect(
      text(model),
      allOf(
        contains('Model weights © Kyutai'),
        contains('CC BY 4.0: https://creativecommons.org/licenses/by/4.0/'),
        contains('quantized to int8'),
        stringContainsInOrder([
          'https://github.com/kyutai-labs/pocket-tts',
          'audio resampling code comes from xn-ptts',
          'https://github.com/gabrieldemarmiesse/xn-ptts',
          'https://github.com/gradium-ai/xn-ptts',
          'MIT License',
          'The above copyright notice and this permission notice',
        ]),
      ),
    );

    final credits = entries.singleWhere(
      (e) => e.packages.contains('Pocket TTS voices'),
    );
    final paragraphs = credits.paragraphs.toList();
    final source =
        jsonDecode(File(_source).readAsStringSync()) as Map<String, Object?>;
    final voices = (source['voices'] as List<Object?>)
        .cast<Map<String, Object?>>();
    expect(voices, isNotEmpty);
    // An introduction, then for each voice its name, and its credit under it.
    expect(paragraphs, hasLength(1 + 2 * voices.length));
    expect(paragraphs.first.text, contains(source['repository'] as String));
    for (final (i, voice) in voices.indexed) {
      final name = voice['name'] as String;
      final [title, credit] = paragraphs.sublist(1 + 2 * i, 3 + 2 * i);
      expect(title.text, builtinVoiceLabel(name), reason: name);
      expect((title.indent, credit.indent), (0, 1), reason: name);
      final licence = voice['licence'] as String;
      // A licence the app has no link for fails here, not on the page.
      expect(voiceLicenceUrls.keys, contains(licence), reason: name);
      expect(
        credit.text,
        allOf(
          startsWith(voice['credit'] as String),
          contains(
            'a voice embedding derived from the recording ${voice['file']}',
          ),
          endsWith('$licence: ${voiceLicenceUrls[licence]}'),
        ),
        reason: name,
      );
    }
  });

  test('a voice reads as the screen shows it', () {
    final credits = voicesLicense(File(_source).readAsStringSync());
    final texts = [for (final p in credits.paragraphs) p.text];
    String after(String name) => texts[texts.indexOf(name) + 1];
    expect(
      after('Alba'),
      'Voiced by Alba MacKenna. The app uses a voice embedding derived from '
      'the recording alba-mackenna/casual.wav. CC BY 4.0: '
      'https://creativecommons.org/licenses/by/4.0/',
    );
    expect(
      after('Anna'),
      'CSTR VCTK Corpus (University of Edinburgh), speaker p228, enhanced '
      'version by Kyutai. The app uses a voice embedding derived from the '
      'recording vctk/p228_023_enhanced.wav. CC BY 4.0: '
      'https://creativecommons.org/licenses/by/4.0/',
    );
    expect(
      after('Bill Boerst'),
      'Voice-Zero, a selection of LibriVox voices. The app uses '
      'a voice embedding derived from the recording '
      'voice-zero/bill_boerst.wav. CC0: '
      'https://creativecommons.org/publicdomain/zero/1.0/',
    );
  });
}
