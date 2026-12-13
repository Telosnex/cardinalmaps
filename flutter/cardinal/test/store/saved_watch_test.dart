import 'dart:async';

import 'package:cardinal/store/store.dart';
import 'package:drift/drift.dart';
import 'package:drift/native.dart';
import 'package:flutter_test/flutter_test.dart';

/// Let the list creation's refresh finish after the subsequent edit and move.
class _DelayRefresh extends QueryInterceptor {
  final started = Completer<void>();
  final release = Completer<void>();
  bool delay = false;

  @override
  Future<List<Map<String, Object?>>> runSelect(
    QueryExecutor executor,
    String statement,
    List<Object?> args,
  ) async {
    final rows = await executor.runSelect(statement, args);
    if (delay && statement.contains('saved_places')) {
      delay = false;
      started.complete();
      await release.future;
    }
    return rows;
  }
}

void main() {
  test('Saved refreshes when the POI card fills in place details', () async {
    final store = Store(CardinalDatabase(NativeDatabase.memory()));
    addTearDown(store.close);
    const cafe = Place(id: 'poi:1', kind: 'poi', center: LngLat(0, 0));
    await store.places.put(cafe);
    await store.saved.savePlace(cafe.id);
    final names = <String?>[];
    final watch = store.saved.watch().listen(
      (tree) => names.add(tree.allPlaces.single.place.name),
    );
    addTearDown(watch.cancel);
    await pumpEventQueue();
    await store.places.get(cafe.id);
    await pumpEventQueue();
    expect(names, [null]);

    await store.places.put(
      Place(id: cafe.id, kind: cafe.kind, center: cafe.center, name: 'Cafe'),
    );
    await pumpEventQueue();
    expect(names, [null, 'Cafe']);
  });

  test('a slow Saved refresh cannot replace a newer move and edit', () async {
    final refresh = _DelayRefresh();
    final store = Store(
      CardinalDatabase(NativeDatabase.memory().interceptWith(refresh)),
    );
    addTearDown(store.close);
    const cafe = Place(
      id: 'poi:1',
      kind: 'poi',
      name: 'Cafe',
      center: LngLat(0, 0),
    );
    await store.places.put(cafe);
    final saved = store.saved;
    await saved.savePlace(cafe.id);
    final seen = <SavedPlace>[];
    final watch = saved.watch().listen(
      (tree) => seen.add(tree.copiesOf(cafe.id).single),
    );
    addTearDown(watch.cancel);
    await pumpEventQueue();
    final place = seen.single;

    refresh.delay = true;
    final food = await saved.createList('Food');
    await refresh.started.future;
    await saved.editAndMove(
      place,
      to: food,
      name: 'Brunch',
      note: 'Patio',
      emoji: '🍕',
    );
    await pumpEventQueue();
    refresh.release.complete();
    await pumpEventQueue();

    expect(seen.last.parent, food);
    expect(seen.last.customName, 'Brunch');
    expect(seen.last.note, 'Patio');
    expect(seen.last.emoji, '🍕');
  });
}
