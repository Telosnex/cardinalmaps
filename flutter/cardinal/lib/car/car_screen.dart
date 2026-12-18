/// The map on a car's screen, under CarPlay's or Android Auto's templates.
///
/// It runs in a Flutter engine of its own, started at `carMain` when a car connects, by
/// `CarPlaySceneDelegate.swift` or `CarMapSurface.kt`: an engine draws one screen, and
/// the phone's has the phone's. Nothing of the app is here but the map: no store,
/// no plugins and no navigation. What it draws comes from the phone's engine
/// (`car_link.dart`), by way of the app's car code, on `cardinal/car/screen`.
library;

import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/scheduler.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:sparkle/sparkle.dart';

import '../l10n/app_localizations.dart';
import '../map/layers.dart';
import '../map/map_fonts.dart';
import '../map/tile_cache.dart';
import '../navigation/navigation_camera.dart';
import '../navigation/speed_limit.dart';
import 'car_keys.dart';
import 'car_map.dart';
import 'car_trip.dart';

/// Shows the car's map. Called by `carMain`, in the car's own engine.
void runCarScreen() {
  WidgetsFlutterBinding.ensureInitialized();
  runApp(const CarScreen());
}

/// The car's map: the app's driving style, light or dark as the car is, with the trip
/// the phone is navigating drawn on it ([CarMap]).
///
/// The car's system draws its templates over it and takes every touch, so nothing
/// here is tapped. CarPlay also shows the posted limit on the map.
/// The camera keeps the trip clear of what the system says it
/// covers (the view's safe area on CarPlay, the surface's visible area on Android
/// Auto, which `CarMapSurface.kt` sends as `covered`).
class CarScreen extends StatefulWidget {
  const CarScreen({super.key});

  @override
  State<CarScreen> createState() => _CarScreenState();
}

class _CarScreenState extends State<CarScreen> {
  static const _channel = MethodChannel('cardinal/car/screen');

  final _map = SparkleMapController();
  late final _trip = CarMap(_map)..start();

  /// Sparkle's arguments, once the phone has said where the tiles come from.
  Future<List<String>?>? _args;
  (Object?, Object?)? _source;

  /// Where the map's files are kept, once known.
  String? _dir;

  /// What the style file was last written for, and its writes, one after another.
  MapLayers? _layers;
  Future<void> _writing = Future.value();

  SpeedLimitToShow? _limit;
  bool _dark = false;

  /// What the car's templates cover of each edge, where the app's car code says
  /// (Android Auto, whose map has no safe area of its own).
  EdgeInsets _covered = EdgeInsets.zero;

  /// Frames drawn since the car's code was last told (`drawn`), at most every second:
  /// it checks that what's drawn is shown (`CarFlutterViewController`'s watchdog).
  int _drawn = 0;
  Timer? _tellDrawn;

  // The car engine has no session recorder. Pass each milestone or failure
  // once to iOS, without copying exception details (paths, tile URLs).
  final _reported = <String>{};

  // Report every trim through the host, which can reach the trip recorder
  // even though the car's engine has no plugins.
  void _tilesPruned(int tiles, int bytes) {
    unawaited(
      _channel
          .invokeMethod<void>('tilesPruned', {'tiles': tiles, 'bytes': bytes})
          .catchError((Object _) {}),
    );
  }

  void _report(String event) {
    if (defaultTargetPlatform != TargetPlatform.iOS || !_reported.add(event)) {
      return;
    }
    unawaited(
      _channel.invokeMethod<void>('mapEvent', event).catchError((Object _) {}),
    );
  }

  void _timings(List<FrameTiming> timings) {
    // Only CarPlay's code watches for it.
    if (defaultTargetPlatform != TargetPlatform.iOS) return;
    _drawn += timings.length;
    _tellDrawn ??= Timer(const Duration(seconds: 1), () {
      _tellDrawn = null;
      final drawn = _drawn;
      _drawn = 0;
      unawaited(
        _channel.invokeMethod<void>('drawn', drawn).catchError((Object _) {}),
      );
    });
  }

