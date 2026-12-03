/// "Facts about this place": what the place's Wikidata entity says of it, from the
/// curated properties of `wiki_facts.dart`, over its card.
///
/// Reached from the card's facts entry (`/place/<id>/facts`, see
/// `placeFactsLocation`), which shows only once the entity is known and
/// [WikiFacts.populated]: the entity is in the session's cache ([Wikimedia.cached]),
/// and only the labels of the items it names are asked for, in the reader's languages.
/// Opened restored, by its location, it looks the place up again.
///
/// | Part     | Shows                                                                  |
/// |----------|------------------------------------------------------------------------|
/// | Bar      | back to the card, "Facts" ([PlaceSubpageBar])                          |
/// | Subtitle | the place's title · From Wikidata                                      |
/// | Rows     | each property's label, then its values ([factText]): dates in words,   |
/// |          | lengths and areas in the reader's units, items by their labels         |
/// | Button   | "Open on wikidata.org"                                                 |
///
/// | State                         | Rows                                                 |
/// |-------------------------------|------------------------------------------------------|
/// | entity not known yet          | none (a restored page, looking it up)                |
/// | entity known, labels coming   | every row; an item's value a muted bar until then    |
/// | labels in                     | every row with something to say                      |
/// | labels failed, or offline     | the rows that need no labels                         |
/// | no entity (offline, failed)   | "Nothing from Wikidata right now"                    |
library;

import 'dart:async';

import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../geocoder/address.dart';
import '../offline/offline_mode.dart';
import '../routes.dart';
import '../sheet/sheet.dart';
import '../store/store.dart';
import '../ui/adaptive.dart';
import '../units.dart';
import 'all_tags_page.dart' show PlaceSubpageBar;
import 'link_opener.dart';
import 'place_section.dart';
import 'wiki_facts.dart';
import 'wikimedia.dart';

/// What Wikidata says of the place with [id].
class PlaceFactsPage extends StatefulWidget {
  const PlaceFactsPage({super.key, required this.id});

  final String id;

  @override
  State<PlaceFactsPage> createState() => _PlaceFactsPageState();
}

class _PlaceFactsPageState extends State<PlaceFactsPage> {
  /// How long the page waits for each answer.
  static const _patience = Duration(seconds: 12);

  Place? _place;
  StreamSubscription<Place?>? _watch;
  StreamSubscription<UnitSystem>? _watchUnits;
  UnitSystem _units = UnitSystem.locale;

  bool _started = false;
  WikiFacts? _facts;

  /// Whether the entity couldn't be had.
  bool _none = false;

