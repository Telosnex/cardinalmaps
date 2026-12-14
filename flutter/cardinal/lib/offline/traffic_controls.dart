import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../go/go_controller.dart';
import '../go/go_scope.dart';
import '../navigation/navigation_controller.dart';
import '../navigation/navigation_scope.dart';
import '../premium/entitlements.dart';
import '../premium/paywall.dart';
import '../premium/premium_badge.dart';
import '../premium/purchases.dart';
import '../ui/adaptive.dart';
import '../ui/startup_offers.dart';
import 'historical_traffic.dart';
import 'offline_scope.dart';

/// The row and its switch both lead to the feature's paywall when locked.
class HistoricalTrafficTile extends StatelessWidget {
  const HistoricalTrafficTile({super.key, required this.traffic, this.leading});

  final HistoricalTraffic traffic;
  final Widget? leading;

  Future<void> _change(BuildContext context, bool on) async {
    if (on &&
        !await unlockPremium(
          context,
          PremiumFeature.offlineHistoricalTraffic,
        )) {
      return;
    }
    await traffic.setEnabled(on);
  }

  @override
  Widget build(BuildContext context) {
    final status = PremiumScope.of(context).status;
    return ListenableBuilder(
      listenable: traffic,
      builder: (context, _) => AppListTile(
        leading: leading,
        title: Wrap(
          spacing: 8,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            const Text('Historical traffic'),
            PremiumBadge(status: status),
          ],
        ),
        subtitle: const Text(
          'Use typical driving speeds offline in supported areas',
          maxLines: 3,
          overflow: TextOverflow.ellipsis,
        ),
        trailing: AppSwitch(
          value: traffic.enabled,
          onChanged: (on) => unawaited(_change(context, on)),
        ),
        onTap: () => unawaited(_change(context, !traffic.enabled)),
      ),
    );
  }
}

/// Lives over the map so a purchase, a restored subscription and a new area
/// can all request permission, even after the initiating page has closed.
class TrafficDownloadPrompt extends StatefulWidget {
  const TrafficDownloadPrompt({super.key});

  @override
  State<TrafficDownloadPrompt> createState() => _TrafficDownloadPromptState();
}

class _TrafficDownloadPromptState extends State<TrafficDownloadPrompt> {
  bool _showing = false;

  @override
  Widget build(BuildContext context) {
    final traffic = OfflineScope.of(context).traffic;
    if (traffic == null) return const SizedBox.shrink();
    final navigation = NavigationScope.maybeOf(context)?.controller;
    final go = GoScope.maybeOf(context)?.controller;
    bool idle() =>
        (navigation?.state ?? NavigationState.idle) == NavigationState.idle &&
        (go?.state ?? GoState.idle) == GoState.idle;
    return ListenableBuilder(
      listenable: traffic,
      builder: (context, _) {
        if (!traffic.needsConsent) return const SizedBox.shrink();
        return ListenableBuilder(
          listenable: Listenable.merge([navigation, go]),
          builder: (context, _) {
            if (idle() &&
                ModalRoute.isCurrentOf(context) == true &&
                !_showing) {
              WidgetsBinding.instance.addPostFrameCallback((_) {
                if (mounted) unawaited(_ask(traffic, idle));
              });
            }
            return const SizedBox.shrink();
          },
        );
      },
    );
  }

  Future<void> _ask(HistoricalTraffic traffic, bool Function() idle) async {
    await StartupOffersScope.maybeOf(context)?.answered();
    if (!mounted ||
        _showing ||
        !traffic.needsConsent ||
        !idle() ||
        ModalRoute.isCurrentOf(context) != true) {
      return;
    }
    _showing = true;
    try {
      final download = await showAppDialog<bool>(
        context: context,
        title: 'Download historical traffic?',
        message:
            'Cardinal will use the internet once to download about 450 KB '
            'for all your offline areas. Offline mode will stay on. '
            'Using this data offline requires Premium.',
        actions: const [
          AppDialogAction(label: 'Not now', value: false),
          AppDialogAction(label: 'Download', value: true),
        ],
      );
      if (mounted) await traffic.answerConsent(download == true);
    } finally {
      _showing = false;
    }
  }
}
