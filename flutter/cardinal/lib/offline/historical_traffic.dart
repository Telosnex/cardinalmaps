/// Historical driving speeds for on-device routing. The whole schedule-priors
/// image fits in about 450 KB, so one download serves every area.
library;

import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:routing/routing.dart';

import '../premium/entitlements.dart';
import '../premium/purchases.dart';
import '../store/store.dart';
import 'downloads/bucket.dart';
import 'offline_mode.dart';

/// Turning off offline traffic leaves the image on disk. Even when enabled,
/// a missing image needs separate permission to go online in offline mode.
final historicalTrafficSetting = Setting.flag(
  'offlineMode.historicalTraffic',
  true,
);

const _prefix = 'schedule-priors';
const _date = r'\d{4}-\d{2}-\d{2}(?:\.[1-9]\d*)?';
final _image = RegExp('^($_date)/priors[.]sqfs\$');
final _cached = RegExp('^($_date)-([a-f0-9]{64})[.]sqfs\$');

Future<TrafficPriors> _open(String path, String hash) async {
  await initRouting();
  return TrafficPriors.open(path: path, sha256: hash);
}

/// Whether the offline traffic offer would be useful here. Only a positive
/// answer can lead to checkout.
enum TrafficCoverage {
  covered,
  outside,
  needsDownload,
  unavailable,
  noLocation,
}

/// Follows the store even before the first map download. Routes never wait for
/// network access. Losing access clears open routers immediately and leaves the
/// checked file for a later restore, including from the store's offline cache.
class HistoricalTraffic extends ChangeNotifier {
  HistoricalTraffic({
    required this.entitlements,
    required this.settings,
    required this.mode,
    required this.hasHostedRouter,
    required this.bucket,
    required this.directory,
    @visibleForTesting this.open = _open,
  }) {
    _ready = _loadPreference();
    entitlements.addListener(_changed);
    mode.addListener(_changed);
    _changed();
  }

  final Entitlements entitlements;
  final SettingsStore settings;
  final OfflineMode mode;

  /// The hosted router already provides historical speeds for everyone. Builds
  /// without it need the image for free driving directions outside offline mode.
  final bool hasHostedRouter;
  final Bucket bucket;
  final Future<String> Function() directory;
  final Future<TrafficPriors> Function(String path, String hash) open;

  final _profile = ValueNotifier<TrafficPriors?>(null);
  ValueListenable<TrafficPriors?> get profile => _profile;
  String? _release;
  Future<void>? _running;
  bool _disposed = false;
  bool _forArea = false;
  bool _forOffer = false;
  late final Future<void> _ready;
  bool _optedIn = false;
  bool _approvedDownload = false;
  bool _needsConsent = false;

  /// The switch describes offline use. A free account may have the file and
  /// still needs Premium to use it. A pending prompt leaves the switch off.
  bool get enabled =>
      _premium &&
      _optedIn &&
      (mode.value == false || _release != null || _approvedDownload);

  bool get needsConsent => _needsConsent;
  bool get _premium =>
      entitlements.allows(PremiumFeature.offlineHistoricalTraffic);
  bool get _freeLocal => !hasHostedRouter && mode.value == false;
  bool get _allowed => !_disposed && (_freeLocal || (_premium && _optedIn));
  bool get _mayCache =>
      _allowed || (!_disposed && (_forOffer || (_forArea && _optedIn)));

  Future<void> _loadPreference() async {
    try {
      _optedIn = await settings.get(historicalTrafficSetting);
    } on Object catch (error) {
      _log(error);
    }
  }

  void _changed() {
    if (!_allowed && _release != null) _replace(null, null);
    if (!_mayCache || mode.value == false) _needsConsent = false;
    notifyListeners();
    if (_premium || _freeLocal || _forArea) unawaited(refresh());
  }

  Future<void> setEnabled(bool on) async {
    await _ready;
    if (_disposed || !_premium) return;
    _optedIn = on;
    _changed();
    await settings.set(historicalTrafficSetting, on);
    await _running;
  }

  void _replace(String? release, TrafficPriors? priors) {
    final old = _profile.value;
    _release = release;
    _profile.value = priors;
    // Listeners have synchronously taken their own references in Rust.
    old?.dispose();
  }

