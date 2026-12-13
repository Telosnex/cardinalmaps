import 'dart:math' as math;

import 'package:material_ui/material_ui.dart';

import '../sheet/sheet.dart';
import '../ui/adaptive.dart';
import '../ui/toast.dart';

/// Shows [message]: on iOS a glass toast at the top of the screen; elsewhere a snack
/// bar above a partly raised sheet or near the bottom of a full one. Set
/// [aboveSheet] to false to keep it near the bottom at any sheet height.
void showSheetMessage(
  BuildContext context,
  String message, {
  String? action,
  VoidCallback? onAction,
  double above = 0,
  bool aboveSheet = true,
}) {
  if (isCupertinoOf(context)) {
    showToast(context, message, action: action, onAction: onAction);
    return;
  }
  final view = SheetScaffold.maybeViewOf(context);
  final double bottom;
  if (view == null) {
    bottom = MediaQuery.viewPaddingOf(context).bottom;
  } else if (!aboveSheet) {
    // Leave room for the place actions, and the navigation bar on return.
    // A floating snackbar already clears the system navigation area.
    bottom = SheetScaffold.bottomBarHeightOf(context);
  } else {
    final geometry = view.geometry;
    final full = view.extent >= geometry.maxExtent - 1;
    // Above the sheet, or the bottom bar when the sheet's under it or covers it all.
    bottom = full
        ? geometry.padding.bottom + SheetScaffold.bottomBarHeightOf(context)
        : math.max(view.extent, view.bottomBarCover);
  }
  ScaffoldMessenger.of(context)
    ..hideCurrentSnackBar()
    ..showSnackBar(
      SnackBar(
        content: Text(message),
        behavior: SnackBarBehavior.floating,
        persist: false,
        margin: view == null
            ? null
            : EdgeInsets.fromLTRB(8, 0, 8, bottom + above + 8),
        action: action == null
            ? null
            : SnackBarAction(label: action, onPressed: onAction ?? () {}),
      ),
    );
}
