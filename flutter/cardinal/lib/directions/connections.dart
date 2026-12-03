/// Which departure of each ride in a journey the rider means to take, and what that
/// makes of the rest of the journey: a ride's connections are the departures listed
/// with it, and taking a later one of a ride can mean a later one of the next.
///
/// It starts with each ride's suggested departure, the plan's own. Choosing another
/// one of a ride sets when the rider can be at the next ride's boarding stop (its
/// arrival plus the next ride's [TransitLeg.transferSeconds]), and so which of the
/// next ride's departures they can make. Down the journey, each ride after keeps what
/// was chosen for it while that can still be made. Otherwise, while every ride before
/// it takes its suggested departure, it takes its own suggested one; once a ride before
/// takes another, it takes the departure that can be made and reaches its alighting
/// stop first (the suggested one, then the earliest to leave, on a tie). So a later
/// ride doesn't wait on a train that the plan chose for a bus the rider now gets
/// earlier. A ride none of whose departures can be made has no connection in its list,
/// and what comes after it isn't known.
///
/// The first ride's departures are made as the clock has it, when the chain is given
/// the time ([ConnectionChain.now]): one can be made if it leaves once the rider,
/// setting out now, can be at its stop after the streets to it, and the plan doesn't
/// have it missed. As time passes they're missed one by one, and the rest of the
/// journey follows as it does a choice. Without the time, they're made as the plan
/// has them, unless the chain is [ConnectionChain.untimed]: then every one that runs
/// can be made, the plan's misses too, since only where the rider is says whether
/// they make one.
///
/// | A ride's choice | When | Then |
/// |---|---|---|
/// | the suggested one | the plan is read | each ride's suggested departure |
/// | any | the rider chooses one they can make | that one, chosen |
/// | chosen | the ride before changes and it can still be made | it stays |
/// | not chosen | every ride before takes its suggested one | the suggested one, if it can be made |
/// | not chosen, or chosen and can't be made | otherwise | the one that can be made and arrives first |
/// | any | none can be made | no connection, and the rides after unknown |
/// | the first ride's, any | the clock passes the last moment it can be made | it can't be made: as for a choice that can't be |
/// | the first ride's, any | the clock passes the last moment the last of them can be made | no connection: every departure gone, and the rides after unknown |
/// | the first ride's, any | the chain is made [ConnectionChain.untimed] | each that runs can be made, the plan's misses too, until it's given the time again |
/// | chosen | a new plan still lists it | it stays, if it can still be made |
/// | any | a new plan has a journey of the departures taken ([ConnectionChain.takes]), and the chain is moved onto it | each stays, chosen if it was, and is now that journey's suggested one |
/// | any | a new plan hasn't the journey | each ride's departures as last looked up between its two stops, if they have been ([ConnectionChain.relist]); otherwise as a ride of that plan between the same two stops lists them, or as they were if none is; a choice stays if it's still listed and can still be made |
/// | any | a ride's departures are looked up between its two stops, for a journey no plan has | that ride's departures are those; a choice stays if it's still listed and can still be made, and a ride with no connection has one again if one of them can be made |
/// | held ([ConnectionChain.holding]) | anything above makes it one that can't be made by when the rider is ready | it stays while it runs, [RideChoice.tight], the rides after following from it |
/// | held | the rider chooses another they can make | that one, held in its place |
///
/// Go mode also gives the chain its estimates ([TripEstimates], [ConnectionChain.estimating]):
/// when a ride reaches its alighting stop as the rider's progress has it, when they'll
/// be at a ride's boarding stop as their walk has it, and when they'll reach the
/// destination. The rules above judge each connection from those in place of what the
/// departures listed say, so a ride running late as the rider sees it makes a later
/// one of the next ride, or none.
///
/// Holding rides is for go mode, whose rider has taken them, or is on the way to the
/// last held one's stop, or at it: the data says when the rider can be there, but only
/// where they are says whether they make it. Trip details holds none, and nothing
/// above changes without a hold.
library;

