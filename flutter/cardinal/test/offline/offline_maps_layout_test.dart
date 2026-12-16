import 'dart:io';

import 'package:cardinal/offline/downloads/database.dart';
import 'package:cardinal/ui/adaptive.dart';
import 'package:flutter/rendering.dart' show RenderParagraph;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

import '../fakes/fake_app.dart';
import '../fakes/fake_downloads.dart';
import '../screenshots/render.dart' show materialFonts;

void main() {
  // Measure word wrapping with the SDK's body font instead of square glyphs.
  setUpAll(() async {
    final bytes = File('$materialFonts/Roboto-Regular.ttf').readAsBytesSync();
    for (final family in [
      'Roboto',
      'CupertinoSystemText',
      'CupertinoSystemDisplay',
    ]) {
      final loader = FontLoader(family)
        ..addFont(Future.value(ByteData.sublistView(bytes)));
      await loader.load();
    }
  });

  void checkText(WidgetTester tester, String text, double width) {
    final finder = find.text(text);
    final paragraph = tester.renderObject<RenderParagraph>(finder);
    final box = tester.getRect(finder);
    expect(box.left, greaterThanOrEqualTo(0), reason: text);
    expect(box.right, lessThanOrEqualTo(width), reason: text);
    expect(paragraph.didExceedMaxLines, isFalse, reason: text);
    for (final word in RegExp(r'\S+').allMatches(text)) {
      final boxes = paragraph.getBoxesForSelection(
        TextSelection(baseOffset: word.start, extentOffset: word.end),
      );
      expect(
        boxes.map((box) => box.top).toSet(),
        hasLength(1),
        reason: 'Split "${word.group(0)}" in "$text"',
      );
    }
  }

  Future<void> checkAction(
    WidgetTester tester,
    String label,
    double width,
  ) async {
    checkText(tester, label, width);
    final button = find.widgetWithText(AppButton, label);
    await tester.ensureVisible(button);
    await tester.pumpAndSettle();
    expect(button.hitTestable(), findsOneWidget, reason: label);
    expect(
      tester.getSemantics(find.text(label)),
      isSemantics(hasTapAction: true, isButton: true),
    );
  }

  for (final platform in [TargetPlatform.iOS, TargetPlatform.android]) {
    for (final width in [320.0, 390.0]) {
      for (final scale in [1.0, 2.4, 3.1]) {
        testWidgets('Offline maps at ${width}px and ${scale}x', (tester) async {
          tester.platformDispatcher.textScaleFactorTestValue = scale;
          addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
          final downloads = FakeOfflineDownloads();
          await pumpFakeApp(
            tester,
            location: '/offline',
            downloads: Future.value(downloads),
            platform: platform,
            size: Size(width, width == 320 ? 800 : 844),
          );
          final ios = platform == TargetPlatform.iOS;
          final padding = FakeViewPadding(
            top: ios ? 94 : 48,
            bottom: ios ? 68 : 48,
          );
          tester.view
            ..padding = padding
            ..viewPadding = padding;
          await tester.pumpAndSettle();
          checkText(tester, 'Offline maps', width);
          await checkAction(tester, 'Download an area', width);
          final area = fakeRegion(1, name: 'Seattle');
          downloads.emit([area]);
          await tester.pumpAndSettle();
          checkText(tester, 'Offline maps', width);
          await checkAction(tester, 'Download an area', width);
          checkText(tester, 'Seattle', width);
          checkText(tester, 'Offline search', width);
          checkText(tester, 'One-time download', width);
          await checkAction(tester, 'Download', width);
          downloads.onPlanModels = (_) async => null;
          await tester.tap(find.text('Download'));
          await tester.pumpAndSettle();
          expect(downloads.plannedModels, hasLength(1));
          // Let the simulated server error's transient message clear.
          await tester.pump(const Duration(seconds: 3));
          await tester.pumpAndSettle();
          downloads.emit([
            area,
            fakeRegion(
              2,
              kind: RegionKind.geocoderModels,
              state: RegionState.failed,
            ),
          ]);
          await tester.pumpAndSettle();
          checkText(tester, 'Offline search', width);
          checkText(tester, 'Download failed', width);
          await checkAction(tester, 'Retry', width);
          await tester.tap(find.text('Retry'));
          await tester.pumpAndSettle();
          expect(downloads.retried, [2]);

          downloads.emit([
            fakeRegion(1, name: 'Seattle', state: RegionState.failed),
            fakeRegion(2, kind: RegionKind.geocoderModels),
          ]);
          await tester.pumpAndSettle();
          checkText(tester, 'Seattle', width);
          checkText(tester, 'Download failed', width);
          await checkAction(tester, 'Retry', width);
          await tester.tap(find.text('Retry'));
          await tester.pumpAndSettle();
          expect(downloads.retried, [2, 1]);

          if (ios) {
            await tester.ensureVisible(find.text('Seattle'));
            await tester.pumpAndSettle();
            await tester.drag(find.text('Seattle'), const Offset(-300, 0));
          } else {
            final more = find.byTooltip('More');
            await tester.ensureVisible(more);
            await tester.pumpAndSettle();
            await tester.tap(more);
            await tester.pumpAndSettle();
            await tester.tap(find.text('Delete'));
          }
          await tester.pumpAndSettle();
          expect(find.text('Delete “Seattle”?'), findsOneWidget);
          await tester.tap(find.text('Cancel'));
          await tester.pumpAndSettle();
          expect(downloads.deleted, isEmpty);
          expect(find.text('Seattle'), findsOneWidget);
        }, variant: TargetPlatformVariant.only(platform));
      }
    }
  }
}
