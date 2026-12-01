import 'package:cardinal/navigation/navigation_notification.dart';
import 'package:flutter/foundation.dart' show VoidCallback;

/// Writes down what it's told to show, the alerts it's told to show and take away, and
/// when it's asked for permission; its callbacks stand for the notification's taps.
class FakeNotifier implements NavigationNotifier {
  final shown = <NavigationNotice>[];
  int hidden = 0;
  int asked = 0;
  VoidCallback? end;
  void Function(String key, String answer)? answer;
  void Function(String open)? open;

  /// Every alert shown, in turn.
  final alerted = <NavigationAlert>[];

  /// Every alert taken away, by key, in turn.
  final cancelled = <String>[];

  /// Whether the notification shows now: shown since last hidden.
  bool showing = false;

  @override
  Future<void> show(NavigationNotice notice) async {
    shown.add(notice);
    showing = true;
  }

  @override
  Future<void> hide() async {
    hidden++;
    showing = false;
  }

  @override
  Future<void> alert(NavigationAlert alert) async => alerted.add(alert);

  @override
  Future<void> cancelAlert(String key) async => cancelled.add(key);

  @override
  Future<bool> requestPermission() async {
    asked++;
    return false;
  }

  @override
  set onEnd(VoidCallback? onEnd) => end = onEnd;

  @override
  set onAnswer(void Function(String key, String answer)? onAnswer) =>
      answer = onAnswer;

  @override
  set onOpen(void Function(String open)? onOpen) => open = onOpen;
}