import 'package:flutter/foundation.dart' show immutable, listEquals, mapEquals;

import 'transit_plan.dart';

/// One run of a trip: a `trip_id` on its service day.
typedef DepartureRun = ({String tripId, String? startDate});

/// [departure]'s run, of [ride]'s departures: the planner leaves out a departure's
/// service day when it's the ride's own.
DepartureRun _runOf(RideDeparture departure, TransitLeg ride) => (
  tripId: departure.tripId,
  startDate: departure.startDate ?? ride.startDate,
);

/// Whether a ride's chosen departure can be made, as the choices before it have it.
enum RideConnection {
  /// It can: the rider makes the ride.
  made,

  /// None of the ride's departures can be made.
  none,

  /// A ride before it has no connection, so nothing is known of this one.
  unknown,
}

/// Where a time came from, best first.
enum TimeSource {
  /// It happened: the rider got off then.
  actual,

  /// From where the rider, or else their vehicle, is along the ride, and the timetable.
  measured,

  /// As real-time data predicts it.
  realtime,

  /// As the timetable has it.
  scheduled;

  /// Whether it's from what's happening now, not the timetable alone.
  bool get live => this != scheduled;
}

/// When a run of a ride reaches its alighting stop, as go mode estimates it, and from
/// what.
typedef RideEstimate = ({DateTime at, TimeSource source, DepartureRun? run});

/// Go mode's estimates of a journey's times ([ConnectionChain.estimating]), each in
/// place of what the departures listed say: by ride (its index in
/// [ConnectionChain.rides]), when it reaches its alighting stop, where that came from,
/// and the run it's of ([RideChoice.run]), and when the rider can be at its boarding
/// stop; and when the rider reaches the destination.
///
/// A ride's arrival stands only while the departure taken is the run it's of: one
/// chosen in its place has its own times until it's estimated in turn.
@immutable
class TripEstimates {
  const TripEstimates({
    this.arrivals = const {},
    this.ready = const {},
    this.destination,
  });

  static const none = TripEstimates();

  final Map<int, RideEstimate> arrivals;
  final Map<int, DateTime> ready;
  final DateTime? destination;

  @override
  bool operator ==(Object other) =>
      other is TripEstimates &&
      mapEquals(other.arrivals, arrivals) &&
      mapEquals(other.ready, ready) &&
      other.destination == destination;

  @override
  int get hashCode => Object.hash(
    Object.hashAllUnordered(arrivals.entries.map((e) => (e.key, e.value))),
    Object.hashAllUnordered(ready.entries.map((e) => (e.key, e.value))),
    destination,
  );
}

/// What's chosen for one ride of a journey.
class RideChoice {
  RideChoice._({
    required this.ride,
    required this.departures,
    required this.first,
    required this.ready,
    required this.catchable,
    required this.index,
    required this.chosen,
    required this.connection,
    this.held = false,
    this.estimate,
  });

  final TransitLeg ride;

  /// When go mode estimates the departure taken reaches the alighting stop, and from
  /// what ([TripEstimates]); null where it has no estimate of this run, and [arrival]
  /// is as listed.
  final RideEstimate? estimate;

  /// The run of the departure taken: the departure's, or where the ride lists none,
  /// the ride's own; null where that names no trip.
  DepartureRun? get run => runOf(departure, ride);

  /// The run of [departure], one of [ride]'s, or of [ride] itself without one.
  static DepartureRun? runOf(RideDeparture? departure, TransitLeg ride) {
    if (departure != null) return _runOf(departure, ride);
    final trip = ride.tripId;
    return trip == null ? null : (tripId: trip, startDate: ride.startDate);
  }

  /// Departures between the ride's two stops, by departure, as last known: the ride's
  /// own [TransitLeg.departures], those a newer plan lists between the same stops, as
  /// [ConnectionChain.refresh] has them, or those looked up between them, as
  /// [ConnectionChain.relist] has them.
  final List<RideDeparture> departures;

  /// Whether it's the journey's first ride, whose departures are made by the clock.
  final bool first;

