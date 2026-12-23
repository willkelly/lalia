// Shared notes in the window, driven the way a person drives them, on
// the reference core: the flows W04 (Shared notes) and P05 (Keep a
// shared document current) of the interaction reference, and whatever
// a person, another author, the network and the core do in any order.

import 'package:flutter/gestures.dart' show PointerDeviceKind;
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart' hide text;
import 'package:lalia/core/links.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/key_fence.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/notes_sync.dart';
import 'package:lalia/ui/store.dart';

import 'support/app.dart';
import 'support/hegel.dart';
import 'support/invariants.dart';
import 'support/room.dart' show tabTo;
import 'support/wire.dart';

final key = noteLink('#dev', 'notes');

/// The app on [wire] in a window of [size].
Future<Store> pumpOn(
  WidgetTester tester,
  Wire wire, {
  Size size = const Size(1280, 800),
  Object? name,
  bool disposeAtEnd = true,
  bool passOn = false,
}) async {
  tester.view.devicePixelRatio = 1;
  tester.view.physicalSize = size;
  addTearDown(tester.view.reset);
  final store = Store(wire, clientId: 't');
  if (disposeAtEnd) addTearDown(store.dispose);
  await tester.pumpWidget(
    LaliaApp(key: ValueKey(name), store: store, passOn: passOn),
  );
  await tester.pump();
  return store;
}

Finder get field => find.descendant(
  of: byId('note:#dev:notes'),
  matching: find.byType(TextField),
);

TextEditingController shown(WidgetTester tester) =>
    tester.widget<TextField>(field).controller!;

/// The platform reports [text] with [base] to [extent] selected.
Future<void> edit(
  WidgetTester tester,
  String text,
  int base, [
  int? extent,
]) async {
  tester.testTextInput.updateEditingValue(
    TextEditingValue(
      text: text,
      selection: TextSelection(baseOffset: base, extentOffset: extent ?? base),
    ),
  );
  await tester.pump();
}

Future<void> tapId(WidgetTester tester, String id) async {
  await tester.ensureVisible(byId(id));
  await tester.pump();
  await tester.tap(byId(id));
  await tester.pump();
  await tester.pump();
}

Finder status(String label) => find.descendant(
  of: byId('note-status:#dev:notes'),
  matching: label.startsWith('Sav') ? find.byTooltip(label) : find.text(label),
);

Doc docOf(ReferenceMachine machine) => machine
    .handle({'op': 'snapshot'})
    .docs!
    .firstWhere((d) => d.chat == '#dev');

const big = Size(1600, 900);

Command mira(int at, int delete, String insert) => Command.edited(
  chat: '#dev',
  id: 'notes',
  author: 'mira',
  at: at,
  delete: delete,
  insert: insert,
);

Snapshot withDocs(Snapshot said, List<Doc>? docs, {int? seq, String? error}) =>
    Snapshot(
      rev: said.rev,
      seq: seq,
      error: error,
      errorKind: error == null ? null : 'busy',
      online: said.online,
      simulated: true,
      chats: said.chats,
      rows: said.rows,
      docs: docs,
    );

/// Ctrl+Z, or with [again] Ctrl+Shift+Z.
Future<void> undo(WidgetTester tester, {bool again = false}) async {
  await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
  if (again) await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
  await tester.sendKeyEvent(LogicalKeyboardKey.keyZ);
  if (again) await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
  await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
  await tester.pump();
  await tester.pump();
}

bool wellFormedText(String s) {
  for (var i = 0; i < s.length; i++) {
    final u = s.codeUnitAt(i);
    if (u >= 0xD800 && u <= 0xDBFF) {
      if (i + 1 >= s.length) return false;
      final v = s.codeUnitAt(i + 1);
      if (v < 0xDC00 || v > 0xDFFF) return false;
      i++;
    } else if (u >= 0xDC00 && u <= 0xDFFF) {
      return false;
    }
  }
  return true;
}

