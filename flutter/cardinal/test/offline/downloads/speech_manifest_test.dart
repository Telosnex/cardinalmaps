// A speech release's manifest, as `cardinal-publish speech` writes its release.json, read
// into plans; and where each of a language's files is by the layout.
import 'package:cardinal/offline/downloads/database.dart';
import 'package:cardinal/offline/downloads/plan.dart';
import 'package:flutter_test/flutter_test.dart';

Map<String, Object?> _file(String path, {int bytes = 10, String? sha256}) => {
  'file': path,
  'bytes': bytes,
  'sha256': sha256 ?? 'ab' * 32,
};

Map<String, Object?> _manifest({
  Map<String, Object?>? model,
  Map<String, Object?>? tokenizer,
  List<Object?>? voices,
  Object? encoder,
  Object? enhanced,
  bool withEncoder = true,
}) => {
  'kind': 'speech',
  'date': '2026-12-11',
  'languages': {
    'eng': {
      'model': model ?? _file('eng/model.gguf', bytes: 4000),
      'tokenizer': tokenizer ?? _file('eng/tokenizer.json', bytes: 500),
      'enhanced': ?enhanced,
      if (withEncoder)
        'encoder': encoder ?? _file('eng/encoder.gguf', bytes: 1500),
      'voices':
          voices ??
          [
            _file('eng/voices/alba.safetensors', bytes: 300),
            _file('eng/voices/marius.safetensors', bytes: 200),
          ],
    },
  },
};

