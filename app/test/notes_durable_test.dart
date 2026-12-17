import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';
import 'dart:ui' show Size;

import 'package:crypto/crypto.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show booleans, integers, sampled;
import 'package:lalia/core/links.dart';
import 'package:lalia/core/process_core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/drafts.dart';
import 'package:lalia/ui/drafts_io.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/notes_sync.dart';
import 'package:lalia/ui/store.dart';

import 'support/hegel.dart';
import 'support/paired_profiles.dart';
import 'support/until.dart';
import 'support/wire.dart';

final key = noteLink('#dev', 'notes');
NotesSync note(Store store) => store.state.notes[key]!;
void type(Store store, String text) =>
    store.dispatch(NoteInput(key, Typed(text, text.length, 0)));

class Memory implements DraftFile {
  Uint8List? data;
  int writes = 0;
  Object? failure;

  @override
  (String, int) open(DraftProfile profile) => ('here', 10);
  @override
  Uint8List? read() => data;
  @override
  void replace(Uint8List? contents) {
    if (failure case final error?) throw error;
    data = contents;
    writes++;
  }

  @override
  String setAside() => throw UnsupportedError('memory');
  @override
  void close() {}
}

Map<String, Object?> readBook(File file) {
  final source = file.readAsStringSync();
  final body = source.substring(65);
  expect(source.substring(0, 65), '${sha256.convert(utf8.encode(body))}\n');
  if (jsonDecode(body) case final Map<String, Object?> fields) return fields;
  throw const FormatException();
}

void writeBook(File file, Map<String, Object?> fields) {
  final body = const JsonEncoder.withIndent('  ').convert(fields);
  file.writeAsStringSync('${sha256.convert(utf8.encode(body))}\n$body');
}

Map<String, Object?> onlyEntry(Map<String, Object?> fields) {
  if (fields['notes'] case [final Map<String, Object?> entry]) return entry;
  throw const FormatException();
}

Command peerPrefix(String text) => Command.edited(
  chat: '#dev',
  id: 'notes',
  author: 'mira',
  at: 0,
  delete: 0,
  insert: text,
);

// Compare the proof and text, not transient connection or field state.
List<Object?> checkpoint(NotesSync n) => [
  n.chat,
  n.id,
  n.kept,
  if (n.sent != null || n.text != n.base) ...[
    n.revision,
    n.base,
    n.text,
    n.ours,
    n.problem?.kind,
    n.problem?.reason,
    if (n.sent case final sent?) ...[
      sent.seq,
      sent.base,
      sent.text,
      sent.token,
      sent.known,
      sent.from,
      n.since,
    ],
  ],
];

