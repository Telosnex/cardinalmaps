import 'package:cupertino_ui/cupertino_ui.dart'
    show CupertinoNavigationBar, CupertinoPageScaffold;
import 'package:material_ui/material_ui.dart';

import '../offline/downloads/database.dart' show RegionState;
import '../offline/format.dart';
import '../offline/offline_mode.dart';
import '../offline/offline_scope.dart';
import '../premium/paywall.dart';
import '../premium/purchases.dart';
import '../store/store.dart';
import '../ui/adaptive.dart';
import '../ui/name_dialog.dart';
import 'clone_voice_page.dart' show maxVoiceNameLength;
import 'navigation_voice_page.dart';
import 'pocket_speaker.dart';
import 'speech_download.dart';
import 'speech_engine.dart';
import 'voice_share.dart';

/// Opened as a transient route. The link never enters router restoration.
class SharedVoicePage extends StatefulWidget {
  const SharedVoicePage({super.key, required this.link});
  final VoiceLink? link;

  @override
  State<SharedVoicePage> createState() => _SharedVoicePageState();
}

class _SharedVoicePageState extends State<SharedVoicePage> {
  VoiceChoices? _choices;
  SharedVoiceSpeaker? _speaker;
  SpeechVoice? _playing;
  bool _busy = false;
  String? _error;
  String? _installed;

  @override
  void initState() {
    super.initState();
    final Object? speaker = SpeechScope.maybeOf(context)?.cloning;
    if (widget.link == null || speaker is! SharedVoiceSpeaker) return;
    _speaker = speaker;
    _choices = VoiceChoices(
      settings: StoreScope.of(context).settings,
      downloads:
          context.getInheritedWidgetOfExactType<OfflineScope>()?.downloads ??
          Future.value(),
      voices: null,
    )..addListener(_changed);
  }

  void _changed() => setState(() {});

  void _stop() {
    if (_playing case final voice?) _speaker!.discard(voice);
    _playing = null;
  }

  @override
  void dispose() {
    _stop();
    _choices?.dispose();
    super.dispose();
  }

