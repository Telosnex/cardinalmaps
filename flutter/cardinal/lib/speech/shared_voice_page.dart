import 'dart:async';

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
  bool _preparing = false;
  String? _unavailable;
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

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final mode = OfflineModeScope.maybeOf(context);
    if (_speaker != null &&
        !_hidden &&
        _unavailable == null &&
        !widget.link!.downloaded &&
        ModalRoute.isCurrentOf(context) != false) {
      unawaited(_prepare(mode));
    }
  }

  // Start with the small voice, independently of the English speech download.
  // Keep reporting and blocking available even while the request is pending.
  Future<void> _prepare(OfflineMode? mode) async {
    if (_preparing || (mode != null && mode.value != false)) return;
    setState(() {
      _preparing = true;
      _unavailable = null;
    });
    try {
      await widget.link!.prepare();
    } on Object catch (error) {
      _unavailable = error is SharingError
          ? error.message
          : 'Couldn’t open this voice. Check your link and connection.';
    } finally {
      if (mounted) setState(() => _preparing = false);
    }
  }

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
      _unavailable = e.message;
    } on SpeechError catch (e) {
      if (e.kind == SpeechErrorKind.invalidVoice) {
        _unavailable = 'This voice can’t be used with English speech.';
      } else {
        _error = 'Couldn’t load the voice. Try again.';
      }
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

  bool _canUseVoice() {
    if (!mounted ||
        ModalRoute.isCurrentOf(context) != true ||
        _choices?.files?.language != 'eng' ||
        !widget.link!.downloaded ||
        _unavailable != null) {
      return false;
    }
    if (tripUnderWay(context)) {
      _error = 'Try this voice after your trip.';
      return false;
    }
    if (_speaker case final PocketSpeaker speaker
        when speaker.enhancedVoices.busy) {
      _error = 'Try again once the voice speed check finishes.';
      return false;
    }
    return true;
  }

  // Reopen with the current engine each time in case quality changed.
  // Only installation saves a copy to My voices.
  Future<SpeechVoice?> _load() async {
    if (!_canUseVoice()) return null;
    return widget.link!.withFile<SpeechVoice?>((path) async {
      if (!_canUseVoice()) return null;
      return _speaker!.loadSharedVoice(path);
    });
  }

  Future<void> _preview() async {
    _stop();
    final voice = await _load();
    if (voice == null) return;
    if (!_canUseVoice()) {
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
    // Recheck the local block list and open the voice with the current engine
    // before showing Premium, even when the recipient skipped the preview.
    final voice = await _load();
    if (voice == null) return;
    try {
      if (!mounted || !_canUseVoice()) return;
      if (!await unlockPremium(context, PremiumFeature.userVoices) ||
          !_canUseVoice()) {
        return;
      }
      await _confirmInstall(voice);
    } finally {
      _speaker!.discard(voice);
    }
  }

  Future<void> _confirmInstall(SpeechVoice voice) async {
    final voices = SpeechScope.maybeOf(context)!.voices!;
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
    if (name == null || !_canUseVoice()) return;
    // Another link from this creator may have been blocked during checkout.
    await widget.link!.prepare();
    try {
      if (!mounted || !_canUseVoice()) return;
      final settings = StoreScope.of(context).settings;
      final id = await voices.add(name, voice, source: widget.link);
      _installed = name;
      if (useForNavigation && _canUseVoice()) {
        await settings.set(navigationVoice, userVoice(id));
        _selected = true;
      }
    } on Object {
      // A saved voice must not be installed twice if selection failed.
      _error = _installed == null
          ? 'Couldn’t save this voice. Check your available storage.'
          : 'Couldn’t switch voices. Choose it in Settings under Navigation voice.';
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
    final mode = OfflineModeScope.maybeOf(context);
    final region = choices.region;
    if (mode?.value == true &&
        (!widget.link!.downloaded || region?.state != RegionState.ready)) {
      return const [Text('Turn off offline mode to open this voice.')];
    }
    if (_unavailable case final message?) {
      return [
        Semantics(liveRegion: true, child: Text(message)),
        if (!widget.link!.downloaded)
          AppButton(
            label: 'Try again',
            onPressed: _busy ? null : () => _prepare(mode),
          ),
      ];
    }
    if (_preparing || !widget.link!.downloaded) {
      return const [LinearProgressIndicator()];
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
