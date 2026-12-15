import 'package:cardinal/speech/speech_engine.dart';
import 'package:cardinal/speech/voice_share.dart';
import 'package:cardinal/speech/user_voices.dart';
import 'package:flutter/foundation.dart';

/// The user's voices in memory, for widget tests, which can't wait on files: each at
/// `/support/voices/<id>.safetensors`, listed by name as [FileUserVoices] lists them.
class FakeUserVoices extends ChangeNotifier implements UserVoices {
  FakeUserVoices([Map<String, String> names = const {}]) {
    _names.addAll(names);
  }

  /// Names by ID.
  final _names = <String, String>{};

  /// IDs deleted, in order.
  final deleted = <String>[];

  int _added = 0;

  @override
  Future<List<UserVoice>> list() async {
    final voices = [
      for (final MapEntry(key: id, value: name) in _names.entries)
        UserVoice(id: id, name: name),
    ];
    voices.sort((a, b) {
      final byName = a.name.toLowerCase().compareTo(b.name.toLowerCase());
      return byName != 0 ? byName : a.id.compareTo(b.id);
    });
    return voices;
  }

  @override
  Future<String?> path(String id) async =>
      _names.containsKey(id) ? '/support/voices/$id.safetensors' : null;

  @override
  Future<String> add(
    String name,
    SpeechVoice voice, {
    VoiceLink? source,
  }) async {
    final id = 'added${++_added}';
    _names[id] = name;
    notifyListeners();
    return id;
  }

  Future<void>? beforeRename;

  @override
  Future<void> rename(String id, String name) async {
    if (beforeRename case final delay?) await delay;
    if (!_names.containsKey(id)) return;
    _names[id] = name;
    notifyListeners();
  }

  @override
  Future<void> delete(String id) async {
    if (_names.remove(id) == null) return;
    deleted.add(id);
    notifyListeners();
  }
}
