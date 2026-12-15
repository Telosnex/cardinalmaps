import 'package:material_ui/material_ui.dart';
import 'package:url_launcher/url_launcher.dart';

import '../offline/offline_mode.dart';
import '../ui/adaptive.dart';
import '../ui/toast.dart';
import 'voice_share.dart';

class VoiceContact extends StatelessWidget {
  const VoiceContact({super.key});

  @override
  Widget build(BuildContext context) => TextButton(
    onPressed: () => launchUrl(Uri.parse('mailto:$voiceContact')),
    child: const Text(voiceContact),
  );
}

const _reasons = {
  'consent': 'Shared without my permission',
  'impersonation': 'Impersonation or harassment',
  'offensive': 'Offensive content',
  'other': 'Other',
};

typedef _Report = ({String reason, String details});

Future<_Report?> _reportForm(BuildContext context) {
  var reason = 'consent';
  var details = '';
  return showDialog<_Report>(
    context: context,
    builder: (context) => AlertDialog(
      title: const Text('Report voice'),
      scrollable: true,
      content: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          const Text(
            'This suspends the link for review. Cardinal receives the voice key so moderators can hear it. Your installation signs the report with its voice sharing identity.',
          ),
          DropdownButtonFormField<String>(
            initialValue: reason,
            isExpanded: true,
            decoration: const InputDecoration(labelText: 'Reason'),
            items: [
              for (final item in _reasons.entries)
                DropdownMenuItem(value: item.key, child: Text(item.value)),
            ],
            onChanged: (value) => reason = value ?? reason,
          ),
          TextField(
            minLines: 2,
            maxLines: 4,
            maxLength: 1000,
            decoration: const InputDecoration(
              labelText: 'Additional information (optional)',
              hintText: 'Only moderators see this.',
            ),
            onChanged: (text) => details = text,
          ),
        ],
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.pop(context),
          child: const Text('Cancel'),
        ),
        FilledButton(
          onPressed: () =>
              Navigator.pop(context, (reason: reason, details: details)),
          child: const Text('Send report and key'),
        ),
      ],
    ),
  );
}

Future<bool> moderateVoice(
  BuildContext context,
  VoiceLink link, {
  required bool report,
}) async {
  final mode = OfflineModeScope.maybeRead(context);
  _Report? submission;
  if (report) {
    submission = await _reportForm(context);
    if (submission == null) return false;
  } else if (await showAppDialog<bool>(
        context: context,
        title: 'Block creator?',
        message: 'This stops other links from this creator opening on this device. Installed voices can be deleted separately.',
        actions: const [
          AppDialogAction(label: 'Cancel', value: false),
          AppDialogAction(label: 'Block creator', value: true),
        ],
      ) !=
      true) {
    return false;
  }
  if (!context.mounted) return false;
  try {
    if ((report || link.creator == null) && (await mode?.current() ?? false)) {
      throw const SharingError('Turn off offline mode to continue.');
    }
    final service = VoiceSharing.instance;
    if (submission != null) {
      await service.report(
        link,
        submission.reason,
        details: submission.details,
      );
    } else {
      await service.block(link);
    }
    if (context.mounted) {
      showToast(
        context,
        report ? 'Report sent. Link suspended for review.' : 'Creator blocked.',
      );
    }
    return true;
  } on Object catch (error) {
    if (context.mounted) {
      showToast(
        context,
        error is SharingError
            ? error.message
            : 'Couldn’t complete this action. Contact $voiceContact.',
      );
    }
    return false;
  }
}

class SharedLinksPage extends StatefulWidget {
  const SharedLinksPage({super.key, this.service});
  final VoiceSharing? service;

  @override
  State<SharedLinksPage> createState() => _SharedLinksPageState();
}

class _SharedLinksPageState extends State<SharedLinksPage> {
  VoiceSharing get _service => widget.service ?? VoiceSharing.instance;
  List<SharedLink> _links = [];
  final _selected = <String>{};
  VoiceInbox? _inbox;
  bool _busy = false;
  String? _error;

  @override
  void initState() {
    super.initState();
    _refresh();
  }

