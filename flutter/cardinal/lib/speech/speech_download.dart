/// Speech synthesis's data: the model, tokenizer and voices for the device's language,
/// offered once at startup and downloaded in the background as a region of their own
/// (see `OfflineDownloads.startSpeech`). Until they're ready, navigation speaks with the
/// platform's engine.
///
/// - Not asked yet: the prompt opens on a startup with offline mode off, once the
///   welcome and the offer of your location are answered, if the release has a model for
///   the device's language. It's measured first and opens with the size.
/// - Declined (Not now, or the sheet dismissed): nothing is downloaded, and the prompt
///   doesn't open again; starting the download from elsewhere is still possible
///   ([startSpeechDownload]).
/// - Downloading, then ready: `OfflineDownloads.watchSpeech` follows it, and
///   `OfflineDownloads.speechFiles` gives the files once they're ready.
///
/// The encoder, which makes a voice from a recording, is downloaded later, on its own,
/// when a voice is first added ([speechEncoderToDownload]).
///
/// While offline mode is on, nothing is asked of the network and nothing opens.
library;

import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../go/go_controller.dart';
import '../go/go_scope.dart';
import '../map/iso_639.dart';
import '../map/map.dart';
import '../navigation/navigation_controller.dart';
import '../navigation/navigation_scope.dart';
import '../offline/downloads/engine.dart';
import '../offline/downloads/plan.dart';
import '../offline/format.dart';
import '../offline/offline_mode.dart';
import '../offline/offline_scope.dart';
import '../store/store.dart';
import '../ui/adaptive.dart';
import '../ui/startup_offers.dart';

/// Whether the speech data has been offered and answered (Download or Not now), or its
/// download started some other way: the startup prompt then never opens again.
final speechDownloadOffered = Setting.flag('speech.downloadOffered', false);

/// The device's language as ISO 639-3, as speech releases name languages, or null if it
/// has no such code.
String? speechLanguage() =>
    iso639_3[WidgetsBinding.instance.platformDispatcher.locale.languageCode];

/// Starts downloading [plan] in the background, and returns its region's ID. The startup
/// prompt won't open again ([speechDownloadOffered]). For the prompt's Download, and
/// for anything else that starts the download, such as a row in Settings.
Future<int> startSpeechDownload(
  SettingsStore settings,
  OfflineDownloads downloads,
  SpeechPlan plan,
) async {
  await settings.set(speechDownloadOffered, true);
  return downloads.startSpeech(plan);
}

/// What the startup prompt offers this launch: the plan for [language], the device's,
/// or null to offer nothing.
///
/// Nothing once it's been answered ([speechDownloadOffered]); for a [language] with no
/// ISO 639-3 code; during a trip ([onTrip]); while offline mode is on ([offline]), when
/// nothing is asked of the network; once there's a speech region, whatever its state;
/// when the release has no model for [language]; or when it can't be read (no
/// connection, say). Only the first leaves the next launch nothing to try.
Future<SpeechPlan?> speechDownloadToOffer(
  SettingsStore settings,
  OfflineDownloads downloads, {
  required String? language,
  required Future<bool> Function() offline,
  required bool Function() onTrip,
}) async {
  try {
    if (await settings.get(speechDownloadOffered)) return null;
    if (language == null || onTrip()) return null;
    if (await offline()) return null;
    if (await downloads.watchSpeech().first != null) return null;
    return await downloads.planSpeech(language);
  } on Object catch (e) {
    debugPrint("speech: couldn't measure the download: $e");
    return null;
  }
}

/// What cloning a voice must download first, for the screen that clones one to show with
/// its size: the encoder, from the release the rest of speech synthesis is from
/// (`OfflineDownloads.planSpeechEncoder`), then started with
/// `OfflineDownloads.startSpeechEncoder` and followed with
/// `OfflineDownloads.watchSpeechEncoder`.
///
/// Null, asking nothing of the network, while offline mode is on ([offline]), as the
/// startup prompt's planning does. Null too until speech synthesis is ready, once there's
/// an encoder (downloading, failed or ready: `OfflineDownloads.speechFiles` has it once
/// ready), or when the release has none for the language. Throws if the release can't
/// be read (no connection, say).
Future<SpeechEncoderPlan?> speechEncoderToDownload(
  OfflineDownloads downloads, {
  required Future<bool> Function() offline,
}) async {
  if (await offline()) return null;
  return downloads.planSpeechEncoder();
}

/// Offers speech synthesis's data once, at startup ([speechDownloadToOffer]), over the
/// map, after the startup offers before it ([StartupOffers]) are answered.
///
/// It's measured while those are answered, and opens only once it has the size, so
/// nothing in it moves. Right before it opens it checks again, and stays shut for this
/// launch if offline mode came on, a trip started, or something is open over the map
/// and its sheet (a dialog, a sheet, Settings). Download starts the download; Not now,
/// or dismissing it, declines.
class SpeechDownloadPrompt extends StatefulWidget {
  const SpeechDownloadPrompt({super.key, required this.child});

