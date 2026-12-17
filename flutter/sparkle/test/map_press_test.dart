import 'package:flutter/gestures.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:sparkle/src/map_press.dart';

void main() {
  const down = Offset(120, 300);
  final near = down + const Offset(kTouchSlop - 1, 0);

  testWidgets('a drifting hold fires once at touch down and consumes the tap', (
    tester,
  ) async {
    final hits = <Offset>[];
    final press = MapPress(down, hits.add);
    await tester.pump(kLongPressTimeout - const Duration(milliseconds: 1));
    expect(hits, isEmpty);
    expect(press.contains(near), isTrue);
    await tester.pump(const Duration(milliseconds: 1));
    expect(hits, [down]);
    await tester.pump(kLongPressTimeout);
    expect(press.lift(near), isFalse);
    expect(hits, [down]);
  });

  testWidgets('lifting early taps, cancellation or leaving slop does neither', (
    tester,
  ) async {
    final hits = <Offset>[];
    expect(MapPress(down, hits.add).lift(near), isTrue);
    final pan = MapPress(down, hits.add);
    expect(pan.contains(down + const Offset(kTouchSlop, 0)), isFalse);
    pan.cancel();
    expect(pan.lift(down), isFalse);
    await tester.pump(kLongPressTimeout);
    expect(hits, isEmpty);
  });

  testWidgets('maps without a long press action still tap on release', (
    tester,
  ) async {
    final press = MapPress(down, null);
    await tester.pump(kLongPressTimeout);
    expect(press.lift(near), isTrue);
  });
}
