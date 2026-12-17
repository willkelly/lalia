// Shared notes on the reference machine: what doc/contract.md says of
// edits that cross, of other people's edits and of receipts.  That the
// machine merges as the real core does is differential_test.dart's to
// say; these hold whatever the core.

import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/notes.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';

import 'support/commands.dart';
import 'support/hegel.dart';

const chat = '#dev';

/// One note on a machine, driven through the protocol's own lines.
class Note {
  Note([ReferenceMachine? machine]) : m = machine ?? ReferenceMachine() {
    last = m.handleLine(const Command.snapshot().encode());
  }

  final ReferenceMachine m;
  late Snapshot last;

  Doc get doc => last.docs!.singleWhere((d) => d.chat == chat);
  String get text => doc.text;
  int get revision => doc.revision;

  /// Whether the command was accepted.  Whatever it did, the answer's
  /// splices must lead from the text before to the text after.
  bool send(Command command) => sendLine(command.encode());

  bool sendLine(String line) {
    final before = doc;
    last = m.handleLine(line);
    expect(
      doc.since(before)!.fold(before.text, (text, s) => s.apply(text)),
      text,
      reason: line,
    );
    return last.error == null;
  }

  bool edit(int base, String text) =>
      send(Command.edit(chat: chat, id: 'notes', base: base, text: text));

  bool edited(Splice s, {String author = 'mira'}) => send(
    Command.edited(
      chat: chat,
      id: 'notes',
      author: author,
      at: s.at,
      delete: s.delete,
      insert: s.insert,
    ),
  );

  bool receipt(int revision, String kind) => send(
    Command.docReceipt(chat: chat, id: 'notes', revision: revision, kind: kind),
  );

  bool access(bool editable) =>
      send(Command.docAccess(chat: chat, id: 'notes', editable: editable));
}

/// A change to [text], which has no pairs to split.
Splice drawSplice(TestCase tc, String text, String insert) {
  final at = tc.draw(integers(min: 0, max: text.length));
  final end = tc.draw(integers(min: at, max: text.length));
  return Splice(at, tc.draw(booleans()) ? 0 : end - at, insert);
}

