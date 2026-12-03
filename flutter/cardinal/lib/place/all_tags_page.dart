/// "All tags": every OSM tag a place's card was drawn from, as written, over its card.
///
/// Reached from the card's footer (`/place/<id>/tags`, see `placeTagsLocation`). It
/// reads the place from the store as the card does; the card has already asked the
/// geocoder for its fuller copy, and the list follows the store as that arrives.
///
/// | Part     | Material                         | iOS                                   |
/// |----------|----------------------------------|---------------------------------------|
/// | Bar      | a back arrow, then "All tags"    | "‹ Back" at the start, "All tags"     |
/// |          |                                  | centered                              |
/// | Subtitle | the place's title · its element (`node 1695212221`) · its version     |
/// | Tags     | by key, a row each: the key in the accent, the value, both monospace |
/// | Button   | "Open on openstreetmap.org", once the element is known                |
library;

import 'dart:async';

import 'package:cupertino_ui/cupertino_ui.dart' show CupertinoButton;
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../geocoder/address.dart';
import '../routes.dart';
import '../sheet/sheet.dart';
import '../store/store.dart';
import '../ui/adaptive.dart';
import '../ui/symbols.dart';
import 'link_opener.dart';
import 'place_links.dart';

/// Every tag of the place with [id].
class AllTagsPage extends StatefulWidget {
  const AllTagsPage({super.key, required this.id});

  final String id;

  @override
  State<AllTagsPage> createState() => _AllTagsPageState();
}

class _AllTagsPageState extends State<AllTagsPage> {
  Place? _place;
  StreamSubscription<Place?>? _watch;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (_watch == null) {
      final places = StoreScope.of(context).places;
      _place = places.cached(widget.id);
      _watch = places.watch(widget.id).listen((place) {
        if (place != null && place != _place) setState(() => _place = place);
      });
    }
  }

  @override
  void dispose() {
    _watch?.cancel();
    super.dispose();
  }

  void _back() =>
      context.canPop() ? context.pop() : context.go(placeLocation(widget.id));

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final place = _place;
    final element = place == null ? null : osmElementOf(place);
    final muted = theme.textTheme.bodySmall?.copyWith(
      color: theme.colorScheme.onSurfaceVariant,
    );
    final mono = theme.textTheme.bodySmall?.copyWith(
      fontFamily: 'monospace',
      fontFamilyFallback: const ['Menlo', 'Roboto Mono', 'Courier'],
      fontSize: 12,
      height: 1.35,
      letterSpacing: 0,
    );
    return SheetContent(
      anchors: const [SheetAnchor.full()],
      slivers: [
        SliverToBoxAdapter(
          child: PlaceSubpageBar(title: 'All tags', onBack: _back),
        ),
        if (place != null)
          SliverToBoxAdapter(
            // A place has tens of tags, not thousands: built all at once.
            child: Padding(
              padding: const EdgeInsets.fromLTRB(16, 0, 16, 40),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  Padding(
                    padding: const EdgeInsets.only(bottom: 8),
                    child: Text(
                      [
                        placeTitle(place),
                        if (element != null)
                          '${element.type.name} ${element.id}',
                        if (place.version != null) 'version ${place.version}',
                      ].join(' · '),
                      style: muted,
                    ),
                  ),
                  for (final MapEntry(:key, :value) in allTags(place))
                    DecoratedBox(
                      decoration: BoxDecoration(
                        border: Border(
                          top: BorderSide(
                            color: theme.colorScheme.outlineVariant,
                          ),
                        ),
                      ),
                      child: Padding(
                        padding: const EdgeInsets.symmetric(vertical: 5),
                        child: Row(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            SizedBox(
                              width: MediaQuery.textScalerOf(context)
                                  .scale(150),
                              child: SelectableText(
                                key,
                                style: mono?.copyWith(
                                  color: theme.colorScheme.primary,
                                ),
                              ),
                            ),
                            const SizedBox(width: 8),
                            Expanded(child: SelectableText(value, style: mono)),
                          ],
                        ),
                      ),
                    ),
                  if (element != null)
                    Padding(
                      padding: const EdgeInsets.only(top: 16),
                      child: Align(
                        alignment: AlignmentDirectional.centerStart,
                        child: AppButton(
                          kind: AppButtonKind.tinted,
                          icon: Icons.open_in_new,
                          label: 'Open on openstreetmap.org',
                          onPressed: () => openPlaceLink(element.browseUri),
                        ),
                      ),
                    ),
                ],
              ),
            ),
          ),
      ],
    );
  }
}

/// The bar of a page over a place's card ("All tags", "Facts about this place"): back
/// to the card, and the page's [title].
class PlaceSubpageBar extends StatelessWidget {
  const PlaceSubpageBar({super.key, required this.title, required this.onBack});

  final String title;
  final VoidCallback onBack;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    if (!isCupertinoOf(context)) {
      return Padding(
        padding: const EdgeInsetsDirectional.fromSTEB(4, 4, 16, 8),
        child: Row(
          children: [
            IconButton(
              tooltip: 'Back',
              icon: const BackButtonIcon(),
              onPressed: onBack,
            ),
            const SizedBox(width: 4),
            Expanded(
              child: Semantics(
                header: true,
                child: Text(title, style: theme.textTheme.titleLarge),
              ),
            ),
          ],
        ),
      );
    }
    final symbols = AppSymbols.of(context);
    return Padding(
      padding: const EdgeInsets.fromLTRB(4, 0, 4, 8),
      child: Row(
        children: [
          SizedBox(
            width: 96,
            child: Align(
              alignment: AlignmentDirectional.centerStart,
              child: CupertinoButton(
                padding: const EdgeInsets.symmetric(horizontal: 8),
                minimumSize: const Size(44, 44),
                onPressed: onBack,
                child: Row(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Icon(symbols.back, size: 20),
                    const SizedBox(width: 2),
                    const Flexible(
                      child: Text('Back', overflow: TextOverflow.fade),
                    ),
                  ],
                ),
              ),
            ),
          ),
          Expanded(
            child: Semantics(
              header: true,
              child: Text(
                title,
                textAlign: TextAlign.center,
                style: theme.textTheme.titleMedium,
              ),
            ),
          ),
          const SizedBox(width: 96),
        ],
      ),
    );
  }
}
