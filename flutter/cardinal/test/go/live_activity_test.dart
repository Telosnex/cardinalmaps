import 'dart:async';
import 'dart:convert';

import 'package:cardinal/directions/transit_plan.dart';
import 'package:cardinal/go/go_answers.dart';
import 'package:cardinal/go/go_controller.dart';
import 'package:cardinal/go/live_activity.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

import '../fakes/fake_go_live_activity.dart';

/// A channel that notes what's sent and answers with [answers], by method.
class FakeChannel implements GoActivityChannel {
  final sent = <(String, Object?)>[];
  final answers = <String, Object?>{};
  Object? error;
  void Function(String method, Object? arguments)? handler;

  @override
  Future<T?> invoke<T>(String method, [Object? arguments]) async {
    sent.add((method, arguments));
    if (error case final error?) throw error;
    return answers[method] as T?;
  }

  @override
  set onCall(void Function(String method, Object? arguments)? onCall) =>
      handler = onCall;

  /// What's been sent, each as `[method, arguments]`, to compare deeply.
  List<List<Object?>> get calls => [
    for (final (method, arguments) in sent) [method, arguments],
  ];

  /// The native code calling [method].
  void call(String method, Object? arguments) => handler!(method, arguments);

  /// The `alert` of each `update` sent, in turn.
  List<Object?> get alerts => [
    for (final (method, arguments) in sent)
      if (method == 'update') (arguments! as Map)['alert'],
  ];
}

/// Go mode's questions, noting each answer given.
class FakeQuestions implements GoQuestions {
  FakeQuestions(this.notices);

  @override
  final List<GoNotice> notices;
  final given = <(String, GoNotice)>[];

  @override
  Future<void> stillOn(RodePastPrompt prompt) async =>
      given.add(('stillOn', prompt));

  @override
  void dismiss(GoNotice notice) => given.add(('dismiss', notice));
}

final ridePast = RodePastPrompt(
  0,
  stop: StopRef.fromJson({'stop_id': 'B', 'name': 'Pine St & 8th Ave'}),
);

GoActivityContent riding({GoQuestion? question}) => GoActivityContent(
  badge: const GoBadge(
    GoGlyph.bus,
    name: '44',
    color: '4A9BE0',
    textColor: 'FFFFFF',
  ),
  headsign: 'Harbor Point',
  compact: const GoSpan('5 stops'),
  minimal: '5',
  headline: const GoHeadline.count(
    verb: 'get off in',
    value: '5',
    unit: 'stops',
    detail: [
      GoSpan('11 min · '),
      GoSpan('9:00 AM', tone: GoTone.live),
    ],
  ),
  track: const GoTrack.line(
    ticks: [0.143, 0.286, 0.429, 0.571, 0.714, 0.857],
    passed: 0.36,
    you: 0.36,
  ),
  trackStart: const [
    GoSpan('Next '),
    GoSpan('8th Ave & Birch St', tone: GoTone.strong),
  ],
  trackEnd: const [GoSpan('Pine St & 8th Ave', tone: GoTone.secondary)],
  question: question,
);

GoQuestion askStillOn() => GoQuestion(
  id: goQuestionId(ridePast)!,
  text: 'Still on the 44?',
  choices: const [
    (GoAnswer.stillOn, "I'm on it"),
    (GoAnswer.gotOff, 'I got off'),
  ],
);

