/// A transit stop's or station's next departures on its card, from the app's own
/// transit data, and the routes that serve it: "Next departures" and "Routes here",
/// right after the heads-up notes.
///
/// The departures come from [NearbyTransitSource.nearby], asked from the place itself
/// (never from the rider): on the device, over the offline area's timetables, with the
/// real-time data its agencies publish, fetched whole and the same for every rider, and
/// nothing fetched in offline mode. Which of the answer's stops the place is, is
/// [matchStop]'s to say (`stop_match.dart`); the card shows nothing rather than another
/// stop's departures.
///
/// | Where it is ([StopDeparturesPhase])   | Next departures                | Routes here          |
/// |---------------------------------------|--------------------------------|----------------------|
/// | not a stop or station                 | none, nothing asked            | none                 |
/// | the place's fuller copy on its way,   | the skeleton: the title over   | OSM's `route_ref`    |
/// | or the first answer (`asking`)        | [placeDepartureRows] still rows |                     |
/// | matched (`shown`)                     | the soonest [placeDepartureRows] | the matched stops' |
/// |                                       | departures, by badge, headsign | routes, as badges    |
/// |                                       | and countdown; "All departures ›" |                   |
/// |                                       | when they're all one route's page |                   |
/// | matched, nothing left in the horizon  | "No departures in the next 2 hours" | as above        |
/// | no match, ambiguous, no offline area, | none, and nothing asked again  | OSM's `route_ref`    |
/// | outside it, no timetables, failed, or |                                |                      |
/// | no answer within [placeDeparturesPatience] (`none`) |                  |                      |
///
/// The match is made once, from the first answer, and kept: later answers show the
/// departures of the same GTFS stops. While the card shows (the app in front, no page
/// over it), it asks again every [nearbyRefresh], as the Nearby tab does, and at once
/// when real-time data it went without arrives; countdowns tick each second. A refresh
/// that fails leaves the departures there were. Covered or closed, it asks nothing.
///
/// Everything here is below the glance, so nothing it does moves the glance; the
/// skeleton has the rows' height, so departures arriving move nothing either.
library;

import 'dart:async';

import 'package:flutter/foundation.dart' show ValueListenable;
import 'package:http/http.dart' as http;
import 'package:material_ui/material_ui.dart';

import '../directions/transit_details.dart' show RouteBadge;
import '../directions/transit_plan.dart';
import '../transit/countdown.dart';
import '../transit/nearby_page.dart' show CountdownNumber, nearbyRefresh;
import '../transit/nearby_source.dart';
import '../transit/nearby_transit.dart';
import 'place_section.dart';
import 'stop_match.dart';

/// How many departures the card lists.
const placeDepartureRows = 3;

/// How long the card waits for its first answer before letting the section go.
const placeDeparturesPatience = Duration(seconds: 12);

/// Where a card's departures are: see the library's documentation.
enum StopDeparturesPhase { asking, shown, none }

/// One departure the card lists: [departure] of [route] on [page], from one of the
/// matched stops.
typedef PlaceDeparture = ({
  NearbyRoute route,
  HeadsignPage page,
  NearbyDeparture departure,
});

/// Asks [source] for the departures of the GTFS stops [stop] is, while [showing], and
/// tells its listeners as they change: see the library's documentation.
class StopDepartures extends ChangeNotifier {
  StopDepartures({
    required this.source,
    required this.stop,
    this.clock = DateTime.now,
  }) : now = ValueNotifier(clock());

  final NearbyTransitSource source;
  final OsmStop stop;
  final DateTime Function() clock;

  /// What the countdowns count down by: ticks each second while it runs.
  final ValueNotifier<DateTime> now;

  StopDeparturesPhase _phase = StopDeparturesPhase.asking;
  StopDeparturesPhase get phase => _phase;

  /// The first answer's match, once it's in.
  StopMatch? _match;
  StopMatch? get match => _match;

  /// The latest answer.
  NearbyTransit? _answer;

  bool _appShown = true;
  bool _covered = false;
  bool _started = false;
  bool _running = false;
  bool _disposed = false;

