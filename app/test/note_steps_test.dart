// Undo steps that follow a change of others (doc/design/notes.md, 4.4),
// beside the slow way that makes the whole text for each of them.

import 'package:flutter_test/flutter_test.dart' hide same;
import 'package:hegeltest_flutter/hegeltest_flutter.dart' hide text;
import 'package:lalia/core/frb/api.dart';
import 'package:lalia/core/frb_notes.dart';
import 'package:lalia/core/note_model.dart';
import 'package:lalia/core/notes.dart';

import 'support/hegel.dart';
import 'support/slow_steps.dart';

String _text(TestCase tc, int max) {
  const letters = ['a', 'b', '\n', '😀'];
  return [
    for (var n = tc.draw(integers(min: 0, max: max)); n > 0; n--)
      letters[tc.draw(integers(min: 0, max: 3))],
  ].join();
}

int _place(TestCase tc, String s, {int from = 0, int? to}) {
  var i = tc.draw(integers(min: from, max: to ?? s.length));
  while (splits(s, i)) {
    i++;
  }
  return i;
}

Splice _splice(TestCase tc, String s) {
  final at = _place(tc, s);
  final most = at + 4 < s.length ? at + 4 : s.length;
  final end = _place(tc, s, from: at, to: most);
  return Splice(at, end - at, _text(tc, 2));
}

(String, Change) _made(TestCase tc, String base) {
  var text = base;
  final splices = <Splice>[];
  for (var n = tc.draw(integers(min: 0, max: 3)); n > 0; n--) {
    final splice = _splice(tc, text);
    splices.add(splice);
    text = splice.apply(text);
  }
  final (made, from) = splicedAll(base, same(base.length), splices)!;
  return (made, changeOf(base.length, made, from));
}

void _wellFormed(Change change) {
  for (final (i, s) in change.indexed) {
    expect(s.isEmpty, isFalse, reason: '$change');
    if (i > 0) expect(s.at, greaterThan(change[i - 1].end), reason: '$change');
  }
}

/// Letters between two splices of [step], or else inside of one of them, so
/// that it falls apart into two. Null if there is no such place.
Splice? _inside(String text, Change step) {
  final gaps = [
    for (var i = 1; i < step.length; i++) (step[i - 1].end, step[i].at),
  ];
  for (final (from, to) in [...gaps, for (final s in step) (s.at, s.end)]) {
    final at = splits(text, from + 1) ? from + 2 : from + 1;
    if (at < to) return Splice(at, 0, 'bab');
  }
  return null;
}

/// What the two changes have to do with each other.
Set<String> _meeting(Change ours, Change theirs) {
  final met = <String>{};
  for (final a in ours) {
    for (final b in theirs) {
      if (a.at < b.end && b.at < a.end) {
        met.add(a.at == b.at && a.end == b.end ? 'both, whole' : 'both, part');
      }
      if (a.insert.isEmpty || b.insert.isEmpty) continue;
      if (a.at == b.at) met.add('one place');
      if (a.at < b.at && b.at < a.end) met.add('theirs inside');
      if (a.delete > 0 && b.at == a.end) met.add('theirs at the end');
      if (b.at < a.at && a.at < b.end) met.add('ours inside');
      if (b.delete > 0 && a.at == b.end) met.add('ours at the end');
    }
  }
  for (var i = 1; i < ours.length; i++) {
    if (theirs.any((b) => b.at > ours[i - 1].end && b.end < ours[i].at)) {
      met.add('between');
    }
  }
  return met;
}

const _meetings = {
  'both, whole',
  'both, part',
  'one place',
  'theirs inside',
  'theirs at the end',
  'ours inside',
  'ours at the end',
  'between',
};

ItemRowDto _row(int rev, String text, List<StretchDto> origins) => ItemRowDto(
  id: 'note',
  at: '',
  status: RowStatusDto.shown,
  place: 0,
  changed: rev,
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
      origins: origins,
    ),
  ),
);

