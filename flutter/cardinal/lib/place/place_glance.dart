/// The top of a place's card, as far as its first anchor: the glance. Its title, what
/// it is, where it is, whether it's open now, and what can be done there.
///
/// The glance is drawn from the place as the card first had it, and never from a
/// later, fuller copy (see `PlacePage`): a map pin's card shows what the tile carried
/// from the first frame, and the geocoder's answer only fills in the sections below,
/// so nothing in the glance moves or changes size under a finger once it's shown.
///
/// | Part        | From                                                         |
/// |-------------|--------------------------------------------------------------|
/// | Title       | [placeTitle]: the name, else the kind ("Viewpoint")          |
/// | Kind line   | the kind's badge in its color, then [kindLine]               |
/// | Where       | [placeSubtitle]: the street address, else city and region    |
/// | Open now    | `opening_hours`, if it can be read; nothing otherwise        |
/// | Actions     | Directions, Call and Website when known, and Save            |
library;

import 'package:cupertino_ui/cupertino_ui.dart'
    show CupertinoActivityIndicator, CupertinoIcons;
import 'package:material_ui/material_ui.dart';
import 'package:share_plus/share_plus.dart';

import '../directions/transit_sheet.dart' show liveColor, warningColors;
import '../geocoder/address.dart';
import '../share_links.dart';
import '../store/store.dart';
import '../ui/adaptive.dart';
import '../ui/symbols.dart';
import '../ui/toast.dart';
import 'kinds.dart';
import 'opening_hours.dart';
import 'place_links.dart';

/// One of the glance's actions.
@immutable
class PlaceAction {
  const PlaceAction({
    required this.icon,
    required this.label,
    required this.onPressed,
    this.filled = false,
    this.roomFor = const [],
  });

  final IconData icon;
  final String label;

  /// Other labels it may change to, which it keeps room for (see
  /// [AppActionButton.roomFor]).
  final List<String> roomFor;

  /// Null while it can't be done yet, as Save while Saved is still being read.
  final VoidCallback? onPressed;

  /// Whether it's the one main action, filled with the accent.
  final bool filled;
}

/// The glance: [place]'s header and [actions], or while there's no place, its title
/// ("Place not found" if [missing]) and a progress bar.
class PlaceGlance extends StatelessWidget {
  const PlaceGlance({
    super.key,
    required this.place,
    required this.missing,
    required this.now,
    required this.actions,
    required this.onClose,
  });

  /// The place as the card first had it; null until there's one.
  final Place? place;

  /// Whether no place could be found by the card's ID.
  final bool missing;

  /// The moment open-now is for, on the place's wall clock.
  final DateTime now;
  final List<PlaceAction> actions;
  final VoidCallback onClose;

  @override
  Widget build(BuildContext context) {
    final place = this.place;
    final theme = Theme.of(context);
    final cupertino = isCupertinoOf(context);
    final header = Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Expanded(
          child: Padding(
            padding: const EdgeInsets.only(top: 2),
            child: place == null
                ? Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        missing ? 'Place not found' : '',
                        style: theme.textTheme.headlineSmall,
                      ),
                      if (!missing)
                        Padding(
                          padding: const EdgeInsets.only(top: 8),
                          child: cupertino
                              ? const CupertinoActivityIndicator()
                              : const LinearProgressIndicator(),
                        ),
                    ],
                  )
                : _Header(place: place, now: now),
          ),
        ),
        if (place != null)
          if (sharePlaceLink(place) case final link?) _ShareButton(link: link),
        AppCloseButton(onPressed: onClose),
      ],
    );
    return Padding(
      padding: const EdgeInsets.only(top: 4, bottom: 16),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 0, 8, 0),
            child: header,
          ),
          if (place != null) ...[
            const SizedBox(height: 12),
            PlaceActionRow(actions: actions),
          ],
        ],
      ),
    );
  }
}

/// Always in sight, even when the action row scrolls. The iPad popover
/// needs the rectangle of the button that opened it.
class _ShareButton extends StatelessWidget {
  const _ShareButton({required this.link});

  final Uri link;

  @override
  Widget build(BuildContext context) => IconButton(
    tooltip: 'Share place',
    icon: Icon(AppSymbols.of(context).share),
    onPressed: () async {
      final box = context.findRenderObject()! as RenderBox;
      try {
        await SharePlus.instance.share(
          ShareParams(
            uri: link,
            sharePositionOrigin: box.localToGlobal(Offset.zero) & box.size,
          ),
        );
      } on Object {
        if (context.mounted) showToast(context, "Couldn't share this place");
      }
    },
  );
}

/// The title, kind line, where line and open-now line.
class _Header extends StatelessWidget {
  const _Header({required this.place, required this.now});

  final Place place;
  final DateTime now;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final muted = theme.textTheme.bodyMedium?.copyWith(
      color: theme.colorScheme.onSurfaceVariant,
    );
    final where = placeSubtitle(place);
    final status = openNow(context, place.tags, now);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(placeTitle(place), style: theme.textTheme.headlineSmall),
        if (_kindLine(place) case (final kind, final line))
          Padding(
            padding: const EdgeInsets.only(top: 4),
            child: Row(
              children: [
                KindBadge(tags: place.tags, icon: kind.icon),
                const SizedBox(width: 6),
                Expanded(
                  child: Text(
                    line,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: theme.textTheme.bodyMedium,
                  ),
                ),
              ],
            ),
          ),
        if (where != null)
          Padding(
            padding: const EdgeInsets.only(top: 2),
            child: Text(where, style: muted),
          ),
        if (status != null)
          Padding(
            padding: const EdgeInsets.only(top: 2),
            child: Text.rich(
              status,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: theme.textTheme.bodyMedium,
            ),
          ),
      ],
    );
  }

  /// The kind and what its line says: for a named place its kind and cuisine; for
  /// one titled by its kind, who runs it or which way it looks, else that it has no
  /// name. Null for what has no kind (an address, an area).
  static (PlaceKind, String)? _kindLine(Place place) {
    if (place.kind != 'poi') return null;
    final kind = placeKind(place.tags);
    if (kind == null) return null;
    final named = place.name?.isNotEmpty ?? false;
    final line = kindLine(place.tags, named: named);
    return (kind, line ?? (named ? kind.label : 'Unnamed on the map'));
  }
}

