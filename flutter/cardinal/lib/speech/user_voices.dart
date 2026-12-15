/// Voices the user made from recordings of their own, kept on the device: what Settings'
/// navigation voice page lists, and `PocketSpeaker` speaks in when one is chosen.
library;

import 'dart:convert';
import 'dart:io';

import 'package:flutter/foundation.dart';

import 'pocket_speaker.dart';
import 'speech_engine.dart';
import 'voice_share.dart';

/// A voice the user made.
@immutable
class UserVoice {
  const UserVoice({required this.id, required this.name, this.source});
  final VoiceLink? source;

  /// As in `user:<id>`, the value of `navigationVoice` that chooses it.
  final String id;

  /// As the user named it.
  final String name;

  @override
  bool operator ==(Object other) =>
      other is UserVoice && other.id == id && other.name == name;

  @override
  int get hashCode => Object.hash(id, name);

  @override
  String toString() => 'UserVoice($id, $name)';
}

/// The voices the user made: listed, added (by the flow that makes them), renamed and
/// deleted. Tells its listeners when they change.
abstract interface class UserVoices implements Listenable {
  /// The voices, by name (case ignored), then by ID.
  Future<List<UserVoice>> list();

  /// Where the voice [id] is, for `SpeechEngine.loadVoice`, or null if it's gone.
  Future<String?> path(String id);

  /// Saves [voice] as a new voice named [name], and returns its ID.
  Future<String> add(String name, SpeechVoice voice, {VoiceLink? source});

  /// Names the voice [id] [name]; nothing if it's gone.
  Future<void> rename(String id, String name);

  /// Deletes the voice [id] and its name; nothing if it's gone.
  Future<void> delete(String id);
}

/// [UserVoices] as files in a folder ([userVoiceFile]'s): `<id>.safetensors`, the voice,
/// and `<id>.json` beside it, `{"name": "…"}`, its name. A voice is there once its
/// voice file is: each file is written under another name and then renamed, so a voice
/// is never listed half written. A voice whose name can't be read is named by its ID.
///
/// IDs are the time the voice was added, in microseconds, in base 36: plain names, as
/// [userVoiceFile] takes, and never one a deleted voice had, so a setting left naming a
/// deleted voice never comes to name another.
class FileUserVoices extends ChangeNotifier implements UserVoices {
  FileUserVoices(this._folder, {DateTime Function()? clock})
    : _clock = clock ?? DateTime.now;

  /// The folder, `voices` in the app's support folder.
  final Future<String> Function() _folder;
  final DateTime Function() _clock;

  static const _voice = '.safetensors';
  static const _name = '.json';
  static const _partial = '.part';

  @override
  Future<List<UserVoice>> list() async {
    final folder = Directory(await _folder());
    if (!await folder.exists()) return const [];
    final voices = <UserVoice>[];
    await for (final entity in folder.list(followLinks: false)) {
      final file = entity.path.substring(entity.path.lastIndexOf('/') + 1);
      if (entity is! File || !file.endsWith(_voice)) continue;
      final id = file.substring(0, file.length - _voice.length);
      if (!isUserVoiceId(id)) continue;
      voices.add(await _readVoice(folder.path, id));
    }
    voices.sort((a, b) {
      final byName = a.name.toLowerCase().compareTo(b.name.toLowerCase());
      return byName != 0 ? byName : a.id.compareTo(b.id);
    });
    return voices;
  }

  Future<UserVoice> _readVoice(String folder, String id) async {
    try {
      final json = jsonDecode(await File('$folder/$id$_name').readAsString());
      final name = json is Map<String, Object?> ? json['name'] : null;
      return UserVoice(
        id: id,
        name: name is String && name.isNotEmpty ? name : id,
        source: json is Map ? VoiceLink.fromRecord(json['source']) : null,
      );
    } on Object {
      return UserVoice(id: id, name: id);
    }
  }

  @override
  Future<String?> path(String id) async => userVoiceFile(await _folder(), id);

  @override
  Future<String> add(
    String name,
    SpeechVoice voice, {
    VoiceLink? source,
  }) async {
    final folder = await _folder();
    await Directory(folder).create(recursive: true);
    final id = await _reserve(folder);
    final file = '$folder/$id$_voice';
    try {
      await _writeName(folder, id, name, source);
      await voice.save('$file$_partial');
      await File('$file$_partial').rename(file);
    } on Object {
      await _deleteIfThere('$file$_partial');
      await _deleteIfThere('$folder/$id$_name');
      rethrow;
    }
    notifyListeners();
    return id;
  }

  /// Claim the staging file before checking the final names. Another save
  /// with the same timestamp must either skip our claim or see our finished file.
  Future<String> _reserve(String folder) async {
    var micros = _clock().microsecondsSinceEpoch;
    while (true) {
      final id = (micros++).toRadixString(36);
      final staging = File('$folder/$id$_voice$_partial');
      try {
        await staging.create(exclusive: true);
      } on PathExistsException {
        continue;
      }
      if (!await File('$folder/$id$_voice').exists() &&
          !await File('$folder/$id$_name').exists()) {
        return id;
      }
      await staging.delete();
    }
  }

  Future<void> _writeName(
    String folder,
    String id,
    String name,
    VoiceLink? source,
  ) async {
    final file = '$folder/$id$_name';
    await File('$file$_partial').writeAsString(
      jsonEncode({
        'name': name,
        if (source != null) 'source': source.localRecord(),
      }),
    );
    await File('$file$_partial').rename(file);
  }

  @override
  Future<void> rename(String id, String name) async {
    final folder = await _folder();
    if (await userVoiceFile(folder, id) == null) return;
    await _writeName(folder, id, name, (await _readVoice(folder, id)).source);
    notifyListeners();
  }

  @override
  Future<void> delete(String id) async {
    if (!isUserVoiceId(id)) return;
    final folder = await _folder();
    // The voice first: without it, a name left behind isn't listed.
    await _deleteIfThere('$folder/$id$_voice');
    await _deleteIfThere('$folder/$id$_name');
    notifyListeners();
  }

  static Future<void> _deleteIfThere(String path) async {
    try {
      await File(path).delete();
    } on PathNotFoundException {
      // Gone already.
    }
  }
}