  /// When the rider can be at its boarding stop, from the departure taken of the ride
  /// before; null for the first ride, and where that isn't known (no
  /// [TransitLeg.transferSeconds], or nothing before is made).
  final DateTime? ready;

  /// For each of [departures], whether the rider can make it: it runs, and it leaves
  /// once they're [ready]; or for the first ride, the plan doesn't have it missed
  /// (unless the chain is [ConnectionChain.untimed]), and with the time given, it
  /// leaves once the rider can be at the stop, setting out then.
  final List<bool> catchable;

  /// The departure taken, in [departures]; null when the ride lists none (it
  /// takes the ride's own) or [connection] isn't [RideConnection.made].
  final int? index;

  /// Whether the rider chose [index] themselves, rather than it following from the
  /// rides before.
  final bool chosen;
  final RideConnection connection;

  /// Whether the departure taken is held ([ConnectionChain.holding]): it stays while
  /// it runs, whether or not it can be made.
  final bool held;

  bool get made => connection == RideConnection.made;

  /// Whether the departure taken is held though it can't be made: it leaves before the
  /// rider can be at the stop, as the data has it. Never for a ride that lists no
  /// departures.
  bool get tight => made && index != null && !catchable[index!];

  /// The departure taken, if the ride lists its departures.
  RideDeparture? get departure => index == null ? null : departures[index!];

  /// The last of [departures] that runs, if any does.
  RideDeparture? get lastRunning =>
      departures.where((d) => d.status.runs).lastOrNull;

  /// Whether the departure taken is the plan's own, whose stops the plan lists.
  bool get suggested => made && (departure?.suggested ?? true);

  /// When it leaves the boarding stop, if it's made.
  DateTime? get departureTime =>
      made ? departure?.departure ?? ride.departure : null;

  /// When it reaches the alighting stop, if it's made: as go mode estimates it, if it
  /// does ([estimate]), else as listed ([listedArrival]).
  DateTime? get arrival => made ? estimate?.at ?? listedArrival : null;

  /// When the departure taken reaches the alighting stop as listed, if it's made.
  DateTime? get listedArrival =>
      made ? departure?.arrival ?? ride.arrival : null;

  /// Where [arrival] came from.
  TimeSource get arrivalSource =>
      estimate?.source ??
      (realtime ? TimeSource.realtime : TimeSource.scheduled);

  /// The route of the departure taken: another than the ride's, perhaps.
  TransitRoute? get route => departure?.route ?? ride.route;

  /// Where the departure taken is headed: the planner leaves out a departure's headsign
  /// when it reads the same as the ride's, whatever route the departure is on.
  String? get headsign => switch (departure) {
    null || RideDeparture(suggested: true) => ride.headsign,
    final d => d.headsign ?? ride.headsign,
  };

  /// Whether the times of the departure taken came from real-time data.
  bool get realtime =>
      suggested ? ride.realtime : departure?.realtime ?? ride.realtime;

  /// The leg of the departure taken, with its stops and trips, when it's known:
  /// [fetched] if it's that departure's, looked up apart from the plan (for the
  /// suggested one too, as go mode looks it up again for newer real-time data); else
  /// the ride's own for the suggested one, whose leg the plan has. Null otherwise,
  /// when only its boarding and alighting stops are known.
  TransitLeg? legTaken(TransitLeg? fetched) {
    if (!made) return null;
    final departure = this.departure;
    final tripId = departure?.tripId ?? ride.tripId;
    // The planner leaves out a departure's service day when it's the ride's own.
    final startDate = departure?.startDate ?? ride.startDate;
    final same =
        fetched != null &&
        tripId != null &&
        fetched.stops.length >= 2 &&
        fetched.tripId == tripId &&
        (fetched.startDate == null || fetched.startDate == startDate);
    if (same) return fetched;
    return suggested ? ride : null;
  }

