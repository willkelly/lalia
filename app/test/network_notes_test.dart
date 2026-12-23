import 'dart:io';

import 'package:flutter/material.dart'
    show
        Alignment,
        Icons,
        ListView,
        Scrollable,
        SelectableText,
        Size,
        TextField;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/links.dart';
import 'package:lalia/core/notes.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/ui/drafts.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/note_pane.dart';
import 'package:lalia/ui/notes_sync.dart';
import 'package:lalia/ui/store.dart';

import 'notes_durable_test.dart' show Memory, readBook, writeBook;
import 'scale_test.dart' show checkFit;
import 'support/app.dart';
import 'support/wire.dart';

const _chat = '#general';
const _open = OpenNote(_chat, 'notes');
final _key = noteLink(_chat, 'notes');
final _local = 'a' * 64;
final _network = 'b' * 64;
final _peer = 'c' * 64;
final _alternatives = [
  for (final (i, text) in const ['First\n- [ ] one', 'Second 🐦', null].indexed)
    NoteAlternative(eventId: '${'d' * 63}$i', endpoint: _peer, text: text),
];

Doc _doc({
  String id = 'notes',
  String chat = _chat,
  String text = 'A',
  int revision = 1,
  String? last,
  bool pending = false,
  int shared = 0,
  bool editable = true,
  List<String>? editors,
  bool disputed = false,
  List<NoteAlternative> alternatives = const [],
  int omitted = 0,
  bool incomplete = false,
  String? recoveryText,
  String? successor,
  bool tokens = true,
  List<Selection> selections = const [],
  Splice? splice,
}) => Doc(
  chat: chat,
  id: id,
  title: 'General notes',
  text: text,
  revision: revision,
  saved: true,
  editable: editable,
  disputed: disputed,
  alternatives: alternatives,
  alternativesOmitted: omitted,
  incomplete: incomplete,
  recoveryText: recoveryText,
  successor: successor,
  pending: pending,
  shared: shared,
  retained: 0,
  editors: editors ?? [localMember, _peer, 'd' * 64],
  selections: selections,
  editTokens: tokens,
  lastEdit: last,
  from: splice == null ? revision : revision - 1,
  splices: [?splice],
);

class _Driver extends Wire implements LocalCore {
  _Driver([this.stateFile]) : super(ReferenceMachine()) {
    hold = true;
    addTearDown(close);
  }

  @override
  final String? stateFile;
  int _rev = 0;
  late Store store;

  void push(
    Doc? doc, {
    int? seq,
    String? network,
    String? local,
    String? readOnly,
    String? errorKind,
    bool safe = false,
    bool general = true,
    List<Row> rows = const [],
    List<Doc> more = const [],
    String? created,
    bool? full,
    String? prefix,
    bool continuing = false,
    bool unavailable = false,
    int? accountDocuments,
    bool omitted = false,
  }) {
    store.dispatch(
      CoreSnapshot(
        Snapshot.fromJson({
          'rev': ++_rev,
          'seq': ?seq,
          'online': false,
          'network_id': network ?? _network,
          'local_endpoint': local ?? _local,
          'network_read_only': ?readOnly,
          'error_kind': ?errorKind,
          'error': ?errorKind,
          if (safe) 'safe_mode': 'text_only',
          'routes': <String, Object?>{},
          'chats': [if (general) generalChannel.toJson(), safeChannel.toJson()],
          'rows': [for (final row in rows) row.toJson()],
          if (doc != null)
            'docs': [doc.toJson(), for (final d in more) d.toJson()],
          'created_note': ?created,
          if (continuing) 'notes_continuing': true,
          if (unavailable) 'notes_unavailable': true,
          if (full != null) ...{
            'can_create_note': !full && accountDocuments != 0,
            'note_budget': {
              'continue': ?prefix,
              'account_documents': ?accountDocuments,
              'documents': 31 - more.length,
              'events': 120,
              'bytes': 4096,
              'operations': full ? 0 : 800,
              'full': full,
              'omitted': omitted,
            },
          },
        }),
      ),
    );
  }

  NotesSync get note => store.state.notes[_key]!;

  void type(String text) =>
      store.dispatch(NoteInput(_key, Typed(text, text.length, text.length)));
}

Future<void> _checkCopy(
  WidgetTester tester,
  Finder copy,
  Finder button,
  String text,
) async {
  expect(tester.widget<SelectableText>(copy).data, text);
  await tester.ensureVisible(copy);
  await tester.pumpAndSettle();
  const firstLine = Alignment(0, -.95);
  expect(copy.hitTestable(at: firstLine), findsOneWidget);
  final copied = <Object?>[];
  tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
    SystemChannels.platform,
    (call) async {
      if (call.method == 'Clipboard.setData') copied.add(call.arguments);
      return null;
    },
  );
  await tester.tapAt(firstLine.withinRect(tester.getRect(copy)));
  await tester.pumpAndSettle();
  expect(typingGoesTo(tester, _key), isFalse);
  await chord(tester, LogicalKeyboardKey.keyA, control: true);
  await chord(tester, LogicalKeyboardKey.keyC, control: true);
  expect(copied.single, {'text': text});
  copied.clear();
  await tester.ensureVisible(button);
  await tester.pumpAndSettle();
  await tester.tap(button);
  await tester.pumpAndSettle();
  expect(copied.single, {'text': text});
}

