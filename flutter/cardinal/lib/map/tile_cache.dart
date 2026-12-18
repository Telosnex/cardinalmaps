import 'dart:io';

import 'package:flutter/foundation.dart';

/// Keep a reopened renderer out of the previous renderer's SQLite cache,
/// even while the latter finishes closing its WAL files.
Future<String> tileCache(String base, String? basemap) async {
  if (basemap == null) return base;
  final release = File(basemap).parent.uri.pathSegments
      .where((s) => s.isNotEmpty)
      .last;
  final path = '$base-$release';
  // Keep cached tiles and TileJSON on the first launch after upgrading the app,
  // which may be offline.
  final legacy = Directory(base);
  if (await legacy.exists() && !await Directory(path).exists()) {
    try {
      await legacy.rename(path);
    } on FileSystemException catch (e) {
      debugPrint('map: moving legacy tile cache: $e');
    }
  }
  return path;
}

Future<void> purgeTileCaches(Directory cache, String release) async {
  for (final name in ['tiles', 'car-tiles']) {
    for (final suffix in ['', '-$release']) {
      final dir = Directory('${cache.path}/$name$suffix');
      try {
        if (await dir.exists()) await dir.delete(recursive: true);
      } on FileSystemException catch (e) {
        debugPrint('map: removing old tile cache: $e');
      }
    }
  }
}