void main() {
  property('an edit from an old text loses nothing either side typed', (tc) {
    // Every unit typed is its own letter, so each can be followed.
    var next = 0xE000;
    String fresh() => String.fromCharCodes([
      for (var i = tc.draw(integers(min: 0, max: 2)); i > 0; i--) next++,
    ]);
    final note = Note();
    // What the person at this device last saw, and when.
    var seen = (revision: 0, text: '');
    final n = tc.draw(integers(min: 1, max: 12));
    for (var i = 0; i < n; i++) {
      final before = note.text;
      switch (tc.draw(integers(min: 0, max: 2))) {
        case 0:
          seen = (revision: note.revision, text: note.text);
        case 1:
          final theirs = drawSplice(tc, before, fresh());
          expect(note.edited(theirs), isTrue);
          expect(note.text, theirs.apply(before));
        case 2:
          final mine = drawSplice(tc, seen.text, fresh());
          final removed = seen.text.substring(mine.at, mine.end).codeUnits;
          expect(note.edit(seen.revision, mine.apply(seen.text)), isTrue);
          final why = 'saw "${seen.text}", made $mine over "$before"';
          // What I typed is there, whole and once.
          expect(note.text, contains(mine.insert), reason: why);
          // What I removed is gone, and nothing anybody else has.
          expect(note.text.replaceFirst(mine.insert, '').codeUnits, [
            for (final unit in before.codeUnits)
              if (!removed.contains(unit)) unit,
          ], reason: why);
      }
    }
  }, testCases: 500);

  property('a draft of the text as it is becomes the text', (tc) {
    final note = Note();
    final n = tc.draw(integers(min: 1, max: 8));
    for (var i = 0; i < n; i++) {
      final text = drawNoteText(tc, max: 12);
      final before = note.doc;
      expect(note.edit(before.revision, text), isTrue);
      expect(note.text, text);
      expect(note.revision, before.revision + (text == before.text ? 0 : 1));
    }
  });

  property('a note is pending until each local edit has a receipt', (tc) {
    final note = Note();
    final local = <int>{}, settled = <int>{};
    final n = tc.draw(integers(min: 1, max: 15));
    for (var i = 0; i < n; i++) {
      final revision = tc.draw(integers(min: 0, max: note.revision + 1));
      final before = note.doc;
      switch (tc.draw(integers(min: 0, max: 3))) {
        case 0:
          note.edit(note.revision, '${note.text}a');
          local.add(note.revision);
        case 1:
          note.edited(const Splice(0, 0, 'b'));
          // Somebody else's edit says nothing of mine.
          expect(
            [note.doc.shared, note.doc.retained, note.doc.pending],
            [before.shared, before.retained, before.pending],
          );
        case 2:
          expect(note.receipt(revision, 'peer'), local.contains(revision));
          expect(note.doc.retained, before.retained);
          if (local.contains(revision)) {
            settled.add(revision);
            expect(note.doc.shared, greaterThanOrEqualTo(revision));
          }
        case 3:
          expect(note.receipt(revision, 'history'), local.contains(revision));
          // A recorder having it is not a peer having it.
          expect(note.doc.shared, before.shared);
          if (local.contains(revision)) {
            settled.add(revision);
            expect(note.doc.retained, greaterThanOrEqualTo(revision));
          }
      }
      expect(note.doc.pending, local.difference(settled).isNotEmpty);
      expect({0, ...local}, contains(note.doc.shared));
      expect({0, ...local}, contains(note.doc.retained));
    }
  });

  group('the stories the real core is told too:', () {
    for (final script in noteScripts.entries) {
      test(script.key, () {
        final note = Note();
        script.value.forEach(note.sendLine);
      });
    }
  });

  group('examples', () {
    late Note note;
    setUp(() => note = Note());

    /// Everything a snapshot says of the notes, but how they changed.
    List<Object?> state() => [
      for (final d in note.last.docs!)
        d.toJson()
          ..remove('splices')
          ..remove('from'),
    ];

    test('every chat starts with one empty note', () {
      expect(
        [for (final d in note.last.docs!) d.chat],
        [for (final c in note.last.chats) c.id],
      );
      expect(note.doc.toJson(), {
        'chat': '#dev',
        'id': 'notes',
        'title': 'Meetup notes',
        'text': '',
        'revision': 0,
        'saved': true,
        'pending': false,
        'shared': 0,
        'retained': 0,
        'editable': true,
        'editors': ['will', 'mira'],
        'selections': <Object?>[],
        'from': 0,
        'splices': <Object?>[],
        'edit_tokens': true,
      });
    });

    test('the contract\'s lines', () {
      expect(note.edit(0, 'Bring a cable'), isTrue);
      expect(note.doc.splices, [const Splice(0, 0, 'Bring a cable')]);
      expect([note.doc.from, note.revision, note.doc.pending], [0, 1, true]);
      expect(note.edited(const Splice(13, 0, '\nMeet at six')), isTrue);
      expect(note.text, 'Bring a cable\nMeet at six');
      expect([note.doc.from, note.revision, note.doc.pending], [1, 2, true]);
      expect(note.receipt(1, 'peer'), isTrue);
      expect(
        [note.doc.pending, note.doc.shared, note.doc.retained],
        [false, 1, 0],
      );
      expect([note.doc.from, note.doc.splices], [2, isEmpty]);
      expect(note.access(false), isTrue);
      expect(
        [note.doc.editable, note.doc.editors],
        [
          false,
          ['mira'],
        ],
      );
    });

    // The contract leaves open which of two insertions at one place
    // goes first, so neither order is asked for here.
    test('insertions at one place are both kept, in one order or the '
        'other', () {
      note.edit(0, 'ab');
      note.edited(const Splice(1, 0, 'R'));
      expect(note.edit(1, 'aLb'), isTrue);
      expect(['aLRb', 'aRLb'], contains(note.text));
      expect(note.doc.splices, [Splice(note.text.indexOf('L'), 0, 'L')]);
      final was = note.text;
      note.edited(const Splice(1, 0, 'S'));
      expect(note.text, was.replaceRange(1, 1, 'S'));
    });

    test('three insertions at one place are all kept, in some order', () {
      note.edit(0, 'ab');
      note.edited(const Splice(1, 0, 'R'));
      expect(note.edit(1, 'aLb'), isTrue);
      expect(note.edit(1, 'aMb'), isTrue);
      final text = note.text;
      expect([text.length, text[0], text[4]], [5, 'a', 'b']);
      expect(text.substring(1, 4).split('')..sort(), ['L', 'M', 'R']);
    });

    test('the same text put in at one place by both is there twice', () {
      note.edit(0, 'ab');
      note.edited(const Splice(1, 0, 'X'));
      expect(note.edit(1, 'aXb'), isTrue);
      expect(note.text, 'aXXb');
    });

    test('a stale draft is merged around characters of several units, and '
        'never into one', () {
      const family = '\u{1F468}\u200D\u{1F469}\u200D\u{1F467}';
      for (final (was, hers, mine, both) in [
        // People joined into one family.
        (family, const Splice(0, 0, 'Q'), '$family!', 'Q$family!'),
        // A letter and its accent.
        ('e\u0301', const Splice(0, 0, 'Q'), 'e\u0301x', 'Qe\u0301x'),
        // A line end of two units.
        ('a\r\nb', const Splice(4, 0, 'Q'), 'ax\r\nb', 'ax\r\nbQ'),
        // Between two faces.
        (
          '\u{1F600}\u{1F600}',
          const Splice(4, 0, 'Q'),
          '\u{1F600}x\u{1F600}',
          '\u{1F600}x\u{1F600}Q',
        ),
      ]) {
        final note = Note();
        expect(note.edit(0, was), isTrue);
        expect(note.edited(hers), isTrue);
        expect(note.edit(1, mine), isTrue, reason: mine);
        expect(note.text, both);
      }
    });

    test('a stale draft sent twice is merged twice', () {
      note.edited(const Splice(0, 0, 'R'));
      note.edit(0, 'L');
      note.edit(0, 'L');
      expect(['LLR', 'LRL', 'RLL'], contains(note.text));
      expect(note.revision, 3);
    });

    test('a draft that changes nothing is not a revision', () {
      note.edit(0, 'ab');
      note.edited(const Splice(2, 0, 'c'));
      expect([note.text, note.revision], ['abc', 2]);
      final before = state();
      // The text as it is, an old text sent back as it was, and nothing.
      expect(note.edit(2, 'abc'), isTrue);
      expect(note.edit(1, 'ab'), isTrue);
      expect(note.edited(const Splice(1, 0, '')), isTrue);
      expect(state(), before);
    });

    test('removing what has been removed is a revision all the same', () {
      note.edit(0, 'ab');
      note.edited(const Splice(0, 1, ''));
      expect(note.edit(1, 'b'), isTrue);
      expect([note.text, note.revision, note.doc.splices], ['b', 3, isEmpty]);
    });

    test('a letter replaced by itself is still an edit', () {
      note.edit(0, 'ab');
      expect(note.edited(const Splice(0, 1, 'a')), isTrue);
      expect([note.text, note.revision], ['ab', 2]);
    });

    test('the title is the first line with anything on it, if a heading', () {
      for (final (text, title) in [
        ('', 'Meetup notes'),
        ('# Title', 'Title'),
        ('\n \n#  Trip plan \nbody', 'Trip plan'),
        (' # Indented', 'Meetup notes'),
        ('#No space', 'Meetup notes'),
        ('## Second level', 'Meetup notes'),
        ('# ', 'Meetup notes'),
        ('body\n# Late', 'Meetup notes'),
      ]) {
        note.edit(note.revision, text);
        expect(note.doc.title, title, reason: '"$text"');
      }
    });

    test('an edit that cannot be made says why and changes nothing', () {
      note.edit(0, 'a😀');
      var before = state();
      String? kind(Command command) {
        expect(note.send(command), isFalse, reason: '$command');
        expect(state(), before, reason: '$command');
        return note.last.errorKind;
      }

      Command edit({String chat = chat, String id = 'notes', int base = 1}) =>
          Command.edit(chat: chat, id: id, base: base, text: 'x');
      Command edited(int at, int delete, {String author = 'mira'}) =>
          Command.edited(
            chat: chat,
            id: 'notes',
            author: author,
            at: at,
            delete: delete,
            insert: 'x',
          );
      Command receipt(int revision, String kind, {String id = 'notes'}) =>
          Command.docReceipt(
            chat: chat,
            id: id,
            revision: revision,
            kind: kind,
          );

      expect(kind(edit(base: 2)), 'base');
      expect(kind(edit(id: 'other')), 'unknown_document');
      expect(kind(edit(chat: '#nope')), 'unknown_document');
      expect(kind(receipt(1, 'peer', id: 'other')), 'unknown_document');
      expect(
        kind(Command.edit(chat: chat, id: 'notes', base: 1, text: 'x' * 16385)),
        'size',
      );
      for (final author in ['will', 'noah', ' ']) {
        expect(kind(edited(0, 0, author: author)), 'permission');
      }
      // A command that is not well formed fails as such, whatever it names.
      expect(kind(edit(base: -1)), isNull);
      expect(kind(edit(chat: '#nope', base: -1)), isNull);
      expect(
        kind(const Command('edit', {'chat': chat, 'id': 'notes'})),
        isNull,
      );
      // Out of the text, backwards, and through the middle of 😀.
      for (final (at, delete) in [(4, 0), (3, 1), (-1, 1), (1, -1), (2, 0)]) {
        expect(kind(edited(at, delete)), isNull);
      }
      expect(kind(receipt(0, 'peer')), isNull);
      expect(kind(receipt(2, 'peer')), isNull);
      expect(kind(receipt(1, 'device')), isNull);

      expect(note.access(false), isTrue);
      before = state();
      expect(kind(edit()), 'permission');
      // Without permission nothing else about the edit is looked at.
      expect(kind(edit(base: 9)), 'permission');
      expect(note.edited(const Splice(0, 0, 'theirs')), isTrue);
      expect(note.access(true), isTrue);
      expect(note.edit(2, 'mine'), isTrue);
    });

    test('a token names one edit, and is refused when used again', () {
      Command edit(int base, String text, [String? token]) => Command.edit(
        chat: chat,
        id: 'notes',
        base: base,
        text: text,
        editToken: token,
      );
      expect(note.send(edit(0, 'a', 'once')), isTrue);
      expect(note.send(const Command.snapshot()), isTrue);
      var before = state();
      void refused(Command command, String kind) {
        expect(note.send(command), isFalse, reason: '$command');
        expect(note.last.errorKind, kind, reason: '$command');
        expect(state(), before, reason: '$command');
        expect(note.doc.lastEdit, 'once');
      }

      // The same text, which a lost answer would have sent again and a
      // stale base would have merged twice; and another text.
      refused(edit(0, 'a', 'once'), 'edit_token');
      refused(edit(1, 'a', 'once'), 'edit_token');
      refused(edit(1, 'changed', 'once'), 'edit_token');
      // After somebody else's edit it is still the last local one.
      expect(note.edited(const Splice(1, 0, 'b')), isTrue);
      expect(note.text, 'ab');
      before = state();
      refused(edit(1, 'a', 'once'), 'edit_token');
      // On a note that may not be edited the token is what is wrong,
      // though of an unknown note nothing else is said.
      expect(note.access(false), isTrue);
      before = state();
      refused(edit(2, 'x', 'once'), 'edit_token');
      refused(edit(2, 'x', 'other'), 'permission');
      refused(
        Command.edit(
          chat: chat,
          id: 'other',
          base: 0,
          text: 'x',
          editToken: 'once',
        ),
        'unknown_document',
      );
      expect(note.access(true), isTrue);
      before = state();
      refused(edit(9, 'x', 'once'), 'edit_token');
      // An edit without a token forgets the last one, changing nothing
      // else, and the token then names a new edit.
      expect(note.send(edit(2, 'ab')), isTrue);
      expect(note.doc.lastEdit, isNull);
      expect(note.revision, 2);
      expect(note.send(edit(2, 'abc', 'once')), isTrue);
      expect([note.text, note.doc.lastEdit], ['abc', 'once']);
    });

    test('half a surrogate pair makes a line unreadable', () {
      // Answered by number only if the line says once, at its top and
      // readably, which number it is.
      for (final (line, seq) in [
        (
          r'{"op":"edit","chat":"#dev","id":"notes","base":0,"text":"\ud83d","seq":1}',
          1,
        ),
        (r'{"seq":2,"op":"submit","chat":"#dev","id":"m1","text":"\ude00"}', 2),
        (r'{"seq":3,"a":{"seq":"\ud800"},"b":[{"\ud800":1}]}', 3),
        (r'{"s\u0065q":4,"text":"\"}\\\ud800"}', 4),
        (r'{"op":"edit","text":"\ud800","draft":{"seq":5}}', null),
        (r'{"seq":6,"text":"\ud800","seq":7}', null),
        (r'{"seq":-1,"text":"\ud800"}', null),
        (r'{"seq":1.5,"text":"\ud800"}', null),
        (r'{"seq":"8","text":"\ud800"}', null),
        (r'{"\ud800":1,"seq":9}', null),
        (r'{"seq":10,"text":"\ud800"', null),
        (r'["\ud800"]', null),
      ]) {
        final answer = note.m.handleLine(line);
        expect([answer.error, answer.seq], [isNotNull, seq], reason: line);
        expect(answer.rows, isEmpty);
        expect(note.m.handleLine('{"op":"snapshot"}').docs!.first.revision, 0);
      }
    });

    test('a receipt for somebody else\'s edit is refused', () {
      note.edited(const Splice(0, 0, 'theirs'));
      expect(note.receipt(1, 'peer'), isFalse);
      expect(note.receipt(1, 'history'), isFalse);
      expect([note.doc.shared, note.doc.retained], [0, 0]);
    });

    test('a receipt settles its own revision and no other', () {
      note.edit(0, 'a');
      note.edit(1, 'ab');
      expect(note.receipt(2, 'history'), isTrue);
      expect([note.doc.retained, note.doc.pending], [2, true]);
      expect(note.receipt(1, 'history'), isTrue);
      expect(
        [note.doc.shared, note.doc.retained, note.doc.pending],
        [0, 2, false],
      );
      expect(note.receipt(1, 'peer'), isTrue);
      expect([note.doc.shared, note.doc.retained], [1, 2]);
    });

    test('notes in different chats do not touch', () {
      note.send(Command.edit(chat: '@mira', id: 'notes', base: 0, text: 'x'));
      expect(note.text, '');
      expect(
        [
          for (final d in note.last.docs!)
            if (d.revision > 0) d.chat,
        ],
        ['@mira'],
      );
    });
  });
}
