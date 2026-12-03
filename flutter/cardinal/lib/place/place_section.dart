/// The pieces the place sheet's sections are made of, drawn natively per platform.
///
/// | Piece          | Material (Android and elsewhere)          | iOS                              |
/// |----------------|-------------------------------------------|----------------------------------|
/// | [PlaceSection] | a small grey title over flat content, a   | a bold title over content in a  |
/// |                | rule between sections                     | rounded grouped card             |
/// | [PlacePill]    | an outlined chip                          | a filled capsule                 |
/// | [PlaceRow]     | an icon, the value and a note at the end  | the same, with rules between     |
/// | [PlaceKeyValue] | the label at the start, the value at the end, rules between on iOS |
library;

import 'package:material_ui/material_ui.dart';

import '../ui/adaptive.dart';

/// A section of the sheet below the glance: a [title], maybe an [aux] note at its end
/// ("Checked Oct 2026"), and its [child].
///
/// [card] puts the child in a grouped card on iOS; content that draws its own fills
/// (notes, connectors, pills) goes without. [flat] drops the title and, on Material,
/// the rule above it, as for the heads-up notes.
class PlaceSection extends StatelessWidget {
  const PlaceSection({
    super.key,
    this.title,
    this.aux,
    required this.child,
    this.card = true,
    this.padded = true,
    this.flat = false,
    this.first = false,
  });

  final String? title;
  final Widget? aux;
  final Widget child;

  /// Whether the child sits in a grouped card on iOS.
  final bool card;

  /// Whether that card pads its child all round, rather than only at the sides (for
  /// rows, which pad themselves).
  final bool padded;

  /// Whether it has no title and no rule above it.
  final bool flat;

  /// Whether it's the first section, with no rule above it.
  final bool first;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final cupertino = isCupertinoOf(context);
    final heading = title == null
        ? null
        : Padding(
            padding: EdgeInsets.only(bottom: cupertino ? 8 : 6),
            // The note at the end, or under the title if they don't fit side by side.
            child: Wrap(
              alignment: WrapAlignment.spaceBetween,
              crossAxisAlignment: WrapCrossAlignment.center,
              spacing: 8,
              children: [
                Semantics(
                  header: true,
                  child: Text(
                    title!,
                    style: cupertino
                        ? theme.textTheme.titleMedium
                        : theme.textTheme.titleSmall?.copyWith(
                            color: theme.colorScheme.onSurfaceVariant,
                          ),
                  ),
                ),
                ?aux,
              ],
            ),
          );
    final body = cupertino && card
        ? DecoratedBox(
            decoration: BoxDecoration(
              color: groupedRowColor(context),
              borderRadius: BorderRadius.circular(12),
            ),
            child: Padding(
              padding: padded
                  ? const EdgeInsets.symmetric(horizontal: 14, vertical: 12)
                  : const EdgeInsets.symmetric(horizontal: 14, vertical: 2),
              child: child,
            ),
          )
        : child;
    final ruled = !cupertino && !flat && !first;
    return Container(
      margin: EdgeInsets.only(top: first ? 4 : 14),
      padding: EdgeInsets.only(top: ruled ? 12 : 0),
      decoration: ruled
          ? BoxDecoration(
              border: Border(
                top: BorderSide(color: theme.colorScheme.outlineVariant),
              ),
            )
          : null,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [?heading, body],
      ),
    );
  }
}

/// A short label in a chip: a diet, a fuel. [good] fills it in the "has it" green;
/// [struck] strikes it through, for what a place says it doesn't have.
class PlacePill extends StatelessWidget {
  const PlacePill({
    super.key,
    required this.label,
    this.icon,
    this.good = false,
    this.struck = false,
  });

  final String label;
  final IconData? icon;
  final bool good;
  final bool struck;

