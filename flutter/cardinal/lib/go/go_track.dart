/// The bar under go mode's number: how close the next state is.
library;

import 'dart:math' as math;

import 'package:material_ui/material_ui.dart';

import '../directions/transit_details.dart' show riderColor;
import '../directions/transit_sheet.dart' show liveColor;

/// What go mode's bar shows.
@immutable
sealed class GoTrack {
  const GoTrack();

  /// How far along toward the next state the bar has the rider, from 0 to 1: how much
  /// of the leg on the streets they've done ([TransferTrack]), the vehicle's
  /// way to the stop ([WaitTrack]), the rider's way along the ride ([RideTrack]). The
  /// bubble's ring fills to it.
  double get progress;
}

/// On the streets: time from now, at the start, to when the next ride leaves, at the
/// end. The rider's walk or ride left runs dotted from them to the stop, at [stop] of
/// the way along; the time to spare after it is a bar on to the vehicle, in [color].
/// With [short], the rider can't be there by then: the dots run all the way. With no
/// [vehicle], the bar ends at the destination instead, where the dots end.
class TransferTrack extends GoTrack {
  const TransferTrack({
    required this.stop,
    required this.color,
    this.vehicle,
    this.short = false,
    this.walked = 0,
  });

  final double stop;
  final Color color;
  final IconData? vehicle;
  final bool short;

  /// How much of the leg on the streets the rider has done, by the distance along its
  /// line (`streetDone`), from 0 to 1; 0 where that isn't known. The bar doesn't draw
  /// it: it's what the bubble's ring fills to, as the notification's bar does.
  final double walked;

  @override
  double get progress => walked.clamp(0.0, 1.0);

  @override
  bool operator ==(Object other) =>
      other is TransferTrack &&
      other.stop == stop &&
      other.color == color &&
      other.vehicle == vehicle &&
      other.short == short &&
      other.walked == walked;

  @override
  int get hashCode => Object.hash(stop, color, vehicle, short, walked);
}

/// At the stop: the vehicle, at [vehicle] of the way, coming on toward the rider's
/// stop at the end.
class WaitTrack extends GoTrack {
  const WaitTrack({
    required this.vehicle,
    required this.color,
    required this.icon,
  });

  final double vehicle;
  final Color color;
  final IconData icon;

  @override
  double get progress => vehicle.clamp(0.0, 1.0);

  @override
  bool operator ==(Object other) =>
      other is WaitTrack &&
      other.vehicle == vehicle &&
      other.color == color &&
      other.icon == icon;

  @override
  int get hashCode => Object.hash(vehicle, color, icon);
}

/// On board: the ride's [stops] after boarding, the alighting stop last and ringed,
/// evenly along the bar, those [passed] faded, and the rider between the last passed
/// and the next.
class RideTrack extends GoTrack {
  const RideTrack({
    required this.stops,
    required this.passed,
    required this.color,
  });

  final int stops;
  final int passed;
  final Color color;

  /// Where the rider is: between the last stop passed and the next.
  @override
  double get progress => ((passed + 0.5) / math.max(1, stops)).clamp(0.0, 1.0);

  @override
  bool operator ==(Object other) =>
      other is RideTrack &&
      other.stops == stops &&
      other.passed == passed &&
      other.color == color;

  @override
  int get hashCode => Object.hash(stops, passed, color);
}

/// Go mode's bar: see [GoTrack]'s kinds. [height] tall, as wide as it's given.
class GoTrackBar extends StatelessWidget {
  const GoTrackBar({super.key, required this.track, this.height = barHeight});

  /// How tall the bar is, whatever the text scale.
  static const barHeight = 24.0;

  final GoTrack track;
  final double height;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return ExcludeSemantics(
      child: SizedBox(
        height: height,
        width: double.infinity,
        child: CustomPaint(
          painter: _TrackPainter(
            track,
            scheme: theme.colorScheme,
            rider: riderColor(theme.brightness),
            spare: liveColor(theme),
          ),
        ),
      ),
    );
  }
}

class _TrackPainter extends CustomPainter {
  _TrackPainter(
    this.track, {
    required this.scheme,
    required this.rider,
    required this.spare,
  });

  final GoTrack track;
  final ColorScheme scheme;
  final Color rider;
  final Color spare;

  /// Room at either end for what's drawn there.
  static const _inset = 10.0;

