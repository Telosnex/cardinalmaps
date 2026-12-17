import 'package:cardinal/map/map.dart';
import 'package:cardinal/map/selection.dart';
import 'package:cardinal/routes.dart';
import 'package:cardinal/store/store.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:sparkle/sparkle.dart';

import '../fakes/fake_app.dart';
import '../fakes/fake_map.dart';

void main() {
  test(
    'pins round consistently and stay separate from named Maps handoffs',
    () {
      final pin = droppedPin(const LngLat(-0.0000001, 47.1234567))!;
      expect(pin.center, const LngLat(0, 47.123457));
      expect(pin.id, 'local:pin:47.123457,0.000000');
      expect(droppedPinFromId(pin.id), pin);
      expect(pointPlaceId(pin.center), isNot(pin.id));
      expect(droppedPin(const LngLat(181, 0)), isNull);
      expect(droppedPin(const LngLat(0, double.nan)), isNull);
      expect(droppedPinFromId('local:pin:91.000000,0.000000'), isNull);
    },
  );

  testWidgets(
    'long press on ground opens a pin with directions and replaces it on the next press',
    (tester) async {
      final map = FakeMap();
      final store = fakeStore();
      late SparkleMap surface;
      final router = await pumpFakeApp(
        tester,
        map: map,
        store: store,
        mapBody: CardinalMap(
          controller: map,
          prepare: (_, _, _) async => [],
          render: (widget) {
            surface = widget;
            return const SizedBox.expand();
          },
        ),
      );
      surface.onLongPress!(const Offset(123, 456));
      await tester.pumpAndSettle();
      expect(router.state.uri.path, '/');

      map.hasGround = true;
      surface.onLongPress!(const Offset(123, 456));
      await tester.pumpAndSettle();
      final pin = droppedPin(const LngLat(1.23, 4.56))!;
      expect(router.state.uri.toString(), placeLocation(pin.id));
      expect(store.places.cached(pin.id), pin);
      expect(find.text('Dropped pin'), findsOneWidget);
      expect(find.text('4.560000, 1.230000'), findsOneWidget);
      expect(map.subjectBounds, (
        west: 1.23,
        east: 1.23,
        north: 4.56,
        south: 4.56,
      ));
      final selection = map.geoJson[selectionSource] as Map;
      expect(
        (selection['features'] as List).single['geometry']['coordinates'],
        [1.23, 4.56],
      );

      surface.onLongPress!(const Offset(40, 100));
      await tester.pumpAndSettle();
      final second = droppedPin(const LngLat(0.4, 1))!;
      expect(find.text('1.000000, 0.400000'), findsOneWidget);
      await tester.tap(find.text('Directions'));
      await tester.pumpAndSettle();
      expect(router.state.uri.toString(), directionsLocation(second.id));
    },
  );
}
