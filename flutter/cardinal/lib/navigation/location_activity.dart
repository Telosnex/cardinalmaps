/// What someone taking navigation's fixes is doing, which tunes how they're filtered.
library;

import 'package:routing/routing.dart';

/// What fixes are taken for: how the device is traveling while they're listened to.
///
/// It's apart from the routing library's [NavigationMode], which is the mode of a
/// Ferrostar session and has no transit: go mode takes fixes while the rider waits for
/// and rides a vehicle, which no session navigates.
///
/// Only iOS uses it, as the Core Location activity type (`NavigationFixes.swift`), which
/// tunes its filtering; Android takes none (`NavigationFixes.kt`).
enum LocationActivity {
  walking,
  cycling,

  /// Waiting for or riding a bus, train or boat.
  transit,
  driving;

  /// What a trip navigated by [mode] is doing.
  static LocationActivity of(NavigationMode mode) => switch (mode) {
    NavigationMode.walking => walking,
    NavigationMode.cycling => cycling,
    NavigationMode.driving => driving,
  };
}
