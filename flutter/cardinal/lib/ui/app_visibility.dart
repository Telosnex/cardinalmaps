import 'package:flutter/widgets.dart';

/// Whether the phone's app is visible, including while inactive (e.g. a
/// permission dialog). Before the first lifecycle message assume it's visible.
bool get appVisible => switch (WidgetsBinding.instance.lifecycleState) {
  AppLifecycleState.hidden ||
  AppLifecycleState.paused ||
  AppLifecycleState.detached => false,
  _ => true,
};

/// Calls [changed] whenever [appVisible] changes. A trip can keep the engine
/// while Android destroys the activity. On reattachment Flutter goes straight
/// from detached to resumed, skipping AppLifecycleListener.onShow.
AppLifecycleListener watchAppVisibility(VoidCallback changed) {
  var visible = appVisible;
  return AppLifecycleListener(
    onStateChange: (_) {
      if (visible == appVisible) return;
      visible = appVisible;
      changed();
    },
  );
}
