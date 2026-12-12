import 'dart:async';

import 'package:cardinal/directions/connections.dart';
import 'package:cardinal/directions/route_source.dart' show TravelMode;
import 'package:cardinal/directions/transit_plan.dart' show TransitAccess;
import 'package:cardinal/go/go_controller.dart';
import 'package:cardinal/navigation/navigation_controller.dart';
import 'package:cardinal/navigation/shared_fixes.dart';
import 'package:cardinal/offline/downloads/bucket.dart';
import 'package:cardinal/offline/downloads/database.dart';
import 'package:cardinal/offline/downloads/plan.dart';
import 'package:cardinal/offline/format.dart';
import 'package:cardinal/offline/offline_mode.dart';
import 'package:cardinal/speech/speech_download.dart';
import 'package:cardinal/store/store.dart';
import 'package:cardinal/ui/adaptive.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:geolocator/geolocator.dart' show LocationPermission;
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../fakes/fake_app.dart';
import '../fakes/fake_downloads.dart';
import '../fakes/fake_location.dart';
import '../fakes/fake_navigation.dart';
import '../fakes/fake_routes.dart';
import '../fakes/fake_transit.dart';
import '../go/go_fakes.dart';
import '../go/go_journey.dart';

const _prompt =
    'Cardinal Maps needs to download some data for speech synthesis';

/// The fake plan's size, as the prompt shows it.
final _size = formatBytes(fakeSpeechPlan().bytes);

/// Starts the app with the speech prompt, over [store] and [downloads], with offline
/// mode [offline]; anything else as [pumpFakeApp] takes it.
Future<GoRouter> _launch(
  WidgetTester tester, {
  required Store store,
  required FakeOfflineDownloads? downloads,
  bool offline = false,
  bool offerWelcome = false,
  bool locationButton = false,
  FakeLocation? locationSource,
  NavigationController? navigation,
  GoController? go,
}) => pumpFakeApp(
  tester,
  store: store,
  downloads: Future.value(downloads),
  offlineMode: OfflineMode.fixed(offline),
  offerSpeech: true,
  offerWelcome: offerWelcome,
  locationButton: locationButton,
  locationSource: locationSource,
  navigation: navigation,
  go: go,
);

/// Ends the app, so the next [_launch] starts it anew.
Future<void> _quit(WidgetTester tester) async {
  await tester.pumpWidget(const SizedBox());
  await tester.pumpAndSettle();
}

