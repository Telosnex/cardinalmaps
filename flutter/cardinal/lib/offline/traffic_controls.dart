import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../directions/route_source.dart';
import '../go/go_controller.dart';
import '../go/go_scope.dart';
import '../map/location.dart';
import '../navigation/navigation_controller.dart';
import '../navigation/navigation_scope.dart';
import '../premium/entitlements.dart';
import '../premium/paywall.dart';
import '../premium/premium_badge.dart';
import '../premium/purchases.dart';
import '../store/store.dart' show LngLat;
import '../ui/adaptive.dart';
import '../ui/app_visibility.dart';
import '../ui/startup_offers.dart';
import 'historical_traffic.dart';
import 'offline_scope.dart';

/// Before offering offline traffic, check the downloaded speeds at the
/// device's current location. Subscribers can toggle it wherever they are.
class HistoricalTrafficTile extends StatefulWidget {
  const HistoricalTrafficTile({super.key, required this.traffic, this.leading});

  final HistoricalTraffic traffic;
  final Widget? leading;

  @override
  State<HistoricalTrafficTile> createState() => _HistoricalTrafficTileState();
}

class _HistoricalTrafficTileState extends State<HistoricalTrafficTile> {
  static const _description =
      'Use typical driving speeds offline in supported areas';
  bool _busy = false;
  String? _message;

  bool _current(HistoricalTraffic traffic) =>
      identical(traffic, widget.traffic) &&
      appVisible &&
      // The Offline page and the shell under full-screen pages like Settings
      // have separate navigators. Both must still be on top.
      ModalRoute.isCurrentOf(context) == true &&
      ModalRoute.isCurrentOf(Navigator.of(context).context) != false;

  Future<LngLat?> _locate(HistoricalTraffic traffic) async {
    if (!mounted || !_current(traffic)) return null;
    final source = DirectionsScope.of(context).location;
    try {
      if (!locationAllowed(await source.checkPermission()) ||
          !await source.serviceEnabled() ||
          !mounted ||
          !_current(traffic)) {
        return null;
      }
      final fix = await source
          .current(recentOnly: true)
          .timeout(LocationSource.recentFixTimeout);
      return fix == null ? null : LngLat(fix.lng, fix.lat);
    } on Object {
      return null;
    }
  }

  Future<void> _change(bool on) async {
    if (_busy) return;
    final traffic = widget.traffic;
    final premium = PremiumScope.read(context);
    if (!on || premium.status.unlocked) {
      await traffic.setEnabled(on);
      return;
    }
    setState(() {
      _busy = true;
      _message = null;
    });
    try {
      if (!premium.status.settled) await premium.settled();
      if (!mounted || !_current(traffic)) return;
      if (premium.status.unlocked) return await traffic.setEnabled(true);
      if (premium.status.state != EntitlementState.inactive) {
        _message = 'Premium is unavailable right now.';
        return;
      }
      Future<LngLat?> locate() => _locate(traffic);
      var coverage = await traffic.checkCoverage(locate: locate);
      if (!mounted || !_current(traffic)) return;
      if (coverage == TrafficCoverage.needsDownload &&
          !premium.status.unlocked) {
        final approved = await _askDownload(context);
        if (approved != true || !mounted || !_current(traffic)) return;
        coverage = await traffic.checkCoverage(
          locate: locate,
          downloadOnce: true,
        );
        if (!mounted || !_current(traffic)) return;
      }
      if (premium.status.unlocked) return await traffic.setEnabled(true);
      if (coverage != TrafficCoverage.covered) {
        _message = switch (coverage) {
          TrafficCoverage.outside => 'No traffic data here.',
          TrafficCoverage.noLocation =>
            'Location unavailable. Check access and try again.',
          _ => 'Couldn’t check traffic coverage. Tap to retry.',
        };
        return;
      }
      final unlocked = await unlockPremium(
        context,
        PremiumFeature.offlineHistoricalTraffic,
      );
      if (unlocked && mounted && _current(traffic)) {
        await traffic.setEnabled(true);
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  // CupertinoListTile defaults both labels to a single ellipsized line.
  Widget _wrappingText(String text) => Builder(
    builder: (context) => DefaultTextStyle(
      style: DefaultTextStyle.of(context).style,
      child: Text(text),
    ),
  );

  @override
  Widget build(BuildContext context) {
    final status = PremiumScope.of(context).status;
    final traffic = widget.traffic;
    final scaler = MediaQuery.textScalerOf(context);
    final message = status.unlocked
        ? _description
        : _busy
        ? 'Checking coverage at your location…'
        : _message ?? _description;
    return LayoutBuilder(
      builder: (context, constraints) {
        // Leading, switch and insets take about 140 logical pixels. Keep at
        // least eight em for the title and status, or give them the full row.
        final stacked = constraints.maxWidth < 140 + 8 * scaler.scale(16);
        final label = Theme.of(context).textTheme.labelSmall?.fontSize ?? 11;
        final badge = PremiumBadge(
          status: status,
          compact:
              stacked && constraints.maxWidth < 160 + 8 * scaler.scale(label),
        );
        final title = _wrappingText('Historical traffic');
        return ListenableBuilder(
          listenable: traffic,
          builder: (context, _) {
            final control = AppSwitch(
              value: traffic.enabled,
              onChanged: _busy ? null : (on) => unawaited(_change(on)),
            );
            return MergeSemantics(
              child: AppListTile(
                padding: stacked
                    ? const EdgeInsets.symmetric(horizontal: 12, vertical: 8)
                    : null,
                leading: stacked ? null : widget.leading,
                title: stacked
                    ? Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          Row(
                            children: [
                              if (widget.leading case final icon?) ...[
                                icon,
                                const SizedBox(width: 8),
                              ],
                              badge,
                              const Spacer(),
                              control,
                            ],
                          ),
                          const SizedBox(height: 4),
                          title,
                        ],
                      )
                    : Wrap(
                        spacing: 8,
                        crossAxisAlignment: WrapCrossAlignment.center,
                        children: [title, badge],
                      ),
                subtitle: Semantics(
                  liveRegion: true,
                  child: _wrappingText(message),
                ),
                trailing: stacked ? null : control,
                onTap: _busy
                    ? null
                    : () => unawaited(_change(!traffic.enabled)),
              ),
            );
          },
        );
      },
    );
  }
}

Future<bool?> _askDownload(BuildContext context) => showAppDialog<bool>(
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
      final download = await _askDownload(context);
      if (mounted) await traffic.answerConsent(download == true);
    } finally {
      _showing = false;
    }
  }
}
