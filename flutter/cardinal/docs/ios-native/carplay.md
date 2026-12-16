# CarPlay: the phone's trip on the car's screen

A trip started on the phone shows on a connected car: the app's map with the route and
the chevron, the next maneuver and the trip's distance and time in CarPlay's own panels,
End, mute, and a button for the rest of the trip. With no trip, the map follows where
you are, and Destinations starts a trip to a saved or recent place.

The lower-right corner of the map shows the posted speed limit in local road units.
On a driving trip the sign follows the phone’s navigation screen. In free drive the
offline router reads the speed limit and country from the same match that places
the chevron. If the road, country, or limit is unknown, the sign disappears.

## How it fits together

```
phone's engine (main)                     native                      car's engine (carMain)
─────────────────────                     ──────                      ──────────────────────────
NavigationController
  └ CarLink ── cardinal/car ──▶ CarPlayBridge ── cardinal/car/screen ──▶ CarScreen
      map, route, trip                    │  keeps the latest of each                  └ CarMap
      ◀── connected, end, setMuted        ▼                                              (SparkleMap)
                                        CarPlaySceneDelegate
                                          CPMapTemplate, CPNavigationSession
```

- `lib/car/car_trip.dart` says what the car is told of the trip, worded as the
  Android notification is (`navigationNoticeOf`) and rounded as the banner is
  (`roundManeuverDistance`, split out of `formatManeuverDistance`).
- `lib/car/car_link.dart` sends it while a car is connected, and does what the car's
  End and mute ask.
- `ios/Runner/CarPlayBridge.swift` passes it on, to the templates and to the car's map.
- `ios/Runner/CarPlaySceneDelegate.swift` is the CarPlay scene: the map template, the
  navigation session, the buttons, and the engine for the map.
- `lib/car/car_screen.dart` and `car_map.dart` are the car's map, in an engine of its
  own, since Flutter on iOS shows one view an engine. It has no plugins, no store and no
  navigation: it draws what it's sent.

## Diagnosing an interrupted trip

Before starting the trip, tap Version in Settings seven times to enable developer
mode. Export the recording from Settings → Session logs before turning developer
mode off. Turning it off stops recording and deletes all local session logs.

From `crates`, run `cargo run -p nav_log --bin nav-log-dump -- /path/to/trip.cnavlog`.
Look for Swift lines starting with `ios` alongside the fixes, commands and state
changes. The native code queues these directly on the trip's writer. It flushes
them on receipt, though a sudden kill can still lose queued events.

| Signal | How to read it |
| --- | --- |
| `pid` and `launch_ms` | Compare with the next trip or the device console to see if the app relaunched. The launch time is Unix milliseconds. |
| `footprint_bytes` and `available_bytes` | Process footprint (−1 if unavailable) and estimated headroom under the current app limit. A memory warning or falling headroom warrants checking the device's JetsamEvent report. Neither proves a kill. |
| `app`, `scene`, `thermal` | Raw UIKit application and CarPlay scene states and the process thermal state. App and car can be in different states when the phone locks. |
| `connected_ms`, `fix_ms`, `trip_ms` | Milliseconds since the car connected, native location callback and last trip message from the main engine. Unchanged trip messages are suppressed. |
| `ready`, `map_events`, `gpu`, `guidance` | Whether the car channel answered, the map's first status and any failures this connection, GPU availability and whether a CarPlay navigation session exists. |
| `drawn_ms`, `shown_ms` | Milliseconds since the car engine reported frames and the observed Flutter layer changed. An unobservable layer reports `unknown`. Watch for `car.display.stalled` and `car.display.recovered`. |

Location and car frame callbacks sample at most once per five seconds per trip.
Transitions and memory warnings take a separate snapshot. If both callbacks stop,
samples stop too. The device console also records transitions under
`com.cardinalcarto.cardinal`, category `Navigation`, including launches into free drive.

On both iOS and Android, look for `sparkle: memory pressure` from each initialized
map (`map=phone` or `map=car`). Each trim reports `pruned_tiles`, even when zero,
and `estimated_bytes` from the in-memory cache budget. GPU resources can outlive
the trim, so the process footprint may fall later or by a different amount.
Sparkle keeps the tiles in the last frame and pauses prefetch for 30 seconds
after each signal. Flutter can also send this signal when the UI goes into
the background. A trim alone doesn't establish that the device ran out of memory.

