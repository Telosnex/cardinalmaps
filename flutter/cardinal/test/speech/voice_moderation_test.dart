import 'package:cardinal/speech/voice_moderation.dart';
import 'package:cardinal/speech/voice_share.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_test/flutter_test.dart';

class _Service implements VoiceSharing {
  final ids = ['a' * 32, 'b' * 32];
  final deleted = <List<String>>[];
  int fetches = 0;

  @override
  Future<bool> hasIdentity() async => true;

  @override
  Future<VoiceInbox> inbox() async {
    fetches++;
    return (
      banned: true,
      notices: [
        (
          id: 'a' * 32,
          kind: 'ban',
          message: 'Consent required',
          date: DateTime(2026),
        ),
      ],
    );
  }

  @override
  Future<List<SharedLink>> links() async => [
    for (final id in ids) (id: id, name: 'My voice', date: DateTime(2026)),
  ];

  @override
  Future<void> deleteLinks(List<String> batch) async {
    deleted.add(batch);
    ids.removeWhere(batch.contains);
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

void main() {
  for (final count in [1, 2]) {
    testWidgets(
      'read notices and confirm deletion of $count links while banned',
      (tester) async {
        final service = _Service();
        await tester.pumpWidget(
          MaterialApp(home: SharedLinksPage(service: service)),
        );
        await tester.pumpAndSettle();
        expect(find.text('Consent required'), findsOneWidget);
        expect(service.fetches, 1);
        final select = count == 1
            ? find.byType(Checkbox).first
            : find.text('Select all');
        await tester.ensureVisible(select);
        await tester.pumpAndSettle();
        await tester.tap(select);
        await tester.pumpAndSettle();
        await tester.tap(find.text('Delete selected ($count)'));
        await tester.pumpAndSettle();
        expect(service.deleted, isEmpty);
        await tester.tap(find.text('Delete'));
        await tester.pumpAndSettle();
        expect(service.deleted.single, ['a' * 32, if (count == 2) 'b' * 32]);
        expect(service.fetches, 2);
      },
    );
  }
}
