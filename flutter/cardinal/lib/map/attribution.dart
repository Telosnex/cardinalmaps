import 'package:material_ui/material_ui.dart';
import 'package:sparkle/sparkle.dart';
import 'package:url_launcher/url_launcher.dart';

import '../l10n/app_localizations.dart';
import '../sheet/sheet.dart';
import '../ui/adaptive.dart';
import 'buttons.dart';
import 'layers.dart';
import 'map.dart';
import 'map_control.dart';

/// The map's credits (see [SparkleAttribution]), in the bottom start corner, riding the
/// top of the sheet across from [MapButtons] and fading as they do. Its links open in
/// the browser. Over Satellite they collapse to one line, [satelliteCredits], instead of
/// the ⓘ: the imagery's credit must stay visible, and OpenStreetMap's goes with it.
class MapAttribution extends StatelessWidget {
  const MapAttribution({super.key});

  @override
  Widget build(BuildContext context) {
    final padding = MediaQuery.paddingOf(context);
    final scheme = Theme.of(context).colorScheme;
    final l10n = AppLocalizations.of(context);
    // Clear of the buttons at the end: a floating action button, or iOS's capsule.
    final buttons = isCupertinoOf(context) ? MapControl.size : 56.0;
    final shown = MapScope.shownStyleOf(context);
    Widget credits(MapStyle? style) => SparkleAttribution(
      controller: MapScope.of(context),
      onLink: (link) => launchUrl(link, mode: LaunchMode.externalApplication),
      background: scheme.surfaceContainer.withValues(alpha: 0.85),
      foreground: scheme.onSurfaceVariant,
      showLabel: l10n.mapCreditsShow,
      hideLabel: l10n.mapCreditsHide,
      summary: style == MapStyle.satellite ? satelliteCredits : null,
    );
    return SheetBuilder(
      child: shown == null
          ? credits(null)
          : ValueListenableBuilder(
              valueListenable: shown,
              builder: (context, style, _) => credits(style),
            ),
      builder: (context, sheet, child) {
        final docked = sheet.geometry.placement == SheetPlacement.docked;
        return Stack(
          children: [
            PositionedDirectional(
              start: 16 + padding.left,
              end: 16 + buttons + 16 + padding.right,
              bottom: 16 + (docked ? padding.bottom : sheet.obscured.bottom),
              // As the buttons fade.
              child: FadesWithSheet(
                sheet: sheet,
                child: Align(
                  alignment: AlignmentDirectional.bottomStart,
                  child: child,
                ),
              ),
            ),
          ],
        );
      },
    );
  }
}

/// The one line the credits collapse to over Satellite: OpenStreetMap's, short, then
/// the others (the imagery's: "© Stadia Maps © CNES, Distribution Airbus DS, …"), so
/// what must show comes
/// before the line is cut off.
String? satelliteCredits(List<String> credits) {
  final others = [
    for (final credit in credits)
      if (!credit.contains('openstreetmap.org')) credit,
  ];
  if (others.isEmpty) return null;
  return [
    '<a href="https://www.openstreetmap.org/copyright">&copy; OpenStreetMap</a>',
    ...others,
  ].join(' · ');
}