  @override
  void initState() {
    super.initState();
    SchedulerBinding.instance.addTimingsCallback(_timings);
    _channel.setMethodCallHandler(_called);
    // Now that there's someone to hear it, the car's code sends what it has.
    unawaited(
      _channel.invokeMethod<void>('ready').catchError((Object e) {
        debugPrint('car: ready: $e');
      }),
    );
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    _dark = MediaQuery.platformBrightnessOf(context) == Brightness.dark;
    _restyle();
    _pad();
  }

  /// Keeps the map's camera clear of what the car's system covers: the view's safe
  /// area, and what the app's car code says on top of it ([_covered]).
  void _pad() {
    final covered = MediaQuery.paddingOf(context) + _covered;
    _map.setPadding(covered);
    _trip.padding = followPadding(
      size: MediaQuery.sizeOf(context),
      mapPadding: covered,
      systemPadding: covered,
      direction: TextDirection.ltr,
    );
  }

  @override
  void dispose() {
    SchedulerBinding.instance.removeTimingsCallback(_timings);
    _tellDrawn?.cancel();
    _channel.setMethodCallHandler(null);
    super.dispose();
  }

  Future<Object?> _called(MethodCall call) async {
    final arguments = call.arguments;
    switch (call.method) {
      case 'map':
        if (arguments is! Map) break;
        // Sent again when offline mode changes: the map follows it from then on.
        if (arguments[CarKeys.offline] case final bool offline) {
          _map.offline = offline;
        }
        final source = (
          arguments[CarKeys.tileJson],
          arguments[CarKeys.tileGeneration],
        );
        if (mounted && _source != source) {
          _source = source;
          setState(() => _args = _prepareMap(arguments));
        }
      case 'covered':
        if (arguments is Map && mounted) {
          double edge(String name) =>
              (arguments[name] as num?)?.toDouble() ?? 0;
          _covered = EdgeInsets.fromLTRB(
            edge('left'),
            edge('top'),
            edge('right'),
            edge('bottom'),
          );
          _pad();
        }
      case 'route':
        if (arguments is Map) {
          _trip.route(carRouteLine(arguments[CarKeys.line]));
        }
      case 'trip':
        final trip = arguments is Map ? arguments : null;
        _trip.trip(trip);
        _showLimit(trip);
      case 'here':
        final here = arguments is Map ? arguments : null;
        _trip.here(here);
        if (!_trip.hasTrip) _showLimit(here);
      case 'camera':
        if (arguments == 'overview') {
          _trip.overview();
        } else {
          _trip.recenter();
        }
    }
    return null;
  }

  void _showLimit(Map<Object?, Object?>? message) {
    if (defaultTargetPlatform != TargetPlatform.iOS || !mounted) return;
    final limit = carSpeedLimit(message);
    if (limit != _limit) setState(() => _limit = limit);
  }

  /// The style for how the car looks now. A car's map is always in the simplified
  /// driving style, whatever the trip and with none: it's read at a glance from the
  /// driver's seat.
  MapLayers get _wanted =>
      MapLayers(dark: _dark).copyWith(navigationStyle: true);

  /// Writes the style again if what it's for changed; sparkle reloads the file.
  void _restyle() {
    final dir = _dir;
    final layers = _wanted;
    if (dir == null || _layers == null || layers == _layers) return;
    _layers = layers;
    _writing = _writing.then((_) => _writeStyle(dir, layers)).catchError((
      Object e,
    ) {
      debugPrint('car: style: $e');
      _report('style-failed');
    });
  }

  // Validation can fail before FutureBuilder has subscribed on the next frame.
  Future<List<String>?> _prepareMap(Map<Object?, Object?> config) async {
    try {
      return await _start(config);
    } on Object catch (error) {
      debugPrint('car: map: $error');
      _report('setup-failed');
      return null;
    }
  }

