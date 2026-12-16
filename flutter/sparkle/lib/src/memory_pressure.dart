import 'dart:typed_data';

import 'package:flutter/widgets.dart';

import 'rust/api/map.dart' show TilePrune;

/// One per initialized map. Memory pressure can arrive while drawing is
/// paused, so release Dart's GPU references without scheduling a frame.
class TileCacheObserver with WidgetsBindingObserver {
  TileCacheObserver({
    required this.prune,
    required this.release,
    required this.report,
  }) {
    WidgetsBinding.instance.addObserver(this);
  }

  final TilePrune Function() prune;
  final void Function(Uint32List) release;
  final void Function(int tiles, int estimatedBytes) report;

  @override
  void didHaveMemoryPressure() {
    final result = prune();
    release(result.freed);
    report(result.tiles, result.estimatedBytes.toInt());
  }

  void dispose() => WidgetsBinding.instance.removeObserver(this);
}
