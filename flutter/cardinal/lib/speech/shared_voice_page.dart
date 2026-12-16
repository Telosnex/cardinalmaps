import 'package:cupertino_ui/cupertino_ui.dart'
    show CupertinoNavigationBar, CupertinoPageScaffold;
import 'package:material_ui/material_ui.dart';

import '../offline/downloads/database.dart' show RegionState;
import '../offline/format.dart';
import '../offline/offline_mode.dart';
import '../offline/offline_scope.dart';
import '../premium/entitlements.dart';
import '../premium/paywall.dart';
import '../premium/purchases.dart';
import '../store/store.dart';
import '../ui/adaptive.dart';
import '../ui/name_dialog.dart';
import 'clone_voice_page.dart' show maxVoiceNameLength;
import 'navigation_voice.dart';
import 'navigation_voice_page.dart';
import 'navigation_voice_samples.dart';
import 'pocket_speaker.dart';
import 'speech_download.dart';
import 'speech_engine.dart';
import 'voice_share.dart';
import 'voice_moderation.dart';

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
  bool _reported = false;
  bool _blocked = false;
  bool get _hidden => _reported || _blocked;
  String? _error;
  String? _installed;
  bool _selected = false;
  late String _sample = nextNavigationVoiceSample();
  bool _played = false;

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
    } on SharingError catch (e) {
      _error = e.message;
    } on Object {
      _error = 'Couldn’t open this voice. Check your link and connection.';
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
    if (_played) setState(() => _sample = nextNavigationVoiceSample());
    await _speaker!.previewSharedVoice(voice, _sample);
    _played = true;
  }

  Future<void> _install() async {
    _stop();
    final voices = SpeechScope.maybeOf(context)!.voices!;
    if (!await unlockPremium(context, PremiumFeature.userVoices) || !mounted) {
      return;
    }
    var useForNavigation = true;
    final name = await showAdaptiveDialog<String>(
      context: context,
      builder: (_) => NameDialog(
        initial: '',
        allowInitial: true,
        title: 'Install voice',
        cupertinoTitle: 'Install Voice',
        action: 'Install',
        maxLength: maxVoiceNameLength,
        belowField: StatefulBuilder(
          builder: (context, update) => MergeSemantics(
            child: Row(
              children: [
                const Expanded(child: Text('Use for English guidance')),
                AppSwitch(
                  value: useForNavigation,
                  onChanged: (value) => update(() => useForNavigation = value),
                ),
              ],
            ),
          ),
        ),
      ),
    );
    if (name == null || !mounted) return;
    final voice = await _load();
    if (voice == null) return;
    try {
      if (!mounted) return;
      final settings = StoreScope.of(context).settings;
      final id = await voices.add(name, voice, source: widget.link);
      _installed = name;
      if (useForNavigation) {
        await settings.set(navigationVoice, userVoice(id));
        _selected = true;
      }
    } on Object {
      // A saved voice must not be installed twice if selection failed.
      _error = _installed == null
          ? 'Couldn’t save this voice. Check your available storage.'
          : 'Couldn’t switch voices. Choose it in Settings under Navigation voice.';
    } finally {
      _speaker!.discard(voice);
    }
  }

  Widget _button(
    String label,
    Future<void> Function() action, {
    IconData? icon,
    bool install = false,
  }) => FilledButton.icon(
    style: FilledButton.styleFrom(
      backgroundColor: install
          ? const Color(0xffbc1828)
          : const Color(0xff261c20),
      foregroundColor: Colors.white,
      minimumSize: const Size(0, 48),
    ),
    icon: icon == null ? null : Icon(icon, size: 22),
    label: Text(label),
    onPressed: _busy ? null : () => _run(action),
  );

  List<Widget> _content(BuildContext context) {
    if (widget.link == null) {
      return const [
        Text(
          'This link is incomplete. Ask for the full link, including the part after #.',
        ),
      ];
    }
    if (_installed case final name?) {
      return [
        Icon(
          Icons.check_circle,
          size: 36,
          color: Theme.of(context).colorScheme.primary,
        ),
        Text(
          _selected
              ? '“\u2068$name\u2069” is selected for English guidance.'
              : '“\u2068$name\u2069” is in My voices.',
        ),
        AppButton(label: 'Done', onPressed: () => Navigator.of(context).pop()),
      ];
    }
    final choices = _choices;
    if (choices == null || (choices.loaded && choices.downloads == null)) {
      return const [Text('Voice previews aren’t available on this device.')];
    }
    if (!choices.loaded) return const [LinearProgressIndicator()];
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
            'Download English speech (Pocket TTS 18M) for a free preview.',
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
        final canInstall = SpeechScope.maybeOf(context)?.voices != null;
        return [
          Text(
            '“$_sample”',
            style: Theme.of(context).textTheme.titleLarge
                ?.copyWith(fontWeight: FontWeight.w600),
          ),
          _button(
            _played ? 'Play another' : 'Play preview',
            _preview,
            icon: Icons.play_arrow,
          ),
          if (canInstall) _button('Install voice', _install, install: true),
          if (canInstall &&
              !PremiumScope.of(context).allows(PremiumFeature.userVoices))
            const Text.rich(
              TextSpan(
                children: [
                  TextSpan(text: 'Install this voice with '),
                  TextSpan(
                    text: 'Cardinal Maps Premium',
                    style: TextStyle(fontWeight: FontWeight.bold),
                  ),
                  TextSpan(text: '.'),
                ],
              ),
            ),
        ];
    }
  }

  Widget _moderationButton(VoiceLink link, {required bool report}) =>
      TextButton(
        onPressed: _busy
            ? null
            : () => _run(() async {
                _stop();
                if (await moderateVoice(context, link, report: report)) {
                  if (report) {
                    _reported = true;
                  } else {
                    _blocked = true;
                  }
                }
              }),
        child: Text(report ? 'Report voice' : 'Block creator'),
      );

  @override
  Widget build(BuildContext context) {
    const title = Text('Shared voice');
    final link = widget.link;
    final body = SafeArea(
      child: SingleChildScrollView(
        padding: const EdgeInsets.all(16),
        child: Center(
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 560),
            child: Card(
              margin: EdgeInsets.zero,
              clipBehavior: Clip.antiAlias,
              shape: RoundedRectangleBorder(
                borderRadius: BorderRadius.circular(24),
              ),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  if (link != null)
                    _DriveHeader(name: _installed ?? 'a friend'),
                  Padding(
                    padding: const EdgeInsets.all(20),
                    child: DefaultTextStyle.merge(
                      textAlign: TextAlign.center,
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.stretch,
                        spacing: 14,
                        children: [
                          if (!_hidden) ..._content(context),
                          if (link != null) ...[
                            if (!_reported)
                              _moderationButton(link, report: true),
                            if (!_blocked &&
                                (!_reported || link.creator != null))
                              _moderationButton(link, report: false),
                            if (_reported)
                              const Text(
                                'Report sent. Link suspended for review.',
                              ),
                            if (_blocked) const Text('Creator blocked.'),
                            const VoiceContact(),
                          ],
                          if (_busy && ModalRoute.isCurrentOf(context) == true)
                            const LinearProgressIndicator(),
                          if (_error case final message?)
                            Semantics(liveRegion: true, child: Text(message)),
                        ],
                      ),
                    ),
                  ),
                ],
              ),
            ),
          ),
        ),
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

