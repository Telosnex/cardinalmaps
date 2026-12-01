/// Go mode's questions answered from outside the app: the Live Activity's buttons and
/// a notification's actions, which name the question and the answer, and arrive
/// whenever the rider taps, perhaps after the question has gone.
library;

import 'dart:async';

import 'go_controller.dart';

/// What the rider can answer to go mode's questions.
enum GoAnswer {
  /// "Still on the 44?": they are ([GoController.stillOn]).
  stillOn,

  /// "Still on the 44?": they got off ([GoController.dismiss]).
  gotOff;

  /// The answer named [name], as [name] gives it; null for any other.
  static GoAnswer? named(Object? name) {
    for (final answer in values) {
      if (answer.name == name) return answer;
    }
    return null;
  }
}

/// The answers [prompt] takes, in the order they're offered: the one that changes
/// the trip first.
List<GoAnswer> goAnswersTo(GoNotice prompt) => switch (prompt) {
  RodePastPrompt() => const [GoAnswer.stillOn, GoAnswer.gotOff],
  _ => const [],
};

/// What names [prompt] outside the app, so an answer reaches the question it was
/// given to and no other: one ride ridden past.
/// Null for notices that aren't questions.
String? goQuestionId(GoNotice prompt) => switch (prompt) {
  RodePastPrompt(:final ride, :final stop) => 'past:$ride:${stop.id}',
  _ => null,
};

/// The part of [GoController] that answers its questions.
abstract interface class GoQuestions {
  List<GoNotice> get notices;
  Future<void> stillOn(RodePastPrompt prompt);
  void dismiss(GoNotice notice);
}

/// Gives [answer] to the question named [question] ([goQuestionId]) if [go] is
/// still asking it, and if it's an answer that question takes; whether it was given.
///
/// A question withdrawn or answered in the app before the tap arrived, or another
/// question asked since, isn't answered: the rider answered what they saw.
bool answerGoQuestion(GoQuestions go, String question, GoAnswer answer) {
  final prompt = go.notices
      .where((n) => goQuestionId(n) == question)
      .firstOrNull;
  if (prompt == null || !goAnswersTo(prompt).contains(answer)) return false;
  switch ((prompt, answer)) {
    case (final RodePastPrompt p, GoAnswer.stillOn):
      // Planning from the ride goes on after the answer is given.
      unawaited(go.stillOn(p));
    case (final RodePastPrompt p, GoAnswer.gotOff):
      go.dismiss(p);
    default:
      return false;
  }
  return true;
}
