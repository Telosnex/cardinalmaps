import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';
import 'package:sparkle/src/memory_pressure.dart';
import 'package:sparkle/src/rust/api/map.dart' show TilePrune;

void main() {
  testWidgets('each live map releases and reports every trim without a frame', (
    tester,
  ) async {
    final reports = <(String, int, int)>[];
    final freed = <int>[];
    TileCacheObserver observe(String name, int id) {
      var cached = true;
      return TileCacheObserver(
        prune: () {
          final result = TilePrune(
            tiles: cached ? 1 : 0,
            estimatedBytes: BigInt.from(cached ? 1024 : 0),
            freed: Uint32List.fromList([if (cached) id]),
          );
          cached = false;
          return result;
        },
        release: freed.addAll,
        report: (tiles, bytes) => reports.add((name, tiles, bytes)),
      );
    }

    final phone = observe('phone', 1);
    final car = observe('car', 2);
    tester.binding.handleMemoryPressure();
    car.dispose();
    tester.binding.handleMemoryPressure();
    phone.dispose();
    tester.binding.handleMemoryPressure();
    expect(freed, [1, 2]);
    expect(reports, [('phone', 1, 1024), ('car', 1, 1024), ('phone', 0, 0)]);
  });
}