  /// Check the same verified image routing would use, without granting it to
  /// the router. A cached image needs no internet, even for a free user.
  /// Ask for a recent fix *after* any download, so it can't age in the queue.
  Future<TrafficCoverage> checkCoverage({
    required Future<LngLat?> Function() locate,
    bool downloadOnce = false,
  }) async {
    try {
      await _ready;
      await mode.current();
      if (_disposed || _needsConsent) return TrafficCoverage.unavailable;
      final dir = Directory(await directory());
      await dir.create(recursive: true);
      // A slow background update mustn't hold up an already valid image.
      var cached = await _readCached(dir);
      if (cached == null && _running != null) {
        await _running;
        if (_disposed || _needsConsent) return TrafficCoverage.unavailable;
        cached = await _readCached(dir);
      }
      if (cached == null) {
        if (_disposed || _needsConsent) return TrafficCoverage.unavailable;
        if (mode.value != false && !downloadOnce) {
          return TrafficCoverage.needsDownload;
        }
        // Share the area/restore download, including its checks before each
        // request. An explicit tap can fetch even after a previous opt-out.
        if (_running == null) {
          _forOffer = true;
          _approvedDownload = downloadOnce;
        }
        await refresh();
        if (_disposed) return TrafficCoverage.unavailable;
        cached = await _readCached(dir);
        if (cached == null) return TrafficCoverage.unavailable;
      }
      final priors = cached.$2;
      try {
        if (_disposed) return TrafficCoverage.unavailable;
        final here = await locate();
        if (here == null) return TrafficCoverage.noLocation;
        if (_disposed) return TrafficCoverage.unavailable;
        return priors.covers(lng: here.lon, lat: here.lat)
            ? TrafficCoverage.covered
            : TrafficCoverage.outside;
      } finally {
        priors.dispose();
      }
    } on Object catch (error) {
      _log(error);
      return TrafficCoverage.unavailable;
    }
  }

  /// Every new area gets the shared image, even before a subscription.
  /// Only [_allowed] can make it available to routers.
  Future<void> areaStarted() {
    if (_disposed) return Future.value();
    _forArea = true;
    return refresh();
  }

  /// Also tried on resume, in case the network was down at launch.
  Future<void> refresh() {
    if (_disposed || _needsConsent) return Future.value();
    return _running ??= _refresh().whenComplete(() {
      _running = null;
      _forOffer = false;
      _approvedDownload = false;
      if (!_needsConsent) _forArea = false;
      if (!_disposed) notifyListeners();
    });
  }

  /// Permission lasts for just this attempt. Declining as a subscriber turns
  /// the switch off until the user asks again. A free user can skip this area.
  Future<void> answerConsent(bool download) async {
    await _running;
    if (_disposed || !_needsConsent) return;
    _needsConsent = false;
    if (download) {
      _approvedDownload = true;
      notifyListeners();
      await refresh();
    } else {
      _forArea = false;
      if (_premium) await setEnabled(false);
      if (!_disposed) notifyListeners();
    }
  }

  Future<void> _refresh() async {
    try {
      await _ready;
      await mode.current();
      if (!_mayCache || (mode.value == true && _release != null)) return;
      final dir = Directory(await directory());
      await dir.create(recursive: true);
      final cached = _release ?? await _restore(dir);

      try {
        await _checkForUpdate(dir, cached);
      } finally {
        // A purchase can join an area check after it verified the image and
        // discarded the locked profile. Apply it even if the update failed.
        if (_allowed &&
            _release == null &&
            !_needsConsent &&
            (cached != null || _forArea)) {
          await _restore(dir);
        }
      }
    } on Object catch (error) {
      _log(error);
    }
  }

  Future<void> _checkForUpdate(Directory dir, String? cached) async {
    // Recheck before every request, including the small pointer. Consent
    // covers this one attempt and never changes the offline setting.
    bool canFetch() {
      if (!_mayCache) return false;
      if (mode.value == false || _approvedDownload) return true;
      if (cached == null && (!_forOffer || _forArea || _allowed)) {
        _needsConsent = true;
      }
      return false;
    }

    if (!canFetch()) return;
    final release = await _latest();
    if (release == cached || !canFetch()) return;
    final (length, hash) = await _metadata(release);
    if (canFetch()) await _download(dir, release, length, hash);
  }

