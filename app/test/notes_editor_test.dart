// The shared note's editor, driven the way a person drives it, on a
// small stand-in for the core.

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/notes.dart';
import 'package:lalia/ui/note_pane.dart';
import 'package:lalia/core/protocol.dart' show Doc;
import 'package:lalia/ui/notes_sync.dart';

import 'support/app.dart';

/// Whoever holds the note's state, and a core that takes every edit in
/// the order it was sent.
class Desk {
  Desk({this.chat = '#dev', this.id = 'notes'})
    : s = NotesSync(chat: chat, id: id);

  final String chat;
  final String id;
  NotesSync s;
  int seq = 1;
  final List<NotesEvent> events = [];
  final List<SendEdit> sent = [];
  int answered = 0;

  /// Keys that got past the editor to whatever is around it.
  final List<LogicalKeyboardKey> outside = [];

  // The core.
  String text = '';
  int revision = 0;
  int mine = 0;
  int shared = 0;
  int retained = 0;
  bool editable = true;

  /// How the text last changed: from which revision, by what.
  int from = 0;
  List<Splice> splices = const [];

  StateSetter? _rebuild;

  void dispatch(NotesEvent event) {
    events.add(event);
    final step = notesStep(s, event, seq: seq, token: 'edit-$seq');
    seq += step.effects.length;
    sent.addAll(step.effects);
    s = step.state;
    _rebuild?.call(() {});
  }

  Doc get doc => Doc(
    chat: '#dev',
    id: 'notes',
    from: from,
    splices: splices,
    text: text,
    revision: revision,
    saved: true,
    pending: mine > shared && mine > retained,
    shared: shared,
    retained: retained,
    editable: editable,
    title: 'Meetup notes',
    editors: const ['will', 'mira'],
  );

  /// The core says how the note stands.
  void tell() => dispatch(CoreDoc(doc));

  /// The core takes the oldest edit it has not answered.
  void answer() {
    final edit = sent[answered++];
    expect(edit.base, revision, reason: 'this core takes no stale edits');
    from = revision;
    splices = [diff(text, edit.text)];
    text = edit.text;
    revision += 1;
    mine = revision;
    dispatch(CoreDoc(doc, answersSeq: edit.seq));
  }

  /// Mira changes the note.
  void mira(Splice splice) {
    from = revision;
    splices = [splice];
    text = splice.apply(text);
    revision += 1;
    tell();
  }

  /// What the person last did, as the editor reported it.
  Typed get typed => events.whereType<Typed>().last;

  Widget build({bool open = true}) => MaterialApp(
    home: Scaffold(
      body: Focus(
        onKeyEvent: (node, event) {
          if (event is KeyDownEvent) outside.add(event.logicalKey);
          return KeyEventResult.handled;
        },
        child: StatefulBuilder(
          builder: (context, rebuild) {
            _rebuild = rebuild;
            return open
                ? NoteView(
                    state: s,
                    onEvent: dispatch,
                    audience: chat,
                    autofocus: true,
                  )
                : const TextField(key: ValueKey('chat'));
          },
        ),
      ),
    ),
  );

  String get _name => '${chat.replaceAll(':', '%3A')}:$id';
  Finder get field => find.descendant(
    of: byId('note:$_name'),
    matching: find.byType(TextField),
  );
  Finder status(String label) => find.descendant(
    of: byId('note-status:$_name'),
    matching: label.startsWith('Sav')
        ? find.byTooltip(label)
        : find.text(label),
  );
}

Future<Desk> pumpNotes(WidgetTester tester, {Desk? desk}) async {
  final d = desk ?? Desk();
  d.tell();
  await tester.pumpWidget(d.build());
  await tester.pump();
  return d;
}

TextEditingController controllerOf(WidgetTester tester, Desk d) =>
    tester.widget<TextField>(d.field).controller!;

