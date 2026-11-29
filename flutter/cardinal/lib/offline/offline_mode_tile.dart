/// The offline mode switch, as a row: on the Offline tab and on the Settings page.
library;

import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../ui/adaptive.dart';
import 'offline_mode.dart';

/// Offline mode's row: its name, what it does, and its switch. Tapping the row flips
/// it too. The switch is disabled, at off, until the setting has been read, which is
/// long before anyone can open the page it's on.
class OfflineModeTile extends StatelessWidget {
  const OfflineModeTile({super.key, this.leading});

  final Widget? leading;

  @override
  Widget build(BuildContext context) {
    final mode = OfflineModeScope.maybeOf(context);
    final value = mode?.value;
    final change = mode == null || value == null
        ? null
        : (bool on) => unawaited(mode.set(on));
    return AppListTile(
      leading: leading,
      title: const Text('Offline mode'),
      subtitle: const Text(
        "Use only what's downloaded",
        maxLines: 1,
        overflow: TextOverflow.ellipsis,
      ),
      trailing: AppSwitch(value: value ?? false, onChanged: change),
      onTap: change == null ? null : () => change(!value!),
    );
  }
}
