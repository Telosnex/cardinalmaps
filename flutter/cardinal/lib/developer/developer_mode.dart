/// Developer mode: off until the version in Settings is tapped seven times, as Android's
/// is turned on. It unlocks keeping more session logs than the usual few, sharing them
/// (`session_logs.dart`), and changing how navigation detects departures from a route.
library;

import '../store/store.dart';

/// Whether developer mode is on: Settings' Developer section, while it is.
final developerMode = Setting.flag('developerMode', false);

/// How many session logs are kept outside developer mode, and the choice until one's
/// made.
const defaultSessionLogWindow = 3;

/// How many session logs developer mode may keep: one of these.
const sessionLogWindows = [3, 10, 30, 100];

/// How many session logs to keep in developer mode, one of [sessionLogWindows]: any
/// other value stored reads as [defaultSessionLogWindow]. Outside developer mode it's
/// kept but not followed ([effectiveSessionLogWindow]).
final sessionLogWindow = Setting<int>(
  'sessionLogWindow',
  defaultSessionLogWindow,
  encode: (value) => value,
  decode: (json) => json is int && sessionLogWindows.contains(json)
      ? json
      : defaultSessionLogWindow,
);

/// How many session logs to keep: [stored] (the [sessionLogWindow] setting) in
/// developer mode, [defaultSessionLogWindow] otherwise. The choice survives developer
/// mode being turned off, and applies again when it's turned back on.
int effectiveSessionLogWindow({
  required bool developerMode,
  required int stored,
}) => developerMode ? stored : defaultSessionLogWindow;

/// Use the probability of having left the route when the route has offline context.
/// Keep the original key so developers who chose distance-based detection keep it.
final useOffRouteEstimate = Setting.flag('experimentalOffRouteDetection', true);

/// Only developer mode can override the default. Turning it off keeps the choice
/// for the next time developer mode is enabled.
bool effectiveUseOffRouteEstimate({
  required bool developerMode,
  required bool stored,
}) => developerMode ? stored : useOffRouteEstimate.defaultValue;
