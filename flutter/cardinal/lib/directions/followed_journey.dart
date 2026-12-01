/// A transit journey followed from plan to plan for as long as whoever holds it
/// wants it, apart from the page it was chosen on.
library;

import 'dart:async';

import 'package:flutter/foundation.dart';

import 'connections.dart';
import 'departure_legs.dart';
import 'departure_lists.dart';
import 'directions.dart' show RouteEndpoint;
import 'route_source.dart';
import 'transit_plan.dart';

/// A transit journey, followed as transit is planned again for its trip: the
/// departures chosen of its rides, kept from plan to plan; the legs fetched of the
/// departures chosen other than the plan's ([legs]); and, while no plan has the
/// journey, each ride's departures looked up between its two stops.
///
/// Trip details shows one, held for it alone, which the directions page under it
/// gives newer plans while it's open. Go mode doesn't: it follows its journey from the
/// same parts (`GoController`), without the clock's re-timing or planning again from
/// the trip's start.
///
/// | In | When | Then |
/// |---|---|---|
/// | | made, from a plan's journey | open: each ride's departure the plan's own, the first ride's made as the clock has it |
/// | open | a departure is chosen ([select]) | open: the rest of the journey re-timed by it |
/// | open | the clock passes the last moment one of the first ride's departures can be made ([at]) | open: that one missed, and the journey re-timed as for a choice that can't be made; with none left, every departure gone |
/// | open | a newer plan of its trip ([follow]) has a journey whose rides are the departures taken (the same trips, between the same stops, in order), with every ride connected | open, on that journey, which is the one followed from then on: the choices kept, as far as they can be, now that journey's own |
/// | open | a newer plan has the journey (and none as above) | open, on the journey as that plan has it: the choices kept, as far as they can be |
/// | open | a newer plan hasn't the journey | open, on the journey as it was: each ride's departures as last looked up, if they have been, and otherwise as the new plan lists them between its two stops, or as they were where it lists none; the choices kept, as far as they can be. Each ride's departures are asked for between its two stops ([DepartureLists]) |
/// | open, on a journey the plan hasn't | a ride's departures looked up arrive | open, as it was, [lookedUp] telling its listeners |
/// | open, on a journey the plan hasn't | the departures looked up are taken ([relist]) | open: those rides' departures are those, the choices kept, as far as they can be; a first ride whose departures were all gone has those still to come, and the journey is made again if one can be |
/// | open, on a journey the plan hasn't | a lookup answers with no departures, fails, or can't be asked | open, as it was |
/// | open | [replan] | open, as it was, until the plan arrives, which is followed as above; one that fails changes nothing |
/// | open, held ([hold]) | a newer plan ([follow], or [replan]'s) | open, as it was, the plan pending in place of any older one |
/// | open, a plan pending | the last hold released | open, the plan followed as above |
/// | open | [close] | closed: the journey as it last was, nothing more asked or taken, any plan pending dropped |
///
/// A journey is the same one from plan to plan by its rides' trips and stops
/// ([JourneyIdentity]), and one is of the departures taken as
/// [ConnectionChain.takes] has it.
///
/// Whoever holds it says when a newer plan has come ([follow]), or has it planned
/// again itself ([replan]), when the clock may have passed a departure ([at], by
/// [ConnectionChain.missesAt]), and when departures looked up are to be taken
/// ([relist]): it can wait for no finger to be down, so nothing moves under one.
///
/// A screen showing it holds it while a finger is down ([hold]), so a newer plan
/// waits for the finger to lift whoever gave it: the screen needn't know who follows
/// plans for it, nor when they come.
///
/// Departures looked up are forgotten, and what's being asked given up on, once a
/// plan has the journey again (or one of the departures taken), and when it's closed.
///
/// It has [legs] fetch what the departures it takes need while it's open, under the
/// latest plan it followed; what [legs] fetches is kept by whoever made them, which
/// may outlast it, so a departure chosen again in a later journey of the same plan
/// isn't fetched again.
class FollowedJourney extends ChangeNotifier {
  /// Follows the journey at [index] of [plan], planned [from] and [to] getting to and
  /// from stops by [access], as the clock has it by [clock].
  FollowedJourney({
    required TransitPlan plan,
    required int index,
    required this.from,
    required this.to,
    required this.access,
    required this.legs,
    required TransitSource source,
    required DateTime Function() clock,
  }) : _source = source,
       _clock = clock,
       _lists = DepartureLists(source),
       _plan = plan,
       _key = journeyKeys(plan.journeys)[index],
       _chain = ConnectionChain(plan.journeys[index], now: clock()) {
    _followLegs();
  }

  /// Where the trip starts and ends.
  final RouteEndpoint from;
  final RouteEndpoint to;

  /// How the trip gets to and from stops.
  final TransitAccess access;

  /// The legs of the departures chosen other than the plan's.
  final DepartureLegs legs;

  final TransitSource _source;
  final DateTime Function() _clock;

  /// Each ride's departures looked up between its stops, while no plan has the
  /// journey.
  final DepartureLists _lists;

  /// Tells its listeners when departures looked up arrive, for [relist] to take.
  Listenable get lookedUp => _lists;

  /// How many of [_lists]' the journey has taken ([DepartureLists.revision]).
  int _listsTaken = 0;

