import 'package:cardinal/speech/navigation_voice_samples.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test(
    'each shuffle uses all 100 lines once, with no repeat between shuffles',
    () {
      expect(navigationVoiceSamples.toSet(), hasLength(100));
      expect(navigationVoiceSamples, hasLength(100));
      String? previous;
      for (var round = 0; round < 2; round++) {
        final lines = List.generate(100, (_) => nextNavigationVoiceSample());
        expect(lines, unorderedEquals(navigationVoiceSamples));
        expect(lines.first, isNot(previous));
        previous = lines.last;
      }
    },
  );
}
