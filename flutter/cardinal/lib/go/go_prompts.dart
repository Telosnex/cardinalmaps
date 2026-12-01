/// What go mode asks the rider in a dialog or a sheet of its own: whether they boarded
/// (the boarding dialog), which line they're on (Change line), and whether to end the
/// trip under way for another.
library;

import 'package:material_ui/material_ui.dart';

import '../directions/connections.dart';
import '../directions/transit_details.dart' show RouteBadge;
import '../directions/transit_plan.dart';
import '../directions/transit_sheet.dart';
import '../l10n/app_localizations.dart';
import '../ui/adaptive.dart';
import 'go_controller.dart';

/// What the rider answers the boarding dialog.
enum BoardedAnswer {
  /// They're on the departure assumed: go mode starts riding it.
  go,

  /// They're on another line: pick it, then go mode starts.
  changeLine,
}

/// Asks the rider, over Trip details, whether they boarded [choice]'s departure:
/// "Looks like you boarded the 44", with the departure assumed under it, so Change
/// line has something to disagree with. Completes with the answer, or null when the
/// rider backs out, after which it isn't asked again that session (its caller's to
/// keep). [utcOffset] is the boarding stop's.
///
/// On iOS, whose alerts aren't dismissed by a tap outside, backing out is its Not now,
/// a cancel action under the others. Elsewhere it's back or a tap outside, with no
/// button for it.
Future<BoardedAnswer?> showBoardedDialog(
  BuildContext context, {
  required RideChoice choice,
  required int? utcOffset,
}) {
  final route = choice.route?.name ?? 'vehicle';
  final headsign = choice.headsign;
  final leaves = choice.departureTime ?? choice.ride.departure;
  final from = choice.ride.boarding.stop.name;
  return showAppDialog<BoardedAnswer?>(
    context: context,
    title: 'Looks like you boarded the $route',
    message: [
      if (headsign != null) 'To $headsign, from $from' else 'From $from',
      ' at ${clock(context, leaves, utcOffset: utcOffset)}.',
    ].join(),
    actions: [
      const AppDialogAction(
        label: 'Change line',
        value: BoardedAnswer.changeLine,
      ),
      const AppDialogAction(
        label: 'Go',
        value: BoardedAnswer.go,
        isDefault: true,
      ),
      if (isCupertinoOf(context))
        AppDialogAction(
          label: AppLocalizations.of(context).goBoardedNotNow,
          value: null,
        ),
    ],
  );
}

/// Asks the rider, as a sheet, which of [lines] they're on, [assumed] chosen to begin
/// with: every vehicle that left [stop] around [around], each saying whether it stops
/// at [alighting], and if it doesn't, that the trip is planned again from it.
/// Completes with the one chosen, or null if they cancel or keep the one assumed.
Future<BoardedLine?> showChangeLine(
  BuildContext context, {
  required List<BoardedLine> lines,
  required BoardedLine assumed,
  required StopRef stop,
  required StopRef alighting,
  required DateTime around,
  required int? utcOffset,
}) => showAppSheet<BoardedLine>(
  context: context,
  builder: (context) => ChangeLineSheet(
    lines: lines,
    assumed: assumed,
    stop: stop,
    alighting: alighting,
    around: around,
    utcOffset: utcOffset,
  ),
);

/// The sheet [showChangeLine] shows: "Which line are you on?", the lines as a list of
/// choices, and Cancel and Change line under them.
class ChangeLineSheet extends StatefulWidget {
  const ChangeLineSheet({
    super.key,
    required this.lines,
    required this.assumed,
    required this.stop,
    required this.alighting,
    required this.around,
    required this.utcOffset,
  });

  final List<BoardedLine> lines;
  final BoardedLine assumed;
  final StopRef stop;
  final StopRef alighting;
  final DateTime around;
  final int? utcOffset;

  @override
  State<ChangeLineSheet> createState() => _ChangeLineSheetState();
}