  /// Seconds waited at the boarding stop for the departure taken: from when the rider
  /// is [ready] when that's known, as the plan has it otherwise.
  int get waitSeconds => switch ((ready, departureTime)) {
    (final ready?, final leaves?) => leaves.difference(ready).inSeconds,
    _ => ride.waitSeconds,
  };
}

/// What's chosen for each ride of a [journey]: see the library's description.
class ConnectionChain {
  /// [journey] as the plan has it: each ride's suggested departure. With [now], the
  /// first ride's departures are made as the clock has it then.
  factory ConnectionChain(Journey journey, {DateTime? now}) =>
      ConnectionChain._evaluate(journey, const {}, null, now);

  ConnectionChain._(
    this.journey,
    this.rides,
    this._picks,
    this._departures,
    this.now,
    this._held,
    this._untimed,
    this.estimates,
  );

  /// Works out each ride's choice from [picks], the departures chosen by ride, with
  /// [departures] in place of the rides' own where it's given, at [now], each ride of
  /// [held] keeping the run it holds (null for the ride's own, where it lists none)
  /// while that runs. With [untimed] (and no [now]), the first ride's departures the
  /// plan has missed can be made.
  factory ConnectionChain._evaluate(
    Journey journey,
    Map<int, DepartureRun> picks,
    List<List<RideDeparture>>? departures,
    DateTime? now, [
    Map<int, DepartureRun?> held = const {},
    bool untimed = false,
    TripEstimates estimates = TripEstimates.none,
  ]) {
    final rides = journey.rides.toList();
    final choices = <RideChoice>[];
    final kept = <int, DepartureRun>{};
    final stillHeld = <int, DepartureRun?>{};
    DateTime? before;
    var broken = false;
    // Whether every ride so far takes its suggested departure, so the rider reaches
    // this one's boarding stop when the plan has them there.
    var asPlanned = true;
    // When the rider, setting out now, can be at the first ride's stop.
    final atStop = now?.add(_toFirstStop(journey));
    for (final (i, ride) in rides.indexed) {
      final listed = departures?[i] ?? ride.departures;
      if (broken) {
        choices.add(
          RideChoice._(
            ride: ride,
            departures: listed,
            first: i == 0,
            ready: null,
            catchable: List.filled(listed.length, false),
            index: null,
            chosen: false,
            connection: RideConnection.unknown,
          ),
        );
        continue;
      }
      final transfer = ride.transferSeconds;
      final ready =
          estimates.ready[i] ??
          (i == 0 || before == null || transfer == null
              ? null
              : before.add(Duration(seconds: transfer)));
      bool makes(DateTime leaves) => switch ((i, ready, atStop)) {
        (_, final ready?, _) => !leaves.isBefore(ready),
        (0, null, final atStop?) => !leaves.isBefore(atStop),
        _ => true,
      };
      // Untimed, the plan's misses of the first ride don't stand: go mode follows a
      // journey whose first departures may have left by when it was planned, and a
      // late bus can still be boarded.
      final plansMisses = !(untimed && i == 0);
      final catchable = [
        for (final d in listed)
          d.status.runs &&
              (ready == null
                  ? !(plansMisses && d.missed) && makes(d.departure)
                  : makes(d.departure)),
      ];
      int? index;
      var chosen = false;
      // A held run stays while it runs, whether the rider can make it or not.
      final holds = held.containsKey(i);
      final heldAt = !holds || listed.isEmpty
          ? -1
          : listed.indexWhere(
              (d) => d.status.runs && _runOf(d, ride) == held[i],
            );
      final keepsHold = holds && (listed.isEmpty || heldAt >= 0);
      if (keepsHold) stillHeld[i] = held[i];
      final made =
          keepsHold ||
          (listed.isEmpty ? makes(ride.departure) : catchable.contains(true));
      if (heldAt >= 0) {
        index = heldAt;
        final pick = picks[i];
        if (pick != null && pick == held[i]) {
          chosen = true;
          kept[i] = pick;
        }
      } else if (listed.isNotEmpty && made) {
        final pick = picks[i];
        final picked = pick == null
            ? -1
            : listed.indexWhere((d) => _runOf(d, ride) == pick);
        if (picked >= 0 && catchable[picked]) {
          index = picked;
          chosen = true;
          kept[i] = pick!;
        } else {
          final own = listed.indexWhere((d) => d.suggested);
          index = asPlanned && own >= 0 && catchable[own]
              ? own
              : _arrivesFirst(listed, catchable);
        }
      }
      final choice = RideChoice._(
        ride: ride,
        departures: listed,
        first: i == 0,
        ready: ready,
        catchable: catchable,
        index: index,
        chosen: chosen,
        connection: made ? RideConnection.made : RideConnection.none,
        held: keepsHold,
        estimate: switch (estimates.arrivals[i]) {
          final e?
              when made &&
                  e.run ==
                      RideChoice.runOf(
                        index == null ? null : listed[index],
                        ride,
                      ) =>
            e,
          _ => null,
        },
      );
      choices.add(choice);
      asPlanned = asPlanned && choice.suggested;
      before = choice.arrival;
      broken = !made;
    }
    return ConnectionChain._(
      journey,
      choices,
      kept,
      departures,
      now,
      stillHeld,
      untimed && now == null,
      estimates,
    );
  }