void main() {
  testWidgets('not asked yet: it opens at startup with the size, and Download '
      'starts the download', (tester) async {
    final store = fakeStore();
    final downloads = FakeOfflineDownloads();
    await _launch(tester, store: store, downloads: downloads);
    expect(find.text(_prompt), findsOneWidget);
    expect(find.text(_size), findsOneWidget);
    expect(find.text('Not now'), findsOneWidget);
    // The device's language, as the release names it.
    expect(downloads.plannedSpeech, ['eng']);

    await tester.tap(find.text('Download'));
    await tester.pumpAndSettle();
    expect(find.text(_prompt), findsNothing);
    expect(downloads.startedSpeech.single.language, 'eng');
    expect(await store.settings.get(speechDownloadOffered), isTrue);

    // Downloading: never offered again, and nothing is asked of the network.
    await _quit(tester);
    downloads.emit([
      fakeRegion(200, kind: RegionKind.speech, state: RegionState.downloading),
    ]);
    await _launch(tester, store: store, downloads: downloads);
    expect(find.text(_prompt), findsNothing);
    expect(downloads.plannedSpeech, hasLength(1));
  });

  testWidgets('declined with Not now: nothing downloads, and it never opens '
      'again', (tester) async {
    final store = fakeStore();
    final downloads = FakeOfflineDownloads();
    await _launch(tester, store: store, downloads: downloads);
    await tester.tap(find.text('Not now'));
    await tester.pumpAndSettle();
    expect(find.text(_prompt), findsNothing);
    expect(downloads.startedSpeech, isEmpty);
    expect(await store.settings.get(speechDownloadOffered), isTrue);

    await _quit(tester);
    await _launch(tester, store: store, downloads: downloads);
    expect(find.text(_prompt), findsNothing);
    expect(downloads.plannedSpeech, hasLength(1));
    expect(downloads.startedSpeech, isEmpty);
  });

  testWidgets('dismissing it declines too', (tester) async {
    final store = fakeStore();
    final downloads = FakeOfflineDownloads();
    await _launch(tester, store: store, downloads: downloads);
    await tester.tapAt(const Offset(10, 10));
    await tester.pumpAndSettle();
    expect(find.text(_prompt), findsNothing);
    expect(downloads.startedSpeech, isEmpty);
    expect(await store.settings.get(speechDownloadOffered), isTrue);
  });

  testWidgets('it opens only once measured, with its size from the first '
      'frame', (tester) async {
    final store = fakeStore();
    final measured = Completer<SpeechPlan?>();
    final downloads = FakeOfflineDownloads()
      ..onPlanSpeech = (_) => measured.future;
    await _launch(tester, store: store, downloads: downloads);
    expect(downloads.plannedSpeech, ['eng']);
    expect(find.text(_prompt), findsNothing);

    measured.complete(fakeSpeechPlan());
    await tester.pump();
    await tester.pump();
    expect(find.text(_prompt), findsOneWidget);
    expect(find.text(_size), findsOneWidget);
    final message = tester.getTopLeft(find.text(_prompt));
    final size = tester.getTopLeft(find.text(_size));
    await tester.pumpAndSettle();
    // The sheet slid up as a whole: nothing in it moved against the rest.
    expect(
      tester.getTopLeft(find.text(_size)) -
          tester.getTopLeft(find.text(_prompt)),
      size - message,
    );
  });

  testWidgets('declined, it stays shut', (tester) async {
    final store = fakeStore();
    await store.settings.set(speechDownloadOffered, true);
    final downloads = FakeOfflineDownloads();
    await _launch(tester, store: store, downloads: downloads);
    expect(find.text(_prompt), findsNothing);
    expect(downloads.plannedSpeech, isEmpty);
  });

  testWidgets('downloading, failed or ready, it stays shut', (tester) async {
    for (final state in [
      RegionState.downloading,
      RegionState.installing,
      RegionState.failed,
      RegionState.ready,
    ]) {
      final store = fakeStore();
      final downloads = FakeOfflineDownloads()
        ..emit([fakeRegion(7, kind: RegionKind.speech, state: state)]);
      await _launch(tester, store: store, downloads: downloads);
      expect(find.text(_prompt), findsNothing, reason: state.name);
      expect(downloads.plannedSpeech, isEmpty, reason: state.name);
      expect(await store.settings.get(speechDownloadOffered), isFalse);
      await _quit(tester);
    }
  });

  testWidgets(
    'in offline mode nothing is asked or opened; it opens on the first '
    'launch with offline mode off',
    (tester) async {
      final store = fakeStore();
      final downloads = FakeOfflineDownloads();
      await _launch(tester, store: store, downloads: downloads, offline: true);
      expect(find.text(_prompt), findsNothing);
      expect(downloads.plannedSpeech, isEmpty);
      await _quit(tester);
      await _launch(tester, store: store, downloads: downloads, offline: true);
      expect(downloads.plannedSpeech, isEmpty);
      expect(await store.settings.get(speechDownloadOffered), isFalse);

      await _quit(tester);
      await _launch(tester, store: store, downloads: downloads);
      expect(find.text(_prompt), findsOneWidget);
    },
  );

  testWidgets("when the size can't be read it stays shut, and the next launch "
      'tries again', (tester) async {
    final store = fakeStore();
    final downloads = FakeOfflineDownloads()
      ..onPlanSpeech = (_) async =>
          throw const BucketError('latest.json', null, 'timed out');
    await _launch(tester, store: store, downloads: downloads);
    expect(find.text(_prompt), findsNothing);
    expect(downloads.plannedSpeech, ['eng']);
    expect(await store.settings.get(speechDownloadOffered), isFalse);

    await _quit(tester);
    downloads.onPlanSpeech = null;
    await _launch(tester, store: store, downloads: downloads);
    expect(find.text(_prompt), findsOneWidget);
  });

  group('keyed on the device language', () {
    tearDown(
      () => TestWidgetsFlutterBinding.instance.platformDispatcher
          .clearLocaleTestValue(),
    );

    testWidgets("a language the release has no model for isn't asked, until "
        'it has one', (tester) async {
      tester.platformDispatcher.localeTestValue = const Locale('de', 'DE');
      final store = fakeStore();
      // English only, as the release says.
      final downloads = FakeOfflineDownloads()
        ..onPlanSpeech = (language) async =>
            language == 'eng' ? fakeSpeechPlan() : null;
      await _launch(tester, store: store, downloads: downloads);
      expect(downloads.plannedSpeech, ['deu']);
      expect(find.text(_prompt), findsNothing);
      expect(await store.settings.get(speechDownloadOffered), isFalse);

      // A release with German.
      await _quit(tester);
      downloads.onPlanSpeech = (language) async =>
          fakeSpeechPlan(language: language!);
      await _launch(tester, store: store, downloads: downloads);
      expect(find.text(_prompt), findsOneWidget);
      await tester.tap(find.text('Download'));
      await tester.pumpAndSettle();
      expect(downloads.startedSpeech.single.language, 'deu');
    });

    testWidgets('a language with no ISO 639-3 code asks nothing', (
      tester,
    ) async {
      tester.platformDispatcher.localeTestValue = const Locale('zz');
      final downloads = FakeOfflineDownloads();
      await _launch(tester, store: fakeStore(), downloads: downloads);
      expect(find.text(_prompt), findsNothing);
      expect(downloads.plannedSpeech, isEmpty);
    });
  });

  group('over a trip', () {
    NavigationController navigating() {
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
      return trip;
    }

    testWidgets('it stays shut during turn-by-turn, asking nothing, and opens '
        'on the next launch without one', (tester) async {
      final store = fakeStore();
      final downloads = FakeOfflineDownloads();
      final trip = navigating();
      await _launch(
        tester,
        store: store,
        downloads: downloads,
        navigation: trip,
      );
      expect(find.text(_prompt), findsNothing);
      expect(downloads.plannedSpeech, isEmpty);
      expect(await store.settings.get(speechDownloadOffered), isFalse);
      // Its fixes' fake may never say it's stopped them.
      unawaited(trip.end());
      await tester.pumpAndSettle();

      await _quit(tester);
      await _launch(tester, store: store, downloads: downloads);
      expect(find.text(_prompt), findsOneWidget);
    });

    testWidgets('it stays shut if a trip starts while it is measured', (
      tester,
    ) async {
      final store = fakeStore();
      final measured = Completer<SpeechPlan?>();
      final downloads = FakeOfflineDownloads()
        ..onPlanSpeech = (_) => measured.future;
      final trip = fakeNavigationController();
      await _launch(
        tester,
        store: store,
        downloads: downloads,
        navigation: trip,
      );
      trip.start(
        route: fakeRoute([
          [1.52, 42.50],
          [1.53, 42.51],
        ]),
        mode: TravelMode.driving,
        wheelchair: false,
      );
      measured.complete(fakeSpeechPlan());
      await tester.pumpAndSettle();
      expect(find.text(_prompt), findsNothing);
      expect(await store.settings.get(speechDownloadOffered), isFalse);
      // Its fixes' fake may never say it's stopped them.
      unawaited(trip.end());
      await tester.pumpAndSettle();
    });

    testWidgets('it stays shut while go mode follows a trip', (tester) async {
      final store = fakeStore();
      final downloads = FakeOfflineDownloads();
      final transit = FakeTransit();
      final go = GoController(
        location: SharedFixes(FakeNavigationLocation()),
        planner: FakePlanner(),
        source: transit,
        clock: () => at(0),
      );
      addTearDown(go.dispose);
      final trip = goTrip();
      go.start(
        ConnectionChain(trip.journey),
        destination: trip.destination,
        access: TransitAccess.walking,
      );
      await _launch(tester, store: store, downloads: downloads, go: go);
      expect(find.text(_prompt), findsNothing);
      expect(downloads.plannedSpeech, isEmpty);
      expect(await store.settings.get(speechDownloadOffered), isFalse);
      unawaited(go.end());
      await tester.pumpAndSettle();
    });
  });

  group('with other prompts', () {
    testWidgets('it opens after the welcome and the offer of your location are '
        'answered', (tester) async {
      final store = fakeStore();
      final downloads = FakeOfflineDownloads();
      await _launch(
        tester,
        store: store,
        downloads: downloads,
        offerWelcome: true,
        locationButton: true,
        locationSource: FakeLocation(permission: LocationPermission.denied),
      );
      expect(find.text('Use maps safely'), findsOneWidget);
      expect(find.text(_prompt), findsNothing);
      // Measured meanwhile, so it opens with its size as soon as it may.
      expect(downloads.plannedSpeech, ['eng']);
      await tester.tap(find.text('I agree'));
      await tester.pumpAndSettle();
      expect(find.text('Enable location?'), findsOneWidget);
      expect(find.text(_prompt), findsNothing);
      await tester.tap(find.text('No'));
      await tester.pumpAndSettle();
      expect(find.text(_prompt), findsOneWidget);
    });

    testWidgets(
      'it stays shut if a sheet opened while it was measured, and the '
      'next launch tries again',
      (tester) async {
        final store = fakeStore();
        final measured = Completer<SpeechPlan?>();
        final downloads = FakeOfflineDownloads()
          ..onPlanSpeech = (_) => measured.future;
        final router = await _launch(
          tester,
          store: store,
          downloads: downloads,
        );
        unawaited(
          showAppSheet<void>(
            context: router.routerDelegate.navigatorKey.currentContext!,
            builder: (_) => const Text('Another sheet'),
          ),
        );
        await tester.pumpAndSettle();
        measured.complete(fakeSpeechPlan());
        await tester.pumpAndSettle();
        expect(find.text('Another sheet'), findsOneWidget);
        expect(find.text(_prompt), findsNothing);
        expect(await store.settings.get(speechDownloadOffered), isFalse);

        await _quit(tester);
        downloads.onPlanSpeech = null;
        await _launch(tester, store: store, downloads: downloads);
        expect(find.text(_prompt), findsOneWidget);
      },
    );
  });

  testWidgets('a build without downloads offers nothing', (tester) async {
    await _launch(tester, store: fakeStore(), downloads: null);
    expect(find.text(_prompt), findsNothing);
  });

  test('starting it from elsewhere keeps the prompt shut', () async {
    final settings = SettingsStore.inMemory();
    final downloads = FakeOfflineDownloads();
    final plan = fakeSpeechPlan();
    expect(await startSpeechDownload(settings, downloads, plan), 200);
    expect(downloads.startedSpeech, [plan]);
    expect(await settings.get(speechDownloadOffered), isTrue);
    expect(
      await speechDownloadToOffer(
        settings,
        downloads,
        language: 'eng',
        offline: () async => false,
        onTrip: () => false,
      ),
      isNull,
    );
    expect(downloads.plannedSpeech, isEmpty);
  });

  test("cloning a voice: the encoder's plan, asking nothing while offline mode "
      'is on', () async {
    final downloads = FakeOfflineDownloads();
    expect(
      await speechEncoderToDownload(downloads, offline: () async => true),
      isNull,
    );
    expect(downloads.plannedSpeechEncoder, 0);
    final plan = (await speechEncoderToDownload(
      downloads,
      offline: () async => false,
    ))!;
    expect(downloads.plannedSpeechEncoder, 1);
    expect(plan.encoder.path, 'eng/encoder.gguf');
    expect(formatBytes(plan.bytes), formatBytes(39000000));
    // None to download: speech isn't ready, or the encoder's there.
    downloads.onPlanSpeechEncoder = () async => null;
    expect(
      await speechEncoderToDownload(downloads, offline: () async => false),
      isNull,
    );
    // Unreadable: the screen is told.
    downloads.onPlanSpeechEncoder = () async => throw const BucketError(
      'speech/2026-12-11/release.json',
      null,
      'no connection',
    );
    await expectLater(
      speechEncoderToDownload(downloads, offline: () async => false),
      throwsA(isA<BucketError>()),
    );
  });
}
