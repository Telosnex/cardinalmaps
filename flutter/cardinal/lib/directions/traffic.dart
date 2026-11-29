/// Traffic-aware driving routes, a premium feature, from the relay
/// (`premium_relay.dart`), with the device's router to fall back on. The states are in
/// `docs/offline-mode.md`.
library;

import 'package:flutter/foundation.dart';
import 'package:routing/routing.dart';

import '../offline/offline_mode.dart';
import '../premium/entitlements.dart';
import '../premium/purchases.dart';
import '../store/store.dart' show LngLat;
import 'route_source.dart';

/// The relay's traffic-aware routing, as the app uses it. It gets the trip's start,
/// end and the stops between, which the data safety form and privacy policy disclose
/// (`docs/premium-setup-checklist.md`).
abstract interface class TrafficRelay {
  /// Driving routes [from] to [to] that account for traffic, as [RouteSource.routes]
  /// answers. Throws [RelayFailure] if the relay couldn't answer, which the device's
  /// router may make up for, and a [DirectionsError] of kind no route if the router
  /// behind it found no way there, which it can't.
  Future<List<DirectionsRoute>> routes({
    required LngLat from,
    required LngLat to,
    Future<void>? abort,
  });

  /// A new driving route for a trip under way, as [RouteSource.reroute] answers, or
  /// [RelayFailure].
  Future<DirectionsRoute> reroute({
    required LngLat from,
    required LngLat to,
    required Future<DirectionsRequest> Function(DirectionsAdapter adapter)
    request,
  });
}

/// The relay couldn't give routes: there's no network, it timed out, refused, was
/// rate-limited or unavailable, or its answer wasn't routes or a router's no.
class RelayFailure implements Exception {
  const RelayFailure(this.reason);

  /// For logs: never a place.
  final String reason;

  @override
  String toString() => 'RelayFailure($reason)';
}

/// Routes, and whether they're the device's in place of traffic-aware ones the relay
/// couldn't give: the directions say they're without traffic.
typedef TrafficAnswer = ({List<DirectionsRoute> routes, bool withoutTraffic});

/// A [RouteSource] that can say its routes are without traffic.
abstract interface class TrafficAwareRoutes implements RouteSource {
  /// As [RouteSource.routes], saying whether the routes are the device's because the
  /// relay failed.
  Future<TrafficAnswer> trafficRoutes({
    required TravelMode mode,
    required bool wheelchair,
    required LngLat from,
    required LngLat to,
    Future<void>? abort,
  });
}

/// Driving routes from [relay] while `premium` is active, offline mode is off and there
/// is a relay; everything else from [local], and driving routes too when the relay
/// fails (a [RelayFailure]): a new trip's say so ([TrafficAnswer.withoutTraffic]), and
/// a reroute's don't. A no from the router behind the relay is the answer.
class TrafficRouteSource implements TrafficAwareRoutes {
  TrafficRouteSource({
    required this.local,
    required this.entitlements,
    this.relay,
    this.offlineMode,
  });

  final RouteSource local;
  final Entitlements entitlements;

  /// Null without a relay (`CARDINAL_PREMIUM_RELAY_URL`).
  final TrafficRelay? relay;

  /// Offline mode, asked as each route is: while it's on, the relay isn't.
  final OfflineMode? offlineMode;

  /// The relay, if [mode]'s routes come from it now.
  Future<TrafficRelay?> _relayFor(TravelMode mode) async {
    final relay = this.relay;
    if (relay == null ||
        mode != TravelMode.driving ||
        !entitlements.allows(PremiumFeature.trafficRouting)) {
      return null;
    }
    if (await offlineMode?.current() ?? false) return null;
    return relay;
  }

  @override
  Future<TrafficAnswer> trafficRoutes({
    required TravelMode mode,
    required bool wheelchair,
    required LngLat from,
    required LngLat to,
    Future<void>? abort,
  }) async {
    final relay = await _relayFor(mode);
    if (relay != null) {
      try {
        return (
          routes: await relay.routes(from: from, to: to, abort: abort),
          withoutTraffic: false,
        );
      } on RelayFailure catch (e) {
        debugPrint('directions: relay: ${e.reason}; routing on the device');
      }
    }
    final routes = await local.routes(
      mode: mode,
      wheelchair: wheelchair,
      from: from,
      to: to,
      abort: abort,
    );
    return (routes: routes, withoutTraffic: relay != null);
  }

  @override
  Future<List<DirectionsRoute>> routes({
    required TravelMode mode,
    required bool wheelchair,
    required LngLat from,
    required LngLat to,
    Future<void>? abort,
  }) async => (await trafficRoutes(
    mode: mode,
    wheelchair: wheelchair,
    from: from,
    to: to,
    abort: abort,
  )).routes;

  @override
  Future<DirectionsRoute> reroute({
    required TravelMode mode,
    required bool wheelchair,
    required LngLat from,
    required LngLat to,
    required Future<DirectionsRequest> Function(DirectionsAdapter adapter)
    request,
  }) async {
    if (await _relayFor(mode) case final relay?) {
      try {
        return await relay.reroute(from: from, to: to, request: request);
      } on RelayFailure catch (e) {
        debugPrint('navigation: relay: ${e.reason}; rerouting on the device');
      }
    }
    return local.reroute(
      mode: mode,
      wheelchair: wheelchair,
      from: from,
      to: to,
      request: request,
    );
  }
}
