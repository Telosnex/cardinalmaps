import 'dart:io';

import 'package:cardinal/store/legacy_traffic.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  late Directory support;

  setUp(() async {
    support = await Directory.systemTemp.createTemp('legacy-traffic-');
    addTearDown(() => support.delete(recursive: true));
  });

  Future<void> clean() => clearLegacyTrafficData(() async => support);

  Future<File> write(String path) async {
    final file = File('${support.path}/$path');
    await file.parent.create(recursive: true);
    return file.writeAsString('fixture');
  }

  test(
    'drops queued and partial reports and the coverage cache only',
    () async {
      await write('trace-uploads/1778000000000-0.json');
      await write('trace-uploads/1778000000001-1.json.part');
      await write('trace-coverage/2026-11-11.json');
      final keep = [
        await write('schedule-priors/priors.sqfs'),
        await write('nav-sessions/developer.nav'),
        await write('trace-uploads-other/unrelated.json'),
        await write('voices/example'),
      ];
      await clean();
      await clean();
      for (final name in ['trace-uploads', 'trace-coverage']) {
        expect(await Directory('${support.path}/$name').exists(), isFalse);
      }
      for (final file in keep) {
        expect(await file.readAsString(), 'fixture');
      }
    },
  );

  test('a new install creates no queue or cache', () async {
    await clean();
    expect(await support.list().toList(), isEmpty);
  });

  test('a missing queue leaves cleanup of the coverage cache intact', () async {
    final cache = await write('trace-coverage/release.json');
    await clean();
    expect(await cache.exists(), isFalse);
  });

  test('a storage failure can be retried on the next launch', () async {
    final report = await write('trace-uploads/1778000000000-0.json');
    await clearLegacyTrafficData(() async => throw const FileSystemException());
    expect(await report.exists(), isTrue);
    await clean();
    expect(await report.exists(), isFalse);
  });

  test(
    'cleanup never follows links to unrelated files or directories',
    () async {
      final keep = await write('schedule-priors/priors.sqfs');
      await Directory('${support.path}/trace-uploads').create();
      await Link('${support.path}/trace-uploads/link').create(keep.path);
      await Link('${support.path}/trace-coverage').create(keep.parent.path);
      await clean();
      expect(await keep.readAsString(), 'fixture');
    },
  );
}
