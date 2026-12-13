import 'package:cupertino_ui/cupertino_ui.dart'
    show CupertinoButton, CupertinoTextField;
import 'package:material_ui/material_ui.dart';

import '../geocoder/address.dart';
import '../store/store.dart';
import '../ui/adaptive.dart';
import 'destination_picker.dart';
import 'emoji.dart';
import 'saved_names.dart';

/// Emoji offered without opening the keyboard: what places on a map tend to be.
const commonEmoji = [
  '🏠', '💼', '⭐', '❤️', '☕', '🍕', '🍺', '🌲', //
  '⛰️', '🏕️', '🏖️', '🏛️', '🛒', '⛽', '🍦', '🍣', //
];

typedef ItemEdit = ({
  String name,
  String note,
  String? emoji,
  int? list,
  bool remove,
});

/// The place card supplies [destinations] for a single saved copy. In Saved
/// Places, Move and Delete are separate actions.
Future<ItemEdit?> showEditItem(
  BuildContext context,
  SavedItem item, {
  SavedTree? destinations,
}) {
  final form = _EditItemDialog(item: item, destinations: destinations);
  return isCupertinoOf(context)
      ? showAppSheet<ItemEdit>(context: context, builder: (_) => form)
      : showDialog<ItemEdit>(context: context, builder: (_) => form);
}

class _EditItemDialog extends StatefulWidget {
  const _EditItemDialog({required this.item, this.destinations});

  final SavedItem item;
  final SavedTree? destinations;

  @override
  State<_EditItemDialog> createState() => _EditItemDialogState();
}

class _EditItemDialogState extends State<_EditItemDialog> {
  late final _name = TextEditingController(
    text: switch (widget.item) {
      SavedList(:final name) => name,
      SavedPlace(:final customName) => customName,
    },
  );
  late final _note = TextEditingController(text: widget.item.note);
  late String? _emoji = switch (widget.item) {
    SavedList() => null,
    SavedPlace(:final emoji) => emoji,
  };
  late int? _list = widget.item.parent;
  late SavedTree? _tree = widget.destinations;

  String get _title => widget.item is SavedList ? 'Edit list' : 'Edit place';
  String? get _hint => switch (widget.item) {
    SavedList() => null,
    SavedPlace(:final place) => placeTitle(place),
  };

  /// Shows the emoji if the grid doesn't.
  late final _typed = TextEditingController(
    text: commonEmoji.contains(_emoji) ? '' : _emoji,
  );

  @override
  void dispose() {
    _name.dispose();
    _note.dispose();
    _typed.dispose();
    super.dispose();
  }

  void _pick(String? emoji) {
    _typed.clear();
    setState(() => _emoji = emoji);
  }

  /// Only an emoji counts: the last one typed. Emptying the field takes its emoji away.
  void _typing(String text) {
    final emoji = lastEmoji(text);
    final kept = emoji ?? '';
    if (text != kept) {
      _typed.value = TextEditingValue(
        text: kept,
        selection: TextSelection.collapsed(offset: kept.length),
      );
    }
    if (emoji != null || !commonEmoji.contains(_emoji)) {
      setState(() => _emoji = emoji);
    }
  }