void main() {
  test('two changes carried over each other are what their merge is', () async {
    final met = <String>{};
    await checkProperty(testCases: 1000, (tc) {
      final base = _text(tc, 8);
      final (left, ours) = _made(tc, base);
      var (right, theirs) = _made(tc, base);
      if (tc.draw(integers(min: 0, max: 3)) == 0) {
        if (_inside(base, ours) case final splice?) {
          right = splice.apply(base);
          theirs = [splice];
        }
      }
      for (final (change, made) in [(ours, left), (theirs, right)]) {
        _wellFormed(change);
        final (text, _) = splicedAll(base, same(base.length), [
          ...inTurn(change),
        ])!;
        expect(text, made);
        final undone = inverse(change, base);
        _wellFormed(undone);
        expect(inverse(undone, made), change);
      }
      Origin from(Change change) =>
          splicedAll(base, same(base.length), inTurn(change).toList())!.$2;
      final both = merge(
        base.length,
        left,
        from(ours),
        right,
        from(theirs),
        oursFirst: true,
      );
      final (a, b) = carried(ours, theirs);
      _wellFormed(a);
      _wellFormed(b);
      expect(a, changeOf(right.length, both.text, both.fromTheirs));
      expect(b, changeOf(left.length, both.text, both.fromOurs));

      final start = _place(tc, base), end = _place(tc, base);
      final seen = merge(
        base.length,
        base,
        same(base.length),
        right,
        from(theirs),
        oursFirst: true,
      );
      expect(selectionAfter(theirs, start, end), seen.range(start, end));
      met.addAll(_meeting(ours, theirs));
    });
    expect(met, containsAll(_meetings));
  });

  test(
    'undo and redo after rows of others are those of the slow way',
    () async {
      final met = <String, int>{};
      void meet(String what) => met[what] = (met[what] ?? 0) + 1;
      void history(String text, TestCase? tc) {
        var names = [
          StretchDto(entry: 'note', first: 0, len: text.runes.length),
        ];
        var rev = 1;
        final note = NoteModel('note');
        final slow = SlowSteps(text);
        void row() => note.arrived((
          rev: BigInt.from(rev),
          row: _row(rev, text, names),
          problem: null,
          closed: false,
        ));
        void check() {
          expect(note.text, slow.text);
          expect((note.selBase, note.selExtent), (slow.base, slow.extent));
          expect(note.canUndo, slow.undo.isNotEmpty);
          expect(note.canRedo, slow.redo.isNotEmpty);
        }

        void change(String entry, Splice splice) {
          final (:at, :out) = scalars(text, splice);
          names = withPart(names, entry, at: at, out: out, text: splice.insert);
          text = splice.apply(text);
          rev++;
        }

        // Every part of the person is saved at once, and its row comes.
        List<Splice> saved() {
          final splices = <Splice>[];
          note.end();
          note.onDisk(note.draftParts);
          for (var sent = note.next(); sent != null; sent = note.next()) {
            final part = sent.part;
            change('mine $rev', part.splice!);
            splices.add(part.splice!);
            note.answered(
              AnswerDto(
                stateRev: BigInt.from(rev),
                item: 'note',
                entry: 'mine ${rev - 1}',
                nr: rev,
                reason: '',
              ),
            );
          }
          row();
          expect(note.text, text);
          return splices;
        }

        void back() {
          note.undo();
          slow.back();
          saved();
        }

        void forth() {
          note.redo();
          slow.forth();
          saved();
        }

        void typed(Splice splice) {
          final caret = splice.at + splice.insert.length;
          note.typed(splice.apply(text), caret, caret);
          saved().forEach(slow.typed);
          slow.base = slow.extent = caret;
        }

        void drawChanges(TestCase tc) {
          if (slow.undo.isNotEmpty && tc.draw(integers(min: 0, max: 2)) == 0) {
            final (to, from) = splicedAll(
              text,
              same(text.length),
              slow.undo.last,
            )!;
            final step = changeOf(text.length, to, from);
            if (_inside(text, step) case final splice?) {
              change('others $rev', splice);
            }
          }
          for (var n = tc.draw(integers(min: 1, max: 3)); n > 0; n--) {
            change('others $rev', _splice(tc, text));
          }
        }

        void others(void Function() edit) {
          final (before, old) = (text, names);
          edit();
          final from = originOf(before, old, text, names);
          final theirs = changeOf(before.length, text, from);
          final steps = slow.undo.length + slow.redo.length;
          if (steps > 0 && theirs.isNotEmpty) {
            if (slow.undo.isNotEmpty && slow.redo.isNotEmpty) {
              meet('both lists');
            }
            for (final stack in [slow.undo, slow.redo]) {
              if (stack.isEmpty) continue;
              final (to, from) = splicedAll(
                before,
                same(before.length),
                stack.last,
              )!;
              _meeting(changeOf(before.length, to, from), theirs).forEach(meet);
            }
          }
          slow.others(text, from);
          if (slow.undo.length + slow.redo.length < steps) meet('dropped');
          if (slow.undo.length > 9) meet('ten steps');
          row();
        }

        row();
        if (tc == null) {
          // Split the undo of xy in two, then write strictly between its
          // halves. Undo must leave all three letters of the others.
          typed(const Splice(1, 0, 'xy'));
          check();
          others(() => change('others $rev', const Splice(2, 0, 'cd')));
          check();
          others(() => change('others $rev', const Splice(3, 0, 'e')));
          check();
          expect(met['between'], 1);
          back();
          check();
          expect(note.text, 'acedb');
        } else {
          for (var n = tc.draw(integers(min: 1, max: 25)); n > 0; n--) {
            switch (tc.draw(integers(min: 0, max: 9))) {
              case < 5:
                typed(_splice(tc, text));
              case 5 when note.canUndo:
                back();
              case 6 when note.canRedo:
                forth();
              default:
                final start = _place(tc, text), end = _place(tc, text);
                note.typed(note.text, start, end);
                slow.base = start;
                slow.extent = end;
                others(() => drawChanges(tc));
            }
            check();
          }
        }
        while (note.canUndo) {
          back();
          check();
        }
        while (note.canRedo) {
          forth();
          check();
        }
        while (note.canUndo) {
          back();
          check();
        }
      }

      history('ab', null);
      await checkProperty(testCases: 500, (tc) => history(_text(tc, 10), tc));
      expect(
        met.keys,
        containsAll({..._meetings, 'both lists', 'dropped', 'ten steps'}),
        reason: '$met',
      );
    },
  );

  test('a row of others goes over the text as often with many undo steps as '
      'with one', () {
    // What the row of somebody else costs in a text of [length] characters.
    int work(int length, int steps) {
      var text = 'a' * length, rev = 1;
      var names = [StretchDto(entry: 'note', first: 0, len: length)];
      final note = NoteModel('note');
      void change(String entry, int at, String letters) {
        names = withPart(names, entry, at: at, out: 0, text: letters);
        text = Splice(at, 0, letters).apply(text);
        rev++;
      }

      void row() => note.arrived((
        rev: BigInt.from(rev),
        row: _row(rev, text, names),
        problem: null,
        closed: false,
      ));
      row();
      for (var step = 0; step < steps; step++) {
        final at = 10 * step + 5;
        change('mine $step', at, 'b');
        note.typed(text, at + 1, at + 1);
        note.end();
        note.onDisk(note.draftParts);
        expect(note.next(), isNotNull);
        note.answered(
          AnswerDto(
            stateRev: BigInt.from(rev),
            item: 'note',
            entry: 'mine $step',
            nr: rev,
            reason: '',
          ),
        );
        row();
      }
      change('other', 3, 'c');
      final before = visited;
      row();
      final units = visited - before;
      expect(note.text, text);
      for (var step = 0; step < steps; step++) {
        note.undo();
      }
      expect(note.canUndo, isFalse);
      expect(note.text, 'aaac${'a' * (length - 3)}');
      return units;
    }

    for (final length in [1000, 20000]) {
      final one = work(length, 1), most = work(length, 50);
      // ignore: avoid_print
      print('$length letters: $one visited for 1 step, $most for 50');
      // One pass to read the names and one to say the change.
      expect(one, inInclusiveRange(length, 5 * length));
      // The 49 letters of the other steps, and a few places for each step.
      expect(most - one, lessThan(49 * 20), reason: '$length: $one, $most');
    }
  });
}