void main() {
  late Directory dir;
  late String path;
  late File saved;
  late ReferenceMachine machine;

  setUp(() {
    dir = Directory.systemTemp.createTempSync('notes-');
    path = '${dir.path}/chat';
    File('$path.lock').createSync();
    saved = File('$path.lock.drafts/saved');
    machine = ReferenceMachine();
  });
  tearDown(() => dir.deleteSync(recursive: true));

  Store start(Wire wire, {String? history}) => Store(
    wire,
    clientId: 'client',
    drafts: NoteDrafts(LocalDraftFile(history ?? path)),
  )..dispatch(const OpenNote('#dev', 'notes'));

  void omit(Store store) {
    final data = machine.handle({'op': 'snapshot'}).toJson()..remove('docs');
    store.dispatch(CoreSnapshot(Snapshot.fromJson(data)));
  }

  for (final restart in [false, true]) {
    test('local typing merges once on return, restart=$restart', () {
      final wire = Wire(machine);
      final store = start(wire);
      type(store, 'base');
      final sent = wire.sent.length;
      omit(store);
      type(store, 'base +');
      type(store, 'base + 🍐');
      store.dispatch(const SelectChat('#general'));
      expect(wire.sent, hasLength(sent));
      expect(store.unavailableDrafts.single.text, 'base + 🍐');
      expect(onlyEntry(readBook(saved)), isNot(contains('sent')));
      machine.handleLine(peerPrefix('R').encode());
      var next = wire;
      var resumed = store;
      if (restart) {
        store.dispose();
        next = Wire(machine)..hold = true;
        resumed = start(next);
        omit(resumed);
        expect(resumed.unavailableDrafts.single.text, 'base + 🍐');
        expect(next.ops('edit'), isEmpty);
        next.hold = false;
      }
      addTearDown(resumed.dispose);
      next.happen(const Command.snapshot());
      next.happen(const Command.snapshot());
      final edit = next.sent
          .skip(restart ? 0 : sent)
          .where((e) => e['op'] == 'edit')
          .single;
      expect((edit['base'], edit['text']), (1, 'base + 🍐'));
      expect(note(resumed).base, 'Rbase + 🍐');
      expect(note(resumed).sharingNotice, 'Local draft saved for sharing.');
      expect(note(resumed).kept, isEmpty);
      expect(saved.existsSync(), isFalse);
    });
  }

  for (final restart in [false, true]) {
    test('listed but uncommitted typing stays separate, restart=$restart', () {
      final wire = Wire(machine);
      final store = start(wire);
      final selections = wire.ops('doc_selection').length;
      void provisional(String text) {
        final snap = machine.handle({'op': 'snapshot'});
        store.dispatch(
          CoreSnapshot(
            Snapshot.fromJson({
              ...snap.toJson(),
              'docs': [
                for (final doc in snap.docs!)
                  if (doc.chat == '#dev')
                    {...doc.toJson(), 'saved': false, 'text': text}
                  else
                    doc.toJson(),
              ],
            }),
          ),
        );
      }

      provisional('pending');
      expect(note(store).unavailable, isFalse);
      expect(note(store).label, contains('separate copy'));
      type(store, 'pending A');
      provisional('another provisional value');
      expect(note(store).text, 'pending A');
      expect(note(store).kept, isEmpty);
      type(store, 'pending AB');
      expect(note(store).text, 'pending AB');
      expect(wire.ops('doc_selection'), hasLength(selections));
      expect(wire.ops('edit'), isEmpty);
      final entry = onlyEntry(readBook(saved));
      expect(entry['kept'], ['pending AB']);
      expect(entry, isNot(contains('draft')));
      expect(entry, isNot(contains('sent')));
      machine.handleLine(peerPrefix('peer').encode());
      var back = wire;
      var resumed = store;
      if (restart) {
        store.dispose();
        back = Wire(machine);
        resumed = start(back);
      }
      addTearDown(resumed.dispose);
      back.happen(const Command.snapshot());
      resumed.dispatch(NoteInput(key, const SendAgain()));
      expect(note(resumed).text, 'peer');
      expect(note(resumed).kept, ['pending AB']);
      expect(note(resumed).sharingNotice, isNull);
      expect(back.ops('edit'), isEmpty);
      type(resumed, 'peer!');
      expect(back.ops('edit').single['text'], 'peer!');
      expect(note(resumed).kept, ['pending AB']);
    });
  }

  test('unanchored peer advance keeps a separate copy across restart', () {
    final wire = Wire(machine);
    final store = start(wire);
    omit(store);
    type(store, 'my text');
    wire.happen(peerPrefix('peer'));
    expect(wire.ops('edit'), isEmpty);
    expect(note(store).text, 'peer');
    expect(note(store).kept, ['my text']);
    expect(note(store).sharingNotice, isNull);
    store.dispose();
    final next = Wire(machine);
    final resumed = start(next);
    addTearDown(resumed.dispose);
    resumed.dispatch(NoteInput(key, const SendAgain()));
    expect(next.ops('edit'), isEmpty);
    expect(note(resumed).kept, ['my text']);
  });

  test(
    'a lost edit and local follow-up cannot retry into a read-only note',
    () {
      final wire = Wire(machine);
      final store = start(wire);
      wire.hold = true;
      type(store, 'first');
      omit(store);
      type(store, 'first and second');
      store.dispose();
      final next = Wire(machine)
        ..happen(Command.docAccess(chat: '#dev', id: 'notes', editable: false));
      final resumed = start(next);
      addTearDown(resumed.dispose);
      expect(note(resumed).kept, ['first and second']);
      omit(resumed);
      type(resumed, 'new local text');
      expect(note(resumed).text, 'new local text');
      next.happen(Command.docAccess(chat: '#dev', id: 'notes', editable: true));
      expect(next.ops('edit'), isEmpty);
      expect(note(resumed).kept, ['first and second', 'new local text']);
    },
  );

  property('every reachable dirty checkpoint can be read back losslessly', (
    tc,
  ) {
    final wire = Wire(ReferenceMachine());
    final memory = Memory();
    final store = Store(wire, clientId: 'a', drafts: NoteDrafts(memory))
      ..dispatch(const OpenNote('#dev', 'notes'));
    wire.hold = true;
    final missing = UiState(clientId: 'read')
      ..core = Snapshot.fromJson(store.state.core.toJson()..remove('docs'))
      ..baseline = true;
    try {
      final count = tc.draw(integers(min: 1, max: 24));
      for (var i = 0; i < count; i++) {
        final before = note(store).text;
        switch (tc.draw(integers(min: 0, max: 10))) {
          case 0 || 1 || 2 || 3:
            final chars = before.runes.toList();
            final at = tc.draw(integers(min: 0, max: chars.length));
            final end = tc.draw(integers(min: at, max: chars.length));
            const pieces = ['', 'a', '🍐', '\n', 'a\u0301a', '  '];
            final put =
                pieces[tc.draw(integers(min: 0, max: pieces.length - 1))];
            type(
              store,
              String.fromCharCodes(chars..replaceRange(at, end, put.runes)),
            );
          case 4:
            wire.happen(peerPrefix('R'));
          case 5:
            if (wire.waiting.isNotEmpty) wire.deliver();
          case 6:
            wire.happen(
              Command.docAccess(
                chat: '#dev',
                id: 'notes',
                editable: tc.draw(booleans()),
              ),
            );
          case 7:
            store.dispatch(NoteInput(key, const Undo()));
          case 8:
            store.dispatch(NoteInput(key, const Redo()));
          case 9:
            store.dispatch(NoteInput(key, const SendAgain()));
          case 10:
            store.dispatch(
              NoteInput(key, Typed('$before!', 0, 0, from: 'unseen')),
            );
        }
        expect(store.draftError, isNull);
        final n = note(store);
        final read = NoteDrafts(memory);
        read.open(missing.core);
        if (n.sent == null && n.text == n.base && n.kept.isEmpty) {
          expect(read.pending, isEmpty);
        } else {
          expect(checkpoint(read.pending.single), checkpoint(n));
        }
        // A missing listing now installs the editor and consumes pending.
        // Check the wire proof before that transfer, then the actual editor.
        final effects = <Effect>[];
        final restored = read.restore(missing, effects, newEditToken);
        expect(effects, isEmpty);
        expect(read.pending, isEmpty);
        if (n.sent != null || n.text != n.base) {
          expect(checkpoint(restored.notes[key]!), checkpoint(n));
        } else if (n.kept.isNotEmpty) {
          final editor = restored.notes[key]!;
          expect([...editor.kept, editor.text], n.kept);
          expect(editor.localCopy, isTrue);
        } else {
          expect(restored.notes, isEmpty);
        }
        read.close();
      }
    } finally {
      store.dispose();
    }
  }, testCases: 100);

  property('typing through omissions: lost requests, accepted edits '
      'and private copies never overwrite a peer or repeat a suffix', (tc) {
    final core = ReferenceMachine();
    final memory = Memory();
    var wire = Wire(core);
    Store connect() => Store(wire, clientId: 'a', drafts: NoteDrafts(memory));
    var store = connect()..dispatch(const OpenNote('#dev', 'notes'));
    void missing({int? receipt}) {
      final snap = core.handle({'op': 'snapshot'}).toJson()..remove('docs');
      if (receipt != null) snap['seq'] = receipt;
      store.dispatch(CoreSnapshot(Snapshot.fromJson(snap)));
    }

    try {
      type(store, '|');
      wire.hold = true;
      type(store, '|A');
      final original = wire.ops('edit').last;
      final originalSeq = wire.seqs('edit').last;
      final taken = tc.draw(booleans());
      final missingReceipt = taken && tc.draw(booleans());
      final barrier = tc.draw(
        sampled([
          'none',
          'none',
          'permission',
          'simulated',
          'local_endpoint',
          'remote_endpoint',
        ]),
      );
      final answer = taken ? core.handleLine(wire.waiting.removeAt(0)) : null;
      // From here count only new effects; the outstanding request or its
      // delayed answer still exists until this connection is dropped.
      wire.sent.clear();
      missing(receipt: missingReceipt ? originalSeq : null);
      var mine = '|A', theirs = '';
      final restarts = tc.draw(integers(min: 0, max: 4));
      for (var i = 0; i <= restarts; i++) {
        if (i > 0) {
          store.dispose();
          wire = Wire(core)..hold = true;
          store = connect();
          missing();
          store.dispatch(const OpenNote('#dev', 'notes'));
          // Even a live answer reusing the old seq is unrelated.
          missing(receipt: originalSeq);
        }
        expect(note(store).text, mine);
        expect(note(store).canType, isTrue);
        expect(note(store).editable, isFalse);
        final count = tc.draw(integers(min: 1, max: 4));
        for (var j = 0; j < count; j++) {
          mine += String.fromCharCode(0x1f340 + 4 * i + j);
          type(store, mine);
          expect(note(store).text, mine);
          if (tc.draw(booleans())) {
            final peer = String.fromCharCode(97 + 4 * i + j);
            core.handleLine(peerPrefix(peer).encode());
            theirs = peer + theirs;
          }
        }
        expect(store.draftError, isNull);
        expect(wire.ops('edit'), isEmpty);
        expect(wire.ops('doc_selection'), isEmpty);
      }
      if (barrier != 'none') {
        final changed = core.handle({'op': 'snapshot'}).toJson();
        final shared = '$theirs|${taken ? 'A' : ''}';
        var before = mine;
        final copies = <String>[];
        if (barrier == 'permission') {
          // A live request waits for its own receipt. After restart, the
          // token can prove acceptance; read-only rules out a retry.
          if (missingReceipt || restarts > 0 && !taken) {
            copies.add(mine);
            before = shared;
          } else if (restarts > 0) {
            before = '$theirs$mine';
          }
          wire.happen(
            Command.docAccess(chat: '#dev', id: 'notes', editable: false),
          );
          expect(note(store).canType, isFalse);
          expect(wire.ops('edit'), isEmpty);
          expect(wire.ops('doc_selection'), isEmpty);
          missing();
        } else {
          changed[barrier] = barrier == 'simulated' ? false : 'changed';
          store.dispatch(CoreSnapshot(Snapshot.fromJson(changed)));
          expect(note(store).text, mine);
        }
        expect(note(store).canType, isTrue);
        expect(note(store).text, before);
        type(store, '$before!');
        expect(note(store).text, '$before!');
        expect(store.draftError, isNull);
        expect(wire.ops('edit'), isEmpty);
        expect(wire.ops('doc_selection'), isEmpty);
        store.dispose();
        wire = Wire(core)..hold = true;
        store = connect();
        if (barrier == 'permission') {
          core.handleLine(
            Command.docAccess(
              chat: '#dev',
              id: 'notes',
              editable: true,
            ).encode(),
          );
        }
        wire.deliverAll();
        expect(note(store).kept, [...copies, '$before!']);
        expect(wire.ops('edit'), isEmpty);
        expect(store.state.docAt(key)?.text, shared);
        return;
      }
      if (restarts == 0) {
        wire.happen(const Command.snapshot());
        expect(wire.ops('edit'), isEmpty);
        if (answer != null) store.dispatch(CoreSnapshot(answer));
      }
      wire.deliverAll();
      store.dispatch(NoteInput(key, const SendAgain()));
      wire.happen(const Command.snapshot());
      wire.deliverAll();
      final shared = missingReceipt ? '|A' : mine;
      expect(store.state.docAt(key)?.text, '$theirs$shared');
      expect(note(store).text, '$theirs$shared');
      expect(note(store).kept, [if (missingReceipt) mine]);
      final edits = wire.ops('edit');
      final retry = restarts > 0 && !taken;
      expect(
        edits,
        hasLength(
          missingReceipt
              ? 0
              : retry
              ? 2
              : 1,
        ),
      );
      if (retry) {
        for (final field in ['base', 'text', 'edit_token']) {
          expect(edits.first[field], original[field]);
        }
      }
    } finally {
      store.dispose();
    }
  }, testCases: 100);

  test('a changed pairing cannot replace the editor or enter its archive', () {
    final wire = Wire(machine);
    final store = start(wire);
    wire.hold = true;
    type(store, 'original');
    omit(store);
    final changed = machine.handle({'op': 'snapshot'});
    store.dispatch(
      CoreSnapshot(
        Snapshot.fromJson({
          ...changed.toJson(),
          'remote_endpoint': 'other',
          'docs': [
            for (final doc in changed.docs!)
              {...doc.toJson(), 'text': 'foreign'},
          ],
        }),
      ),
    );
    expect(note(store).text, 'original');
    type(store, 'original + local');
    store.dispatch(const OpenNote('#general', 'notes'));
    expect(store.state.activeChat, key);
    expect(store.draftError, isNull);
    expect(note(store).text, 'original + local');
    expect(readBook(saved)['remote'], isNull);
    expect(saved.readAsStringSync(), isNot(contains('foreign')));
    expect(onlyEntry(readBook(saved))['kept'], ['original + local']);
    wire.happen(const Command.snapshot());
    type(store, 'original + local!');
    expect(wire.ops('edit'), hasLength(1));
    store.dispose();
    final next = Wire(machine);
    final resumed = start(next);
    addTearDown(resumed.dispose);
    expect(note(resumed).kept, ['original + local!']);
    expect(next.ops('edit'), isEmpty);
  });

  for (final detached in [false, true]) {
    testWidgets('320px at 3×: edit from Review drafts after restart '
        '(separate copy: $detached)', (tester) async {
      tester.view.devicePixelRatio = 1;
      tester.view.physicalSize = const Size(320, 640);
      addTearDown(tester.view.reset);
      tester.platformDispatcher.textScaleFactorTestValue = 3;
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      final wire = Wire(machine);
      final store = start(wire);
      if (detached) {
        wire.hold = true;
        type(store, 'submitted');
        wire.swallow();
        final gone = machine.handle({'op': 'snapshot'}).toJson()
          ..remove('docs')
          ..['seq'] = wire.seqs('edit').single;
        store.dispatch(CoreSnapshot(Snapshot.fromJson(gone)));
      } else {
        omit(store);
      }
      type(store, 'private');
      store.dispose();
      final next = Wire(machine)..hold = true;
      final resumed = start(next);
      omit(resumed);
      await tester.pumpWidget(LaliaApp(store: resumed));
      await tester.tap(find.byTooltip('Review drafts'));
      await tester.pumpAndSettle();
      expect(
        find.textContaining(
          detached ? 'separate copy' : 'shared automatically',
        ),
        findsOneWidget,
      );
      await tester.ensureVisible(find.text('Edit local draft'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Edit local draft'));
      await tester.pumpAndSettle();
      expect(resumed.state.activeChat, key);
      expect(find.text('private'), findsOneWidget);
      tester.testTextInput.enterText('private!');
      await tester.pump();
      expect(note(resumed).text, 'private!');
      expect(find.textContaining('Editing locally'), findsOneWidget);
      expect(next.ops('edit'), isEmpty);
      expect(tester.takeException(), isNull);
      resumed.dispose();
      final back = Wire(machine);
      final returned = start(back);
      addTearDown(returned.dispose);
      expect(note(returned).text, detached ? 'submitted' : 'private!');
      expect(note(returned).kept, [if (detached) 'private!']);
      expect(back.ops('edit'), hasLength(detached ? 0 : 1));
    });
  }

  property(
    'crash at every step: local suffix and peer prefix each survive once',
    (tc) {
      // Independent oracle: edits to opposite ends of a permanent separator
      // commute. A first committed edit supplies a non-null preceding token.
      final core = ReferenceMachine();
      final memory = Memory();
      var wire = Wire(core);
      Store connect() => Store(wire, clientId: 'a', drafts: NoteDrafts(memory));
      var store = connect()..dispatch(const OpenNote('#dev', 'notes'));
      type(store, '|');
      wire.hold = true;
      var mine = '', theirs = '';
      try {
        final count = tc.draw(integers(min: 1, max: 15));
        for (var i = 0; i < count; i++) {
          final letter = String.fromCharCode(0x1f340 + i);
          mine += letter;
          type(store, '${note(store).text}$letter');
          if (tc.draw(booleans())) {
            mine += '$i';
            type(store, '${note(store).text}$i');
          }
          if (tc.draw(booleans())) {
            final remote = String.fromCharCode(65 + i);
            theirs = remote + theirs;
            core.handleLine(peerPrefix(remote).encode());
          }
          // Lose the request, lose its answer or hear it and lose the next.
          switch (tc.draw(integers(min: 0, max: 2))) {
            case 1:
              wire.swallow();
            case 2:
              wire.deliver();
          }
          expect(store.draftError, isNull);
          store.dispose();
          wire = Wire(core)..hold = true;
          store = connect();
          wire.deliver();
          expect(store.draftError, isNull);
          wire.deliverAll();
          store.dispatch(const OpenNote('#dev', 'notes'));
          wire.deliverAll();
          expect(store.draftError, isNull);
          expect(note(store).kept, isEmpty);
          expect(store.state.docAt(key)?.text, '$theirs|$mine');
          expect(memory.data, isNull);
        }
      } finally {
        store.dispose();
      }
    },
    testCases: 60,
  );

  test('moving the caret does not rewrite a dirty checkpoint', () {
    final memory = Memory();
    final wire = Wire(machine);
    final store = Store(wire, clientId: 'a', drafts: NoteDrafts(memory))
      ..dispatch(const OpenNote('#dev', 'notes'));
    addTearDown(store.dispose);
    wire.hold = true;
    type(store, 'xyz');
    final writes = memory.writes;
    store.dispatch(NoteInput(key, const Typed('xyz', 1, 1)));
    expect(note(store).selExtent, 1);
    expect(memory.writes, writes);
    type(store, 'xyzz');
    expect(memory.writes, writes + 1);
  });

  for (final failure in [DraftFailure.full, StateError('private text')]) {
    test(
      'block sends and report ${failure.runtimeType} without quoting text',
      () {
        final memory = Memory()..failure = failure;
        final wire = Wire(machine);
        final store = Store(wire, clientId: 'a', drafts: NoteDrafts(memory))
          ..dispatch(const OpenNote('#dev', 'notes'));
        addTearDown(store.dispose);
        type(store, 'private text');
        expect(
          store.draftError,
          contains(failure == DraftFailure.full ? 'No room' : 'unexpected'),
        );
        expect(store.draftError, isNot(contains('private text')));
        expect(store.canSetAside, isFalse);
        expect(wire.ops('edit'), isEmpty);
      },
    );
  }

  test('an invalid replacement cannot displace the last readable edit', () {
    final memory = Memory();
    final wire = Wire(machine);
    var token = 'valid';
    final store = Store(
      wire,
      clientId: 'a',
      drafts: NoteDrafts(memory),
      editToken: () => token,
    )..dispatch(const OpenNote('#dev', 'notes'));
    addTearDown(store.dispose);
    wire.hold = true;
    type(store, 'first');
    type(store, 'first second');
    final good = memory.data;
    token = 'invalid token';
    wire.deliver();
    expect(store.draftError, contains('verify'));
    expect(memory.data, same(good));
    expect(wire.ops('edit'), hasLength(1));
  });

  for (final submitted in [true, false]) {
    for (final preceding in [true, false]) {
      test('peer advances past ${submitted ? 'a lost edit' : 'offline typing'} '
          'with ${preceding ? 'an unchanged' : 'no'} preceding token', () {
        final wire = Wire(machine);
        final store = start(wire);
        final base = preceding ? 'a' : '';
        if (preceding) type(store, base);
        wire.hold = true;
        if (!submitted) store.dispatch(const CoreStopped('lost'));
        type(store, '$base!');
        final lost = note(store).sent;
        expect(lost != null, submitted);
        store.dispose();
        machine.handleLine(peerPrefix('R').encode());
        final next = Wire(machine);
        final resumed = start(next);
        addTearDown(resumed.dispose);
        expect(resumed.draftError, isNull);
        if (preceding) {
          expect(note(resumed).base, 'Ra!');
          expect(note(resumed).kept, isEmpty);
          final sent = next.ops('edit').single;
          expect(sent['base'], 1);
          if (lost != null) expect(sent['edit_token'], lost.token);
        } else {
          expect(note(resumed).base, 'R');
          expect(note(resumed).kept, ['!']);
          expect(next.ops('edit'), isEmpty);
        }
      });
    }
  }

  test(
    'without prior facts a higher revision alone cannot authorize restore',
    () {
      final wire = Wire(machine);
      final store = start(wire);
      store.dispatch(const CoreStopped('lost'));
      type(store, 'private');
      final draft = note(store).copy()..facts = null;
      store.dispose();
      machine.handleLine(peerPrefix('peer').encode());
      final next = Wire(machine);
      final resumed = Store(next, clientId: 'direct')
        ..dispatch(RestoreNote(draft, singleWriter: true));
      addTearDown(resumed.dispose);
      expect(note(resumed).kept, ['private']);
      expect(next.ops('edit'), isEmpty);
    },
  );

  test('a lost request retries only the saved edit, before later typing', () {
    final wire = Wire(machine);
    final store = start(wire);
    wire.hold = true;
    type(store, '🥕');
    final sent = wire.ops('edit').single;
    expect(saved.statSync().mode & 0x1ff, 0x180);
    expect(saved.parent.statSync().mode & 0x1ff, 0x1c0);
    type(store, '🥕  \n');
    store.dispose();
    // A crash before the next rename leaves an uncommitted file.
    File('${saved.parent.path}/next').writeAsStringSync('{');
    final next = Wire(machine)..hold = true;
    final resumed = start(next);
    addTearDown(resumed.dispose);
    next.deliver(); // first snapshot
    expect(resumed.draftError, isNull);
    expect(next.ops('edit').single..remove('seq'), sent..remove('seq'));
    expect(next.ops('doc_selection'), isEmpty);
    expect(note(resumed).open, isFalse);
    expect(note(resumed).text, '🥕  \n');
    expect((note(resumed).selBase, note(resumed).selExtent), (5, 0));
    next.deliver();
    final later = next.ops('edit').last;
    expect([later['base'], later['text']], [1, '🥕  \n']);
    expect(later['edit_token'], isNot(sent['edit_token']));
    next.deliverAll();
    expect(note(resumed).base, '🥕  \n');
    expect(saved.existsSync(), isFalse);
  });

  for (final taken in [false, true]) {
    test('lost ${taken ? 'reply' : 'request'} with no later typing; '
        'wait for the missing document even across another save', () {
      final wire = Wire(machine);
      final store = start(wire);
      wire.hold = true;
      type(store, 'once');
      if (taken) wire.swallow();
      store.dispose();
      final partial = Wire(machine)..hold = true;
      final waiting = start(partial);
      final first = machine.handle({'op': 'snapshot'});
      waiting.dispatch(
        CoreSnapshot(
          Snapshot.fromJson({
            ...first.toJson(),
            'docs': [
              for (final doc in first.docs!)
                if (doc.chat != '#dev') doc.toJson(),
            ],
          }),
        ),
      );
      waiting.dispatch(const OpenNote('#general', 'notes'));
      waiting.dispatch(
        NoteInput(
          noteLink('#general', 'notes'),
          const Typed('elsewhere', 9, 9),
        ),
      );
      expect(partial.ops('edit').single['chat'], '#general');
      waiting.dispose();

      final next = Wire(machine);
      final resumed = start(next);
      addTearDown(resumed.dispose);
      expect(resumed.draftError, isNull);
      expect(note(resumed).base, 'once');
      expect(note(resumed).revision, 1);
      expect(resumed.state.doc('#general', 'notes')?.text, 'elsewhere');
      expect(
        next.ops('edit').where((e) => e['chat'] == '#dev'),
        hasLength(taken ? 0 : 1),
      );
      expect(saved.existsSync(), isFalse);
    });
  }

  test('neither a stopped core nor an early open consumes recovery', () {
    final wire = Wire(machine);
    final store = start(wire);
    wire.hold = true;
    type(store, 'recover me');
    store.dispose();
    final before = saved.readAsStringSync();
    for (final stopped in [true, false]) {
      final early = Store(Wire(machine), clientId: 'early');
      if (stopped) early.dispatch(const CoreStopped('gone'));
      early.dispatch(const OpenNote('#dev', 'notes'));
      final drafts = NoteDrafts(LocalDraftFile(path));
      // Without a live startup snapshot the queue has not opened the
      // checkpoint. An early editor after open must not take ownership.
      if (!stopped) drafts.open(early.state.core);
      final effects = <Effect>[];
      final state = drafts.restore(early.state, effects, newEditToken);
      expect(effects, isEmpty);
      if (stopped) {
        drafts.capture(state);
      } else {
        expect(() => drafts.capture(state), throwsA(DraftFailure.stale));
        expect(drafts.pending.single.text, 'recover me');
      }
      expect(drafts.generation, 0);
      drafts.close();
      early.dispose();
      expect(saved.readAsStringSync(), before);
    }
    final resumed = start(Wire(machine));
    addTearDown(resumed.dispose);
    expect(note(resumed).base, 'recover me');
  });

  test('another local edit can hide success; keep, reopen and discard', () {
    final wire = Wire(machine);
    final store = start(wire);
    wire.hold = true;
    type(store, 'one');
    type(store, 'one two');
    wire.swallow();
    store.dispose();
    machine.handle({
      'op': 'edit',
      'chat': '#dev',
      'id': 'notes',
      'base': 1,
      'text': 'other',
      'edit_token': 'other_writer',
    });
    for (final discard in [false, true]) {
      final next = Wire(machine);
      final resumed = start(next);
      expect(note(resumed).text, 'other');
      expect(note(resumed).kept, ['one two']);
      expect(next.ops('edit'), isEmpty);
      if (discard) resumed.dispatch(NoteInput(key, const Discard('one two')));
      resumed.dispose();
    }
    final next = Wire(machine);
    final resumed = start(next);
    addTearDown(resumed.dispose);
    expect(note(resumed).kept, isEmpty);
    expect(next.ops('edit'), isEmpty);
    expect(saved.existsSync(), isFalse);
  });

  for (final oldAtSend in [true, false]) {
    test('no token evidence at ${oldAtSend ? 'send' : 'restart'}', () {
      Store connect(Wire wire, {required bool old}) {
        wire.hold = true;
        final store = start(wire);
        final data = machine.handle({'op': 'snapshot'}).toJson();
        if (old) {
          data['docs'] = [
            for (final doc in Snapshot.fromJson(data).docs!)
              doc.toJson()..remove('edit_tokens'),
          ];
        }
        store.dispatch(CoreSnapshot(Snapshot.fromJson(data)));
        store.dispatch(const OpenNote('#dev', 'notes'));
        return store;
      }

      final store = connect(Wire(machine), old: oldAtSend);
      type(store, 'uncertain');
      store.dispose();
      final next = Wire(machine);
      final resumed = connect(next, old: !oldAtSend);
      addTearDown(resumed.dispose);
      expect(note(resumed).kept, ['uncertain']);
      expect(next.ops('edit'), isEmpty);
    });
  }

  test('a refusal survives permission returning; retry remains explicit', () {
    final wire = Wire(machine);
    final store = start(wire);
    wire.hold = true;
    type(store, 'mine');
    void access(bool value) => machine.handleLine(
      Command.docAccess(chat: '#dev', id: 'notes', editable: value).encode(),
    );
    access(false);
    wire.deliverAll();
    store.dispose();
    access(true);
    final next = Wire(machine);
    final resumed = start(next);
    addTearDown(resumed.dispose);
    expect(note(resumed).stuck, isTrue);
    expect(next.ops('edit'), isEmpty);
    resumed.dispatch(NoteInput(key, const SendAgain()));
    expect(note(resumed).base, 'mine');
    expect(saved.existsSync(), isFalse);
  });

  test('a competing window or a failed write cannot send an edit', () {
    final wire = Wire(machine);
    final store = start(wire);
    addTearDown(store.dispose);
    final other = Wire(machine);
    final second = start(other);
    addTearDown(second.dispose);
    type(second, 'second');
    expect(second.draftError, contains('Another window'));
    expect(second.canSetAside, isFalse);
    expect(other.ops('edit'), isEmpty);
    Directory('${saved.parent.path}/next').createSync();
    type(store, 'first');
    expect(store.draftError, isNotNull);
    expect(note(store).text, 'first');
    expect(wire.ops('edit'), isEmpty);
    expect(saved.existsSync(), isFalse);
  });

  test('rebind moved drafts as copies only, including a missing note', () {
    final wire = Wire(machine);
    final store = start(wire);
    wire.hold = true;
    type(store, 'personal');
    store.dispose();
    final other = '${dir.path}/other';
    File('$other.lock').createSync();
    start(Wire(machine), history: other).dispose();
    final copy = saved.copySync('$other.lock.drafts/saved');
    final partial = start(Wire(machine)..hold = true, history: other);
    final first = machine.handle({'op': 'snapshot'}).toJson()..remove('docs');
    partial.dispatch(CoreSnapshot(Snapshot.fromJson(first)));
    expect(partial.unavailableDrafts.single.text, 'personal');
    expect(partial.unavailableDrafts.single.localCopy, isTrue);
    partial.dispose();
    expect(copy.readAsBytesSync(), saved.readAsBytesSync());
    final next = Wire(machine);
    final resumed = start(next, history: other);
    addTearDown(resumed.dispose);
    expect(resumed.draftError, isNull);
    expect(note(resumed).text, isEmpty);
    expect(note(resumed).kept, ['personal']);
    expect(next.ops('edit'), isEmpty);
    type(resumed, 'new');
    expect(next.ops('edit').single['text'], 'new');
    expect(note(resumed).kept, ['personal']);
  });

  test('a different lock stamp keeps the text without retrying', () {
    final wire = Wire(machine);
    final store = start(wire);
    wire.hold = true;
    type(store, 'sent');
    type(store, 'sent + latest');
    store.dispose();
    writeBook(saved, readBook(saved)..['changed'] = 0);
    final next = Wire(machine);
    final resumed = start(next);
    addTearDown(resumed.dispose);
    expect(resumed.draftError, isNull);
    expect(note(resumed).kept, ['sent + latest']);
    expect(next.ops('edit'), isEmpty);
  });

  for (final outcome in [
    'taken',
    'same text, different token',
    'later typing',
  ]) {
    test('moved checkpoint after a lost reply: $outcome', () {
      final wire = Wire(machine);
      final store = start(wire);
      wire.hold = true;
      type(store, 'sent');
      if (outcome == 'same text, different token') {
        machine.handleLine(
          Command.edit(
            chat: '#dev',
            id: 'notes',
            base: 0,
            text: 'sent',
            editToken: 'another',
          ).encode(),
        );
      } else {
        wire.swallow();
      }
      if (outcome == 'later typing') type(store, 'sent + private');
      store.dispose();
      writeBook(saved, readBook(saved)..['changed'] = 0);

      // A save of another note can rebind this one before it is listed.
      final waiting = start(Wire(machine)..hold = true);
      final first = machine.handle({'op': 'snapshot'});
      waiting.dispatch(
        CoreSnapshot(
          Snapshot.fromJson({
            ...first.toJson(),
            'docs': [
              for (final doc in first.docs!)
                if (doc.chat != '#dev') doc.toJson(),
            ],
          }),
        ),
      );
      waiting.dispatch(const OpenNote('#general', 'notes'));
      waiting.dispatch(
        NoteInput(noteLink('#general', 'notes'), const Typed('new', 3, 3)),
      );
      waiting.dispose();
      final next = Wire(machine);
      final resumed = start(next);
      addTearDown(resumed.dispose);
      expect(resumed.draftError, isNull);
      expect(note(resumed).text, 'sent');
      expect(note(resumed).kept, [
        if (outcome == 'same text, different token') 'sent',
        if (outcome == 'later typing') 'sent + private',
      ]);
      expect(next.ops('edit').where((e) => e['chat'] == '#dev'), isEmpty);
    });
  }

  test(
    'read the positional format and preserve newer fields and order-independent JSON',
    () {
      final wire = Wire(machine);
      final store = start(wire);
      wire.hold = true;
      type(store, 'first');
      store.dispose();
      final lock = File('$path.lock');
      final binding = jsonEncode([
        lock.resolveSymbolicLinksSync(),
        lock.statSync().changed.microsecondsSinceEpoch,
        true,
        null,
        null,
      ]);
      final entries = [
        {
          'id': 'notes',
          'chat': '#dev',
          'kept': ['apart'],
          'seen': [0, '', null],
          'base': [0, ''],
          'draft': [
            'ab',
            [-1, -1],
            2,
            2,
          ],
          'sent': [
            2,
            'a',
            'old-token',
            true,
            [-1],
            [0, -1],
          ],
          'newer': {'color': 'green'},
        },
      ];
      final hash = sha256.convert(utf8.encode(jsonEncode([binding, entries])));
      saved.writeAsStringSync(jsonEncode(['$hash', binding, entries]));
      final next = Wire(machine)..hold = true;
      final resumed = start(next);
      next.deliver();
      expect(resumed.draftError, isNull);
      expect(next.ops('edit').single['edit_token'], 'old-token');
      expect(note(resumed).text, 'ab');
      resumed.dispose();
      final fields = readBook(saved);
      expect(onlyEntry(fields)['newer'], {'color': 'green'});
      writeBook(saved, {
        'later': [42, true, null],
        ...fields,
      });
      final again = start(Wire(machine));
      addTearDown(again.dispose);
      expect(again.draftError, isNull);
      expect(note(again).base, 'ab');
      expect(note(again).kept, ['apart']);
      final written = readBook(saved);
      expect(written['later'], [42, true, null]);
      expect(onlyEntry(written)['newer'], {'color': 'green'});
    },
  );

  testWidgets(
    'set aside a torn checkpoint explicitly; preserve bytes and later typing',
    (tester) async {
      final wire = Wire(machine);
      final store = start(wire);
      wire.hold = true;
      type(store, 'private');
      store.dispose();
      final broken = [...saved.readAsBytesSync().take(70), 0xff];
      saved.writeAsBytesSync(broken);
      final next = Wire(machine);
      final resumed = start(next);
      addTearDown(resumed.dispose);
      expect(resumed.draftError, contains('damaged'));
      type(resumed, 'new');
      expect(next.ops('edit'), isEmpty);
      expect(saved.readAsBytesSync(), broken);
      await tester.pumpWidget(LaliaApp(store: resumed));
      await tester.tap(find.text('Review drafts'));
      await tester.pump();
      await tester.tap(find.text('Set aside file and start fresh'));
      await tester.pump();
      expect(resumed.draftError, isNull);
      expect(File(resumed.draftBackup!).readAsBytesSync(), broken);
      expect(next.ops('edit'), isEmpty);
      expect(note(resumed).stuck, isTrue);
      resumed.dispatch(const Escape());
      resumed.dispatch(NoteInput(key, const SendAgain()));
      expect(note(resumed).base, 'new');
      expect(next.ops('edit'), hasLength(1));
    },
  );

  test('reject damaged checksums and refuse to set aside a newer file', () {
    final wire = Wire(machine);
    final store = start(wire);
    wire.hold = true;
    type(store, 'private');
    store.dispose();
    saved.writeAsStringSync(
      saved.readAsStringSync().replaceFirst('private', 'changed'),
    );
    final next = Wire(machine);
    final resumed = start(next);
    addTearDown(resumed.dispose);
    expect(resumed.canSetAside, isTrue);
    expect(note(resumed).text, isEmpty);
    expect(next.ops('edit'), isEmpty);
    saved.writeAsStringSync('newer');
    resumed.dispatch(const ReviewDrafts());
    resumed.setDraftsAside();
    expect(resumed.draftError, contains('changed on disk'));
    expect(saved.readAsStringSync(), 'newer');
  });

  test('a valid digest does not excuse duplicate fields or missing proof', () {
    final first = Wire(machine);
    final store = start(first);
    first.hold = true;
    type(store, 'original');
    store.dispose();
    final fields = readBook(saved);
    final valid = jsonEncode(fields);
    onlyEntry(fields).remove('token');
    for (final body in [
      valid.replaceFirst('{', '{"future":1,"future":2,'),
      jsonEncode(fields),
      jsonEncode({
        ...fields,
        'notes': [
          {'chat': '#dev', 'id': 'notes', 'kept': []},
        ],
      }),
    ]) {
      final bytes = utf8.encode('${sha256.convert(utf8.encode(body))}\n$body');
      saved.writeAsBytesSync(bytes);
      final wire = Wire(machine);
      final resumed = start(wire);
      expect(resumed.canSetAside, isTrue);
      expect(wire.ops('edit'), isEmpty);
      expect(saved.readAsBytesSync(), bytes);
      resumed.dispose();
    }
  });

  test('a checkpoint copied between pairings is never displayed or sent', () {
    final local = 'a' * 64;
    String history(String remote) => '${dir.path}/$local-$remote.json.lock';
    Store paired(Wire wire, String remote) {
      File(history(remote)).createSync();
      wire.hold = true;
      final snapshot = machine.handle({'op': 'snapshot'}).toJson()
        ..['simulated'] = false
        ..['local_endpoint'] = local
        ..['remote_endpoint'] = remote;
      return start(wire, history: dir.path)
        ..dispatch(CoreSnapshot(Snapshot.fromJson(snapshot)))
        ..dispatch(const OpenNote('#dev', 'notes'));
    }

    final b = 'b' * 64, c = 'c' * 64;
    final store = paired(Wire(machine), b);
    type(store, 'private to b');
    store.dispose();
    paired(Wire(machine), c).dispose();
    final copy = File(
      '${history(b)}.drafts/saved',
    ).copySync('${history(c)}.drafts/saved');
    final original = copy.readAsBytesSync();
    final wire = Wire(machine);
    final other = paired(wire, c);
    addTearDown(other.dispose);
    expect(other.draftError, contains('another pairing'));
    expect(other.unavailableDrafts, isEmpty);
    expect(note(other).text, isEmpty);
    expect(note(other).kept, isEmpty);
    expect(wire.ops('edit'), isEmpty);
    other.dispatch(const ReviewDrafts());
    other.setDraftsAside();
    expect(File(other.draftBackup!).readAsBytesSync(), original);
    type(other, 'only c');
    expect(wire.ops('edit').single['text'], 'only c');
  });

  test(
    'discard only the reviewed unavailable draft, even after closing it',
    () {
      final wire = Wire(machine);
      final store = start(wire);
      addTearDown(store.dispose);
      wire.hold = true;
      type(store, 'first');
      final data = machine.handle({'op': 'snapshot'}).toJson()
        ..remove('docs')
        ..['seq'] = wire.seqs('edit').single
        ..['error'] = 'unknown document';
      store.dispatch(CoreSnapshot(Snapshot.fromJson(data)));
      store.dispatch(const SelectChat('#general'));
      store.dispatch(const ReviewDrafts());
      final stale = store.unavailableDrafts.single;
      expect(stale.text, 'first');
      wire.happen(const Command.snapshot());
      store.discardUnavailable(stale);
      expect(saved.existsSync(), isTrue);
      final gone = machine.handle({'op': 'snapshot'}).toJson()..remove('docs');
      store.dispatch(CoreSnapshot(Snapshot.fromJson(gone)));
      store.discardUnavailable(store.unavailableDrafts.single);
      expect(store.state.notes[key], isNull);
      expect(saved.existsSync(), isFalse);
      expect(wire.ops('edit'), hasLength(1));
    },
  );

  testWidgets('review drafts remains reachable in a narrow window at 3×', (
    tester,
  ) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(320, 480);
    tester.platformDispatcher.textScaleFactorTestValue = 3;
    addTearDown(tester.view.reset);
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    final store = start(Wire(machine)..hold = true)
      ..dispatch(const CoreStopped('gone'));
    addTearDown(store.dispose);
    await tester.pumpWidget(LaliaApp(store: store));
    expect(tester.takeException(), isNull);
    await tester.tap(find.byTooltip('Review drafts'));
    await tester.pumpAndSettle();
    expect(find.textContaining('Reopen it to check'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('a stop before the first snapshot gives a recovery notice', (
    tester,
  ) async {
    final store = start(Wire(machine)..hold = true)
      ..dispatch(const CoreStopped('gone'));
    addTearDown(store.dispose);
    await tester.pumpWidget(LaliaApp(store: store));
    await tester.tap(find.text('Review drafts'));
    await tester.pump();
    expect(find.textContaining('Reopen it to check'), findsOneWidget);
    expect(store.canSetAside, isFalse);
  });

  testWidgets('a permanently missing draft can be read and discarded', (
    tester,
  ) async {
    final wire = Wire(machine);
    final store = start(wire);
    wire.hold = true;
    type(store, 'only copy');
    store.dispose();
    final next = Wire(machine)..hold = true;
    final resumed = start(next);
    addTearDown(resumed.dispose);
    resumed.dispatch(
      CoreSnapshot(
        Snapshot.fromJson(
          machine.handle({'op': 'snapshot'}).toJson()..remove('docs'),
        ),
      ),
    );
    await tester.pumpWidget(LaliaApp(store: resumed));
    await tester.tap(find.text('Review drafts'));
    await tester.pump();
    expect(find.text('only copy'), findsOneWidget);
    await tester.tap(find.text('Discard local drafts'));
    await tester.pump();
    expect(saved.existsSync(), isTrue);
    await tester.tap(find.text('Confirm discard'));
    await tester.pump();
    expect(saved.existsSync(), isFalse);
    expect(next.ops('edit'), isEmpty);
  });

  test('changed disk state blocks stale saves, including late replies', () {
    final wire = Wire(machine);
    final store = start(wire);
    addTearDown(store.dispose);
    wire.hold = true;
    type(store, 'first');
    saved.writeAsStringSync('newer');
    type(store, 'second');
    wire.deliverAll();
    expect(saved.readAsStringSync(), 'newer');
    expect(wire.ops('edit'), hasLength(1));
    expect(store.draftError, isNotNull);
  });

  test('never reinterpret a draft against a replaced base', () {
    final wire = Wire(machine);
    final store = start(wire);
    type(store, 'before');
    store.dispatch(const CoreStopped('offline'));
    type(store, 'before + mine');
    store.dispose();

    final other = Wire(ReferenceMachine());
    other.happen(
      Command.edit(
        chat: '#dev',
        id: 'notes',
        base: 0,
        text: 'different',
        editToken: 'another',
      ),
    );
    final resumed = start(other);
    addTearDown(resumed.dispose);
    expect(note(resumed).text, 'different');
    expect(note(resumed).kept, ['before + mine']);
    expect(other.ops('edit'), isEmpty);
  });

  test('detect rollback past a peer update heard while awaiting a reply', () {
    final wire = Wire(machine);
    final store = start(wire);
    wire.hold = true;
    type(store, 'pending');
    wire.happen(
      Command.edited(
        chat: '#dev',
        id: 'notes',
        author: 'mira',
        at: 0,
        delete: 0,
        insert: 'peer',
      ),
    );
    expect(note(store).facts?.text, 'peer');
    store.dispose();
    final next = Wire(ReferenceMachine());
    final resumed = start(next);
    addTearDown(resumed.dispose);
    expect(note(resumed).kept, ['pending']);
    expect(next.ops('edit'), isEmpty);
  });

  for (final rollback in [true, false]) {
    test(
      'a lost submission cannot retry on ${rollback ? 'rollback' : 'a fork'}',
      () {
        final wire = Wire(machine);
        final store = start(wire);
        type(store, 'old base');
        wire.hold = true;
        type(store, 'old base + draft');
        final draft = note(store);
        store.dispose();
        final replacement = ReferenceMachine();
        if (!rollback) {
          replacement.handleLine(
            Command.edit(
              chat: '#dev',
              id: 'notes',
              base: 0,
              text: 'new base',
              editToken: 'other',
            ).encode(),
          );
        }
        for (final direct in [true, false]) {
          final next = Wire(replacement);
          final resumed = direct
              ? Store(next, clientId: 'direct')
              : start(next);
          if (direct) resumed.dispatch(RestoreNote(draft, singleWriter: true));
          expect(note(resumed).kept, ['old base + draft']);
          expect(note(resumed).text, rollback ? '' : 'new base');
          expect(next.ops('edit'), isEmpty);
          resumed.dispose();
        }
      },
    );
  }

  final peer = Platform.environment['LALIA_PEER'];
  test(
    'only the original paired history resumes typing after a stop',
    () async {
      final (:dirs, :ids) = await pairedProfiles(peer!, dir);
      final first = await ProcessCore.start(peer, stateFile: dirs.first);
      final store = Store(first, clientId: 'a');
      await until(store, (s) => s.baseline);
      store.dispatch(const OpenNote('#dev', 'notes'));
      expect(await first.close(), 0);
      await until(store, (s) => s.coreStopped != null);
      type(store, 'offline typing');
      expect(store.draftError, isNull);
      await store.close();

      for (final i in [1, 0]) {
        final core = await ProcessCore.start(peer, stateFile: dirs[i]);
        final resumed = Store(core, clientId: 'again');
        try {
          await until(resumed, (s) => s.baseline && s.notes[key]?.sent == null);
          expect(resumed.draftError, isNull);
          expect(resumed.state.core.localEndpoint, ids[i]);
          expect(
            resumed.state.docAt(key)?.text,
            i == 0 ? 'offline typing' : '',
          );
        } finally {
          await resumed.close();
          expect(await core.close(), 0);
        }
      }
    },
    skip: peer == null ? 'LALIA_PEER is not set' : null,
  );

  final executable = Platform.environment['LALIA_CORE'];
  test(
    'desktop restart after sending but before reading the reply',
    () async {
      final core = await ProcessCore.start(executable!, stateFile: path);
      final store = Store(core, clientId: 'a');
      await until(store, (s) => s.baseline);
      store.dispatch(const OpenNote('#dev', 'notes'));
      type(store, 'first');
      expect(await store.flushDrafts(), isTrue);
      expect(note(store).sent, isNotNull);
      type(store, 'first second');
      // Detach before the reply and drain the latest checkpoint.
      await store.close();
      expect(await core.close(), 0);
      expect(saved.existsSync(), isTrue);
      final again = await ProcessCore.start(executable, stateFile: path);
      final resumed = Store(again, clientId: 'b');
      addTearDown(() async {
        await resumed.close();
        expect(await again.close(), 0);
      });
      await until(resumed, (s) => s.baseline && s.notes[key]?.sent == null);
      expect(resumed.draftError, isNull);
      expect(note(resumed).base, 'first second');
      expect(note(resumed).revision, 2);
      expect(await resumed.flushDrafts(), isTrue);
      expect(saved.existsSync(), isFalse);
    },
    skip: executable == null ? 'LALIA_CORE is not set' : null,
  );
}
