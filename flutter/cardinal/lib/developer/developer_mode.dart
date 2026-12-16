/// Tapping the version in Settings seven times enables developer mode. It allows
/// recording and sharing session logs (`session_logs.dart`) and changing how
/// navigation detects departures from a route. Turning it off clears the logs.
library;

import '../store/store.dart';

/// Whether developer mode is on: Settings' Developer section, while it is.
final developerMode = Setting.flag('developerMode', false);

/// How many logs developer mode keeps until a different limit is chosen.
const defaultSessionLogWindow = 3;

/// How many session logs developer mode may keep: one of these.
const sessionLogWindows = [3, 10, 30, 100];

/// How many session logs to keep in developer mode, one of [sessionLogWindows]: any
/// other value stored reads as [defaultSessionLogWindow]. The choice survives
/// turning developer mode off, even though the logs themselves are deleted.
final sessionLogWindow = Setting<int>(
  'sessionLogWindow',
  defaultSessionLogWindow,
  encode: (value) => value,
  decode: (json) => json is int && sessionLogWindows.contains(json)
      ? json
      : defaultSessionLogWindow,
);

/// Use the probability of having left the route when the route has offline context.
/// Keep the original key so developers who chose distance-based detection keep it.
final useOffRouteEstimate = Setting.flag('experimentalOffRouteDetection', true);

/// Only developer mode can override the default. Turning it off keeps the choice
/// for the next time developer mode is enabled.
bool effectiveUseOffRouteEstimate({
  required bool developerMode,
  required bool stored,
}) => developerMode ? stored : useOffRouteEstimate.defaultValue;