  /// How long the streets to [journey]'s first ride take: its legs before that ride.
  static Duration _toFirstStop(Journey journey) => Duration(
    seconds: journey.legs
        .takeWhile((leg) => leg is! TransitLeg)
        .fold(0, (sum, leg) => sum + leg.duration),
  );

  /// Of the departures that can be made, the one reaching the alighting stop first:
  /// on a tie the suggested one, then the earliest to leave (the list's order).
  static int _arrivesFirst(
    List<RideDeparture> departures,
    List<bool> catchable,
  ) {
    var best = -1;
    for (final (i, d) in departures.indexed) {
      if (!catchable[i]) continue;
      if (best < 0) {
        best = i;
        continue;
      }
      final b = departures[best];
      final earlier = d.arrival.isBefore(b.arrival);
      final tie = d.arrival.isAtSameMomentAs(b.arrival);
      if (earlier || (tie && d.suggested && !b.suggested)) best = i;
    }
    return best;
  }

  final Journey journey;

  /// What's chosen for each of [journey]'s rides, in order.
  final List<RideChoice> rides;

  /// The departures the rider chose, by ride, that can still be made.
  final Map<int, DepartureRun> _picks;

  /// Each ride's departures where they're no longer [journey]'s own (see [refresh]
  /// and [relist]).
  final List<List<RideDeparture>>? _departures;

  /// The time the first ride's departures are made as, or null for as the plan has
  /// them (or, [untimed], as every one that runs can be).
  final DateTime? now;

  /// The runs held, by ride ([holding]): null for a ride's own, where it lists none.
  final Map<int, DepartureRun?> _held;

  /// Whether it's [untimed]: no time, and the first ride's departures the plan has
  /// missed can be made.
  final bool _untimed;

  /// Go mode's estimates the choices are judged from ([estimating]).
  final TripEstimates estimates;

  /// The same choices judged from [estimates]: see the library's description.
  /// Unchanged if they're as they are.
  ConnectionChain estimating(TripEstimates estimates) =>
      estimates == this.estimates
      ? this
      : ConnectionChain._evaluate(
          journey,
          _picks,
          _departures,
          now,
          _held,
          _untimed,
          estimates,
        );

  /// With the rider taking departure [departure] of ride [ride] (its index in
  /// [Journey.rides]), and the rides after following from it; held instead, if the
  /// ride is. Unchanged if they can't make that one.
  ConnectionChain select(int ride, int departure) {
    final choice = rides[ride];
    if (!choice.made || !choice.catchable[departure]) return this;
    final run = _runOf(choice.departures[departure], choice.ride);
    return ConnectionChain._evaluate(
      journey,
      {..._picks, ride: run},
      _departures,
      now,
      _held.containsKey(ride) ? {..._held, ride: run} : _held,
      _untimed,
      estimates,
    );
  }

