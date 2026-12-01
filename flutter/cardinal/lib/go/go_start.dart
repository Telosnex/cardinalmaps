/// Starting go mode from Go, and opening its screen.
library;

import 'dart:async';

import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../directions/connections.dart';
import '../directions/transit_plan.dart';
import '../routes.dart';
import '../store/store.dart' show LngLat;
import 'go_controller.dart';
import 'go_prompts.dart';
import 'go_scope.dart';

/// Go on [chain]'s journey, to [destination], getting to and from stops by [access]:
/// starts go mode for it and opens go mode's screen, in place of the page of
/// [context] with [replace] (Trip details), or over it.
///
/// | Go mode | Then |
/// |---|---|
/// | idle | started on the journey, its screen opened |
/// | following this journey | its screen opened, the trip as it is |
/// | following another | asked "End your current trip and start this one?": if so, that one ended and this one started, its screen opened; if not, nothing |
///
/// Completes with whether the screen was opened.
Future<bool> startGo(
  BuildContext context, {
  required ConnectionChain chain,
  required LngLat destination,
  required TransitAccess access,
  required String startName,
  required String destinationName,
  bool replace = false,
}) async {
  final go = GoScope.of(context).controller;
  if (go.state != GoState.idle) {
    if (!go.follows(chain.journey)) {
      if (!await confirmEndTrip(context) || !context.mounted) return false;
      // Idle at once; letting go of the fixes needn't hold up the new trip.
      unawaited(go.end());
    }
  }
  if (go.state == GoState.idle) {
    go.start(
      chain,
      destination: destination,
      access: access,
      startName: startName,
      destinationName: destinationName,
    );
  }
  openGo(context, replace: replace);
  return true;
}

/// Opens go mode's screen over the page of [context], or in its place with
/// [replace].
void openGo(BuildContext context, {bool replace = false}) {
  if (replace) {
    context.pushReplacement(goLocation);
  } else {
    unawaited(context.push(goLocation));
  }
}
