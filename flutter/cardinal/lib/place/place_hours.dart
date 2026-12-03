/// A place's hours as the sheet's Hours section draws them: a week of bars, so split
/// shifts, late nights and the day off read as a shape without reading seven lines.
///
/// | [PlaceHours]                 | Drawn as                                         |
/// |------------------------------|--------------------------------------------------|
/// | not read ([PlaceHours.parsed] null) | the tag as written, beside a clock icon   |
/// | open every minute of the week | one line: Open 24 hours, every day              |
/// | anything else                | a row a day, Monday first: its name, a track of  |
/// |                              | bars over the hours any day is open, and its     |
/// |                              | times in words ("Closed" for a day off); under  |
/// |                              | them an axis of the first, middle and last hour  |
///
/// Today's row is emphasized: its name and times in the body color and bold, its bars
/// in the accent, and a line across its track at [HoursWeek.now] if that's within the
/// axis.
library;

import 'dart:math' as math;

import 'package:material_ui/material_ui.dart';

import 'opening_hours.dart';

/// [hours] as the Hours section's content.
class HoursWeek extends StatelessWidget {
  const HoursWeek({super.key, required this.hours, required this.now});

  final PlaceHours hours;

  /// The moment it is, on the place's wall clock.
  final DateTime now;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final parsed = hours.parsed;
    if (parsed == null || parsed.alwaysOpen) {
      return Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Icon(
            Icons.schedule,
            size: 20,
            color: theme.colorScheme.onSurfaceVariant,
          ),
          const SizedBox(width: 10),
          Expanded(
            child: Text(
              parsed == null ? hours.raw : 'Open 24 hours, every day',
              style: theme.textTheme.bodyMedium,
            ),
          ),
        ],
      );
    }
    final h24 = MediaQuery.alwaysUse24HourFormatOf(context);
    final (lo, hi) = _axis(parsed);
    final today = now.weekday - 1;
    final nowMinute = now.hour * 60 + now.minute;
    final rowHeight = MediaQuery.textScalerOf(context).scale(24);
    final small = theme.textTheme.bodySmall;
    TextStyle? dayStyle(bool isToday) => isToday
        ? small?.copyWith(
            color: theme.colorScheme.onSurface,
            fontWeight: FontWeight.w600,
          )
        : small?.copyWith(color: theme.colorScheme.onSurfaceVariant);
    Widget cell(Widget child, {Alignment align = Alignment.centerLeft}) =>
        SizedBox(
          height: rowHeight,
          child: Align(alignment: align, child: child),
        );
    final mid = (lo + hi) ~/ 120 * 60;
    final axisStyle = theme.textTheme.labelSmall?.copyWith(
      color: theme.colorScheme.onSurfaceVariant,
      fontSize: 10,
    );
    return Table(
      columnWidths: const {
        0: IntrinsicColumnWidth(),
        1: FlexColumnWidth(),
        2: IntrinsicColumnWidth(),
      },
      defaultVerticalAlignment: TableCellVerticalAlignment.middle,
      children: [
        for (var d = 0; d < 7; d++)
          TableRow(
            key: ValueKey('hours day $d'),
            children: [
              cell(Text(weekdayNames[d], style: dayStyle(d == today))),
              Padding(
                padding: const EdgeInsets.symmetric(horizontal: 10),
                child: SizedBox(
                  height: rowHeight,
                  child: CustomPaint(
                    painter: _TrackPainter(
                      spans: parsed.days[d],
                      lo: lo,
                      hi: hi,
                      now: d == today && lo <= nowMinute && nowMinute <= hi
                          ? nowMinute
                          : null,
                      today: d == today,
                      bar: d == today
                          ? theme.colorScheme.primary
                          : theme.colorScheme.outline.withValues(alpha: 0.55),
                      rule: theme.colorScheme.outlineVariant,
                      nowLine: theme.colorScheme.onSurface,
                    ),
                  ),
                ),
              ),
              cell(
                Text(
                  parsed.days[d].isEmpty
                      ? 'Closed'
                      : parsed.days[d]
                            .map((s) => spanText(s, h24: h24))
                            .join(', '),
                  style: dayStyle(d == today),
                ),
                align: Alignment.centerRight,
              ),
            ],
          ),
        TableRow(
          children: [
            const SizedBox(),
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: 10),
              child: SizedBox(
                height: 14,
                child: LayoutBuilder(
                  builder: (context, constraints) {
                    final width = constraints.maxWidth;
                    double x(int m) => (m - lo) / (hi - lo) * width;
                    return Stack(
                      clipBehavior: Clip.none,
                      children: [
                        Positioned(
                          left: 0,
                          child: Text(
                            hoursClock(lo, h24: h24),
                            style: axisStyle,
                          ),
                        ),
                        Positioned(
                          left: x(mid),
                          child: FractionalTranslation(
                            translation: const Offset(-0.5, 0),
                            child: Text(
                              hoursClock(mid, h24: h24),
                              style: axisStyle,
                            ),
                          ),
                        ),
                        Positioned(
                          right: 0,
                          child: Text(
                            hoursClock(hi, h24: h24),
                            style: axisStyle,
                          ),
                        ),
                      ],
                    );
                  },
                ),
              ),
            ),
            const SizedBox(),
          ],
        ),
      ],
    );
  }

  /// The hours the tracks cover, in minutes after midnight: from the hour of the
  /// earliest opening to the hour after the latest closing, which may pass midnight.
  static (int, int) _axis(OpeningHours hours) {
    final spans = hours.days.expand((d) => d).toList();
    if (spans.isEmpty) return (8 * 60, 20 * 60);
    final lo = spans.map((s) => s.start).reduce(math.min) ~/ 60 * 60;
    final hi = (spans.map((s) => s.end).reduce(math.max) + 59) ~/ 60 * 60;
    return (lo, math.max(hi, lo + 60));
  }
}

/// One day's track: a rule across, bars where it's open, and a line at [now].
class _TrackPainter extends CustomPainter {
  _TrackPainter({
    required this.spans,
    required this.lo,
    required this.hi,
    required this.now,
    required this.today,
    required this.bar,
    required this.rule,
    required this.nowLine,
  });

  final List<HoursSpan> spans;
  final int lo;
  final int hi;
  final int? now;
  final bool today;
  final Color bar;
  final Color rule;
  final Color nowLine;

  @override
  void paint(Canvas canvas, Size size) {
    final mid = size.height / 2;
    double x(int m) => (m - lo).clamp(0, hi - lo) / (hi - lo) * size.width;
    canvas.drawRect(
      Rect.fromLTWH(0, mid - 0.5, size.width, 1),
      Paint()..color = rule,
    );
    final thickness = today ? 10.0 : 8.0;
    for (final span in spans) {
      canvas.drawRRect(
        RRect.fromRectAndRadius(
          Rect.fromLTRB(
            x(span.start),
            mid - thickness / 2,
            x(span.end),
            mid + thickness / 2,
          ),
          Radius.circular(thickness / 2),
        ),
        Paint()..color = bar,
      );
    }
    if (now case final now?) {
      canvas.drawRRect(
        RRect.fromRectAndRadius(
          Rect.fromLTRB(x(now) - 1, 2, x(now) + 1, size.height - 2),
          const Radius.circular(1),
        ),
        Paint()..color = nowLine,
      );
    }
  }

  @override
  bool shouldRepaint(_TrackPainter old) =>
      old.spans != spans ||
      old.lo != lo ||
      old.hi != hi ||
      old.now != now ||
      old.today != today ||
      old.bar != bar ||
      old.rule != rule ||
      old.nowLine != nowLine;
}