void main() {
  test('an invalid upgrade cannot replace or break standard speech', () {
    for (final bad in [
      _file('eng/model.gguf'),
      _file('eng/enhanced/../model.gguf'),
      _file('eng/enhanced/model.gguf', bytes: -1),
      _file('eng/enhanced/model.gguf', sha256: 'bad'),
    ]) {
      final manifest = _manifest(
        enhanced: {
          'model': bad,
          'tokenizer': _file('eng/enhanced/tokenizer.json'),
        },
      );
      expect(
        () => speechEnhancedPlanOf('base', 'latest', manifest),
        throwsFormatException,
      );
      expect(speechPlanOf('base', 'eng', manifest)!.bytes, 5000);
    }
  });

  test("a language's files, with their sizes and where they go, less the "
      'encoder', () {
    final plan = speechPlanOf('2026-12-11', 'eng', _manifest())!;
    expect(plan.release, '2026-12-11');
    expect(plan.language, 'eng');
    expect(plan.files.map((f) => f.path), [
      'eng/model.gguf',
      'eng/tokenizer.json',
      'eng/voices/alba.safetensors',
      'eng/voices/marius.safetensors',
    ]);
    expect(
      plan.files.map((f) => f.installPath),
      plan.files.map((f) => 'speech/2026-12-11/${f.path}'),
    );
    expect(plan.files.every((f) => f.kind == ReleaseKind.speech), isTrue);
    // All through the background downloader, checked by SHA-256, the tokenizer's
    // JSON too.
    expect(plan.files.every((f) => !f.foreground), isTrue);
    expect(plan.bytes, 5000);
  });

  test("a language's encoder, on its own", () {
    final plan = speechEncoderPlanOf('2026-12-11', 'eng', _manifest())!;
    expect(plan.release, '2026-12-11');
    expect(plan.language, 'eng');
    expect(plan.encoder.path, 'eng/encoder.gguf');
    expect(plan.encoder.installPath, 'speech/2026-12-11/eng/encoder.gguf');
    expect(plan.encoder.kind, ReleaseKind.speech);
    expect(plan.encoder.foreground, isFalse);
    expect(plan.files, [plan.encoder]);
    expect(plan.bytes, 1500);
    // None listed, or not the language.
    expect(
      speechEncoderPlanOf('2026-12-11', 'eng', _manifest(withEncoder: false)),
      isNull,
    );
    expect(
      speechPlanOf('2026-12-11', 'eng', _manifest(withEncoder: false)),
      isNotNull,
    );
    expect(speechEncoderPlanOf('2026-12-11', 'deu', _manifest()), isNull);
  });

  test('one voice is enough, and other extensions are taken', () {
    final plan = speechPlanOf(
      '2026-12-11',
      'eng',
      _manifest(
        model: _file('eng/model.bin'),
        tokenizer: _file('eng/tokenizer.model'),
        voices: [_file('eng/voices/alba.voice')],
      ),
    )!;
    expect(plan.voices.single.path, 'eng/voices/alba.voice');
    expect(plan.tokenizer.path, 'eng/tokenizer.model');
  });

  test('no plan for a language it lists no files of', () {
    expect(speechPlanOf('2026-12-11', 'deu', _manifest()), isNull);
  });

  test("a manifest that isn't one, or a file out of place, is refused", () {
    void refused(Object? json) {
      expect(
        () => speechPlanOf('2026-12-11', 'eng', json),
        throwsFormatException,
        reason: '$json',
      );
      expect(
        () => speechEncoderPlanOf('2026-12-11', 'eng', json),
        throwsFormatException,
        reason: '$json',
      );
    }

    refused(null);
    refused(<String, Object?>{'kind': 'speech'});
    refused({
      'languages': {'eng': 'model.gguf'},
    });
    refused(_manifest(voices: []));
    // Another language's file, a folder out of place, or a role swapped.
    refused(_manifest(model: _file('deu/model.gguf')));
    refused(_manifest(model: _file('eng/models/model.gguf')));
    refused(_manifest(tokenizer: _file('eng/model.gguf')));
    refused(_manifest(voices: [_file('eng/alba.safetensors')]));
    refused(_manifest(encoder: _file('eng/model.gguf')));
    refused(_manifest(encoder: _file('eng/voices/encoder.gguf')));
    refused(_manifest(encoder: 'eng/encoder.gguf'));
    // At the release's root, where release.json is.
    refused(_manifest(tokenizer: _file('release.json')));
    refused(_manifest(tokenizer: _file('tokenizer.json')));
    // JSON anywhere but the tokenizer.
    refused(_manifest(model: _file('eng/model.json')));
    refused(_manifest(encoder: _file('eng/encoder.json')));
    refused(_manifest(voices: [_file('eng/voices/alba.json')]));
    // Hidden, or climbing out of the release.
    refused(_manifest(voices: [_file('eng/voices/.alba')]));
    refused(_manifest(voices: [_file('eng/voices/../model.gguf')]));
    refused(_manifest(tokenizer: _file('eng/../release.json')));
    // No size, or no hash to check against, the encoder's included.
    refused(_manifest(model: _file('eng/model.gguf', bytes: 0)));
    refused(_manifest(model: _file('eng/model.gguf', sha256: 'ab')));
    refused(_manifest(encoder: _file('eng/encoder.gguf', bytes: 0)));
    // The same file twice.
    refused(
      _manifest(
        voices: [
          _file('eng/voices/alba.safetensors'),
          _file('eng/voices/alba.safetensors'),
        ],
      ),
    );
  });

  test('roles by where a file is', () {
    expect(speechFileRole('eng', 'eng/model.gguf'), SpeechFileRole.model);
    expect(
      speechFileRole('eng', 'eng/tokenizer.json'),
      SpeechFileRole.tokenizer,
    );
    expect(speechFileRole('eng', 'eng/encoder.gguf'), SpeechFileRole.encoder);
    expect(
      speechFileRole('eng', 'eng/voices/alba.safetensors'),
      SpeechFileRole.voice,
    );
    expect(speechFileRole('deu', 'eng/model.gguf'), isNull);
    expect(speechFileRole('eng', 'eng/README'), isNull);
    expect(speechFileRole('eng', 'eng/voices/x/alba.safetensors'), isNull);
    expect(speechFileRole('eng', 'eng/model.json'), isNull);
    // Only a language's folder holds them, never the release's root.
    expect(speechFileRole('release.json', 'release.json'), isNull);
    expect(speechFileRole('tokenizer.json', 'tokenizer.json'), isNull);
    expect(speechFileRole('en', 'en/model.gguf'), isNull);
  });
}