  /// With the rider on departure [departure] of ride [ride], as boarding says: taken
  /// and held ([holding]) whatever the rides before say of when the rider could be at
  /// its stop, since the rider is on it, and the rides after following from it.
  /// Unchanged if that departure doesn't run.
  ConnectionChain board(int ride, int departure) {
    final choice = rides[ride];
    if (departure < 0 ||
        departure >= choice.departures.length ||
        !choice.departures[departure].status.runs) {
      return this;
    }
    final run = _runOf(choice.departures[departure], choice.ride);
    return ConnectionChain._evaluate(
      journey,
      {..._picks, ride: run},
      _departures,
      now,
      {..._held, ride: run},
      _untimed,
      estimates,
    );
  }

  /// With the departures taken of the rides up to and including [through] (by index)
  /// held, and no others: each stays, whatever the departures listed later, or the
  /// rides before, say of when the rider can be at its stop, for as long as it runs
  /// ([RideChoice.tight] says when it can't be made). A ride with no connection isn't
  /// held; a null [through] holds none. Unchanged if that's as it is.
  ConnectionChain holding(int? through) {
    final held = <int, DepartureRun?>{
      for (final (i, choice) in rides.indexed)
        if (through != null && i <= through && choice.made)
          i: switch (choice.departure) {
            final d? => _runOf(d, choice.ride),
            null => null,
          },
    };
    if (mapEquals(held, _held)) return this;
    return ConnectionChain._evaluate(
      journey,
      _picks,
      _departures,
      now,
      held,
      _untimed,
      estimates,
    );
  }

  /// The same choices at [now]: those that can still be made then stay.
  ConnectionChain at(DateTime now) => ConnectionChain._evaluate(
    journey,
    _picks,
    _departures,
    now,
    _held,
    false,
    estimates,
  );

  /// The same choices without the time, as go mode follows a journey that Trip details
  /// made by the clock: neither the clock nor the plan misses any of the first ride's
  /// departures that run, since only where the rider is says whether they make one (a
  /// late bus can still be boarded). Choices, newer plans and departures looked up
  /// keep it so; [at] gives it the time again. Unchanged if it's untimed already.
  ConnectionChain get untimed => _untimed
      ? this
      : ConnectionChain._evaluate(
          journey,
          _picks,
          _departures,
          null,
          _held,
          true,
          estimates,
        );

  /// The same choices in [journey], a newer plan of this journey: each that it still
  /// lists, and that can still be made, stays.
  ConnectionChain rebase(Journey journey) {
    final same = journey.rides.length == rides.length;
    return ConnectionChain._evaluate(
      journey,
      same ? _picks : const {},
      null,
      now,
      same ? _held : const {},
      _untimed,
      same ? estimates : TripEstimates.none,
    );
  }

  /// The same choices with the departures of a newer plan's [journeys], none of them
  /// this journey: each ride's as the first ride among them between the same two
  /// stops lists them, or as they were if none is, or if the ride is one of [keep]
  /// (by its index in [rides]), whose departures were looked up and stay until
  /// they're looked up again. Each choice they still list, and that can still be made,
  /// stays.
  ConnectionChain refresh(
    Iterable<Journey> journeys, {
    Set<int> keep = const {},
  }) {
    final others = [for (final j in journeys) ...j.rides];
    return ConnectionChain._evaluate(
      journey,
      _picks,
      [
        for (final (i, choice) in rides.indexed)
          switch (keep.contains(i)
              ? null
              : others.where((o) => _sameStops(o, choice.ride)).firstOrNull) {
            final other? => [
              for (final d in other.departures)
                d.relisted(from: other, to: choice.ride),
            ],
            null => choice.departures,
          },
      ],
      now,
      _held,
      _untimed,
      estimates,
    );
  }

