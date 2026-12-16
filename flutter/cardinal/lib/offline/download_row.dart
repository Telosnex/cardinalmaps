import 'package:material_ui/material_ui.dart';

import '../ui/adaptive.dart';

/// The Offline tab's area and search downloads. A trailing action gets its
/// own line when it would leave too little room for the name and status.
class DownloadRow extends StatelessWidget {
  const DownloadRow({
    super.key,
    required this.leading,
    required this.title,
    required this.status,
    required this.failed,
    required this.showProgress,
    this.progress,
    this.trailing,
    this.onTap,
  });

  final Widget leading;
  final String title;
  final String status;
  final bool failed;
  final bool showProgress;
  final double? progress;
  final Widget? trailing;
  final VoidCallback? onTap;

  // Override the iOS list tile's one-line default without changing its type.
  Widget _text(String text, {TextStyle? style}) => Builder(
    builder: (context) => DefaultTextStyle(
      style: DefaultTextStyle.of(context).style,
      child: Text(text, style: style),
    ),
  );

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final colors = theme.colorScheme;
    final small = theme.textTheme.bodySmall?.copyWith(
      color: failed ? colors.error : colors.onSurfaceVariant,
    );
    return LayoutBuilder(
      builder: (context, constraints) {
        // Leave room for the leading icon, insets, and both labels at the
        // system's text scale. The longer action is "Download".
        final em = MediaQuery.textScalerOf(context).scale(17);
        final stacked = constraints.maxWidth < 120 + 12 * em;
        final tile = AppListTile(
          leading: stacked ? null : leading,
          title: stacked
              ? Row(
                  children: [
                    leading,
                    const SizedBox(width: 8),
                    Expanded(child: _text(title)),
                  ],
                )
              : Text(title, maxLines: 1, overflow: TextOverflow.ellipsis),
          subtitle: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            mainAxisSize: MainAxisSize.min,
            children: [
              _text(status, style: small),
              if (showProgress)
                Padding(
                  padding: const EdgeInsets.only(top: 6, bottom: 2),
                  child: ClipRRect(
                    borderRadius: BorderRadius.circular(2),
                    child: LinearProgressIndicator(
                      value: progress,
                      minHeight: 4,
                      backgroundColor: colors.onSurface.withValues(alpha: 0.08),
                    ),
                  ),
                ),
            ],
          ),
          trailing: stacked ? null : trailing,
          padding: stacked
              ? const EdgeInsets.symmetric(horizontal: 16, vertical: 8)
              : null,
          onTap: onTap,
        );
        if (!stacked || trailing == null) return tile;
        return Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            tile,
            Padding(
              padding: const EdgeInsetsDirectional.only(end: 8, bottom: 8),
              child: Align(
                alignment: AlignmentDirectional.centerEnd,
                child: trailing,
              ),
            ),
          ],
        );
      },
    );
  }
}
