# Go mode's Live Activity, and its alerts and questions on iOS

Go mode follows a transit trip in a Live Activity: the Lock Screen card, and the Dynamic
Island's compact, minimal and expanded presentations, as mocked in D4 and D5. The
approach alert (D6) is an update that alerts. "Still on the 44?" is answered from
buttons on the activity, or from a notification's actions where the activity can't take
them. A departure that left without the rider is never asked about: the activity just
updates, counting down to the next of its line ("Next 44 arrives in 9 min"), with no
alert.

**Written without a Mac: none of the Swift has been compiled or run.** The Xcode project
was edited by hand, as it was for CarPlay. The first build is the first check.

## How it fits together

```
phone's engine                              Runner (app process)               GoActivity (widget extension)
──────────────                              ────────────────────               ─────────────────────────────
TripLiveActivity (trip_live_activity.dart)
  ├ goActivityContentOf (go_outside.dart): the Android notification's words, laid out
  └ GoLiveActivity (live_activity.dart)
      start, update, alert, end ──cardinal/go/activity──▶ GoLiveActivity.swift
      answers ◀── answer ─────────────────────────────┤    GoActivityRunner ──ActivityKit──▶ GoActivityWidget.swift
        └ answerGoQuestion (go_answers.dart)          │                                      (Lock Screen, Dynamic Island)
            └ GoController.stillOn, dismiss           │◀── GoAnswerRelay ◀── GoAnswerIntent ◀── buttons (iOS 17)
                                                      │◀── notification actions (UNUserNotificationCenter)
```

- `lib/go/live_activity.dart`: what the activity shows (`GoActivityContent`, every
  string worded in Dart), and the bridge (`ChannelGoLiveActivity`). It alerts once per
  alert id in a trip (the approach alert is once per ride), and alerts as a question
  first shows. `FakeGoLiveActivity` in `test/fakes` stands in for it in tests.
- `lib/go/go_answers.dart`: names each question (`goQuestionId`) and gives an answer to
  the question it names, if go mode is still asking it (`answerGoQuestion`). An answer
  to a question that's gone is dropped.
- `ios/GoActivity/GoActivityAttributes.swift`, in **both** targets: the activity's
  attributes and content, decoded from what Dart sends (the keys are the property
  names), and `GoAnswerIntent`, the `LiveActivityIntent` behind the buttons.
- `ios/GoActivity/GoActivityWidget.swift`, in the extension only: the views.
- `ios/Runner/GoLiveActivity.swift`, in Runner only: the channel, ActivityKit
  (`GoActivityRunner`) and the question notification.

- `lib/go/go_outside.dart`: what go mode says outside the app, worded once. Android's
  notification is `goNoticeOf` and its alerts `goAlertsOf`; the activity's content is
  `goActivityContentOf`, built from those same words (the title as the headline's
  sentence, the text under it, the chip as the compact value, the alerts' titles and
  actions as the question and its answers), so no wording is duplicated.
- `lib/go/trip_live_activity.dart`: `TripLiveActivity`, started in `main.dart` on iOS.
  It starts the activity as go mode starts, updates it as what it shows changes (and
  every 10 s, as the minutes count down), alerts once per approach alert, ends it at
  once as go mode ends, asks for notification permission once ever, and passes
  answers to go mode. While the app is in front nothing alerts: updates go quietly
  (`quiet`, so `update` carries no `alert` and no `AlertConfiguration` is made), and
  what came then doesn't alert later.

## Tapping the activity

The Lock Screen card and the Dynamic Island have `widgetURL(cardinal:///go)`. The app
registers the `cardinal` URL scheme (`Runner/Info.plist`). `MapRequests` doesn't claim
it, so Flutter's deep linking (on by default; `FlutterDeepLinkingEnabled` isn't set)
sends it to Dart as a pushed route. `GoLinkObserver` (`lib/go/go_start.dart`), added to
the binding before the app runs so it hears the link before the router, takes it and
shows go mode's screen through the router as the bubble does (`showGoScreen`): back
to the one in the stack, or pushed over the page showing, rather than the router's
usual deep-link navigation, which would replace every page. While go mode is idle it
does nothing. (The router's own `onEnter` could take it, but in go_router 18 having
one makes every navigation wait a microtask.) A tap on an answer button still runs its
intent, not the link.

