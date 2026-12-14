import 'package:cupertino_ui/cupertino_ui.dart'
    show CupertinoAlertDialog, CupertinoDialogAction, CupertinoTextField;
import 'package:flutter/services.dart' show LengthLimitingTextInputFormatter;
import 'package:material_ui/material_ui.dart';

import 'adaptive.dart';

/// Asks for a name in the platform's small dialog, as a new list's or a voice's: a
/// field holding [initial], selected, then Cancel and [action]. [action] is disabled
/// while the name, trimmed, is empty or still [initial] unless [allowInitial]. Returns the name, trimmed, or
/// null if cancelled. Show it with `showAdaptiveDialog`.
class NameDialog extends StatefulWidget {
  const NameDialog({
    super.key,
    required this.title,
    required this.cupertinoTitle,
    required this.action,
    this.initial = '',
    this.allowInitial = false,
    this.maxLength,
    this.belowField,
  });

  /// The title on Android, in sentence case ("New list").
  final String title;

  /// The title on iOS, in title case ("New List").
  final String cupertinoTitle;

  /// What the button that takes the name says ("Create", "Save").
  final String action;

  /// The name the field starts with.
  final String initial;

  /// A suggested name may be accepted unchanged.
  final bool allowInitial;

  /// The most characters the name may have, cut as it's typed; no limit if null.
  final int? maxLength;

  /// An optional setting to confirm along with the name.
  final Widget? belowField;

  @override
  State<NameDialog> createState() => _NameDialogState();
}

class _NameDialogState extends State<NameDialog> {
  late final _name = TextEditingController(text: widget.initial)
    ..selection = TextSelection(
      baseOffset: 0,
      extentOffset: widget.initial.length,
    );

  @override
  void dispose() {
    _name.dispose();
    super.dispose();
  }

  bool get _ready {
    final name = _name.text.trim();
    return name.isNotEmpty &&
        (widget.allowInitial || name != widget.initial.trim());
  }

  void _done() {
    if (_ready) Navigator.of(context).pop(_name.text.trim());
  }

  Widget _content(Widget field) {
    final option = widget.belowField;
    if (option == null) return field;
    return Column(
      mainAxisSize: MainAxisSize.min,
      children: [field, const SizedBox(height: 12), option],
    );
  }

  @override
  Widget build(BuildContext context) {
    final maxLength = widget.maxLength;
    final formatters = [
      if (maxLength != null) LengthLimitingTextInputFormatter(maxLength),
    ];
    if (isCupertinoOf(context)) {
      return CupertinoAlertDialog(
        title: Text(widget.cupertinoTitle),
        content: Padding(
          padding: const EdgeInsets.only(top: 12),
          child: _content(
            CupertinoTextField(
              controller: _name,
              autofocus: true,
              placeholder: 'Name',
              textCapitalization: TextCapitalization.sentences,
              inputFormatters: formatters,
              onSubmitted: (_) => _done(),
            ),
          ),
        ),
        actions: [
          CupertinoDialogAction(
            onPressed: () => Navigator.of(context).pop(),
            child: const Text('Cancel'),
          ),
          ListenableBuilder(
            listenable: _name,
            builder: (context, _) => CupertinoDialogAction(
              isDefaultAction: true,
              onPressed: _ready ? _done : null,
              child: Text(widget.action),
            ),
          ),
        ],
      );
    }
    return AlertDialog(
      title: Text(widget.title),
      scrollable: widget.belowField != null,
      content: _content(
        TextField(
          controller: _name,
          autofocus: true,
          textCapitalization: TextCapitalization.sentences,
          inputFormatters: formatters,
          decoration: const InputDecoration(labelText: 'Name'),
          onSubmitted: (_) => _done(),
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.of(context).pop(),
          child: const Text('Cancel'),
        ),
        ListenableBuilder(
          listenable: _name,
          builder: (context, _) => TextButton(
            onPressed: _ready ? _done : null,
            child: Text(widget.action),
          ),
        ),
      ],
    );
  }
}
