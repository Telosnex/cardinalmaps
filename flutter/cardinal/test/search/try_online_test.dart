import 'package:cardinal/offline/offline_mode.dart';
import 'package:cardinal/store/store.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../fakes/fake_app.dart';
import '../fakes/fake_geocoder.dart';

const _needle = Place(
  id: 'poi:1',
  kind: 'poi',
  name: 'Space Needle',
  center: LngLat(-122.3493, 47.6205),
);

const _ask = 'Nothing offline. Try online?';

Future<void> _type(WidgetTester tester, String text) async {
  await tester.enterText(find.byType(TextField), text);
  await tester.pump(const Duration(milliseconds: 300));
  await tester.pumpAndSettle();
}

/// The app searching with [_needle] online and [offlineResults] on the device, in
/// offline mode if [offline].
Future<(OfflineMode, FakeGeocoder, FakeGeocoder)> _pump(
  WidgetTester tester, {
  List<Place> offlineResults = const [],
  bool offline = true,
}) async {
  final mode = OfflineMode.fixed(offline);
  final device = FakeGeocoder(offlineResults);
  final online = FakeGeocoder([_needle]);
  await pumpFakeApp(tester, offline: device, online: online, offlineMode: mode);
  await tester.tap(find.byType(SearchBar));
  await tester.pumpAndSettle();
  return (mode, device, online);
}

void main() {
  testWidgets('in offline mode, asks when the device finds nothing', (
    tester,
  ) async {
    final (_, offline, online) = await _pump(tester);
    await _type(tester, 'space needle');
    expect(offline.asked, ['space needle']);
    expect(online.asked, isEmpty);
    expect(find.text(_ask), findsOneWidget);
    expect(find.text('Search online'), findsOneWidget);
    // No remembered choice any more.
    expect(find.text('Always'), findsNothing);
    expect(find.text('Never'), findsNothing);
    expect(find.text('No results'), findsNothing);
  });

  testWidgets("doesn't ask when the device finds something", (tester) async {
    await _pump(tester, offlineResults: [_needle]);
    await _type(tester, 'space needle');
    expect(find.text(_ask), findsNothing);
    expect(find.text('Space Needle'), findsOneWidget);
  });

  testWidgets('with offline mode off, searches online and never asks', (
    tester,
  ) async {
    final (_, offline, online) = await _pump(tester, offline: false);
    await _type(tester, 'space needle');
    expect(offline.asked, isEmpty);
    expect(online.asked, ['space needle']);
    expect(find.text(_ask), findsNothing);
    expect(find.text('Space Needle'), findsOneWidget);

    online.results = [];
    await _type(tester, 'zzz');
    expect(find.text(_ask), findsNothing);
    expect(find.text('No results'), findsOneWidget);
  });

  testWidgets('Search online searches online once, leaving offline mode on', (
    tester,
  ) async {
    final (mode, _, online) = await _pump(tester);
    await _type(tester, 'space needle');
    await tester.tap(find.text('Search online'));
    await tester.pumpAndSettle();
    expect(online.asked, ['space needle']);
    expect(find.text('Space Needle'), findsOneWidget);
    expect(find.text(_ask), findsNothing);
    expect(mode.value, isTrue);

    // The next text goes to the device again, and asks again.
    await _type(tester, 'space needles');
    expect(online.asked, ['space needle']);
    expect(find.text(_ask), findsOneWidget);
  });

  testWidgets('turning offline mode off searches the text again online', (
    tester,
  ) async {
    final (mode, offline, online) = await _pump(tester);
    await _type(tester, 'space needle');
    expect(find.text(_ask), findsOneWidget);
    await mode.set(false);
    await tester.pump(const Duration(milliseconds: 300));
    await tester.pumpAndSettle();
    expect(online.asked, ['space needle']);
    expect(find.text(_ask), findsNothing);
    expect(find.text('Space Needle'), findsOneWidget);
  });
}
