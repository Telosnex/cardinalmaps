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
    const map =
        'Map style &copy; Headway authors <a href="https://openmaptiles.org/">'
        '&copy; OpenMapTiles</a> <a href="https://www.openstreetmap.org/copyright">'
        '&copy; OpenStreetMap contributors</a>';
    const imagery =
        'Powered by Esri | Source: Esri, Maxar, Earthstar Geographics, and the GIS '
        'User Community';
    const line = '© OpenStreetMap · Powered by Esri';

    String? summary(List<String> credits) =>
        '<a href="https://www.openstreetmap.org/copyright">&copy; OpenStreetMap</a>'
        ' · ${credits.last}';

    Future<SparkleMapController> show(
      WidgetTester tester, {
      String? Function(List<String>)? summarize,
    }) async {
      final controller = SparkleMapController()
        ..debugSetAttributions([map, imagery]);
      await tester.pumpWidget(_credits(controller, summary: summarize));
      return controller;
    }

    testWidgets('collapse to the ⓘ once the map is touched', (tester) async {
      final controller = await show(tester);
      expect(find.textContaining('OpenMapTiles'), findsOneWidget);
      controller.debugTouch();
      await tester.pumpAndSettle();
      expect(find.textContaining('OpenMapTiles'), findsNothing);
      expect(find.textContaining('Esri'), findsNothing);
      // And the ⓘ opens them again.
      await tester.tap(find.byType(GestureDetector));
      await tester.pumpAndSettle();
      expect(find.textContaining('OpenMapTiles'), findsOneWidget);
    });

    testWidgets('with a summary, collapse to it on one line', (tester) async {
      final controller = await show(tester, summarize: summary);
      controller.debugTouch();
      await tester.pumpAndSettle();
      expect(find.textContaining('OpenMapTiles'), findsNothing);
      final text = tester.widget<Text>(find.textContaining(line));
      expect(text.maxLines, 1);
      expect(text.overflow, TextOverflow.ellipsis);
      // One line: no taller than the ⓘ's row.
      expect(
        tester.getSize(find.byType(SparkleAttribution)).height,
        lessThanOrEqualTo(24),
      );
      // Tapping it opens them all; the next touch collapses them to it again.
      await tester.tap(find.textContaining(line));
      await tester.pumpAndSettle();
      expect(find.textContaining('OpenMapTiles'), findsOneWidget);
      controller.debugTouch();
      await tester.pumpAndSettle();
      expect(find.textContaining(line), findsOneWidget);
      expect(find.textContaining('OpenMapTiles'), findsNothing);
    });

    testWidgets('a summary of nothing collapses to the ⓘ', (tester) async {
      final controller = await show(tester, summarize: (_) => null);
      controller.debugTouch();
      await tester.pumpAndSettle();
      expect(find.textContaining('Esri'), findsNothing);
    });

    testWidgets('a summary given while collapsed shows at once', (
      tester,
    ) async {
      final controller = await show(tester);
      controller.debugTouch();
      await tester.pumpAndSettle();
      await tester.pumpWidget(_credits(controller, summary: summary));
      await tester.pumpAndSettle();
      expect(find.textContaining(line), findsOneWidget);
      expect(find.textContaining('OpenMapTiles'), findsNothing);
    });
  });
}

Widget _credits(
  SparkleMapController controller, {
  String? Function(List<String>)? summary,
}) => Directionality(
  textDirection: TextDirection.ltr,
  child: Align(
    alignment: Alignment.bottomLeft,
    child: SizedBox(
      width: 300,
      child: SparkleAttribution(controller: controller, summary: summary),
    ),
  ),
);