  /// The items' labels, once asked for and answered (or not): null until then.
  Map<String, String>? _labels;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final store = StoreScope.of(context);
    if (_watch == null) {
      _place = store.places.cached(widget.id);
      _watch = store.places.watch(widget.id).listen((place) {
        if (place == null || place == _place) return;
        setState(() => _place = place);
        _start();
      });
      _start();
    }
    _watchUnits ??= store.settings.watch(unitSystem).listen((units) {
      if (units != _units) setState(() => _units = units);
    });
  }

  @override
  void dispose() {
    _watch?.cancel();
    _watchUnits?.cancel();
    super.dispose();
  }

  /// Finds the entity, then the labels its items need, once the place is known.
  Future<void> _start() async {
    final place = _place;
    if (_started || place == null) return;
    _started = true;
    final wikimedia = WikimediaScope.maybeOf(context);
    final mode = OfflineModeScope.maybeRead(context);
    final languages = WidgetsBinding.instance.platformDispatcher.locales;
    final query = WikiQuery.fromTags(place.tags, device: languages);
    final online = mode != null && !await mode.current();
    if (wikimedia == null || query == null) {
      if (mounted) setState(() => _none = true);
      return;
    }
    var facts = wikimedia.cached(query)?.facts;
    if (facts == null && online) {
      try {
        facts = (await wikimedia.about(query).timeout(_patience)).facts;
      } on Object catch (e) {
        debugPrint('facts for ${widget.id}: $e');
      }
    }
    if (!mounted) return;
    setState(() {
      _facts = facts;
      _none = facts == null;
    });
    if (facts == null) return;
    var labels = <String, String>{};
    if (facts.items.isNotEmpty && online) {
      try {
        labels = await wikimedia
            .labels(facts.items, query.languages)
            .timeout(_patience);
      } on Object catch (e) {
        debugPrint('labels for ${widget.id}: $e');
      }
    }
    if (mounted) setState(() => _labels = labels);
  }

  void _back() =>
      context.canPop() ? context.pop() : context.go(placeLocation(widget.id));

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final place = _place;
    final facts = _facts;
    final muted = theme.textTheme.bodySmall?.copyWith(
      color: theme.colorScheme.onSurfaceVariant,
    );
    final units = _units.onDevice;
    final rows = <Widget>[
      if (facts != null)
        for (final fact in facts.facts)
          if (_labels == null && fact.values.any((v) => v is WikiItem))
            _FactRow(label: fact.property.label, value: null)
          else if (factText(fact, units: units, labels: _labels ?? const {})
              case final text?)
            _FactRow(
              label: fact.property.label,
              value: text,
              onTap: switch (fact.values.first) {
                WikiUrl(:final uri) => () => openPlaceLink(uri),
                _ => null,
              },
            ),
    ];
    return SheetContent(
      anchors: const [SheetAnchor.full()],
      slivers: [
        SliverToBoxAdapter(
          child: PlaceSubpageBar(title: 'Facts', onBack: _back),
        ),
        SliverToBoxAdapter(
          child: Padding(
            padding: const EdgeInsets.fromLTRB(16, 0, 16, 40),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                if (place != null)
                  Text('${placeTitle(place)} · From Wikidata', style: muted),
                if (_none)
                  Padding(
                    padding: const EdgeInsets.only(top: 16),
                    child: Text(
                      'Nothing from Wikidata right now',
                      style: theme.textTheme.bodyMedium,
                    ),
                  ),
                if (rows.isNotEmpty)
                  PlaceSection(
                    key: const ValueKey('facts'),
                    padded: false,
                    first: true,
                    child: PlaceRows(children: rows),
                  ),
                if (facts != null)
                  Padding(
                    padding: const EdgeInsets.only(top: 16),
                    child: Align(
                      alignment: AlignmentDirectional.centerStart,
                      child: AppButton(
                        kind: AppButtonKind.tinted,
                        icon: Icons.open_in_new,
                        label: 'Open on wikidata.org',
                        onPressed: () => openPlaceLink(facts.uri),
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

/// A fact's row: its label at the start, its value at the end, as [PlaceKeyValue]
/// lays them out; while [value] is null, a muted bar where it will be. A website's
/// opens it.
class _FactRow extends StatelessWidget {
  const _FactRow({required this.label, required this.value, this.onTap});

  final String label;
  final String? value;
  final VoidCallback? onTap;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final style = theme.textTheme.bodyMedium;
    final scaler = MediaQuery.textScalerOf(context);
    final row = Padding(
      padding: EdgeInsets.symmetric(vertical: isCupertinoOf(context) ? 10 : 5),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            label,
            style: style?.copyWith(color: theme.colorScheme.onSurfaceVariant),
          ),
          const SizedBox(width: 16),
          Expanded(
            child: value == null
                ? Align(
                    alignment: AlignmentDirectional.centerEnd,
                    child: ExcludeSemantics(
                      child: Container(
                        key: const ValueKey('fact skeleton'),
                        width: scaler.scale(96),
                        height: scaler.scale((style?.fontSize ?? 14) * 0.75),
                        margin: EdgeInsets.symmetric(
                          vertical: scaler.scale((style?.fontSize ?? 14) * 0.2),
                        ),
                        decoration: BoxDecoration(
                          color: theme.colorScheme.onSurface.withValues(
                            alpha: 0.07,
                          ),
                          borderRadius: BorderRadius.circular(4),
                        ),
                      ),
                    ),
                  )
                : Text(
                    value!,
                    textAlign: TextAlign.end,
                    style: onTap == null
                        ? style
                        : style?.copyWith(color: theme.colorScheme.primary),
                  ),
          ),
        ],
      ),
    );
    if (onTap == null) return row;
    return Semantics(
      link: true,
      child: InkWell(onTap: onTap, child: row),
    );
  }
}
