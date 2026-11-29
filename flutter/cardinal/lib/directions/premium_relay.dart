/// Traffic-aware driving routes from the premium relay (`deploy/premium-relay/`): its
/// `POST /route` takes the request Ferrostar's Valhalla adapter makes and answers as
/// the upstream router does, in OSRM's format.
library;

import 'dart:async';
import 'dart:convert';

import 'package:flutter/foundation.dart';
import 'package:http/http.dart' as http;
import 'package:routing/routing.dart';

import '../store/store.dart' show LngLat, SettingsStore;
import '../user_agent.dart';
import 'route_source.dart';
import 'traffic.dart';

/// Where the premium relay is (`deploy/premium-relay/`): routes are asked for at
/// `<url>/route`. Empty means there's none, and every route is the device's.
const premiumRelayUrl = String.fromEnvironment('CARDINAL_PREMIUM_RELAY_URL');

/// Makes the adapter for driving with [alternates] routes besides the best, for
/// requests to [endpointUrl]: [ValhallaAdapters.of], or a fake in tests.
typedef RelayAdapters = Future<DirectionsAdapter> Function(
  String endpointUrl,
  int alternates,
);

/// [TrafficRelay] over the premium relay at [base].
///
/// Each request is Ferrostar's, with the options the device's router gets
/// ([ValhallaAdapters]), sent with the app's `User-Agent` and nothing a browser would
/// send. The relay's answer is read by the same adapter.
///
/// What comes back:
///
/// | Answer | Then |
/// |---|---|
/// | 200 with routes | the routes |
/// | the upstream router's own answer (a 200, or a 4xx other than 429 whose body has OSRM's `code`) that Ferrostar reads as no way there (`NoRoute`, `NoSegment`, `DistanceExceeded`) | [DirectionsError] of kind no route: a real answer |
/// | any other answer of the router's that Ferrostar can't make routes of | [RelayFailure] |
/// | the relay's own refusals (`{"error", "message"}`), 429, any 5xx, a body that isn't the router's | [RelayFailure] |
/// | no connection, or no answer within [routeTimeout] ([rerouteTimeout] under way) | [RelayFailure] |
/// | `abort` completes first | [http.RequestAbortedException] |
class PremiumRelay implements TrafficRelay {
  PremiumRelay(
    this.base, {
    required this._adapters,
    http.Client? client,
    this.routeTimeout = const Duration(seconds: 10),
    this.rerouteTimeout = const Duration(seconds: 5),
  }) : _client = cardinalHttpClient(client);

  /// The relay at [base], with the device's language and the app's units from
  /// [settings].
  factory PremiumRelay.withSettings(
    Uri base, {
    required SettingsStore settings,
    http.Client? client,
  }) {
    final made = <String, ValhallaAdapters>{};
    return PremiumRelay(
      base,
      client: client,
      adapters: (endpointUrl, alternates) =>
          (made[endpointUrl] ??= ValhallaAdapters(
            endpointUrl: endpointUrl,
            settings: settings,
          )).of(TravelMode.driving, alternates, wheelchair: false),
    );
  }

  /// The relay, such as `https://relay.example.org`.
  final Uri base;
  final RelayAdapters _adapters;
  final http.Client _client;

  /// How long a new trip's routes may take before the device's router is asked.
  final Duration routeTimeout;

  /// How long a reroute may take: shorter, as a driver is waiting off the route.
  final Duration rerouteTimeout;

  /// Where routes are asked for.
  Uri get routeUrl =>
      base.replace(path: '${base.path.replaceFirst(RegExp(r'/$'), '')}/route');

  @override
  Future<List<DirectionsRoute>> routes({
    required LngLat from,
    required LngLat to,
    Future<void>? abort,
  }) async {
    final adapter = await _adapters(
      routeUrl.toString(),
      ValhallaAdapters.alternates,
    );
    final made = adapter.request(
      from: directionsPoint(from),
      to: directionsPoint(to),
    );
    return _route(adapter, made, abort, routeTimeout, 'route');
  }

  @override
  Future<DirectionsRoute> reroute({
    required LngLat from,
    required LngLat to,
    required Future<DirectionsRequest> Function(DirectionsAdapter adapter)
    request,
  }) async {
    // Only the best, as the device's router is asked under way.
    final adapter = await _adapters(routeUrl.toString(), 0);
    final made = await request(adapter);
    final routes = await _route(adapter, made, null, rerouteTimeout, 'reroute');
    if (routes.isEmpty) throw const RelayFailure('no routes');
    return routes.first;
  }

  Future<List<DirectionsRoute>> _route(
    DirectionsAdapter adapter,
    DirectionsRequest made,
    Future<void>? abort,
    Duration timeout,
    String what,
  ) async {
    var aborted = false;
    unawaited(abort?.then((_) => aborted = true));
    final timedOut = Completer<void>();
    final timer = Timer(timeout, timedOut.complete);
    final watch = Stopwatch()..start();
    final int status;
    final List<int> body;
    try {
      final request = http.AbortableRequest(
        'POST',
        Uri.parse(made.url),
        abortTrigger: abort == null
            ? timedOut.future
            : Future.any([abort, timedOut.future]),
      );
      request.headers.addAll(made.headers);
      request.bodyBytes = made.body;
      final response = await http.Response.fromStream(
        await _client.send(request),
      );
      status = response.statusCode;
      body = response.bodyBytes;
    } on http.RequestAbortedException {
      if (aborted || !timedOut.isCompleted) rethrow;
      throw const RelayFailure('timed out');
    } on Object catch (e) {
      if (aborted) throw http.RequestAbortedException();
      throw RelayFailure('no answer (${e.runtimeType})');
    } finally {
      timer.cancel();
    }
    debugPrint(
      'cardinal-timing: relay $what ${watch.elapsedMilliseconds} ms ($status)',
    );
    if (!_routersAnswer(status, body)) {
      throw RelayFailure('status $status${_refusal(body)}');
    }
    try {
      return await adapter.parse(body: body);
    } on DirectionsError catch (e) {
      if (e.kind == DirectionsErrorKind.noRoute) rethrow;
      throw RelayFailure('status $status: ${e.message}');
    }
  }

  /// Whether a [status] and [body] are the router's answer, routes or why not, rather
  /// than the relay's or the network's: a 200, or a 4xx other than 429 whose body is
  /// OSRM's error, with a `code`.
  static bool _routersAnswer(int status, List<int> body) {
    if (status == 200) return true;
    if (status < 400 || status >= 500 || status == 429) return false;
    return switch (_json(body)) {
      {'code': String _} => true,
      _ => false,
    };
  }

  /// The relay's reason, if [body] is its refusal (`{"error": "<reason>", …}`).
  static String _refusal(List<int> body) => switch (_json(body)) {
    {'error': final String reason} => ': $reason',
    _ => '',
  };

  static Object? _json(List<int> body) {
    try {
      return jsonDecode(utf8.decode(body));
    } on FormatException {
      return null;
    }
  }
}
