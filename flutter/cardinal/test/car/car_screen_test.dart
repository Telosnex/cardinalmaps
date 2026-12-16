import 'package:cardinal/car/car_screen.dart';
import 'package:cardinal/navigation/speed_limit.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  testWidgets('CarPlay reports a setup failure once without map details', (
    tester,
  ) async {
    debugDefaultTargetPlatformOverride = TargetPlatform.iOS;
    const channel = MethodChannel('cardinal/car/screen');
    final messenger = tester.binding.defaultBinaryMessenger;
    final events = <Object?>[];
    messenger.setMockMethodCallHandler(channel, (call) async {
      if (call.method == 'mapEvent') events.add(call.arguments);
      return null;
    });
    try {
      await tester.pumpWidget(const CarScreen());
      await messenger.handlePlatformMessage(
        channel.name,
        const StandardMethodCodec().encodeMethodCall(
          const MethodCall('map', {'support': '/private'}),
        ),
        (_) {},
      );
      await tester.pumpAndSettle();
      tester.element(find.byType(CarScreen)).markNeedsBuild();
      await tester.pump();
      expect(events, ['setup-failed']);
    } finally {
      messenger.setMockMethodCallHandler(channel, null);
      debugDefaultTargetPlatformOverride = null;
    }
  });

  testWidgets(
    'CarPlay switches from free drive to trip limits and clears stale signs',
    (tester) async {
      debugDefaultTargetPlatformOverride = TargetPlatform.iOS;
      try {
        await tester.pumpWidget(const CarScreen());
        Future<void> send(String method, Map<String, Object?>? data) async {
          await tester.binding.defaultBinaryMessenger.handlePlatformMessage(
            'cardinal/car/screen',
            const StandardMethodCodec().encodeMethodCall(
              MethodCall(method, data),
            ),
            (_) {},
          );
          await tester.pump();
        }

        const here = {
          'lat': 42.5,
          'lng': 1.52,
          'speedLimit': {'sign': 'mutcd', 'unit': 'milesPerHour', 'value': 35},
        };
        await send('here', here);
        expect(find.text('35'), findsOneWidget);
        await send('trip', {
          'speedLimit': {
            'sign': 'vienna',
            'unit': 'kilometersPerHour',
            'value': 80,
          },
        });
        await send('here', null);
        expect(find.text('80'), findsOneWidget);
        await send('trip', null);
        expect(find.byType(SpeedLimitSignView), findsNothing);
        await send('here', here);
        await send('here', {'lat': 42.51, 'lng': 1.53});
        expect(find.byType(SpeedLimitSignView), findsNothing);
      } finally {
        debugDefaultTargetPlatformOverride = null;
      }
    },
  );
}
