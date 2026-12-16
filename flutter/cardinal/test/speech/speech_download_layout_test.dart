import 'dart:io';

import 'package:cardinal/offline/format.dart';
import 'package:cardinal/offline/offline_mode.dart';
import 'package:cardinal/speech/speech_download.dart';
import 'package:flutter/foundation.dart' show defaultTargetPlatform;
import 'package:flutter/rendering.dart' show RenderParagraph;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

import '../fakes/fake_app.dart';
import '../fakes/fake_downloads.dart';
import '../screenshots/render.dart' show materialFonts;

void main() {
  // Use the SDK font instead of the test font's full-width boxes. It also
  // stands in for the iOS system face on hosts without it.
  setUpAll(() async {
    final font = File('$materialFonts/Roboto-Regular.ttf').readAsBytesSync();
    for (final family in ['Roboto', 'CupertinoSystemText']) {
      final loader = FontLoader(family)
        ..addFont(Future.value(ByteData.sublistView(font)));
      await loader.load();
    }
  });

  // pumpFakeApp uses two physical pixels per logical pixel.
  for (final (size, insets) in [
    (
      const Size(844, 390),
      const FakeViewPadding(left: 94, right: 94, bottom: 42),
    ),
    (const Size(320, 568), const FakeViewPadding(top: 48, bottom: 48)),
  ]) {
    for (final large in [false, true]) {
      for (final action in ['Download', 'Not now']) {
        testWidgets(
          'speech offer at $size, large text $large, allows $action',
          (tester) async {
            tester.platformDispatcher.textScaleFactorTestValue = large
                ? 53 / 17
                : 1;
            addTearDown(
              tester.platformDispatcher.clearTextScaleFactorTestValue,
            );
            final downloads = FakeOfflineDownloads();
            final store = fakeStore();
            await pumpFakeApp(
              tester,
              store: store,
              downloads: Future.value(downloads),
              offlineMode: OfflineMode.fixed(false),
              offerSpeech: true,
              size: size,
              platform: defaultTargetPlatform,
            );
            tester.view
              ..padding = insets
              ..viewPadding = insets;
            await tester.pumpAndSettle();
            final sheet = find.byType(SpeechDownloadSheet);
            final message = find.textContaining('needs to download');
            final amount = find.text(formatBytes(fakeSpeechPlan().bytes));
            final download = find.text('Download');
            final decline = find.text('Not now');
            expect(
              tester.getTopLeft(message).dy,
              greaterThanOrEqualTo(insets.top / 2),
            );
            final bottom = size.height - insets.bottom / 2;
            if (large) {
              // Swipe the sheet until both actions are on screen.
              for (var i = 0; i < 4; ++i) {
                if (tester.getBottomRight(decline).dy <= bottom) break;
                await tester.drag(sheet, Offset(0, -size.height / 3));
                await tester.pumpAndSettle();
              }
            }
            for (final label in [message, amount, download, decline]) {
              expect(
                tester.renderObject<RenderParagraph>(label).didExceedMaxLines,
                isFalse,
              );
            }
            for (final label in [amount, download, decline]) {
              expect(label.hitTestable(), findsOneWidget);
            }
            expect(
              tester.getBottomRight(decline).dy,
              lessThanOrEqualTo(bottom),
            );
            expect(downloads.startedSpeech, isEmpty);
            expect(await store.settings.get(speechDownloadOffered), isFalse);
            await tester.tap(find.text(action));
            await tester.pumpAndSettle();
            expect(sheet, findsNothing);
            expect(
              downloads.startedSpeech,
              hasLength(action == 'Download' ? 1 : 0),
            );
            expect(await store.settings.get(speechDownloadOffered), isTrue);
          },
          variant: const TargetPlatformVariant({
            TargetPlatform.iOS,
            TargetPlatform.android,
          }),
        );
      }
    }
  }
}
