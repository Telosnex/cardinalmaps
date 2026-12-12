import 'package:cardinal/store/store.dart';

/// In-memory settings with controllable read and write failures.
class VoiceSettings implements SettingsStore {
  final _base = SettingsStore.inMemory();
  Future<void>? Function(String key)? beforeRead;
  Future<void>? Function(String key)? beforeWrite;

  @override
  Future<T> get<T>(Setting<T> setting) async {
    if (beforeRead?.call(setting.key) case final delay?) await delay;
    return _base.get(setting);
  }

  @override
  Future<void> set<T>(Setting<T> setting, T value) async {
    if (beforeWrite?.call(setting.key) case final delay?) await delay;
    await _base.set(setting, value);
  }

  @override
  Stream<T> watch<T>(Setting<T> setting) => _base.watch(setting);
}