class _ChangeLineSheetState extends State<ChangeLineSheet> {
  late int _chosen = () {
    final i = widget.lines.indexWhere(widget.assumed.sameRun);
    return i < 0 ? 0 : i;
  }();

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final text = theme.textTheme;
    final scheme = theme.colorScheme;
    final muted = text.bodyMedium?.copyWith(color: scheme.onSurfaceVariant);
    final chosen = widget.lines.isEmpty ? null : widget.lines[_chosen];
    final changed = chosen != null && !chosen.sameRun(widget.assumed);
    // Amber, as a moved stop's warning is.
    const warning = Color(0xffb26a00);
    return SafeArea(
      top: false,
      child: Padding(
        padding: const EdgeInsets.fromLTRB(16, 0, 16, 12),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Text(
              'Which line are you on?',
              style: text.titleLarge?.copyWith(fontWeight: FontWeight.w700),
            ),
            const SizedBox(height: 2),
            Text(
              'Left ${widget.stop.name} around '
              '${clock(context, widget.around, utcOffset: widget.utcOffset)}',
              style: muted,
            ),
            const SizedBox(height: 8),
            Flexible(
              child: SingleChildScrollView(
                child: RadioGroup<int>(
                  groupValue: _chosen,
                  onChanged: (i) => setState(() => _chosen = i ?? _chosen),
                  child: Column(
                    children: [
                      for (final (i, line) in widget.lines.indexed)
                        _LineChoice(
                          index: i,
                          line: line,
                          alighting: widget.alighting,
                          utcOffset: widget.utcOffset,
                          warning: theme.brightness == Brightness.dark
                              ? const Color(0xffffb74d)
                              : warning,
                          onTap: () => setState(() => _chosen = i),
                        ),
                    ],
                  ),
                ),
              ),
            ),
            const SizedBox(height: 12),
            Row(
              spacing: 10,
              children: [
                Expanded(
                  child: AppButton(
                    label: 'Cancel',
                    kind: AppButtonKind.tinted,
                    onPressed: () => Navigator.pop(context),
                  ),
                ),
                Expanded(
                  child: AppButton(
                    label: 'Change line',
                    onPressed: changed
                        ? () => Navigator.pop(context, chosen)
                        : null,
                  ),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }
}

class _LineChoice extends StatelessWidget {
  const _LineChoice({
    required this.index,
    required this.line,
    required this.alighting,
    required this.utcOffset,
    required this.warning,
    required this.onTap,
  });

  final int index;
  final BoardedLine line;
  final StopRef alighting;
  final int? utcOffset;
  final Color warning;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final text = theme.textTheme;
    final small = text.bodySmall;
    return InkWell(
      onTap: onTap,
      child: Padding(
        padding: const EdgeInsets.symmetric(vertical: 6),
        child: Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Radio<int>(value: index),
            const SizedBox(width: 4),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                spacing: 2,
                children: [
                  Row(
                    spacing: 8,
                    children: [
                      RouteBadge(route: line.route),
                      Expanded(
                        child: Text(
                          line.headsign ?? '',
                          style: text.titleSmall,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                        ),
                      ),
                      Text(
                        clock(context, line.departure, utcOffset: utcOffset),
                        style: text.bodyMedium,
                      ),
                    ],
                  ),
                  Row(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    spacing: 4,
                    children: [
                      Icon(
                        line.serves ? Icons.check_circle : Icons.alt_route,
                        size: 14,
                        color: line.serves ? liveColor(theme) : warning,
                      ),
                      Expanded(
                        child: Text(
                          line.serves
                              ? 'Stops at ${alighting.name}'
                              : "Doesn't stop there. Your trip is planned again "
                                    'from this ${line.route?.kind.label.toLowerCase() ?? 'vehicle'}.',
                          style: small?.copyWith(
                            color: line.serves ? null : warning,
                          ),
                        ),
                      ),
                    ],
                  ),
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }
}

/// Asks whether to end the trip go mode follows and start another: "End your current
/// trip and start this one?". True if the rider says to.
Future<bool> confirmEndTrip(BuildContext context) async =>
    await showAppDialog<bool>(
      context: context,
      title: 'End your current trip and start this one?',
      actions: const [
        AppDialogAction(label: 'Cancel', value: false),
        AppDialogAction(label: 'End and start', value: true, isDefault: true),
      ],
    ) ??
    false;
