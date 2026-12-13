import 'package:cardinal/main.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';

void main() {
  testWidgets('a new Android activity gets the retained stack’s Back handler', (
    tester,
  ) async {
    final binding = tester.binding;
    binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    final registrations = <bool>[];
    binding.defaultBinaryMessenger.setMockMethodCallHandler(
      SystemChannels.platform,
      (call) async {
        if (call.method == 'SystemNavigator.setFrameworkHandlesBack') {
          registrations.add(call.arguments as bool);
        }
        return null;
      },
    );
    final router = GoRouter(
      routes: [
        GoRoute(
          path: '/',
          builder: (_, _) => const SizedBox(),
          routes: [GoRoute(path: 'trip', builder: (_, _) => const SizedBox())],
        ),
      ],
    );
    addTearDown(router.dispose);
    await tester.pumpWidget(MainApp(router: router));
    await tester.pumpAndSettle();

    Future<void> recreate() async {
      for (final state in [
        AppLifecycleState.inactive,
        AppLifecycleState.hidden,
        AppLifecycleState.paused,
        AppLifecycleState.detached,
      ]) {
        binding.handleAppLifecycleStateChanged(state);
      }
      registrations.clear();
      binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await tester.pumpAndSettle();
    }

    router.go('/trip');
    await tester.pumpAndSettle();
    expect(registrations.last, isTrue);
    await recreate();
    expect(registrations.last, isTrue);

    router.pop();
    await tester.pumpAndSettle();
    expect(registrations.last, isFalse);
    await recreate();
    expect(registrations.last, isFalse);
  });
}