## How an answer reaches Dart

A button in a Live Activity runs an App Intent. A plain `AppIntent` runs in the widget
extension's process, which can't reach the Flutter engine. A `LiveActivityIntent` runs
in the app's process ("If you adopt the `LiveActivityIntent` or `AudioPlaybackIntent`
protocol, the system runs the app intent in the app's process", *Adding interactivity
to widgets and Live Activities*), starting the app in the background if it isn't
running. While go mode follows a trip, background location keeps the app and its
engine running, so `GoAnswerIntent.perform()` hands the answer to `GoAnswerRelay`,
which `GoLiveActivity` set up as the engine started, and it goes to Dart on the
channel. No app group or Darwin notification is needed, and the app isn't opened.
`openAppWhenRun` would open the app, and is deprecated.

If the app was killed, the intent starts a fresh process with no trip: the relay has
no handler, and ends whatever activity is left. Each launch also ends activities left
from a run that's over, since go mode doesn't outlive the app.

A notification action without `.foreground` is delivered to the app in the background
the same way (`userNotificationCenter(_:didReceive:withCompletionHandler:)`).
`GoLiveActivity` is the notification center's delegate from launch, and passes every
notification that isn't go mode's on to Flutter's app delegate, which passes it to
plugins (`background_downloader` listens).

## When the question is a notification

- iOS 17 and later, with the activity showing: the activity shows the question and its
  buttons, and the update alerts (the Dynamic Island expands, the Lock Screen card
  lights up, with a sound). No notification.