/// Match the invitation on cardinal.place, including for a first visit offline.
class _DriveHeader extends StatelessWidget {
  const _DriveHeader({required this.name});
  final String name;

  @override
  Widget build(BuildContext context) {
    final text = Theme.of(context).textTheme;
    return DecoratedBox(
      decoration: const BoxDecoration(
        gradient: LinearGradient(
          begin: Alignment.topCenter,
          end: Alignment.bottomCenter,
          colors: [Color(0xffffebcd), Color(0xffffdfb6)],
        ),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 24, 16, 8),
            child: Text.rich(
              TextSpan(
                text: 'Ride with ',
                children: [
                  TextSpan(
                    text: '\u2068$name\u2069',
                    style: const TextStyle(color: Color(0xffa31425)),
                  ),
                ],
              ),
              textAlign: TextAlign.center,
              style: text.headlineMedium?.copyWith(
                color: const Color(0xff261c20),
                fontWeight: FontWeight.bold,
                letterSpacing: -1,
              ),
            ),
          ),
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 16),
            child: Text(
              'Hear their voice give directions in English. '
              'Other languages use the system voice.',
              textAlign: TextAlign.center,
              style: text.bodyLarge?.copyWith(color: const Color(0xff5f3a30)),
            ),
          ),
          AspectRatio(
            aspectRatio: 640 / 178,
            child: Image.asset(
              'assets/speech/drive.webp',
              excludeFromSemantics: true,
            ),
          ),
        ],
      ),
    );
  }
}
