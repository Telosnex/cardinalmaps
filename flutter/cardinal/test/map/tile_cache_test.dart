import 'dart:io';

import 'package:cardinal/map/tile_cache.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test(
    'keeps cached TileJSON on upgrade and purges only the previous map caches',
    () async {
      final root = await Directory.systemTemp.createTemp('cardinal-tiles');
      addTearDown(() => root.delete(recursive: true));
      const old = '2026-11-11.2';
      const next = '2026-11-12';
      for (final name in ['tiles', 'car-tiles']) {
        final base = '${root.path}/$name';
        await File('$base/tiles.sqlite').create(recursive: true);
        final previous = await tileCache(base, '/map/$old/basemap.mbtiles');
        expect(File('$previous/tiles.sqlite').existsSync(), isTrue);
        final path = await tileCache(base, '/map/$next/basemap.mbtiles');
        expect(path, isNot(previous));
        await File('$path/tiles.sqlite').create(recursive: true);
      }
      await purgeTileCaches(root, old);
      expect(
        root.listSync().map((f) => f.path),
        unorderedEquals([
          '${root.path}/tiles-$next',
          '${root.path}/car-tiles-$next',
        ]),
      );
    },
  );
}
