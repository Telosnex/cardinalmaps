import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:cardinal/offline/downloads/bucket.dart';
import 'package:cardinal/offline/historical_traffic.dart';
import 'package:cardinal/offline/offline_mode.dart';
import 'package:cardinal/premium/entitlements.dart';
import 'package:cardinal/premium/purchases.dart';
import 'package:cardinal/store/store.dart' show LngLat, SettingsStore;
import 'package:crypto/crypto.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:routing/routing.dart';

import '../fakes/fake_purchases.dart';
import 'downloads/fake_bucket.dart';

class _Profile extends Fake implements TrafficPriors {
  @override
  bool isDisposed = false;

  @override
  bool covers({required double lng, required double lat}) {
    expect(isDisposed, isFalse);
    return lng == -122.3375 && lat == 47.6114;
  }

  @override
  void dispose() => isDisposed = true;
}

/// Change the app state between two requests without relying on timers.
class _AfterPointer extends Bucket {
  _AfterPointer(super.base, this.change);

  final Future<void> Function() change;

  @override
  Future<Object?> json(String key, {int? maxBytes}) async {
    final value = await super.json(key, maxBytes: maxBytes);
    if (key == 'schedule-priors/latest.json') await change();
    return value;
  }
}

void main() {
  const old = '2026-12-11';
  const latest = '$old.1';
  const pointer = 'schedule-priors/latest.json';
  const image = 'schedule-priors/$latest/priors.sqfs';
  const active = PremiumInfo(active: true);
  const inactive = PremiumInfo(active: false);
  late Directory root;
  late Directory cache;
  late FakeBucket server;
  late Entitlements premium;
  late OfflineMode mode;
  late HistoricalTraffic traffic;
  late SettingsStore settings;
  final profiles = <_Profile>[];
  Completer<void>? opening;
  Completer<void>? hold;

  Future<void> write(String key, Object value) async {
    final file = await File('${root.path}/releases/$key')
        .create(recursive: true);
    await file.writeAsString(jsonEncode(value));
  }

  Future<void> point(String file) => write(pointer, {
    'format': 'valinor_speed_profile_pointer',
    'version': 1,
    'file': file,
  });

  Future<void> publish(String date) async {
    final bytes = utf8.encode(date);
    await write('schedule-priors/$date/release.json', {
      'kind': 'schedule-priors',
      'date': date,
      'image': {
        'file': 'priors.sqfs',
        'bytes': bytes.length,
        'sha256': sha256.convert(bytes).toString(),
      },
    });
    await File('${root.path}/releases/schedule-priors/$date/priors.sqfs')
        .writeAsBytes(bytes);
    await point('$date/priors.sqfs');
  }

  HistoricalTraffic start({bool hosted = true, Bucket? bucket}) =>
      HistoricalTraffic(
        settings: settings,
        entitlements: premium,
        mode: mode,
        hasHostedRouter: hosted,
        bucket: bucket ?? Bucket(Uri.parse(server.releasesUrl)),
        directory: () async => cache.path,
        open: (path, hash) async {
          if (sha256.convert(await File(path).readAsBytes()).toString() !=
              hash) {
            throw const TrafficPriorsError(message: 'bad checksum');
          }
          opening?.complete();
          await hold?.future;
          final result = _Profile();
          profiles.add(result);
          return result;
        },
      );

  setUp(() async {
    profiles.clear();
    root = await Directory.systemTemp.createTemp('traffic_test');
    cache = Directory('${root.path}/cache');
    server = await FakeBucket.serve(root.path);
    premium = Entitlements(FakePurchases());
    mode = OfflineMode.fixed(false);
    settings = SettingsStore.inMemory();
    await publish(latest);
    traffic = start();
  });

  tearDown(() async {
    traffic.dispose();
    mode.dispose();
    premium.dispose();
    await server.close();
    await root.delete(recursive: true);
    hold = opening = null;
  });

  const here = LngLat(-122.3375, 47.6114);
  Future<TrafficCoverage> check({LngLat? fix = here, bool approved = false}) =>
      traffic.checkCoverage(locate: () async => fix, downloadOnce: approved);

  group('checking coverage for a free user', () {
    setUp(() => premium.apply(inactive));

    test(
      'a cached image is checked locally without enabling routing',
      () async {
        await traffic.areaStarted();
        server.requests.clear();
        for (final offline in [false, true]) {
          await mode.set(offline);
          expect(await check(), TrafficCoverage.covered);
          expect(
            await check(fix: const LngLat(1.5, 42.5)),
            TrafficCoverage.outside,
          );
          expect(await check(fix: null), TrafficCoverage.noLocation);
          expect(server.requests, isEmpty);
          expect(traffic.needsConsent, isFalse);
          expect(traffic.profile.value, isNull);
          expect(traffic.enabled, isFalse);
          expect(profiles.every((p) => p.isDisposed), isTrue);
        }
      },
    );

    test('one download suffices, even for simultaneous checks', () async {
      expect(
        await Future.wait([check(), check()]),
        everyElement(TrafficCoverage.covered),
      );
      expect(server.requests, {
        pointer: 1,
        'schedule-priors/$latest/release.json': 1,
        image: 1,
      });
      expect(traffic.profile.value, isNull);
      expect(traffic.enabled, isFalse);
      expect(profiles.every((p) => p.isDisposed), isTrue);
      await mode.set(true);
      premium.apply(active);
      await traffic.refresh();
      expect(traffic.profile.value, isNotNull);
      expect(server.requests[image], 1);
    });

    test(
      'uses a valid file while a background update is still waiting',
      () async {
        await traffic.areaStarted();
        final waiting = Completer<void>();
        final release = Completer<void>();
        traffic.dispose();
        traffic = start(
          bucket: _AfterPointer(Uri.parse(server.releasesUrl), () {
            waiting.complete();
            return release.future;
          }),
        );
        final area = traffic.areaStarted();
        await waiting.future;
        try {
          expect(
            await check().timeout(const Duration(seconds: 2)),
            TrafficCoverage.covered,
          );
        } finally {
          release.complete();
          await area;
        }
        expect(server.requests[image], 1);
      },
    );

    test('joins an in-flight area download and its checked file', () async {
      hold = Completer<void>();
      opening = Completer<void>();
      final area = traffic.areaStarted();
      await opening!.future;
      opening = null;
      final checking = check();
      hold!.complete();
      await area;
      expect(await checking, TrafficCoverage.covered);
      expect(server.requests[pointer], 1);
      expect(server.requests[image], 1);
      expect(traffic.profile.value, isNull);
    });

    test(
      'offline needs consent before even the pointer, once per attempt',
      () async {
        await mode.set(true);
        expect(await check(), TrafficCoverage.needsDownload);
        expect(server.requests, isEmpty);
        expect(traffic.needsConsent, isFalse);
        server.corrupt.add(image);
        expect(await check(approved: true), TrafficCoverage.unavailable);
        expect(server.requests[image], 1);
        server.corrupt.clear();
        expect(await check(), TrafficCoverage.needsDownload);
        expect(server.requests[pointer], 1);
        expect(await check(approved: true), TrafficCoverage.covered);
        expect(server.requests[image], 2);
        expect(mode.value, isTrue);
        expect(traffic.profile.value, isNull);
      },
    );

    test('an invalid cache cannot qualify a user for the offer', () async {
      await traffic.areaStarted();
      final file = await cache.list().single as File;
      await file.writeAsString('tampered');
      server.requests.clear();
      await mode.set(true);
      expect(await check(), TrafficCoverage.needsDownload);
      expect(server.requests, isEmpty);
      await mode.set(false);
      expect(await check(), TrafficCoverage.covered);
      expect(server.requests[image], 1);
    });

    test(
      'explicit coverage check keeps a prior opt-out until purchase',
      () async {
        premium.apply(active);
        await traffic.setEnabled(false);
        premium.apply(inactive);
        await traffic.refresh();
        server.requests.clear();
        expect(await check(), TrafficCoverage.covered);
        expect(await settings.get(historicalTrafficSetting), isFalse);
        expect(traffic.profile.value, isNull);
        expect(traffic.enabled, isFalse);
      },
    );

    test('going offline during the pointer cancels later requests', () async {
      traffic.dispose();
      traffic = start(
        bucket: _AfterPointer(
          Uri.parse(server.releasesUrl),
          () => mode.set(true),
        ),
      );
      expect(await check(), TrafficCoverage.unavailable);
      expect(server.requests, {pointer: 1});
      expect(traffic.needsConsent, isFalse);
      expect(await check(), TrafficCoverage.needsDownload);
    });

    test(
      'a missing release can be retried and never asks for location',
      () async {
        await point('bogus');
        expect(
          await traffic.checkCoverage(
            locate: () => fail('location requested before data was ready'),
          ),
          TrafficCoverage.unavailable,
        );
        await publish(latest);
        expect(await check(), TrafficCoverage.covered);
      },
    );
  });

  test(
    'without an area, only subscribers fetch alongside hosted routing',
    () async {
      await traffic.refresh();
      premium.apply(inactive);
      await traffic.refresh();
      expect(server.requests, isEmpty);
      expect(await cache.exists(), isFalse);
      premium.apply(active);
      await Future.wait([traffic.refresh(), traffic.refresh()]);
      final profile = traffic.profile.value!;
      expect(server.requests[pointer], 1);
      expect(server.requests[image], 1);
      await traffic.refresh();
      expect(traffic.profile.value, same(profile));
      expect(server.requests[image], 1);
      await mode.set(true);
      premium.apply(inactive);
      expect(traffic.profile.value, isNull);
      expect(profile.isDisposed, isTrue);
      server.requests.clear();
      traffic.dispose();
      traffic = start();
      await traffic.refresh();
      expect(traffic.profile.value, isNull);
      premium.apply(active);
      await traffic.refresh();
      expect(traffic.profile.value, isNotNull);
      expect(server.requests, isEmpty);
    },
  );

  test(
    'without a hosted router historical speeds are free outside offline mode',
    () async {
      traffic.dispose();
      premium.apply(inactive);
      traffic = start(hosted: false);
      await traffic.refresh();
      expect(traffic.profile.value, isNotNull);
      await mode.set(true);
      expect(traffic.profile.value, isNull);
      await mode.set(false);
      await traffic.refresh();
      expect(traffic.profile.value, isNotNull);
      expect(server.requests[image], 1);
      premium.apply(active);
      await traffic.refresh();
      await mode.set(true);
      expect(traffic.profile.value, isNotNull);
      premium.apply(inactive);
      expect(traffic.profile.value, isNull);
    },
  );

  test(
    'free area downloads share a cache ready for an offline upgrade',
    () async {
      premium.apply(inactive);
      await Future.wait([traffic.areaStarted(), traffic.areaStarted()]);
      await traffic.areaStarted();
      expect(server.requests[image], 1);
      expect(traffic.profile.value, isNull);
      expect(traffic.enabled, isFalse);
      expect((await cache.list().single).path, endsWith('.sqfs'));
      server.requests.clear();
      await mode.set(true);
      await traffic.areaStarted();
      expect(traffic.needsConsent, isFalse);
      premium.apply(active);
      await traffic.refresh();
      expect(traffic.enabled, isTrue);
      expect(traffic.profile.value, isNotNull);
      expect(server.requests, isEmpty);
    },
  );

  test(
    'subscribing during an area update activates the verified cache',
    () async {
      await traffic.areaStarted();
      traffic.dispose();
      traffic = start(
        bucket: _AfterPointer(Uri.parse(server.releasesUrl), () async {
          premium.apply(active);
        }),
      );
      await traffic.areaStarted();
      expect(traffic.profile.value, isNotNull);
      expect(server.requests[image], 1);
    },
  );

  test(
    'going offline after the pointer blocks the remaining requests',
    () async {
      traffic.dispose();
      traffic = start(
        bucket: _AfterPointer(
          Uri.parse(server.releasesUrl),
          () => mode.set(true),
        ),
      );
      await traffic.areaStarted();
      expect(traffic.needsConsent, isTrue);
      expect(server.requests, {pointer: 1});
    },
  );

  test('a free area needs separate permission in offline mode', () async {
    await mode.set(true);
    premium.apply(inactive);
    await traffic.areaStarted();
    expect(traffic.needsConsent, isTrue);
    await traffic.answerConsent(false);
    await traffic.refresh();
    expect(traffic.needsConsent, isFalse);
    expect(server.requests, isEmpty);
    await traffic.areaStarted();
    expect(traffic.needsConsent, isTrue);
    expect(server.requests, isEmpty);
    await traffic.answerConsent(true);
    expect(server.requests[image], 1);
    expect(traffic.profile.value, isNull);
    expect(traffic.enabled, isFalse);
    expect(mode.value, isTrue);
    await traffic.areaStarted();
    expect(traffic.needsConsent, isFalse);
    expect(server.requests[pointer], 1);
  });

  test('decline persists, enabling requests one download, disabling keeps the file', () async {
    await mode.set(true);
    premium.apply(active);
    await traffic.refresh();
    expect(traffic.needsConsent, isTrue);
    expect(traffic.enabled, isFalse);
    await traffic.answerConsent(false);
    traffic.dispose();
    traffic = start();
    await traffic.refresh();
    expect(traffic.needsConsent, isFalse);
    expect(traffic.enabled, isFalse);
    await traffic.setEnabled(true);
    expect(traffic.needsConsent, isTrue);
    expect(server.requests, isEmpty);
    await traffic.answerConsent(true);
    expect(mode.value, isTrue);
    expect(traffic.enabled, isTrue);
    final profile = traffic.profile.value!;
    expect(server.requests[image], 1);
    server.requests.clear();
    await traffic.setEnabled(false);
    expect(profile.isDisposed, isTrue);
    expect(traffic.profile.value, isNull);
    expect(traffic.enabled, isFalse);
    traffic.dispose();
    traffic = start();
    await traffic.refresh();
    await traffic.areaStarted();
    expect(traffic.enabled, isFalse);
    expect(traffic.profile.value, isNull);
    await traffic.setEnabled(true);
    expect(traffic.needsConsent, isFalse);
    expect(traffic.enabled, isTrue);
    expect(traffic.profile.value, isNotNull);
    expect(server.requests, isEmpty);
    premium.apply(inactive);
    expect(traffic.enabled, isFalse);
    await traffic.setEnabled(true);
    expect(traffic.profile.value, isNull);
  });

  test(
    'one approved attempt never authorizes background requests offline',
    () async {
      server.corrupt.add(image);
      await mode.set(true);
      premium.apply(active);
      await traffic.refresh();
      await traffic.answerConsent(true);
      expect(traffic.profile.value, isNull);
      expect(traffic.enabled, isFalse);
      await traffic.refresh();
      expect(server.requests[pointer], 1);
      expect(traffic.needsConsent, isTrue);
      premium.apply(inactive);
      await traffic.answerConsent(true);
      expect(server.requests[pointer], 1);
    },
  );

  test(
    'opting out leaves free online routing intact without a hosted router',
    () async {
      traffic.dispose();
      premium.apply(active);
      traffic = start(hosted: false);
      await traffic.refresh();
      await traffic.setEnabled(false);
      expect(traffic.enabled, isFalse);
      expect(traffic.profile.value, isNotNull);
      await mode.set(true);
      expect(traffic.profile.value, isNull);
      await mode.set(false);
      await traffic.refresh();
      expect(traffic.profile.value, isNotNull);
      expect(traffic.enabled, isFalse);
    },
  );

  test('offline activation defers the download until online', () async {
    await mode.set(true);
    premium.apply(active);
    await traffic.refresh();
    expect(server.requests, isEmpty);
    expect(traffic.profile.value, isNull);
    await mode.set(false);
    await traffic.refresh();
    expect(server.requests[image], 1);
    expect(traffic.profile.value, isNotNull);
  });

  test(
    'a failed update preserves the cache and a rollback can replace it',
    () async {
      await publish(old);
      premium.apply(active);
      await traffic.refresh();
      final original = traffic.profile.value!;
      await publish(latest);
      server.corrupt.add(image);
      await traffic.refresh();
      expect(traffic.profile.value, same(original));
      expect((await cache.list().single).path, endsWith('.sqfs'));
      expect(original.isDisposed, isFalse);
      traffic.dispose();
      await mode.set(true);
      traffic = start();
      await traffic.refresh();
      expect(traffic.profile.value, isNotNull);
      server.corrupt.clear();
      await mode.set(false);
      await traffic.refresh();
      final updated = traffic.profile.value!;
      expect(server.requests[image], 2);
      await point('$old/priors.sqfs');
      await traffic.refresh();
      expect(updated.isDisposed, isTrue);
      expect(traffic.profile.value, isNotNull);
      expect(
        (await cache.list().single).uri.pathSegments.last,
        startsWith('$old-'),
      );
    },
  );

  test(
    'a damaged cache is downloaded again even for the same release',
    () async {
      premium.apply(active);
      await traffic.refresh();
      traffic.dispose();
      await (await cache.list().single as File).writeAsString('bad');
      traffic = start();
      await traffic.refresh();
      expect(traffic.profile.value, isNotNull);
      expect(server.requests[image], 2);
    },
  );

  test('a lapse while Rust checks an image cannot enable it', () async {
    hold = Completer<void>();
    opening = Completer<void>();
    premium.apply(active);
    final pending = traffic.refresh();
    await opening!.future;
    premium.apply(inactive);
    hold!.complete();
    await pending;
    expect(traffic.profile.value, isNull);
  });

  test(
    'rejects unsafe pointers, bad versions and oversized responses',
    () async {
      await point('../$old/priors.sqfs');
      premium.apply(active);
      await traffic.refresh();
      await point('https://another.example/priors.sqfs');
      await traffic.refresh();
      await write(pointer, {
        'format': 'valinor_speed_profile_pointer',
        'version': 2,
        'file': '$latest/priors.sqfs',
      });
      await traffic.refresh();
      await point('x' * 4096);
      await traffic.refresh();
      expect(server.requests.keys, [pointer]);
      expect(traffic.profile.value, isNull);
    },
  );
}