  /// The emoji: a grid of the common ones, and a field for any other. On iOS it goes
  /// in a section of its own, which [cupertino] says, headed there by the section.
  Widget _emojiField(BuildContext context, {bool cupertino = false}) {
    final scheme = Theme.of(context).colorScheme;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        if (!cupertino) ...[
          const SizedBox(height: 16),
          Text('Emoji', style: Theme.of(context).textTheme.labelLarge),
          const SizedBox(height: 4),
        ],
        Wrap(
          children: [
            for (final emoji in commonEmoji)
              InkWell(
                borderRadius: BorderRadius.circular(8),
                onTap: () => _pick(emoji),
                child: Container(
                  width: 36,
                  height: 36,
                  alignment: Alignment.center,
                  decoration: BoxDecoration(
                    borderRadius: BorderRadius.circular(8),
                    color: _emoji == emoji
                        ? (cupertino
                              ? scheme.primary.withValues(alpha: 0.15)
                              : scheme.secondaryContainer)
                        : null,
                  ),
                  child: Text(emoji, style: const TextStyle(fontSize: 20)),
                ),
              ),
          ],
        ),
        Row(
          children: [
            Expanded(
              child: cupertino
                  ? CupertinoTextField(
                      controller: _typed,
                      onChanged: _typing,
                      placeholder: 'Any emoji',
                    )
                  : TextField(
                      controller: _typed,
                      onChanged: _typing,
                      decoration: const InputDecoration(
                        labelText: 'Any emoji',
                        isDense: true,
                      ),
                    ),
            ),
            if (cupertino)
              CupertinoButton(
                onPressed: _emoji == null ? null : () => _pick(null),
                child: const Text('None'),
              )
            else
              TextButton(
                onPressed: _emoji == null ? null : () => _pick(null),
                child: const Text('None'),
              ),
          ],
        ),
      ],
    );
  }

  /// Whether what's entered can be saved: a name, unless a blank one is allowed.
  bool get _canSave => _hint != null || _name.text.trim().isNotEmpty;

  void _save({bool remove = false}) => Navigator.of(context).pop((
    name: _name.text,
    note: _note.text,
    emoji: _emoji,
    list: _list,
    remove: remove,
  ));

  Future<void> _chooseList() async {
    FocusScope.of(context).unfocus();
    final picked = await showListPicker(context, _list);
    if (picked == null || !mounted) return;
    setState(() {
      _tree = picked.tree;
      _list = picked.list;
    });
  }

  Widget _destination(SavedTree tree) => AppListTile(
    padding: isCupertinoOf(context) ? null : EdgeInsets.zero,
    title: const Text('Saved in'),
    subtitle: Text(
      locationPath(tree, _list),
      maxLines: 2,
      overflow: TextOverflow.ellipsis,
    ),
    chevron: true,
    onTap: _chooseList,
  );

  Widget _remove(BuildContext context) {
    final label = Text(
      'Remove from Saved',
      style: TextStyle(color: Theme.of(context).colorScheme.error),
    );
    return isCupertinoOf(context)
        ? CupertinoButton(onPressed: () => _save(remove: true), child: label)
        : TextButton(onPressed: () => _save(remove: true), child: label);
  }

  /// iOS's form sheet: the fields grouped, Cancel and Save in the bar at the top.
  Widget _cupertinoForm(BuildContext context) {
    Widget field(Widget child) => Padding(
      padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 12),
      child: child,
    );
    return Padding(
      padding: EdgeInsets.only(bottom: MediaQuery.viewInsetsOf(context).bottom),
      child: SafeArea(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            ListenableBuilder(
              listenable: _name,
              builder: (context, _) => AppSheetBar(
                title: _title,
                onCancel: () => Navigator.of(context).pop(),
                done: 'Save',
                onDone: _canSave ? _save : null,
              ),
            ),
            Flexible(
              child: SingleChildScrollView(
                child: Column(
                  children: [
                    AppListSection(
                      children: [
                        field(
                          CupertinoTextField.borderless(
                            controller: _name,
                            autofocus: _tree == null,
                            padding: EdgeInsets.zero,
                            placeholder: _hint ?? 'Name',
                          ),
                        ),
                        field(
                          CupertinoTextField.borderless(
                            controller: _note,
                            padding: EdgeInsets.zero,
                            placeholder: 'Note',
                            maxLines: null,
                          ),
                        ),
                      ],
                    ),
                    if (_tree case final tree?)
                      AppListSection(children: [_destination(tree)]),
                    if (widget.item is SavedPlace)
                      AppListSection(
                        header: 'Emoji',
                        children: [
                          field(_emojiField(context, cupertino: true)),
                        ],
                      ),
                    if (_tree != null) _remove(context),
                  ],
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    if (isCupertinoOf(context)) return _cupertinoForm(context);
    return AlertDialog(
      scrollable: true,
      title: Text(_title),
      content: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          TextField(
            controller: _name,
            autofocus: _tree == null,
            decoration: InputDecoration(
              labelText: 'Name',
              hintText: _hint,
              floatingLabelBehavior: _tree == null
                  ? null
                  : FloatingLabelBehavior.always,
            ),
          ),
          TextField(
            controller: _note,
            decoration: const InputDecoration(labelText: 'Note'),
            maxLines: null,
          ),
          if (_tree case final tree?) _destination(tree),
          if (widget.item is SavedPlace) _emojiField(context),
          if (_tree != null) _remove(context),
        ],
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.of(context).pop(),
          child: const Text('Cancel'),
        ),
        ListenableBuilder(
          listenable: _name,
          builder: (context, _) => TextButton(
            onPressed: _canSave ? _save : null,
            child: const Text('Save'),
          ),
        ),
      ],
    );
  }
}
