import 'dart:io';

import 'package:cardinal/speech/speech_engine.dart';
import 'package:cardinal/speech/user_voices.dart';
import 'package:cardinal/speech/voice_share.dart';
import 'package:flutter_test/flutter_test.dart';

/// A voice that saves [bytes], or fails to.
class _Voice implements SpeechVoice {
  _Voice([this.bytes = const [1, 2, 3]]);

  final List<int> bytes;
  bool fails = false;

  @override
  Future<void> save(String path) async {
    if (fails) {
      throw const SpeechError(kind: SpeechErrorKind.io, message: 'disk full');
    }
    await File(path).writeAsBytes(bytes);
  }

  @override
  void dispose() {}
}

void main() {
  late Directory dir;
  late String folder;
  late DateTime now;
  late FileUserVoices voices;
  late int changes;

  setUp(() {
    dir = Directory.systemTemp.createTempSync('user-voices');
    // Made by the first voice added.
    folder = '${dir.path}/voices';
    now = DateTime.utc(2026, 12, 12, 9);
    voices = FileUserVoices(() async => folder, clock: () => now);
    changes = 0;
    voices.addListener(() => changes++);
  });
  tearDown(() => dir.deleteSync(recursive: true));

  test(
    'installed reporting key survives rename and disappears on delete',
    () async {
      final link = VoiceLink.parse(
        Uri.parse('https://cardinal.place/voice/${'a' * 32}#${'B' * 42}A'),
      )!;
      final id = await voices.add('Local', _Voice(), source: link);
      await voices.rename(id, 'Renamed');
      final item = (await voices.list()).single;
      expect(item.source!.localRecord(), link.localRecord());
      expect(item.toString(), isNot(contains('B' * 42)));
      await voices.delete(id);
      expect(Directory(folder).listSync(), isEmpty);
    },
  );

  test('with no folder yet, there are none', () async {
    expect(await voices.list(), isEmpty);
  });

  test('a voice added is saved with its name, and listed by name', () async {
    final mum = await voices.add('mum', _Voice([7]));
    now = now.add(const Duration(seconds: 1));
    final dad = await voices.add('Dad', _Voice());
    expect(changes, 2);
    expect(await voices.list(), [
      UserVoice(id: dad, name: 'Dad'),
      UserVoice(id: mum, name: 'mum'),
    ]);
    expect(await voices.path(mum), '$folder/$mum.safetensors');
    expect(File('$folder/$mum.safetensors').readAsBytesSync(), [7]);
    // Nothing half written is left.
    expect(
      Directory(folder).listSync().map((e) => e.path.split('/').last),
      unorderedEquals([
        '$mum.safetensors',
        '$mum.json',
        '$dad.safetensors',
        '$dad.json',
      ]),
    );
  });

  test('two voices added at the same moment get IDs of their own', () async {
    final a = await voices.add('A', _Voice());
    final b = await voices.add('B', _Voice());
    expect(a, isNot(b));
    expect(await voices.list(), hasLength(2));
  });

  test('concurrent saves keep each name with its own voice', () async {
    final ids = await Future.wait([
      for (var i = 0; i < 8; i++) voices.add('Voice $i', _Voice([i])),
    ]);
    expect(ids.toSet(), hasLength(8));
    final saved = await voices.list();
    for (var i = 0; i < ids.length; i++) {
      expect(saved[i], UserVoice(id: ids[i], name: 'Voice $i'));
      expect(await File((await voices.path(ids[i]))!).readAsBytes(), [i]);
    }
    expect(Directory(folder).listSync(), hasLength(16));
  });

  test('IDs are plain names', () async {
    final id = await voices.add('Me', _Voice());
    expect(id, matches(RegExp(r'^[a-z0-9]+$')));
  });

  test('a voice that fails to save leaves nothing behind', () async {
    final voice = _Voice()..fails = true;
    await expectLater(voices.add('Me', voice), throwsA(isA<SpeechError>()));
    expect(await voices.list(), isEmpty);
    expect(Directory(folder).listSync(), isEmpty);
    expect(changes, 0);
  });

  test('renaming changes its name, and nothing else', () async {
    final id = await voices.add('Me', _Voice());
    await voices.rename(id, 'Me, slowly');
    expect(await voices.list(), [UserVoice(id: id, name: 'Me, slowly')]);
    expect(changes, 2);
    await voices.rename('gone', 'Nobody');
    expect(await voices.list(), hasLength(1));
    expect(changes, 2);
  });

  test('deleting takes the voice and its name', () async {
    final id = await voices.add('Me', _Voice());
    await voices.delete(id);
    expect(await voices.list(), isEmpty);
    expect(await voices.path(id), isNull);
    expect(Directory(folder).listSync(), isEmpty);
    expect(changes, 2);
    // Gone already, or never a voice's: nothing happens.
    await voices.delete(id);
    await voices.delete('../voices');
  });

  test('a voice whose name is missing or unreadable is named by its ID, and '
      'anything else in the folder is passed over', () async {
    Directory(folder).createSync();
    File('$folder/plain.safetensors').writeAsBytesSync([0]);
    File('$folder/broken.safetensors').writeAsBytesSync([0]);
    File('$folder/broken.json').writeAsStringSync('{"name": ');
    File('$folder/half.safetensors.part').writeAsBytesSync([0]);
    File('$folder/orphan.json').writeAsStringSync('{"name": "Orphan"}');
    File('$folder/.hidden.safetensors').writeAsBytesSync([0]);
    expect(await voices.list(), const [
      UserVoice(id: 'broken', name: 'broken'),
      UserVoice(id: 'plain', name: 'plain'),
    ]);
  });
}
