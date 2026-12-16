import 'dart:io';

import 'package:flutter/foundation.dart';

/// Drops older builds' pending reports and coverage cache without reading them.
/// Try on every launch so a failed deletion or a backup restore gets another pass.
Future<void> clearLegacyTrafficData(
  Future<Directory> Function() supportDirectory,
) async {
  final Directory support;
  try {
    support = await supportDirectory();
  } on Object catch (error) {
    debugPrint(
      'Traffic cleanup could not find app storage (${error.runtimeType}).',
    );
    return;
  }
  // Both directories belonged exclusively to traffic measurement. Historical
  // traffic downloads live separately in schedule-priors.
  for (final name in const ['trace-uploads', 'trace-coverage']) {
    try {
      await Directory('${support.path}/$name').delete(recursive: true);
    } on PathNotFoundException {
      // A new install or a previous launch already cleaned it up.
    } on FileSystemException catch (error) {
      debugPrint('Could not remove $name (${error.runtimeType}).');
    }
  }
}