  /// The same choices with the departures of [lists], by ride (its index in [rides]),
  /// in place of those rides': each as the transit source lists them between the
  /// ride's two stops ([RideDeparture.listed]), read as the ride's own list would say
  /// them. The other rides' stay as they were. Each choice still listed, and that can
  /// still be made, stays; a ride with no connection has one again if one of its new
  /// departures can be made.
  ConnectionChain relist(
    Map<int, List<RideDeparture>> lists,
  ) => ConnectionChain._evaluate(
    journey,
    _picks,
    [
      for (final (i, choice) in rides.indexed)
        switch (lists[i]) {
          final list? => [
            // Each says everything of itself, so the ride it's listed with says
            // nothing for it.
            for (final d in list)
              d.relisted(from: choice.ride, to: choice.ride),
          ],
          null => choice.departures,
        },
    ],
    now,
    _held,
    _untimed,
    estimates,
  );

  static bool _sameStops(TransitLeg a, TransitLeg b) =>
      a.boarding.stop.id == b.boarding.stop.id &&
      a.boarding.stop.feed == b.boarding.stop.feed &&
      a.alighting.stop.id == b.alighting.stop.id &&
      a.alighting.stop.feed == b.alighting.stop.feed;

  /// When, after [now], the next of the first ride's departures that can be made then
  /// can't be: the moment after the last one the rider, setting out, can be at its stop
  /// for it. Null without [now], or with none to miss.
  DateTime? get missesAt {
    final now = this.now;
    final first = rides.firstOrNull;
    if (now == null ||
        first == null ||
        first.connection != RideConnection.made) {
      return null;
    }
    final toStop = _toFirstStop(journey);
    final leaving = first.departures.isEmpty
        ? [first.ride.departure]
        : [
            for (final (i, d) in first.departures.indexed)
              if (first.catchable[i]) d.departure,
          ];
    if (leaving.isEmpty) return null;
    final soonest = leaving.reduce((a, b) => a.isBefore(b) ? a : b);
    return soonest.subtract(toStop).add(const Duration(microseconds: 1));
  }

  /// Whether [other]'s rides are the departures taken here, in order, between the same
  /// stops: as many rides, each the same run of a trip (its trip and service day, or,
  /// without a trip, its route and when it's scheduled to leave, as [RideIdentity] has
  /// it). Never while a ride has no connection, nor where what's taken isn't known.
  ///
  /// A service day either leaves out is taken to be the other's, as the planner leaves
  /// it out of a departure that's the ride's own.
  bool takes(Journey other) {
    if (brokenAt != null) return false;
    final theirs = other.rides.toList();
    if (theirs.length != rides.length) return false;
    for (final (i, choice) in rides.indexed) {
      final ride = choice.ride;
      final their = theirs[i];
      if (!_sameStops(ride, their)) return false;
      final departure = choice.departure;
      final tripId = departure?.tripId ?? ride.tripId;
      if (tripId != null || their.tripId != null) {
        final startDate = departure == null
            ? ride.startDate
            : _runOf(departure, ride).startDate;
        final theirDate = their.suggested?.startDate ?? their.startDate;
        if (tripId != their.tripId ||
            (startDate != null &&
                theirDate != null &&
                startDate != theirDate)) {
          return false;
        }
        continue;
      }
      // Neither names its trip: the ride lists no departures (each listed names its
      // trip), so it takes its own.
      if (ride.route?.id != their.route?.id ||
          (ride.boarding.scheduledDeparture ?? ride.departure) !=
              (their.boarding.scheduledDeparture ?? their.departure)) {
        return false;
      }
    }
    return true;
  }

  /// Whether every departure of the first ride is gone: none can be made.
  bool get gone => rides.firstOrNull?.connection == RideConnection.none;

  /// Whether [other] chooses as this does: the same departures listed, made and taken
  /// for each ride.
  bool choosesAs(ConnectionChain other) {
    if (!identical(other.journey, journey) ||
        other.rides.length != rides.length) {
      return false;
    }
    for (final (i, r) in rides.indexed) {
      final o = other.rides[i];
      if (!identical(o.departures, r.departures) ||
          o.index != r.index ||
          o.chosen != r.chosen ||
          o.connection != r.connection ||
          o.ready != r.ready ||
          !listEquals(o.catchable, r.catchable)) {
        return false;
      }
    }
    return true;
  }

