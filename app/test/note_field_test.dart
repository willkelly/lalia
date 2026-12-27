// The field of a note with the keyboard and with GTK's input methods
// (doc/design/notes.md, 4.2): real screen and desk, only the core is not.
import 'dart:async';
import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/frb/api.dart'
    show
        AnswerDto,
        BodyDto,
        ItemRowDto,
        NoteActDto,
        NoteBodyDto,
        RefusalKindDto,
        RowStatusDto,
        StretchDto;
import 'package:lalia/core/note_desk.dart';
import 'package:lalia/core/note_model.dart' show NoteFrame;
import 'package:lalia/ui/key_fence.dart';
import 'package:lalia/ui/notes_screen.dart';
import 'package:lalia/ui/theme.dart';

import 'support/app.dart';

/// Saves everything at once.
class _Io implements NoteIo {
  _Io({this.last = const []});

  /// The drafts of the last run, which nobody may write now.
  final List<NoteDraft> last;
  final sent = StringBuffer();
  var drafts = <NoteDraft>[];

  /// All words that the core or the disk has.
  String get words => [
    '$sent',
    for (final d in drafts)
      for (final part in (jsonDecode(d.text) as Map)['parts'] as List)
        (part as List)[3] as String,
  ].join();

  @override
  Future<AnswerDto> sendPart(String chat, next) async {
    if (last.isNotEmpty) {
      return AnswerDto(
        stateRev: BigInt.one,
        refusal: RefusalKindDto.noAccess,
        reason: 'no access',
      );
    }
    sent.write(next.part.text);
    return AnswerDto(
      stateRev: BigInt.one,
      item: 'note',
      entry: next.part.id,
      nr: 1,
      reason: '',
    );
  }

  @override
  Future<List<NoteDraft>> loadNoteDrafts() async => last;
  @override
  Future<void> saveNoteDrafts(String chat, List<NoteDraft> now) async =>
      drafts = now;
  @override
  void showNotes(String chat, String? note, int limit) {}
  @override
  Future<AnswerDto> setDeleted(
    String chat,
    String note,
    String action, {
    required bool deleted,
  }) async {
    sent.write('|');
    return AnswerDto(stateRev: BigInt.two, item: note, reason: '');
  }
}

class _Core extends Fake implements NotesCore {
  _Core(NoteIo io) : notes = NoteDesk(io);
  @override
  final NoteDesk notes;
  @override
  String noteChat(String chat) => chat;
}

/// A note without words that is in the core.
NoteFrame _empty({
  bool deleted = false,
  bool closed = false,
  String text = '',
}) => (
  rev: text.isEmpty ? BigInt.one : BigInt.from(3),
  row: ItemRowDto(
    id: 'note',
    at: '',
    status: deleted ? RowStatusDto.deleted : RowStatusDto.shown,
    place: 0,
    changed: 1,
    unread: 0,
    author: 'Ana',
    authorDeviceHex: '',
    mine: true,
    body: BodyDto(
      note: NoteBodyDto(
        title: '',
        text: text,
        begun: const NoteActDto(author: 'Ana', sentMs: 0),
        newer: false,
        pieces: const [],
        origins: [
          if (text.isNotEmpty)
            StretchDto(entry: 'part', first: 0, len: text.length),
        ],
      ),
    ),
  ),
  problem: null,
  closed: closed,
);