  final Widget child;

  @override
  State<SpeechDownloadPrompt> createState() => _SpeechDownloadPromptState();
}

class _SpeechDownloadPromptState extends State<SpeechDownloadPrompt> {
  bool _checked = false;

  /// How long the prompt waits for the map to finish drawing, at most, as the offer of
  /// your location does: offline, it may never.
  static const _mapWait = Duration(seconds: 10);

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (_checked) return;
    _checked = true;
    final downloads = context
        .getInheritedWidgetOfExactType<OfflineScope>()
        ?.downloads;
    // A build without downloads has nothing to offer.
    if (downloads == null) return;
    final settings = StoreScope.of(context).settings;
    final mode = OfflineModeScope.maybeRead(context);
    final navigation = NavigationScope.maybeOf(context)?.controller;
    final go = GoScope.maybeOf(context)?.controller;
    final offers = StartupOffersScope.maybeOf(context);
    final map = context.getInheritedWidgetOfExactType<MapScope>()?.controller;
    bool onTrip() =>
        (navigation?.state ?? NavigationState.idle) != NavigationState.idle ||
        (go?.state ?? GoState.idle) != GoState.idle;
    Future<bool> offline() async => await mode?.current() ?? false;
    WidgetsBinding.instance.addPostFrameCallback(
      (_) => unawaited(
        _offer(
          settings: settings,
          opening: downloads,
          offers: offers,
          firstDrawn: map?.firstComplete,
          offline: offline,
          onTrip: onTrip,
        ),
      ),
    );
  }

  Future<void> _offer({
    required SettingsStore settings,
    required Future<OfflineDownloads?> opening,
    required StartupOffers? offers,
    required Future<void>? firstDrawn,
    required Future<bool> Function() offline,
    required bool Function() onTrip,
  }) async {
    // Measured while the offers before it are answered.
    final measuring = () async {
      try {
        final downloads = await opening;
        if (downloads == null) return null;
        final plan = await speechDownloadToOffer(
          settings,
          downloads,
          language: speechLanguage(),
          offline: offline,
          onTrip: onTrip,
        );
        return plan == null ? null : (downloads, plan);
      } on Object catch (e) {
        debugPrint("speech: couldn't measure the download: $e");
        return null;
      }
    }();
    // Every offer held so far, including those held while waiting: the welcome and your
    // location. Offers held after this wait for this one.
    await offers?.answered();
    final answered = Completer<void>();
    offers?.hold(answered.future);
    try {
      final measured = await measuring;
      if (measured == null) return;
      final (downloads, plan) = measured;
      await firstDrawn?.timeout(_mapWait, onTimeout: () {});
      if (!mounted) return;
      // What may have changed while it was measured or waited.
      if (await offline() || onTrip()) return;
      if (await settings.get(speechDownloadOffered)) return;
      if (await downloads.watchSpeech().first != null) return;
      if (!mounted || !(ModalRoute.of(context)?.isCurrent ?? true)) return;
      final download = await showAppSheet<bool>(
        context: context,
        useSafeArea: true,
        builder: (context) => SpeechDownloadSheet(plan: plan),
      );
      if (download == true) {
        await startSpeechDownload(settings, downloads, plan);
      } else {
        await settings.set(speechDownloadOffered, true);
      }
    } on Object catch (e) {
      debugPrint('speech: offering the download: $e');
    } finally {
      answered.complete();
    }
  }

  @override
  Widget build(BuildContext context) => widget.child;
}

/// The startup prompt's sheet: what speech synthesis needs, its size, and Download and
/// Not now.
class SpeechDownloadSheet extends StatelessWidget {
  const SpeechDownloadSheet({super.key, required this.plan});

  final SpeechPlan plan;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return SafeArea(
      child: SingleChildScrollView(
        padding: const EdgeInsets.fromLTRB(20, 0, 20, 12),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Text(
              'Cardinal Maps needs to download some data for speech synthesis',
              style: theme.textTheme.bodyLarge,
            ),
            const SizedBox(height: 4),
            Text(
              formatBytes(plan.bytes),
              style: theme.textTheme.bodyMedium?.copyWith(
                color: theme.colorScheme.onSurfaceVariant,
              ),
            ),
            const SizedBox(height: 16),
            AppButton(
              label: 'Download',
              onPressed: () => Navigator.of(context).pop(true),
            ),
            const SizedBox(height: 4),
            AppButton(
              kind: AppButtonKind.plain,
              label: 'Not now',
              onPressed: () => Navigator.of(context).pop(false),
            ),
          ],
        ),
      ),
    );
  }
}
