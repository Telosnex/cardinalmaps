/// Settings' navigation voice page, in each state and transition: see
/// `NavigationVoicePage`.
library;

import 'dart:async';

import 'package:cardinal/directions/connections.dart';
import 'package:cardinal/directions/route_source.dart' show TravelMode;
import 'package:cardinal/directions/transit_plan.dart' show TransitAccess;
import 'package:cardinal/go/go_controller.dart';
import 'package:cardinal/go/go_directions.dart';
import 'package:cardinal/go/go_scope.dart';
import 'package:cardinal/navigation/navigation_controller.dart';
import 'package:cardinal/navigation/navigation_scope.dart';
import 'package:cardinal/navigation/shared_fixes.dart';
import 'package:cardinal/navigation/speech.dart';
import 'package:cardinal/offline/downloads/database.dart';
import 'package:cardinal/offline/downloads/engine.dart';
import 'package:cardinal/offline/downloads/plan.dart';
import 'package:cardinal/offline/format.dart';
import 'package:cardinal/offline/offline_mode.dart';
import 'package:cardinal/offline/offline_scope.dart';
import 'package:cardinal/premium/entitlements.dart';
import 'package:cardinal/premium/paywall.dart';
import 'package:cardinal/premium/premium_badge.dart';
import 'package:cardinal/premium/purchases.dart';
import 'package:cardinal/speech/navigation_voice.dart';
import 'package:cardinal/speech/navigation_voice_page.dart';
import 'package:cardinal/speech/pocket_speaker.dart';
import 'package:cardinal/speech/speech_download.dart';
import 'package:cardinal/store/store.dart';
import 'package:cardinal/ui/theme.dart';
import 'package:cupertino_ui/cupertino_ui.dart'
    show
        CupertinoIcons,
        CupertinoListTile,
        CupertinoNavigationBar,
        CupertinoSlider;
import 'package:flutter/rendering.dart' show SemanticsAction;
import 'package:flutter/services.dart' show LogicalKeyboardKey;
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../fakes/fake_app.dart';
import '../fakes/fake_downloads.dart';
import '../fakes/fake_navigation.dart';
import '../fakes/fake_place_store.dart';
import '../fakes/fake_purchases.dart';
import '../fakes/fake_routes.dart';
import '../fakes/fake_saved_store.dart';
import '../fakes/fake_speech_audio.dart';
import '../fakes/fake_speech_engine.dart';
import '../fakes/fake_transit.dart';
import '../fakes/fake_user_voices.dart';
import '../go/go_fakes.dart';
import '../go/go_journey.dart';
import '../fakes/voice_settings.dart';

/// A [FakeSpeechEngine] writing into a log shared with the platform's voice.
class _Engine extends FakeSpeechEngine {
  _Engine(this._log);

  final List<String> _log;

  @override
  List<String> get log => _log;
}

const _speechId = 200;

class _Downloads extends FakeOfflineDownloads {
  bool failRead = false;
  bool missingFiles = false;

  @override
  Future<SpeechFiles?> speechFiles() async {
    if (failRead) throw Exception('read failed');
    if (missingFiles) return null;
    return super.speechFiles();
  }
}

/// The page over fakes, with navigation's speaker over fakes saying its samples.
class _Page {
  _Page({
    required this.entitlements,
    Map<String, String> voices = const {},
    List<String> builtins = const ['alba', 'bill_boerst', 'peter_yearsley'],
  }) : voices = FakeUserVoices(voices) {
    downloads.readySpeechFiles = fakeSpeechFiles(voices: builtins);
  }

  final Entitlements entitlements;
  final FakeUserVoices voices;
  final settings = VoiceSettings();
  final downloads = _Downloads();

  /// What synthesis and the platform's voice did, in order: see [said].
  final log = <String>[];
  late final engine = _Engine(log);
  final player = FakePcmPlayer();
  final focus = FakeFocus();
  late final shared = SharedSpeechFocus(focus);
  late final platform = FakePlatformSpeaker(log, shared.share());
  late final speaker = PocketSpeaker(
    platform: platform,
    downloads: Future.value(downloads),
    settings: settings,
    userVoicePath: voices.path,
    canUseUserVoices: () => entitlements.allows(PremiumFeature.userVoices),
    userVoicesAllowance: entitlements,
    player: player,
    open: engine.open,
    focus: shared.share(),
  );

  /// How many times Add a voice's flow was opened.
  int adds = 0;

  /// Speech's data, ready.
  void ready() => downloads.emit([
    fakeRegion(_speechId, kind: RegionKind.speech, state: RegionState.ready),
  ]);

  void region(
    RegionState state, {
    int bytesDone = 0,
    int bytesTotal = 62 * 1000 * 1000,
  }) => downloads.emit([
    fakeRegion(
      _speechId,
      kind: RegionKind.speech,
      state: state,
      bytesDone: bytesDone,
      bytesTotal: bytesTotal,
    ),
  ]);

  Future<String?> get choice => settings.get(navigationVoice);

  /// What was said, in order: `pocket <voice>: <text>` as synthesis started each, and
  /// `platform: <text>` as the platform's voice was told each. Synthesis's at other than
  /// the app's default speed and pitch have them after the text ([spokenAtAppDefaults]).
  List<String> get said => [
    for (final e in log)
      if (e.startsWith('speak '))
        _spoken(e)
      else if (e.startsWith('platform: '))
        e,
  ];

  static String _spoken(String e) {
    final rest = e.substring('speak '.length);
    final space = rest.indexOf(' ');
    final path = rest.substring(0, space);
    final file = path.substring(path.lastIndexOf('/') + 1);
    return 'pocket ${file.replaceAll('.safetensors', '')}: '
        '${spokenAtAppDefaults(rest.substring(space + 1))}';
  }