  Future<void> _run(Future<void> Function() action) async {
    if (_busy) return;
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      await action();
    } on Object {
      _error = 'Couldn’t open this voice. Check your connection and the full link, then try again.';
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _download() async {
    final downloads = _choices!.downloads!;
    final region = _choices!.region;
    final mode = OfflineModeScope.maybeRead(context);
    final settings = StoreScope.of(context).settings;
    if (await mode?.current() ?? false) return;
    if (region != null) return downloads.retry(region.id);
    final plan = await downloads.planSpeech('eng');
    if (plan == null) {
      _error = 'English speech is currently unavailable.';
      return;
    }
    if (!mounted) return;
    final confirmed = await showAppSheet<bool>(
      context: context,
      builder: (_) => SpeechDownloadSheet(plan: plan),
    );
    if (confirmed != true || !mounted || (await mode?.current() ?? false)) {
      return;
    }
    await startSpeechDownload(settings, downloads, plan);
  }

  // Reopen with the current engine each time in case quality changed.
  // Only installation saves a copy to My voices.
  Future<SpeechVoice?> _load() async {
    final mode = OfflineModeScope.maybeRead(context);
    final link = widget.link!;
    if (!link.downloaded && (await mode?.current() ?? false)) return null;
    if (!mounted) return null;
    return link.withFile<SpeechVoice?>((path) async {
      if (!mounted) return null;
      if (tripUnderWay(context)) {
        _error = 'Try this voice after your trip.';
        return null;
      }
      if (_speaker case final PocketSpeaker speaker
          when speaker.enhancedVoices.busy) {
        _error = 'Try again once the voice speed check finishes.';
        return null;
      }
      return _speaker!.loadSharedVoice(path);
    });
  }

  Future<void> _preview() async {
    _stop();
    final voice = await _load();
    if (voice == null) return;
    if (!mounted || tripUnderWay(context)) {
      _speaker!.discard(voice);
      return;
    }
    _playing = voice;
    await _speaker!.previewSharedVoice(voice);
  }

  Future<void> _install() async {
    _stop();
    final voices = SpeechScope.maybeOf(context)!.voices!;
    if (!await unlockPremium(context, PremiumFeature.userVoices) || !mounted) {
      return;
    }
    final name = await showAdaptiveDialog<String>(
      context: context,
      builder: (_) => NameDialog(
        initial: widget.link?.name ?? '',
        allowInitial: true,
        title: 'Name this voice',
        cupertinoTitle: 'Name This Voice',
        action: 'Install',
        maxLength: maxVoiceNameLength,
      ),
    );
    if (name == null || !mounted) return;
    final voice = await _load();
    if (voice == null) return;
    try {
      if (!mounted) return;
      try {
        await voices.add(name, voice);
        _installed = name;
      } on Object {
        _error = 'Couldn’t save this voice. Check your available storage and try again.';
      }
    } finally {
      _speaker!.discard(voice);
    }
  }

  Widget _button(
    String label,
    Future<void> Function() action, {
    bool secondary = false,
  }) => AppButton(
    label: label,
    kind: secondary ? AppButtonKind.tinted : AppButtonKind.filled,
    onPressed: _busy ? null : () => _run(action),
  );

  List<Widget> _content(BuildContext context) {
    if (widget.link == null) {
      return const [
        Text(
          'This link is incomplete. Ask for the full voice link, including the part after #.',
        ),
      ];
    }
    final choices = _choices;
    if (choices == null || (choices.loaded && choices.downloads == null)) {
      return const [Text('Voice previews aren’t available on this device.')];
    }
    if (!choices.loaded) return const [LinearProgressIndicator()];
    if (_installed case final name?) {
      return [
        Text(
          '“$name” is installed. Select it in Settings under Navigation voice.',
        ),
      ];
    }
    final offline = OfflineModeScope.maybeOf(context)?.value ?? false;
    final region = choices.region;
    if (offline &&
        (!widget.link!.downloaded || region?.state != RegionState.ready)) {
      return const [Text('Turn off offline mode to open this voice.')];
    }
    switch (region?.state) {
      case null:
        return [
          const Text(
            'Download the Pocket TTS 18M English model to preview and install this voice.',
          ),
          _button('Get English speech', _download),
        ];
      case RegionState.failed:
        return [
          const Text('The speech download failed.'),
          _button('Retry download', _download),
        ];
      case RegionState.deleting:
        return const [Text('Removing speech data…')];
      case RegionState.planned ||
          RegionState.downloading ||
          RegionState.installing:
        return [
          Text(
            region!.state == RegionState.installing
                ? 'Installing speech data…'
                : 'Downloading speech · ${formatBytes(region.bytesDone)} of ${formatBytes(region.bytesTotal)}',
          ),
          LinearProgressIndicator(
            value: region.bytesTotal > 0
                ? region.bytesDone / region.bytesTotal
                : null,
          ),
        ];
      case RegionState.ready:
        if (choices.files == null) {
          return [
            const Text('Couldn’t read the speech data on this device.'),
            AppButton(label: 'Try again', onPressed: choices.retryFiles),
          ];
        }
        if (choices.files?.language != 'eng') {
          return const [
            Text(
              'English speech data is unavailable. Check your offline downloads.',
            ),
          ];
        }
        return [
          const Text(
            'Listen to a sample direction. Each preview plays a different one.',
          ),
          _button('Preview voice', _preview),
          if (SpeechScope.maybeOf(context)?.voices != null)
            _button('Install voice', _install, secondary: true),
        ];
    }
  }

  @override
  Widget build(BuildContext context) {
    const title = Text('Shared voice');
    final body = SafeArea(
      child: ListView(
        padding: const EdgeInsets.all(24),
        children: [
          Text(
            'Voice preview and installation',
            style: Theme.of(context).textTheme.headlineSmall,
          ),
          if (widget.link?.name case final name?)
            Padding(
              padding: const EdgeInsets.only(top: 12),
              child: Text('Shared as “\u2068$name\u2069”'),
            ),
          for (final child in _content(context))
            Padding(padding: const EdgeInsets.only(top: 16), child: child),
          if (_busy && ModalRoute.isCurrentOf(context) == true)
            const Padding(
              padding: EdgeInsets.only(top: 16),
              child: LinearProgressIndicator(),
            ),
          if (_error case final message?)
            Semantics(liveRegion: true, child: Text(message)),
        ],
      ),
    );
    if (isCupertinoOf(context)) {
      return CupertinoPageScaffold(
        navigationBar: const CupertinoNavigationBar(middle: title),
        child: Material(type: MaterialType.transparency, child: body),
      );
    }
    return Scaffold(
      appBar: AppBar(title: title),
      body: body,
    );
  }
}
