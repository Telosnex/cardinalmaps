import 'package:cardinal/home/navigation_bar.dart';
import 'package:cupertino_ui/cupertino_ui.dart' show CupertinoSearchTextField;
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../fakes/fake_app.dart';

void main() {
  testWidgets('folded iOS sheet and search share the same center', (
    tester,
  ) async {
    await pumpFakeApp(
      tester,
      platform: TargetPlatform.iOS,
      size: const Size(466, 678),
    );
    final view = tester.view;
    final bar = find.byType(AppNavigationBar);
    for (final right in [84.0, 0.0]) {
      final inset = FakeViewPadding(right: right * view.devicePixelRatio);
      view.padding = view.viewPadding = inset;
      await tester.pumpAndSettle();
      expect(tester.getRect(bar).right, 466 - right);
      expect(
        tester.getCenter(bar).dx,
        tester.getCenter(find.byType(CupertinoSearchTextField)).dx,
      );
    }
  });
}
