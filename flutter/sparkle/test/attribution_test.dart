import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:sparkle/sparkle.dart';

void main() {
  test('plain text, with entities', () {
    expect(parseAttribution('  © OpenStreetMap &amp; friends &copy; &#169; '), [
      const AttributionSpan('© OpenStreetMap & friends © ©'),
    ]);
  });

  test("a TileJSON's plain credit is kept as given, separators and all", () {
    // The premium relay's, from Esri.
    const esri =
        'Powered by Esri | Source: Esri, Maxar, Earthstar Geographics, and the GIS User Community';
    expect(parseAttribution(esri), [const AttributionSpan(esri)]);
  });

  test('links among text', () {
    expect(
      parseAttribution(
        '<a href="https://openmaptiles.org/">&copy; OpenMapTiles</a> '
        "<A HREF='https://www.openstreetmap.org/copyright' target=_blank>"
        '&copy; OpenStreetMap contributors</A>',
      ),
      [
        AttributionSpan(
          '© OpenMapTiles',
          link: Uri.parse('https://openmaptiles.org/'),
        ),
        const AttributionSpan(' '),
        AttributionSpan(
          '© OpenStreetMap contributors',
          link: Uri.parse('https://www.openstreetmap.org/copyright'),
        ),
      ],
    );
  });

  test('other tags dropped, whitespace collapsed', () {
    expect(parseAttribution('<b>Map</b>\n  data <span>here</span>'), [
      const AttributionSpan('Map data here'),
    ]);
  });

  test('a link without a URL is plain text', () {
    expect(parseAttribution('a <a href="nowhere">b</a> <a>c</a>'), [
      const AttributionSpan('a b c'),
    ]);
  });

  test('unknown entities are left alone', () {
    expect(parseAttribution('x &bogus; &#xZZ;'), [
      const AttributionSpan('x &bogus; &#xZZ;'),
    ]);
  });

  group('the credits', () {
    const credit = 'Powered by Esri | Source: Esri';

    Future<SparkleMapController> show(
      WidgetTester tester, {
      required bool pinned,
    }) async {
      final controller = SparkleMapController()..debugSetAttributions([credit]);
      await tester.pumpWidget(_credits(controller, pinned: pinned));
      return controller;
    }

    testWidgets('collapse once the map is touched', (tester) async {
      final controller = await show(tester, pinned: false);
      expect(find.text(credit), findsOneWidget);
      controller.debugTouch();
      await tester.pumpAndSettle();
      expect(find.text(credit), findsNothing);
      // And the ⓘ opens them again.
      await tester.tap(find.byType(GestureDetector));
      await tester.pumpAndSettle();
      expect(find.text(credit), findsOneWidget);
    });

    testWidgets('pinned, stay open through touches and taps on the ⓘ', (
      tester,
    ) async {
      final controller = await show(tester, pinned: true);
      final size = tester.getSize(find.byType(SparkleAttribution));
      controller.debugTouch();
      await tester.pumpAndSettle();
      expect(find.text(credit), findsOneWidget);
      await tester.tap(find.byType(GestureDetector), warnIfMissed: false);
      await tester.pumpAndSettle();
      expect(find.text(credit), findsOneWidget);
      // Nothing moved.
      expect(tester.getSize(find.byType(SparkleAttribution)), size);
    });

    testWidgets('open again when they become pinned', (tester) async {
      final controller = await show(tester, pinned: false);
      controller.debugTouch();
      await tester.pumpAndSettle();
      expect(find.text(credit), findsNothing);
      await tester.pumpWidget(_credits(controller, pinned: true));
      await tester.pumpAndSettle();
      expect(find.text(credit), findsOneWidget);
    });
  });
}

Widget _credits(SparkleMapController controller, {required bool pinned}) =>
    Directionality(
      textDirection: TextDirection.ltr,
      child: Align(
        alignment: Alignment.bottomLeft,
        child: SizedBox(
          width: 300,
          child: SparkleAttribution(controller: controller, pinned: pinned),
        ),
      ),
    );