/// The platform reports [text] with [base] to [extent] selected.
Future<void> edit(
  WidgetTester tester,
  String text,
  int base,
  int extent, {
  TextRange composing = TextRange.empty,
}) async {
  tester.testTextInput.updateEditingValue(
    TextEditingValue(
      text: text,
      selection: TextSelection(baseOffset: base, extentOffset: extent),
      composing: composing,
    ),
  );
  await tester.pump();
}

void main() {
  testWidgets('typing and selecting reach the state as they happen', (
    tester,
  ) async {
    final d = await pumpNotes(tester);
    expect(find.byTooltip('Editors · #dev'), findsOneWidget);
    expect(textIn('note-editor:#dev:notes:will', 'will'), findsOneWidget);
    expect(textIn('note-editor:#dev:notes:mira', 'mira'), findsOneWidget);
    expect(d.events.whereType<Typed>(), isEmpty);
    await tester.enterText(d.field, 'Bring a cable');
    await tester.pump();
    expect(
      [d.typed.text, d.typed.selBase, d.typed.selExtent],
      ['Bring a cable', 13, 13],
    );
    expect([for (final e in d.sent) (e.base, e.text)], [(0, 'Bring a cable')]);
    await edit(tester, 'Bring a cable', 8, 13);
    expect(
      [d.typed.text, d.typed.selBase, d.typed.selExtent],
      ['Bring a cable', 8, 13],
    );
    expect([d.s.selBase, d.s.selExtent], [8, 13]);
    // Selecting sends nothing, and the same thing twice says nothing.
    final said = d.events.length;
    await edit(tester, 'Bring a cable', 8, 13);
    expect(d.events.length, said);
    expect(d.sent.length, 1);
    expect(tester.takeException(), isNull);
  });

  testWidgets('text from someone else appears around the caret', (
    tester,
  ) async {
    final d = await pumpNotes(tester);
    await tester.enterText(d.field, 'Bring cord');
    await edit(tester, 'Bring cord', 6, 6);
    d.answer();
    await tester.pump();
    final c = controllerOf(tester, d);
    expect(c.text, 'Bring cord');
    d.mira(const Splice(0, 0, 'Please: '));
    await tester.pump();
    expect(c.text, 'Please: Bring cord');
    expect(c.selection, const TextSelection.collapsed(offset: 14));
    // The person goes on typing where they were.
    await edit(tester, 'Please: Bring a cord', 16, 16);
    d.answer();
    d.mira(const Splice(20, 0, '!'));
    await tester.pump();
    expect(c.text, 'Please: Bring a cord!');
    expect(c.selection, const TextSelection.collapsed(offset: 16));
    // What arrives where the caret stands goes after it.
    await edit(tester, c.text, 21, 21);
    d.mira(const Splice(21, 0, '\nMeet at six'));
    await tester.pump();
    expect(c.text, 'Please: Bring a cord!\nMeet at six');
    expect(c.selection, const TextSelection.collapsed(offset: 21));
    expect(d.text, c.text);
    expect(tester.takeException(), isNull);
  });

  testWidgets('typing before the screen catches up keeps what arrived', (
    tester,
  ) async {
    final d = await pumpNotes(tester);
    await tester.enterText(d.field, 'abc');
    d.answer();
    await tester.pump();
    final c = controllerOf(tester, d);
    // Mira's change reaches the state; before the next frame shows it,
    // two more keys are pressed.
    d.mira(const Splice(0, 0, 'X'));
    expect(c.text, 'abc');
    tester.testTextInput.updateEditingValue(
      const TextEditingValue(
        text: 'abcd',
        selection: TextSelection.collapsed(offset: 4),
      ),
    );
    tester.testTextInput.updateEditingValue(
      const TextEditingValue(
        text: 'abcde',
        selection: TextSelection.collapsed(offset: 5),
      ),
    );
    expect(d.s.text, 'Xabcde');
    await tester.pump();
    expect(c.text, 'Xabcde');
    expect(c.selection, const TextSelection.collapsed(offset: 6));
    // One edit at a time: the second key waited for the first's answer.
    d.answer();
    d.answer();
    await tester.pump();
    expect(d.text, 'Xabcde');
    expect(c.text, 'Xabcde');
    expect(tester.takeException(), isNull);
  });

  testWidgets(
    'a GTK candidate commits over the selection alongside a remote edit',
    (tester) async {
      final d = await pumpNotes(tester);
      await edit(tester, 'one two', 4, 7);
      d.answer();
      await tester.pump();
      await edit(
        tester,
        'one ni',
        6,
        6,
        composing: const TextRange(start: 4, end: 6),
      );
      d.mira(const Splice(0, 0, 'Mira: '));
      await tester.pump();
      expect(d.sent, hasLength(1));
      expect(d.s.text, 'Mira: one two');
      expect(controllerOf(tester, d).value.composing.isValid, isTrue);
      await edit(tester, 'one 你', 5, 5);
      expect(d.sent, hasLength(2));
      expect(d.sent.last.text, 'Mira: one 你');
      expect(controllerOf(tester, d).text, 'Mira: one 你');
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets('a rebuild with nothing new leaves the field as it is', (
    tester,
  ) async {
    final d = await pumpNotes(tester);
    // Half way through composing a character.
    await edit(
      tester,
      'ni',
      2,
      2,
      composing: const TextRange(start: 0, end: 2),
    );
    final c = controllerOf(tester, d);
    d.answer();
    d.shared = d.mine;
    d.tell();
    await tester.pump();
    expect(d.status('Saved on this device · Shared with a peer'), findsOne);
    expect(c.value.composing, const TextRange(start: 0, end: 2));
    expect(c.selection, const TextSelection.collapsed(offset: 2));
    expect(tester.takeException(), isNull);
  });

  testWidgets('a remote edit elsewhere keeps the composing range', (
    tester,
  ) async {
    final d = await pumpNotes(tester);
    await tester.enterText(d.field, 'one two');
    d.answer();
    // Half way through composing a character after "one two ".
    await edit(
      tester,
      'one two ni',
      10,
      10,
      composing: const TextRange(start: 8, end: 10),
    );
    d.answer();
    await tester.pump();
    await tester.tap(find.text('Write'));
    await tester.pump();
    expect(
      controllerOf(tester, d).value.composing,
      const TextRange(start: 8, end: 10),
    );
    await tester.tap(find.text('Split'));
    await tester.pump();
    final c = controllerOf(tester, d);
    d.mira(const Splice(0, 0, 'Mira: '));
    await tester.pump();
    expect(c.text, 'Mira: one two ni');
    expect(c.value.composing, const TextRange(start: 14, end: 16));
    expect(c.selection, const TextSelection.collapsed(offset: 16));
    // Text removed before it, and added right at either end of it.
    d.mira(const Splice(6, 4, ''));
    d.mira(const Splice(10, 0, '('));
    d.mira(const Splice(13, 0, ')'));
    await tester.pump();
    expect(c.text, 'Mira: two (ni)');
    expect(c.value.composing, const TextRange(start: 11, end: 13));
    expect(c.selection, const TextSelection.collapsed(offset: 13));
    // The composition goes on, and what it comes to is what is sent.
    await edit(tester, 'Mira: two (你)', 12, 12);
    expect(d.sent.last.text, 'Mira: two (你)');
    expect(tester.takeException(), isNull);
  });

  testWidgets('a remote edit inside the composing range ends it without '
      'losing text', (tester) async {
    final d = await pumpNotes(tester);
    await edit(
      tester,
      'say nihao',
      9,
      9,
      composing: const TextRange(start: 4, end: 9),
    );
    d.answer();
    await tester.pump();
    final c = controllerOf(tester, d);
    expect(c.value.composing, const TextRange(start: 4, end: 9));
    d.mira(const Splice(6, 0, '!'));
    await tester.pump();
    expect(c.text, 'say ni!hao');
    expect(c.value.composing, TextRange.empty);
    expect(c.selection, const TextSelection.collapsed(offset: 10));
    expect(d.s.text, 'say ni!hao');
    // Part of what was being composed is removed.
    await edit(
      tester,
      'say ni!hao wo',
      13,
      13,
      composing: const TextRange(start: 11, end: 13),
    );
    d.answer();
    d.mira(const Splice(12, 1, ''));
    await tester.pump();
    expect(c.text, 'say ni!hao w');
    expect(c.value.composing, TextRange.empty);
    expect(d.sent.length, 2);
    expect(tester.takeException(), isNull);
  });

  testWidgets('a selection survives Mira adding a line (W04)', (tester) async {
    final d = await pumpNotes(tester);
    expect(d.status('Saved on this device'), findsOne);
    await tester.enterText(d.field, 'Bring extension cord');
    await tester.pump();
    expect(d.status('Saving…'), findsOne);
    d.answer();
    await tester.pump();
    expect(d.status('Saved on this device · Waiting to sync'), findsOne);
    await edit(tester, 'Bring extension cord', 6, 15);
    d.mira(const Splice(20, 0, '\nMeet at six'));
    await tester.pump();
    final c = controllerOf(tester, d);
    expect(c.text, 'Bring extension cord\nMeet at six');
    expect(
      find.descendant(
        of: d.field,
        matching: find.text('Bring extension cord\nMeet at six'),
      ),
      findsOneWidget,
    );
    expect(c.selection.textInside(c.text), 'extension');
    // Mira's line is no receipt for this device's.
    expect(d.status('Saved on this device · Waiting to sync'), findsOne);
    // Nothing but typing was reported, and one edit was sent.
    expect(
      d.events.where((e) => e is! Typed && e is! CoreDoc && e is! Drawn),
      isEmpty,
    );
    expect(d.sent.length, 1);
    expect(tester.takeException(), isNull);
  });

  testWidgets('Enter adds a line and goes no further', (tester) async {
    final d = await pumpNotes(tester);
    await tester.enterText(d.field, 'one');
    d.answer();
    await tester.pump();
    // The key is left for the platform, which adds the line; whatever
    // is around the editor never hears of it.
    expect(await tester.sendKeyEvent(LogicalKeyboardKey.enter), isFalse);
    expect(await tester.sendKeyEvent(LogicalKeyboardKey.numpadEnter), isFalse);
    expect(d.outside, isEmpty);
    await edit(tester, 'one\n', 4, 4);
    expect(d.s.text, 'one\n');
    expect(d.sent.last.text, 'one\n');
    expect(controllerOf(tester, d).text, 'one\n');
    // Other keys, such as the one that closes a dialog, do get out.
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    expect(d.outside, [LogicalKeyboardKey.escape]);
    expect(tester.takeException(), isNull);
  });

  testWidgets('a read-only note can be selected in and not typed into', (
    tester,
  ) async {
    final desk = Desk()
      ..text = 'Fixed'
      ..revision = 2
      ..editable = false;
    final d = await pumpNotes(tester, desk: desk);
    expect(d.status('Read only'), findsOne);
    await tester.enterText(d.field, 'Fixed, or not');
    await tester.pump();
    expect(controllerOf(tester, d).text, 'Fixed');
    expect(d.s.text, 'Fixed');
    expect(d.sent, isEmpty);
    // It is refused in the field, before there is anything to report.
    expect(d.events.whereType<Typed>(), isEmpty);
    await edit(tester, 'Fixed', 1, 3);
    expect([d.s.selBase, d.s.selExtent], [1, 3]);
    expect(controllerOf(tester, d).selection.textInside('Fixed'), 'ix');
    // Once allowed, it takes typing.
    d.editable = true;
    d.tell();
    await tester.pump();
    expect(d.status('Saved on this device'), findsOne);
    await tester.enterText(d.field, 'Fixed, or not');
    await tester.pump();
    expect(d.s.text, 'Fixed, or not');
    expect([for (final e in d.sent) (e.base, e.text)], [(2, 'Fixed, or not')]);
    expect(tester.takeException(), isNull);
  });

  testWidgets('the status says what the core has said', (tester) async {
    final d = await pumpNotes(tester);
    final initial = tester.getRect(d.field);
    expect(d.status('Saved on this device'), findsOne);
    expect(find.byIcon(Icons.cloud_outlined), findsOne);
    await tester.enterText(d.field, 'a');
    await tester.pump();
    expect(d.status('Saving…'), findsOne);
    expect(find.byIcon(Icons.cloud_outlined), findsOne);
    d.answer();
    await tester.pump();
    expect(d.status('Saved on this device · Waiting to sync'), findsOne);
    expect(
      tester.getSemantics(byId('note-status:#dev:notes')).label,
      'Saved on this device · Waiting to sync',
    );
    expect(tester.getRect(d.field), initial);
    await tester.pumpAndSettle();
    expect(find.byIcon(Icons.cloud_upload_outlined), findsOne);
    d.shared = 1;
    d.tell();
    await tester.pumpAndSettle();
    expect(find.byIcon(Icons.cloud_outlined), findsOne);
    expect(tester.getRect(d.field), initial);
    expect(d.status('Saved on this device · Shared with a peer'), findsOne);
    d.retained = 1;
    d.tell();
    await tester.pump();
    expect(
      d.status('Saved on this device · Shared with a peer · Retained'),
      findsOne,
    );
    // A second edit is not covered by the receipts for the first.
    await tester.enterText(d.field, 'ab');
    await tester.pump();
    expect(d.status('Saving…'), findsOne);
    d.answer();
    await tester.pump();
    expect(d.status('Saved on this device · Waiting to sync'), findsOne);
    // A refusal is shown with its reason and the text stays.
    await tester.enterText(d.field, 'abc');
    d.answered += 1;
    d.dispatch(EditRefused(d.sent.last.seq, '', 'the disk is full', d.doc));
    await tester.pump();
    expect(d.status('Not shared: the disk is full'), findsOne);
    expect(controllerOf(tester, d).text, 'abc');
    d.editable = false;
    d.tell();
    await tester.pump();
    expect(d.status('Not shared: you can no longer edit this note'), findsOne);
    expect(controllerOf(tester, d).text, 'abc');
    expect(tester.takeException(), isNull);
  });

  testWidgets('closing and reopening keeps the text, selection and status', (
    tester,
  ) async {
    final d = await pumpNotes(tester);
    await tester.enterText(d.field, 'Bring extension cord');
    await edit(tester, 'Bring extension cord', 6, 15);
    d.answer();
    d.dispatch(const Closed());
    await tester.pumpWidget(d.build(open: false));
    expect(d.field, findsNothing);
    // The note goes on being kept current while it is closed.
    d.mira(const Splice(0, 0, 'Friday\n'));
    d.dispatch(const Opened());
    await tester.pumpWidget(d.build());
    await tester.pump();
    final c = controllerOf(tester, d);
    expect(c.text, 'Friday\nBring extension cord');
    expect(c.selection.textInside(c.text), 'extension');
    expect(d.status('Saved on this device · Waiting to sync'), findsOne);
    expect(d.sent.length, 1);
    expect(tester.takeException(), isNull);
  });

  testWidgets('each part has its name, whatever the ids hold', (tester) async {
    final d = await pumpNotes(tester, desk: Desk(chat: 'peer:#dev'));
    expect(
      exposedIds(tester),
      containsAll([
        'note:peer%3A#dev:notes',
        'note-status:peer%3A#dev:notes',
        'note-preview:peer%3A#dev:notes',
        'note-editor:peer%3A#dev:notes:mira',
      ]),
    );
    expect(exposedIds(tester).toSet().length, exposedIds(tester).length);
    await tester.enterText(d.field, 'x');
    await tester.pump();
    expect(d.s.text, 'x');
    expect(d.status('Saving…'), findsOne);
    expect(tester.takeException(), isNull);
  });
}
