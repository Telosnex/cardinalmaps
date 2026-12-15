import 'dart:convert';
import 'dart:typed_data';

import 'package:crypto/crypto.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:speech/speech.dart';

void main() {
  test('native signing matches the Worker authentication vector', () async {
    await initSpeech();
    final (keys, signatures) = await signVoiceRequest(
      seed: [...List.filled(32, 1), ...List.filled(32, 2)],
      request: [...utf8.encode('/api/voices/actions\n'), ...Uint8List(24)],
    );
    expect(keys, hasLength(1984));
    expect(signatures, hasLength(3373));
    expect(
      sha256.convert([...keys, ...signatures]).toString(),
      'b4e8b3dcf719ae8b8943a61d26e2d012a94e88a5cf38b3fcec883178cb094b58',
    );
  });
}