  @override
  void paint(Canvas canvas, Size size) {
    final y = size.height / 2;
    final x0 = _inset;
    final x1 = size.width - _inset;
    double at(double f) => x0 + (x1 - x0) * f.clamp(0.0, 1.0);
    switch (track) {
      case TransferTrack(
        :final stop,
        :final color,
        :final vehicle,
        :final short,
      ):
        final end = vehicle == null || short ? x1 : at(stop);
        _dots(canvas, x0, end, y, short ? scheme.error : rider);
        if (vehicle != null && !short) {
          _bar(canvas, end, x1, y, spare.withValues(alpha: 0.45), 4);
        }
        if (vehicle != null) {
          _ring(canvas, Offset(short ? x1 : end, y), scheme.outline);
          _chip(canvas, Offset(x1, y), color, vehicle);
        } else {
          _ring(canvas, Offset(x1, y), scheme.onSurface);
        }
        _you(canvas, Offset(x0, y));
      case WaitTrack(:final color, :final icon):
        final v = at(track.progress);
        _bar(canvas, x0, x1, y, color.withValues(alpha: 0.3), 4);
        _bar(canvas, v, x1, y, color, 4);
        _ring(canvas, Offset(x1, y), color);
        _chip(canvas, Offset(v, y), color, icon);
      case RideTrack(:final stops, :final passed, :final color):
        final n = math.max(1, stops);
        final you = at(track.progress);
        _bar(canvas, x0, x1, y, color, 4);
        _bar(canvas, x0, you, y, color.withValues(alpha: 0.35), 4);
        for (var i = 1; i < n; i++) {
          canvas.drawCircle(
            Offset(at(i / n), y),
            2,
            Paint()..color = i <= passed ? scheme.surface : Colors.white,
          );
        }
        _ring(canvas, Offset(x1, y), color);
        _you(canvas, Offset(you, y));
    }
  }

  void _bar(
    Canvas canvas,
    double from,
    double to,
    double y,
    Color c,
    double w,
  ) {
    if (to <= from) return;
    canvas.drawRRect(
      RRect.fromLTRBR(from, y - w / 2, to, y + w / 2, Radius.circular(w / 2)),
      Paint()..color = c,
    );
  }

  void _dots(Canvas canvas, double from, double to, double y, Color c) {
    final paint = Paint()..color = c;
    for (var x = from + 8; x < to - 4; x += 8) {
      canvas.drawCircle(Offset(x, y), 2, paint);
    }
  }

  void _ring(Canvas canvas, Offset c, Color color) {
    canvas
      ..drawCircle(c, 6.5, Paint()..color = Colors.white)
      ..drawCircle(
        c,
        5.5,
        Paint()
          ..style = PaintingStyle.stroke
          ..strokeWidth = 2.5
          ..color = color,
      );
  }

  void _you(Canvas canvas, Offset c) {
    canvas
      ..drawCircle(c, 10, Paint()..color = rider.withValues(alpha: 0.2))
      ..drawCircle(c, 7, Paint()..color = Colors.white)
      ..drawCircle(c, 5, Paint()..color = rider);
  }

  /// A vehicle, as a rounded square in its route's [color] with [icon] on it.
  void _chip(Canvas canvas, Offset c, Color color, IconData icon) {
    final rect = Rect.fromCenter(center: c, width: 20, height: 18);
    canvas
      ..drawRRect(
        RRect.fromRectAndRadius(rect.inflate(1.5), const Radius.circular(6)),
        Paint()..color = scheme.surface,
      )
      ..drawRRect(
        RRect.fromRectAndRadius(rect, const Radius.circular(5)),
        Paint()..color = color,
      );
    final glyph = TextPainter(
      text: TextSpan(
        text: String.fromCharCode(icon.codePoint),
        style: TextStyle(
          fontFamily: icon.fontFamily,
          package: icon.fontPackage,
          fontSize: 13,
          height: 1,
          color: color.computeLuminance() > 0.4 ? Colors.black : Colors.white,
        ),
      ),
      textDirection: TextDirection.ltr,
    )..layout();
    glyph.paint(canvas, c - Offset(glyph.width / 2, glyph.height / 2));
    glyph.dispose();
  }

  @override
  bool shouldRepaint(_TrackPainter old) =>
      old.track != track ||
      old.scheme != scheme ||
      old.rider != rider ||
      old.spare != spare;
}