void main() {
  for (final result in ['committed', 'reset']) {
    testWidgets(
      'GTK $result after the note has been replaced by a chat',
      (tester) async {
        final wire = Wire(ReferenceMachine());
        final messenger = tester.binding.defaultBinaryMessenger;
        messenger.setMockDecodedMessageHandler(keyFence, (_) async => 'idle');
        final store = await pumpOn(tester, wire);
        store.dispatch(const OpenNote('#dev', 'notes'));
        await tester.pumpAndSettle();
        await edit(tester, 'ax9', 2, 1);
        tester.testTextInput.updateEditingValue(
          const TextEditingValue(
            text: 'a가9',
            selection: TextSelection.collapsed(offset: 2),
            composing: TextRange(start: 1, end: 2),
          ),
        );
        // GTK replies after the frame that disposed the editor.
        final reset = tester.binding.endOfFrame.then((_) => result);
        messenger.setMockDecodedMessageHandler(keyFence, (_) => reset);
        store.dispatch(const SelectChat('#general'));
        expect(docOf(wire.machine).text, 'ax9');
        wire.happen(mira(0, 0, 'm'));
        await tester.pumpAndSettle();
        expect(field, findsNothing);
        expect(typingIn(tester), ['#general']);
        final committed = result == 'committed';
        expect(docOf(wire.machine).text, committed ? 'ma가9' : 'max9');
        expect(wire.ops('edit'), hasLength(committed ? 2 : 1));
        expect(store.state.conv('#general').draft, isEmpty);
      },
      variant: TargetPlatformVariant.only(TargetPlatform.linux),
    );
  }

  testWidgets(
    'GTK reset commits belong to their original chat and shared note',
    (tester) async {
      final wire = Wire(ReferenceMachine());
      final messenger = tester.binding.defaultBinaryMessenger;
      messenger.setMockDecodedMessageHandler(keyFence, (_) async => 'idle');
      final store = await pumpOn(tester, wire, size: big);
      store.dispatch(const OpenNote('#dev', 'notes', beside: true));
      await tester.pumpAndSettle();
      expect(typingIn(tester), ['#general']);

      Future<void> switchWithCandidate(String candidate, String to) async {
        tester.testTextInput.updateEditingValue(
          TextEditingValue(
            text: candidate,
            selection: const TextSelection.collapsed(offset: 1),
            composing: const TextRange(start: 0, end: 1),
          ),
        );
        expect(wire.ops('edit'), isEmpty);
        var pending = true;
        messenger.setMockDecodedMessageHandler(keyFence, (message) async {
          if (!pending) return 'idle';
          pending = false;
          expect(message, 'reset');
          return 'committed';
        });
        store.dispatch(FocusItem(to));
        await tester.pumpAndSettle();
        expect(typingIn(tester), [to]);
      }

      await switchWithCandidate('가', key);
      expect(store.state.conv('#general').draft, '가');
      expect(shown(tester).text, isEmpty);
      await switchWithCandidate('나', '#general');
      expect(docOf(wire.machine).text, '나');
      expect(wire.ops('edit'), hasLength(1));
      expect(store.state.conv('#general').draft, '가');
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'GTK note previews stay off the wire through Escape, blur and commit',
    (tester) async {
      tester.binding.defaultBinaryMessenger.setMockDecodedMessageHandler(
        keyFence,
        (_) async => 'reset',
      );
      final wire = Wire(ReferenceMachine());
      final store = await pumpOn(tester, wire, size: big);
      store.dispatch(const OpenNote('#dev', 'notes', beside: true));
      store.dispatch(FocusItem(key));
      await tester.pumpAndSettle();
      await edit(tester, 'a😀b', 3, 1);
      const preview = TextEditingValue(
        text: 'a´b',
        selection: TextSelection.collapsed(offset: 2),
        composing: TextRange(start: 1, end: 2),
      );
      final c = shown(tester);
      final before = c.value;
      expect(wire.ops('edit'), hasLength(1));
      for (final leave in ['escape', 'picker', 'focus', 'commit']) {
        tester.testTextInput.updateEditingValue(preview);
        store.dispatch(const DraftChanged('#general', 'keep', 4, 4));
        await tester.pump();
        expect(c.value, preview);
        expect(store.state.notes[key]!.text, before.text);
        expect(wire.ops('edit'), hasLength(1));
        if (leave == 'commit') break;
        if (leave == 'focus') {
          expect(composer('#general'), findsNothing);
          await tester.tap(pane('#general'));
          await tester.pumpAndSettle();
          expect(typingIn(tester), ['#general']);
          store.dispatch(FocusItem(key));
        } else {
          if (leave == 'picker') {
            store.dispatch(const OpenPicker());
            await tester.pumpAndSettle();
            expect(store.state.dialog, isA<PickerDialog>());
          }
          await tester.sendKeyEvent(LogicalKeyboardKey.escape);
        }
        await tester.pumpAndSettle();
        expect(typingIn(tester), [key]);
        expect(c.value, before, reason: leave);
        expect(wire.ops('edit'), hasLength(1));
      }
      // GTK simple first empties the composing range, then commits.
      // The temporarily missing selection is not a deletion to share.
      tester.testTextInput.updateEditingValue(
        const TextEditingValue(
          text: 'ab',
          selection: TextSelection.collapsed(offset: 1),
        ),
      );
      expect(wire.ops('edit'), hasLength(1));
      await edit(tester, 'aéb', 2);
      expect(docOf(wire.machine).text, 'aéb');
      expect(wire.ops('edit'), hasLength(2));
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  for (final stopped in [true, false]) {
    testWidgets(
      'a browser edit ${stopped ? 'for a stopped chat' : 'still composing'} '
      'cannot reappear in the note on blur',
      (tester) async {
        final store = await pumpApp(tester, size: big, passOn: true);
        store.dispatch(const OpenNote('#dev', 'notes', beside: true));
        store.dispatch(FocusItem(key));
        await tester.pump();
        await tester.pump();
        await edit(tester, 'note', 4);
        if (stopped) store.dispatch(const CoreStopped('gone'));
        store.dispatch(const FocusItem('#general'));
        tester.testTextInput.updateEditingValue(
          TextEditingValue(
            text: 'notex',
            selection: const TextSelection.collapsed(offset: 5),
            composing: stopped
                ? TextRange.empty
                : const TextRange(start: 4, end: 5),
          ),
        );
        if (stopped) expect(shown(tester).text, 'note');
        await tester.pump();
        await tester.pump();
        expect(typingIn(tester), ['#general']);
        expect(shown(tester).text, 'note');
        expect(store.state.notes[key]!.text, 'note');
        expect(store.state.conv('#general').draft, isEmpty);
        await tester.tap(field);
        await tester.pump();
        final text = shown(tester).text;
        await edit(tester, '$text!', text.length + 1);
        expect(store.state.notes[key]!.text, 'note!');
      },
    );
  }

  testWidgets('native Enter before focus moves replaces the note selection '
      'and never inserts a newline in the chat', (tester) async {
    final store = await pumpApp(tester, size: big);
    store.dispatch(const OpenNote('#dev', 'notes', beside: true));
    store.dispatch(NoteInput(key, const Typed('a😀b', 3, 1)));
    store.dispatch(const DraftChanged('#general', 'keep', 4, 4));
    await tester.pump();
    await tester.pump();
    store.dispatch(FocusItem(key));
    expect(typingIn(tester), ['#general']);
    expect(await tester.sendKeyDownEvent(LogicalKeyboardKey.enter), isTrue);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    await tester.pump();
    expect(typingIn(tester), [key]);
    expect(shown(tester).text, 'a\nb');
    expect(shown(tester).selection, const TextSelection.collapsed(offset: 2));
    expect(store.state.conv('#general').draft, 'keep');
    expect(store.state.rowsOf('#general'), isEmpty);
  });

  testWidgets('browser typing follows focus between a chat and a note '
      'before the next frame', (tester) async {
    final store = await pumpApp(tester, size: big, passOn: true);
    store.dispatch(const OpenNote('#dev', 'notes', beside: true));
    store.dispatch(const DraftChanged('#general', 'chat', 4, 4));
    await tester.pump();
    await tester.pump();
    expect(typingIn(tester), ['#general']);
    store.dispatch(FocusItem(key));
    await edit(tester, 'chat😀', 6);
    await tester.pump();
    expect(typingIn(tester), [key]);
    expect(shown(tester).text, '😀');
    expect(store.state.conv('#general').draft, 'chat');

    store.dispatch(const JumpStart());
    await edit(tester, '😀1', 3);
    store.dispatch(const JumpCancel());
    expect(shown(tester).text, '😀');
    expect(store.state.notes[key]!.text, '😀');

    store.dispatch(const FocusItem('#general'));
    tester.testTextInput.updateEditingValue(
      const TextEditingValue(
        text: '😀!',
        selection: TextSelection.collapsed(offset: 3),
        composing: TextRange(start: 2, end: 3),
      ),
    );
    expect(await tester.sendKeyEvent(LogicalKeyboardKey.enter), isFalse);
    expect(store.state.conv('#general').draft, 'chat');
    tester.testTextInput.updateEditingValue(
      const TextEditingValue(
        text: '😀!',
        selection: TextSelection.collapsed(offset: 3),
      ),
    );
    expect(store.state.conv('#general').draft, 'chat!');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    await tester.pump();
    expect(typingIn(tester), ['#general']);
    expect(store.state.rowsOf('#general').last.text, 'chat!');
    expect(store.state.notes[key]!.text, '😀');
    expect(shown(tester).text, '😀');
  });

  testWidgets('W04: a note is opened, written in beside the chat and '
      'edited by Mira', (tester) async {
    final handle = tester.ensureSemantics();
    final wire = Wire(ReferenceMachine());
    final store = await pumpOn(tester, wire);
    await tapId(tester, 'chat:#dev');
    await tester.enterText(composer('#dev'), 'not yet');
    final rows = store.state.core.rows.length;

    // Open: the note, its audience and its editors.
    await tapId(tester, 'doc:#dev:notes');
    expect(store.state.activeChat, key);
    expect(
      find.descendant(
        of: byId(ident('pane', key)),
        matching: find.text('Meetup notes'),
      ),
      findsOneWidget,
    );
    expect(find.text('Shared with #dev'), findsOneWidget);
    expect(textIn('note-editor:#dev:notes:will', 'will'), findsOneWidget);
    expect(textIn('note-editor:#dev:notes:mira', 'mira'), findsOneWidget);
    expect(status('Saved on this device'), findsOne);
    expect(typingIn(tester), [key], reason: 'the note has the keyboard');
    checkScreen(tester, store.state, 'note open');

    // Edit: what is typed is the note at once, and Enter is a line of
    // it and no message.
    await edit(tester, 'Bring extension cord', 20);
    expect(store.state.notes[key]!.text, 'Bring extension cord');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(store.state.core.rows.length, rows);
    expect(store.state.pending, isEmpty);
    await edit(tester, 'Bring extension cord\n', 21);
    expect(docOf(wire.machine).text, 'Bring extension cord\n');
    expect(status('Saved on this device · Waiting to sync'), findsOne);
    // How it reads is beside how it is written.
    expect(
      textIn('note-preview:#dev:notes', 'Bring extension cord'),
      findsOneWidget,
    );

    // Mira edits while part of the sentence is selected.
    await edit(tester, 'Bring extension cord\n', 6, 15);
    await tapId(tester, 'sim:note');
    expect(shown(tester).text, 'Mira was here.\nBring extension cord\n');
    expect(
      shown(tester).selection,
      const TextSelection(baseOffset: 21, extentOffset: 30),
    );
    expect(shown(tester).selection.textInside(shown(tester).text), 'extension');
    // One paragraph, as two lines with nothing between them read.
    expect(
      find.descendant(
        of: byId('note-preview:#dev:notes'),
        matching: find.textContaining('Mira was here.'),
      ),
      findsOne,
    );
    expect(status('Saved on this device · Waiting to sync'), findsOne);
    // The channel's draft is where it was, unsent.
    expect(store.state.conv('#dev').draft, 'not yet');
    expect(store.state.core.rows.length, rows);

    // Close: the chat it was opened from is back, with the keyboard
    // and its draft.  Reopen: the note and its status are as they were.
    await chord(tester, LogicalKeyboardKey.comma, alt: true, shift: true);
    await tester.pump();
    await tester.pump();
    expect(store.state.activeChat, '#dev');
    expect(typingIn(tester), ['#dev']);
    expect(
      tester.widget<TextField>(composer('#dev')).controller!.text,
      'not yet',
    );
    await tapId(tester, 'doc:#dev:notes');
    expect(shown(tester).text, 'Mira was here.\nBring extension cord\n');
    expect(
      shown(tester).selection,
      const TextSelection(baseOffset: 21, extentOffset: 30),
    );
    expect(status('Saved on this device · Waiting to sync'), findsOne);
    checkInvariants(store.state, 'reopened');
    checkScreen(tester, store.state, 'reopened');
    expect(tester.takeException(), isNull);
    handle.dispose();
  });

  testWidgets(
    'the keyboard context menu opens a note beside an unfinished chat',
    (tester) async {
      final store = await pumpOn(tester, Wire(ReferenceMachine()));
      await tapId(tester, 'chat:#dev');
      await tester.enterText(composer('#dev'), 'unfinished');
      await tabTo(tester, 'doc:#dev:notes');
      await chord(tester, LogicalKeyboardKey.f10, shift: true);
      await tester.pumpAndSettle();
      await tester.tap(find.text('Open beside'));
      await tester.pumpAndSettle();
      expect(store.state.visible(key), isTrue);
      expect(store.state.activeChat, '#dev');
      expect(store.state.conv('#dev').draft, 'unfinished');
    },
  );

  testWidgets('a note opens beside a chat, closes like any pane, and a link '
      'in a message opens it', (tester) async {
    final handle = tester.ensureSemantics();
    final wire = Wire(ReferenceMachine());
    final store = await pumpOn(tester, wire, size: const Size(1600, 900));
    await tapId(tester, 'chat:#dev');
    await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
    await tapId(tester, 'doc:#dev:notes');
    await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
    expect(
      [for (final item in store.state.visibleItems) item.chat],
      ['#dev', key],
    );
    checkScreen(tester, store.state, 'beside');
    // What was opened beside does not take the keyboard; a click does.
    expect(typingIn(tester), ['#dev']);
    await tester.tap(field);
    await tester.pump();
    await tester.pump();
    expect(typingIn(tester), [key]);
    await edit(tester, 'x', 1);
    await tester.tap(find.byTooltip('Close Meetup notes'));
    await tester.pump();
    await tester.pump();
    expect(store.state.isOpen(key), isFalse);
    expect(typingIn(tester), ['#dev']);
    // Someone posts a link to the note.
    say(store, '#dev', 'm1', 'notes are at $key');
    await tester.pump();
    await tester.tap(find.text(key));
    await tester.pump();
    await tester.pump();
    expect(store.state.activeChat, key);
    expect(shown(tester).text, 'x');
    checkInvariants(store.state, 'link');
    checkScreen(tester, store.state, 'link');
    handle.dispose();
  });

  testWidgets('P05: edits made offline, Mira\'s, receipts and lost access '
      'each show as what they are', (tester) async {
    final handle = tester.ensureSemantics();
    final wire = Wire(ReferenceMachine());
    final store = await pumpOn(tester, wire);
    NotesSync note() => store.state.notes[key]!;
    await tapId(tester, 'doc:#dev:notes');
    // Opening shows the title, the audience and that it can be edited.
    expect(find.text('Shared with #dev'), findsOneWidget);
    expect(note().editable, isTrue);
    expect(store.state.online, isFalse);

    // Edited offline: saved here, and waiting.
    await edit(tester, '- [ ] cable\n', 12);
    expect(status('Saved on this device · Waiting to sync'), findsOne);
    final mine = note().revision;

    // Mira's change arrives and is merged.  It acknowledges nothing.
    final before = wire.machine.handle({'op': 'snapshot'});
    wire.happen(
      Command.edited(
        chat: '#dev',
        id: 'notes',
        author: 'mira',
        at: 0,
        delete: 0,
        insert: '- [ ] tape\n',
      ),
    );
    await tester.pump();
    expect(shown(tester).text, '- [ ] tape\n- [ ] cable\n');
    expect(shown(tester).selection.baseOffset, 23);
    expect(status('Saved on this device · Waiting to sync'), findsOne);

    // An older word from the core, heard again, changes nothing.
    store.dispatch(CoreSnapshot(before));
    await tester.pump();
    expect(shown(tester).text, '- [ ] tape\n- [ ] cable\n');

    // A peer has it; that the note is retained is said apart.
    wire.happen(Command.online(true));
    wire.happen(
      Command.docReceipt(
        chat: '#dev',
        id: 'notes',
        revision: mine,
        kind: 'peer',
      ),
    );
    await tester.pump();
    expect(status('Saved on this device · Shared with a peer'), findsOne);
    wire.happen(
      Command.docReceipt(
        chat: '#dev',
        id: 'notes',
        revision: mine,
        kind: 'history',
      ),
    );
    await tester.pump();
    expect(
      status('Saved on this device · Shared with a peer · Retained'),
      findsOne,
    );
    // Both edits are there exactly once, here and at the core.
    for (final text in [shown(tester).text, docOf(wire.machine).text]) {
      expect('cable'.allMatches(text), hasLength(1));
      expect('tape'.allMatches(text), hasLength(1));
    }

    // A box ticked where the note reads is an edit like any other.
    await tester.tap(find.byType(Checkbox).first);
    await tester.pump();
    expect(docOf(wire.machine).text, '- [x] tape\n- [ ] cable\n');

    // Access is taken away with an edit on its way: the text stays in
    // the note, marked as not shared, and is not published.
    wire.hold = true;
    await edit(tester, '- [x] tape\n- [ ] cable\n- [ ] glue\n', 34);
    wire.machine.handleLine(
      Command.docAccess(chat: '#dev', id: 'notes', editable: false).encode(),
    );
    expect(status('Saving…'), findsOne);
    wire.deliverAll();
    await tester.pump();
    expect(status('Not shared: you can no longer edit this note'), findsOne);
    expect(shown(tester).text, contains('glue'));
    expect(docOf(wire.machine).text, isNot(contains('glue')));
    // It cannot be typed into now, and can still be read and selected.
    await edit(tester, 'all gone', 0);
    expect(shown(tester).text, contains('glue'));
    expect(note().text, contains('glue'));
    // Nor does Mira's next change take the copy away.
    wire.hold = false;
    wire.happen(
      Command.edited(
        chat: '#dev',
        id: 'notes',
        author: 'mira',
        at: 0,
        delete: 0,
        insert: '# List\n',
      ),
    );
    await tester.pump();
    expect(shown(tester).text, '- [x] tape\n- [ ] cable\n- [ ] glue\n');
    expect(note().facts!.text, '# List\n- [x] tape\n- [ ] cable\n');
    expect(find.text('List'), findsWidgets, reason: 'the title follows');
    // Closed and opened again, the copy is still there.
    await tapId(tester, 'chat:#general');
    await tapId(tester, 'doc:#dev:notes');
    expect(shown(tester).text, contains('glue'));
    expect(status('Not shared: you can no longer edit this note'), findsOne);
    expect(
      wire.ops('edit').where((e) => '${e['text']}'.contains('glue')),
      hasLength(1),
    );
    checkScreen(tester, store.state, 'revoked');
    expect(tester.takeException(), isNull);
    handle.dispose();
  });

  testWidgets('refused text shows as not shared with a way to send it again', (
    tester,
  ) async {
    final handle = tester.ensureSemantics();
    final wire = Wire(ReferenceMachine());
    final store = await pumpOn(tester, wire);
    await tapId(tester, 'doc:#dev:notes');
    wire.hold = true;
    await edit(tester, 'kept', 4);
    final seq = wire.seqs('edit').single;
    wire.waiting.clear();
    expect(byId('note-retry:#dev:notes'), findsNothing);
    final said = wire.machine.handle({'op': 'snapshot'});
    store.dispatch(
      CoreSnapshot(
        Snapshot(
          rev: said.rev,
          seq: seq,
          error: 'come back later',
          errorKind: 'busy',
          online: said.online,
          simulated: true,
          chats: said.chats,
          rows: said.rows,
          docs: said.docs,
        ),
      ),
    );
    await tester.pump();
    expect(status('Not shared: come back later'), findsOne);
    expect(shown(tester).text, 'kept');
    // It stays so, whatever else happens, until the person says.
    wire.hold = false;
    wire.happen(Command.online(true));
    await tester.pump();
    expect(status('Not shared: come back later'), findsOne);
    expect(wire.ops('edit'), hasLength(1));
    // The sidebar marks the note while it is somewhere else.
    await tapId(tester, 'chat:#general');
    expect(
      tester.getSemantics(byId('doc:#dev:notes')).label,
      contains('not shared'),
    );
    await tapId(tester, 'doc:#dev:notes');
    await tester.tap(byId('note-retry:#dev:notes'));
    await tester.pump();
    expect(wire.ops('edit'), hasLength(2));
    expect(docOf(wire.machine).text, 'kept');
    expect(byId('note-retry:#dev:notes'), findsNothing);
    expect(status('Saved on this device · Waiting to sync'), findsOne);
    handle.dispose();
  });

  testWidgets('a retired draft can be copied or discarded, never retried', (
    tester,
  ) async {
    final wire = Wire(ReferenceMachine());
    final store = await pumpOn(tester, wire, size: const Size(700, 600));
    store.dispatch(const OpenNote('#dev', 'notes'));
    await tester.pump();
    await tester.showKeyboard(field);
    wire.hold = true;
    await edit(tester, 'sent', 4);
    await edit(tester, 'sent + newer', 12);
    final seq = wire.seqs('edit').single;
    wire.waiting.clear();
    wire.hold = false;
    wire.happen(mira(0, 0, 'theirs'));
    final said = wire.machine.handle({'op': 'snapshot'});
    store.dispatch(
      CoreSnapshot(
        Snapshot(
          rev: said.rev,
          seq: seq,
          error: 'retired',
          errorKind: 'base',
          online: said.online,
          simulated: true,
          chats: said.chats,
          rows: said.rows,
          docs: said.docs,
        ),
      ),
    );
    // Both keys arrive on the old field before the next frame.
    tester.testTextInput.updateEditingValue(
      const TextEditingValue(text: 'sent + newer?'),
    );
    await edit(tester, 'sent + newer?!', 14);
    expect(shown(tester).text, 'theirs');
    final copy = find.descendant(
      of: byId('note-kept:#dev:notes'),
      matching: find.byType(SelectableText),
    );
    expect(tester.widget<SelectableText>(copy).data, 'sent + newer?!');
    final second = find.descendant(
      of: byId('note-kept:#dev:notes:1'),
      matching: find.byType(SelectableText),
    );
    expect(second, findsNothing);
    expect(byId('note-retry:#dev:notes'), findsNothing);
    expect(wire.ops('edit'), hasLength(1));
    await tester.showKeyboard(field);
    await edit(tester, 'theirs!', 7);
    expect(wire.ops('edit').last['text'], 'theirs!');
    expect(tester.widget<SelectableText>(copy).data, 'sent + newer?!');
    await tapId(tester, 'note-discard:#dev:notes');
    expect(tester.widget<SelectableText>(copy).data, 'sent + newer?!');
    await tapId(tester, 'note-cancel-discard:#dev:notes');
    expect(byId('note-confirm-discard:#dev:notes'), findsNothing);
    expect(tester.widget<SelectableText>(copy).data, 'sent + newer?!');
    await tapId(tester, 'note-discard:#dev:notes');
    // An unrelated stale field arrives while the question is open.
    store.dispatch(
      NoteInput(key, const Typed('other', 5, 5, drawn: -1, from: 'old')),
    );
    await tester.pump();
    expect(tester.widget<SelectableText>(second).data, 'other');
    await tapId(tester, 'note-confirm-discard:#dev:notes');
    expect(second, findsNothing);
    expect(tester.widget<SelectableText>(copy).data, 'other');
    await tapId(tester, 'note-discard:#dev:notes');
    await tapId(tester, 'note-confirm-discard:#dev:notes');
    expect(copy, findsNothing);
    expect(shown(tester).text, 'theirs!');
    expect(wire.ops('edit'), hasLength(2));
  });

  testWidgets('wide note modes preserve selection, editing and chat drafts', (
    tester,
  ) async {
    final wire = Wire(ReferenceMachine());
    final store = await pumpOn(tester, wire, size: const Size(1400, 800));
    store.dispatch(const DraftChanged('#dev', 'draft', 5, 5));
    store.dispatch(const OpenNote('#dev', 'notes'));
    await tester.pumpAndSettle();
    await edit(tester, 'Make a plan', 7, 11);
    final preview = byId('note-preview:#dev:notes');
    expect(preview, findsOneWidget);
    await tester.tap(find.text('Write'));
    await tester.pumpAndSettle();
    expect(preview, findsNothing);
    final width = tester.getSize(field).width;
    tester.view.physicalSize = const Size(600, 800);
    await tester.pumpAndSettle();
    expect(find.text('Split'), findsNothing);
    tester.view.physicalSize = const Size(1400, 800);
    await tester.pumpAndSettle();
    expect(preview, findsNothing);
    expect(tester.getSize(field).width, width);
    await tester.tap(find.text('Split'));
    await tester.pumpAndSettle();
    expect(tester.getSize(field).width, lessThan(width));
    expect(preview, findsOneWidget);
    await tester.tap(find.text('Preview'));
    await tester.pumpAndSettle();
    expect(field, findsNothing);
    wire.happen(mira(0, 0, 'Today: '));
    await tester.pump();
    expect(textIn('note-preview:#dev:notes', 'Today: Make a plan'), findsOne);
    await tester.tap(find.text('Write'));
    await tester.pumpAndSettle();
    final editor = shown(tester);
    expect(editor.selection.textInside(editor.text), 'plan');
    expect(wire.ops('edit'), hasLength(1));
    tester.testTextInput.enterText('Today: Make a list');
    await tester.pump();
    expect(store.state.notes[key]!.text, 'Today: Make a list');
    expect(store.state.conv('#dev').draft, 'draft');
  });

  testWidgets('a narrow pane shows the source or how it reads, by a button', (
    tester,
  ) async {
    final handle = tester.ensureSemantics();
    final wire = Wire(ReferenceMachine());
    final store = await pumpOn(tester, wire, size: const Size(700, 600));
    store.dispatch(const OpenNote('#dev', 'notes'));
    await tester.pump();
    await tester.pump();
    await edit(tester, '# Plan\n', 7);
    expect(field, findsOneWidget);
    expect(byId('note-preview:#dev:notes'), findsNothing);
    await tester.tap(find.byTooltip('Show preview'));
    await tester.pump();
    expect(field, findsNothing);
    expect(textIn('note-preview:#dev:notes', 'Plan'), findsOneWidget);
    checkScreen(tester, store.state, 'reading');
    // Mira's change shows there too.
    wire.happen(
      Command.edited(
        chat: '#dev',
        id: 'notes',
        author: 'mira',
        at: 7,
        delete: 0,
        insert: 'by Mira\n',
      ),
    );
    await tester.pump();
    expect(textIn('note-preview:#dev:notes', 'by Mira'), findsOneWidget);
    await tester.tap(find.byTooltip('Show source'));
    await tester.pump();
    await tester.pump();
    expect(shown(tester).text, '# Plan\nby Mira\n');
    expect(shown(tester).selection.baseOffset, 7);
    checkScreen(tester, store.state, 'writing');
    expect(tester.takeException(), isNull);
    handle.dispose();
  });

  testWidgets('where another editor is shows in the text and by name', (
    tester,
  ) async {
    final handle = tester.ensureSemantics();
    final wire = Wire(ReferenceMachine());
    final store = await pumpOn(tester, wire);
    await tapId(tester, 'doc:#dev:notes');
    await edit(tester, 'one two three', 0);
    // The reference core does not say where Mira is; a core that does:
    final said = wire.machine.handle({'op': 'snapshot'});
    Doc placed(Doc d) => Doc(
      chat: d.chat,
      id: d.id,
      title: d.title,
      text: d.text,
      revision: d.revision,
      saved: d.saved,
      pending: d.pending,
      shared: d.shared,
      retained: d.retained,
      editable: d.editable,
      editors: d.editors,
      from: d.from,
      splices: d.splices,
      lastEdit: d.lastEdit,
      selections: d.chat == '#dev'
          ? const [Selection(member: 'mira', anchor: 4, head: 7)]
          : const [],
    );
    store.dispatch(
      CoreSnapshot(
        Snapshot(
          rev: said.rev,
          online: said.online,
          simulated: true,
          chats: said.chats,
          rows: said.rows,
          docs: [for (final d in said.docs!) placed(d)],
        ),
      ),
    );
    await tester.pump();
    expect(
      tester.getSemantics(byId('note-editor:#dev:notes:mira')).label,
      'mira, here now',
    );
    List<String> marked() {
      final span = shown(
        tester,
      ).buildTextSpan(context: tester.element(field), withComposing: false);
      return [
        for (final part in span.children!.cast<TextSpan>())
          if (part.style?.backgroundColor != null) part.text!,
      ];
    }

    expect(marked(), ['two']);
    // What is typed before it moves it along, before the core has
    // said anything more.
    wire.hold = true;
    await edit(tester, 'and one two three', 4);
    expect(marked(), ['two']);
    expect(store.state.notes[key]!.others.single.anchor, 8);
    handle.dispose();
  });

  testWidgets('Ctrl+Z after the other author\'s text arrived does not take '
      'her text out of the note', (tester) async {
    final wire = Wire(ReferenceMachine());
    final store = await pumpOn(tester, wire, size: big);
    await tapId(tester, 'doc:#dev:notes');
    await edit(tester, 'abc', 3);
    // The field's undo history takes a value after half a second.
    await tester.pump(const Duration(milliseconds: 600));
    wire.happen(mira(0, 0, 'Mira was here.\n'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 600));
    expect(shown(tester).text, 'Mira was here.\nabc');
    await undo(tester);
    await tester.pump(const Duration(milliseconds: 600));
    final after = [
      shown(tester).text,
      store.state.notes[key]!.text,
      docOf(wire.machine).text,
    ];
    expect(after, everyElement('Mira was here.\n'));
    // And what was taken back is made again.
    await undo(tester, again: true);
    expect([
      shown(tester).text,
      store.state.notes[key]!.text,
      docOf(wire.machine).text,
    ], everyElement('Mira was here.\nabc'));
    expect(typingIn(tester), [key]);
  });

  testWidgets('Ctrl+Z twice after the other author\'s text arrived does not '
      'take her text out of the note', (tester) async {
    final wire = Wire(ReferenceMachine());
    final store = await pumpOn(tester, wire, size: big);
    await tapId(tester, 'doc:#dev:notes');
    await edit(tester, 'abc', 3);
    await tester.pump(const Duration(milliseconds: 600));
    await edit(tester, 'abcdef', 6);
    await tester.pump(const Duration(milliseconds: 600));
    wire.happen(mira(0, 0, 'Mira was here.\n'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 600));
    await undo(tester);
    await tester.pump(const Duration(milliseconds: 600));
    await undo(tester);
    await tester.pump(const Duration(milliseconds: 600));
    final after = [
      shown(tester).text,
      store.state.notes[key]!.text,
      docOf(wire.machine).text,
    ];
    expect(after, everyElement('Mira was here.\n'));
  });

  testWidgets('another editor\'s caret after an emoji does not cut the emoji '
      'in two on screen', (tester) async {
    final wire = Wire(ReferenceMachine());
    final store = await pumpOn(tester, wire, size: big);
    await tapId(tester, 'doc:#dev:notes');
    await edit(tester, '\u{1F600}x', 3);
    final said = wire.machine.handle({'op': 'snapshot'});
    for (final (anchor, head) in [(2, 2), (1, 1), (1, 3), (0, 1)]) {
      Doc placed(Doc d) => Doc(
        chat: d.chat,
        id: d.id,
        title: d.title,
        text: d.text,
        revision: d.revision,
        saved: d.saved,
        pending: d.pending,
        shared: d.shared,
        retained: d.retained,
        editable: d.editable,
        editors: d.editors,
        from: d.from,
        splices: d.splices,
        lastEdit: d.lastEdit,
        selections: d.chat == '#dev'
            ? [Selection(member: 'mira', anchor: anchor, head: head)]
            : const [],
      );
      store.dispatch(
        CoreSnapshot(withDocs(said, [for (final d in said.docs!) placed(d)])),
      );
      await tester.pump();
      final span = shown(
        tester,
      ).buildTextSpan(context: tester.element(field), withComposing: false);
      final parts = <String>[];
      span.visitChildren((child) {
        if (child is TextSpan && child.text != null) parts.add(child.text!);
        return true;
      });
      expect(
        parts.every(wellFormedText),
        isTrue,
        reason:
            'caret $anchor..$head: spans '
            '${[for (final p in parts) p.codeUnits]}',
      );
      expect(tester.takeException(), isNull);
    }
  });

  testWidgets('another editor\'s selection beyond the text draws without '
      'error', (tester) async {
    final wire = Wire(ReferenceMachine());
    final store = await pumpOn(tester, wire, size: big);
    await tapId(tester, 'doc:#dev:notes');
    await edit(tester, 'ab', 2);
    final said = wire.machine.handle({'op': 'snapshot'});
    Doc placed(Doc d) => Doc(
      chat: d.chat,
      id: d.id,
      title: d.title,
      text: d.text,
      revision: d.revision,
      saved: d.saved,
      pending: d.pending,
      shared: d.shared,
      retained: d.retained,
      editable: d.editable,
      editors: d.editors,
      from: d.from,
      splices: d.splices,
      lastEdit: d.lastEdit,
      selections: const [Selection(member: 'mira', anchor: 50, head: 99)],
    );
    store.dispatch(
      CoreSnapshot(withDocs(said, [for (final d in said.docs!) placed(d)])),
    );
    await tester.pump();
    expect(tester.takeException(), isNull);
    for (final other in store.state.notes[key]!.others) {
      expect(other.anchor, inInclusiveRange(0, 2));
      expect(other.head, inInclusiveRange(0, 2));
    }
  });

  testWidgets('Retry by the keyboard sends once and the keyboard goes back '
      'to the note', (tester) async {
    final wire = Wire(ReferenceMachine());
    final store = await pumpOn(tester, wire, size: big);
    await tapId(tester, 'doc:#dev:notes');
    wire.hold = true;
    await edit(tester, 'kept', 4);
    final seq = wire.seqs('edit').single;
    wire.waiting.clear();
    final said = wire.machine.handle({'op': 'snapshot'});
    store.dispatch(
      CoreSnapshot(
        withDocs(said, said.docs, seq: seq, error: 'come back later'),
      ),
    );
    await tester.pump();
    await tester.pump();
    expect(status('Not shared: come back later'), findsOne);
    expect(typingIn(tester), [key], reason: 'a refusal took the keyboard');
    // Tab from the note reaches Retry within the pane.
    await tabTo(tester, 'note-retry:#dev:notes');
    expect(textIn('note-retry:#dev:notes', 'Retry'), findsOneWidget);
    // The answer is held: pressing again and again offers it once.
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.space);
    await tester.pump();
    await tester.pump();
    expect(wire.ops('edit'), hasLength(2));
    expect(store.state.notes[key]!.text, 'kept', reason: 'Enter was typed');
    expect(byId('note-retry:#dev:notes'), findsNothing);
    expect(typingIn(tester), [
      key,
    ], reason: 'the keyboard is nowhere once Retry is gone');
    wire.hold = false;
    wire.deliverAll();
    await tester.pump();
    expect(docOf(wire.machine).text, 'kept');
  });

  testWidgets('a remote change to a note beside a chat leaves the keyboard '
      'and the draft in the chat', (tester) async {
    final wire = Wire(ReferenceMachine());
    final store = await pumpOn(tester, wire, size: big);
    await tapId(tester, 'chat:#dev');
    await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
    await tapId(tester, 'doc:#dev:notes');
    await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
    expect(typingIn(tester), ['#dev']);
    await tester.enterText(composer('#dev'), 'half a mess');
    final rows = store.state.core.rows.length;
    wire.happen(mira(0, 0, 'Mira was here.\n'));
    await tester.pump();
    await tester.pump();
    expect(shown(tester).text, 'Mira was here.\n');
    expect(typingIn(tester), ['#dev']);
    wire.happen(Command.docAccess(chat: '#dev', id: 'notes', editable: false));
    await tester.pump();
    await tester.pump();
    expect(typingIn(tester), ['#dev']);
    // What is typed next goes to the chat.
    tester.testTextInput.updateEditingValue(
      const TextEditingValue(
        text: 'half a message',
        selection: TextSelection.collapsed(offset: 14),
      ),
    );
    await tester.pump();
    expect(store.state.conv('#dev').draft, 'half a message');
    expect(store.state.notes[key]!.text, 'Mira was here.\n');
    expect(store.state.core.rows.length, rows);
  });

  testWidgets('a remote change while writing in the note leaves the keyboard '
      'in the note, and Enter there sends nothing', (tester) async {
    final wire = Wire(ReferenceMachine());
    final store = await pumpOn(tester, wire, size: big);
    await tapId(tester, 'chat:#dev');
    await tester.enterText(composer('#dev'), 'unsent');
    await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
    await tapId(tester, 'doc:#dev:notes');
    await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
    await tester.tap(field);
    await tester.pump();
    await tester.pump();
    expect(
      typingIn(tester),
      [key],
      reason:
          'active ${store.state.activeChat}, focus '
          '${FocusManager.instance.primaryFocus}',
    );
    final rows = store.state.core.rows.length;
    await edit(tester, 'one', 3);
    wire.happen(mira(0, 0, 'Mira was here.\n'));
    await tester.pump();
    await tester.pump();
    expect(typingIn(tester), [key]);
    for (final enter in [
      LogicalKeyboardKey.enter,
      LogicalKeyboardKey.numpadEnter,
    ]) {
      await tester.sendKeyEvent(enter);
      await tester.pump();
      await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
      await tester.sendKeyEvent(enter);
      await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
      await tester.pump();
    }
    expect(store.state.core.rows.length, rows);
    expect(store.state.pending, isEmpty);
    expect(store.state.conv('#dev').draft, 'unsent');
    expect(typingIn(tester), [key]);
  });

  testWidgets('in a narrow pane showing how the note reads, Enter sends '
      'nothing and the keyboard stays with the note', (tester) async {
    final wire = Wire(ReferenceMachine());
    final store = await pumpOn(tester, wire, size: const Size(700, 600));
    store.dispatch(const SelectChat('#dev'));
    await tester.pump();
    await tester.pump();
    await tester.enterText(composer('#dev'), 'unsent');
    final rows = store.state.core.rows.length;
    store.dispatch(const OpenNote('#dev', 'notes'));
    await tester.pump();
    await tester.pump();
    await edit(tester, '# Plan\n', 7);
    expect(typingIn(tester), [key]);
    // By the keyboard: Tab to the toggle, Enter.
    await tabTo(tester, 'note-toggle:#dev:notes');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    await tester.pump();
    expect(field, findsNothing);
    expect(byId('note-preview:#dev:notes'), findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    await tester.pump();
    expect(store.state.core.rows.length, rows);
    expect(store.state.pending, isEmpty);
    expect(store.state.notes[key]!.text, '# Plan\n');
    expect(tester.takeException(), isNull);
  });

  testWidgets('access taken away and given back while typing: the field '
      'holds what the state holds and the text is shared in the end', (
    tester,
  ) async {
    final wire = Wire(ReferenceMachine());
    final store = await pumpOn(tester, wire, size: big);
    NotesSync note() => store.state.notes[key]!;
    await tapId(tester, 'doc:#dev:notes');
    await edit(tester, 'one', 3);
    wire.hold = true;
    await edit(tester, 'one two', 7);
    wire.machine.handleLine(
      Command.docAccess(chat: '#dev', id: 'notes', editable: false).encode(),
    );
    wire.deliverAll();
    await tester.pump();
    wire.hold = false;
    expect(note().editable, isFalse);
    await edit(tester, 'one two three', 13);
    expect(shown(tester).text, note().text);
    expect(note().text, 'one two');
    wire.happen(Command.docAccess(chat: '#dev', id: 'notes', editable: true));
    await tester.pump();
    await tester.pump();
    expect(note().editable, isTrue);
    expect(shown(tester).text, 'one two');
    expect(docOf(wire.machine).text, 'one');
    expect(byId('note-retry:#dev:notes'), findsOneWidget);
    await edit(tester, 'one two three', 13);
    expect(shown(tester).text, 'one two three');
    expect(docOf(wire.machine).text, 'one two three');
    expect(note().label, startsWith('Saved'));
  });

  for (final change in [false, true]) {
    testWidgets('an omitted refusal keeps the field; type again: $change', (
      tester,
    ) async {
      final wire = Wire(ReferenceMachine());
      final store = await pumpOn(tester, wire, size: big);
      NotesSync note() => store.state.notes[key]!;
      await tapId(tester, 'doc:#dev:notes');
      wire.hold = true;
      await edit(tester, 'precious', 8);
      final seq = wire.seqs('edit').single;
      wire.waiting.clear();
      final said = wire.machine.handle({'op': 'snapshot'});
      // The core answers the edit with an error and no such document.
      store.dispatch(
        CoreSnapshot(
          withDocs(
            said,
            [
              for (final d in said.docs!)
                if (d.chat != '#dev') d,
            ],
            seq: seq,
            error: 'unknown document',
          ),
        ),
      );
      await tester.pump();
      await tester.pump();
      expect(tester.takeException(), isNull);
      expect(note().text, 'precious');
      expect(shown(tester).text, 'precious');
      expect(note().sent, isNull);
      expect(
        status('Not shared · Note unavailable · Editing locally'),
        findsOne,
      );
      expect(byId('note-retry:#dev:notes'), findsNothing);
      expect(typingIn(tester), [key]);
      // Selecting is not a change to the refused text.
      await edit(tester, 'precious', 0, 8);
      expect(
        shown(tester).selection.textInside(shown(tester).text),
        'precious',
      );
      final draft = change ? 'precious!' : 'precious';
      if (change) {
        await edit(tester, draft, draft.length);
        expect(shown(tester).text, draft);
        expect(note().text, draft);
      }
      expect(wire.ops('edit'), hasLength(1));
      // The draft remains reachable after leaving the pane. A new Store
      // owns a different profile; a cached row is local to this one.
      await tapId(tester, 'note-leave:#dev:notes');
      expect(typingIn(tester), ['#dev']);
      await tapId(tester, 'doc:#dev:notes');
      expect(shown(tester).text, draft);
      checkInvariants(store.state, 'unavailable note');
      wire.hold = false;
      wire.happen(const Command.snapshot());
      await tester.pump();
      if (change) {
        expect(find.text('Local draft saved for sharing.'), findsOneWidget);
      } else {
        expect(wire.ops('edit'), hasLength(1));
        expect(byId('note-retry:#dev:notes'), findsOneWidget);
        expect(status('Not shared: unknown document'), findsOne);
        await tapId(tester, 'note-retry:#dev:notes');
      }
      expect(docOf(wire.machine).text, draft);
      expect(wire.ops('edit'), hasLength(2));
    });
  }

  for (final passOn in [false, true]) {
    testWidgets('copy a vanished note before escaping to its chat '
        '(passOn: $passOn)', (tester) async {
      final wire = Wire(ReferenceMachine());
      final store = await pumpOn(tester, wire, size: big, passOn: passOn);
      store.dispatch(const SelectChat('#dev'));
      store.dispatch(const DraftChanged('#dev', 'waiting', 7, 7));
      store.dispatch(const OpenNote('#dev', 'notes', beside: true));
      store.dispatch(FocusItem(key));
      await tester.pump();
      await tester.pump();
      wire.hold = true;
      await edit(tester, 'sent', 4);
      await edit(tester, 'sent\nmore', 9);
      final said = wire.machine.handle({'op': 'snapshot'});
      store.dispatch(CoreSnapshot(withDocs(said, const [])));
      // Before the status is painted, continue in the same connection.
      const draft = 'sent\nmore typing';
      tester.testTextInput.enterText(draft);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pump();
      expect(
        status('Not shared · Note unavailable · Editing locally'),
        findsOne,
      );
      expect(find.text('Esc · Go to #dev'), findsOneWidget);
      expect(
        find.textContaining('may be shared automatically'),
        findsOneWidget,
      );
      expect(typingIn(tester), [key]);
      expect(shown(tester).text, draft);
      expect(store.state.conv('#dev').draft, 'waiting');
      expect(store.state.pending, isEmpty);
      expect(wire.ops('edit'), hasLength(1));

      Object? copied;
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async {
          if (call.method == 'Clipboard.setData') copied = call.arguments;
          return null;
        },
      );
      await chord(tester, LogicalKeyboardKey.keyA, control: true);
      await chord(tester, LogicalKeyboardKey.keyC, control: true);
      expect(copied, {'text': draft});
      expect(typingIn(tester), [key]);
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      if (passOn) {
        // The first key after Escape can replace the old selection
        // before the keyboard has moved.
        tester.testTextInput.enterText('!');
      }
      await tester.pump();
      await tester.pump();
      expect(typingIn(tester), ['#dev']);
      expect(store.state.conv('#dev').draft, passOn ? 'waiting!' : 'waiting');
      tester.testTextInput.enterText('ready');
      await tester.pump();
      expect(store.state.conv('#dev').draft, 'ready');
      expect(shown(tester).text, draft);
      expect(store.state.notes[key]!.text, draft);
      expect(wire.ops('edit'), hasLength(1));
      wire.happen(const Command.snapshot());
      expect(wire.ops('edit'), hasLength(1), reason: 'not the edit receipt');
      wire.deliverAll();
      await tester.pump();
      expect(wire.ops('edit').map((e) => e['text']), ['sent', draft]);
      expect(wire.ops('edit').last['base'], 1);
      expect(docOf(wire.machine).text, draft);
      expect(find.text('Local draft saved for sharing.'), findsOneWidget);
      expect(typingIn(tester), ['#dev']);
    });
  }

  testWidgets('Escape from a vanished note whose chat is gone asks where '
      'to type', (tester) async {
    final wire = Wire(ReferenceMachine());
    final store = await pumpOn(tester, wire, size: const Size(320, 640));
    store.dispatch(const OpenNote('#dev', 'notes'));
    await tester.pump();
    await tester.pump();
    final said = wire.machine.handle({'op': 'snapshot'});
    store.dispatch(
      CoreSnapshot(
        Snapshot(
          rev: said.rev,
          online: said.online,
          chats: [
            for (final chat in said.chats)
              if (chat.id != '#dev') chat,
          ],
          rows: said.rows,
        ),
      ),
    );
    await tester.pump();
    expect(find.text('Esc · Find a chat'), findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pump();
    await tester.pump();
    expect(store.state.dialog, isA<PickerDialog>());
    expect(typingIn(tester), isEmpty);
    await tapId(tester, 'picker:#general');
    expect(typingIn(tester), ['#general']);
  });

  for (final widen in [false, true]) {
    final destination = widen ? 'wide' : 'source';

    Future<void> toggle(
      WidgetTester tester,
      String tooltip, {
      bool browser = false,
    }) async {
      final button = find.byTooltip(tooltip);
      if (browser) {
        await click(tester, button);
        // The preview itself is a non-input focus target. Let the
        // shell finish returning keyboard focus after the click.
        await tester.pump(Duration.zero);
      } else {
        await tester.tap(button, kind: PointerDeviceKind.mouse);
        await tester.pump();
      }
    }

    Future<void> showSource(WidgetTester tester, {bool browser = false}) async {
      if (widen) {
        await chord(
          tester,
          LogicalKeyboardKey.pageDown,
          alt: true,
          shift: true,
        );
      } else {
        await toggle(tester, 'Show source', browser: browser);
      }
      expect(byId('note-preview:#dev:notes'), widen ? findsOne : findsNothing);
    }

    for (final browser in [false, true]) {
      testWidgets('typing after narrow preview → $destination '
          'by ${browser ? 'browser click' : 'mouse'}', (tester) async {
        final store = await pumpApp(tester, passOn: browser);
        store.dispatch(const DraftChanged('#general', 'keep', 4, 4));
        store.dispatch(const OpenNote('#dev', 'notes', beside: true));
        store.dispatch(FocusItem(key));
        await tester.pump();
        await tester.pump();
        await edit(tester, 'plan', 4);

        await toggle(tester, 'Show preview', browser: browser);
        expect(field, findsNothing);
        expect(typingIn(tester), [key]);
        expect(tester.testTextInput.hasAnyClients, isFalse);
        await showSource(tester, browser: browser);
        expect(typingGoesTo(tester, key), isTrue);
        // Sending through the existing client matters: tester.enterText
        // would focus the field and repair a broken connection for us.
        tester.testTextInput.enterText('plan!');
        await tester.pump();
        expect(store.state.notes[key]!.text, 'plan!');
        expect(shown(tester).text, 'plan!');
        if (widen) {
          await chord(
            tester,
            LogicalKeyboardKey.pageUp,
            alt: true,
            shift: true,
          );
          await tester.pump();
          expect(byId('note-preview:#dev:notes'), findsNothing);
          tester.testTextInput.enterText('plan!!');
          await tester.pump();
          expect(store.state.notes[key]!.text, 'plan!!');
        }
        expect(store.state.conv('#general').draft, 'keep');
      });
    }

    testWidgets('narrow preview → $destination with focus on a checkbox', (
      tester,
    ) async {
      final store = await pumpApp(tester);
      store.dispatch(const OpenNote('#dev', 'notes', beside: true));
      store.dispatch(FocusItem(key));
      await tester.pump();
      await tester.pump();
      await edit(tester, '- [ ] plan', 10);
      final node = tester.widget<TextField>(field).focusNode!;
      await toggle(tester, 'Show preview');
      await tabTo(tester, ident('md-check', key, '3'));
      expect(node.hasFocus, isTrue);
      expect(node.hasPrimaryFocus, isFalse);
      await showSource(tester);
      tester.testTextInput.enterText('- [ ] plan!');
      await tester.pump();
      expect(store.state.notes[key]!.text, '- [ ] plan!');
      expect(typingGoesTo(tester, key), isTrue);
      expect(store.state.conv('#general').draft, isEmpty);
    });

    for (final unavailable in [false, true]) {
      testWidgets('narrow preview → $destination while the note is '
          '${unavailable ? 'unavailable' : 'read only'}', (tester) async {
        final wire = Wire(ReferenceMachine());
        final store = await pumpApp(tester, core: wire);
        store.dispatch(const DraftChanged('#general', 'keep', 4, 4));
        store.dispatch(const OpenNote('#dev', 'notes', beside: true));
        store.dispatch(FocusItem(key));
        await tester.pump();
        await tester.pump();
        await edit(tester, 'plan', 4);
        await toggle(tester, 'Show preview');
        if (unavailable) {
          final said = wire.machine.handle({'op': 'snapshot'});
          store.dispatch(CoreSnapshot(withDocs(said, const [])));
        } else {
          wire.happen(
            Command.docAccess(chat: '#dev', id: 'notes', editable: false),
          );
        }
        await tester.pump();
        await showSource(tester);
        expect(
          status(
            unavailable ? 'Note unavailable · Editing locally' : 'Read only',
          ),
          findsOne,
        );
        expect(typingGoesTo(tester, key), isTrue);
        await chord(tester, LogicalKeyboardKey.keyA, control: true);
        expect(shown(tester).selection.textInside(shown(tester).text), 'plan');
        tester.testTextInput.enterText('plan B');
        await tester.sendKeyEvent(LogicalKeyboardKey.enter);
        await tester.pump();
        expect(shown(tester).text, unavailable ? 'plan B' : 'plan');
        expect(wire.ops('edit'), hasLength(1));
        expect(store.state.conv('#general').draft, 'keep');
        expect(store.state.rowsOf('#general'), isEmpty);
        wire.happen(
          unavailable
              ? const Command.snapshot()
              : Command.docAccess(chat: '#dev', id: 'notes', editable: true),
        );
        await tester.pump();
        expect(docOf(wire.machine).text, unavailable ? 'plan B' : 'plan');
        expect(typingGoesTo(tester, key), isTrue);
        tester.testTextInput.enterText('plan!');
        await tester.pump();
        expect(docOf(wire.machine).text, 'plan!');
        expect(store.state.conv('#general').draft, 'keep');
      });
    }
  }

  testWidgets('leaving preview in an inactive note keeps typing in chat', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    store.dispatch(const OpenNote('#dev', 'notes', beside: true));
    store.dispatch(FocusItem(key));
    await tester.pump();
    await tester.pump();
    await edit(tester, 'plan', 4);
    await tester.tap(
      find.byTooltip('Show preview'),
      kind: PointerDeviceKind.mouse,
    );
    await tester.pump();
    expect(field, findsNothing);
    await chord(tester, LogicalKeyboardKey.arrowLeft, alt: true);
    await tester.pump();
    expect(typingIn(tester), ['#general']);
    await tester.tap(
      find.byTooltip('Show source'),
      kind: PointerDeviceKind.mouse,
    );
    await tester.pump();
    await tester.pump();
    tester.testTextInput.enterText('chat');
    await tester.pump();
    expect(store.state.conv('#general').draft, 'chat');
    expect(shown(tester).text, 'plan');
  });

  testWidgets('moving a note to its own space and back preserves the '
      'platform input connection across preview widths', (tester) async {
    final store = await pumpApp(tester);
    store.dispatch(const OpenNote('#dev', 'notes', beside: true));
    store.dispatch(FocusItem(key));
    await tester.pump();
    await tester.pump();
    expect(byId('note-preview:#dev:notes'), findsNothing);
    for (final down in [true, false]) {
      await chord(
        tester,
        down ? LogicalKeyboardKey.pageDown : LogicalKeyboardKey.pageUp,
        alt: true,
        shift: true,
      );
      await tester.pump();
      expect(byId('note-preview:#dev:notes'), down ? findsOne : findsNothing);
      expect(typingIn(tester), [key]);
      final text = down ? 'two words' : 'two words more';
      tester.testTextInput.enterText(text);
      await tester.pump();
      expect(store.state.notes[key]!.text, text);
      expect(shown(tester).text, text);
      expect(store.state.conv('#general').draft, isEmpty);
    }
  });

  testWidgets('a read-only return keeps the local draft without sharing', (
    tester,
  ) async {
    final wire = Wire(ReferenceMachine());
    final store = await pumpOn(tester, wire);
    await tapId(tester, 'doc:#dev:notes');
    void omit() => store.dispatch(
      CoreSnapshot(withDocs(wire.machine.handle({'op': 'snapshot'}), null)),
    );
    omit();
    await edit(tester, 'local', 5);
    wire.happen(Command.docAccess(chat: '#dev', id: 'notes', editable: false));
    await edit(tester, 'local?', 6);
    expect(status('Not shared: you can no longer edit this note'), findsOne);
    expect(shown(tester).text, 'local');
    omit();
    await edit(tester, 'local!', 6);
    expect(
      status('Not shared · Note unavailable · Editing locally · Separate copy'),
      findsOne,
    );
    expect(shown(tester).text, 'local!');
    expect(typingGoesTo(tester, key), isTrue);
    expect(wire.ops('edit'), isEmpty);
    expect(store.unavailableDrafts.single.text, 'local!');
    wire.happen(Command.docAccess(chat: '#dev', id: 'notes', editable: true));
    await tester.pump();
    expect(store.state.notes[key]!.kept, ['local!']);
    expect(wire.ops('edit'), isEmpty);
  });

  testWidgets('320px at 3×: a provisional note keeps typing and warns by '
      'UTF-8 size while missing', (tester) async {
    tester.platformDispatcher.textScaleFactorTestValue = 3;
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    final wire = Wire(ReferenceMachine());
    final store = await pumpOn(tester, wire, size: const Size(320, 640));
    store.dispatch(const OpenNote('#dev', 'notes'));
    await tester.pumpAndSettle();
    final view = wire.machine.handle({'op': 'snapshot'});
    store.dispatch(
      CoreSnapshot(
        Snapshot.fromJson({
          ...view.toJson(),
          'docs': [
            for (final doc in view.docs!) {...doc.toJson(), 'saved': false},
          ],
        }),
      ),
    );
    store.dispatch(
      CoreSnapshot(withDocs(wire.machine.handle({'op': 'snapshot'}), null)),
    );
    await edit(tester, 'a', 1);
    expect(shown(tester).text, 'a');
    expect(find.textContaining('stays in a separate copy'), findsOneWidget);
    final fits = 'é' * (maxDraft ~/ 2);
    await edit(tester, fits, fits.length);
    expect(find.textContaining('Too long'), findsNothing);
    final oversized = '$fits!';
    await edit(tester, oversized, oversized.length);
    expect(shown(tester).text, oversized);
    expect(find.textContaining('Too long to share (16 KiB UTF-8)'), findsOne);
    expect(tester.getSize(field).height, greaterThan(0));
    expect(typingGoesTo(tester, key), isTrue);
    expect(tester.takeException(), isNull);
    await edit(tester, 'short', 5);
    wire.happen(const Command.snapshot());
    await tester.pump();
    expect(store.state.notes[key]!.kept, ['short']);
    final copy = find.descendant(
      of: byId('note-kept:#dev:notes'),
      matching: find.byType(SelectableText),
    );
    await tester.ensureVisible(copy);
    await tester.pumpAndSettle();
    expect(tester.widget<SelectableText>(copy).data, 'short');
    expect(copy.hitTestable(), findsOneWidget);
    expect(tester.takeException(), isNull);
    expect(wire.ops('edit'), isEmpty);
  });

  testWidgets('a vanished clean note stays readable until closed, then '
      'reopens only when the core lists it again', (tester) async {
    final wire = Wire(ReferenceMachine());
    final store = await pumpOn(tester, wire, size: big, passOn: true);
    store.dispatch(const DraftChanged('#dev', 'waiting', 7, 7));
    await tapId(tester, 'doc:#dev:notes');
    await edit(tester, '# Plan', 6);
    final sent = wire.sent.length;
    final said = wire.machine.handle({'op': 'snapshot'});
    store.dispatch(CoreSnapshot(withDocs(said, const [])));
    await tester.pump();
    expect(typingIn(tester), [key]);
    expect(status('Note unavailable · Editing locally'), findsOne);
    expect(store.state.name(key), 'Plan');
    expect(shown(tester).text, '# Plan');
    expect(byId('note-editor:#dev:notes:mira'), findsNothing);
    await edit(tester, '# Plan!', 7);
    expect(shown(tester).text, '# Plan!');
    expect(status('Not shared · Note unavailable · Editing locally'), findsOne);
    await undo(tester);
    expect(shown(tester).text, '# Plan');
    expect(wire.sent, hasLength(sent));
    // The model drops the clean cache immediately. The browser still
    // has its field until the next frame; Enter belongs to the chat.
    wire.hold = true;
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    expect(store.state.notes.containsKey(key), isFalse);
    expect(await tester.sendKeyEvent(LogicalKeyboardKey.enter), isTrue);
    await tester.pump();
    await tester.pump();
    final sentChat = store.state.pending.values.single;
    expect((sentChat.chat, sentChat.draft), ('#dev', 'waiting'));
    expect(byId('doc:#dev:notes'), findsNothing);
    expect(typingIn(tester), ['#dev']);
    wire.hold = false;
    wire.deliverAll();
    wire.happen(mira(6, 0, '!'));
    await tester.pump();
    await tapId(tester, 'doc:#dev:notes');
    expect(shown(tester).text, '# Plan!');
    expect(store.state.notes[key]!.editable, isTrue);
  });

  testWidgets('a success missing the merged note leaves the whole draft '
      'on screen to copy, with no retry', (tester) async {
    final wire = Wire(ReferenceMachine());
    final store = await pumpOn(tester, wire, size: big);
    await tapId(tester, 'doc:#dev:notes');
    wire.hold = true;
    await edit(tester, 'sent', 4);
    wire.swallow();
    await edit(tester, 'sent + newer', 12);
    final said = wire.machine.handle({'op': 'snapshot'});
    store.dispatch(
      CoreSnapshot(withDocs(said, null, seq: wire.seqs('edit').single)),
    );
    await edit(tester, 'sent + newer!', 13);
    expect(shown(tester).text, 'sent + newer!');
    expect(
      status('Not shared · Note unavailable · Editing locally · Separate copy'),
      findsOne,
    );
    expect(byId('note-retry:#dev:notes'), findsNothing);
    final copy = find.descendant(
      of: byId('note-kept:#dev:notes'),
      matching: find.byType(SelectableText),
    );
    wire.happen(const Command.snapshot());
    await tester.pump();
    expect(shown(tester).text, 'sent');
    expect(tester.widget<SelectableText>(copy).data, 'sent + newer!');
    expect(wire.ops('edit'), hasLength(1));
  });

  testWidgets('opening a note that is open already shows it once', (
    tester,
  ) async {
    final wire = Wire(ReferenceMachine());
    final store = await pumpOn(tester, wire, size: big);
    await tapId(tester, 'chat:#dev');
    await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
    await tapId(tester, 'doc:#dev:notes');
    await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
    await tapId(tester, 'chat:#general');
    await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
    await tapId(tester, 'doc:#dev:notes');
    await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
    expect(field, findsOneWidget);
    expect([
      for (final space in store.state.spaces)
        for (final column in space.columns)
          for (final item in column.items)
            if (item.chat == key) item,
    ], hasLength(1));
    expect(tester.takeException(), isNull);
  });

  testWidgets('closing the note with an edit on the way and opening it '
      'again: one edit, the text once', (tester) async {
    final wire = Wire(ReferenceMachine());
    final store = await pumpOn(tester, wire, size: big);
    await tapId(tester, 'chat:#dev');
    await tapId(tester, 'doc:#dev:notes');
    wire.hold = true;
    await edit(tester, 'abab', 4);
    await chord(tester, LogicalKeyboardKey.comma, alt: true, shift: true);
    await tester.pump();
    await tester.pump();
    expect(store.state.isOpen(key), isFalse);
    wire.machine.handleLine(mira(0, 0, 'ab').encode());
    wire.hold = false;
    wire.deliverAll();
    await tester.pump();
    await tapId(tester, 'doc:#dev:notes');
    expect(shown(tester).text, store.state.notes[key]!.text);
    expect(docOf(wire.machine).text, 'ababab');
    expect(shown(tester).text, 'ababab');
    await edit(tester, 'abababX', 7);
    expect(docOf(wire.machine).text, 'abababX');
    expect(tester.takeException(), isNull);
  });

  testWidgets('clicking into a note beside a chat and typing keeps the '
      'keyboard in the note', (tester) async {
    final wire = Wire(ReferenceMachine());
    final store = await pumpOn(tester, wire, size: big);
    await tapId(tester, 'chat:#dev');
    await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
    await tapId(tester, 'doc:#dev:notes');
    await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
    expect(typingIn(tester), ['#dev']);
    final rows = store.state.core.rows.length;
    await tester.tap(field);
    await tester.pump();
    await tester.pump();
    final afterClick = (store.state.activeChat, typingIn(tester));
    await edit(tester, 'one', 3);
    await tester.pump();
    await tester.pump();
    final afterKey = (store.state.activeChat, typingIn(tester));
    // The next keys, and Enter, as the platform would deliver them to
    // whatever has the keyboard.
    tester.testTextInput.updateEditingValue(
      const TextEditingValue(
        text: 'one two',
        selection: TextSelection.collapsed(offset: 7),
      ),
    );
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    await tester.pump();
    expect(
      [
        '$afterClick',
        '$afterKey',
        store.state.notes[key]!.text,
        store.state.conv('#dev').draft,
        store.state.core.rows.length - rows + store.state.pending.length,
      ],
      ['($key, [$key])', '($key, [$key])', 'one two', '', 0],
      reason: 'after click, after a key, note, chat draft, messages sent',
    );
  });

  testWidgets('text typed into a note once the core has stopped is not said '
      'to be on its way', (tester) async {
    final wire = Wire(ReferenceMachine());
    final store = await pumpOn(tester, wire, size: big);
    NotesSync note() => store.state.notes[key]!;
    await tapId(tester, 'doc:#dev:notes');
    await edit(tester, 'one', 3);
    store.dispatch(const CoreStopped('The core exited.'));
    await tester.pump();
    final edits = wire.ops('edit').length;
    await edit(tester, 'one two', 7);
    expect(wire.ops('edit'), hasLength(edits), reason: 'sent to a dead core');
    // Whether it took the text or not, it must not claim an edit is
    // being saved that was never sent.
    expect(
      [shown(tester).text, note().text, note().label],
      ['one two', 'one two', 'Not saved: Lalia\'s core has stopped'],
    );
    expect(status('Not saved: Lalia\'s core has stopped'), findsOne);
    expect(byId('note-retry:#dev:notes'), findsNothing);
  });

  testWidgets('every control of a note has a name', (tester) async {
    final handle = tester.ensureSemantics();
    final wire = Wire(ReferenceMachine());
    final narrow = await pumpOn(tester, wire, size: const Size(700, 600));
    narrow.dispatch(const OpenNote('#dev', 'notes'));
    await tester.pump();
    await tester.pump();
    expect(
      exposedIds(tester),
      containsAll([
        'note:#dev:notes',
        'note-status:#dev:notes',
        'note-toggle:#dev:notes',
      ]),
    );
    tester.view.physicalSize = const Size(1600, 900);
    await tester.pump();
    await tester.pump();
    expect(exposedIds(tester), contains('doc:#dev:notes'));
    // The sidebar's row is a button the keyboard can reach.
    final inside = tester.element(
      find.descendant(
        of: byId('doc:#dev:notes'),
        matching: find.byIcon(Icons.description_outlined),
      ),
    );
    final node = Focus.maybeOf(inside, scopeOk: false);
    expect(
      node != null && node.canRequestFocus && !node.skipTraversal,
      isTrue,
      reason: 'the Notes row cannot take the keyboard: $node',
    );
    handle.dispose();
  });

  // A key pressed in the frame in which somebody else's change arrives:
  // the field still shows the text as it was.  Mira cuts the first
  // line and writes it again below the second.
  for (final (what, typed, caret, want) in [
    // The line she wrote again is hers: the one the caret was in is
    // gone, with the letter cut from it, and a letter typed in it is
    // where that line was.
    ('Backspace in the line Mira cut', 'mil\neggs\n', 3, 'eggs\nmilk\n'),
    ('a letter in the line Mira cut', 'milk!\neggs\n', 5, '!eggs\nmilk\n'),
    ('Backspace in the other line', 'milk\negg\n', 8, 'egg\nmilk\n'),
    ('a letter in the other line', 'milk\neggs!\n', 10, 'eggs!\nmilk\n'),
  ]) {
    testWidgets('$what, in the frame her change arrives, is made where the '
        'caret was', (tester) async {
      final wire = Wire(ReferenceMachine());
      final store = await pumpOn(tester, wire, size: big);
      await tapId(tester, 'doc:#dev:notes');
      await edit(tester, 'milk\neggs\n', 10);
      await tester.pump();
      expect(store.state.notes[key]!.label, startsWith('Saved'));
      // Mira's change arrives; no frame is drawn before the next key.
      wire.happen(mira(0, 5, ''));
      wire.happen(mira(5, 0, 'milk\n'));
      expect(store.state.notes[key]!.text, 'eggs\nmilk\n');
      expect(shown(tester).text, 'milk\neggs\n');
      await edit(tester, typed, caret);
      await tester.pump();
      expect(
        [store.state.notes[key]!.text, docOf(wire.machine).text],
        [want, want],
      );
      expect(shown(tester).text, want);
    });
  }

  testWidgets('Retry and Discard return to typing; remote edits and Undo '
      'leave a visible unsent copy alone', (tester) async {
    var run = 0;
    await checkProperty((tc) async {
      final wire = Wire(ReferenceMachine());
      final store = await pumpOn(
        tester,
        wire,
        size: tc.draw(sampled(const [Size(700, 600), big])),
        passOn: tc.draw(booleans()),
        name: run++,
        disposeAtEnd: false,
      );
      final mine = tc.draw(
        sampled(const ['a', '😀', 'e\u0301', '\n- [ ] item']),
      );
      final peer = tc.draw(sampled(const ['R', 'R\n', '😁']));
      final copy = find.descendant(
        of: byId('note-kept:#dev:notes'),
        matching: find.byType(SelectableText),
      );
      void writing(String text) {
        expect(typingIn(tester), [key]);
        expect(tester.testTextInput.hasAnyClients, isTrue);
        expect(shown(tester).text, text);
        expect(docOf(wire.machine).text, text);
        expect(store.state.conv('#general').draft, 'unsent');
      }

      try {
        store.dispatch(const DraftChanged('#general', 'unsent', 6, 6));
        store.dispatch(const OpenNote('#dev', 'notes'));
        wire.happen(mira(0, 0, 'M'));
        await tester.pump();
        await tester.pump();
        // A refusal, then a peer change before the person asks to retry.
        wire.hold = true;
        await edit(tester, 'M$mine', 1 + mine.length);
        wire.waiting.clear();
        wire.hold = false;
        final said = wire.machine.handle({'op': 'snapshot'});
        store.dispatch(
          CoreSnapshot(
            withDocs(
              said,
              said.docs,
              seq: wire.seqs('edit').single,
              error: 'busy',
            ),
          ),
        );
        wire.happen(mira(0, 0, peer));
        await tester.pump();
        expect(wire.ops('edit'), hasLength(1));
        await tapId(tester, 'note-retry:#dev:notes');
        final shared = '${peer}M$mine';
        writing(shared);
        expect(wire.ops('edit'), hasLength(2));

        // Only the first of these keys reached the core. The answer
        // omits the merged note; the entire draft is kept separately.
        wire.hold = true;
        final sent = '$shared!';
        await edit(tester, sent, sent.length);
        wire.swallow();
        final draft = '$sent COPY';
        await edit(tester, draft, draft.length);
        final answer = wire.machine.handle({'op': 'snapshot'});
        store.dispatch(
          CoreSnapshot(withDocs(answer, null, seq: wire.seqs('edit').last)),
        );
        wire.hold = false;
        wire.happen(const Command.snapshot());
        await tester.pump();
        writing(sent);
        expect(tester.widget<SelectableText>(copy).data, draft);
        expect(
          tester.getRect(copy).overlaps(tester.getRect(pane(key))),
          isTrue,
        );

        wire.happen(mira(0, 0, 'A'));
        await tester.pump();
        final current = 'A$sent';
        writing(current);
        await edit(tester, '$current?', current.length + 1);
        writing('$current?');
        await undo(tester);
        writing(current);
        expect(tester.widget<SelectableText>(copy).data, draft);
        final count = wire.ops('edit').length;
        await tapId(tester, 'note-discard:#dev:notes');
        expect(tester.widget<SelectableText>(copy).data, draft);
        await tapId(tester, 'note-confirm-discard:#dev:notes');
        expect(copy, findsNothing);
        expect(wire.ops('edit'), hasLength(count));
        writing(current);
        await edit(tester, '$current.', current.length + 1);
        writing('$current.');
        expect(
          wire.ops('edit').map((op) => op['text']),
          isNot(contains(draft)),
        );
        checkScreen(tester, store.state, 'after Discard');
      } finally {
        await tester.pumpWidget(const SizedBox());
        store.dispose();
      }
    }, testCases: 24);
  });

  testWidgets('typing and undoing with Mira editing, keys pressed before '
      'her text is drawn, held answers and access coming and going loses '
      'and doubles nothing', (tester) async {
    final handle = tester.ensureSemantics();
    var run = 0;
    await checkProperty((tc) async {
      final machine = ReferenceMachine();
      final wire = Wire(machine);
      final store = await pumpOn(
        tester,
        wire,
        name: run++,
        disposeAtEnd: false,
      );
      final log = <String>[];
      // Characters of which there is one each, so that each can be
      // followed: mine, Mira's, and of either what has been removed.
      var next = 0;
      final mine = <String>{};
      final hers = <String>{};
      final gone = <String>{};
      final loose = <String>{};
      final onlyInCopies = <String>{};
      var copies = 0;
      // At most 60 distinct markers. Both ranges are in the bundled
      // fonts, so the editor and the preview can draw every marker.
      String fresh(int from) => String.fromCharCode(from + next++);
      NotesSync note() => store.state.notes[key]!;
      String why() => '${log.join('\n')}\nnote: ${note().toJson()}';
      int place(String text) => tc.draw(integers(min: 0, max: text.length));
      void check() {
        expect(tester.takeException(), isNull, reason: why());
        final text = note().text;
        expect(shown(tester).text, text, reason: why());
        for (final copy in note().kept.skip(copies)) {
          expect(byId('note-kept:#dev:notes'), findsOneWidget);
          for (final c in mine.where((c) => !text.contains(c))) {
            expect(c.allMatches(copy), hasLength(1), reason: why());
            onlyInCopies.add(c);
          }
          mine.removeAll(onlyInCopies);
          // A cut that existed only in this copy did not take effect.
          for (final c in gone.where(text.contains)) {
            expect(copy.contains(c), isFalse, reason: why());
          }
          gone.removeWhere(text.contains);
        }
        copies = note().kept.length;
        for (final c in onlyInCopies) {
          expect(text.contains(c), isFalse, reason: 'copy leaked: ${why()}');
        }
        for (final c in mine) {
          expect(c.allMatches(text), hasLength(1), reason: 'mine $c: ${why()}');
        }
        for (final c in [...hers, ...gone]) {
          expect(
            c.allMatches(text).length,
            lessThan(2),
            reason: 'doubled $c: ${why()}',
          );
        }
      }

      try {
        store.dispatch(const OpenNote('#dev', 'notes'));
        await tester.pump();
        await tester.pump();
        wire.happen(
          Command.edited(
            chat: '#dev',
            id: 'notes',
            author: 'mira',
            at: 0,
            delete: 0,
            insert: '- [ ] \n- [ ] \n\n\n',
          ),
        );
        await tester.pump();
        for (var n = tc.draw(integers(min: 0, max: 30)); n > 0; n--) {
          switch (tc.draw(integers(min: 0, max: 14))) {
            case 0 || 1 || 2 || 3:
              // Typing, at the caret or somewhere else.
              final text = shown(tester).text;
              final at = place(text);
              final typed = fresh(0x0100);
              await edit(tester, text.replaceRange(at, at, typed), at + 1);
              if (note().text.contains(typed)) mine.add(typed);
              log.add('type $typed at $at');
            case 4:
              // Taking some out.
              final text = shown(tester).text;
              final at = place(text);
              final int length = tc.draw(integers(min: 0, max: 3));
              final end = at + length > text.length ? text.length : at + length;
              final cut = text.substring(at, end).split('').toSet();
              await edit(tester, text.replaceRange(at, end, ''), at);
              if (note().text.length == text.length - (end - at)) {
                gone.addAll(cut.intersection({...mine, ...hers}));
                mine.removeAll(cut);
                hers.removeAll(cut);
              }
              log.add('cut $at..$end');
            case 5 || 6:
              final text = docOf(machine).text;
              final at = place(text);
              final typed = fresh(0x0410);
              wire.happen(
                Command.edited(
                  chat: '#dev',
                  id: 'notes',
                  author: 'mira',
                  at: at,
                  delete: 0,
                  insert: typed,
                ),
              );
              hers.add(typed);
              log.add('mira types $typed at $at');
            case 7:
              final text = docOf(machine).text;
              final at = place(text);
              final int length = tc.draw(integers(min: 0, max: 3));
              final end = at + length > text.length ? text.length : at + length;
              final cut = text.substring(at, end).split('').toSet();
              wire.happen(
                Command.edited(
                  chat: '#dev',
                  id: 'notes',
                  author: 'mira',
                  at: at,
                  delete: end - at,
                  insert: '',
                ),
              );
              gone.addAll(cut.intersection({...mine, ...hers}));
              mine.removeAll(cut);
              hers.removeAll(cut);
              log.add('mira cuts $at..$end');
            case 8:
              wire.hold = !wire.hold;
              if (!wire.hold) wire.deliverAll();
              log.add('hold ${wire.hold}');
            case 9:
              if (wire.waiting.isNotEmpty) wire.deliver();
              log.add('deliver one');
            case 10:
              final editable = tc.draw(booleans());
              wire.happen(
                Command.docAccess(
                  chat: '#dev',
                  id: 'notes',
                  editable: editable,
                ),
              );
              log.add('access $editable');
            case 11 || 12:
              // Hers arrives, and a key is pressed before the field has
              // been drawn with it.
              final hersAt = place(docOf(machine).text);
              final other = fresh(0x0410);
              wire.happen(
                Command.edited(
                  chat: '#dev',
                  id: 'notes',
                  author: 'mira',
                  at: hersAt,
                  delete: 0,
                  insert: other,
                ),
              );
              hers.add(other);
              final text = shown(tester).text;
              final at = place(text);
              final typed = fresh(0x0100);
              final was = note().text;
              await edit(tester, text.replaceRange(at, at, typed), at + 1);
              if (note().text.contains(typed)) mine.add(typed);
              // Nothing of the text as it stood is lost to the key.
              for (final c in was.split('')) {
                expect(note().text.contains(c), isTrue, reason: why());
              }
              log.add('mira types $other at $hersAt, then $typed at $at');
            case 13:
              final before = note().text;
              await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
              await tester.sendKeyEvent(LogicalKeyboardKey.keyZ);
              await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
              await tester.pump();
              // What comes back or goes by undoing is no longer said
              // to be there or gone; hers that was there still is.
              final now = note().text;
              for (final c in hers.where(before.contains)) {
                expect(now.contains(c), isTrue, reason: 'undo: ${why()}');
              }
              loose.addAll([
                ...mine.where((c) => !now.contains(c)),
                ...gone.where(now.contains),
              ]);
              mine.removeAll(loose);
              gone.removeAll(loose);
              log.add('undo');
            default:
              // A frame goes by with nothing typed.
              await tester.pump();
              log.add('frame');
          }
          await tester.pump();
          check();
        }
        // When it has all been said and heard, the note is the core's.
        wire
          ..hold = false
          ..deliverAll()
          ..happen(
            Command.docAccess(chat: '#dev', id: 'notes', editable: true),
          );
        await tester.pump();
        if (note().stuck) {
          expect(byId('note-retry:#dev:notes'), findsOneWidget);
          await tapId(tester, 'note-retry:#dev:notes');
        }
        log.add('settle');
        check();
        final text = docOf(machine).text;
        expect(note().text, text, reason: why());
        expect(note().sent, isNull, reason: why());
        expect(note().label, startsWith('Saved on this device'), reason: why());
        for (final c in [...mine, ...hers]) {
          expect(c.allMatches(text), hasLength(1), reason: '$c: ${why()}');
        }
        for (final c in gone) {
          expect(text.contains(c), isFalse, reason: 'back $c: ${why()}');
        }
        checkInvariants(store.state, why());
        checkScreen(tester, store.state, why());
      } finally {
        await tester.pumpWidget(const SizedBox());
        store.dispose();
      }
    }, testCases: 60);
    handle.dispose();
  });
}
