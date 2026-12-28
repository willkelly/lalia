// Notes on the real screens and two real nodes, in real time as in
// frb_screens_test.dart.
import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart' show TextField;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/core.dart' show CoreFailure;
import 'package:lalia/core/frb/api.dart' show closeSession;
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/core/note_desk.dart';
import 'package:lalia/core/open_io.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/key_fence.dart' show keyFence;
import 'package:lalia/ui/model.dart' show NotesDialog;
import 'package:lalia/ui/store.dart';

import 'support/app.dart';
import 'support/fonts.dart';
import 'support/profiles.dart';
import 'support/until.dart';

final _general = generalChannel.id;

Future<void> _notes(NoteDesk desk, bool Function() right) {
  final done = Completer<void>();
  void check() {
    if (!done.isCompleted && right()) done.complete();
  }

  desk.addListener(check);
  check();
  return traceWait(done.future.whenComplete(() => desk.removeListener(check)));
}

void main() {
  // `until` pumps nothing, but the last chat opens only with a new frame.
  LiveTestWidgetsFlutterBinding.ensureInitialized().framePolicy =
      LiveTestWidgetsFlutterBindingFramePolicy.fullyLive;

  testWidgets('two people write in one note, also after a restart', (
    tester,
  ) async {
    await tester.binding.setSurfaceSize(const Size(1280, 800));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    await loadFontsForPictures();
    final root = await Directory.systemTemp.createTemp('lalia-notes-');
    addTearDown(() => root.delete(recursive: true));
    final alice = await foundCore('${root.path}/alice', memberName: 'Alice');
    final bob = await joinCore(alice, '${root.path}/bob', memberName: 'Bob');

    Future<Store> window(FrbCore core, String key) async {
      final store = await pumpApp(
        tester,
        core: core,
        key: key,
        disposeAtEnd: false,
      );
      await until(store, (s) => s.activeChat != null);
      expect(store.state.activeChat, _general);
      await tester.pumpAndSettle();
      await tester.tap(await headerAction(tester, _general, 'notes'));
      await until(store, (s) => s.dialog is NotesDialog);
      await _notes(core.notes, () => core.notes.list?.problem == null);
      await tester.pumpAndSettle();
      return store;
    }

    final field = find.descendant(
      of: byId('note-text'),
      matching: find.byType(TextField),
    );
    String shown() => tester.widget<TextField>(field).controller!.text;

    var mine = await window(alice, 'first');
    expect(find.text('No notes yet.'), findsOneWidget);
    await tester.tap(byId('new-note'));
    await tester.pumpAndSettle();
    await tester.enterText(field, 'Shopping\n');

    // The first finished line is a note for Bob, who writes below it.
    final his = bob.notes..openChat(bob.noteChat(_general));
    await _notes(his, () => his.list?.rows.length == 1);
    his.openNote(his.list!.rows.single.id);
    await _notes(his, () => his.open!.canType);
    expect(his.open!.text, 'Shopping\n');
    his.open!.typed('Shopping\nmilk 🥛\n', 17, 17);
    his.changed();
    final hers = alice.notes;
    await _notes(hers, () => hers.open!.text == 'Shopping\nmilk 🥛\n');
    await tester.pumpAndSettle();
    expect(shown(), 'Shopping\nmilk 🥛\n');
    await picture(tester, 'note');

    // Alice takes back her own line, and never the one of Bob.
    await tester.tap(field);
    Future<void> key(LogicalKeyboardKey key, {bool shift = false}) async {
      final held = [
        LogicalKeyboardKey.controlLeft,
        if (shift) LogicalKeyboardKey.shiftLeft,
      ];
      for (final key in held) {
        await tester.sendKeyDownEvent(key);
      }
      await tester.sendKeyEvent(key);
      for (final key in held) {
        await tester.sendKeyUpEvent(key);
      }
    }

    await key(LogicalKeyboardKey.keyZ);
    expect(shown(), 'milk 🥛\n');
    await _notes(his, () => his.open!.text == 'milk 🥛\n');
    await tester.pumpAndSettle();
    await key(LogicalKeyboardKey.keyZ, shift: true);
    expect(shown(), 'Shopping\nmilk 🥛\n');
    await _notes(his, () => his.open!.text == 'Shopping\nmilk 🥛\n');
    await tester.pumpAndSettle();

    // A message for the chat leaves the word alone that an input method
    // still composes.
    debugDefaultTargetPlatformOverride = TargetPlatform.linux;
    final messenger = tester.binding.defaultBinaryMessenger;
    var resets = 0;
    messenger.setMockDecodedMessageHandler(keyFence, (_) async {
      resets++;
      return 'committed';
    });
    final still = tester.widget<TextField>(field).controller!.value;
    final composed = TextEditingValue(
      text: '${still.text}한',
      selection: TextSelection.collapsed(offset: still.text.length + 1),
      composing: TextRange(
        start: still.text.length,
        end: still.text.length + 1,
      ),
    );
    tester.testTextInput.updateEditingValue(composed);
    await tester.pumpAndSettle();
    bob.send(Command.submit(chat: _general, id: 'b1', text: 'hungry'), 900);
    await until(mine, (s) => s.core.rows.any((r) => r.text == 'hungry'));
    await tester.pumpAndSettle();
    expect(resets, 0);
    expect(tester.widget<TextField>(field).controller!.value, composed);
    tester.testTextInput.updateEditingValue(still);
    await tester.pumpAndSettle();
    messenger.setMockDecodedMessageHandler(keyFence, null);
    debugDefaultTargetPlatformOverride = null;

    // Bob deletes it, and Alice can bring it back.
    final note = his.open!.note!;
    await his.setDeleted(note, deleted: true);
    await _notes(hers, () => hers.open!.deleted);
    await tester.pumpAndSettle();
    expect(find.text('Bob deleted this note.'), findsOneWidget);
    await picture(tester, 'note-deleted');
    await tester.tap(find.text('Restore'));
    await _notes(his, () => !his.open!.deleted);
    await _notes(hers, () => hers.open!.canType);
    await tester.pumpAndSettle();

    // Half a sentence is saved when the window closes.
    await tester.enterText(field, 'Shopping\nmilk 🥛\nand br');
    expect(await closeForRestart(mine), isTrue);
    final again = await traceWait(
      FrbCore.openLocal(dataDir: '${root.path}/alice', localOnly: true),
    );
    mine = await window(again, 'second');
    await _notes(again.notes, () => again.notes.list?.rows.length == 1);
    await tester.pumpAndSettle();
    await picture(tester, 'notes');
    await tester.tap(byId(ident('note-entry', note)));
    await _notes(again.notes, () => again.notes.open?.canType ?? false);
    await tester.pumpAndSettle();
    expect(shown(), 'Shopping\nmilk 🥛\nand br');
    await tester.tap(find.byTooltip('All notes'));
    await tester.pumpAndSettle();
    expect(find.text('Shopping'), findsOneWidget);

    // The node is gone, so neither it nor the disk takes these words.
    await tester.tap(byId('new-note'));
    await tester.pumpAndSettle();
    await traceWait(closeSession(sessionId: again.opened.sessionId));
    await tester.enterText(field, 'and cheese');
    await expectLater(
      traceWait(closeWindow(again, () async {})),
      throwsA(
        isA<CoreFailure>().having(
          (e) => e.reason,
          'reason',
          contains('and cheese'),
        ),
      ),
    );

    await traceWait(mine.core.close());
    mine.dispose();
    await traceWait(bob.close());
  });
}