  Timer? _tick;
  Timer? _refresh;
  Timer? _patience;
  AppLifecycleListener? _lifecycle;

  /// Completes to abandon the question being asked, if any.
  Completer<void>? _asking;

  /// Counts questions and abandonments: only the latest answer counts.
  int _asks = 0;

  /// Starts asking, and follows the app coming to the front and leaving it.
  void start() {
    if (_started || _disposed) return;
    _started = true;
    _appShown = switch (WidgetsBinding.instance.lifecycleState) {
      AppLifecycleState.hidden ||
      AppLifecycleState.paused ||
      AppLifecycleState.detached => false,
      _ => true,
    };
    _lifecycle = AppLifecycleListener(
      onShow: () {
        _appShown = true;
        _update();
      },
      onHide: () {
        _appShown = false;
        _update();
      },
    );
    _update();
  }

  /// Whether a page covers the card.
  set covered(bool covered) {
    _covered = covered;
    _update();
  }

  void _update() {
    final showing =
        _started &&
        !_disposed &&
        _appShown &&
        !_covered &&
        _phase != StopDeparturesPhase.none;
    if (showing && !_running) {
      _run();
    } else if (!showing && _running) {
      _halt();
    }
  }

  void _run() {
    _running = true;
    now.value = clock();
    _tick = Timer.periodic(
      const Duration(seconds: 1),
      (_) => now.value = clock(),
    );
    _refresh = Timer.periodic(nearbyRefresh, (_) {
      // A slow answer isn't abandoned for the next.
      if (_asking == null) unawaited(_ask());
    });
    if (_phase == StopDeparturesPhase.asking) {
      _patience = Timer(placeDeparturesPatience, () => _give(up: true));
    }
    unawaited(_ask());
  }

  void _halt() {
    _running = false;
    _tick?.cancel();
    _refresh?.cancel();
    _patience?.cancel();
    _tick = _refresh = _patience = null;
    _asking?.complete();
    _asking = null;
    _asks++;
  }

  /// No departures to show: the section goes, and nothing is asked again.
  void _give({bool up = false}) {
    if (up) debugPrint('place departures: no answer in time');
    _phase = StopDeparturesPhase.none;
    _halt();
    if (!_disposed) notifyListeners();
  }

  Future<void> _ask() async {
    _asking?.complete();
    final asking = _asking = Completer<void>();
    final ask = ++_asks;
    try {
      final answer = await source.nearby(
        location: stop.point,
        // The stop's departures, not the rider's: the walk doesn't rule any out.
        access: TransitAccess.walking,
        abort: asking.future,
      );
      if (asking.isCompleted || _disposed) return;
      _apply(answer);
      if (_phase == StopDeparturesPhase.shown) unawaited(_whenLive(ask));
    } on http.RequestAbortedException {
      if (!asking.isCompleted) rethrow;
    } on Object catch (e) {
      if (asking.isCompleted || _disposed) return;
      // No offline area, outside it, no timetables, or a failure: nothing to show the
      // first time; later, the departures there were stay.
      debugPrint('place departures: $e');
      if (_phase == StopDeparturesPhase.asking) _give();
    } finally {
      if (identical(_asking, asking)) _asking = null;
    }
  }

  void _apply(NearbyTransit answer) {
    if (_match == null) {
      final match = _match = matchStop(stop, stopCandidates(answer));
      debugPrint('place departures: $match');
      if (!match.matched) {
        _give();
        return;
      }
      _patience?.cancel();
      _patience = null;
      _phase = StopDeparturesPhase.shown;
    }
    _answer = answer;
    notifyListeners();
  }

  /// Asks again once real-time data question [asked] went without arrives, if nothing
  /// has been asked since.
  Future<void> _whenLive(int asked) async {
    if (!await source.realtimeArrived()) return;
    if (_disposed || !_running || asked != _asks || _asking != null) return;
    await _ask();
  }

  /// The pages of the latest answer that leave one of the matched stops, with their
  /// routes.
  Iterable<(NearbyRoute, HeadsignPage)> get _pages sync* {
    final stops = _match?.stops ?? const {};
    for (final route in _answer?.routes ?? const <NearbyRoute>[]) {
      for (final page in route.pages) {
        if (stops.contains((
          feed: page.stop.feed ?? route.feed,
          stopId: page.stop.id,
        ))) {
          yield (route, page);
        }
      }
    }
  }