  Future<void> _refresh({List<String>? delete}) async {
    if (_busy) return;
    final mode = OfflineModeScope.maybeRead(context);
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      if (delete != null) {
        if (await mode?.current() ?? false) {
          throw const SharingError('Turn off offline mode to delete links.');
        }
        try {
          await _service.deleteLinks(delete);
        } finally {
          _links = await _service.links();
          _selected.retainAll(_links.map((item) => item.id));
        }
      } else {
        _links = await _service.links();
      }
      if (await _service.hasIdentity()) {
        if (await mode?.current() ?? false) {
          throw const SharingError('Turn off offline mode to check notices.');
        }
        _inbox = await _service.inbox();
      }
    } on Object catch (error) {
      _error = error is SharingError
          ? error.message
          : delete != null && _selected.isNotEmpty
          ? 'Some links couldn’t be deleted. Try again.'
          : 'Couldn’t refresh links and notices. Try again.';
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _delete() async {
    final ids = _selected.toList();
    if (await showAppDialog<bool>(
              context: context,
              title: ids.length == 1
                  ? 'Delete link?'
                  : 'Delete ${ids.length} links?',
              message: 'These links will stop working for everyone. Saved copies and reports awaiting review will remain.',
              actions: const [
                AppDialogAction(label: 'Cancel', value: false),
                AppDialogAction(
                  label: 'Delete',
                  value: true,
                  isDestructive: true,
                ),
              ],
            ) ==
            true &&
        mounted) {
      await _refresh(delete: ids);
    }
  }

  String _date(DateTime date) =>
      '${MaterialLocalizations.of(context).formatMediumDate(date)} · ${TimeOfDay.fromDateTime(date).format(context)}';

  @override
  Widget build(BuildContext context) {
    final all = _selected.length == _links.length;
    return Scaffold(
      appBar: AppBar(
        title: const Text('My shared links'),
        actions: [
          IconButton(
            onPressed: _busy ? null : () => _refresh(),
            tooltip: 'Refresh',
            icon: const Icon(Icons.refresh),
          ),
        ],
      ),
      body: SafeArea(
        child: ListView(
          padding: const EdgeInsets.all(16),
          children: [
            if (_busy) const LinearProgressIndicator(),
            if (_error case final message?) Text(message),
            Text(
              'Moderation notices',
              style: Theme.of(context).textTheme.titleMedium,
            ),
            if (_inbox?.banned ?? false)
              const Text(
                'Voice sharing is suspended for this installation. Contact us to appeal.',
              ),
            if (!_busy && _error == null && (_inbox?.notices.isEmpty ?? true))
              const Text('No notices'),
            for (final notice in _inbox?.notices ?? <VoiceNotice>[])
              ListTile(
                title: Text(notice.message),
                subtitle: Text(
                  [
                    switch (notice.kind) {
                      'suspended' => 'Under review',
                      'dismiss' => 'Report dismissed',
                      'remove' => 'Link removed',
                      'warn' => 'Warning',
                      'ban' => 'Sharing suspended',
                      'unban' => 'Sharing restored',
                      _ => 'Update',
                    },
                    if (notice.id case final id?) id.substring(0, 8),
                    _date(notice.date),
                  ].join(' · '),
                ),
              ),
            const VoiceContact(),
            const Divider(),
            Text(
              'Links created here',
              style: Theme.of(context).textTheme.titleMedium,
            ),
            const Text(
              'Deleting a voice from your phone leaves its links active. Delete links here before clearing app data.',
            ),
            if (_links.isNotEmpty)
              Wrap(
                alignment: WrapAlignment.spaceBetween,
                children: [
                  TextButton(
                    onPressed: _busy
                        ? null
                        : () => setState(() {
                            if (all) {
                              _selected.clear();
                            } else {
                              _selected.addAll(_links.map((l) => l.id));
                            }
                          }),
                    child: Text(all ? 'Deselect all' : 'Select all'),
                  ),
                  TextButton(
                    onPressed: _busy || _selected.isEmpty ? null : _delete,
                    child: Text('Delete selected (${_selected.length})'),
                  ),
                ],
              ),
            for (final link in _links)
              CheckboxListTile(
                title: Text(link.name),
                subtitle: Text(
                  '${link.id.substring(0, 8)} · ${_date(link.date)}',
                ),
                value: _selected.contains(link.id),
                onChanged: _busy
                    ? null
                    : (checked) => setState(() {
                        if (checked == true) {
                          _selected.add(link.id);
                        } else {
                          _selected.remove(link.id);
                        }
                      }),
              ),
            if (!_busy && _links.isEmpty)
              const Text('No shared links on this device.'),
          ],
        ),
      ),
    );
  }
}