  /// Sparkle's arguments for what the phone's `map` message says: the style and the
  /// bundled sprites, copied out to files of the car's own, beside the phone's, the
  /// bundled fonts, shared with the phone's map, and the tiles the phone's map reads.
  /// The tile cache is the car's own too, and small: two maps in one app shouldn't
  /// share one.
  Future<List<String>> _start(Map<Object?, Object?> config) async {
    final tileJson = config[CarKeys.tileJson];
    final support = config[CarKeys.support];
    final cache = config[CarKeys.cache];
    if (tileJson is! String || tileJson.isEmpty) {
      throw StateError('no tiles for the car');
    }
    if (support is! String || cache is! String) {
      throw StateError('no folders for the car');
    }
    final dir = '$support/map/car';
    await Directory(dir).create(recursive: true);
    for (final name in const ['sprites@2x.json', 'sprites@2x.png']) {
      final data = await rootBundle.load('assets/map/$name');
      await File('$dir/$name').writeAsBytes(
        data.buffer.asUint8List(data.offsetInBytes, data.lengthInBytes),
        flush: true,
      );
    }
    final fonts = await copyMapFonts(support);
    final layers = _wanted;
    await _writeStyle(dir, layers);
    _dir = dir;
    _layers = layers;
    // The car's look may have changed while the files were written.
    _restyle();
    return [
      '--style',
      '$dir/style.json',
      '--sprite',
      '$dir/sprites',
      '--fonts',
      fonts,
      '--cache',
      await tileCache('$cache/car-tiles', config[CarKeys.basemap] as String?),
      '--cache-size',
      '100',
      if (config[CarKeys.view] case final String view) ...['--view', view],
      if (config[CarKeys.userAgent] case final String agent) ...[
        '--user-agent',
        agent,
      ],
      if (config[CarKeys.offline] == true) '--offline',
      '--tiles',
      'openmaptiles=$tileJson',
      if (config[CarKeys.basemap] case final String basemap) ...[
        '--local-tiles',
        'openmaptiles=$basemap',
      ],
    ];
  }

  @override
  Widget build(BuildContext context) {
    final args = _args;
    return Directionality(
      textDirection: TextDirection.ltr,
      child: Stack(
        fit: StackFit.expand,
        children: [
          ColoredBox(
            color: _dark ? const Color(0xFF1B1D21) : const Color(0xFFE9EBEE),
            child: args == null
                ? const SizedBox.expand()
                : FutureBuilder(
                    key: ValueKey(_source),
                    future: args,
                    builder: (context, snapshot) {
                      final data = snapshot.data;
                      if (data == null) return const SizedBox.expand();
                      return SparkleMap(
                        args: data,
                        controller: _map,
                        onTilesPruned: _tilesPruned,
                        // The first frame drawn says the map is set up.
                        onStatus: (_) {
                          _trip.ready();
                          _report('ready');
                        },
                        onError: (e) {
                          debugPrint('car: map: $e');
                          _report('renderer-failed');
                        },
                      );
                    },
                  ),
          ),
          if (_limit case final limit?)
            SafeArea(
              child: Align(
                alignment: Alignment.bottomRight,
                child: Padding(
                  padding: const EdgeInsets.all(8),
                  child: FittedBox(
                    fit: BoxFit.scaleDown,
                    child: Localizations(
                      locale: basicLocaleListResolution(
                        WidgetsBinding.instance.platformDispatcher.locales,
                        AppLocalizations.supportedLocales,
                      ),
                      delegates: const [
                        DefaultWidgetsLocalizations.delegate,
                        AppLocalizations.delegate,
                      ],
                      child: DefaultTextStyle(
                        style: const TextStyle(),
                        child: SpeedLimitSignView(limit: limit),
                      ),
                    ),
                  ),
                ),
              ),
            ),
        ],
      ),
    );
  }
}

/// Writes the style for [layers] into [dir], aside and renamed into place, so sparkle
/// never reads half a file.
Future<void> _writeStyle(String dir, MapLayers layers) async {
  final partial = File('$dir/style.json.partial');
  await partial.writeAsString(jsonEncode(await styleFor(layers)), flush: true);
  await partial.rename('$dir/style.json');
}