  Future<void> pump(
    WidgetTester tester, {
    TargetPlatform? platform,
    OfflineMode? offline,
    NavigationController? navigation,
    GoController? go,
    Future<OfflineDownloads?>? opening,
    bool settle = true,
  }) async {
    tester.view
      ..physicalSize = appScreen * 2
      ..devicePixelRatio = 2;
    addTearDown(tester.view.reset);
    Widget app = MaterialApp(
      theme: platform == null
          ? null
          : appTheme(Brightness.light, platform: platform),
      home: NavigationVoicePage(addVoice: (context) async => adds++),
    );
    if (navigation != null) {
      app = NavigationScope(
        controller: navigation,
        screen: NavigationScreen(),
        child: app,
      );
    }
    if (go != null) {
      final directions = GoDirections(
        go: go,
        navigation: fakeNavigationController(),
        routes: FakeRoutes(),
      );
      addTearDown(directions.dispose);
      app = GoScope(controller: go, directions: directions, child: app);
    }
    await tester.pumpWidget(
      PremiumScope(
        entitlements: entitlements,
        child: OfflineModeScope(
          mode: offline ?? OfflineMode.fixed(false),
          child: StoreScope(
            store: storeWith(settings),
            child: OfflineScope(
              downloads: opening ?? Future.value(downloads),
              freeBytes: () async => 64 * 1000 * 1000 * 1000,
              child: SpeechScope(
                voices: voices,
                samples: speaker,
                cloning: speaker,
                recorder: null,
                child: app,
              ),
            ),
          ),
        ),
      ),
    );
    if (settle) await tester.pumpAndSettle();
  }
}

/// A store of fakes keeping its settings in [settings].
Store storeWith(SettingsStore settings) {
  final places = FakePlaceStore();
  return Store.withoutDatabase(
    places: places,
    saved: FakeSavedStore(places),
    settings: settings,
  );
}

Finder _row(String label) => find.ancestor(
  of: find.text(label),
  matching: find.byWidgetPredicate(
    (w) => w is ListTile || w is CupertinoListTile,
  ),
);

/// Whether [label]'s row is ticked.
bool _ticked(String label) => find
    .descendant(
      of: _row(label),
      matching: find.byWidgetPredicate(
        (w) =>
            w is Icon &&
            (w.icon == Icons.check || w.icon == CupertinoIcons.checkmark),
      ),
    )
    .evaluate()
    .isNotEmpty;

/// The labels ticked, of [labels].
List<String> _tickedOf(List<String> labels) => [
  for (final label in labels)
    if (_ticked(label)) label,
];

const _all = [
  'System voice',
  'Alba',
  'Bill Boerst',
  'Peter Yearsley',
  'Mum',
  'Dad',
];

bool _tappable(WidgetTester tester, String label) =>
    tester.widget<ListTile>(_row(label)).onTap != null;

double _badgeOpacity(WidgetTester tester, String label) => tester
    .widget<AnimatedOpacity>(
      find.descendant(
        of: find.descendant(
          of: _row(label),
          matching: find.byType(PremiumBadge),
        ),
        matching: find.byType(AnimatedOpacity),
      ),
    )
    .opacity;

final _size = formatBytes(fakeSpeechPlan().bytes);

