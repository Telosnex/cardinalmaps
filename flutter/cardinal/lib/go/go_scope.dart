import 'package:material_ui/material_ui.dart';

import 'go_controller.dart';
import 'go_directions.dart';

/// Provides the app's one [GoController] to the widgets below, and its turn-by-turn
/// for legs on the streets ([GoDirections]).
class GoScope extends InheritedWidget {
  const GoScope({
    super.key,
    required this.controller,
    required this.directions,
    required super.child,
  });

  final GoController controller;
  final GoDirections directions;

  static GoScope of(BuildContext context) => maybeOf(context)!;

  /// The scope, or null outside one, as in tests of widgets that don't need it.
  static GoScope? maybeOf(BuildContext context) =>
      context.getInheritedWidgetOfExactType<GoScope>();

  @override
  bool updateShouldNotify(GoScope oldWidget) =>
      controller != oldWidget.controller || directions != oldWidget.directions;
}