  /// Whether every ride is as the plan has it.
  bool get suggested => rides.every((r) => r.suggested);

  /// The first ride with no connection, by its index in [rides]; null if every ride is
  /// made.
  int? get brokenAt {
    final i = rides.indexWhere((r) => !r.made);
    return i < 0 ? null : i;
  }

  /// [index]'s choice, by the ride's place among [journey]'s legs.
  RideChoice? forLeg(int index) {
    final ride = journey.legs[index];
    return rides.where((r) => identical(r.ride, ride)).firstOrNull;
  }

  /// When to leave the start: the plan's time, moved as much as the first ride's
  /// departure is, so there's as long to get to it.
  DateTime get departure {
    final first = rides.firstOrNull;
    final leaves = first?.departureTime;
    if (first == null || leaves == null) return journey.departure;
    return journey.departure.add(leaves.difference(first.ride.departure));
  }

  /// When the rider reaches the destination: as go mode estimates it, if it does
  /// ([TripEstimates.destination]); else the last ride's arrival, then the way from its
  /// stop. Null when a ride has no connection.
  DateTime? get arrival {
    if (brokenAt == null && estimates.destination != null) {
      return estimates.destination;
    }
    final last = rides.lastOrNull;
    if (last == null) return journey.arrival;
    final reaches = last.arrival;
    if (reaches == null) return null;
    final after = journey.legs.skip(journey.legs.indexOf(last.ride) + 1);
    return reaches.add(
      Duration(seconds: after.fold(0, (sum, leg) => sum + leg.duration)),
    );
  }

  /// Seconds door to door, when the journey is made.
  int? get duration => arrival?.difference(departure).inSeconds;

  /// When each of [journey]'s legs starts and ends with these choices: a ride's as its
  /// departure taken has them, and each walk as long as the plan has it, after what
  /// comes before. Null when a ride has no connection.
  List<({DateTime start, DateTime end})>? get legTimes {
    if (brokenAt != null) return null;
    final shift = departure.difference(journey.departure);
    final times = <({DateTime start, DateTime end})>[];
    DateTime? after;
    for (final (i, leg) in journey.legs.indexed) {
      final choice = leg is TransitLeg ? forLeg(i) : null;
      if (choice != null) {
        times.add((start: choice.departureTime!, end: choice.arrival!));
        after = choice.arrival;
      } else {
        final start = after ?? leg.departure.add(shift);
        final end = start.add(Duration(seconds: leg.duration));
        times.add((start: start, end: end));
        after = end;
      }
    }
    // The way to the destination ends when go mode estimates it does.
    final destination = estimates.destination;
    if (destination != null &&
        times.isNotEmpty &&
        journey.legs.last is! TransitLeg) {
      final last = times.last;
      times.last = (start: last.start, end: destination);
    }
    return times;
  }
}

/// The other routes worth naming beside each of [journey]'s rides, as the plan has the
/// journey: up to [limit] that run between the same two stops, can be made, and leave
/// within [within] of the suggested departure, in the order they leave, each once.
List<List<TransitRoute>> otherRoutes(
  Journey journey, {
  int limit = 2,
  Duration within = const Duration(minutes: 15),
}) => [
  for (final choice in ConnectionChain(journey).rides)
    switch (choice.ride.suggested) {
      null => const [],
      final own => _others(choice, own, limit, within),
    },
];

List<TransitRoute> _others(
  RideChoice choice,
  RideDeparture own,
  int limit,
  Duration within,
) {
  final seen = <String>{?choice.ride.route?.id};
  final routes = <TransitRoute>[];
  for (final (i, d) in choice.departures.indexed) {
    final route = d.route;
    if (route == null || !choice.catchable[i]) continue;
    if (d.departure.difference(own.departure).abs() > within) continue;
    if (!seen.add(route.id)) continue;
    routes.add(route);
    if (routes.length == limit) break;
  }
  return routes;
}
