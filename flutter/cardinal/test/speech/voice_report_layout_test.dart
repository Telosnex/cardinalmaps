import 'dart:io';

import 'package:cardinal/offline/offline_mode.dart';
import 'package:cardinal/speech/voice_moderation.dart';
import 'package:cardinal/speech/voice_share.dart';
import 'package:cardinal/ui/theme.dart';
import 'package:flutter/rendering.dart' show RenderParagraph;
import 'package:flutter/services.dart' show ByteData, FontLoader;
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../screenshots/render.dart' show materialFonts;

const _details = 'Additional information (optional)';
const _send = 'Send report and key';

Future<void> _open(WidgetTester tester, Size size, double scale) async {
  tester.view
    ..physicalSize = size
    ..devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  tester.platformDispatcher.textScaleFactorTestValue = scale;
  addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);

  // Collect the dialog result locally. Keep reporting offline in these tests.
  final link = VoiceLink.parse(
    Uri.parse('https://cardinal.place/voice/${'a' * 32}#${'A' * 43}'),
  )!;
  await tester.pumpWidget(
    OfflineModeScope(
      mode: OfflineMode.fixed(true),
      child: MaterialApp(
        theme: appTheme(Brightness.light),
        home: Scaffold(
          body: Builder(
            builder: (context) => TextButton(
              onPressed: () => moderateVoice(context, link, report: true),
              child: const Text('Open'),
            ),
          ),
        ),
      ),
    ),
  );
  await tester.tap(find.text('Open'));
  await tester.pumpAndSettle();
}

Future<void> _selectReason(WidgetTester tester) async {
  final reason = find.text('Shared without my permission');
  await tester.ensureVisible(reason);
  await tester.pumpAndSettle();
  expect(
    tester.renderObject<RenderParagraph>(reason).didExceedMaxLines,
    isFalse,
  );
  final picker = tester.getRect(find.byType(DropdownButtonFormField<String>));
  expect(tester.getBottomRight(reason).dy, lessThanOrEqualTo(picker.bottom));
  await tester.tap(reason);
  await tester.pumpAndSettle();
  final choice = find.text('Offensive content');
  await tester.scrollUntilVisible(
    choice,
    100,
    scrollable: find.byType(Scrollable).last,
  );
  await tester.pumpAndSettle();
  await tester.tap(choice);
  await tester.pumpAndSettle();
  expect(find.text('Offensive content'), findsOneWidget);
}

Future<Rect> _enterDetails(
  WidgetTester tester,
  double keyboard,
  String details,
) async {
  final field = find.byType(TextField);
  await tester.ensureVisible(field);
  await tester.pumpAndSettle();
  expect(
    tester.renderObject<RenderParagraph>(find.text(_details)).didExceedMaxLines,
    isFalse,
  );
  await tester.tap(field);
  tester.view.viewInsets = FakeViewPadding(bottom: keyboard);
  await tester.pumpAndSettle();
  final visible = tester.getRect(find.byType(SingleChildScrollView));
  for (final text in ['E', details]) {
    tester.testTextInput.enterText(text);
    await tester.pumpAndSettle();

    final editable = tester
        .state<EditableTextState>(find.byType(EditableText))
        .renderEditable;
    final caret = editable
        .getLocalRectForCaret(TextPosition(offset: text.length))
        .shift(editable.localToGlobal(Offset.zero));
    expect(visible.top, lessThanOrEqualTo(caret.top));
    expect(visible.bottom, greaterThanOrEqualTo(caret.bottom));
  }
  expect(tester.getSemantics(field).label, contains(_details));
  return visible;
}

// Each line must stay on the button's colored surface, even near its corners.
void _checkButton(WidgetTester tester) {
  final material = find.descendant(
    of: find.byType(FilledButton),
    matching: find.byType(Material),
  );
  final surface = tester
      .widget<Material>(material)
      .shape!
      .getOuterPath(tester.getRect(material));
  final text = tester.renderObject<RenderParagraph>(find.text(_send));
  expect(text.didExceedMaxLines, isFalse);
  for (final box in text.getBoxesForSelection(
    TextSelection(baseOffset: 0, extentOffset: _send.length),
  )) {
    final rect = box.toRect().shift(text.localToGlobal(Offset.zero));
    for (final corner in [
      rect.topLeft,
      rect.topRight,
      rect.bottomLeft,
      rect.bottomRight,
    ]) {
      expect(
        surface.contains(corner),
        isTrue,
        reason: 'Send label outside the button at $corner',
      );
    }
  }
}

void main() {
  // Use the SDK font in place of Flutter's square test glyphs and the iOS system font.
  setUpAll(() async {
    for (final family in [
      'Roboto',
      'CupertinoSystemText',
      'CupertinoSystemDisplay',
    ]) {
      final loader = FontLoader(family);
      for (final weight in ['Regular', 'Medium', 'Bold']) {
        final bytes = File('$materialFonts/Roboto-$weight.ttf')
            .readAsBytesSync();
        loader.addFont(Future.value(ByteData.sublistView(bytes)));
      }
      await loader.load();
    }
  });

  for (final (size, keyboard, scale) in [
    (const Size(568, 320), 174.0, 53 / 17),
    (const Size(667, 375), 174.0, 53 / 17),
    (const Size(320, 568), 260.0, 53 / 17),
    (const Size(390, 844), 336.0, 53 / 17),
    (const Size(390, 844), 336.0, 40 / 17),
    (const Size(390, 844), 336.0, 1.0),
  ]) {
    for (final action in ['Cancel', _send]) {
      testWidgets(
        '$action at $size and text scale $scale',
        (tester) async {
          await _open(tester, size, scale);
          expect(find.textContaining('moderators can hear it'), findsOneWidget);

          await _selectReason(tester);
          final details = action == _send
              ? 'Example input for this report. ' * 10
              : 'Example';
          final visible = await _enterDetails(tester, keyboard, details);
          expect(visible.bottom, lessThanOrEqualTo(size.height - keyboard));

          // Swipe over the text field while it has focus. Even with a long
          // message, vertical gestures must reach the actions below it.
          final button = find.text(action);
          for (var i = 0; i < 12; ++i) {
            if (tester.getBottomRight(button).dy <= visible.bottom) break;
            await tester.dragFrom(
              visible.center,
              Offset(0, -visible.height * .4),
            );
            await tester.pumpAndSettle();
          }
          expect(button.hitTestable(), findsOneWidget);
          expect(
            tester.getTopLeft(button).dy,
            greaterThanOrEqualTo(visible.top),
          );
          expect(
            tester.getBottomRight(button).dy,
            lessThanOrEqualTo(visible.bottom),
          );
          if (action == _send) _checkButton(tester);
          final result = ModalRoute.of(tester.element(button))!.popped;
          await tester.tap(button);
          await tester.pumpAndSettle();
          expect(
            await result,
            action == _send ? (reason: 'offensive', details: details) : null,
          );
        },
        variant: const TargetPlatformVariant({
          TargetPlatform.iOS,
          TargetPlatform.android,
        }),
      );
    }
  }
}