/// A place's kind as a small square of its color with its icon, as the pin is drawn.
class KindBadge extends StatelessWidget {
  const KindBadge({
    super.key,
    required this.tags,
    required this.icon,
    this.size = 20,
  });

  final Map<String, String> tags;
  final IconData icon;
  final double size;

  @override
  Widget build(BuildContext context) {
    final brightness = Theme.of(context).brightness;
    final group = kindGroup(tags);
    return Container(
      width: size,
      height: size,
      decoration: BoxDecoration(
        color: group.color(brightness),
        borderRadius: BorderRadius.circular(size * 0.3),
      ),
      alignment: Alignment.center,
      child: Icon(icon, size: size * 0.7, color: group.onColor(brightness)),
    );
  }
}

/// Whether [tags]' place is open at [now], as one line: its state in its color and
/// bold, then when that changes ("Open · until 8 PM"); null if `opening_hours` is
/// missing or can't be read.
TextSpan? openNow(
  BuildContext context,
  Map<String, String> tags,
  DateTime now,
) {
  final hours = PlaceHours.fromTags(tags)?.parsed;
  if (hours == null) return null;
  final status = hours.statusAt(now);
  final (:head, :detail) = statusText(
    status,
    now,
    h24: MediaQuery.alwaysUse24HourFormatOf(context),
  );
  final theme = Theme.of(context);
  final color = switch (status.state) {
    HoursState.open || HoursState.alwaysOpen => liveColor(theme),
    HoursState.closingSoon => warningColors(theme).icon,
    HoursState.closed => theme.colorScheme.error,
  };
  return TextSpan(
    children: [
      TextSpan(
        text: head,
        style: TextStyle(color: color, fontWeight: FontWeight.w600),
      ),
      if (detail != null) TextSpan(text: ' · $detail'),
    ],
  );
}

/// The actions of a place [tags] give, after Directions: Call and Website, when it has
/// a phone number and a website.
List<ContactLink> glanceLinks(Map<String, String> tags) {
  final links = contactLinks(tags);
  return [
    ?links.where((l) => l.kind == LinkKind.phone).firstOrNull,
    ?links.where((l) => l.kind == LinkKind.website).firstOrNull,
  ];
}

/// The glance's actions in a row.
///
/// | Platform | Row                                                                  |
/// |----------|----------------------------------------------------------------------|
/// | iOS      | equal tiles, icon over label, across the card, as Apple's place cards |
/// |          | have, if each gets [_minTile] (scaled with the text); else scrolling |
/// | Others   | labelled buttons at their own widths, scrolling sideways: at large  |
/// |          | display sizes they don't fit, and icons alone wouldn't say what they do |
class PlaceActionRow extends StatelessWidget {
  const PlaceActionRow({super.key, required this.actions});

  final List<PlaceAction> actions;

  /// The narrowest an iOS tile shares the row at, at the default text size.
  static const _minTile = 72.0;
  static const _gap = 8.0;
  static const _inset = 16.0;

  @override
  Widget build(BuildContext context) {
    final buttons = [
      for (final action in actions)
        AppActionButton(
          kind: action.filled ? AppButtonKind.filled : AppButtonKind.tinted,
          icon: action.icon,
          label: action.label,
          roomFor: action.roomFor,
          onPressed: action.onPressed,
        ),
    ];
    Widget scrolling(List<Widget> children) => SingleChildScrollView(
      scrollDirection: Axis.horizontal,
      padding: const EdgeInsets.symmetric(horizontal: _inset),
      child: Row(
        children: [
          for (final (i, child) in children.indexed) ...[
            if (i > 0) const SizedBox(width: _gap),
            child,
          ],
        ],
      ),
    );
    if (!isCupertinoOf(context)) return scrolling(buttons);
    return LayoutBuilder(
      builder: (context, constraints) {
        final tile = MediaQuery.textScalerOf(context).scale(_minTile);
        final room =
            constraints.maxWidth - 2 * _inset - _gap * (buttons.length - 1);
        if (room >= tile * buttons.length) {
          return Padding(
            padding: const EdgeInsets.symmetric(horizontal: _inset),
            child: Row(
              children: [
                for (final (i, button) in buttons.indexed) ...[
                  if (i > 0) const SizedBox(width: _gap),
                  Expanded(child: button),
                ],
              ],
            ),
          );
        }
        return scrolling([
          for (final button in buttons) SizedBox(width: tile, child: button),
        ]);
      },
    );
  }
}

/// The icons of the glance's actions on each platform.
({IconData directions, IconData call, IconData website}) actionIcons(
  bool cupertino,
) => cupertino
    ? (
        directions: CupertinoIcons.arrow_turn_up_right,
        call: CupertinoIcons.phone_fill,
        website: CupertinoIcons.globe,
      )
    : (
        directions: Icons.directions,
        call: Icons.call_outlined,
        website: Icons.language,
      );
