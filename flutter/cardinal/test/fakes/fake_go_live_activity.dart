import 'dart:async';

import 'package:cardinal/go/go_answers.dart';
import 'package:cardinal/go/live_activity.dart';

/// A call made to [FakeGoLiveActivity].
typedef GoActivityCall = ({
  String method,
  GoActivityContent? content,
  Object? extra,
});

/// A Live Activity that notes what it's asked, and gives the answers the test gives
/// ([answer]).
class FakeGoLiveActivity implements GoLiveActivity {
  FakeGoLiveActivity({this.starts = true, this.permission = true});

  /// What [start] answers.
  bool starts;

  /// What [requestNotificationPermission] answers.
  bool permission;

  /// Every call, in turn: `extra` is the app name for `start`, whether it's quiet
  /// for `update`, `(id, title, body, quiet)` for `alert`, and the [GoDismissal] for
  /// `end`.
  final calls = <GoActivityCall>[];

  /// Whether it's running: started, and not ended since.
  bool running = false;

  /// What it shows now: the content of the last call with content.
  GoActivityContent? get shown =>
      calls.lastWhere((c) => c.content != null, orElse: _none).content;

  static GoActivityCall _none() => (method: '', content: null, extra: null);

  final _answers = StreamController<GoActivityAnswer>.broadcast(sync: true);

  /// Taps [answer] to the question [question].
  void answer(String question, GoAnswer answer) =>
      _answers.add(GoActivityAnswer(question, answer));

  @override
  Stream<GoActivityAnswer> get answers => _answers.stream;

  final _opened = StreamController<void>.broadcast(sync: true);

  /// Taps an alert posted as a notification in the activity's place.
  void open() => _opened.add(null);

  @override
  Stream<void> get opened => _opened.stream;

  @override
  Future<bool> start(
    GoActivityContent content, {
    required String appName,
  }) async {
    calls.add((method: 'start', content: content, extra: appName));
    running = starts;
    return starts;
  }

  @override
  Future<void> update(GoActivityContent content, {bool quiet = false}) async =>
      calls.add((method: 'update', content: content, extra: quiet));

  @override
  Future<void> alert(
    GoActivityContent content, {
    required String id,
    required String title,
    required String body,
    bool quiet = false,
  }) async => calls.add((
    method: 'alert',
    content: content,
    extra: (id, title, body, quiet),
  ));

  @override
  Future<void> end(
    GoActivityContent content, {
    GoDismissal dismissal = GoDismissal.immediate,
  }) async {
    calls.add((method: 'end', content: content, extra: dismissal));
    running = false;
  }

  @override
  Future<bool> requestNotificationPermission() async {
    calls.add((
      method: 'requestNotificationPermission',
      content: null,
      extra: null,
    ));
    return permission;
  }
}
