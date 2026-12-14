import 'package:flutter/gestures.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../fakes/fake_app.dart';
import '../fakes/fake_map.dart';

/// The headway style's credits, as the map gives them.
const styleCredits =
    '<a href="https://github.com/headwaymaps/headway">Map style &copy; Headway '
    'authors</a> <a href="https://openmaptiles.org/">&copy; OpenMapTiles</a> '
    '<a href="https://www.openstreetmap.org/copyright">&copy; OpenStreetMap '
    'contributors</a>';

/// The credits' text as shown.
String shownCredits(WidgetTester tester) => tester
    .widget<RichText>(
      find.byWidgetPredicate(
        (w) => w is RichText && w.text.toPlainText().contains('OpenMapTiles'),
      ),
    )
    .text
    .toPlainText();

void main() {
  for (final platform in [TargetPlatform.android, TargetPlatform.iOS]) {
    testWidgets('${platform.name}: ODOT is credited after the style, linked', (
      tester,
    ) async {
      final map = FakeMap()..attributions.value = [styleCredits];
      await pumpFakeApp(
        tester,
        map: map,
        attribution: true,
        platform: platform,
      );
      expect(
        shownCredits(tester),
        'Map style © Headway authors © OpenMapTiles © OpenStreetMap '
        'contributors · Traffic data courtesy of ODOT',
      );
      TextSpan? odot;
      tester
          .widget<RichText>(
            find.byWidgetPredicate(
              (w) => w is RichText && w.text.toPlainText().contains('ODOT'),
            ),
          )
          .text
          .visitChildren((s) {
            if (s is TextSpan && s.text == 'Traffic data courtesy of ODOT') {
              odot = s;
            }
            return true;
          });
      expect(odot!.recognizer, isA<TapGestureRecognizer>());
    });
  }

  testWidgets('credits move clear of search when the iPhone Duo unfolds', (
    tester,
  ) async {
    await pumpFakeApp(
      tester,
      map: FakeMap()..attributions.value = [styleCredits],
      attribution: true,
      platform: TargetPlatform.iOS,
      size: const Size(466, 678),
    );
    final credits = find.textContaining('ODOT', findRichText: true);
    final search = find.byType(EditableText);
    expect(
      tester.getBottomLeft(credits).dy,
      lessThan(tester.getTopLeft(search).dy),
    );

    tester.view.physicalSize =
        const Size(951, 669) * tester.view.devicePixelRatio;
    await tester.pumpAndSettle();
    expect(
      tester.getTopLeft(credits).dx,
      greaterThan(tester.getTopRight(search).dx),
    );
  });

  testWidgets('without style credits, nothing is shown', (tester) async {
    await pumpFakeApp(tester, attribution: true);
    expect(find.textContaining('ODOT', findRichText: true), findsNothing);
  });
}
