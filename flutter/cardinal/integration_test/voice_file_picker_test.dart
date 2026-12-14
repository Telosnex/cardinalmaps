// Android emulator regression for the real DocumentsUI round trip. Enable
// “Don't keep activities” and put a synthetic WAV longer than 8 s in Downloads.
// Launch a profile APK built with -t integration_test/voice_file_picker_test.dart
// and a separate application ID. Cancel the first picker, then select the WAV.
// Wait for Android to destroy MainActivity each time before answering.
import 'package:cardinal/speech/voice_recorder.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();

  testWidgets('audio picker survives the destruction of its calling activity', (
    tester,
  ) async {
    var detached = false;
    final lifecycle = AppLifecycleListener(onDetach: () => detached = true);
    addTearDown(lifecycle.dispose);

    Future<VoiceRecording?> pick(String instruction) async {
      detached = false;
      await tester.pumpWidget(
        Center(child: Text(instruction, textDirection: TextDirection.ltr)),
      );
      debugPrint('Voice picker test: $instruction');
      final clip = await pickVoiceFile().timeout(const Duration(minutes: 2));
      expect(detached, isTrue, reason: 'Enable Don’t keep activities');
      return clip;
    }

    expect(await pick('Cancel the picker'), isNull);
    final clip = await pick('Choose the test WAV');
    expect(clip, isNotNull);
    expect(clip!.duration, defaultMaxRecording);
    expect(clip.samples.any((sample) => sample != 0), isTrue);
    debugPrint('Voice picker test: passed');
  });
}