  /// The soonest [placeDepartureRows] departures from the matched stops that haven't
  /// left by [now], canceled and skipped ones among them.
  List<PlaceDeparture> departures(DateTime now) {
    final all = [
      for (final (route, page) in _pages)
        for (final departure in page.departures)
          if (!departure.departure.isBefore(now))
            (route: route, page: page, departure: departure),
    ]..sort((a, b) => a.departure.departure.compareTo(b.departure.departure));
    return all.take(placeDepartureRows).toList();
  }

  /// The routes that leave the matched stops, by name, numbers in order.
  List<TransitRoute> get routes {
    final byKey = <RouteKey, TransitRoute>{
      for (final (route, _) in _pages) route.key: route.route,
    };
    return byKey.values.toList()..sort((a, b) => _compareNames(a.name, b.name));
  }

  /// The one page every departure from the matched stops is on, which "All
  /// departures" opens; null when there's more than one.
  (NearbyRoute, HeadsignPage)? get onlyPage {
    final pages = _pages.toList();
    return pages.length == 1 ? pages.single : null;
  }

  @override
  void dispose() {
    _disposed = true;
    _halt();
    _lifecycle?.dispose();
    now.dispose();
    super.dispose();
  }
}

/// Route names in order, those that start with a number by it: 8, 44, 1 Line, A Line.
int _compareNames(String a, String b) {
  final x = int.tryParse(RegExp(r'^\d+').stringMatch(a) ?? '');
  final y = int.tryParse(RegExp(r'^\d+').stringMatch(b) ?? '');
  if (x != null && y != null && x != y) return x - y;
  if (x != null && y == null) return -1;
  if (x == null && y != null) return 1;
  return a.compareTo(b);
}

/// The card's transit sections for a place with [tags]: none unless [stop] (the place
/// is a stop or station). [departures] is null until the place's fuller copy is in, when
/// the skeleton shows. [onOpen] opens a route's page from its stop.
List<PlaceSection> transitSections({
  required Map<String, String> tags,
  required bool stop,
  required StopDepartures? departures,
  required void Function(NearbyRoute route, HeadsignPage page) onOpen,
}) {
  if (!stop) return const [];
  final phase = departures?.phase ?? StopDeparturesPhase.asking;
  final routes = phase == StopDeparturesPhase.shown
      ? departures!.routes
      : const <TransitRoute>[];
  final refs = [
    for (final r in (tags['route_ref'] ?? '').split(RegExp('[;,]')))
      if (r.trim().isNotEmpty) r.trim(),
  ];
  final only = phase == StopDeparturesPhase.shown ? departures!.onlyPage : null;
  return [
    if (phase != StopDeparturesPhase.none)
      PlaceSection(
        key: const ValueKey('departures'),
        title: 'Next departures',
        padded: false,
        aux: _AllDepartures(
          onTap: only == null ? null : () => onOpen(only.$1, only.$2),
        ),
        child: phase == StopDeparturesPhase.asking
            ? const _Skeleton()
            : _Departures(departures: departures!, onOpen: onOpen),
      ),
    if (routes.isNotEmpty)
      PlaceSection(
        key: const ValueKey('routes here'),
        title: 'Routes here',
        card: false,
        child: Wrap(
          spacing: 6,
          runSpacing: 6,
          children: [for (final r in routes) RouteBadge(route: r)],
        ),
      )
    else if (refs.isNotEmpty)
      PlaceSection(
        key: const ValueKey('routes here'),
        title: 'Routes here',
        card: false,
        child: PlacePills(
          children: [for (final r in refs) PlacePill(label: r)],
        ),
      ),
  ];
}

/// The height of a departure's row, and of the skeleton's.
const _rowHeight = 40.0;

/// "All departures ›", in the accent; without [onTap], its room only, so the heading
/// keeps its height whether it's there or not (the title and it may not fit side by
/// side).
class _AllDepartures extends StatelessWidget {
  const _AllDepartures({required this.onTap});