  // Accept only the publisher's relative DATE/priors.sqfs. Neither a URL
  // nor an arbitrary path from the bucket can become a request or a cache key.
  Future<String> _latest() async {
    final pointer = await bucket.json('$_prefix/latest.json', maxBytes: 4096);
    if (pointer
        case {
          'format': 'valinor_speed_profile_pointer',
          'version': 1,
          'file': final String file,
        }
        when pointer.length == 3) {
      final date = _image.firstMatch(file)?[1];
      if (date != null && date.length <= 64) return date;
    }
    throw const FormatException('invalid traffic pointer');
  }

  Future<String?> _restore(Directory dir) async {
    final cached = await _readCached(dir);
    if (cached == null) return null;
    final (release, priors) = cached;
    if (_allowed) {
      _replace(release, priors);
    } else {
      priors.dispose();
    }
    return release;
  }

  Future<(String, TrafficPriors)?> _readCached(Directory dir) async {
    // A crash after rename can leave two good images. Prefer the one installed
    // last, including when the publisher rolled back to an earlier release.
    final candidates = <(DateTime, File, RegExpMatch)>[];
    await for (final file in dir.list(followLinks: false)) {
      if (file is! File) continue;
      final match = _cached.firstMatch(file.uri.pathSegments.last);
      if (match != null) {
        candidates.add((await file.lastModified(), file, match));
      }
    }
    candidates.sort((a, b) => b.$1.compareTo(a.$1));
    for (final (_, file, match) in candidates) {
      if (_disposed) break;
      try {
        return (match[1]!, await open(file.path, match[2]!));
      } on Object catch (error) {
        // A damaged cache mustn't prevent fetching even the same release again.
        _log(error);
      }
    }
    return null;
  }

  Future<(int, String)> _metadata(String release) async {
    final key = '$_prefix/$release';
    final manifest = await bucket.json(
      '$key/release.json',
      maxBytes: 256 << 10,
    );
    if (manifest
        case {
          'kind': _prefix,
          'date': final String date,
          'image': {
            'file': 'priors.sqfs',
            'bytes': final int length,
            'sha256': final String hash,
          },
        }
        when date == release &&
            length > 0 &&
            length <= 4 << 20 &&
            RegExp(r'^[a-f0-9]{64}$').hasMatch(hash)) {
      return (length, hash);
    }
    throw const FormatException('invalid traffic release');
  }

  Future<void> _download(
    Directory dir,
    String release,
    int length,
    String hash,
  ) async {
    final bytes = await bucket.bytes(
      '$_prefix/$release/priors.sqfs',
      maxBytes: length,
    );
    if (bytes.length != length) {
      throw const FormatException('short traffic image');
    }
    if (!_mayCache) return;
    // The name commits both the image and its identity in one rename.
    final part = File('${dir.path}/priors.part');
    final path = '${dir.path}/$release-$hash.sqfs';
    TrafficPriors? priors;
    try {
      await part.writeAsBytes(bytes, flush: true);
      priors = await open(part.path, hash);
      if (!_mayCache) return;
      await part.rename(path);
      if (_allowed) _replace(release, priors);
    } finally {
      if (!identical(priors, _profile.value)) priors?.dispose();
      if (await part.exists()) await part.delete();
    }
    await for (final file in dir.list(followLinks: false)) {
      if (file is File &&
          file.path != path &&
          _cached.hasMatch(file.uri.pathSegments.last)) {
        await file.delete();
      }
    }
  }

  void _log(Object error) {
    debugPrint(
      'offline traffic: ${error is TrafficPriorsError ? error.message : error}',
    );
  }

  @override
  void dispose() {
    _disposed = true;
    entitlements.removeListener(_changed);
    mode.removeListener(_changed);
    _replace(null, null);
    _profile.dispose();
    bucket.close();
    super.dispose();
  }
}