- Below iOS 17, or with no activity (Live Activities off, the rider swiped it away, or
  it couldn't start): a notification with the two answers as actions, but only while
  the app isn't in front, where go mode's screen asks. It's posted as the question
  comes or as the app goes to the background, and taken away when the question goes,
  is answered, or the app comes to the front. Tapping its body opens the app on go
  mode's screen, which asks, as a tap on the activity does.

## When the approach alert is a notification

With no activity showing (Live Activities off, below iOS 16.2, the rider swiped it away,
or it couldn't start) and the app not in front, the approach alert is posted as a local
notification (`cardinal.go.alert`): the alert's title over its body, as the activity's
alert and Android's word them (`goAlertsOf`), with a sound. Dart marks it on `update`
(`alert` with `notify: true`, which a question's alert hasn't, having its own
notification); `GoLiveActivity.swift` posts it only when `GoActivityRunner.showing` is
false. It's once per ride, as the activity's alert is, and never while the app is in
front (Dart sends it quiet, with no alert; the delegate shows go mode's notifications
with no banner). Tapping it calls `open` on `cardinal/go/activity`, and
`TripLiveActivity.onOpenGo` shows go mode's screen (`showGoScreen`), as the activity's
`cardinal:///go` does; nothing once go mode has ended. Go mode's end takes it away.

## Minimum iOS

| What | iOS |
|---|---|
| The app (unchanged) | 15.0 |
| The widget extension's deployment target | 16.2 |
| `Activity.request(attributes:content:pushType:)`, `update(_:alertConfiguration:)`, `end(_:dismissalPolicy:)`, `ActivityContent` | 16.2 |
| `ActivityAttributes`, `ActivityConfiguration`, `DynamicIsland`, `AlertConfiguration`, `ActivityAuthorizationInfo`, `activityStateUpdates`, `ActivityUIDismissalPolicy` | 16.1 |
| Buttons on the activity (`Button(intent:)`), `LiveActivityIntent`, `isDiscoverable` | 17.0 |
| Notification actions | 10.0 |

Runner links ActivityKit and AppIntents weakly (`-weak_framework` in `OTHER_LDFLAGS`),
so it still launches on iOS 15, where go mode simply has no activity.

## What was added to the Xcode project

By hand, in `ios/Runner.xcodeproj/project.pbxproj` (ids `A1CA5E0F2F000004…`):

- A target **GoActivity**: an app extension (`com.apple.product-type.app-extension`,
  the widget extension type), product `GoActivity.appex`, bundle id
  `com.cardinalcarto.cardinal.GoActivity`, deployment target 16.2, team `7P2GL6KX8U`,
  automatic signing, `GoActivity/Info.plist` (`NSExtensionPointIdentifier`
  `com.apple.widgetkit-extension`), Swift 5, Debug, Release and Profile configurations
  based on `GoActivity/GoActivity.xcconfig`, which includes Flutter's
  `Generated.xcconfig` so the extension's version and build number are the app's
  (`MARKETING_VERSION = $(FLUTTER_BUILD_NAME)`, `CURRENT_PROJECT_VERSION =
  $(FLUTTER_BUILD_NUMBER)`; App Store Connect flags an extension whose versions
  differ from the app's). Its sources: `GoActivityAttributes.swift`,
  `GoActivityWidget.swift`. No pods, no Flutter, no app group, no entitlements.
- Runner: `GoLiveActivity.swift` and `GoActivityAttributes.swift` in its sources; a
  dependency on GoActivity; an **Embed Foundation Extensions** phase (PlugIns) placed
  above **Run Script**, as Flutter's guide to app extensions says;
  `-weak_framework ActivityKit` and
  `AppIntents`; `NSSupportsLiveActivities` in `Runner/Info.plist`.

The Podfile is unchanged: the extension uses no pods.

### If Xcode won't open the project, or the target is wrong

Revert `project.pbxproj` and add the target in Xcode instead:

1. File ▸ New ▸ Target ▸ iOS ▸ **Widget Extension**. Product name `GoActivity`,
   team Cardinal's, **Include Live Activity** on, **Include Configuration App Intent**
   off. Don't activate the scheme. Xcode makes a `GoActivity` folder with template
   files: delete them all but `Info.plist`, and replace that with the one in git
   (`git checkout ios/GoActivity`).
2. Add `GoActivity/GoActivityAttributes.swift` and `GoActivityWidget.swift` to the
   GoActivity target, and `GoActivityAttributes.swift` to Runner too (File inspector ▸
   Target Membership: both). Add `Runner/GoLiveActivity.swift` to Runner.
3. GoActivity ▸ General: Minimum Deployments iOS **16.2**. Build Settings: bundle id
   `com.cardinalcarto.cardinal.GoActivity`; Info.plist File `GoActivity/Info.plist`;
   Marketing Version `$(FLUTTER_BUILD_NAME)`, Current Project Version
   `$(FLUTTER_BUILD_NUMBER)`; and in the Info tab of the project, set GoActivity's
   Debug, Release and Profile to `GoActivity.xcconfig` (Xcode makes Debug and Release
   only: duplicate Release as Profile if it's missing, or `flutter build` in profile
   fails to find the target's configuration).
4. Runner ▸ Build Phases: drag **Embed Foundation Extensions** above **Run Script**.
   Build Settings ▸ Other Linker Flags: add `-weak_framework ActivityKit
   -weak_framework AppIntents` after `$(inherited)`.
5. `NSSupportsLiveActivities` is already in `Runner/Info.plist`.
6. `flutter build ios --config-only`, then build.

## Signing and TestFlight

- The extension is a second App ID, `com.cardinalcarto.cardinal.GoActivity`, under
  the same team. With automatic signing Xcode registers it and makes its profiles on
  the first build or archive; if it can't (an account without admin rights), register
  it at developer.apple.com first. It needs no capabilities.
- Archive the Runner scheme as for TestFlight now: the extension is embedded and signed
  with it. App Store validation checks that `GoActivity.appex` has the same version and
  build number as the app, which the xcconfig sees to.

## To check, in this order

1. It builds, both targets, for a device and the simulator. The Swift uses the APIs
   listed under *Not confirmed* below.
2. `flutter build ios --profile` and `--release` (the Profile configuration).
3. On an iPhone with a Dynamic Island, iOS 17 or later, following a real trip in go
   mode (`TripLiveActivity` drives the activity):
   - **One card:** end go mode and tap Go again at once, a few times in a row, and
     also with an activity left from a run of the app that was killed mid-trip: the
     Lock Screen and the island only ever show one Go card, the old one gone before
     the new one appears, and the new one starts every time (no "too many
     activities" in the console's `go: live activity:` lines).
   - **Start:** tapping Go starts the activity: the compact island shows the route badge
     in its colors and "in 9 min"; the Lock Screen card shows the badge, headsign,
     "Cardinal", the headline "44 leaves in 9 min" as a sentence (the Android
     notification's title), and under it "Walk 6 min to … · 3 min to spare". The walk's
     bar fills as the rider walks.
   - **Update:** waiting ("44 arrives in 4 min", no bar), riding ("5 stops", "Get off
     in 5 stops · Pine St", the stops faded behind the puck, "Next: …" under the bar),
     and the last walk (the flag in compact; its bar the rider's dots to the
     destination's mark at the end, with no vehicle mark and no solid line). The minimal presentation: start a timer in
     Clock too.
   - **Tap:** tapping the Lock Screen card, and the compact and expanded island, opens
     the app on go mode's screen: from another page (Saved, a place), and from a page
     pushed over go mode's screen, which closes back to it rather than opening a second
     one. With go mode ended, a tap opens the app where it was.
   - **In front:** with the app open on any page, the approach alert and a question
     update the activity without expanding the island, a sound or a banner. With the app
     in the background they alert as below.
   - **Approach alert:** the island expands with a sound, once; asking again for the
     same id doesn't alert. Locked, the Lock Screen card lights up with the sound.
   - **A departure that left:** wait at the stop past the departure's time plus a
     minute (or stay away from it): the headline turns to "Next 44 arrives in 9 min"
     (on the way, "Next 44 leaves in 9 min"), counting down to the next of the line,
     with no sound, banner or expanded island, in the background and in front. Past the
     day's last departure it says "No more departures today" over "Alder St · Left
     8:44 AM", and the compact island has no chip. With the device's timetable
     unreachable for the look further ahead (no offline transit data for the area, and
     the network off), it says only "44 left at 8:44 AM" over the stop, never "No more
     departures today". Nowhere does it say "Missed", nor ask whether the vehicle left.
   - **Background location only once asked for:** open trip details for a transit
     journey (its fixes watch for boarding, in the foreground only), then go to the Home
     Screen or lock the phone: the blue location indicator (the status bar pill) goes
     away within a few seconds, and Settings ▸ Privacy ▸ Location Services shows no
     current use by Cardinal. Back in the app, tap Go, then leave the app: the indicator
     stays while go mode runs, and goes as go mode ends. The same with turn-by-turn
     navigation (walking, then driving): it stays for the whole trip, through a
     transfer's turn-by-turn inside go mode, and goes as the last of them ends.
   - **"Still on the 44?"** from the island (long-press to expand) and from the Lock
     Screen (unlocked: buttons don't act on a locked phone): I'm on it and I got off
     each reach go mode, with the app in the background and with it in front. Then the
     same with the app killed: the activity ends.
   - **The notification:** turn Live Activities off for Cardinal in Settings mid-trip,
     put the app in the background, and ride past the stop to bring "Still on the 44?"
     up: a notification with the two actions; each reaches go mode, from the Lock Screen too. Bringing the app to
     the front takes the notification away. Tapping the notification's body, from the
     Lock Screen and from another app, opens the app on go mode's screen asking
     "Still on the 44?", also with the app last left on another page (Saved, a
     place); swiping the notification away opens nothing. Turning Live Activities back on and opening
     the app starts the activity again.
   - **The approach alert without Live Activities:** turn Live Activities off for
     Cardinal in Settings, start go mode, board, and put the app in the background
     (or lock the phone): about 3 minutes before the alighting stop, a notification
     "Get off at … in 3 min" over the headsign and the stop before, with a sound, only
     once for the ride. Tapping it opens the app on go mode's screen (from another page
     of the app too). With the app in front at that moment, no notification. Go mode's
     End takes a notification still showing away. With Live Activities on, no
     notification: the activity's alert as before.
   - **Swiped away** on the Lock Screen: it doesn't come back for that trip, and its
     approach alert comes as the notification above.
   - **End:** the final arrived card, taken away as the dismissal says.
   - **Dark mode** and light: the Lock Screen card in both; the island is the same in
     both.
4. On an iPhone without a Dynamic Island: the approach alert shows the Lock Screen card
   as a banner.
5. On iOS 16.2 to 16.x (simulator): the activity shows the question with no buttons, and
   the notification asks it.
6. On iOS 15 (simulator): the app launches (weak linking), and go mode runs without an
   activity.
7. A download with a notification still behaves (notifications are now passed through
   `GoLiveActivity` to Flutter's plugins).
8. `geo:` and `geo-navigation:` links and Maps' directions still open as before
   (`MapRequests` claims them before Flutter's deep linking sees them), and a
   `cardinal:///go` link typed in Safari opens go mode's screen while go mode runs.

## Not confirmed in Apple's documentation

Checked against developer.apple.com on 2026-11-30: `Activity.request`, `update`,
`end`, `activities`, `activityState`, `activityStateUpdates`, `ActivityContent.init`,
`ActivityState` (it has `pending`, iOS 26), `AlertConfiguration.init(title:body:sound:)`,
`ActivityAuthorizationInfo.areActivitiesEnabled` and `activityEnablementUpdates`,
`ActivityUIDismissalPolicy`, `ActivityConfiguration.init(for:content:dynamicIsland:)`,
`DynamicIsland.init(expanded:compactLeading:compactTrailing:minimal:)`,
`DynamicIslandExpandedRegion.init(_:priority:content:)`, `keylineTint`,
`activityBackgroundTint`, `activitySystemActionForegroundColor`, `LiveActivityIntent`,
`Button(intent:label:)`, `AppIntent.title`, `isDiscoverable`, `openAppWhenRun`
(deprecated), `LocalizedStringResource(stringLiteral:)`, and the `UserNotifications`
calls. Not confirmed exactly:

- `@Parameter(title:)` for a `String`: the initializer's full name is
  `init(title:description:default:inputOptions:requestValueDialog:inputConnectionBehavior:)`,
  the rest assumed to default.
- That Swift weak-links a framework named with `-weak_framework` even where `import`
  also auto-links it.
- The SF Symbols `train.side.front.car`, `ferry.fill` and `cablecar.fill` (a missing
  name draws nothing).
- That `getNotificationCategories` after `setNotificationCategories` waits for the
  registration, so the first notification has its actions.
- `if #available(…), let …` in one condition list, with `@available` calls after the
  `#available`.
- That an `Activity.request` made after `await end(…, dismissalPolicy: .immediate)`
  has returned never counts the ended activity against the limit.

## Choices made

- The expanded island puts the badge leading and the headsign trailing, by the camera,
  and below them the same body as the Lock Screen card: the verb and count, then the
  track, or the answers. One body for both keeps the verb before every number.
- A question alerts the activity as it first shows (as the approach alert does), so
  it's noticed; the notification is only for when the activity can't take the answer.
  Below iOS 17 both happen.
- The ring around the Lock Screen card in D6 isn't drawn (the card's corners are the
  system's); the bell is.
- No stale date: the app updates the activity as the trip changes, and a quiet stretch
  (a long ride between stops) would mark it stale wrongly.
- Tapping the activity opens go mode's screen through the `cardinal:///go` deep link
  and the router, as the bubble's tap does.
- The activity's headline is the Android notification's title as one sentence ("44
  leaves in 9 min") rather than a verb and a large count, so there is one wording for
  both platforms. The count layout (`GoHeadline.count`) is still in the widget for
  later.
- The bar is the Android notification's: the walk done while transferring (from the
  rider's dot to the stop, the vehicle at the stop: no spare-time segment; on the last
  walk, to the destination, with no vehicle), the stops
  ridden while riding, none while waiting.
- Notification permission is asked once ever, as the first trip starts, as Android's
  trip notification asks (`navigationNotificationAsked`).
