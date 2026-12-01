import 'package:material_ui/material_ui.dart';

import 'go_controller.dart';

/// Provides the app's one [GoController] to the widgets below.
class GoScope extends InheritedWidget {
  const GoScope({super.key, required this.controller, required super.child});

  final GoController controller;

  static GoScope of(BuildContext context) => maybeOf(context)!;

  /// The scope, or null outside one, as in tests of widgets that don't need it.
  static GoScope? maybeOf(BuildContext context) =>
      context.getInheritedWidgetOfExactType<GoScope>();

  @override
  bool updateShouldNotify(GoScope oldWidget) =>
      controller != oldWidget.controller;
}
