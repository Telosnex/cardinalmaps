/// Traffic-aware driving routes, a premium feature: the seam where the app will ask the
/// relay (being built separately) for them. Until there's a relay, every route is the
/// local router's, as before.
library;

import 'package:routing/routing.dart';

import '../store/store.dart' show LngLat;
import '../premium/entitlements.dart';
import '../premium/purchases.dart';
import 'route_source.dart';

/// The relay's traffic-aware routing, as the app will use it. It gets the trip's start,
/// end and the stops between, which the data safety form and privacy policy disclose
/// (`docs/premium-setup-checklist.md`). Nothing implements it yet.
abstract interface class TrafficRelay {
  /// Driving routes [from] to [to] that account for traffic, as [RouteSource.routes]
  /// answers.
  Future<List<DirectionsRoute>> routes({
    required LngLat from,
    required LngLat to,
    Future<void>? abort,
  });

  /// A new driving route for a trip under way, as [RouteSource.reroute] answers.
  Future<DirectionsRoute> reroute({
    required LngLat from,
    required LngLat to,
    required Future<DirectionsRequest> Function(DirectionsAdapter adapter)
    request,
  });
}

/// Driving routes from [relay] while `premium` is active and there is one; everything
/// else, and every route while it isn't, from [local].
class TrafficRouteSource implements RouteSource {
  TrafficRouteSource({
    required this.local,
    required this.entitlements,
    this.relay,
  });

  final RouteSource local;
  final Entitlements entitlements;

  /// Null until the relay exists.
  final TrafficRelay? relay;

  /// The relay, if [mode]'s routes come from it now.
  TrafficRelay? _relayFor(TravelMode mode) =>
      mode == TravelMode.driving &&
          entitlements.allows(PremiumFeature.trafficRouting)
      ? relay
      : null;

  @override
  Future<List<DirectionsRoute>> routes({
    required TravelMode mode,
    required bool wheelchair,
    required LngLat from,
    required LngLat to,
    Future<void>? abort,
  }) =>
      _relayFor(mode)?.routes(from: from, to: to, abort: abort) ??
      local.routes(
        mode: mode,
        wheelchair: wheelchair,
        from: from,
        to: to,
        abort: abort,
      );

  @override
  Future<DirectionsRoute> reroute({
    required TravelMode mode,
    required bool wheelchair,
    required LngLat from,
    required LngLat to,
    required Future<DirectionsRequest> Function(DirectionsAdapter adapter)
    request,
  }) =>
      _relayFor(mode)?.reroute(from: from, to: to, request: request) ??
      local.reroute(
        mode: mode,
        wheelchair: wheelchair,
        from: from,
        to: to,
        request: request,
      );
}