void main() {
  testWidgets(
    'continue once, follow the link and keep offline typing separate',
    (tester) async {
      final driver = _Driver();
      final store = driver.store = await pumpApp(tester, core: driver);
      final prefix = 'c' * 64;
      driver.push(_doc(), full: false, prefix: prefix);
      store.dispatch(_open);
      driver.type('Offline typing');
      await tester.pumpAndSettle();
      expect(find.textContaining('almost full'), findsOneWidget);
      expect(
        find.byTooltip('Up to 120 edits left across all notes'),
        findsOneWidget,
      );
      final stale = ContinueNotes(store.state.channelScope, 'd' * 64);
      store.dispatch(stale);
      expect(driver.ops('continue_notes'), isEmpty);
      await tester.tap(find.text('Continue notes'));
      store.dispatch(ContinueNotes(store.state.channelScope, prefix));
      final command = driver.ops('continue_notes').single;
      expect(command['prefix'], prefix);
      expect(command['chat'], _chat);
      driver.push(null, continuing: true, seq: command['seq'] as int);
      await tester.pumpAndSettle();
      expect(find.text('Continuing notes…'), findsWidgets);
      expect(find.text('Offline typing'), findsNothing);
      expect(store.state.continuation, isNull);
      expect(store.state.canComposeIfVisible(_key), isFalse);
      expect(find.text('General notes'), findsNothing);
      driver.type('ignored');
      expect(driver.note.text, 'Offline typing');
      expect(driver.note.sent, isNotNull);
      expect(store.state.lastError, isNull);
      driver.push(null, unavailable: true);
      await tester.pumpAndSettle();
      expect(find.text('Notes unavailable'), findsWidgets);
      expect(find.text('Continuing notes…'), findsNothing);
      expect(find.text('Offline typing'), findsNothing);
      expect(driver.note.sent, isNotNull);
      expect(store.state.lastError, isNull);
      final next = 'note-${'2' * 32}';
      driver.push(
        _doc(editable: false, successor: next),
        more: [_doc(id: next)],
        full: false,
      );
      await tester.pumpAndSettle();
      expect(driver.note.kept, ['Offline typing']);
      expect(byId('doc:#general:notes'), findsNothing);
      expect(byId('doc:#general:$next'), findsOneWidget);
      expect(driver.note.canType, isFalse);
      expect(
        find.text('This note moved; reapply your changes.'),
        findsOneWidget,
      );
      expect(find.text('Previous version · Read only'), findsOneWidget);
      expect(composer(_key), findsNothing);
      expect(byId('note-preview:#general:notes'), findsOneWidget);
      expect(find.byTooltip('Copy text'), findsOneWidget);
      await tester.tap(find.byTooltip('Show source'));
      await tester.pumpAndSettle();
      expect(byId('note-preview:#general:notes'), findsNothing);
      expect(composer(_key), findsNothing);
      expect(find.text('A'), findsOneWidget);
      await tester.tap(find.text('Open current'));
      await tester.pumpAndSettle();
      final current = noteLink(_chat, next);
      expect(store.state.activeChat, current);
      expect(store.state.notes[current]!.text, 'A');
      expect(store.state.notes[current]!.canType, isTrue);
      expect(driver.ops('edit'), hasLength(1));
      driver.push(
        _doc(editable: false, successor: next, recoveryText: 'Late local edit'),
        more: [_doc(id: next)],
        full: false,
      );
      await tester.pumpAndSettle();
      await tester.tap(find.byTooltip('Note options'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Previous version'));
      await tester.pumpAndSettle();
      expect(store.state.activeChat, _key);
      expect(find.text('Unmerged local edit'), findsOneWidget);
      expect(find.text('Late local edit'), findsOneWidget);
      expect(driver.ops('edit'), hasLength(1));
      final latest = 'note-${'3' * 32}';
      driver.push(
        _doc(editable: false, successor: next),
        more: [
          _doc(id: next, editable: false, successor: latest),
          _doc(id: latest),
        ],
        full: false,
      );
      await tester.pumpAndSettle();
      await tester.tap(find.text('Open current'));
      await tester.pumpAndSettle();
      expect(store.state.activeChat, noteLink(_chat, latest));
      expect(byId('doc:#general:$next'), findsNothing);
      expect(byId('doc:#general:$latest'), findsOneWidget);
      await tester.tap(find.byTooltip('Note options'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Previous version'));
      await tester.pumpAndSettle();
      expect(store.state.activeChat, current);
      expect(driver.ops('edit'), hasLength(1));
    },
  );

  testWidgets('a full prefix without a continuation allows copying', (
    tester,
  ) async {
    final driver = _Driver();
    final store = driver.store = await pumpApp(tester, core: driver);
    driver.push(_doc(), full: true);
    store.dispatch(_open);
    await tester.pumpAndSettle();
    expect(
      find.textContaining('General’s note history is full.'),
      findsOneWidget,
    );
    expect(find.text('Continue notes'), findsNothing);
    expect(find.byTooltip('Copy text'), findsOneWidget);
    expect(driver.note.canType, isFalse);
  });

  testWidgets(
    'create in General waits for local proof and keeps each draft separate',
    (tester) async {
      final driver = _Driver();
      final store = driver.store = await pumpApp(tester, core: driver);
      driver.push(_doc(), full: false);
      store.dispatch(_open);
      driver.type('First draft');
      await tester.pumpAndSettle();
      await tester.tap(byId('new-note'));
      await tester.pumpAndSettle();
      expect(find.textContaining('Everyone in General'), findsOneWidget);
      final title = find.descendant(
        of: byId('note-title'),
        matching: find.byType(TextField),
      );
      await tester.enterText(title, 'Rehearsal');
      await tester.tap(find.text('Create in General'));
      store.dispatch(const CreateNote());
      final request = driver.ops('create_note').single;
      expect(request['title'], 'Rehearsal');
      expect(request['chat'], _chat);
      expect(store.state.activeChat, _key);
      final id = 'note-${'f' * 32}';
      final key = noteLink(_chat, id);
      final created = _doc(
        id: id,
        text: '# Rehearsal\n\n',
        last: request['edit_token'] as String,
        pending: true,
      );
      driver.push(_doc(), full: false, more: [created]);
      expect(store.state.activeChat, _key);
      driver.push(
        _doc(),
        full: false,
        more: [created],
        created: id,
        seq: request['seq'] as int,
      );
      await tester.pumpAndSettle();
      expect(store.state.activeChat, key);
      expect(store.state.notes[key]!.text, '# Rehearsal\n\n');
      expect(driver.note.text, 'First draft');
      expect(find.textContaining('edits left'), findsNothing);
      expect(
        find.byTooltip('Up to 120 edits left across all notes'),
        findsNothing,
      );
      expect(store.state.name(key), 'General notes (2)');
      final copied = <Object?>[];
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async {
          if (call.method == 'Clipboard.setData') copied.add(call.arguments);
          return null;
        },
      );
      await tester.tap(find.byTooltip('Note options'));
      await tester.pumpAndSettle();
      expect(find.text('Previous version'), findsNothing);
      await tester.tap(find.text('Copy note link'));
      await tester.pumpAndSettle();
      expect(copied.single, {'text': key});
      store.dispatch(NoteInput(key, const Typed('Second draft', 2, 2)));
      expect(driver.ops('edit').last['id'], id);
      await tester.tap(find.byTooltip('Note options'));
      await tester.pumpAndSettle();
      await tester.tap(byId('note-hide:#general:$id'));
      await tester.pumpAndSettle();
      expect(byId('doc:#general:$id'), findsNothing);
      expect(store.state.notes[key]!.text, 'Second draft');
      await tester.tap(find.byTooltip('Show hidden notes'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Show General notes (2)'));
      await tester.pumpAndSettle();
      expect(byId('doc:#general:$id'), findsOneWidget);
      expect(driver.note.text, 'First draft');
      expect(driver.ops('edit'), hasLength(2));
    },
  );

  testWidgets(
    'wrong proof, duplicate listings and dismissed creation do not redirect',
    (tester) async {
      final driver = _Driver();
      final store = driver.store = await pumpApp(tester, core: driver);
      final id = 'note-${'1' * 32}';
      final other = _doc(id: id, last: 'other');
      driver.push(
        _doc(),
        more: [
          other,
          other,
          _doc(id: 'note-no'),
        ],
        full: false,
      );
      expect(store.state.documents.map((d) => d.id), ['notes']);
      store.dispatch(_open);
      store.dispatch(const OpenNewNote());
      store.dispatch(const NoteTitleChanged('Lights'));
      store.dispatch(const CreateNote());
      final first = driver.ops('create_note').single;
      driver.push(
        _doc(),
        more: [other],
        created: id,
        seq: first['seq'] as int,
        full: false,
      );
      expect(store.state.activeChat, _key);
      expect(store.state.noteTitleError, isNotNull);
      expect(store.state.noteTitle, 'Lights');
      store.dispatch(const CreateNote());
      final next = driver.ops('create_note').last;
      store.dispatch(const Escape());
      final second = 'note-${'2' * 32}';
      final good = _doc(id: second, last: next['edit_token'] as String);
      driver.push(
        _doc(),
        more: [other, good],
        created: second,
        seq: next['seq'] as int,
        full: false,
      );
      expect(store.state.activeChat, _key);
      expect(store.state.noteTitle, isEmpty);
      expect(store.state.doc(_chat, second), isNotNull);
      await tester.pumpAndSettle();
    },
  );

  testWidgets('an account at its note limit can edit existing notes', (
    tester,
  ) async {
    final driver = _Driver();
    final store = driver.store = await pumpApp(tester, core: driver);
    driver.push(_doc(), full: false, accountDocuments: 0);
    store.dispatch(_open);
    store.dispatch(const OpenNewNote());
    await tester.pumpAndSettle();
    expect(find.textContaining('Account note limit reached'), findsOneWidget);
    expect(store.state.dialog, isNull);
    expect(byId('new-note'), findsNothing);
    driver.type('Still editable');
    expect(driver.ops('edit'), hasLength(1));
  });

  testWidgets(
    'a full shared history freezes edits and offers the Markdown source',
    (tester) async {
      final driver = _Driver();
      final store = driver.store = await pumpApp(tester, core: driver);
      const text = '# Score\n\n**Piano**';
      driver.push(
        _doc(text: text, incomplete: true),
        full: true,
        omitted: true,
      );
      store.dispatch(_open);
      store.dispatch(const OpenNewNote());
      driver.type('Cannot write');
      await tester.pumpAndSettle();
      expect(driver.ops('edit'), isEmpty);
      expect(store.state.dialog, isNull);
      expect(byId('new-note'), findsNothing);
      expect(find.textContaining('All notes are read only'), findsOneWidget);
      expect(find.textContaining('may be incomplete'), findsOneWidget);
      expect(find.textContaining('Note limit reached.'), findsOneWidget);
      final copied = <Object?>[];
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async {
          if (call.method == 'Clipboard.setData') copied.add(call.arguments);
          return null;
        },
      );
      await tester.tap(find.byTooltip('Copy text'));
      expect(copied.single, {'text': text});
      for (final update in [
        () => driver.push(_doc(text: text), readOnly: 'Access lost'),
        () => driver.push(_doc(text: text, editable: false)),
        () => driver.push(null),
      ]) {
        update();
        await tester.pumpAndSettle();
        copied.clear();
        await tester.tap(byId('note-copy:#general:notes'));
        expect(copied.single, {'text': text});
      }
    },
  );

  test('a profile change retires creation before handling its receipt', () {
    final driver = _Driver();
    final store = driver.store = Store(driver, clientId: 'test');
    addTearDown(store.dispose);
    driver.push(_doc(), full: false);
    store.dispatch(const OpenNewNote());
    store.dispatch(const NoteTitleChanged('Lights'));
    store.dispatch(const CreateNote());
    final request = driver.ops('create_note').single;
    final id = 'note-${'1' * 32}';
    driver.push(
      _doc(),
      network: 'd' * 64,
      seq: request['seq'] as int,
      created: id,
      more: [_doc(id: id, last: request['edit_token'] as String)],
    );
    expect(store.state.coreStopped, contains('identity changed'));
    expect(store.state.creatingNote, isFalse);
    expect(store.state.noteTitleError, isNull);
    expect(store.state.doc(_chat, id), isNull);
  });

  test(
    'disputed alternatives require distinct events and explicit text or null',
    () {
      final doc = _doc(disputed: true).toJson();
      final first = _alternatives.first.toJson();
      final eight = [
        for (var i = 0; i < 8; i++)
          {...first, 'event_id': '$i' * 64, 'text': i == 0 ? null : ''},
      ];
      final all = {...doc, 'alternatives': eight, 'alternatives_omitted': 1};
      expect(Doc.fromJson(all).toJson(), all);
      final more = {
        ...all,
        'alternatives': [
          ...eight,
          {...first, 'event_id': '8' * 64},
        ],
      };
      expect(Doc.fromJson(more).toJson(), more);
      for (final bad in [
        {...all, 'disputed': false},
        {...all, 'alternatives_omitted': 0},
        {...all, 'alternatives_omitted': '2'},
        {
          ...all,
          'alternatives': [first, first],
        },
        for (final entry in [
          {...first, 'event_id': 'z' * 64},
          {...first, 'endpoint': 'short'},
          {...first, 'text': false},
          {...first}..remove('text'),
        ])
          {
            ...all,
            'alternatives': [entry],
          },
      ]) {
        expect(() => Doc.fromJson(bad), throwsFormatException, reason: '$bad');
      }
    },
  );

  for (final (size, scale) in const [
    (Size(1280, 800), 1.0),
    (Size(320, 480), 3.0),
  ]) {
    testWidgets(
      'only shared text is editable during a dispute at $size and $scale×',
      (tester) async {
        tester.platformDispatcher.textScaleFactorTestValue = scale;
        addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
        final driver = _Driver();
        final store = driver.store = await pumpApp(
          tester,
          core: driver,
          size: size,
        );
        Doc disputed({
          String text = 'Shared',
          int revision = 1,
          String? last,
        }) => _doc(
          text: text,
          revision: revision,
          last: last,
          disputed: true,
          alternatives: _alternatives,
          omitted: 2,
          recoveryText: 'Local only',
          selections: [Selection(member: _peer, anchor: 0, head: 1)],
        );
        driver.push(disputed());
        store.dispatch(_open);
        await tester.pumpAndSettle();
        final field = composer(_key);
        expect(field.hitTestable(), findsOneWidget);
        expect(driver.note.canType, isTrue);
        expect(
          find.textContaining('You can edit the shared text'),
          findsOneWidget,
        );
        expect(
          find.textContaining('2 more alternatives not shown'),
          findsOneWidget,
        );
        expect(
          textIn('note-recovery:#general:notes', 'Local only'),
          findsOneWidget,
        );
        final copies = find.descendant(
          of: find.byType(NoteView),
          matching: find.byType(ListView),
        );
        final scrollable = find
            .descendant(of: copies.last, matching: find.byType(Scrollable))
            .first;
        for (final (i, entry) in _alternatives.indexed) {
          final title = find.text('Disputed alternative ${i + 1} · Read only');
          await tester.scrollUntilVisible(title, 180, scrollable: scrollable);
          await tester.pumpAndSettle();
          final card = byId('note-alternative:#general:notes:${entry.eventId}');
          expect(find.descendant(of: card, matching: title), findsOneWidget);
          expect(
            find.descendant(
              of: card,
              matching: find.textContaining('Event ID: ${entry.eventId}'),
            ),
            findsOneWidget,
          );
          final copy = find.descendant(
            of: card,
            matching: find.byType(SelectableText),
          );
          final button = find.byTooltip('Copy disputed alternative ${i + 1}');
          if (entry.text case final text?) {
            await _checkCopy(tester, copy, button, text);
          } else {
            expect(copy, findsNothing);
            expect(button, findsNothing);
            expect(
              find.textContaining('Earlier edits are missing'),
              findsOneWidget,
            );
          }
        }
        checkFit(tester, 'disputed alternatives');
        expect(driver.ops('edit'), isEmpty);
        expect(driver.note.kept, isEmpty);
        expect(tester.widget<TextField>(field).controller!.text, 'Shared');
        await tester.enterText(field, 'Shared!');
        await tester.enterText(field, 'Shared!!');
        final sent = driver.note.sent!;
        expect(driver.ops('edit').single['text'], 'Shared!');
        driver.push(
          disputed(text: 'Shared!', revision: 2, last: sent.token),
          seq: sent.seq,
        );
        expect(driver.ops('edit').last['text'], 'Shared!!');
        expect(driver.ops('edit').last['base'], 2);
        expect(driver.ops('doc_selection'), isEmpty);
        driver.push(null);
        await tester.pumpAndSettle();
        expect(find.textContaining('Disputed alternative'), findsNothing);
        expect(find.textContaining('Earlier edits are missing'), findsNothing);
        expect(driver.note.canType, isFalse);
      },
    );

    testWidgets('dispute and separate local recovery at $size and $scale×', (
      tester,
    ) async {
      tester.platformDispatcher.textScaleFactorTestValue = scale;
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      final driver = _Driver();
      final store = driver.store = await pumpApp(
        tester,
        core: driver,
        size: size,
      );
      const recovery = 'My last note\n- [ ] private';
      driver.push(
        _doc(
          editable: false,
          disputed: true,
          incomplete: true,
          recoveryText: recovery,
          selections: [Selection(member: _peer, anchor: 0, head: 1)],
        ),
      );
      store.dispatch(_open);
      await tester.pumpAndSettle();
      checkFit(tester, 'disputed note');
      final field = composer(_key);
      expect(field.hitTestable(), findsOneWidget);
      expect(driver.note.canType, isFalse);
      await tester.enterText(field, 'ignored');
      await tester.pump();
      expect(tester.widget<TextField>(field).controller!.text, 'A');
      expect(driver.note.kept, isEmpty);
      expect(byId('note-discard:#general:notes'), findsNothing);
      expect(byId('note-retry:#general:notes'), findsNothing);

      for (final part in [
        'Disputed note',
        'may be incomplete',
        'Unmerged local edit',
      ]) {
        final text = find.textContaining(part);
        await Scrollable.ensureVisible(tester.element(text), alignment: 1);
        await tester.pumpAndSettle();
        expect(text.hitTestable(at: const Alignment(0, .99)), findsOneWidget);
      }
      final copy = find.descendant(
        of: byId('note-recovery:#general:notes'),
        matching: find.byType(SelectableText),
      );
      final button = find.byTooltip('Copy recovery text');
      await _checkCopy(tester, copy, button, recovery);
      expect(driver.note.text, 'A');
      expect(driver.ops('edit'), isEmpty);
      expect(driver.ops('doc_selection'), isEmpty);

      driver.push(_doc(incomplete: true));
      await tester.pumpAndSettle();
      expect(find.textContaining('Disputed note'), findsNothing);
      expect(find.textContaining('may be incomplete'), findsOneWidget);
      expect(copy, findsNothing);
      expect(button, findsNothing);
      expect(driver.ops('edit'), isEmpty);
      await tester.enterText(field, 'AB');
      expect(driver.ops('edit').single['text'], 'AB');
      driver.push(
        _doc(text: 'AB', revision: 2, last: driver.note.sent!.token),
        seq: driver.note.sent!.seq,
      );
      await tester.pumpAndSettle();
      expect(find.textContaining('may be incomplete'), findsNothing);
      expect(driver.note.kept, isEmpty);
      expect(driver.sent.toString(), isNot(contains('private')));
    });
  }

  testWidgets('a displaced note has a local copy but no shared editor', (
    tester,
  ) async {
    final driver = _Driver();
    final store = driver.store = await pumpApp(tester, core: driver);
    final id = 'note-${'c' * 32}';
    final key = noteLink(_chat, id);
    driver.push(_doc(), more: [_doc(id: id)]);
    store.dispatch(OpenNote(_chat, id));
    store.dispatch(NoteInput(key, const Typed('Unsent', 6, 6)));
    final copy =
        _doc(
            id: id,
            text: '',
            editable: false,
            revision: 2,
            recoveryText: 'Private',
            incomplete: true,
          ).toJson()
          ..['recovery_only'] = true
          ..['editors'] = <String>[];
    expect(
      () => Doc.fromJson({...copy, 'editable': true}),
      throwsFormatException,
    );
    driver.push(_doc(), more: [Doc.fromJson(copy)]);
    await tester.pumpAndSettle();
    expect(byId('note:#general:$id'), findsNothing);
    expect(find.textContaining('Shared with'), findsNothing);
    expect(textIn('note-recovery:#general:$id', 'Private'), findsOneWidget);
    expect(textIn('note-kept:#general:$id', 'Unsent'), findsOneWidget);
    final copied = <Object?>[];
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      SystemChannels.platform,
      (call) async {
        if (call.method == 'Clipboard.setData') copied.add(call.arguments);
        return null;
      },
    );
    await tester.tap(byId('note-copy:#general:$id'));
    expect(copied.single, {'text': 'Private'});
    driver.push(
      _doc(),
      more: [_doc(id: id, text: 'Returned', revision: 3)],
    );
    await tester.pumpAndSettle();
    expect(store.state.notes[key]!.text, 'Returned');
    expect(store.state.notes[key]!.kept, ['Unsent']);
    expect(driver.ops('edit'), hasLength(1));
    expect(find.text('Private'), findsNothing);
  });

  testWidgets('recovery text never replaces or resubmits a newer draft', (
    tester,
  ) async {
    final driver = _Driver();
    final store = driver.store = await pumpApp(tester, core: driver);
    driver.push(_doc());
    store.dispatch(_open);
    await tester.pumpAndSettle();
    await tester.enterText(composer(_key), 'submitted');
    await tester.enterText(composer(_key), 'newer');
    driver.push(
      _doc(
        text: 'shared',
        revision: 2,
        disputed: true,
        editable: false,
        recoveryText: 'earlier',
      ),
    );
    await tester.pumpAndSettle();
    expect(driver.note.kept, ['newer']);
    expect(tester.widget<TextField>(composer(_key)).controller!.text, 'shared');
    expect(find.textContaining('may be incomplete'), findsNothing);
    expect(textIn('note-recovery:#general:notes', 'earlier'), findsOneWidget);
    expect(textIn('note-kept:#general:notes', 'newer'), findsOneWidget);
    String listing() => tester.getSemantics(byId('doc:#general:notes')).label;
    expect(listing(), contains('disputed, not shared'));
    expect(listing(), isNot(contains('earlier')));
    driver.push(_doc(text: 'shared', revision: 2, recoveryText: 'earlier'));
    await tester.pumpAndSettle();
    expect(textIn('doc:#general:notes', 'General notes'), findsOneWidget);
    expect(listing(), isNot(contains('local recovery text')));
    expect(driver.note.canType, isTrue);
    expect(driver.note.kept, ['newer']);
    expect(driver.note.text, 'shared');
    expect(driver.ops('edit'), hasLength(1));
    driver.push(null);
    await tester.pumpAndSettle();
    expect(find.text('earlier'), findsNothing);
    expect(driver.note.kept, ['newer']);
    expect(driver.ops('edit'), hasLength(1));
  });

  testWidgets('General shows the supplied editor names and hides ID prefixes', (
    tester,
  ) async {
    final driver = _Driver();
    final store = driver.store = await pumpApp(tester, core: driver);
    driver.push(
      _doc(editors: ['You', 'Home', 'Sam', 'Sam', 'deadbeef', 'a\u202eb']),
    );
    store.dispatch(_open);
    await tester.pumpAndSettle();
    expect(textIn('note-editor:#general:notes:You', 'You'), findsOneWidget);
    expect(textIn('note-editor:#general:notes:Home', 'Home'), findsOneWidget);
    expect(find.text('\u2068Sam\u2069 · #1'), findsOneWidget);
    expect(find.text('\u2068Sam\u2069 · #2'), findsOneWidget);
    expect(find.text('deadbeef'), findsNothing);
    expect(find.text('a\u202eb'), findsNothing);
  });

  testWidgets('only a listed General note opens, never Safe or presence', (
    tester,
  ) async {
    final driver = _Driver();
    final store = driver.store = await pumpApp(tester, core: driver);
    for (final show in [
      () => driver.push(null),
      () => driver.push(_doc(chat: '#safe-mode')),
      () => driver.push(_doc(chat: '#dev')),
      () => driver.push(_doc(), general: false),
      () => driver.push(_doc(), safe: true),
    ]) {
      show();
      store.dispatch(_open);
      store.dispatch(const OpenNote('#safe-mode', 'notes'));
      store.dispatch(OpenLink(_key));
      await tester.pump();
      expect(find.text('NOTES · GENERAL'), findsNothing);
      expect(store.state.notes, isEmpty);
    }
    driver.push(
      _doc(selections: [Selection(member: _peer, anchor: 0, head: 1)]),
    );
    await tester.pump();
    expect(find.text('NOTES · GENERAL'), findsOneWidget);
    await tester.tap(byId('doc:#general:notes'));
    await tester.pumpAndSettle();
    expect(store.state.activeChat, _key);
    expect(driver.note.others, isEmpty);
    expect(driver.note.editors, hasLength(3));
    final field = find.descendant(
      of: byId('note:#general:notes'),
      matching: find.byType(TextField),
    );
    await tester.enterText(field, 'AB');
    await tester.pump();
    final first = driver.note.sent!;
    expect(driver.ops('edit').single, {
      'op': 'edit',
      'chat': _chat,
      'id': 'notes',
      'base': 1,
      'text': 'AB',
      'edit_token': first.token,
      'seq': first.seq,
    });
    expect(first.token, isNotEmpty);
    await tester.enterText(field, 'AB!');
    driver.push(_doc(text: 'RA', revision: 2, splice: const Splice(0, 0, 'R')));
    expect(driver.ops('edit'), hasLength(1));
    driver.push(
      _doc(
        text: 'RAB',
        revision: 3,
        last: first.token,
        pending: true,
        splice: const Splice(2, 0, 'B'),
      ),
      seq: first.seq,
    );
    await tester.pump();
    final second = driver.note.sent!;
    expect(second.token, isNot(first.token));
    expect(driver.ops('edit').last['base'], 3);
    expect(driver.ops('edit').last['text'], 'RAB!');
    expect(tester.widget<TextField>(field).controller!.text, 'RAB!');
    driver.push(
      _doc(
        text: 'RAB!',
        revision: 4,
        last: second.token,
        pending: true,
        shared: 3,
      ),
      seq: second.seq,
    );
    await tester.pump();
    expect(
      find.byTooltip('Saved on this device · Waiting to sync'),
      findsOneWidget,
    );
    expect(store.state.online, isFalse);
    expect(find.byIcon(Icons.cloud_off_outlined), findsOneWidget);
    driver.push(_doc(text: 'RAB!', revision: 4, last: second.token, shared: 4));
    await tester.pump();
    expect(
      find.byTooltip('Saved on this device · Shared with a peer'),
      findsOneWidget,
    );
    store.dispatch(NoteInput(_key, const Typed('RAB!', 1, 3)));
    store.dispatch(const SelectChat(_chat));
    store.dispatch(OpenLink(_key));
    expect(driver.ops('doc_selection'), isEmpty);
    expect(driver.ops('edit'), hasLength(2));
    driver.push(null);
    await tester.pump();
    expect(find.text('NOTES · GENERAL'), findsNothing);
    expect(driver.note.canType, isFalse);
    expect(driver.note.label, contains('Read only'));
    await tester.enterText(field, 'forbidden');
    expect(driver.note.text, 'RAB!');
    expect(driver.ops('edit'), hasLength(2));
    expect(driver.ops('doc_selection'), isEmpty);
  });

  testWidgets(
    'a General note link stays plain text in Safe or without a grant',
    (tester) async {
      final driver = _Driver();
      final store = driver.store = await pumpApp(tester, core: driver);
      final rows = [
        for (final chat in [safeChannel.id, _chat])
          Row(
            chat: chat,
            id: 'post',
            author: _peer,
            text: _key,
            status: 'received',
          ),
      ];
      driver.push(_doc(), rows: rows);
      store.dispatch(SelectChat(safeChannel.id));
      await tester.pumpAndSettle();
      expect(find.byTooltip(_key), findsNothing);
      store.dispatch(const SelectChat(_chat));
      await tester.pumpAndSettle();
      expect(find.byTooltip(_key), findsOneWidget);
      driver.push(null, rows: rows);
      await tester.pumpAndSettle();
      expect(find.byTooltip(_key), findsNothing);
    },
  );

  test('read-only, unsupported and unproven receipts never publish typing', () {
    final driver = _Driver();
    final store = driver.store = Store(driver, clientId: 'test');
    addTearDown(store.close);
    driver.push(_doc(editable: false));
    store.dispatch(_open);
    for (final show in [
      () => driver.push(_doc(editable: false)),
      () => driver.push(_doc(disputed: true, editable: false)),
      () => driver.push(_doc(), readOnly: 'Reopen this network'),
      () => driver.push(_doc(tokens: false)),
    ]) {
      show();
      driver.type('ignored');
      expect(driver.note.canType, isFalse);
      expect(driver.note.text, 'A');
      expect(driver.ops('edit'), isEmpty);
    }
    driver.push(_doc());
    driver.type('mine');
    driver.type('mine!');
    driver.push(_doc(text: 'another', revision: 2), seq: driver.note.sent!.seq);
    expect(driver.note.kept, ['mine!']);
    expect(driver.note.text, 'another');
    expect(driver.ops('edit'), hasLength(1));
    driver.type('draft');
    driver.push(
      _doc(text: 'another', revision: 2),
      seq: driver.note.sent!.seq,
      errorKind: 'unsupported',
    );
    expect(driver.note.canType, isFalse);
    expect(driver.note.kept, ['mine!', 'draft']);
    store.dispatch(NoteInput(_key, const SendAgain()));
    expect(driver.ops('edit'), hasLength(2));
  });

  test('disk failure withholds edits, not explicit posts; loss of permission '
      'during the failure prevents release', () async {
    final disk = Memory()..failure = DraftFailure.full;
    final driver = _Driver();
    final store = driver.store = Store(
      driver,
      clientId: 'test',
      drafts: NetworkDrafts(NetworkDraftStorage(disk)),
    );
    addTearDown(store.close);
    driver.push(_doc());
    await store.flushDrafts();
    store.dispatch(_open);
    driver.type('AB');
    expect(await store.flushDrafts(), isFalse);
    store.dispatch(const SelectChat(_chat));
    store.dispatch(const DraftChanged(_chat, 'post', 4, 4));
    store.dispatch(const Submit(_chat));
    expect(driver.ops('submit'), hasLength(1));
    expect(driver.ops('edit'), isEmpty);
    driver.push(_doc(editable: false));
    driver.push(_doc());
    disk.failure = null;
    store.dispatch(const ReviewDrafts());
    store.retryDrafts();
    expect(await store.flushDrafts(), isTrue);
    expect(driver.ops('edit'), isEmpty);
    expect(driver.note.kept, ['AB']);
  });

  test(
    'a new dispute detaches pending typing before a checkpoint can release it',
    () async {
      final disk = Memory()..failure = DraftFailure.full;
      final driver = _Driver();
      final store = driver.store = Store(
        driver,
        clientId: 'test',
        drafts: NetworkDrafts(NetworkDraftStorage(disk)),
      );
      addTearDown(store.close);
      driver.push(_doc());
      store.dispatch(_open);
      driver.type('pending');
      final seq = driver.note.sent!.seq;
      driver.type('pending!');
      expect(await store.flushDrafts(), isFalse);
      final fresh = _doc(disputed: true, alternatives: _alternatives);
      driver.push(fresh);
      expect(driver.note.canType, isTrue);
      expect(driver.note.text, 'A');
      expect(driver.note.kept, ['pending!']);
      disk.failure = null;
      store.dispatch(const ReviewDrafts());
      store.retryDrafts();
      expect(await store.flushDrafts(), isTrue);
      driver.push(fresh, seq: seq);
      store.dispatch(NoteInput(_key, const SendAgain()));
      store.dispatch(NoteInput(_key, const Undo()));
      expect(driver.ops('edit'), isEmpty);
      driver.type('AB');
      expect(await store.flushDrafts(), isTrue);
      expect(driver.ops('edit').single['text'], 'AB');
      expect(driver.note.kept, ['pending!']);
    },
  );

  group('automatic Linux profile checkpoint', () {
    late Directory root;
    setUp(() {
      root = Directory.systemTemp.createTempSync('network-notes-');
      addTearDown(() => root.deleteSync(recursive: true));
    });

    Future<_Driver> start(
      Doc? doc, {
      List<Doc> more = const [],
      bool continuing = false,
      String? network,
      String? local,
      String? path,
    }) async {
      final driver = _Driver(path ?? root.path);
      final store = driver.store = Store(driver, clientId: 'test');
      addTearDown(store.close);
      driver.push(
        doc,
        network: network,
        local: local,
        more: more,
        continuing: continuing,
      );
      expect(await store.flushDrafts(), isTrue, reason: store.draftError);
      return driver;
    }

    test(
      'hidden notes recover independently of title and list order',
      () async {
        final a = 'note-${'a' * 32}', b = 'note-${'b' * 32}';
        final first = await start(
          _doc(),
          more: [
            _doc(id: a),
            _doc(id: b),
          ],
        );
        for (final id in [a, b]) {
          first.store.dispatch(OpenNote(_chat, id));
          first.store.dispatch(
            NoteInput(noteLink(_chat, id), Typed('For $id', 1, 1)),
          );
        }
        first.store.dispatch(
          ToggleChannelOption(
            first.store.state.channelScope,
            a,
            NoteOption.hide,
          ),
        );
        expect(await first.store.flushDrafts(), isTrue);
        final sent = first.store.state.notes[noteLink(_chat, a)]!.sent!;
        await first.store.close();
        final next = await start(
          _doc(),
          more: [
            _doc(id: b),
            _doc(id: a, text: 'For $a', revision: 2, last: sent.token),
          ],
        );
        await next.store.flushChannelPreferences();
        expect(next.store.state.channelPrefs.hiddenNotes, {a});
        expect(next.ops('edit').single['id'], b);
        expect(next.ops('edit').single['text'], 'For $b');
        next.store.dispatch(
          ToggleChannelOption(
            next.store.state.channelScope,
            a,
            NoteOption.hide,
            target: false,
          ),
        );
        await next.store.close();
        final reopened = await start(
          _doc(),
          more: [
            _doc(id: a),
            _doc(id: b),
          ],
        );
        await reopened.store.flushChannelPreferences();
        expect(reopened.store.state.channelPrefs.hiddenNotes, isEmpty);
      },
    );

    for (final disputedAtSave in [false, true]) {
      test(
        'a dispute at ${disputedAtSave ? 'save' : 'restart'} prevents automatic retry',
        () async {
          final first = await start(_doc(disputed: disputedAtSave));
          first.store.dispatch(_open);
          first.type('pending');
          first.type('pending!');
          expect(await first.store.flushDrafts(), isTrue);
          expect(first.ops('edit').single['text'], 'pending');
          await first.store.close();
          final next = await start(_doc(disputed: !disputedAtSave));
          expect(next.note.canType, isTrue);
          expect(next.note.text, 'A');
          expect(next.note.kept, ['pending!']);
          next.push(_doc());
          next.store.dispatch(_open);
          expect(await next.store.flushDrafts(), isTrue);
          expect(next.ops('edit'), isEmpty);
        },
      );
    }

    for (final taken in [false, true]) {
      test('a lost ${taken ? 'answer' : 'command'} and later typing recover '
          'alongside a chat draft after another member edits', () async {
        final first = await start(_doc(last: 'earlier'));
        first.store.dispatch(const DraftChanged(_chat, 'post', 4, 4));
        first.store.dispatch(_open);
        first.type('AB');
        expect(first.ops('edit'), isEmpty);
        first.type('AB!');
        expect(await first.store.flushDrafts(), isTrue);
        final sent = first.note.sent!;
        expect(first.ops('edit').single['edit_token'], sent.token);
        await first.store.close();
        final next = await start(
          _doc(
            text: taken ? 'RAB' : 'RA',
            revision: taken ? 3 : 2,
            last: taken ? sent.token : 'earlier',
          ),
        );
        expect(next.store.state.conv(_chat).draft, 'post');
        expect(next.ops('submit'), isEmpty);
        if (!taken) {
          final retry = next.ops('edit').single;
          expect(retry['edit_token'], sent.token);
          expect(retry['base'], 1);
          expect(retry['text'], 'AB');
          next.push(
            _doc(text: 'RAB', revision: 3, last: sent.token),
            seq: next.note.sent!.seq,
          );
          expect(await next.store.flushDrafts(), isTrue);
        }
        final follow = next.ops('edit').last;
        expect(next.ops('edit'), hasLength(taken ? 1 : 2));
        expect(follow['text'], 'RAB!');
        expect(follow['base'], 3);
        expect(follow['edit_token'], isNot(sent.token));
        final finalEdit = next.note.sent!;
        next.push(
          _doc(text: 'RAB!', revision: 4, last: finalEdit.token, pending: true),
          seq: finalEdit.seq,
        );
        await next.store.close();
        final clean = await start(
          _doc(text: 'RAB!', revision: 4, last: finalEdit.token),
        );
        expect(clean.store.state.notes, isEmpty);
        expect(clean.store.state.conv(_chat).draft, 'post');
        expect(clean.ops('edit'), isEmpty);
      });
    }

    test('a missing grant recovers read-only, only for the same profile, '
        'genesis and endpoint', () async {
      final first = await start(_doc());
      first.store.dispatch(_open);
      first.type('private');
      expect(await first.store.flushDrafts(), isTrue);
      await first.store.close();
      for (final open in [
        () => start(_doc(), path: root.createTempSync().path),
        () => start(_doc(), network: 'f' * 64),
        () => start(_doc(), local: 'e' * 64),
      ]) {
        final other = await open();
        expect(other.store.state.notes, isEmpty);
        expect(other.ops('edit'), isEmpty);
        await other.store.close();
      }
      final missing = await start(null);
      missing.store.dispatch(_open);
      missing.type('ignored');
      expect(missing.store.state.activeChat, isNull);
      expect(missing.store.unavailableDrafts.single.text, 'private');
      expect(missing.note.canType, isFalse);
      missing.store.dispatch(const DraftChanged(_chat, 'message', 7, 7));
      await missing.store.close();
      final back = await start(_doc());
      expect(back.note.kept, ['private']);
      expect(back.store.state.conv(_chat).draft, 'message');
      expect(back.ops('edit'), isEmpty);
    });

    test('a changed history marker keeps the draft without retrying; opening '
        'a note does not overwrite the last channel', () async {
      final first = await start(_doc());
      first.store.dispatch(SelectChat(safeChannel.id));
      first.store.dispatch(_open);
      first.type('local');
      expect(await first.store.flushDrafts(), isTrue);
      await first.store.close();
      final saved = File(
        '${root.path}/network-$_network-$_local.lock.drafts/saved',
      );
      writeBook(saved, {...readBook(saved), 'notes_changed': 0});
      final next = await start(_doc());
      await next.store.flushChannelPreferences();
      expect(next.store.initialNetworkChat, safeChannel.id);
      expect(next.note.kept, ['local']);
      expect(next.ops('edit'), isEmpty);
    });

    test(
      'restarting during continuation preserves the original edit',
      () async {
        final first = await start(_doc());
        first.store.dispatch(_open);
        first.type('AB');
        expect(await first.store.flushDrafts(), isTrue);
        final token = first.ops('edit').single['edit_token'];
        await first.store.close();

        final busy = await start(null, continuing: true);
        expect(busy.store.unavailableDrafts, isEmpty);
        expect(busy.ops('edit'), isEmpty);
        busy.store.dispatch(const DraftChanged(_chat, 'post', 4, 4));
        expect(await busy.store.flushDrafts(), isTrue);
        await busy.store.close();

        final next = await start(null, continuing: true);
        expect(next.store.state.conv(_chat).draft, 'post');
        expect(next.ops('edit'), isEmpty);
        next.push(_doc());
        expect(await next.store.flushDrafts(), isTrue);
        expect(next.ops('edit').single['edit_token'], token);
        expect(next.note.text, 'AB');
      },
    );

    test(
      'progress holds a checkpoint until a verified listing returns',
      () async {
        final driver = await start(_doc());
        driver.store.dispatch(_open);
        driver.type('AB');
        final edit = driver.note.sent!;
        driver.push(null, continuing: true);
        expect(await driver.store.flushDrafts(), isTrue);
        expect(driver.ops('edit'), isEmpty);
        expect(driver.store.unavailableDrafts, isEmpty);
        driver.push(_doc());
        expect(await driver.store.flushDrafts(), isTrue);
        expect(driver.ops('edit').single['edit_token'], edit.token);
        driver.push(null, continuing: true);
        driver.push(
          _doc(text: 'AB', revision: 2, last: edit.token),
          seq: edit.seq,
        );
        expect(driver.note.atRisk, isFalse);
        expect(driver.note.kept, isEmpty);
        expect(driver.ops('edit'), hasLength(1));
      },
    );

    test(
      'removal during checkpoint keeps local text and cancels release',
      () async {
        final first = await start(_doc());
        first.store.dispatch(_open);
        first.type('private');
        first.push(null);
        first.type('ignored');
        expect(first.note.text, 'private');
        expect(first.note.canType, isFalse);
        expect(await first.store.flushDrafts(), isTrue);
        expect(first.ops('edit'), isEmpty);
        await first.store.close();
        final missing = await start(null);
        expect(missing.store.unavailableDrafts.single.text, 'private');
        missing.push(_doc());
        expect(missing.note.kept, ['private']);
        expect(missing.ops('edit'), isEmpty);
      },
    );
  }, skip: !Platform.isLinux);
}