  /// The latest plan of the trip followed.
  TransitPlan get plan => _plan;
  TransitPlan _plan;

  /// Which of a plan's journeys this is.
  JourneyKey get key => _key;
  JourneyKey _key;

  /// The journey, with the departures chosen of its rides; once closed, as it last
  /// was.
  ConnectionChain get chain => _chain;
  ConnectionChain _chain;

  bool get closed => _closed;
  bool _closed = false;

  /// Completes to give up the plan [replan] asked for.
  Completer<void>? _replanning;

  /// How many [hold]s are outstanding.
  int _holds = 0;

  /// The newest plan given while held, followed once the last hold is released.
  TransitPlan? _pending;

  /// Takes [departure] of the ride at [ride].
  void select(int ride, int departure) {
    if (_closed) return;
    _chain = _chain.select(ride, departure);
    _changed();
  }

  /// Keeps newer plans pending until the function returned is called, as a screen
  /// showing the journey does while a finger is down; calling it again does nothing.
  /// Once every hold is released, the newest plan given meanwhile is followed.
  VoidCallback hold() {
    _holds++;
    var held = true;
    return () {
      if (!held) return;
      held = false;
      if (--_holds > 0) return;
      final pending = _pending;
      _pending = null;
      if (pending != null) follow(pending);
    };
  }

  /// Follows the journey onto [plan], a newer plan of its trip, as the table says.
  /// Returns the index in [plan] of the journey of the departures taken if it's
  /// another journey than the one followed until now, which is the one followed from
  /// now on; null otherwise, and while held, when [plan] is kept pending.
  int? follow(TransitPlan plan) {
    if (_closed || identical(plan, _plan)) return null;
    if (_holds > 0) {
      _pending = plan;
      return null;
    }
    _plan = plan;
    final now = _clock();
    final keys = journeyKeys(plan.journeys);
    // The journey of the departures now taken, as the clock or the rider has
    // re-timed it, is the one followed from now on; otherwise the one followed.
    final taken = plan.journeys.indexWhere(_chain.takes);
    if (taken >= 0) {
      final adopted = keys[taken] != _key;
      _key = keys[taken];
      _rebase(plan.journeys[taken], now);
      return adopted ? taken : null;
    }
    final index = keys.indexOf(_key);
    if (index >= 0) {
      _rebase(plan.journeys[index], now);
      return null;
    }
    // What the plan lists between each ride's stops stands in until the ride's own
    // departures, asked for now, arrive.
    _chain = _withLists(_chain)
        .refresh(plan.journeys, keep: _lists.lists.keys.toSet())
        .at(now);
    _lists.ask(plan, _chain, access, now);
    _changed();
    return null;
  }

  /// Moves the choices onto [journey], a newer plan of the one followed, as far as
  /// they can be, at [now].
  void _rebase(Journey journey, DateTime now) {
    if (identical(_chain.journey, journey)) {
      _followLegs();
      return;
    }
    // The plan lists its rides' departures itself.
    _forgetLists();
    _chain = _chain.rebase(journey).at(now);
    _changed();
  }

  /// Plans the trip again, as it was planned, and follows the plan that comes back.
  /// Does nothing while it's planned already; if planning fails, nothing changes.
  Future<void> replan() async {
    if (_closed || _replanning != null) return;
    final abort = _replanning = Completer<void>();
    TransitPlan? plan;
    try {
      plan = await _source.plan(
        access: access,
        from: from.point,
        to: to.point,
        abort: abort.future,
      );
    } on Object catch (e) {
      // The journey stays as it is, and the next asks again.
      if (!abort.isCompleted) debugPrint('followed journey: replan: $e');
    }
    if (identical(_replanning, abort)) _replanning = null;
    if (_closed || abort.isCompleted || plan == null) return;
    follow(plan);
  }

  /// Takes the departures looked up since the last were taken; listeners are told
  /// only if there were any.
  void relist() {
    if (_closed || _lists.revision == _listsTaken) return;
    _chain = _withLists(_chain).at(_clock());
    _changed();
  }

  /// Makes the first ride's departures as the clock has it; listeners are told only
  /// if that changes a choice.
  void at() {
    if (_closed) return;
    final timed = _chain.at(_clock());
    final changed = !timed.choosesAs(_chain);
    _chain = timed;
    if (changed) _changed();
  }

  /// Stops following the journey: nothing more is asked or taken, and listeners are
  /// told. It needs nothing else to be let go of.
  void close() {
    if (_closed) return;
    _closed = true;
    _pending = null;
    _replanning?.complete();
    _replanning = null;
    _lists.dispose();
    notifyListeners();
  }

  /// [chain] with the departures looked up that it hasn't yet taken.
  ConnectionChain _withLists(ConnectionChain chain) {
    if (_lists.revision == _listsTaken) return chain;
    _listsTaken = _lists.revision;
    return chain.relist(_lists.lists);
  }

  void _forgetLists() {
    _lists.forget();
    _listsTaken = _lists.revision;
  }

  /// Has [legs] fetch what the departures taken need, then tells listeners.
  void _changed() {
    _followLegs();
    notifyListeners();
  }

  void _followLegs() => legs.follow(_plan, _chain, access);
}