void main() {
  Future<(_Io, NoteDesk)> open(
    WidgetTester tester, {
    KeyEventResult Function(KeyEvent)? above,
    bool saved = false,
    List<NoteDraft> last = const [],
    bool archived = false,
  }) async {
    final io = _Io(last: last);
    final core = _Core(io);
    await tester.pumpWidget(
      MaterialApp(
        home: Material(
          child: Focus(
            canRequestFocus: false,
            onKeyEvent: (_, event) =>
                above?.call(event) ?? KeyEventResult.ignored,
            child: NotesScreen(core: core, chat: 'chat', archived: archived),
          ),
        ),
      ),
    );
    if (saved) {
      core.notes.openNote('note');
      core.notes.open!.arrived(_empty());
      core.notes.changed();
    } else {
      core.notes.newNote();
    }
    await tester.pump();
    await tester.pump();
    expect(tester.testTextInput.hasAnyClients, isTrue);
    return (io, core.notes);
  }

  testWidgets(
    'Enter belongs to the note, and nobody above sees it',
    (tester) async {
      final above = <LogicalKeyboardKey>[];
      final (io, desk) = await open(
        tester,
        above: (event) {
          above.add(event.logicalKey);
          return KeyEventResult.handled;
        },
      );
      await tester.enterText(find.byType(TextField), 'milk');
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.sendKeyEvent(LogicalKeyboardKey.numpadEnter);
      expect(above, isEmpty);
      // The platform makes the line, and that ends the stretch.
      await tester.testTextInput.receiveAction(TextInputAction.newline);
      await tester.enterText(find.byType(TextField), 'milk\n');
      await tester.pump();
      expect('${io.sent}', 'milk\n');
      expect(desk.open, isNotNull);
      await tester.sendKeyEvent(LogicalKeyboardKey.f1);
      expect(above, contains(LogicalKeyboardKey.f1));
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'Enter leaves the note candidate and its caret to the input method',
    (t) async {
      final (io, desk) = await open(t);
      final field = t.widget<TextField>(find.byType(TextField));
      const before = TextEditingValue(
        text: 'abc',
        selection: TextSelection(baseOffset: 2, extentOffset: 1),
      );
      const preview = TextEditingValue(
        text: 'anic',
        selection: TextSelection.collapsed(offset: 3),
        composing: TextRange(start: 1, end: 3),
      );
      t.testTextInput.updateEditingValue(before);
      // Windows reports VK_RETURN at both physical positions.
      for (final key in [
        PhysicalKeyboardKey.enter,
        PhysicalKeyboardKey.numpadEnter,
      ]) {
        t.testTextInput.updateEditingValue(preview);
        expect(field.controller!.value, preview);
        const enter = LogicalKeyboardKey.enter;
        expect(await simulateKeyDownEvent(enter, physicalKey: key), isFalse);
        expect(await simulateKeyRepeatEvent(enter, physicalKey: key), isFalse);
        await simulateKeyUpEvent(enter, physicalKey: key);
        await t.pump();
        expect(field.focusNode!.hasPrimaryFocus, isTrue);
        expect(field.controller!.value, preview);
        expect('${io.sent}', isEmpty);
        final edit = key == PhysicalKeyboardKey.enter
            ? before
            : const TextEditingValue(
                text: 'a你c',
                selection: TextSelection.collapsed(offset: 2),
              );
        t.testTextInput.updateEditingValue(edit);
        await t.pump();
        expect(field.controller!.value, edit);
        expect(desk.open!.text, edit.text);
        expect('${io.sent}', isEmpty);
      }
    },
    variant: TargetPlatformVariant({
      TargetPlatform.windows,
      TargetPlatform.macOS,
    }),
  );

  // How the person leaves the word, and what GTK then does with it.
  for (final leave in [
    'All notes',
    'All notes at once',
    'the chat',
    'the chat by a click beside it',
    'another window',
    'Delete note',
    'a key and Delete note',
    'somebody deletes it',
    'nothing',
    'commit first',
  ]) {
    for (final committed in [true, false]) {
      testWidgets('a composed word, then $leave, and GTK '
          '${committed ? 'finishes' : 'drops'} it', (tester) async {
        answerKeyFence();
        addTearDown(() => keyFence.setMessageHandler(null));
        final messenger = tester.binding.defaultBinaryMessenger;
        addTearDown(
          () => messenger.setMockDecodedMessageHandler(keyFence, null),
        );
        final (io, desk) = await open(tester, saved: leave.contains('elete'));
        final reset = Completer<String>();
        messenger.setMockDecodedMessageHandler(keyFence, (_) => reset.future);
        tester.testTextInput.updateEditingValue(
          const TextEditingValue(
            text: 'Ana ',
            selection: TextSelection.collapsed(offset: 4),
          ),
        );
        tester.testTextInput.updateEditingValue(
          const TextEditingValue(
            text: 'Ana 한',
            selection: TextSelection.collapsed(offset: 5),
            composing: TextRange(start: 4, end: 5),
          ),
        );
        await tester.idle();
        expect(io.words, 'Ana ', reason: 'the word is not finished');
        Future<void> key() => messenger.handlePlatformMessage(
          keyFence.name,
          keyFence.codec.encodeMessage('key'),
          (_) {},
        );
        switch (leave) {
          case 'All notes':
            await tester.tap(find.byTooltip('All notes'));
            await tester.pump();
            expect(find.byType(TextField), findsNothing);
          case 'All notes at once':
            // GTK answers before the next frame.
            await tester.tap(find.byTooltip('All notes'));
          case 'Delete note':
            await tester.tap(find.byTooltip('Delete note'));
          case 'a key and Delete note':
            // The key waits for the same answer of GTK as the deletion.
            resetPreedit();
            unawaited(key());
            await tester.tap(find.byTooltip('Delete note'));
          case 'the chat':
            // As the app does when a dialog closes.
            movingKeyboard();
            await tester.pumpWidget(const SizedBox());
          case 'the chat by a click beside it':
            await tester.pumpWidget(const SizedBox());
          case 'another window':
            // The keyboard is gone before GTK answers, and the note stays.
            resetPreedit();
            FocusManager.instance.primaryFocus!.unfocus();
            await tester.pump();
            expect(find.byType(TextField), findsOneWidget);
          case 'somebody deletes it':
            // The note has moved on, but not below the word.
            desk.open!.arrived(_empty(deleted: true, text: 'Bea Ana '));
            desk.changed();
            await tester.tap(find.byTooltip('All notes'));
            await tester.pump();
          case 'nothing':
            resetPreedit();
          case 'commit first':
            tester.testTextInput.updateEditingValue(
              const TextEditingValue(
                text: 'Ana 한',
                selection: TextSelection.collapsed(offset: 5),
              ),
            );
            resetPreedit();
        }
        await tester.idle();
        reset.complete(committed ? 'committed' : 'reset');
        await tester.idle();
        await tester.pump();
        // The next key waits for the reset and uses it up.
        final next = key();
        await tester.pump();
        await next;
        expect(tester.takeException(), isNull);
        final kept = committed || leave == 'commit first';
        final words = kept ? 'Ana 한' : 'Ana ';
        expect(io.words.replaceAll('|', ''), words);
        // Nobody types on after leaving, so the word is sent.
        switch (leave) {
          case 'All notes' ||
              'All notes at once' ||
              'the chat' ||
              'the chat by a click beside it' ||
              'another window' ||
              'somebody deletes it':
            expect('${io.sent}', words);
          case 'Delete note' || 'a key and Delete note':
            expect('${io.sent}', '$words|');
        }
      }, variant: TargetPlatformVariant.only(TargetPlatform.linux));
    }
  }

  testWidgets('a composed word stays while the app builds the screen again, '
      'and goes to its note when the chat is another one', (tester) async {
    answerKeyFence();
    addTearDown(() => keyFence.setMessageHandler(null));
    final messenger = tester.binding.defaultBinaryMessenger;
    addTearDown(() => messenger.setMockDecodedMessageHandler(keyFence, null));
    var resets = 0;
    messenger.setMockDecodedMessageHandler(keyFence, (_) async {
      resets++;
      return 'committed';
    });
    final io = _Io(), core = _Core(io);
    Future<void> build(String chat) => tester.pumpWidget(
      MaterialApp(
        home: Material(
          child: NotesScreen(core: core, chat: chat),
        ),
      ),
    );
    await build('chat');
    core.notes.newNote();
    await tester.pump();
    await tester.pump();
    const composed = TextEditingValue(
      text: 'Ana 한',
      selection: TextSelection.collapsed(offset: 5),
      composing: TextRange(start: 4, end: 5),
    );
    tester.testTextInput.updateEditingValue(
      const TextEditingValue(
        text: 'Ana ',
        selection: TextSelection.collapsed(offset: 4),
      ),
    );
    tester.testTextInput.updateEditingValue(composed);
    await tester.idle();
    final before = resets;
    await build('chat');
    await tester.pump();
    final field = tester.widget<TextField>(find.byType(TextField));
    expect(resets, before);
    expect(field.controller!.value, composed);
    await build('another chat');
    await tester.pump();
    expect(resets, greaterThan(before));
    expect('${io.sent}', 'Ana 한');
    expect(find.byType(TextField), findsNothing);
  }, variant: TargetPlatformVariant.only(TargetPlatform.linux));

  testWidgets('without the right to write nobody deletes or restores', (
    tester,
  ) async {
    final (_, desk) = await open(tester, saved: true);
    for (final closed in [false, true]) {
      final buttons = closed ? findsNothing : findsOneWidget;
      desk.open!.arrived(_empty(closed: closed));
      desk.changed();
      await tester.pump();
      expect(find.byTooltip('Delete note'), buttons);
      desk.open!.arrived(_empty(deleted: true, closed: closed));
      desk.changed();
      await tester.pump();
      expect(find.text('Somebody deleted this note.'), findsOneWidget);
      expect(find.text('Restore'), buttons);
    }
  });

  testWidgets('an archived channel says so, and keeps unsent words', (
    tester,
  ) async {
    final (io, desk) = await open(tester, saved: true, archived: true);
    void shut(BigInt rev) => desk.frame(
      rev,
      (_, note) =>
          (rows: [_empty().row!], more: false, problem: null, closed: true),
      closed: (_) => true,
    );
    await tester.enterText(find.byType(TextField), 'milk');
    shut(BigInt.one);
    await tester.pump();
    expect(
      find.text('This channel is archived. Your text stays here.'),
      findsOneWidget,
    );
    await tester.enterText(find.byType(TextField), 'milk and eggs');
    await tester.pump();
    expect(
      tester.widget<TextField>(find.byType(TextField)).controller!.text,
      'milk',
    );
    expect(find.byTooltip('Copy text'), findsOneWidget);
    expect(find.byTooltip('Delete note'), findsNothing);
    await tester.tap(find.byTooltip('All notes'));
    await tester.pump();
    expect(find.text('This channel is archived.'), findsOneWidget);
    expect(find.textContaining('Words not saved yet'), findsOneWidget);
    expect(
      tester.widget<FilledButton>(find.byType(FilledButton)).enabled,
      isFalse,
    );
    expect('${io.sent}', isEmpty);
    expect(io.words, 'milk');
  });

  test('who wrote a note stands with the day as in the chat', () {
    String at(DateTime then) =>
        noteAct('Ana', then.millisecondsSinceEpoch, DateTime(2026, 12, 24, 9));
    expect(at(DateTime(2026, 12, 24, 8, 5)), 'Ana, 08:05');
    expect(at(DateTime(2026, 12, 23, 19, 49)), 'Ana, Yesterday, 23 Dec, 19:49');
    expect(at(DateTime(2026, 12, 20, 19, 49)), 'Ana, Sun, 20 Dec, 19:49');
    expect(at(DateTime(2025, 12, 20, 19, 49)), 'Ana, Sat, 20 Dec 2025, 19:49');
    // The time is what the other device says.
    expect(noteAct('Ana', -1 << 63, DateTime.now()), 'Ana');
  });

  testWidgets('words beside the note keep a distance to the edge', (
    tester,
  ) async {
    final (_, desk) = await open(tester);
    desk.open!.kept = ['milk'];
    desk.changed();
    await tester.pump();
    final box = find.ancestor(
      of: find.text('milk'),
      matching: find.byType(DecoratedBox),
    );
    final edge = tester.getRect(box.first), words = find.text('milk');
    expect(edge.bottom - tester.getRect(words).bottom, Lalia.gap);
  });

  testWidgets('words that may not be written stand below the note', (
    tester,
  ) async {
    final text = jsonEncode({
      'base': 1,
      'entries': <String>[],
      'kept': <String>[],
      'parts': [
        ['part', 0, 0, 'milk'],
      ],
    });
    final (_, desk) = await open(
      tester,
      saved: true,
      last: [(chat: 'chat', note: 'note', id: 'draft', text: text)],
    );
    desk.open!.arrived(_empty(text: 'eggs'));
    desk.changed();
    await tester.pump();
    expect(
      tester.widget<TextField>(find.byType(TextField)).controller!.text,
      'eggs',
    );
    expect(
      find.text('These words of yours are not in the note yet.'),
      findsOneWidget,
    );
    expect(find.text('milk'), findsOneWidget);
    expect(find.byTooltip('Copy'), findsOneWidget);
    expect(find.text('Put into the note'), findsNothing);
    expect(find.text('Discard'), findsNothing);
  });

  testWidgets('a note that cannot be read says why, and does not open', (
    tester,
  ) async {
    final core = _Core(_Io());
    await tester.pumpWidget(
      MaterialApp(
        home: Material(
          child: NotesScreen(core: core, chat: 'chat'),
        ),
      ),
    );
    ItemRowDto unread(RowStatusDto status) => ItemRowDto(
      id: status.name,
      at: '',
      status: status,
      place: 0,
      changed: 1,
      unread: 0,
      author: 'Ana',
      authorDeviceHex: '',
      mine: false,
      body: const BodyDto(),
    );
    core.notes.frame(
      BigInt.one,
      (_, note) => note != null
          ? null
          : (
              rows: [
                unread(RowStatusDto.unsupported),
                unread(RowStatusDto.damaged),
                _empty().row!,
              ],
              more: false,
              problem: null,
              closed: false,
            ),
      closed: (_) => false,
    );
    await tester.pump();
    for (final (status, title, detail) in [
      (RowStatusDto.unsupported, 'Unsupported note', 'Update Lalia'),
      (RowStatusDto.damaged, 'Damaged entry', 'Not readable'),
    ]) {
      final entry = find.bySemanticsIdentifier('note-entry:${status.name}');
      Finder says(String text) =>
          find.descendant(of: entry, matching: find.text(text));
      expect(says(title), findsOneWidget);
      expect(says(detail), findsOneWidget);
      await tester.tap(says(title), warnIfMissed: false);
      await tester.pump();
      expect(core.notes.open, isNull, reason: title);
    }
    // The one beside them does.
    await tester.tap(find.text('Untitled note'));
    await tester.pump();
    expect(core.notes.open?.note, 'note');
  });

  testWidgets('a note fits a narrow window with large type', (tester) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(320, 480);
    tester.platformDispatcher.textScaleFactorTestValue = 3;
    addTearDown(tester.view.reset);
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    final (_, desk) = await open(tester);
    await tester.enterText(find.byType(TextField), 'milk and bread');
    desk.open!.kept = ['words that could not be put into the note'];
    desk.changed();
    await tester.pump();
    expect(tester.takeException(), isNull);
    expect(tester.getSize(find.byType(TextField)).height, greaterThan(40));
    await tester.tap(find.byTooltip('All notes'));
    await tester.pump();
    expect(tester.takeException(), isNull);
    expect(byId('new-note'), findsOneWidget);
  });
}
