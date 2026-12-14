import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:cardinal/speech/voice_share.dart';
import 'package:cryptography/cryptography.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';

const id = '0123456789abcdef0123456789abcdef';
const base = 'https://cardinal.place';

Uint8List tensor(String model) {
  final header = jsonEncode({
    '__metadata__': {'cardinal.speech.model': model},
    'speaker_wavs': {
      'shape': [1, 32, 2],
      'data_offsets': [0, 256],
      'dtype': 'F32',
    },
  });
  final size = (header.length + 7) ~/ 8 * 8;
  final data = Uint8List(8 + size + 256);
  data.buffer.asByteData().setUint64(0, size, Endian.little);
  data.setAll(8, utf8.encode(header.padRight(size)));
  return data;
}

void main() {
  late Directory dir;
  late File voice;
  setUp(() async {
    dir = await Directory.systemTemp.createTemp();
    voice = File('${dir.path}/private.safetensors');
  });
  tearDown(() => dir.delete(recursive: true));

  test('only complete canonical links carry a key', () {
    final key = 'A' * 43;
    for (final link in [
      '$base/voice/$id',
      '$base/voice/$id?key=$key',
      '$base/voice/abc#$key',
      'http://cardinal.place/voice/$id#$key',
      'https://cardinal.place.example/voice/$id#$key',
      '$base/voice/$id#${key}X',
      '$base/voice/$id#${'a' * 43}',
    ]) {
      expect(VoiceLink.parse(Uri.parse(link)), isNull);
    }
  });

  for (final model in ['english_18m_2026-10', 'english_2026-10']) {
    test(
      'encrypted $model round trip, fresh keys and tamper rejection',
      () async {
        final plain = tensor(model);
        await voice.writeAsBytes(plain);
        late Uint8List encrypted;
        await http.runWithClient(
          () async {
            final first = await uploadVoice(voice);
            final link = await uploadVoice(voice);
            expect(first.fragment, isNot(link.fragment));
            expect(link.removeFragment().toString(), '$base/voice/$id');
            final parsed = VoiceLink.parse(link)!;
            expect(parsed.toString(), isNot(contains(link.fragment)));
            late File temporary;
            expect(
              await parsed.withFile((path) {
                temporary = File(path);
                return temporary.readAsBytes();
              }),
              plain,
            );
            expect(await temporary.exists(), isFalse);
            expect(parsed.downloaded, isTrue);
            encrypted.last ^= 1;
            await expectLater(
              VoiceLink.parse(link)!
                  .withFile((path) => File(path).readAsBytes()),
              throwsA(isA<SecretBoxAuthenticationError>()),
            );
          },
          () => MockClient((request) async {
            expect(request.followRedirects, isFalse);
            if (request.method == 'POST') {
              expect(request.url.toString(), '$base/api/voices');
              expect(
                request.headers['Content-Type'],
                'application/octet-stream',
              );
              encrypted = request.bodyBytes;
              expect(encrypted.first, 1);
              expect(encrypted.length, plain.length + 29);
              expect(latin1.decode(encrypted), isNot(contains('speaker_wavs')));
              return http.Response(jsonEncode({'id': id}), 201);
            }
            expect(request.url.toString(), '$base/api/voices/$id');
            return http.Response.bytes(encrypted, 200);
          }),
        );
      },
    );
  }

  test('unexpected, non-finite and oversized tensors never upload', () async {
    final bad = tensor('english_18m_2026-10');
    bad.buffer.asByteData().setFloat32(
      bad.length - 4,
      double.nan,
      Endian.little,
    );
    for (final data in [bad, tensor('other'), Uint8List(16384)]) {
      await voice.writeAsBytes(data);
      await expectLater(uploadVoice(voice), throwsFormatException);
    }
  });
}
