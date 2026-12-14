import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:cryptography/cryptography.dart';
import 'package:http/http.dart' as http;

import '../user_agent.dart';

const _host = 'cardinal.place';
const _limit = 16 * 1024;
final _aad = utf8.encode('cardinal.place/voice/v1');
final _cipher = AesGcm.with256bits();
final _validId = RegExp(r'^[0-9a-f]{32}$');

/// Keep the key out of navigation state, diagnostics and network requests.
class VoiceLink {
  VoiceLink._(this._id, this._key, this.name);

  /// An editable suggestion from the sender, never a filename or identity.
  final String? name;

  final String _id;
  final SecretKey _key;

  static VoiceLink? parse(Uri uri) {
    if (uri.scheme != 'https' || uri.authority != _host || uri.hasQuery) {
      return null;
    }
    final parts = uri.fragment.split('&name=');
    final key = parts.first;
    if (!RegExp(r'^[\w-]{42}[AEIMQUYcgkosw048]$').hasMatch(key)) return null;
    if (uri.path.split('/') case ['', 'voice', final id]
        when _validId.hasMatch(id)) {
      String? name;
      if (parts.length == 2 && parts.last.length <= 360) {
        try {
          name = sharedVoiceLabel(Uri.decodeComponent(parts.last));
        } on FormatException {
          // The key can still open the voice without a usable name.
        }
      }
      return VoiceLink._(id, SecretKey(base64Url.decode('$key=')), name);
    }
    return null;
  }

  Uint8List? _bytes;
  bool get downloaded => _bytes != null;

  /// Keep the verified bytes for this link's lifetime. The native engine
  /// needs a path only while it loads, including after quality changes.
  Future<T> withFile<T>(Future<T> Function(String path) load) async {
    final bytes = _bytes ??= await _download();
    final dir = await Directory.systemTemp.createTemp('cardinal-voice-');
    try {
      final file = await File('${dir.path}/voice.safetensors')
          .writeAsBytes(bytes);
      return await load(file.path);
    } finally {
      await dir.delete(recursive: true);
    }
  }

  Future<Uint8List> _download() async {
    final bytes = await _send(
      http.Request('GET', Uri.https(_host, '/api/voices/$_id')),
      200,
    );
    if (bytes.length < 256 || bytes.first != 1) throw const FormatException();
    final box = SecretBox.fromConcatenation(
      bytes.sublist(1),
      nonceLength: 12,
      macLength: 16,
    );
    final plain = await _cipher.decrypt(box, secretKey: _key, aad: _aad);
    return _validated(Uint8List.fromList(plain));
  }
}

// A sender can rename a voice at will. Show the label only as quoted
// user content. Keep this in sync with public/app-link.js.
final _label = RegExp(
  r"^[\p{L}][\p{L}\p{M}\p{Nd}’'-]*(?: [\p{L}\p{Nd}][\p{L}\p{M}\p{Nd}’'-]*){0,3}$",
  unicode: true,
);
final _reserved = RegExp(
  r'cardinal|official|support|verified|security|admin|premium|billing|'
  r'\b(?:system|alert|warning|install|download|update|required|tap|click|verify|payment|account|password)\b',
  caseSensitive: false,
);

String? sharedVoiceLabel(String name) {
  final value = name.trim();
  if (value.length > 40 ||
      !_label.hasMatch(value) ||
      _reserved.hasMatch(value) ||
      RegExp(
        r'\p{Default_Ignorable_Code_Point}|\p{M}{3}',
        unicode: true,
      ).hasMatch(value)) {
    return null;
  }
  return value;
}

/// A new key for every upload. Only the encrypted tensor goes to storage.
Future<Uri> uploadVoice(File file, {required String name}) async {
  if (await file.length() > _limit - 29) throw const FormatException();
  final voice = _validated(await file.readAsBytes());
  final key = await _cipher.newSecretKey();
  final box = await _cipher.encrypt(voice, secretKey: key, aad: _aad);
  final request = http.Request('POST', Uri.https(_host, '/api/voices'))
    ..headers['Content-Type'] = 'application/octet-stream'
    ..bodyBytes = [1, ...box.concatenation()];
  final data = jsonDecode(utf8.decode(await _send(request, 201)));
  if (data case {'id': final String id} when _validId.hasMatch(id)) {
    final fragment = base64Url
        .encode(await key.extractBytes())
        .replaceAll('=', '');
    // The original web player accepts only the bare key. Keep shares
    // working during a staggered rollout or a Worker rollback.
    final label = data['namedLinks'] == true ? sharedVoiceLabel(name) : null;
    return Uri.https(_host, '/voice/$id').replace(
      fragment: label == null
          ? fragment
          : '$fragment&name=${Uri.encodeComponent(label)}',
    );
  }
  throw const FormatException();
}

Future<Uint8List> _send(http.Request request, int expected) async {
  final client = cardinalHttpClient();
  Future<Uint8List> send() async {
    final response = await client.send(request..followRedirects = false);
    if (response.statusCode != expected ||
        (response.contentLength ?? 0) > _limit) {
      throw const FormatException();
    }
    final bytes = BytesBuilder();
    await for (final chunk in response.stream) {
      if (bytes.length + chunk.length > _limit) throw const FormatException();
      bytes.add(chunk);
    }
    return bytes.takeBytes();
  }

  try {
    return await send().timeout(const Duration(seconds: 30));
  } finally {
    client.close();
  }
}

// Validate even authenticated data. Anyone can create a link. Accept only
// speech::Voice's small English speaker tensor, never a serialized model state.
Uint8List _validated(Uint8List bytes) {
  const invalid = FormatException('Invalid shared voice');
  if (bytes.length < 8 || bytes.length > _limit - 29) throw invalid;
  final view = ByteData.sublistView(bytes);
  final size = view.getUint64(0, Endian.little);
  if (size <= 0 || size > 2048 || size % 8 != 0 || 8 + size >= bytes.length) {
    throw invalid;
  }
  final header = jsonDecode(utf8.decode(bytes.sublist(8, 8 + size)));
  if (header
      case {
        '__metadata__': {
          'cardinal.speech.model': 'english_18m_2026-10' || 'english_2026-10',
        },
        'speaker_wavs': {
          'dtype': 'F32',
          'shape': [1, 32, final int frames],
          'data_offsets': [0, final int length],
        },
      }
      when header.length == 2 &&
          frames > 0 &&
          frames <= 126 &&
          length == frames * 128 &&
          length == bytes.length - 8 - size) {
    for (var i = 8 + size; i < bytes.length; i += 4) {
      final value = view.getFloat32(i, Endian.little);
      if (!value.isFinite || value.abs() > 1024) throw invalid;
    }
    return bytes;
  }
  throw invalid;
}
