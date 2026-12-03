/// The sections only some kinds of place have, from `kind_modules.dart`: which way a
/// viewpoint looks, a charging station's connectors, and a gas station's fuels. Each
/// is absent unless its tags are there.
///
/// | Section    | Shown when                         | Drawn as                            |
/// |------------|------------------------------------|-------------------------------------|
/// | The view   | `direction` is one bearing         | a compass with a wedge in the kind's |
/// |            |                                    | color; "Looks west-southwest · 250°" |
/// | Connectors | any `socket:*` counts              | a tile a type: count, name, power   |
/// | Fuel       | any `fuel:*=yes`                   | pills                               |
library;

import 'dart:math' as math;

import 'package:material_ui/material_ui.dart';

import '../ui/adaptive.dart';
import 'kind_modules.dart';
import 'kinds.dart';
import 'place_section.dart';

/// The kind modules [tags] have, in the order the sheet shows them.
List<Widget> kindModules(Map<String, String> tags) => [
  if (viewDirection(tags) case final view?)
    PlaceSection(
      key: const ValueKey('view'),
      title: 'The view',
      child: _View(view: view, color: (b) => kindColor(tags, b)),
    ),
  if (chargingSockets(tags) case final sockets when sockets.isNotEmpty)
    PlaceSection(
      key: const ValueKey('connectors'),
      title: 'Connectors',
      card: false,
      child: _Sockets(sockets: sockets),
    ),
  if (fuels(tags) case final fuels when fuels.isNotEmpty)
    PlaceSection(
      key: const ValueKey('fuel'),
      title: 'Fuel',
      card: false,
      child: PlacePills(children: [for (final f in fuels) PlacePill(label: f)]),
    ),
];

/// A compass with the view's bearing, and the bearing in words.
class _View extends StatelessWidget {
  const _View({required this.view, required this.color});

  final CompassPoint view;
  final Color Function(Brightness) color;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Row(
      children: [
        SizedBox.square(
          dimension: 76,
          child: CustomPaint(
            key: const ValueKey('compass'),
            painter: CompassPainter(
              degrees: view.degrees,
              wedge: color(theme.brightness),
              ring: theme.colorScheme.outlineVariant,
              center: theme.colorScheme.onSurface,
              label: theme.textTheme.labelSmall!.copyWith(
                fontSize: 9,
                fontWeight: FontWeight.w700,
                color: theme.colorScheme.onSurfaceVariant,
              ),
            ),
          ),
        ),
        const SizedBox(width: 14),
        Expanded(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(
                'Looks ${view.name}',
                style: theme.textTheme.bodyLarge?.copyWith(
                  fontWeight: FontWeight.w600,
                ),
              ),
              Text(
                '${view.degrees.round()}°',
                style: theme.textTheme.bodyMedium?.copyWith(
                  color: theme.colorScheme.onSurfaceVariant,
                ),
              ),
            ],
          ),
        ),
      ],
    );
  }
}

/// A compass rose: a ring with N at its top, and a wedge pointing [degrees] clockwise
/// from north.
class CompassPainter extends CustomPainter {
  CompassPainter({
    required this.degrees,
    required this.wedge,
    required this.ring,
    required this.center,
    required this.label,
  });

  final double degrees;
  final Color wedge;
  final Color ring;
  final Color center;

  /// The style of the N at the top.
  final TextStyle label;

  @override
  void paint(Canvas canvas, Size size) {
    final c = size.center(Offset.zero);
    final r = size.shortestSide / 2;
    canvas.drawCircle(
      c,
      r * 0.87,
      Paint()
        ..style = PaintingStyle.stroke
        ..strokeWidth = 1.5
        ..color = ring,
    );
    final a = (degrees - 90) * math.pi / 180;
    final rect = Rect.fromCircle(center: c, radius: r * 0.79);
    canvas.drawPath(
      Path()
        ..moveTo(c.dx, c.dy)
        ..arcTo(rect, a - 0.5, 1, false)
        ..close(),
      Paint()..color = wedge.withValues(alpha: 0.85),
    );
    canvas.drawCircle(c, 3, Paint()..color = center);
    final n = TextPainter(
      text: TextSpan(text: 'N', style: label),
      textDirection: TextDirection.ltr,
    )..layout();
    n.paint(canvas, Offset(c.dx - n.width / 2, c.dy - r * 0.87 + 2));
  }

  @override
  bool shouldRepaint(CompassPainter old) =>
      old.degrees != degrees ||
      old.wedge != wedge ||
      old.ring != ring ||
      old.center != center ||
      old.label != label;
}

/// A tile for each type of connector: how many, its name, and its power.
class _Sockets extends StatelessWidget {
  const _Sockets({required this.sockets});

  final List<ChargingSocket> sockets;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final fill = isCupertinoOf(context)
        ? groupedRowColor(context)
        : theme.colorScheme.surfaceContainerHighest;
    String kw(double n) =>
        n == n.roundToDouble() ? '${n.round()}' : n.toStringAsFixed(1);
    return Wrap(
      spacing: 8,
      runSpacing: 8,
      children: [
        for (final socket in sockets)
          Container(
            constraints: const BoxConstraints(minWidth: 150),
            padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
            decoration: BoxDecoration(
              color: fill,
              borderRadius: BorderRadius.circular(12),
            ),
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                if (socket.count case final count?) ...[
                  Text(
                    '$count',
                    style: theme.textTheme.headlineSmall?.copyWith(
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                  const SizedBox(width: 12),
                ],
                Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      socket.label,
                      style: theme.textTheme.bodyMedium?.copyWith(
                        fontWeight: FontWeight.w600,
                      ),
                    ),
                    Text(
                      socket.outputKw == null
                          ? 'connectors'
                          : 'up to ${kw(socket.outputKw!)} kW',
                      style: theme.textTheme.bodySmall?.copyWith(
                        color: theme.colorScheme.onSurfaceVariant,
                      ),
                    ),
                  ],
                ),
              ],
            ),
          ),
      ],
    );
  }
}
