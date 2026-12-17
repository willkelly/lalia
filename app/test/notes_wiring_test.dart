// Shared notes between the window's state and the core: what the Store
// and the model owe the editor of a note, checked on the reference
// core.

import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/links.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/notes_sync.dart';
import 'package:lalia/ui/store.dart';

import 'support/invariants.dart';
import 'support/wire.dart';

final key = noteLink('#dev', 'notes');

/// A store on [wire] with the note of #dev open.
Store open(Wire wire, {String clientId = 't'}) {
  final store = Store(wire, clientId: clientId);
  addTearDown(store.dispose);
  store.dispatch(const OpenNote('#dev', 'notes'));
  return store;
}

void type(Store store, String text, [int? caret]) => store.dispatch(
  NoteInput(key, Typed(text, caret ?? text.length, caret ?? text.length)),
);

NotesSync note(Store store) => store.state.notes[key]!;
String core(Wire wire) => wire.machine
    .handle({'op': 'snapshot'})
    .docs!
    .firstWhere((d) => d.chat == '#dev')
    .text;

void main() {
  for (final changed in [
    'simulated',
    'local_endpoint',
    'remote_endpoint',
    'text',
    'token',
  ]) {
    test('never forward across a change of $changed during an omission', () {
      final wire = Wire(ReferenceMachine());
      final store = open(wire);
      type(store, 'base');
      Map<String, Object?> snapshot() =>
          wire.machine.handle({'op': 'snapshot'}).toJson();
      store.dispatch(
        CoreSnapshot(Snapshot.fromJson(snapshot()..remove('docs'))),
      );
      type(store, 'base + private');
      expect(note(store).text, 'base + private');
      final fresh = snapshot();
      final profile = changed == 'simulated' || changed.endsWith('endpoint');
      if (profile) {
        fresh[changed] = changed == 'simulated' ? false : 'different';
      } else {
        fresh['docs'] = [
          for (final d in Snapshot.fromJson(fresh).docs!)
            if (d.chat == '#dev')
              d.toJson()..[changed == 'text' ? 'text' : 'last_edit'] = 'other'
            else
              d.toJson(),
        ];
      }
      wire.hold = true;
      store.dispatch(CoreSnapshot(Snapshot.fromJson(fresh)));
      store.dispatch(NoteInput(key, const SendAgain()));
      if (profile) {
        expect(note(store).text, 'base + private');
        type(store, 'base + private!');
        expect(note(store).text, 'base + private!');
        expect(note(store).unavailable, isTrue);
      } else {
        expect(note(store).kept, ['base + private']);
      }
      expect(wire.ops('edit'), hasLength(1));
    });
  }

  for (final kind in ['permission', 'base']) {
    test('a missing $kind refusal keeps typing on a separate copy', () {
      final wire = Wire(ReferenceMachine());
      final store = open(wire);
      wire.hold = true;
      type(store, 'first');
      final refusal = wire.machine.handle({'op': 'snapshot'}).toJson()
        ..remove('docs')
        ..['seq'] = wire.seqs('edit').single
        ..['error'] = 'no permission'
        ..['error_kind'] = kind;
      store.dispatch(CoreSnapshot(Snapshot.fromJson(refusal)));
      type(store, 'first!');
      expect(note(store).text, 'first!');
      expect(note(store).label, contains('Editing locally · Separate copy'));
      wire.happen(const Command.snapshot());
      store.dispatch(NoteInput(key, const SendAgain()));
      expect(note(store).stuck, isFalse);
      expect(note(store).kept, ['first!']);
      expect(wire.ops('edit'), hasLength(1));
    });
  }

  test('an omitted note never granted for editing stays read only', () {
    final wire = Wire(ReferenceMachine())
      ..happen(Command.docAccess(chat: '#dev', id: 'notes', editable: false));
    final store = open(wire);
    final gone = wire.machine.handle({'op': 'snapshot'}).toJson()
      ..remove('docs');
    store.dispatch(CoreSnapshot(Snapshot.fromJson(gone)));
    type(store, 'ignored');
    expect(note(store).label, 'Note unavailable · Read only');
    expect(note(store).text, isEmpty);
    expect(store.unavailableDrafts, isEmpty);
    expect(wire.ops('edit'), isEmpty);
  });

  test('a push showing acceptance is not the answer to a live edit', () {
    final wire = Wire(ReferenceMachine());
    final store = open(wire);
    type(store, '|');
    wire.hold = true;
    type(store, '|A');
    final receipt = wire.machine.handleLine(wire.waiting.removeAt(0));
    final missing = wire.machine.handle({'op': 'snapshot'}).toJson()
      ..remove('docs');
    store.dispatch(CoreSnapshot(Snapshot.fromJson(missing)));
    type(store, '|AB');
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
    expect(wire.ops('edit'), hasLength(2));
    expect(note(store).text, '|AB');
    store.dispatch(CoreSnapshot(receipt));
    store.dispatch(CoreSnapshot(receipt));
    wire.deliverAll();
    expect(core(wire), 'peer|AB');
    expect(wire.ops('edit').map((e) => e['text']), ['|', '|A', 'peer|AB']);
  });

  test('a late key cannot publish a detached copy matching the return', () {
    final wire = Wire(ReferenceMachine());
    final store = open(wire);
    wire.hold = true;
    type(store, 'mine');
    wire.swallow();
    final gone = wire.machine.handle({'op': 'snapshot'}).toJson()
      ..remove('docs')
      ..['seq'] = wire.seqs('edit').single;
    store.dispatch(CoreSnapshot(Snapshot.fromJson(gone)));
    final version = note(store).version;
    store.dispatch(NoteInput(key, Drawn(version)));
    wire.happen(const Command.snapshot());
    store.dispatch(
      NoteInput(key, Typed('mine!', 5, 5, drawn: version, from: 'mine')),
    );
    store.dispatch(NoteInput(key, const Undo()));
    store.dispatch(NoteInput(key, const SendAgain()));
    expect(note(store).text, 'mine');
    expect(note(store).kept, ['mine!']);
    expect(wire.ops('edit'), hasLength(1));
  });

  test('a listing cannot supply the missing merge in a late success', () {
    final wire = Wire(ReferenceMachine());
    final store = open(wire);
    wire.hold = true;
    type(store, 'mine');
    wire.swallow();
    final gone = wire.machine.handle({'op': 'snapshot'}).toJson()
      ..remove('docs')
      ..['seq'] = wire.seqs('edit').single;
    type(store, 'mine!');
    wire.happen(const Command.snapshot());
    store.dispatch(CoreSnapshot(Snapshot.fromJson(gone)));
    store.dispatch(NoteInput(key, const SendAgain()));
    expect(note(store).text, 'mine');
    expect(note(store).kept, ['mine!']);
    expect(wire.ops('edit'), hasLength(1));
  });

  test('undo and redo cannot cross identical text from a new history', () {
    final wire = Wire(ReferenceMachine());
    final store = open(wire);
    type(store, 'base');
    final missing = wire.machine.handle({'op': 'snapshot'}).toJson()
      ..remove('docs');
    store.dispatch(CoreSnapshot(Snapshot.fromJson(missing)));
    type(store, 'base!');
    store.dispatch(NoteInput(key, const Undo()));
    expect(note(store).text, 'base');
    final fresh = wire.machine.handle({'op': 'snapshot'});
    wire.hold = true;
    store.dispatch(
      CoreSnapshot(
        Snapshot.fromJson({
          ...fresh.toJson(),
          'docs': [
            for (final d in fresh.docs!) {...d.toJson(), 'last_edit': 'other'},
          ],
        }),
      ),
    );
    store.dispatch(NoteInput(key, const Redo()));
    store.dispatch(NoteInput(key, const Undo()));
    expect(note(store).text, 'base');
    expect(wire.ops('edit'), hasLength(1));
  });

  test('every edit carries 128 random bits that no other edit has', () {
    final tokens = <String>{};
    for (var run = 0; run < 3; run++) {
      // The same session, saying the same things, as after a restart of
      // the app with its ids counted from one again.
      final wire = Wire(ReferenceMachine());
      final store = open(wire);
      for (final text in ['a', 'ab', 'abc', 'abcd']) {
        type(store, text);
      }
      final edits = wire.ops('edit');
      expect(edits, hasLength(4));
      for (final edit in edits) {
        final token = edit['edit_token'];
        expect(token, matches(RegExp(r'^[0-9a-f]{32}$')));
        expect(tokens.add('$token'), isTrue, reason: 'used twice: $token');
        expect(note(store).base, isNotEmpty);
      }
    }
    final many = {for (var i = 0; i < 2000; i++) newEditToken()};
    expect(many, hasLength(2000));
    // All the bits vary: none is the same in every token.
    for (var digit = 0; digit < 32; digit++) {
      expect({for (final t in many) t[digit]}.length, 16, reason: '$digit');
    }
  });

  test('a note is edited through the core and says how it stands', () {
    final wire = Wire(ReferenceMachine());
    final store = open(wire);
    expect(store.state.activeChat, key);
    expect(store.state.name(key), 'Meetup notes');
    expect(note(store).label, 'Saved on this device');
    wire.hold = true;
    type(store, 'Bring cable');
    expect(note(store).label, 'Saving…');
    type(store, 'Bring cable\n');
    expect(wire.ops('edit'), hasLength(1), reason: 'one in flight');
    wire.deliverAll();
    expect(wire.ops('edit'), hasLength(2));
    expect(note(store).text, 'Bring cable\n');
    expect(core(wire), 'Bring cable\n');
    expect(note(store).label, 'Saved on this device · Waiting to sync');
    // Nothing of it is a matter for the window's status line.
    expect(store.state.lastError, isNull);
    checkInvariants(store.state, 'note open');
  });

  test('a refusal reaches the note it refuses, and only the note', () {
    final wire = Wire(ReferenceMachine());
    final store = open(wire);
    type(store, 'one');
    wire.hold = true;
    type(store, 'one two');
    // Access goes while the edit is on its way.
    wire.machine.handleLine(
      Command.docAccess(chat: '#dev', id: 'notes', editable: false).encode(),
    );
    wire.deliverAll();
    expect(note(store).text, 'one two');
    expect(core(wire), 'one');
    expect(note(store).label, 'Not shared: you can no longer edit this note');
    expect(store.state.lastError, isNull);
    // The copy is kept with the note closed, and is there on return.
    store.dispatch(const SelectChat('#general'));
    expect(store.state.isOpen(key), isFalse);
    expect(note(store).open, isFalse);
    expect(note(store).text, 'one two');
    store.dispatch(const OpenNote('#dev', 'notes'));
    expect(note(store).text, 'one two');
    expect(wire.ops('edit'), hasLength(2), reason: 'not published');
    // With access back it can be shared, once, when asked.
    wire.hold = false;
    wire.happen(Command.docAccess(chat: '#dev', id: 'notes', editable: true));
    expect(core(wire), 'one');
    expect(wire.ops('edit'), hasLength(2));
    store.dispatch(NoteInput(key, const SendAgain()));
    expect(wire.ops('edit'), hasLength(3));
    expect(core(wire), 'one two');
    expect(note(store).label, 'Saved on this device · Waiting to sync');
  });

  test('text the core refuses stays, and is sent again only when asked', () {
    final wire = Wire(ReferenceMachine());
    final store = open(wire);
    wire.hold = true;
    type(store, 'kept');
    final seq = wire.seqs('edit').single;
    wire.waiting.clear();
    // An answer no core we know gives: refused for a reason of its own.
    final docs = wire.machine.handle({'op': 'snapshot'});
    store.dispatch(
      CoreSnapshot(
        Snapshot(
          rev: docs.rev,
          seq: seq,
          error: 'come back later',
          errorKind: 'busy',
          online: docs.online,
          simulated: true,
          chats: docs.chats,
          rows: docs.rows,
          docs: docs.docs,
        ),
      ),
    );
    expect(note(store).label, 'Not shared: come back later');
    expect(note(store).stuck, isTrue);
    expect(note(store).text, 'kept');
    wire.hold = false;
    wire.happen(Command.online(true));
    expect(wire.ops('edit'), hasLength(1), reason: 'not sent on its own');
    store.dispatch(NoteInput(key, const SendAgain()));
    expect(wire.ops('edit'), hasLength(2));
    expect(core(wire), 'kept');
    expect(note(store).stuck, isFalse);
    store.dispatch(NoteInput(key, const SendAgain()));
    expect(wire.ops('edit'), hasLength(2));
  });

  test('the core is told where the person is once the edit that put them '
      'there is answered, one place at a time', () {
    final wire = Wire(ReferenceMachine());
    final store = open(wire);
    expect(wire.ops('doc_selection'), hasLength(1));
    expect(wire.ops('doc_selection').last, containsPair('anchor', 0));
    wire.hold = true;
    type(store, 'abc');
    type(store, 'abcd');
    expect(wire.ops('doc_selection'), hasLength(1), reason: 'edit in flight');
    wire.deliver(); // 'abc' is answered; 'abcd' goes.
    expect(wire.ops('doc_selection'), hasLength(1), reason: 'edit in flight');
    wire.deliver();
    final told = wire.ops('doc_selection');
    expect(told, hasLength(2));
    expect(told.last, containsPair('base', note(store).revision));
    expect([told.last['anchor'], told.last['head']], [4, 4]);
    // Moving about while that is on its way: the last place is told
    // when it has been answered, and no other.
    store.dispatch(NoteInput(key, const Typed('abcd', 1, 1)));
    store.dispatch(NoteInput(key, const Typed('abcd', 1, 3)));
    expect(wire.ops('doc_selection'), hasLength(2));
    wire.deliverAll();
    expect(wire.ops('doc_selection'), hasLength(3));
    expect(
      [
        wire.ops('doc_selection').last['anchor'],
        wire.ops('doc_selection').last['head'],
      ],
      [1, 3],
    );
    expect(store.state.lastError, isNull);
    // Closing the note takes the person out of it.
    wire.hold = false;
    store.dispatch(const SelectChat('#general'));
    expect(wire.ops('doc_selection').last['anchor'], isNull);
    expect(wire.ops('doc_selection'), hasLength(4));
  });

  test('a link to a note opens it, and is no page to preview', () {
    final wire = Wire(ReferenceMachine());
    final store = Store(
      wire,
      clientId: 't',
      launch: (uri) => fail('launched $uri'),
      preview: (url) => fail('preview of $url'),
    );
    addTearDown(store.dispose);
    expect(noteAt(key), (chat: '#dev', id: 'notes'));
    const chat = "@Anne's (new!) chat*";
    final link = noteLink(chat, 'a/b.');
    expect(noteAt(link), (chat: chat, id: 'a/b.'));
    expect(messageLinks('see $link.').single.text, link);
    expect(noteAt('lalia:doc/%ZZ/notes'), isNull);
    expect(noteAt('lalia:doc/a'), isNull);
    expect(noteAt('https://example.org/lalia:doc/a/b'), isNull);
    expect(messageLinks('see $key.').single.text, key);
    store.dispatch(DraftChanged('#general', 'see $key', 0, 0));
    store.dispatch(const Submit('#general', nowMs: 1));
    store.dispatch(OpenLink(key));
    expect(store.state.activeChat, key);
    expect(store.state.notes[key]!.title, 'Meetup notes');
    // A note the core does not have is not opened.
    store.dispatch(OpenLink(noteLink('#dev', 'other')));
    expect(store.state.activeChat, key);
    expect(store.state.notes, hasLength(1));
  });

  for (final committed in [false, true]) {
    test('restore after losing the ${committed ? 'reply' : 'submission'} '
        'with later typing and a concurrent change', () {
      final machine = ReferenceMachine();
      final wire = Wire(machine);
      final store = open(wire);
      type(store, 'a');
      wire.hold = true;
      type(store, 'ab');
      final first = wire.ops('edit').last;
      if (committed) wire.swallow();
      store.dispatch(const CoreStopped('lost'));
      type(store, 'ab!');
      final saved = note(store);
      final fresh = Wire(machine);
      fresh.happen(
        Command.edited(
          chat: '#dev',
          id: 'notes',
          author: 'mira',
          at: 0,
          delete: 0,
          insert: 'R',
        ),
      );
      final again = Store(fresh, clientId: 'next');
      addTearDown(again.dispose);
      fresh.hold = true;
      again.dispatch(RestoreNote(saved, singleWriter: true));
      again.dispatch(const OpenNote('#dev', 'notes'));
      again.dispatch(RestoreNote(saved, singleWriter: true));
      expect(fresh.ops('edit'), hasLength(1));
      if (!committed) {
        final retry = fresh.ops('edit').single;
        for (final field in ['edit_token', 'base', 'text']) {
          expect(retry[field], first[field]);
        }
        expect(retry['seq'], isNot(first['seq']));
        fresh.deliver();
      }
      final next = fresh.ops('edit').last;
      expect(next['text'], 'Rab!');
      expect(next['base'], 3);
      expect(next['edit_token'], isNot(first['edit_token']));
      fresh.deliverAll();
      expect(core(fresh), 'Rab!');
      expect(note(again).text, 'Rab!');
      expect(note(again).sent, isNull);
      expect(note(again).kept, isEmpty);
      expect(note(again).label, startsWith('Saved'));
      expect(saved.stopped, isTrue);
    });
  }

  test('without proof the draft is a separate copy, never a retry', () {
    final machine = ReferenceMachine();
    final wire = Wire(machine);
    final store = open(wire);
    wire.hold = true;
    type(store, 'original');
    wire.swallow();
    type(store, 'original + more');
    final fresh = Wire(machine);
    fresh.happen(
      Command.edit(
        chat: '#dev',
        id: 'notes',
        base: 1,
        text: 'original + theirs',
        editToken: 'other-writer',
      ),
    );
    final again = Store(fresh, clientId: 'next');
    addTearDown(again.dispose);
    again.dispatch(RestoreNote(note(store), singleWriter: false));
    again.dispatch(const OpenNote('#dev', 'notes'));
    again.dispatch(NoteInput(key, const SendAgain()));
    expect(note(again).text, 'original + theirs');
    expect(note(again).kept, ['original + more']);
    expect(fresh.ops('edit'), isEmpty);
  });

  for (final duplicate in [false, true]) {
    test('a ${duplicate ? 'token refusal' : 'success'} without the document '
        'settles the request but never resubmits the draft', () {
      final wire = Wire(ReferenceMachine());
      final store = open(wire);
      wire.hold = true;
      type(store, 'submitted');
      wire.swallow();
      type(store, 'submitted + later');
      final answer = wire.machine.handle({'op': 'snapshot'});
      store.dispatch(
        CoreSnapshot(
          Snapshot(
            rev: answer.rev,
            seq: wire.seqs('edit').single,
            error: duplicate ? 'already taken' : null,
            errorKind: duplicate ? 'edit_token' : null,
            online: answer.online,
            simulated: true,
            chats: answer.chats,
            rows: answer.rows,
            docs: [
              for (final d in answer.docs!)
                if (d.chat != '#dev') d,
            ],
          ),
        ),
      );
      expect(note(store).label, contains('Editing locally · Separate copy'));
      expect(note(store).sent, isNull);
      expect(note(store).stuck, isFalse);
      expect(note(store).text, 'submitted + later');
      type(store, 'submitted + later!');
      wire.happen(const Command.snapshot());
      store.dispatch(NoteInput(key, const SendAgain()));
      expect(note(store).text, 'submitted');
      expect(note(store).kept, ['submitted + later!']);
      expect(wire.ops('edit'), hasLength(1));
    });
  }
}