  /// The fill and text of a [good] pill.
  static ({Color fill, Color text}) goodColors(ThemeData theme) =>
      theme.brightness == Brightness.dark
      ? const (fill: Color(0xFF123D20), text: Color(0xFFB5ECC2))
      : const (fill: Color(0xFFD5EFD9), text: Color(0xFF0C3D1C));

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final cupertino = isCupertinoOf(context);
    final colors = goodColors(theme);
    final fg = good
        ? colors.text
        : struck
        ? theme.colorScheme.onSurfaceVariant
        : theme.colorScheme.onSurface;
    final fill = good
        ? colors.fill
        : cupertino
        ? theme.colorScheme.onSurface.withValues(alpha: 0.08)
        : null;
    return Container(
      height: MediaQuery.textScalerOf(context).scale(28),
      padding: EdgeInsets.only(left: icon == null ? 10 : 8, right: 10),
      decoration: BoxDecoration(
        color: fill,
        borderRadius: BorderRadius.circular(cupertino ? 14 : 8),
        border: fill == null
            ? Border.all(color: theme.colorScheme.outlineVariant)
            : null,
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          if (icon != null) ...[
            Icon(icon, size: 15, color: fg),
            const SizedBox(width: 5),
          ],
          Text(
            label,
            style: theme.textTheme.bodySmall?.copyWith(
              color: fg,
              decoration: struck ? TextDecoration.lineThrough : null,
            ),
          ),
        ],
      ),
    );
  }
}

/// Pills, wrapped.
class PlacePills extends StatelessWidget {
  const PlacePills({super.key, required this.children});

  final List<Widget> children;

  @override
  Widget build(BuildContext context) =>
      Wrap(spacing: 6, runSpacing: 6, children: children);
}

/// A line of the form "Serves  American, burgers": a short muted [label], then [value].
class PlaceLine extends StatelessWidget {
  const PlaceLine({super.key, required this.label, required this.value});

  final String label;
  final String value;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final style = isCupertinoOf(context)
        ? theme.textTheme.bodyMedium
        : theme.textTheme.bodySmall?.copyWith(fontSize: 13);
    return Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        SizedBox(
          width: MediaQuery.textScalerOf(context).scale(64),
          child: Text(
            label,
            style: style?.copyWith(color: theme.colorScheme.onSurfaceVariant),
          ),
        ),
        const SizedBox(width: 8),
        Expanded(child: Text(value, style: style)),
      ],
    );
  }
}

/// A row with an [icon], a [value] and maybe a [note] at its end ("Call",
/// "Instagram"), opening something if [onTap] is given.
class PlaceRow extends StatelessWidget {
  const PlaceRow({
    super.key,
    required this.icon,
    required this.value,
    this.note,
    this.onTap,
  });

  final IconData icon;
  final String value;
  final String? note;
  final VoidCallback? onTap;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final cupertino = isCupertinoOf(context);
    final link = onTap != null;
    return InkWell(
      onTap: onTap,
      child: ConstrainedBox(
        constraints: BoxConstraints(minHeight: cupertino ? 44 : 40),
        child: Padding(
          padding: const EdgeInsets.symmetric(vertical: 5),
          child: Row(
            children: [
              Icon(
                icon,
                size: 20,
                color: link && cupertino
                    ? theme.colorScheme.primary
                    : theme.colorScheme.onSurfaceVariant,
              ),
              const SizedBox(width: 12),
              Expanded(
                child: Text(
                  value,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: theme.textTheme.bodyMedium?.copyWith(
                    color: link && cupertino ? theme.colorScheme.primary : null,
                  ),
                ),
              ),
              if (note != null) ...[
                const SizedBox(width: 8),
                Text(
                  note!,
                  style: theme.textTheme.bodySmall?.copyWith(
                    color: theme.colorScheme.onSurfaceVariant,
                  ),
                ),
              ],
            ],
          ),
        ),
      ),
    );
  }
}

/// A label and its value across a row: "Opened  1999".
class PlaceKeyValue extends StatelessWidget {
  const PlaceKeyValue({super.key, required this.label, required this.value});

  final String label;
  final String value;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Padding(
      padding: EdgeInsets.symmetric(vertical: isCupertinoOf(context) ? 10 : 5),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            label,
            style: theme.textTheme.bodyMedium?.copyWith(
              color: theme.colorScheme.onSurfaceVariant,
            ),
          ),
          const SizedBox(width: 16),
          Expanded(
            child: Text(
              value,
              textAlign: TextAlign.end,
              style: theme.textTheme.bodyMedium,
            ),
          ),
        ],
      ),
    );
  }
}

/// [children] one under another, with rules between them on iOS, as grouped rows have.
class PlaceRows extends StatelessWidget {
  const PlaceRows({super.key, required this.children});

  final List<Widget> children;

  @override
  Widget build(BuildContext context) {
    final cupertino = isCupertinoOf(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        for (final (i, child) in children.indexed) ...[
          if (i > 0 && cupertino) const Divider(height: 1),
          child,
        ],
      ],
    );
  }
}