void main() {
  group('content', () {
    test('encodes every field by the names the native code decodes', () {
      expect(riding(question: askStillOn()).toMap(), {
        'badge': {
          'glyph': 'bus',
          'name': '44',
          'color': '4A9BE0',
          'textColor': 'FFFFFF',
        },
        'headsign': 'Harbor Point',
        'compact': {'text': '5 stops', 'tone': 'plain'},
        'minimal': '5',
        'headline': {
          'verb': 'get off in',
          'value': '5',
          'unit': 'stops',
          'tone': 'plain',
          'sentence': null,
          'detail': [
            {'text': '11 min · ', 'tone': 'plain'},
            {'text': '9:00 AM', 'tone': 'live'},
          ],
        },
        'track': {
          'kind': 'line',
          'stop': 1.0,
          'you': 0.36,
          'vehicle': null,
          'ticks': [0.143, 0.286, 0.429, 0.571, 0.714, 0.857],
          'passed': 0.36,
        },
        'trackStart': [
          {'text': 'Next ', 'tone': 'plain'},
          {'text': '8th Ave & Birch St', 'tone': 'strong'},
        ],
        'trackEnd': [
          {'text': 'Pine St & 8th Ave', 'tone': 'secondary'},
        ],
        'question': {
          'id': 'past:0:B',
          'text': 'Still on the 44?',
          'choices': [
            {'answer': 'stillOn', 'label': "I'm on it"},
            {'answer': 'gotOff', 'label': 'I got off'},
          ],
        },
        'attention': false,
      });
    });

    test('a walk track and a sentence', () {
      const content = GoActivityContent(
        badge: GoBadge(GoGlyph.destination),
        compact: GoSpan('in 4 min'),
        minimal: '4',
        headline: GoHeadline.sentence('Get off at Pine St in 3 min'),
        track: GoTrack.walk(stop: 0.66, vehicle: 1),
        attention: true,
      );
      final map = content.toMap();
      expect(map['badge'], {
        'glyph': 'destination',
        'name': null,
        'color': null,
        'textColor': null,
      });
      expect(map['headline'], {
        'verb': null,
        'value': null,
        'unit': null,
        'tone': 'plain',
        'sentence': 'Get off at Pine St in 3 min',
        'detail': <Object?>[],
      });
      expect(map['track'], {
        'kind': 'walk',
        'stop': 0.66,
        'you': 0.0,
        'vehicle': 1.0,
        'ticks': <double>[],
        'passed': 0.0,
      });
      expect(map['attention'], isTrue);
    });

    test('a long trip stays well under ActivityKit\'s 4 KB', () {
      final long = 'Northeast Martin Luther King Junior Way & South Alaska St';
      final content = GoActivityContent(
        badge: const GoBadge(GoGlyph.rail, name: 'Eastside Express'),
        headsign: long,
        compact: const GoSpan('in 59 min'),
        minimal: '59',
        headline: GoHeadline.count(
          verb: 'leaves in',
          value: '59',
          unit: 'min',
          detail: [
            GoSpan('11:59 PM · '),
            GoSpan(long, tone: GoTone.late),
          ],
        ),
        track: GoTrack.line(
          ticks: [for (var i = 1; i < 40; i++) i / 40],
          passed: 0.5,
          vehicle: 0.5,
        ),
        trackStart: [GoSpan('$long, $long')],
        trackEnd: [GoSpan(long)],
        question: GoQuestion(
          id: goQuestionId(ridePast)!,
          text: 'Still on the Eastside Express?',
          choices: const [
            (GoAnswer.stillOn, "I'm on it"),
            (GoAnswer.gotOff, 'I got off'),
          ],
        ),
      );
      expect(utf8.encode(jsonEncode(content.toMap())).length, lessThan(2048));
    });
  });

  group('channel', () {
    late FakeChannel channel;
    late ChannelGoLiveActivity activity;

    setUp(() {
      channel = FakeChannel();
      activity = ChannelGoLiveActivity(channel: channel);
    });

    tearDown(() => activity.dispose());

    test('start sends the app name and content, answering whether it '
        'started', () async {
      channel.answers['start'] = true;
      expect(await activity.start(riding(), appName: 'Cardinal'), isTrue);
      expect(channel.calls.single, [
        'start',
        {'appName': 'Cardinal', 'content': riding().toMap()},
      ]);

      channel.answers['start'] = false;
      expect(await activity.start(riding(), appName: 'Cardinal'), isFalse);
    });

    test('a failing platform is no start, and nothing thrown', () async {
      channel.error = PlatformException(code: 'unavailable');
      expect(await activity.start(riding(), appName: 'Cardinal'), isFalse);
      await activity.update(riding());
      await activity.end(riding());
      expect(await activity.requestNotificationPermission(), isFalse);
    });

    test('update sends the content, without an alert', () async {
      await activity.update(riding());
      expect(channel.calls.single, [
        'update',
        {'content': riding().toMap(), 'alert': null},
      ]);
    });

    test('a question alerts once as it first shows, and again for another '
        'question', () async {
      await activity.start(riding(), appName: 'Cardinal');
      await activity.update(riding(question: askStillOn()));
      await activity.update(riding(question: askStillOn()));
      await activity.update(riding());
      final past = GoQuestion(
        id: goQuestionId(RodePastPrompt(1, stop: ridePast.stop))!,
        text: 'Still on the 8?',
        choices: const [
          (GoAnswer.stillOn, "I'm on it"),
          (GoAnswer.gotOff, 'I got off'),
        ],
      );
      await activity.update(riding(question: past));
      expect(channel.alerts, [
        {'title': 'Still on the 44?', 'body': ''},
        null,
        null,
        {'title': 'Still on the 8?', 'body': ''},
      ]);
    });

    test('a question shown as the activity starts doesn\'t alert', () async {
      await activity.start(riding(question: askStillOn()), appName: 'Cardinal');
      await activity.update(riding(question: askStillOn()));
      expect(channel.alerts, [null]);
    });

    test('an alert is given once for its id, in a trip', () async {
      await activity.start(riding(), appName: 'Cardinal');
      for (var i = 0; i < 2; i++) {
        await activity.alert(
          riding(),
          id: 'approach:0',
          title: 'Get off at Pine St in 3 min',
          body: 'After 8th Ave & Fir St',
        );
      }
      // Marked to be posted as a notification where no activity shows, which a
      // question's alert isn't: it has its own notification, with its answers.
      expect(channel.alerts, [
        {
          'title': 'Get off at Pine St in 3 min',
          'body': 'After 8th Ave & Fir St',
          'notify': true,
        },
        null,
      ]);

      // The next trip alerts again.
      await activity.end(riding());
      await activity.start(riding(), appName: 'Cardinal');
      await activity.alert(riding(), id: 'approach:0', title: 't', body: 'b');
      expect(channel.alerts.last, {'title': 't', 'body': 'b', 'notify': true});
    });

    test('quiet, as with the app in front: no alert, then or later', () async {
      await activity.start(riding(), appName: 'Cardinal');
      await activity.update(riding(question: askStillOn()), quiet: true);
      await activity.update(riding(question: askStillOn()));
      await activity.alert(
        riding(),
        id: 'approach:0',
        title: 't',
        body: 'b',
        quiet: true,
      );
      await activity.alert(riding(), id: 'approach:0', title: 't', body: 'b');
      expect(channel.alerts, [null, null, null, null]);
    });

    test('a tap on an alert posted as a notification is opened', () async {
      final opened = <void>[];
      final subscription = activity.opened.listen(opened.add);
      channel.call('open', null);
      await Future<void>.delayed(Duration.zero);
      expect(opened, hasLength(1));
      await subscription.cancel();
    });

    test('end sends the content and how it\'s dismissed', () async {
      await activity.end(riding());
      await activity.end(riding(), dismissal: GoDismissal.system);
      final at = DateTime.utc(2026, 11, 30, 9, 5);
      await activity.end(riding(), dismissal: GoDismissal.at(at));
      expect(channel.calls, [
        [
          'end',
          {
            'content': riding().toMap(),
            'dismissal': {'policy': 'immediate'},
          },
        ],
        [
          'end',
          {
            'content': riding().toMap(),
            'dismissal': {'policy': 'default'},
          },
        ],
        [
          'end',
          {
            'content': riding().toMap(),
            'dismissal': {'policy': 'after', 'at': at.millisecondsSinceEpoch},
          },
        ],
      ]);
    });

    test('asks for permission to notify', () async {
      channel.answers['requestNotificationPermission'] = true;
      expect(await activity.requestNotificationPermission(), isTrue);
      expect(channel.sent.single.$1, 'requestNotificationPermission');
    });

    test(
      'answers from the native code come out, and nothing else does',
      () async {
        final answers = <GoActivityAnswer>[];
        final listening = activity.answers.listen(answers.add);
        channel.call('answer', {'question': 'past:1:C', 'answer': 'stillOn'});
        channel.call('answer', {'question': 'past:0:B', 'answer': 'gotOff'});
        channel.call('answer', {'question': 'past:0:B', 'answer': 'maybe'});
        // The answers to the question go mode no longer asks.
        channel.call('answer', {'question': 'missed:1:5', 'answer': 'onIt'});
        channel.call('answer', {'answer': 'stillOn'});
        channel.call('answer', 'stillOn');
        channel.call('other', {'question': 'past:0:B', 'answer': 'gotOff'});
        await pumpEventQueue();
        expect(answers, const [
          GoActivityAnswer('past:1:C', GoAnswer.stillOn),
          GoActivityAnswer('past:0:B', GoAnswer.gotOff),
        ]);
        await listening.cancel();
      },
    );
  });

  group('answers', () {
    test('a question is named by its ride and stop', () {
      expect(goQuestionId(ridePast), 'past:0:B');
      expect(
        goQuestionId(RodePastPrompt(1, stop: ridePast.stop)),
        isNot(goQuestionId(ridePast)),
      );
      expect(
        goQuestionId(
          ApproachAlert(
            0,
            stop: ridePast.stop,
            arrival: DateTime.utc(2026, 11, 30, 9),
          ),
        ),
        isNull,
      );
      expect(goAnswersTo(ridePast), [GoAnswer.stillOn, GoAnswer.gotOff]);
      // Only "Still on the 44?" is a question: go mode never asks whether a
      // vehicle left without the rider.
      expect(GoAnswer.values, [GoAnswer.stillOn, GoAnswer.gotOff]);
    });

    test('each answer reaches its controller method', () {
      final go = FakeQuestions([ridePast]);
      final pastId = goQuestionId(ridePast)!;
      expect(answerGoQuestion(go, pastId, GoAnswer.stillOn), isTrue);
      expect(answerGoQuestion(go, pastId, GoAnswer.gotOff), isTrue);
      expect(go.given, [('stillOn', ridePast), ('dismiss', ridePast)]);
    });

    test('an answer to a question gone, or one it doesn\'t take, is '
        'dropped', () {
      final go = FakeQuestions([ridePast]);
      expect(answerGoQuestion(go, 'missed:1:5', GoAnswer.stillOn), isFalse);
      expect(answerGoQuestion(go, 'past:1:B', GoAnswer.gotOff), isFalse);
      expect(go.given, isEmpty);
    });

    test('answers from the Live Activity reach the controller', () {
      final activity = FakeGoLiveActivity();
      final go = FakeQuestions([ridePast]);
      final answering = answerFromLiveActivity(activity, go);
      activity.answer(goQuestionId(ridePast)!, GoAnswer.gotOff);
      activity.answer('past:1:C', GoAnswer.gotOff);
      expect(go.given, [('dismiss', ridePast)]);
      unawaited(answering.cancel());
      activity.answer(goQuestionId(ridePast)!, GoAnswer.stillOn);
      expect(go.given, hasLength(1));
    });

    test('answers are named as the native code names them', () {
      for (final answer in GoAnswer.values) {
        expect(GoAnswer.named(answer.name), answer);
      }
      expect(GoAnswer.named('yes'), isNull);
      expect(GoAnswer.named(null), isNull);
    });
  });
}