  final VoidCallback? onTap;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final color = theme.colorScheme.primary;
    final link = InkWell(
      borderRadius: BorderRadius.circular(4),
      onTap: onTap,
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          Text(
            'All departures',
            style: theme.textTheme.bodySmall?.copyWith(
              fontSize: 13,
              fontWeight: FontWeight.w500,
              color: color,
            ),
          ),
          Icon(Icons.chevron_right, size: 18, color: color),
        ],
      ),
    );
    return onTap == null
        ? ExcludeSemantics(
            child: Visibility.maintain(visible: false, child: link),
          )
        : link;
  }
}

/// The soonest departures, counting down by the controller's clock.
class _Departures extends StatelessWidget {
  const _Departures({required this.departures, required this.onOpen});

  final StopDepartures departures;
  final void Function(NearbyRoute route, HeadsignPage page) onOpen;

  @override
  Widget build(BuildContext context) {
    final ValueListenable<DateTime> now = departures.now;
    return ValueListenableBuilder(
      valueListenable: now,
      builder: (context, now, _) {
        final list = departures.departures(now);
        if (list.isEmpty) {
          final theme = Theme.of(context);
          return SizedBox(
            height: _rowHeight,
            child: Align(
              alignment: AlignmentDirectional.centerStart,
              child: Text(
                'No departures in the next 2 hours',
                style: theme.textTheme.bodyMedium?.copyWith(
                  color: theme.colorScheme.onSurfaceVariant,
                ),
              ),
            ),
          );
        }
        return PlaceRows(
          children: [
            for (final d in list)
              _DepartureRow(
                key: ValueKey(
                  '${d.route.feed} ${d.departure.tripId} '
                  '${d.departure.startDate}',
                ),
                departure: d,
                now: now,
                onTap: () => onOpen(d.route, d.page),
              ),
          ],
        );
      },
    );
  }
}

/// A departure: its route's badge, where it goes, and how long until it leaves.
class _DepartureRow extends StatelessWidget {
  const _DepartureRow({
    super.key,
    required this.departure,
    required this.now,
    required this.onTap,
  });

  final PlaceDeparture departure;
  final DateTime now;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final d = departure.departure;
    final headsign = d.headsign ?? departure.page.headsigns.firstOrNull ?? '';
    return InkWell(
      onTap: onTap,
      child: ConstrainedBox(
        constraints: const BoxConstraints(minHeight: _rowHeight),
        child: Row(
          children: [
            RouteBadge(route: departure.route.route),
            const SizedBox(width: 10),
            Expanded(
              child: Text(
                headsign,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: theme.textTheme.bodyMedium,
              ),
            ),
            const SizedBox(width: 8),
            CountdownNumber(
              Countdown(d, now: now),
              numberStyle: const TextStyle(fontSize: 15),
              unitStyle: const TextStyle(fontSize: 13),
              liveSize: 13,
              liveColored: true,
            ),
          ],
        ),
      ),
    );
  }
}

/// Where departures are coming: still rows of a badge and a line, as tall as theirs.
/// Nothing says it's loading.
class _Skeleton extends StatelessWidget {
  const _Skeleton();

  static const _widths = [0.62, 0.48, 0.55];

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final ink = theme.colorScheme.onSurface;
    final fill = ink.withValues(
      alpha: theme.brightness == Brightness.dark ? 0.12 : 0.07,
    );
    Widget bar(double width, double height) => Container(
      width: width,
      height: height,
      decoration: BoxDecoration(
        color: fill,
        borderRadius: BorderRadius.circular(6),
      ),
    );
    return ExcludeSemantics(
      child: LayoutBuilder(
        builder: (context, constraints) => PlaceRows(
          key: const ValueKey('departures skeleton'),
          children: [
            for (final width in _widths)
              SizedBox(
                height: _rowHeight,
                child: Row(
                  children: [
                    bar(34, 22),
                    const SizedBox(width: 10),
                    bar((constraints.maxWidth - 44) * width, 12),
                  ],
                ),
              ),
          ],
        ),
      ),
    );
  }
}
