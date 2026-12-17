import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/links.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/notes_sync.dart';
import 'package:lalia/ui/store.dart';

import 'support/wire.dart';

void main() {
  testWidgets('discarding a vanished draft does not retract a submitted edit', (
    tester,
  ) async {
    final machine = ReferenceMachine();
    final wire = Wire(machine);
    final store = Store(wire, clientId: 'a')
      ..dispatch(const OpenNote('#dev', 'notes'));
    addTearDown(store.dispose);
    final key = noteLink('#dev', 'notes');
    wire.hold = true;
    store.dispatch(NoteInput(key, const Typed('sent', 4, 4)));
    store.dispatch(NoteInput(key, const Typed('sent + private', 14, 14)));
    final gone = machine.handle({'op': 'snapshot'}).toJson()..remove('docs');
    store.dispatch(CoreSnapshot(Snapshot.fromJson(gone)));
    await tester.pumpWidget(LaliaApp(store: store));
    Future<void> tap(String label) async {
      await tester.tap(find.text(label));
      await tester.pump();
    }

    await tap('Review drafts');
    await tap('Discard local drafts');
    expect(find.textContaining('does not retract'), findsOneWidget);
    await tap('Keep drafts');
    expect(store.unavailableDrafts.single.text, 'sent + private');
    await tap('Discard local drafts');
    await tap('Confirm discard');
    expect(store.unavailableDrafts, isEmpty);
    wire.deliverAll();
    await tester.pump();
    expect(store.state.docAt(key)?.text, 'sent');
    expect(store.state.notes[key]?.text, 'sent');
    expect(store.state.notes[key]?.kept, isEmpty);
    expect(wire.ops('edit'), hasLength(1));
  });
}
