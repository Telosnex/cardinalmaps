import 'dart:async';

import 'package:flutter/gestures.dart';

/// A lone touch stays a possible tap or long press until it starts panning.
/// Keep the same dead zone after a long press so lifting doesn't nudge the map.
class MapPress {
  MapPress(this.anchor, void Function(Offset)? onLongPress) {
    if (onLongPress != null) {
      _timer = Timer(kLongPressTimeout, () {
        _consumed = true;
        onLongPress(anchor);
      });
    }
  }

  final Offset anchor;
  Timer? _timer;
  bool _consumed = false;

  bool contains(Offset position) => (position - anchor).distance < kTouchSlop;

  /// Pan, a second finger, pointer cancellation or disposal.
  void cancel() {
    _timer?.cancel();
    _consumed = true;
  }

  /// Whether lifting here should still count as a tap.
  bool lift(Offset position) {
    _timer?.cancel();
    return !_consumed && contains(position);
  }
}
