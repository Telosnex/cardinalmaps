import 'dart:async';

import 'package:cardinal/directions/directions_page.dart';
import 'package:cardinal/directions/journey_list.dart';
import 'package:cardinal/directions/route_source.dart';
import 'package:cardinal/directions/transit_details.dart';
import 'package:cardinal/directions/trip_details_page.dart';
import 'package:cardinal/go/go_controller.dart';
import 'package:cardinal/go/go_page.dart';
import 'package:cardinal/navigation/shared_fixes.dart';
import 'package:cardinal/sheet/sheet.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../directions/picker_harness.dart';
import '../fakes/fake_navigation.dart';
import '../fakes/fake_transit.dart';
import 'go_fakes.dart';

/// Directions over fakes, with go mode on the same transit source.
Picker _picker() {
  final picker = Picker()
    ..transit.immediately = fakePlan(journeys: 3, tags: ['a', 'b', 'c']);
  picker.go = GoController(
    location: SharedFixes(FakeNavigationLocation()),
    planner: FakePlanner(),
    source: picker.transit,
    clock: () => picker.now,
  );
  return picker;
}

Future<void> _openTransit(WidgetTester tester, Picker picker) async {
  // Before the fake plans' departures.
  picker.now = DateTime.fromMillisecondsSinceEpoch(fakeStart * 1000);
  await picker.open(tester);
  await showMode(tester, TravelMode.transit);
}

Finder _inFooter(String label) =>
    find.descendant(of: footer, matching: find.text(label));

Finder get _tripDetailsGo => find.descendant(
  of: find.byType(TripDetailsPage),
  matching: find.text('Go'),
);

/// Selects the [n]th journey of the list, the sheet up so the row is clear of the
/// buttons.
Future<void> _select(WidgetTester tester, int n) async {
  await moveTo(tester, const SheetAnchor.full());
  await tester.tap(find.byType(JourneyRow).at(n).hitTestable());
  await tester.pumpAndSettle();
  await moveTo(tester, headerAnchor);
}

Future<void> _end(WidgetTester tester, Picker picker) async {
  unawaited(picker.go!.end());
  await tester.pumpAndSettle();
}

void main() {
  testWidgets('Go under the list follows the selected journey, its screen over '
      'directions', (tester) async {
    final picker = _picker();
    await _openTransit(tester, picker);
    expect(_inFooter('Trip details'), findsOneWidget);
    await tester.tap(_inFooter('Go'));
    await tester.pumpAndSettle();
    final go = picker.go!;
    expect(go.state, isNot(GoState.idle));
    expect(go.follows(picker.transit.immediately!.journeys.first), isTrue);
    expect(go.destinationName, 'Museum of Flight');
    expect(find.byType(GoPage), findsOneWidget);
    // Back: directions, under it.
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(find.byType(DirectionsPage), findsOneWidget);
    expect(go.state, isNot(GoState.idle));
    await _end(tester, picker);
  });

  testWidgets(
    "Go on Trip details follows its journey, with its departures, and "
    'its screen takes its place',
    (tester) async {
      final picker = _picker();
      await _openTransit(tester, picker);
      await tester.tap(_inFooter('Trip details'));
      await tester.pumpAndSettle();
      // Another departure of the first ride chosen in Trip details.
      final tiles = find.byType(ConnectionTile);
      await tester.ensureVisible(tiles.at(1));
      await tester.pumpAndSettle();
      await tester.tap(tiles.at(1));
      await tester.pumpAndSettle();
      final chosen = tester
          .widget<JourneyItinerary>(find.byType(JourneyItinerary))
          .chain
          .rides
          .first
          .departure;
      await tester.tap(_tripDetailsGo);
      await tester.pumpAndSettle();
      final go = picker.go!;
      expect(find.byType(GoPage), findsOneWidget);
      expect(find.byType(TripDetailsPage), findsNothing);
      expect(go.chain!.rides.first.departure?.tripId, chosen?.tripId);
      expect(go.chain!.now, isNull);
      // Back from go mode's screen: directions, not Trip details.
      await tester.binding.handlePopRoute();
      await tester.pumpAndSettle();
      expect(find.byType(TripDetailsPage), findsNothing);
      expect(find.byType(DirectionsPage), findsOneWidget);
      await _end(tester, picker);
    },
  );

  testWidgets("Trip details of the journey go mode follows opens go mode's "
      'screen instead', (tester) async {
    final picker = _picker();
    await _openTransit(tester, picker);
    await tester.tap(_inFooter('Go'));
    await tester.pumpAndSettle();
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    await tester.tap(_inFooter('Trip details'));
    await tester.pumpAndSettle();
    expect(find.byType(TripDetailsPage), findsNothing);
    expect(find.byType(GoPage), findsOneWidget);
    await _end(tester, picker);
  });

  testWidgets('Trip details of another journey opens as ever', (tester) async {
    final picker = _picker();
    await _openTransit(tester, picker);
    await tester.tap(_inFooter('Go'));
    await tester.pumpAndSettle();
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    await _select(tester, 1);
    await tester.tap(_inFooter('Trip details'));
    await tester.pumpAndSettle();
    expect(find.byType(TripDetailsPage), findsOneWidget);
    await _end(tester, picker);
  });

  testWidgets(
    'Go on another journey asks first: Cancel keeps the trip; End and '
    'start follows the other',
    (tester) async {
      final picker = _picker();
      await _openTransit(tester, picker);
      final journeys = picker.transit.immediately!.journeys;
      await tester.tap(_inFooter('Go'));
      await tester.pumpAndSettle();
      await tester.binding.handlePopRoute();
      await tester.pumpAndSettle();
      await _select(tester, 1);

      await tester.tap(_inFooter('Go'));
      await tester.pumpAndSettle();
      expect(
        find.text('End your current trip and start this one?'),
        findsOneWidget,
      );
      await tester.tap(find.text('Cancel'));
      await tester.pumpAndSettle();
      final go = picker.go!;
      expect(go.follows(journeys[0]), isTrue);
      expect(find.byType(GoPage), findsNothing);

      await tester.tap(_inFooter('Go'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('End and start'));
      await tester.pumpAndSettle();
      expect(go.follows(journeys[1]), isTrue);
      expect(find.byType(GoPage), findsOneWidget);
      await _end(tester, picker);
    },
  );

  testWidgets('Go on the journey go mode follows opens its screen, asking '
      'nothing', (tester) async {
    final picker = _picker();
    await _openTransit(tester, picker);
    await tester.tap(_inFooter('Go'));
    await tester.pumpAndSettle();
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    await tester.tap(_inFooter('Go'));
    await tester.pumpAndSettle();
    expect(find.byType(AlertDialog), findsNothing);
    expect(find.byType(GoPage), findsOneWidget);
    await _end(tester, picker);
  });
}
