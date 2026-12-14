import 'package:cardinal/map/compass.dart';
import 'package:cardinal/map/layers.dart';
import 'package:cardinal/map/location.dart';
import 'package:flutter/services.dart' show MethodChannel;
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:sparkle/sparkle.dart' show CameraState;

import '../fakes/fake_app.dart';
import '../fakes/fake_map.dart';

void main() {
  testWidgets('map buttons use the edge only below the iOS status bar', (
    tester,
  ) async {
    const channel = MethodChannel('cardinal/display');
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(channel, (
      call,
    ) async {
      expect(call.method, 'occlusions');
      final width =
          tester.view.physicalSize.width / tester.view.devicePixelRatio;
      return [
        [width - 96, 0.0, width, 180.0],
      ];
    });
    await pumpFakeApp(
      tester,
      map: FakeMap()
        ..cameraState = CameraState(
          lng: 0,
          lat: 0,
          zoom: 12,
          bearing: 45,
          pitch: 0,
        ),
      mapButtons: true,
      platform: TargetPlatform.iOS,
      size: const Size(951, 669),
    );
    final view = tester.view;
    final inset = FakeViewPadding(right: 96 * view.devicePixelRatio);
    view.padding = view.viewPadding = inset;
    await tester.pumpAndSettle();
    void expectStack(double right) {
      final compass = find.byType(CompassButton).hitTestable();
      final layers = find.byType(LayerButton).hitTestable();
      final location = find.byType(MyLocationButton).hitTestable();
      for (final control in [compass, layers, location]) {
        expect(tester.getTopRight(control).dx, right);
      }
      expect(
        tester.getBottomLeft(compass).dy,
        lessThan(tester.getTopLeft(layers).dy),
      );
      expect(
        tester.getBottomLeft(layers).dy,
        lessThanOrEqualTo(tester.getTopLeft(location).dy),
      );
    }

    expectStack(951 - 16);

    // Folded, even with room below the status bar, match the sheet.
    view.physicalSize = const Size(466, 678) * view.devicePixelRatio;
    await tester.pumpAndSettle();
    expectStack(466 - 96 - 16);

    // A shorter window puts the controls alongside the status bar.
    view.physicalSize = const Size(951, 320) * view.devicePixelRatio;
    await tester.pumpAndSettle();
    expectStack(951 - 96 - 16);
  });
}
