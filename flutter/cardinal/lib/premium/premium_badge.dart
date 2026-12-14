import 'package:cupertino_ui/cupertino_ui.dart' show CupertinoIcons;
import 'package:material_ui/material_ui.dart';

import '../ui/adaptive.dart';
import 'entitlements.dart';

/// The badge on a locked premium feature: a small lock and "Premium" in a tinted
/// capsule. Its room is always kept, whatever the status, and it fades in or out, so the
/// row it's on never reflows or snaps when the store answers.
class PremiumBadge extends StatelessWidget {
  const PremiumBadge({super.key, required this.status, this.compact = false});

  final EntitlementStatus status;

  /// Show only the lock when space is tight. The spoken label stays the same.
  final bool compact;

  static const _fade = Duration(milliseconds: 150);

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final colors = theme.colorScheme;
    final shown = status.showsBadge;
    return Semantics(
      label: shown ? 'Premium' : null,
      excludeSemantics: true,
      child: AnimatedOpacity(
        opacity: shown ? 1 : 0,
        duration: _fade,
        child: DecoratedBox(
          decoration: BoxDecoration(
            color: colors.secondaryContainer,
            borderRadius: BorderRadius.circular(8),
          ),
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                Icon(
                  isCupertinoOf(context)
                      ? CupertinoIcons.lock_fill
                      : Icons.lock,
                  size: 12,
                  color: colors.onSecondaryContainer,
                ),
                if (!compact) ...[
                  const SizedBox(width: 3),
                  Text(
                    'Premium',
                    style: theme.textTheme.labelSmall?.copyWith(
                      color: colors.onSecondaryContainer,
                    ),
                  ),
                ],
              ],
            ),
          ),
        ),
      ),
    );
  }
}