To exercise this on iOS, start navigation with CarPlay already connected. Lock
the phone, then disconnect and reconnect within 15 seconds. Check for
`car.disconnect`, both `car.engine.destroy-*` events, and `car.connected` with
the same launch time. Repeat with the phone hidden and the car gone for more
than 15 seconds. Expect the grace timer to end guidance and record End. In the
simulator, trigger a memory warning during a trip and check that the warning
gets a snapshot even between periodic samples. Repeat the warning and check
for a new trim entry for each live map both times.

## To check, in this order

1. `dart format lib test` and `scripts/check flutter`. The Dart was laid out by hand.
2. It builds. The Swift uses `CPNavigationSession.PauseReason`, `CPBarButton(title:handler:)`
   and `MKPlacemark` (deprecated from iOS 26, a warning).
3. In the simulator (I/O ▸ External Displays ▸ CarPlay), Cardinal has an icon and opens
   to the map. The entitlement is set for simulator builds only (below).
4. **The second engine draws.** Sparkle hasn't run in two engines of one app before: the
   Rust library is loaded once and initialized from each isolate, and Flutter GPU has to
   be on for an engine made in code as it is for the storyboard's
   (`FLTEnableFlutterGPU`).
5. A simulated trip (`CARDINAL_SIMULATE_NAVIGATION=true`) shows on both screens: the
   maneuver and its icon, distances counting down in the banner's steps, a reroute, the
   arrival, End from either screen, mute from either.
   During guidance, let the navigation bar hide. Check whether the maneuver panel
   moves up and confirm mute and overview stay visible. Tap the map to reveal End.
   End should stay visible on arrival, and Destinations should stay visible after
   ending the trip when there are places to offer.
   Keep the phone dark and connect with a day map. Switch CarPlay appearance
   from light to dark and back. The map should stay light while the maneuver panel
   changes from cream to gray and back. Check for a white arrow and text on gray.
   With dark appearance, switch the map to night and back. The panel should go
   from gray to charcoal and back, with the route visible and the phone unchanged.
6. **Lock the phone mid-trip: the car's map must keep moving.** Flutter stops drawing when
   it thinks the app is in the background, and whether it counts a CarPlay scene as
   foreground is the least certain thing here. A trip's fixes allow background updates
   (with the blue indicator), so the chevron should keep moving with the phone locked.
   With no trip, free drive's fixes ask for `background` while the car is connected
   (`CarLink.freeDriveInBackground`), since whether iOS counts the CarPlay scene as
   foreground for location isn't known: lock the phone with the car showing free drive
   and check the chevron keeps moving and the blue indicator shows, and that it goes
   as the car disconnects.
   With guidance active and the phone locked, start navigation in the vehicle's
   built-in system. On `mapTemplateDidCancelNavigation`, check that Cardinal's
   maneuvers, route line and speech stop immediately. Check again during a reroute.
   Returning to Cardinal should show free drive. Start a fresh trip to confirm
   guidance resumes normally.
7. Connect the car with the app not running, then open the app on the phone. The car's
   scene starts the app's engine itself (`AppDelegate.engine`), with no phone scene, and
   the phone's scene shows that engine when it opens (`SceneDelegate`).
8. The camera: where the chevron sits beside CarPlay's panels (`followPadding` with the
   view's safe area), and the chevron's size (`carPuckStyle`) on a small screen.
   Check the speed sign with the map buttons visible, then start and end a trip
   on a road with a known limit and check that the sign follows each change.
9. ~~A second iPad window.~~ `UIApplicationSupportsMultipleScenes` is off: CarPlay
   doesn't need it (checked on the head unit, 2026-12-08), and the phone's one window
   has the app's one engine, so iPad offers no second.

## The entitlement

`ios/Runner/Runner.entitlements` asks for `com.apple.developer.carplay-maps`, and the
three Runner configurations use it for every build, device builds included. A device
build that asks for it without the grant fails to sign ("Entitlement
com.apple.developer.carplay-maps not found and could not be included in profile"; tried
2026-11-28, Xcode 27.2), so the App Store profiles must carry it: remake them after
Apple grants it with `bundle exec fastlane ios refresh_profiles`.

## Not done

- Starting a trip from the car beyond saved places and recents (Destinations, as
  Android Auto's: `docs/android-auto.md`): search, route preview.
- The dashboard and instrument-cluster scenes (their own windows, so a map each). The
  navigation session's maneuvers already reach clusters and head-up displays that show
  them.
- Lane guidance and the banner's secondary line and exit badges.
- Panning the map from the car (`CPMapTemplate`'s pan buttons).
- The map's attribution, which the phone shows and the car's screen doesn't.