void main() {
  group('without the data', () {
    testWidgets('my voices first, the system voice ticked, and Download '
        'voices with its size', (tester) async {
      final page = _Page(entitlements: await activeEntitlements());
      await page.pump(tester);
      expect(
        tester.getTopLeft(find.text('My voices')).dy,
        lessThan(tester.getTopLeft(find.text('System voice')).dy),
      );
      expect(
        tester.getTopLeft(find.text('System voice')).dy,
        lessThan(tester.getTopLeft(find.text('Built-in voices')).dy),
      );
      expect(_tickedOf(_all), ['System voice']);
      expect(find.text('Add a voice'), findsOneWidget);
      // Nothing to make a voice with yet.
      expect(_tappable(tester, 'Add a voice'), isFalse);
      expect(find.text('Download voices'), findsOneWidget);
      expect(find.text(_size), findsOneWidget);
      expect(_tappable(tester, 'Download voices'), isTrue);
      expect(page.downloads.plannedSpeech, ['eng']);
      expect(find.text('Alba'), findsNothing);
    });

    testWidgets('while it is measured, the row is there with no number, and '
        'keeps its height as the size arrives', (tester) async {
      final page = _Page(entitlements: await activeEntitlements());
      final measured = Completer<SpeechPlan?>();
      page.downloads.onPlanSpeech = (_) => measured.future;
      await page.pump(tester);
      final rect = tester.getRect(_row('Download voices'));
      expect(_tappable(tester, 'Download voices'), isFalse);
      expect(find.textContaining('MB'), findsNothing);
      final above = tester.getRect(_row('System voice'));

      measured.complete(fakeSpeechPlan());
      await tester.pumpAndSettle();
      expect(find.text(_size), findsOneWidget);
      expect(tester.getRect(_row('Download voices')), rect);
      expect(tester.getRect(_row('System voice')), above);
      expect(_tappable(tester, 'Download voices'), isTrue);
    });

    testWidgets("when it can't be measured, it says it's unavailable", (
      tester,
    ) async {
      final page = _Page(entitlements: await activeEntitlements());
      page.downloads.onPlanSpeech = (_) async =>
          throw Exception('no connection');
      await page.pump(tester);
      expect(find.text('Unavailable right now'), findsOneWidget);
      expect(_tappable(tester, 'Download voices'), isFalse);
    });

    testWidgets('in offline mode it asks nothing, and needs internet', (
      tester,
    ) async {
      final page = _Page(entitlements: await activeEntitlements());
      final mode = OfflineMode(SettingsStore.inMemory());
      await mode.set(true);
      await page.pump(tester, offline: mode);
      expect(find.text('Needs internet'), findsOneWidget);
      expect(_tappable(tester, 'Download voices'), isFalse);
      expect(page.downloads.plannedSpeech, isEmpty);

      // Offline mode off: it's measured then.
      await mode.set(false);
      await tester.pumpAndSettle();
      expect(page.downloads.plannedSpeech, ['eng']);
      expect(find.text(_size), findsOneWidget);
    });

    testWidgets('for a language the app has no model for, only the system '
        'voice is offered, and nothing is asked', (tester) async {
      tester.platformDispatcher.localeTestValue = const Locale('de');
      addTearDown(tester.platformDispatcher.clearLocaleTestValue);
      final page = _Page(entitlements: await activeEntitlements());
      await page.pump(tester);
      expect(find.text('Built-in voices'), findsNothing);
      expect(find.text('Download voices'), findsNothing);
      expect(page.downloads.plannedSpeech, isEmpty);
      expect(_tickedOf(_all), ['System voice']);
    });

    testWidgets('a release with no model for the language has no row', (
      tester,
    ) async {
      final page = _Page(entitlements: await activeEntitlements());
      page.downloads.onPlanSpeech = (_) async => null;
      await page.pump(tester);
      expect(page.downloads.plannedSpeech, ['eng']);
      expect(find.text('Built-in voices'), findsNothing);
      expect(find.text('Download voices'), findsNothing);
    });

    testWidgets('nothing shows until the data, the setting and the voices '
        'are read', (tester) async {
      final page = _Page(entitlements: await activeEntitlements());
      final opening = Completer<OfflineDownloads?>();
      await page.pump(tester, opening: opening.future);
      expect(find.text('System voice'), findsNothing);
      expect(find.text('Navigation voice'), findsOneWidget);
      opening.complete(page.downloads);
      await tester.pumpAndSettle();
      expect(find.text('System voice'), findsOneWidget);
      expect(find.text(_size), findsOneWidget);
    });
  });

  group('downloading', () {
    testWidgets('Download starts it, its progress shows, and once ready the '
        'built-in voices take its place, with Alba ticked', (tester) async {
      final page = _Page(entitlements: await activeEntitlements());
      await page.pump(tester);
      // The system voice, ticked as the default, tapped: still the default.
      await tester.tap(find.text('System voice'));
      await tester.pumpAndSettle();
      expect(await page.choice, isNull);

      final rect = tester.getRect(_row('Download voices'));
      await tester.tap(find.text('Download voices'));
      await tester.pump();
      expect(page.downloads.startedSpeech.single.language, 'eng');
      expect(await page.settings.get(speechDownloadOffered), isTrue);
      // At once, before the region is there.
      expect(find.text('Downloading…'), findsOneWidget);
      expect(_tappable(tester, 'Download voices'), isFalse);

      page.region(RegionState.downloading, bytesDone: 12 * 1000 * 1000);
      await tester.pump();
      expect(
        find.text(
          'Downloading · ${formatBytes(12 * 1000 * 1000)} of '
          '${formatBytes(62 * 1000 * 1000)}',
        ),
        findsOneWidget,
      );
      expect(tester.getRect(_row('Download voices')), rect);

      page.region(RegionState.installing);
      await tester.pump();
      expect(find.text('Finishing…'), findsOneWidget);
      expect(tester.getRect(_row('Download voices')), rect);

      page.ready();
      await tester.pumpAndSettle();
      expect(find.text('Download voices'), findsNothing);
      expect(_tickedOf(_all), ['Alba']);
      expect(await page.choice, isNull);
      // Add a voice can be used now.
      expect(_tappable(tester, 'Add a voice'), isTrue);
    });

    testWidgets('Retry reads the installed voices again without downloading', (
      tester,
    ) async {
      final page = _Page(entitlements: await activeEntitlements())..ready();
      page.downloads.failRead = true;
      await page.pump(tester);
      expect(find.text('Could not read voices'), findsOneWidget);
      page.downloads.failRead = false;
      await tester.tap(find.text('Retry'));
      await tester.pumpAndSettle();
      expect(page.downloads.retried, isEmpty);
      expect(_tickedOf(_all), ['Alba']);
    });

    testWidgets('another ready notification retries missing files', (
      tester,
    ) async {
      final page = _Page(entitlements: await activeEntitlements())..ready();
      page.downloads.missingFiles = true;
      await page.pump(tester);
      expect(find.text('Finishing…'), findsNothing);
      page.downloads.missingFiles = false;
      page.ready();
      await tester.pumpAndSettle();
      expect(_tickedOf(_all), ['Alba']);
    });

    testWidgets('a failed download says so, and Retry retries it', (
      tester,
    ) async {
      final page = _Page(entitlements: await activeEntitlements());
      page.region(RegionState.downloading);
      await page.pump(tester);
      final rect = tester.getRect(_row('Download voices'));
      // A region already there isn't measured again.
      expect(page.downloads.plannedSpeech, isEmpty);

      page.region(RegionState.failed);
      await tester.pumpAndSettle();
      expect(find.text('Download failed'), findsOneWidget);
      expect(tester.getRect(_row('Download voices')), rect);
      await tester.tap(find.text('Retry'));
      await tester.pumpAndSettle();
      expect(page.downloads.retried, [_speechId]);

      page.region(RegionState.downloading);
      await tester.pumpAndSettle();
      expect(find.text('Retry'), findsNothing);
      expect(tester.getRect(_row('Download voices')), rect);
    });

    testWidgets('on iOS too, the row keeps its height from state to state', (
      tester,
    ) async {
      final page = _Page(entitlements: await activeEntitlements());
      await page.pump(tester, platform: TargetPlatform.iOS);
      final rect = tester.getRect(_row('Download voices'));
      for (final state in [
        RegionState.downloading,
        RegionState.failed,
        RegionState.installing,
      ]) {
        page.region(state);
        await tester.pump();
        await tester.pump();
        expect(tester.getRect(_row('Download voices')), rect, reason: '$state');
      }
    });
  });

  group('with the data', () {
    testWidgets("the built-in voices by name, Kyutai's capitalised, and "
        'Alba ticked with nothing chosen', (tester) async {
      final page = _Page(
        entitlements: await activeEntitlements(),
        builtins: ['peter_yearsley', 'alba', 'bill_boerst'],
      )..ready();
      await page.pump(tester);
      final tops = [
        for (final label in ['Alba', 'Bill Boerst', 'Peter Yearsley'])
          tester.getTopLeft(find.text(label)).dy,
      ];
      expect(tops, [...tops]..sort());
      expect(_tickedOf(_all), ['Alba']);
      expect(find.text('Download voices'), findsNothing);
      expect(page.downloads.plannedSpeech, isEmpty);
    });

    testWidgets('a built-in voice tapped is ticked and chosen at once, and '
        'says the sample', (tester) async {
      final page = _Page(entitlements: await activeEntitlements())..ready();
      await page.pump(tester);
      await tester.tap(find.text('Bill Boerst'));
      await tester.pump();
      expect(_tickedOf(_all), ['Bill Boerst']);
      expect(await page.choice, builtinVoice('bill_boerst'));
      await tester.pumpAndSettle();
      expect(page.said, ['pocket bill_boerst: $navigationVoiceSample']);
      expect(page.player.log, contains('finish'));
      expect(page.focus.log, ['request', 'abandon']);
    });

    testWidgets('the system voice tapped is chosen, and the platform voice '
        'says the sample', (tester) async {
      final page = _Page(entitlements: await activeEntitlements())..ready();
      await page.pump(tester);
      await tester.tap(find.text('System voice'));
      await tester.pumpAndSettle();
      expect(_tickedOf(_all), ['System voice']);
      expect(await page.choice, systemVoice);
      expect(page.said, ['platform: $navigationVoiceSample']);
      expect(page.engine.log, isNot(contains(startsWith('open '))));
    });

    testWidgets('a tap cuts off the sample still being said', (tester) async {
      final page = _Page(entitlements: await activeEntitlements())..ready();
      await page.pump(tester);
      page.engine.stalls = true;
      await tester.tap(find.text('Bill Boerst'));
      await tester.pumpAndSettle();
      final first = page.engine.utterances.single;
      expect(first.ended, isFalse);

      page.engine.stalls = false;
      await tester.tap(find.text('Peter Yearsley'));
      await tester.pumpAndSettle();
      expect(first.cancelled, isTrue);
      expect(page.player.log, contains('stop'));
      expect(page.said, [
        'pocket bill_boerst: $navigationVoiceSample',
        'pocket peter_yearsley: $navigationVoiceSample',
      ]);
      expect(_tickedOf(_all), ['Peter Yearsley']);
    });

    testWidgets('during turn-by-turn, a voice is chosen without a sample', (
      tester,
    ) async {
      final page = _Page(entitlements: await activeEntitlements())..ready();
      final trip = fakeNavigationController()
        ..start(
          route: fakeRoute([
            [1.52, 42.50],
            [1.53, 42.51],
          ]),
          mode: TravelMode.driving,
          wheelchair: false,
        );
      expect(trip.state, isNot(NavigationState.idle));
      await page.pump(tester, navigation: trip);
      await tester.tap(find.text('Bill Boerst'));
      await tester.pumpAndSettle();
      expect(_tickedOf(_all), ['Bill Boerst']);
      expect(await page.choice, builtinVoice('bill_boerst'));
      await tester.tap(find.text('System voice'));
      await tester.pumpAndSettle();
      expect(page.said, isEmpty);
      expect(page.player.log, isEmpty);
      // Its fixes' fake may never say it's stopped them.
      unawaited(trip.end());
      await tester.pumpAndSettle();
    });

    testWidgets('while go mode follows a trip, a voice is chosen without a '
        'sample', (tester) async {
      final page = _Page(entitlements: await activeEntitlements())..ready();
      final go = GoController(
        location: SharedFixes(FakeNavigationLocation()),
        planner: FakePlanner(),
        source: FakeTransit(),
        clock: () => at(0),
      );
      addTearDown(go.dispose);
      final trip = goTrip();
      go.start(
        ConnectionChain(trip.journey),
        destination: trip.destination,
        access: TransitAccess.walking,
      );
      await page.pump(tester, go: go);
      await tester.tap(find.text('Peter Yearsley'));
      await tester.pumpAndSettle();
      expect(await page.choice, builtinVoice('peter_yearsley'));
      expect(page.said, isEmpty);
      unawaited(go.end());
      await tester.pumpAndSettle();
    });

    testWidgets('on iOS, grouped lists under a navigation bar, ticks on the '
        'end', (tester) async {
      final page = _Page(
        entitlements: await activeEntitlements(),
        voices: {'me': 'Mum'},
      )..ready();
      await page.pump(tester, platform: TargetPlatform.iOS);
      expect(find.byType(CupertinoNavigationBar), findsOneWidget);
      expect(find.byType(AppBar), findsNothing);
      expect(find.text('MY VOICES'), findsOneWidget);
      expect(find.text('BUILT-IN VOICES'), findsOneWidget);
      await tester.tap(find.text('Mum'));
      await tester.pumpAndSettle();
      expect(_tickedOf(_all), ['Mum']);
      expect(page.said, ['pocket me: $navigationVoiceSample']);
    });
  });

  group('my voices with premium', () {
    testWidgets('no badge; a voice of mine tapped is chosen, and says the '
        'sample in it', (tester) async {
      final page = _Page(
        entitlements: await activeEntitlements(),
        voices: {'me': 'Mum', 'dad': 'Dad'},
      )..ready();
      await page.pump(tester);
      // By name, before Add a voice.
      final tops = [
        for (final label in ['Dad', 'Mum', 'Add a voice'])
          tester.getTopLeft(find.text(label)).dy,
      ];
      expect(tops, [...tops]..sort());
      expect(_badgeOpacity(tester, 'Mum'), 0);
      expect(_badgeOpacity(tester, 'Add a voice'), 0);
      await tester.tap(find.text('Mum'));
      await tester.pump();
      expect(_tickedOf(_all), ['Mum']);
      expect(find.byType(PaywallSheet), findsNothing);
      await tester.pumpAndSettle();
      expect(await page.choice, userVoice('me'));
      expect(page.said, ['pocket me: $navigationVoiceSample']);
    });

    testWidgets('Add a voice opens the flow that makes one', (tester) async {
      final page = _Page(entitlements: await activeEntitlements())..ready();
      await page.pump(tester);
      await tester.tap(find.text('Add a voice'));
      await tester.pumpAndSettle();
      expect(find.byType(PaywallSheet), findsNothing);
      expect(page.adds, 1);
    });

    testWidgets('without the data, Add a voice does nothing', (tester) async {
      final page = _Page(entitlements: await fakeEntitlements());
      await page.pump(tester);
      await tester.tap(find.text('Add a voice'));
      await tester.pumpAndSettle();
      expect(find.byType(PaywallSheet), findsNothing);
      expect(page.adds, 0);
    });

    testWidgets("during turn-by-turn, Add a voice says it isn't available, "
        'and opens nothing', (tester) async {
      final page = _Page(entitlements: await activeEntitlements())..ready();
      final trip = fakeNavigationController()
        ..start(
          route: fakeRoute([
            [1.52, 42.50],
            [1.53, 42.51],
          ]),
          mode: TravelMode.driving,
          wheelchair: false,
        );
      await page.pump(tester, navigation: trip);
      await tester.tap(find.text('Add a voice'));
      await tester.pump();
      expect(
        find.text("Adding a voice isn't available during a trip"),
        findsOneWidget,
      );
      expect(page.adds, 0);
      // The toast fades by itself.
      await tester.pump(const Duration(seconds: 4));
      await tester.pumpAndSettle();
      unawaited(trip.end());
      await tester.pumpAndSettle();
    });

    testWidgets("while go mode follows a trip, Add a voice says it isn't "
        'available, and opens nothing', (tester) async {
      final page = _Page(entitlements: await activeEntitlements())..ready();
      final go = GoController(
        location: SharedFixes(FakeNavigationLocation()),
        planner: FakePlanner(),
        source: FakeTransit(),
        clock: () => at(0),
      );
      addTearDown(go.dispose);
      final trip = goTrip();
      go.start(
        ConnectionChain(trip.journey),
        destination: trip.destination,
        access: TransitAccess.walking,
      );
      await page.pump(tester, go: go);
      await tester.tap(find.text('Add a voice'));
      await tester.pump();
      expect(
        find.text("Adding a voice isn't available during a trip"),
        findsOneWidget,
      );
      expect(page.adds, 0);
      await tester.pump(const Duration(seconds: 4));
      await tester.pumpAndSettle();
      unawaited(go.end());
      await tester.pumpAndSettle();
    });
  });

  group('my voices without premium', () {
    testWidgets('a badge on each, and a voice of mine chosen speaks as Alba, '
        'kept for when premium is back', (tester) async {
      final service = FakePurchases();
      final page = _Page(
        entitlements: await fakeEntitlements(service),
        voices: {'me': 'Mum'},
      )..ready();
      await page.settings.set(navigationVoice, userVoice('me'));
      await page.pump(tester);
      expect(_badgeOpacity(tester, 'Mum'), 1);
      expect(_badgeOpacity(tester, 'Add a voice'), 1);
      expect(_tickedOf(_all), ['Alba']);

      // Premium back, from anywhere: the voice is ticked again.
      service.update(const PremiumInfo(active: true));
      await tester.pumpAndSettle();
      expect(_tickedOf(_all), ['Mum']);
      expect(_badgeOpacity(tester, 'Mum'), 0);
    });

    testWidgets('a voice of mine opens the paywall; closed, nothing is '
        'chosen', (tester) async {
      final page = _Page(
        entitlements: await fakeEntitlements(),
        voices: {'me': 'Mum'},
      )..ready();
      await page.pump(tester);
      await tester.tap(find.text('Mum'));
      await tester.pumpAndSettle();
      expect(find.byType(PaywallSheet), findsOneWidget);
      expect(find.text(PremiumFeature.userVoices.pitch), findsOneWidget);
      await tester.tapAt(const Offset(10, 10));
      await tester.pumpAndSettle();
      expect(find.byType(PaywallSheet), findsNothing);
      expect(await page.choice, isNull);
      expect(_tickedOf(_all), ['Alba']);
      expect(page.said, isEmpty);
    });

    testWidgets('a voice of mine, bought in the paywall, is chosen and says '
        'the sample', (tester) async {
      final service = FakePurchases();
      final page = _Page(
        entitlements: await fakeEntitlements(service),
        voices: {'me': 'Mum'},
      )..ready();
      await page.pump(tester);
      await tester.tap(find.text('Mum'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Start free trial'));
      await tester.pump();
      service.purchaseSucceeds();
      await tester.pumpAndSettle();
      expect(find.byType(PaywallSheet), findsNothing);
      expect(await page.choice, userVoice('me'));
      expect(_tickedOf(_all), ['Mum']);
      expect(page.said, ['pocket me: $navigationVoiceSample']);
    });

    testWidgets('Add a voice opens the paywall, and the flow once bought', (
      tester,
    ) async {
      final service = FakePurchases();
      final page = _Page(entitlements: await fakeEntitlements(service))
        ..ready();
      await page.pump(tester);
      await tester.tap(find.text('Add a voice'));
      await tester.pumpAndSettle();
      expect(find.byType(PaywallSheet), findsOneWidget);
      expect(page.adds, 0);
      await tester.tap(find.text('Start free trial'));
      await tester.pump();
      service.purchaseSucceeds();
      await tester.pumpAndSettle();
      expect(page.adds, 1);
    });

    testWidgets('a trip started while the paywall was open: Add a voice, '
        "bought, says it isn't available, and opens nothing", (tester) async {
      final service = FakePurchases();
      final page = _Page(entitlements: await fakeEntitlements(service))
        ..ready();
      final trip = fakeNavigationController();
      await page.pump(tester, navigation: trip);
      await tester.tap(find.text('Add a voice'));
      await tester.pumpAndSettle();
      expect(find.byType(PaywallSheet), findsOneWidget);
      trip.start(
        route: fakeRoute([
          [1.52, 42.50],
          [1.53, 42.51],
        ]),
        mode: TravelMode.driving,
        wheelchair: false,
      );
      await tester.tap(find.text('Start free trial'));
      await tester.pump();
      service.purchaseSucceeds();
      await tester.pumpAndSettle();
      expect(
        find.text("Adding a voice isn't available during a trip"),
        findsOneWidget,
      );
      expect(page.adds, 0);
      await tester.pump(const Duration(seconds: 4));
      await tester.pumpAndSettle();
      unawaited(trip.end());
      await tester.pumpAndSettle();
    });

    testWidgets('Add a voice, the paywall closed, opens nothing', (
      tester,
    ) async {
      final page = _Page(entitlements: await fakeEntitlements())..ready();
      await page.pump(tester);
      await tester.tap(find.text('Add a voice'));
      await tester.pumpAndSettle();
      await tester.tapAt(const Offset(10, 10));
      await tester.pumpAndSettle();
      expect(page.adds, 0);
    });
  });

  group('deleting a voice of mine', () {
    Future<void> menuDelete(WidgetTester tester, String name) async {
      await tester.tap(
        find.descendant(
          of: _row(name),
          matching: find.byTooltip('More options'),
        ),
      );
      await tester.pumpAndSettle();
      await tester.tap(find.text('Delete'));
      await tester.pumpAndSettle();
      expect(find.text('Delete “$name”?'), findsOneWidget);
    }

    testWidgets('from its menu, asked first; the one chosen goes back to the '
        'default', (tester) async {
      final page = _Page(
        entitlements: await activeEntitlements(),
        voices: {'me': 'Mum', 'dad': 'Dad'},
      )..ready();
      await page.settings.set(navigationVoice, userVoice('me'));
      await page.pump(tester);
      expect(_tickedOf(_all), ['Mum']);

      await menuDelete(tester, 'Mum');
      await tester.tap(find.text('Delete'));
      await tester.pumpAndSettle();
      expect(page.voices.deleted, ['me']);
      expect(find.text('Mum'), findsNothing);
      expect(await page.choice, isNull);
      expect(_tickedOf(_all), ['Alba']);
    });

    testWidgets('Cancel keeps it', (tester) async {
      final page = _Page(
        entitlements: await activeEntitlements(),
        voices: {'me': 'Mum'},
      )..ready();
      await page.pump(tester);
      await menuDelete(tester, 'Mum');
      await tester.tap(find.text('Cancel'));
      await tester.pumpAndSettle();
      expect(page.voices.deleted, isEmpty);
      expect(find.text('Mum'), findsOneWidget);
    });

    testWidgets('one not chosen leaves the setting alone', (tester) async {
      final page = _Page(
        entitlements: await activeEntitlements(),
        voices: {'me': 'Mum', 'dad': 'Dad'},
      )..ready();
      await page.settings.set(navigationVoice, userVoice('me'));
      await page.pump(tester);
      await menuDelete(tester, 'Dad');
      await tester.tap(find.text('Delete'));
      await tester.pumpAndSettle();
      expect(page.voices.deleted, ['dad']);
      expect(await page.choice, userVoice('me'));
    });

    testWidgets('without premium too: it is your data', (tester) async {
      final page = _Page(
        entitlements: await fakeEntitlements(),
        voices: {'me': 'Mum'},
      )..ready();
      await page.pump(tester);
      await menuDelete(tester, 'Mum');
      expect(find.byType(PaywallSheet), findsNothing);
      await tester.tap(find.text('Delete'));
      await tester.pumpAndSettle();
      expect(page.voices.deleted, ['me']);
    });

    testWidgets("on iOS, swiped left to Delete, asked first", (tester) async {
      final page = _Page(
        entitlements: await activeEntitlements(),
        voices: {'me': 'Mum'},
      )..ready();
      await page.settings.set(navigationVoice, userVoice('me'));
      await page.pump(tester, platform: TargetPlatform.iOS);
      expect(find.byTooltip('More options'), findsNothing);
      await tester.drag(find.text('Mum'), const Offset(-120, 0));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Delete'));
      await tester.pumpAndSettle();
      expect(find.text('Delete “Mum”?'), findsOneWidget);
      await tester.tap(find.text('Delete').last);
      await tester.pumpAndSettle();
      expect(page.voices.deleted, ['me']);
      expect(find.text('Mum'), findsNothing);
      expect(await page.choice, isNull);
    });

    // Over several frames, as a finger does: the pane that deletes is built
    // once the row is past its actions.
    Future<void> swipeAway(WidgetTester tester) async {
      await tester.timedDrag(
        find.text('Mum'),
        const Offset(-400, 0),
        const Duration(milliseconds: 300),
      );
      await tester.pumpAndSettle();
    }

    testWidgets('on iOS, swiped all the way, asked first; Cancel puts it '
        'back', (tester) async {
      final page = _Page(
        entitlements: await activeEntitlements(),
        voices: {'me': 'Mum'},
      )..ready();
      await page.pump(tester, platform: TargetPlatform.iOS);
      await swipeAway(tester);
      expect(find.text('Delete “Mum”?'), findsOneWidget);
      await tester.tap(find.text('Cancel'));
      await tester.pumpAndSettle();
      expect(page.voices.deleted, isEmpty);
      expect(find.text('Mum'), findsOneWidget);

      await swipeAway(tester);
      await tester.tap(find.text('Delete').last);
      await tester.pumpAndSettle();
      expect(page.voices.deleted, ['me']);
      expect(find.text('Mum'), findsNothing);
    });
  });

  group('speed and pitch', () {
    final speed = find.byType(Slider).first;
    final pitch = find.byType(Slider).last;

    /// [text] where it's shown, not where room is kept for it beside a slider.
    Finder shown(String text) => find.byElementPredicate(
      (e) =>
          e.widget is Text &&
          (e.widget as Text).data == text &&
          e.findAncestorWidgetOfExactType<Visibility>()?.visible != false,
    );

    testWidgets('a failed save restores the last saved speed and warns', (
      tester,
    ) async {
      final page = _Page(entitlements: await activeEntitlements())..ready();
      await page.settings.set(navigationVoiceSpeed, 1.5);
      await page.pump(tester);
      page.settings.beforeWrite = (key) => key == navigationVoiceSpeed.key
          ? Future.error(StateError('full'))
          : null;
      await tester.drag(speed, const Offset(-1000, 0));
      await tester.pumpAndSettle();
      expect(shown('1.5×'), findsOneWidget);
      expect(find.text("Couldn't save voice speed"), findsOneWidget);
      expect(page.said, isEmpty);
      await tester.pump(const Duration(seconds: 4));
      await tester.pumpAndSettle();
      await tester.drag(pitch, const Offset(1000, 0));
      await tester.pumpAndSettle();
      expect(page.said, [
        'pocket alba: $navigationVoiceSample (speed 1.5, pitch 6.0)',
      ]);
    });

    testWidgets('an older failed save leaves a newer pitch alone', (
      tester,
    ) async {
      final page = _Page(entitlements: await activeEntitlements())..ready();
      await page.pump(tester);
      final first = Completer<void>();
      page.settings.beforeWrite = (key) =>
          key == navigationVoicePitch.key ? first.future : null;
      await tester.drag(pitch, const Offset(-1000, 0));
      await tester.pumpAndSettle();
      page.settings.beforeWrite = null;
      await tester.drag(pitch, const Offset(1000, 0));
      await tester.pumpAndSettle();
      first.completeError(StateError('full'));
      await tester.pumpAndSettle();
      expect(shown('+6'), findsOneWidget);
      expect(await page.settings.get(navigationVoicePitch), 6.0);
      expect(find.text("Couldn't save voice pitch"), findsNothing);
    });

    Future<double> stored(_Page page, Setting<double> setting) =>
        page.settings.get(setting);

    /// The rows above the sliders, where they are.
    List<Rect> rowsAbove(WidgetTester tester) => [
      for (final label in [
        'Mum',
        'Add a voice',
        'System voice',
        'Alba',
        'Bill Boerst',
        'Peter Yearsley',
      ])
        tester.getRect(_row(label)),
    ];

    testWidgets('not offered while the system voice speaks: without the '
        'data, or chosen', (tester) async {
      final page = _Page(entitlements: await activeEntitlements());
      await page.pump(tester);
      expect(_tickedOf(_all), ['System voice']);
      expect(find.text('Speed'), findsNothing);
      expect(find.text('Pitch'), findsNothing);
      expect(find.byType(Slider), findsNothing);

      page.ready();
      await page.settings.set(navigationVoice, systemVoice);
      await tester.pumpAndSettle();
      expect(find.text('Alba'), findsOneWidget);
      expect(_tickedOf(_all), ['System voice']);
      expect(find.byType(Slider), findsNothing);
    });

    testWidgets('not offered for a language the app has no model for', (
      tester,
    ) async {
      tester.platformDispatcher.localeTestValue = const Locale('de');
      addTearDown(tester.platformDispatcher.clearLocaleTestValue);
      final page = _Page(entitlements: await activeEntitlements());
      await page.pump(tester);
      expect(find.byType(Slider), findsNothing);
    });

    testWidgets('with a built-in voice speaking, Speed then Pitch at the end, '
        'at 1.2× and 0 unset', (tester) async {
      final page = _Page(entitlements: await activeEntitlements())..ready();
      await page.pump(tester);
      expect(_tickedOf(_all), ['Alba']);
      final speedTop = tester.getTopLeft(find.text('Speed')).dy;
      expect(
        tester.getBottomLeft(_row('Peter Yearsley')).dy,
        lessThan(speedTop),
      );
      expect(speedTop, lessThan(tester.getTopLeft(find.text('Pitch')).dy));
      expect(shown('1.2×'), findsOneWidget);
      expect(shown('0'), findsOneWidget);
      // 0.8 to 2 in tenths, -6 to 6 in semitones: 1.2 and 0 are stops 4 and 6.
      expect(tester.widget<Slider>(speed).divisions, 12);
      expect(tester.widget<Slider>(speed).value, 4);
      expect(tester.widget<Slider>(pitch).divisions, 12);
      expect(tester.widget<Slider>(pitch).value, 6);
    });

    testWidgets('with a voice of mine speaking, at the speed and pitch '
        'stored', (tester) async {
      final page = _Page(
        entitlements: await activeEntitlements(),
        voices: {'me': 'Mum'},
      )..ready();
      await page.settings.set(navigationVoice, userVoice('me'));
      await page.settings.set(navigationVoiceSpeed, 1.5);
      await page.settings.set(navigationVoicePitch, -3.0);
      await page.pump(tester);
      expect(_tickedOf(_all), ['Mum']);
      expect(shown('1.5×'), findsOneWidget);
      expect(shown('−3'), findsOneWidget);
      expect(tester.widget<Slider>(speed).value, 7);
      expect(tester.widget<Slider>(pitch).value, 3);
    });

    testWidgets('dragged, the value shows as it moves and nothing is stored '
        'or said; let go, it is stored, and the voice speaking says the '
        'sample once at it', (tester) async {
      final page = _Page(entitlements: await activeEntitlements())..ready();
      await page.pump(tester);
      final gesture = await tester.startGesture(tester.getCenter(speed));
      await gesture.moveBy(const Offset(-1000, 0));
      await tester.pump();
      expect(shown('0.8×'), findsOneWidget);
      await gesture.moveBy(const Offset(2000, 0));
      await tester.pump();
      expect(shown('2.0×'), findsOneWidget);
      expect(shown('1.2×'), findsNothing);
      await tester.pump(const Duration(seconds: 1));
      expect(await stored(page, navigationVoiceSpeed), defaultVoiceSpeed);
      expect(page.said, isEmpty);

      await gesture.up();
      await tester.pumpAndSettle();
      expect(await stored(page, navigationVoiceSpeed), 2.0);
      expect(shown('2.0×'), findsOneWidget);
      expect(page.said, [
        'pocket alba: $navigationVoiceSample (speed 2.0, pitch 0.0)',
      ]);
      // The choice of voice is left as it was.
      expect(await page.choice, isNull);

      await tester.drag(pitch, const Offset(-1000, 0));
      await tester.pumpAndSettle();
      expect(await stored(page, navigationVoicePitch), -6.0);
      expect(shown('−6'), findsOneWidget);
      expect(page.said, [
        'pocket alba: $navigationVoiceSample (speed 2.0, pitch 0.0)',
        'pocket alba: $navigationVoiceSample (speed 2.0, pitch -6.0)',
      ]);
    });

    testWidgets('a tap on the track is stored and says the sample, in the '
        'voice chosen', (tester) async {
      final page = _Page(entitlements: await activeEntitlements())..ready();
      await page.settings.set(navigationVoice, builtinVoice('bill_boerst'));
      await page.pump(tester);
      await tester.tapAt(tester.getCenter(pitch));
      await tester.pumpAndSettle();
      // The middle of the pitch's track is its own.
      expect(await stored(page, navigationVoicePitch), 0.0);
      await tester.tapAt(
        tester.getRect(pitch).centerRight - const Offset(1, 0),
      );
      await tester.pumpAndSettle();
      expect(await stored(page, navigationVoicePitch), 6.0);
      expect(shown('+6'), findsOneWidget);
      expect(page.said, [
        'pocket bill_boerst: $navigationVoiceSample',
        'pocket bill_boerst: $navigationVoiceSample (speed 1.2, pitch 6.0)',
      ]);
    });

    testWidgets('a second let go cuts off the sample still being said', (
      tester,
    ) async {
      final page = _Page(entitlements: await activeEntitlements())..ready();
      await page.pump(tester);
      page.engine.stalls = true;
      await tester.drag(speed, const Offset(1000, 0));
      await tester.pumpAndSettle();
      final first = page.engine.utterances.single;
      expect(first.ended, isFalse);

      page.engine.stalls = false;
      await tester.drag(speed, const Offset(-1000, 0));
      await tester.pumpAndSettle();
      expect(first.cancelled, isTrue);
      expect(page.player.log, contains('stop'));
      expect(page.said, [
        'pocket alba: $navigationVoiceSample (speed 2.0, pitch 0.0)',
        'pocket alba: $navigationVoiceSample (speed 0.8, pitch 0.0)',
      ]);
    });

    testWidgets('during a trip, let go, the value is stored and nothing is '
        'said', (tester) async {
      final page = _Page(entitlements: await activeEntitlements())..ready();
      final trip = fakeNavigationController()
        ..start(
          route: fakeRoute([
            [1.52, 42.50],
            [1.53, 42.51],
          ]),
          mode: TravelMode.driving,
          wheelchair: false,
        );
      await page.pump(tester, navigation: trip);
      await tester.drag(speed, const Offset(1000, 0));
      await tester.pumpAndSettle();
      expect(await stored(page, navigationVoiceSpeed), 2.0);
      expect(page.said, isEmpty);
      expect(page.player.log, isEmpty);
      unawaited(trip.end());
      await tester.pumpAndSettle();
    });

    testWidgets('coming and going as voices are tapped, they move nothing '
        'above them', (tester) async {
      final page = _Page(
        entitlements: await activeEntitlements(),
        voices: {'me': 'Mum'},
      )..ready();
      await page.pump(tester);
      expect(find.byType(Slider), findsNWidgets(2));
      final rows = rowsAbove(tester);

      await tester.tap(find.text('System voice'));
      await tester.pump();
      expect(find.byType(Slider), findsNothing);
      expect(rowsAbove(tester), rows);
      await tester.pumpAndSettle();
      expect(rowsAbove(tester), rows);

      await tester.tap(find.text('Mum'));
      await tester.pump();
      expect(find.byType(Slider), findsNWidgets(2));
      expect(rowsAbove(tester), rows);
      await tester.pumpAndSettle();
      expect(rowsAbove(tester), rows);
    });

    testWidgets('dragging moves nothing but the thumb and the value', (
      tester,
    ) async {
      final page = _Page(entitlements: await activeEntitlements())..ready();
      await page.pump(tester);
      final sliders = [tester.getRect(speed), tester.getRect(pitch)];
      final titles = [
        tester.getRect(find.text('Speed')),
        tester.getRect(find.text('Pitch')),
      ];
      final gesture = await tester.startGesture(tester.getCenter(pitch));
      for (final dx in [-1000.0, 30.0, 30.0, 30.0, 2000.0]) {
        await gesture.moveBy(Offset(dx, 0));
        await tester.pump();
        expect([tester.getRect(speed), tester.getRect(pitch)], sliders);
        expect([
          tester.getRect(find.text('Speed')),
          tester.getRect(find.text('Pitch')),
        ], titles);
      }
      await gesture.up();
      await tester.pumpAndSettle();
      expect([tester.getRect(speed), tester.getRect(pitch)], sliders);
    });

    testWidgets('to a screen reader, each is a slider that steps from stop to '
        'stop, stored and said at each', (tester) async {
      final handle = tester.ensureSemantics();
      final page = _Page(entitlements: await activeEntitlements())..ready();
      await page.settings.set(navigationVoiceSpeed, maxVoiceSpeed);
      await page.pump(tester);
      final speedNode = find.bySemanticsLabel('Speed');
      final pitchNode = find.bySemanticsLabel('Pitch');
      expect(
        tester.getSemantics(speedNode),
        isSemantics(
          label: 'Speed',
          isSlider: true,
          value: '2.0×',
          decreasedValue: '1.9×',
          hasIncreaseAction: false,
          hasDecreaseAction: true,
        ),
      );
      expect(
        tester.getSemantics(pitchNode),
        isSemantics(
          label: 'Pitch',
          isSlider: true,
          value: '0',
          increasedValue: '+1',
          decreasedValue: '−1',
          hasIncreaseAction: true,
          hasDecreaseAction: true,
        ),
      );

      void act(Finder finder, SemanticsAction action) {
        final node = tester.getSemantics(finder);
        node.owner!.performAction(node.id, action);
      }

      act(speedNode, SemanticsAction.decrease);
      await tester.pumpAndSettle();
      expect(await stored(page, navigationVoiceSpeed), 1.9);
      expect(tester.getSemantics(speedNode).value, '1.9×');
      act(pitchNode, SemanticsAction.decrease);
      await tester.pumpAndSettle();
      expect(await stored(page, navigationVoicePitch), -1.0);
      act(pitchNode, SemanticsAction.increase);
      await tester.pumpAndSettle();
      act(pitchNode, SemanticsAction.increase);
      await tester.pumpAndSettle();
      expect(await stored(page, navigationVoicePitch), 1.0);
      expect(tester.getSemantics(pitchNode).value, '+1');
      expect(page.said, [
        'pocket alba: $navigationVoiceSample (speed 1.9, pitch 0.0)',
        'pocket alba: $navigationVoiceSample (speed 1.9, pitch -1.0)',
        'pocket alba: $navigationVoiceSample (speed 1.9, pitch 0.0)',
        'pocket alba: $navigationVoiceSample (speed 1.9, pitch 1.0)',
      ]);
      handle.dispose();
    });

    testWidgets('from the keyboard, an arrow steps it, stored and said at '
        'each', (tester) async {
      final page = _Page(entitlements: await activeEntitlements())..ready();
      await page.pump(tester);
      // The slider's own focus, as Tab would give it.
      tester
          .widget<Focus>(
            find.descendant(
              of: speed,
              matching: find.byWidgetPredicate(
                (w) => w is Focus && w.focusNode != null,
              ),
            ),
          )
          .focusNode!
          .requestFocus();
      await tester.pump();
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowRight);
      await tester.pumpAndSettle();
      expect(await stored(page, navigationVoiceSpeed), 1.3);
      expect(shown('1.3×'), findsOneWidget);
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowLeft);
      await tester.pumpAndSettle();
      expect(await stored(page, navigationVoiceSpeed), 1.2);
      expect(page.said, [
        'pocket alba: $navigationVoiceSample (speed 1.3, pitch 0.0)',
        'pocket alba: $navigationVoiceSample',
      ]);
    });

    testWidgets('on iOS, Cupertino sliders: the thumb dragged is stored as '
        "it's let go, and says the sample", (tester) async {
      final page = _Page(entitlements: await activeEntitlements())..ready();
      await page.pump(tester, platform: TargetPlatform.iOS);
      expect(find.byType(Slider), findsNothing);
      final sliders = find.byType(CupertinoSlider);
      expect(sliders, findsNWidgets(2));
      expect(tester.widget<CupertinoSlider>(sliders.first).value, 4);
      // The thumb is 14 in radius, 8 in from each end of the slider: at 1.2×, a
      // third of the way.
      final rect = tester.getRect(sliders.first);
      final thumb = Offset(
        rect.left + 22 + (rect.width - 44) / 3,
        rect.center.dy,
      );
      final gesture = await tester.startGesture(thumb);
      // Past the slop first: the drag starts there, and moves from then on.
      await gesture.moveBy(const Offset(20, 0));
      await tester.pump();
      await gesture.moveBy(const Offset(1000, 0));
      await tester.pump();
      expect(shown('2.0×'), findsOneWidget);
      expect(await stored(page, navigationVoiceSpeed), defaultVoiceSpeed);
      await gesture.up();
      await tester.pumpAndSettle();
      expect(await stored(page, navigationVoiceSpeed), 2.0);
      expect(page.said, [
        'pocket alba: $navigationVoiceSample (speed 2.0, pitch 0.0)',
      ]);
    });
  });
}
