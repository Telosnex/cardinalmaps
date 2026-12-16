// Build the host library as for navigation_test.dart. With CARDINAL_SEATTLE_TILES
// and optionally CARDINAL_TRAFFIC_IMAGE, also check the change in the trip time.
import 'dart:convert';
import 'dart:io';

import 'package:cardinal/offline/downloads/bucket.dart';
import 'package:cardinal/offline/historical_traffic.dart';
import 'package:cardinal/offline/offline_area.dart';
import 'package:cardinal/offline/offline_mode.dart';
import 'package:cardinal/premium/purchases.dart';
import 'package:cardinal/store/store.dart' show LngLat, SettingsStore;
import 'package:crypto/crypto.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:flutter_test/flutter_test.dart';
// ignore: implementation_imports
import 'package:routing/src/rust/frb_generated.dart';

import '../test/fakes/fake_purchases.dart';
import '../test/offline/downloads/fake_bucket.dart';
import 'navigation_test.dart' show library, tiles;

void main() {
  test(
    'a purchase enables the image on an already open router until expiry',
    () async {
      await RustLib.init(externalLibrary: ExternalLibrary.open(library()));
      final dir = await Directory.systemTemp.createTemp('priors');
      addTearDown(() => dir.delete(recursive: true));
      final root = Directory('${dir.path}/releases/schedule-priors');
      const date = '2026-12-11';
      final release = await Directory('${root.path}/$date')
          .create(recursive: true);
      final image = File(
        Platform.environment['CARDINAL_TRAFFIC_IMAGE'] ??
            '../../valinor/valinor-server/fixtures/priors-two-regions.sqfs',
      );
      final bytes = await image.readAsBytes();
      await File('${root.path}/latest.json').writeAsString(
        jsonEncode({
          'format': 'valinor_speed_profile_pointer',
          'version': 1,
          'file': '$date/priors.sqfs',
        }),
      );
      await File('${release.path}/release.json').writeAsString(
        jsonEncode({
          'kind': 'schedule-priors',
          'date': date,
          'image': {
            'file': 'priors.sqfs',
            'bytes': bytes.length,
            'sha256': sha256.convert(bytes).toString(),
          },
        }),
      );
      await File('${release.path}/priors.sqfs').writeAsBytes(bytes);
      final server = await FakeBucket.serve(dir.path);
      addTearDown(server.close);

      final premium = await fakeEntitlements();
      addTearDown(premium.dispose);
      final mode = OfflineMode.fixed(false);
      addTearDown(mode.dispose);
      final traffic = HistoricalTraffic(
        settings: SettingsStore.inMemory(),
        entitlements: premium,
        mode: mode,
        hasHostedRouter: true,
        bucket: Bucket(Uri.parse(server.releasesUrl)),
        directory: () async => '${dir.path}/cache',
      );
      addTearDown(traffic.dispose);
      final seattle = Platform.environment['CARDINAL_SEATTLE_TILES'];
      await Link('${dir.path}/tiles')
          .create(File(seattle ?? tiles).absolute.path);
      final area = OfflineArea(routing: dir.path, traffic: traffic.profile);
      addTearDown(
        () => area.offlineChanged(feedsChanged: false, filesRemoved: true),
      );
      final router = await area.router;
      Future<num> duration() async {
        final response = await router.route(
          body: utf8.encode(
            jsonEncode({
              'format': 'osrm',
              'costing': 'auto',
              'prioritize_bidirectional': true,
              'date_time': {'type': 1, 'value': '2026-12-09T17:30'},
              'locations': seattle == null
                  ? [
                      {'lat': 42.5078, 'lon': 1.5211},
                      {'lat': 42.5355, 'lon': 1.583},
                    ]
                  : [
                      {'lat': 47.6114, 'lon': -122.3375},
                      {'lat': 47.6687, 'lon': -122.3861},
                    ],
            }),
          ),
        );
        expect(response.status, 200);
        return jsonDecode(utf8.decode(response.body))['routes'][0]['duration']
            as num;
      }

      final normal = await duration();
      await traffic.areaStarted();
      expect(
        await traffic.checkCoverage(
          locate: () async => const LngLat(-122.3375, 47.6114),
        ),
        TrafficCoverage.covered,
      );
      expect(
        await traffic.checkCoverage(locate: () async => const LngLat(0, 0)),
        TrafficCoverage.outside,
      );
      expect(traffic.profile.value, isNull);
      await mode.set(true);
      expect(await duration(), normal);
      expect(server.requests['schedule-priors/$date/priors.sqfs'], 1);
      server.requests.clear();
      premium.apply(const PremiumInfo(active: true));
      await traffic.refresh();
      expect(traffic.profile.value, isNotNull);
      final withTraffic = await duration();
      if (seattle != null) expect(withTraffic, greaterThan(normal));
      premium.apply(const PremiumInfo(active: false));
      expect(traffic.profile.value, isNull);
      expect(await duration(), normal);
      premium.apply(const PremiumInfo(active: true));
      await traffic.refresh();
      expect(traffic.profile.value, isNotNull);
      expect(await duration(), withTraffic);
      await traffic.setEnabled(false);
      expect(await duration(), normal);
      await traffic.setEnabled(true);
      expect(await duration(), withTraffic);
      expect(server.requests, isEmpty);
    },
  );
}
