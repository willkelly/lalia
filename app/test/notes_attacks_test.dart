// Particular ways to make the editor of a shared note lose, double or
// misreport text, from the independent review of it: each with what
// must happen instead.

import 'dart:math';

import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/notes.dart';
import 'package:lalia/core/protocol.dart' show Doc, Selection;
import 'package:lalia/ui/notes_sync.dart';

import 'support/notes.dart';

void main() {
  // notes_authors_test, apart, busy (also any diff), seed 820.
  test('a retry keeps the caret after both copies of a when the core '
      'inserted the first and kept the second', () {
    final d = Driver();
    d(CoreDoc(doc('x  ax  ', 1)));
    d(const Typed('Ax  ax  ', 1, 1));
    d(const Typed('Ax  aax  ', 6, 6));
    d(EditRefused(2, '', 'no', doc('x  ax  ', 1)));
    d(
      CoreDoc(
        doc(
          ' x   ax x',
          2,
          from: 1,
          splices: const [Splice(0, 1, ' x '), Splice(8, 1, 'x')],
        ),
      ),
    );
    d(const SendAgain());
    expect(d.sent.last.text, 'Ax  aax  ');
    d(
      CoreDoc(
        doc(
          'Ax  a x ax x',
          3,
          from: 2,
          splices: const [Splice(0, 0, 'Ax  a'), Splice(8, 2, '')],
        ),
        answersSeq: d.sent.last.seq,
      ),
    );
    expect([d.s.selBase, d.s.selExtent], [9, 9]);
    expect(d.sent, hasLength(2));
  });

  // notes_authors_test, across, two letters, any diff, seed 786.
  test('cutting the submitted L leaves only the L inserted by a peer', () {
    final d = Driver();
    d(CoreDoc(doc('aaaLaaa', 1)));
    d(const Typed('aaLaaa', 2, 2));
    d(const Typed('aaaaaa', 3, 3));
    d(
      CoreDoc(
        doc(
          'aLaaaaLa',
          2,
          from: 1,
          splices: const [Splice(1, 2, ''), Splice(4, 0, 'aaL')],
        ),
      ),
    );
    // The editor cut the third a. The core interpreted the submitted
    // text as cutting the first, so both cuts actually applied.
    d(
      CoreDoc(
        doc('LaaaaLa', 3, from: 2, splices: const [Splice(0, 1, '')]),
        answersSeq: 2,
      ),
    );
    expect(d.s.kept, isEmpty);
    expect([d.s.text, d.sent.last.text], ['aaaaaLa', 'aaaaaLa']);
    expect(d.sent.last.base, 3);
  });

  // notes_authors_test, across, quiet, seed 2484.
  test('a cut in flight still removes the emoji when the core '
      'kept a different a and a peer replaced the whole base', () {
    final d = Driver();
    d(CoreDoc(doc('a\naa', 1)));
    d(const Typed('a😀a\naa', 3, 3));
    d(const Typed('a😀\na\naa', 4, 4));
    d(
      CoreDoc(
        doc(
          ' \n\naa\n',
          2,
          from: 1,
          splices: const [Splice(0, 4, ' \n\naa\n')],
        ),
      ),
    );
    d(const Typed('\na\naa', 0, 0));
    d(
      CoreDoc(
        doc(' \n\naa\n😀a', 3, from: 2, splices: const [Splice(6, 0, '😀a')]),
        answersSeq: 2,
      ),
    );
    expect(d.s.kept, isEmpty);
    expect(d.sent.last.text, '\n \n\naa\na');
    expect(d.s.selExtent, 0);
  });

  test('known peer typing does not settle which repeated letter survived', () {
    for (final at in [0, 1, 2]) {
      final d = Driver();
      d(CoreDoc(doc('aaa', 1)));
      d(const Typed('aa', 2, 2));
      final draft = 'aa'.replaceRange(at, at, '!');
      d(Typed(draft, at + 1, at + 1));
      d(CoreDoc(doc('aaP', 2, from: 1, splices: const [Splice(2, 1, 'P')])));
      d(
        CoreDoc(
          doc('aP', 3, from: 2, splices: const [Splice(0, 1, '')]),
          answersSeq: 2,
        ),
      );
      if (at == 0) {
        expect(d.sent.last.text, '!aP');
        expect(d.s.kept, isEmpty);
      } else {
        // Between the letters the key can move across 'a'. At the
        // end it can move across 'P', depending on which 'a' was cut.
        expect(d.sent, hasLength(1));
        expect(d.s.kept, [draft]);
        expect(d.s.text, 'aP');
      }
    }
  });

  test('after a gap cuts on both sides of the caret preserve its marker', () {
    final d = Driver();
    d(CoreDoc(doc('aa', 2)));
    d(const Typed('aYXaaa', 2, 2));
    d(CoreDoc(doc('YXaa', 4, from: 3), answersSeq: 2));
    expect(d.s.text, 'YXaa');
    expect([d.s.selBase, d.s.selExtent], [1, 1]);
    expect(d.sent, hasLength(1));
  });

  test('a stale field that caught up has the same caret as a fresh one', () {
    final d = Driver();
    const prior = 'aaaa\naa\na\na';
    const current = 'aaaa\na\na\na';
    d(CoreDoc(doc(prior, 1)));
    final drawn = d.s.version;
    d(Drawn(drawn));
    d(CoreDoc(doc(current, 2, from: 1, splices: const [Splice(5, 2, 'a')])));
    d(Typed(current, 5, 5, drawn: drawn, from: prior));
    expect(d.s.text, current);
    d(Typed(prior, 6, 6, drawn: drawn, from: current));
    expect(d.sent.single.text, prior);
    expect([d.s.selBase, d.s.selExtent], [6, 6]);
  });

  test('a stale deletion leaves a rebased undo in flight', () {
    final d = Driver();
    d(CoreDoc(doc('a', 1)));
    d(Drawn(d.s.version));
    d(Typed('aa', 1, 1, drawn: d.s.version, from: 'a'));
    d(CoreDoc(doc('aa', 2, from: 1, splices: const [Splice(0, 0, 'a')])));
    d(const Undo());
    final drawn = d.s.version;
    expect(d.s.text, 'a');
    d(
      CoreDoc(
        doc('aaa', 3, from: 2, splices: const [Splice(2, 0, 'a')]),
        answersSeq: d.sent.single.seq,
      ),
    );
    final undo = d.s.sent!;
    expect([undo.base, undo.text], [3, 'aa']);
    d(Typed('', 0, 0, drawn: drawn, from: 'a'));
    expect(d.s.kept, ['']);
    expect(d.s.sent?.seq, undo.seq);
    expect(d.s.text, 'aa');
    expect(d.sent, hasLength(2));
    d(CoreDoc(doc('aa', 4), answersSeq: undo.seq));
    expect(d.s.text, 'aa');
    expect(d.s.kept, ['']);
    expect(d.s.sent, isNull);
  });

  test('cancelling a refused draft follows the latest committed text', () {
    final d = Driver();
    d(CoreDoc(doc('a', 1)));
    d(const Typed('aa', 1, 1));
    d(const Typed('', 0, 0));
    d(EditRefused(2, 'size', 'no', doc('aa', 2)));
    d(const Typed('a', 1, 1));
    expect([d.s.text, d.s.base, d.s.revision], ['aa', 'aa', 2]);
    expect(d.sent, hasLength(1));
    expect(d.s.label, 'Saved on this device');
  });

  test(
    'a reply cannot add submitted typing twice or erase a peer between edits',
    () {
      final d = Driver();
      d(CoreDoc(doc('ab', 1)));
      d(const Typed('ab!', 3, 3));
      d(const Typed('Aab!', 1, 1));
      d(const Typed('Aab!Z', 5, 5));
      d(CoreDoc(doc('aRb', 2, from: 1, splices: const [Splice(1, 0, 'R')])));
      expect(
        [d.s.sent?.text, d.s.sent?.base, d.s.sent?.token],
        ['ab!', 1, 't2'],
      );
      expect(d.s.text, 'Aab!Z');
      final drawn = d.s.version;
      d(Drawn(drawn));
      d(
        CoreDoc(
          doc('aRb!', 3, from: 2, splices: const [Splice(3, 0, '!')]),
          answersSeq: 2,
        ),
      );
      expect(d.s.text, 'aRb!');
      expect(d.s.kept, ['Aab!Z']);
      // A key on the previous frame belongs with the copy too.
      d(Typed('Aab!Z?', 6, 6, drawn: drawn, from: 'Aab!Z'));
      expect(d.s.kept, ['Aab!Z?']);
      d(Typed('Aab!Z?!', 7, 7, drawn: drawn, from: 'Aab!Z?'));
      expect(d.s.kept, ['Aab!Z?!']);
      expect(d.s.text, 'aRb!');
      d(const SendAgain());
      d(const Undo());
      d(const Redo());
      expect(d.sent, hasLength(1));
    },
  );

  test('undoing a refused change reveals waiting edits, redo keeps them', () {
    final d = Driver();
    d(CoreDoc(doc('', 0)));
    d(const Typed('a', 1, 1));
    d(CoreDoc(doc('R', 1, from: 0, splices: const [Splice(0, 0, 'R')])));
    d(EditRefused(2, 'size', 'no', doc('R', 1, from: 1)));
    d(const Undo());
    expect(d.s.text, 'R');
    expect(d.sent, hasLength(1));
    d(const Redo());
    expect([d.sent.last.base, d.sent.last.text], [1, 'aR']);
  });

  test('only successive keys on one stale field update the same copy', () {
    final d = Driver();
    d(CoreDoc(doc('one', 1)));
    d(const Typed('draft', 5, 5));
    final drawn = d.s.version;
    d(Drawn(drawn));
    d(EditRefused(2, 'base', 'gone', doc('two', 2)));
    var field = 'draft';
    d(Typed(field, 0, 2, drawn: drawn, from: field));
    expect(d.s.kept, [field]);
    expect(d.s.text, 'two');
    expect(d.sent, hasLength(1));
    for (var i = 0; i < 100; i++) {
      final next = '$field!';
      d(Typed(next, next.length, next.length, from: field, drawn: drawn));
      expect(d.s.kept, [next]);
      field = next;
    }
    d(Typed('cut', 0, 0, drawn: drawn, from: field));
    expect(d.s.kept, ['cut']);
    d(Typed('cut?', 4, 4, drawn: drawn + 20, from: 'cut'));
    expect(d.s.kept, ['cut', 'cut?']);
    d(Drawn(d.s.version));
    d(Typed('cut?!', 5, 5, drawn: drawn + 20, from: 'cut?'));
    expect(d.s.kept, ['cut', 'cut?', 'cut?!']);
    expect(d.s.text, 'two');
    expect(d.sent, hasLength(1));
  });

  test('typing through an older copy does not overwrite that copy', () {
    final d = Driver();
    d(CoreDoc(doc('one', 1)));
    d(const Typed('old', 3, 3, drawn: 77, from: 'o'));
    d(Drawn(d.s.version));
    d(const Typed('older', 5, 5));
    final drawn = d.s.version;
    d(Drawn(drawn));
    d(EditRefused(d.sent.single.seq, 'base', 'gone', doc('two', 2)));
    expect(d.s.kept, ['old', 'older']);
    d(Typed('old', 3, 3, drawn: drawn, from: 'older'));
    expect(d.s.kept, ['old']);
    d(Typed('old!', 4, 4, drawn: drawn, from: 'old'));
    expect(d.s.kept, ['old', 'old!']);
    d(const Discard('old'));
    d(Typed('old!!', 5, 5, drawn: drawn, from: 'old!'));
    expect(d.s.kept, ['old!!']);
    expect(d.s.text, 'two');
    expect(d.sent, hasLength(1));
  });

  test('a repeated letter with two possible cuts leaves a copy', () {
    final d = Driver();
    d(CoreDoc(doc('a', 1)));
    d(const Typed('aa', 2, 2));
    d(const Typed('aXa', 2, 2));
    d(CoreDoc(doc('a', 3, from: 2), answersSeq: 2));
    expect([d.s.text, d.s.revision], ['a', 3]);
    expect(d.s.kept, ['aXa']);
    expect(d.sent, hasLength(1));
  });

  test('an item added above while the last one is being written leaves the '
      'caret in it', () {
    final d = Driver();
    d(CoreDoc(doc('- [ ] \n- [ ] milk\n', 1)));
    d(const Typed('- [ ] \n- [ ] milk\n', 17, 17));
    for (final said in [
      // The core says what changed, or only what the text is now.
      doc(
        '- [ ] eggs\n- [ ] milk\n- [ ] \n',
        2,
        from: 1,
        splices: const [Splice(6, 0, 'eggs'), Splice(22, 0, '- [ ] \n')],
      ),
      doc('- [ ] eggs\n- [ ] milk\n- [ ] \n', 2, from: 0),
    ]) {
      final e = Driver()..s = d.s;
      e(CoreDoc(said));
      expect(e.s.text, '- [ ] eggs\n- [ ] milk\n- [ ] \n');
      // Told what changed, the caret is where it was; with the text
      // alone, it is somewhere in it.
      if (said.from == 1) expect([e.s.selBase, e.s.selExtent], [21, 21]);
      expect(e.sent, isEmpty);
      expect(e.s.conflict, isFalse);
    }
  });

  test('what is typed while an edit is answered with items added around it '
      'stays where it was typed', () {
    for (final told in [true, false]) {
      final d = Driver();
      d(CoreDoc(doc('- [ ] \n- [ ] mil', 1)));
      d(const Typed('- [ ] \n- [ ] milk', 16, 16)); // Sent as t2.
      d(const Typed('- [ ] \n- [ ] milk!', 18, 18));
      // The other person's change, then the answer with the edit in.
      d(
        CoreDoc(
          doc(
            '- [ ] eggs\n- [ ] mil\n- [ ] \n',
            2,
            from: told ? 1 : 0,
            splices: const [Splice(6, 0, 'eggs'), Splice(20, 0, '\n- [ ] \n')],
          ),
        ),
      );
      expect(d.s.text, '- [ ] \n- [ ] milk!', reason: 'not the answer');
      d(
        CoreDoc(
          doc(
            '- [ ] eggs\n- [ ] milk\n- [ ] \n',
            3,
            from: told ? 2 : 0,
            splices: const [Splice(20, 0, 'k')],
            lastEdit: 't2',
          ),
          answersSeq: 2,
        ),
      );
      expect(d.s.kept, isEmpty);
      expect(d.s.text, '- [ ] eggs\n- [ ] milk!\n- [ ] \n');
      expect([d.s.selBase, d.s.selExtent], [22, 22]);
      expect(d.sent.last.text, '- [ ] eggs\n- [ ] milk!\n- [ ] \n');
      expect(d.sent.last.base, 3);
    }
  });

  test('a letter cut stays cut when the core kept another of two like '
      'letters than the editor did', () {
    // Mira takes out the "a" while "aLa" is on its way; the core keeps
    // what was typed, which it takes to be "aL".  The "L" was cut
    // meanwhile.
    final d = Driver();
    d(CoreDoc(doc('a', 1)));
    d(const Typed('aLa', 2, 2));
    expect(d.sent.single.text, 'aLa');
    d(const Typed('aa', 1, 1));
    d(CoreDoc(doc('', 2, from: 1, splices: const [Splice(0, 1, '')])));
    d(
      CoreDoc(
        doc(
          'aL',
          3,
          from: 2,
          splices: const [Splice(0, 0, 'aL')],
          lastEdit: d.sent.single.token,
        ),
        answersSeq: d.sent.single.seq,
      ),
    );
    expect(d.s.text, 'a');
    expect(d.sent.last.text, 'a');
  });

  test('what the core says changed is believed over what the texts look '
      'like', () {
    // The other person put a second "ab" before the first.  The texts
    // would as soon say it was put after, where the caret is.
    final d = Driver();
    d(CoreDoc(doc('ab', 1)));
    d(const Typed('ab', 2, 2));
    d(CoreDoc(doc('abab', 2, from: 1, splices: const [Splice(0, 0, 'ab')])));
    expect([d.s.selBase, d.s.selExtent], [4, 4]);
    final e = Driver();
    e(CoreDoc(doc('ab', 1)));
    e(const Typed('ab', 0, 0));
    e(CoreDoc(doc('abab', 2, from: 1, splices: const [Splice(2, 0, 'ab')])));
    expect([e.s.selBase, e.s.selExtent], [0, 0]);
    // Typed between the two while they were on their way.
    e(const Typed('abXab', 3, 3));
    e(
      CoreDoc(
        doc('ab', 3, from: 2, splices: const [Splice(0, 2, '')]),
        answersSeq: 99,
      ),
    );
    e(
      CoreDoc(
        doc(
          'Xab',
          4,
          from: 3,
          splices: const [Splice(0, 0, 'X')],
          lastEdit: 't4',
        ),
        answersSeq: 4,
      ),
    );
    expect(e.s.text, 'Xab');
    expect(e.sent.length, 1);
  });

  test('splices that do not make the text are not believed', () {
    final d = Driver();
    d(CoreDoc(doc('ab', 1)));
    d(const Typed('ab', 2, 2));
    d(CoreDoc(doc('abab', 2, from: 1, splices: const [Splice(0, 0, 'xy')])));
    expect(d.s.text, 'abab');
    d(CoreDoc(doc('ab', 3, from: 2, splices: const [Splice(9, 2, '')])));
    expect(d.s.text, 'ab');
  });

  test('a letter typed over a selection of the same letter is a letter '
      'typed', () {
    // The other person removes the first "a" while it is being typed
    // over: what was typed stays.
    final d = Driver();
    d(CoreDoc(doc('ab', 1)));
    d(const Typed('ab', 0, 1));
    d(const Typed('ab', 1, 1));
    expect(d.sent, isEmpty);
    d(const Typed('aab', 1, 1));
    d(CoreDoc(doc('b', 2, from: 1, splices: const [Splice(0, 1, '')])));
    d(
      CoreDoc(
        doc(
          'ab',
          3,
          from: 2,
          splices: const [Splice(0, 0, 'a')],
          lastEdit: 't4',
        ),
        answersSeq: 4,
      ),
    );
    expect(d.s.text, 'ab');
    expect(d.sent.length, 1);
  });

  test('an edit refused as made already, which the core has, is not made '
      'again', () {
    final d = Driver();
    d(CoreDoc(doc('ab', 1)));
    d(const Typed('abX', 3, 3));
    // The same edit reached the core twice: the second is refused, and
    // the document that comes with it has the edit.
    d(
      EditRefused(
        2,
        'edit_token',
        'already made',
        doc('abX', 2, lastEdit: 't2'),
      ),
    );
    expect(d.s.text, 'abX');
    expect(d.s.base, 'abX');
    expect(d.s.problem, isNull);
    expect(d.s.label, 'Saved on this device');
    expect(d.sent.length, 1);
    d(const Typed('abX!', 4, 4));
    expect(d.sent.last.text, 'abX!');
    expect(d.sent.last.base, 2);
  });

  test('an edit refused as made already, which the core does not have, is '
      'kept and said not to be shared', () {
    final d = Driver();
    d(CoreDoc(doc('ab', 1, lastEdit: 't9')));
    d(const Typed('abX', 3, 3));
    d(
      EditRefused(
        2,
        'edit_token',
        'already made',
        doc('ab', 1, lastEdit: 't9'),
      ),
    );
    expect(d.s.text, 'abX');
    expect(d.s.sent, isNull);
    expect(d.s.label, 'Not shared: already made');
    expect(d.s.stuck, isTrue);
    d(CoreDoc(doc('ab', 1, lastEdit: 't9'))); // No news: not offered again.
    expect(d.s.sent, isNull);
    // Offered again when the person asks, once.
    d(const SendAgain());
    expect(d.sent.length, 2);
    expect(d.sent.last.text, 'abX');
    expect(d.sent.last.token, isNot(d.sent.first.token));
    expect(d.s.label, 'Saving…');
    d(const SendAgain());
    expect(d.sent.length, 2);
  });

  test('a refusal for size while typing goes on', () {
    final d = Driver();
    d(CoreDoc(doc('ab', 1)));
    d(const Typed('abX', 3, 3));
    d(EditRefused(2, 'size', 'too long', doc('ab', 1)));
    expect(d.s.sent, isNull);
    d(CoreDoc(doc('ab', 1)));
    expect(d.s.sent, isNull, reason: 'not offered again without news');
    d(const Typed('abXY', 4, 4));
    expect(d.sent.length, 2);
    expect(d.s.label, 'Saving…');
    d(EditRefused(5, 'size', 'too long', doc('ab', 1)));
    expect(d.s.text, 'abXY');
    expect(d.s.label, 'Too long to share: shorten it');
  });

  test('permission lost while typing', () {
    final d = Driver();
    d(CoreDoc(doc('ab', 1)));
    d(const Typed('abX', 3, 3));
    d(const Typed('abXY', 4, 4));
    d(CoreDoc(doc('ab', 1, editable: false)));
    // The edit is still on its way: nothing is known of it yet.
    expect(d.s.label, 'Saving…');
    d(EditRefused(2, 'permission', 'no', doc('ab', 1, editable: false)));
    expect(d.s.text, 'abXY');
    expect(d.s.label, 'Not shared: you can no longer edit this note');
    d(const Typed('abXYZ', 5, 5));
    expect(d.s.text, 'abXY');
    // What somebody else does meanwhile is the note's, and the draft
    // stays a change to the text it was typed on.
    const r = [Splice(0, 0, 'R')];
    d(CoreDoc(doc('Rab', 2, editable: false, from: 1, splices: r)));
    expect(d.s.text, 'abXY');
    expect([d.s.base, d.s.revision], ['ab', 1]);
    // Restoring access does not approve resending refused text.
    d(CoreDoc(doc('Rab', 2)));
    expect(d.sent, hasLength(1));
    expect(d.s.stuck, isTrue);
    d(const SendAgain());
    expect([d.sent.last.base, d.sent.last.text], [1, 'abXY']);
    expect(d.s.label, 'Saving…');
    d(
      CoreDoc(
        doc(
          'RabXY',
          3,
          from: 2,
          splices: const [Splice(3, 0, 'XY')],
          lastEdit: d.sent.last.token,
        ),
        answersSeq: d.sent.last.seq,
      ),
    );
    expect(d.s.text, 'RabXY');
    expect([d.s.selBase, d.s.selExtent], [5, 5]);
    expect(d.s.label, 'Saved on this device');
    expect(d.sent, hasLength(2));
  });

  test('a draft whose revision the core no longer has is kept beside the '
      'note for the person to choose, not made a change to another', () {
    final d = Driver();
    d(CoreDoc(doc('ab', 1)));
    d(const Typed('abX', 3, 3));
    d(
      EditRefused(
        2,
        'base',
        'unknown base',
        doc('Rab', 2, from: 1, splices: const [Splice(0, 0, 'R')]),
      ),
    );
    expect(d.sent, hasLength(1));
    expect(d.s.kept, ['abX']);
    expect([d.s.text, d.s.base, d.s.revision], ['Rab', 'Rab', 2]);
    expect(d.s.label, 'Saved on this device');
  });

  test('closed with an edit in flight and reopened', () {
    final d = Driver();
    d(const Opened());
    d(CoreDoc(doc('ab', 1)));
    d(const Typed('abX', 3, 3));
    d(const Closed());
    d(CoreDoc(doc('abX', 2, lastEdit: 't3'), answersSeq: 3));
    d(CoreDoc(doc('RabX', 3)));
    d(const Opened());
    expect(d.s.text, 'RabX');
    expect(d.s.sent, isNull);
  });

  test('back to the base while in flight', () {
    final d = Driver();
    d(CoreDoc(doc('ab', 1)));
    d(const Typed('abX', 3, 3));
    d(const Typed('ab', 2, 2));
    d(CoreDoc(doc('abX', 2), answersSeq: 2));
    expect(d.s.text, 'ab');
    expect(d.sent.last.text, 'ab');
    expect(d.sent.last.base, 2);
  });

  test('a selection is kept on whole characters inside the text', () {
    final d = Driver();
    d(CoreDoc(doc('', 0)));
    d(const Typed('a😀', 2, 2));
    expect([d.s.selBase, d.s.selExtent], [1, 1]);
    d(const Typed('a😀', -4, 99));
    expect([d.s.selBase, d.s.selExtent], [0, 3]);
    d(const Typed('a😀', 3, 2));
    expect([d.s.selBase, d.s.selExtent], [3, 1]);
  });

  test('what the other author did, said in as many splices as the note '
      'has units while an edit is on its way, is heard and merged in time '
      'that grows with the note and not with its square', () {
    Duration time(int n) {
      final was = 'ab' * (n ~/ 2);
      final now = 'xb' * (n ~/ 2);
      final d = Driver();
      d(CoreDoc(doc(was, 1)));
      d(Typed('${was}Q', n + 1, n + 1));
      d(Typed('${was}QR', n + 2, n + 2));
      final news = CoreDoc(
        doc(
          now,
          2,
          from: 1,
          splices: [
            for (var i = 0; i < n; i += 2) ...[
              Splice(i, 1, ''),
              Splice(i, 0, 'x'),
            ],
          ],
        ),
      );
      final answer = CoreDoc(
        doc(
          '${now}Q',
          3,
          from: 2,
          lastEdit: d.sent.single.token,
          splices: [Splice(n, 0, 'Q')],
        ),
        answersSeq: d.sent.single.seq,
      );
      final watch = Stopwatch()..start();
      d(news);
      d(answer);
      watch.stop();
      expect(d.s.label, 'Saving…');
      expect(d.s.text, '${now}QR');
      expect([d.s.selBase, d.s.selExtent], [n + 2, n + 2]);
      expect(d.sent.last.text, d.s.text);
      return watch.elapsed;
    }

    // The least of a few, on a machine that is doing other things.
    Duration least(int n) =>
        [for (var i = 0; i < 5; i++) time(n)].reduce((a, b) => a < b ? a : b);
    final small = least(2000);
    final large = least(16000);
    expect(
      large.inMicroseconds,
      lessThan(small.inMicroseconds * 32),
      reason: '$small for 2000 units, $large for 16000',
    );
  });

  // A key pressed after somebody else's change has reached the state
  // and before the field has been drawn with it.

  /// The field shows `milk⏎eggs⏎`; Mira cuts the first line and writes
  /// it again below the second, which the state hears; the person
  /// presses a key in the field as it still stands.  Returns the
  /// version the field shows.
  (Driver, int) moved() {
    final d = Driver();
    d(CoreDoc(doc('milk\neggs\n', 1)));
    final drawn = d.s.version;
    d(Drawn(drawn));
    d(
      CoreDoc(
        doc(
          'eggs\nmilk\n',
          2,
          from: 1,
          splices: const [Splice(0, 5, ''), Splice(5, 0, 'milk\n')],
        ),
      ),
    );
    expect(d.s.text, 'eggs\nmilk\n');
    expect(d.s.version, isNot(drawn));
    return (d, drawn);
  }

  for (final (what, typed, caret, want, at) in [
    // The line she wrote again is hers: the one the caret was in is
    // gone, with the letter cut from it, and a letter typed in it is
    // where that line was.
    ('a letter cut from the line she cut', 'mil\neggs\n', 3, 'eggs\nmilk\n', 0),
    (
      'a letter typed in the line she cut',
      'milk!\neggs\n',
      5,
      '!eggs\nmilk\n',
      1,
    ),
    ('a letter cut from the other line', 'milk\negg\n', 8, 'egg\nmilk\n', 3),
    (
      'a letter typed in the other line',
      'milk\neggs!\n',
      10,
      'eggs!\nmilk\n',
      5,
    ),
  ]) {
    test('$what, before the field is drawn again, is where it was typed', () {
      final (d, drawn) = moved();
      d(Typed(typed, caret, caret, drawn: drawn, from: 'milk\neggs\n'));
      expect(d.s.text, want);
      expect([d.s.selBase, d.s.selExtent], [at, at]);
      expect(d.sent.map((e) => e.text), [if (want != d.s.base) want]);
      // And the next key, in the field as it stands with the first.
      d(Typed('?$typed', 1, 1, drawn: drawn, from: typed));
      expect(d.s.text, '?$want');
      // Once drawn, the field holds the text.
      d(Drawn(d.s.version));
      d(Typed('${d.s.text}.', d.s.text.length + 1, d.s.text.length + 1));
      expect(d.s.text, endsWith('\n.'));
    });
  }

  test('a letter that is there once, cut before the field is drawn again, '
      'stays cut', () {
    final d = Driver();
    d(CoreDoc(doc('x xa', 1)));
    final drawn = d.s.version;
    d(Drawn(drawn));
    d(CoreDoc(doc('xa', 2, from: 1, splices: const [Splice(0, 2, '')])));
    d(CoreDoc(doc('xa ', 3, from: 2, splices: const [Splice(2, 0, ' ')])));
    // Backspace over the a, in the field that still shows `x xa`.
    d(Typed('x x', 3, 3, drawn: drawn, from: 'x xa'));
    expect(d.s.text, 'x ');
  });

  test('a field that says it holds what the state never gave it changes '
      'nothing but by keeping what it holds apart', () {
    final d = Driver();
    d(CoreDoc(doc('one', 1)));
    d(Drawn(d.s.version));
    d(
      CoreDoc(
        doc('one two', 2, from: 1, splices: const [Splice(3, 0, ' two')]),
      ),
    );
    // A version the state does not know the text of.
    final version = d.s.version;
    d(const Typed('on', 2, 2, drawn: 77, from: 'one'));
    expect(d.s.kept, ['on']);
    expect([d.s.text, d.s.base], ['one two', 'one two']);
    expect(d.sent, isEmpty);
    // The field is to be drawn again, with the text.
    expect(d.s.version, greaterThan(version));
    d(Drawn(d.s.version));
    d(Typed('one two!', 8, 8, drawn: d.s.version));
    expect(d.sent.single.text, 'one two!');
    // Only the caret moved there: nothing to keep.
    final e = Driver();
    e(CoreDoc(doc('one', 1)));
    e(const Typed('zzz', 1, 1, drawn: 77, from: 'zzz'));
    expect(e.s.text, 'one');
    expect(e.s.conflict, isFalse);
  });

  test('an edit whose answer was lost is sent again only where the core is '
      'known to name the edits it takes, then and now', () {
    // Known once the core says so or names an edit, and not from its
    // saying nothing or anything else; and what was known when an edit
    // was sent stays with the edit.
    Doc says(Object? tokens, {String? last}) => Doc.fromJson({
      ...doc('', 0, lastEdit: last).toJson(),
      'edit_tokens': ?tokens,
    });
    for (final (first, known) in [
      (says(null), false),
      (says(false), false),
      (says('yes'), false),
      (says(1), false),
      (says(true), true),
      (says(null, last: 't0'), true),
    ]) {
      final d = Driver();
      d(CoreDoc(first));
      expect(d.s.tokens, known);
      d(const Typed('a', 1, 1));
      expect(d.s.sent?.known, known);
      d(CoreDoc(says(true)));
      expect([d.s.tokens, d.s.sent?.known], [true, known]);
      d(const Typed('ab', 2, 2));
      final sent = d.s.sent!;
      expect(
        [sent.token, sent.base, sent.text, d.s.text],
        ['t2', 0, 'a', 'ab'],
      );
      for (final single in [false, true]) {
        Lost what(Doc fresh) => afterLost(sent, fresh, singleWriter: single);
        expect(what(says(null, last: sent.token)), Lost.taken);
        expect(what(says(null)), Lost.unknown);
        final retry = known && single ? Lost.again : Lost.unknown;
        expect(what(says(true)), retry);
        expect(what(says(false, last: 't1')), retry);
      }
    }
    expect(says(true).toJson()['edit_tokens'], true);
    expect(says(null).toJson().containsKey('edit_tokens'), isFalse);
  });

  test('text the core refused is not sent again unasked', () {
    final d = Driver();
    d(CoreDoc(doc('', 0)));
    d(const Typed('hello', 5, 5));
    expect(d.sent, hasLength(1));
    d(EditRefused(d.sent.last.seq, '', 'does not fit a frame', doc('', 0)));
    expect(d.s.stuck, isTrue);
    // Mira goes on writing; nothing about the refusal has changed.
    for (var r = 1; r <= 3; r++) {
      d(
        CoreDoc(doc('x' * r, r, from: r - 1, splices: [Splice(r - 1, 0, 'x')])),
      );
      expect(d.s.label, 'Not shared: does not fit a frame');
    }
    expect(d.sent, hasLength(1));
    expect(d.s.text, 'hello');
    // Asked, it is sent once, as the change it was to the text it was
    // typed on: the core merges it with what Mira wrote.
    d(const SendAgain());
    d(const SendAgain());
    expect(d.sent, hasLength(2));
    expect([d.sent.last.base, d.sent.last.text], [0, 'hello']);
    d(
      CoreDoc(
        doc(
          'xxxhello',
          4,
          from: 3,
          splices: const [Splice(3, 0, 'hello')],
          lastEdit: d.sent.last.token,
        ),
        answersSeq: d.sent.last.seq,
      ),
    );
    expect(d.s.text, 'xxxhello');
    expect(d.s.label, 'Saved on this device');
  });

  test('an edit refused with no word of the note is not said to be on its '
      'way', () {
    final d = Driver();
    d(CoreDoc(doc('', 0)));
    d(const Typed('precious', 8, 8));
    d(EditRefused(d.sent.single.seq, 'unknown_document', 'no such note', null));
    expect(d.s.text, 'precious');
    expect(d.s.sent, isNull);
    expect(d.s.label, 'Not shared: no such note');
    expect(d.s.stuck, isTrue);
    d(const SendAgain());
    expect(d.sent, hasLength(2));
  });

  test('once the core has stopped, what is typed is kept and not said to '
      'be on its way', () {
    final d = Driver();
    d(CoreDoc(doc('one', 1)));
    expect(d.s.label, 'Saved on this device');
    d(const Stopped());
    expect(d.s.label, 'Saved on this device');
    d(const Typed('one two', 7, 7));
    expect(d.sent, isEmpty);
    expect(d.s.text, 'one two');
    expect(d.s.label, 'Not saved: Lalia\'s core has stopped');
    expect(d.s.stuck, isFalse);
    d(const SendAgain());
    expect(d.sent, isEmpty);
    // With an edit on its way when it stopped.
    final e = Driver();
    e(CoreDoc(doc('one', 1)));
    e(const Typed('one two', 7, 7));
    expect(e.s.label, 'Saving…');
    e(const Stopped());
    expect(e.s.label, 'Not saved: Lalia\'s core has stopped');
  });

  // Where nothing says how the core's text comes from the one before.

  /// `one two` with ` three` typed and unsent because the edit before
  /// it is unanswered; then a snapshot is never heard.
  Driver gap() {
    final d = Driver();
    d(CoreDoc(doc('one', 1)));
    d(const Typed('one two', 7, 7));
    d(const Typed('one two three', 13, 13));
    return d;
  }

  test('an answer after a snapshot that was never heard is the note, with '
      'what was typed since the edit was sent carried over to it', () {
    final d = gap();
    // r2 was Mira's and is never heard; r3 answers the edit.
    d(
      CoreDoc(
        doc(
          'ONE two',
          3,
          from: 2,
          splices: const [Splice(3, 0, ' two')],
          lastEdit: 't2',
        ),
        answersSeq: 2,
      ),
    );
    expect(d.s.conflict, isFalse);
    expect(d.s.text, 'ONE two three');
    expect([d.s.selBase, d.s.selExtent], [13, 13]);
    expect([d.s.base, d.s.revision], ['ONE two', 3]);
    expect([d.sent.last.base, d.sent.last.text], [3, 'ONE two three']);
    expect(d.sent, hasLength(2));
  });

  test('when the revision a draft changes is gone, the note is the core\'s '
      'and the draft is kept whole beside it: never sent, whatever happens, '
      'until the person lets it go', () {
    final d = gap();
    d(EditRefused(2, 'base', 'gone', doc('ONE two', 3, from: 2)));
    expect(d.s.kept, ['one two three']);
    expect([d.s.text, d.s.base, d.s.revision], ['ONE two', 'ONE two', 3]);
    expect(d.sent, hasLength(1));
    expect(d.s.sent, isNull);
    expect(d.s.label, 'Saved on this device');
    expect(d.s.stuck, isFalse);
    // Asking to send, more news and more typing send the note's text
    // with what is typed in it, and never the draft.
    d(const SendAgain());
    expect(d.sent, hasLength(1));
    d(CoreDoc(doc('ONE two.', 4, from: 3, splices: const [Splice(7, 0, '.')])));
    expect(
      [d.s.text, d.s.kept],
      [
        'ONE two.',
        ['one two three'],
      ],
    );
    expect(d.sent, hasLength(1));
    d(Typed('ONE two.x', 9, 9, drawn: d.s.version));
    expect([d.sent.last.base, d.sent.last.text], [4, 'ONE two.x']);
    expect(d.s.kept, ['one two three']);
    // A second draft that cannot be placed is kept too.
    d(Typed('ONE two.xy', 10, 10, drawn: d.s.version));
    d(EditRefused(d.sent.last.seq, 'base', 'gone', doc('ONE', 6, from: 5)));
    expect(d.s.kept, ['one two three', 'ONE two.xy']);
    expect(d.s.text, 'ONE');
    expect(d.sent, hasLength(2));
    // Dismissing the first copy leaves the next one intact.
    d(const Discard('one two three'));
    expect(d.s.kept, ['ONE two.xy']);
    d(const Discard());
    expect(d.s.kept, isEmpty);
    expect([d.s.text, d.s.label], ['ONE', 'Saved on this device']);
    expect(d.sent, hasLength(2));
  });

  test('after a snapshot that was never heard, an editor that holds nothing '
      'of its own takes the note\'s text', () {
    final d = Driver();
    d(CoreDoc(doc('one two', 1)));
    d(const Typed('one two', 3, 3));
    d(CoreDoc(doc('one and two', 3, from: 2)));
    expect(d.s.conflict, isFalse);
    expect(d.s.text, 'one and two');
    expect(d.s.label, 'Saved on this device');
    expect(d.sent, isEmpty);
    // And with an answer that says the edit was taken, and nothing
    // typed since.
    final e = Driver();
    e(CoreDoc(doc('one', 1)));
    e(const Typed('one two', 7, 7));
    e(CoreDoc(doc('ONE two', 3, from: 2, lastEdit: 't2'), answersSeq: 2));
    expect(e.s.conflict, isFalse);
    expect(e.s.text, 'ONE two');
    expect(e.sent, hasLength(1));
  });

  test('after a snapshot that was never heard, a note that reads as it did '
      'is the note it was', () {
    final d = Driver();
    d(CoreDoc(doc('one', 1)));
    d(const Typed('one two', 7, 7));
    d(EditRefused(2, '', 'not now', doc('one', 1)));
    d(const Typed('one two three', 13, 13));
    expect(d.sent, hasLength(2));
    d(EditRefused(4, '', 'not now', doc('one', 3, from: 2)));
    expect(d.s.conflict, isFalse);
    expect(d.s.text, 'one two three');
    d(const SendAgain());
    expect(d.sent.last.base, 1);
    expect(d.sent.last.text, 'one two three');
  });

  test('after a snapshot that was never heard, text the core has seen '
      'nothing of stays a change to the revision it was typed on: sent as '
      'that when asked, and what the core makes of it is the note', () {
    final d = Driver();
    d(CoreDoc(doc('one', 1)));
    d(const Typed('one two', 7, 7));
    d(EditRefused(2, '', 'not now', doc('one', 1)));
    // Mira's r2 is never heard; r3 says only what the text is.
    d(CoreDoc(doc('ONE!', 3, from: 2)));
    expect(d.s.conflict, isFalse);
    expect(d.s.text, 'one two');
    expect([d.s.base, d.s.revision], ['one', 1]);
    expect(d.s.label, 'Not shared: not now');
    expect(d.sent, hasLength(1));
    d(const SendAgain());
    expect([d.sent.last.base, d.sent.last.text], [1, 'one two']);
    // The core merges the draft with what it has, and says so.
    d(
      CoreDoc(
        doc('ONE two!', 4, from: 3, lastEdit: d.sent.last.token),
        answersSeq: d.sent.last.seq,
      ),
    );
    expect(d.s.text, 'ONE two!');
    expect([d.s.base, d.s.revision], ['ONE two!', 4]);
    expect(d.s.label, 'Saved on this device');
    expect(d.sent, hasLength(2));

    // Permission restored after a gap also waits for the person.
    final e = Driver();
    e(CoreDoc(doc('one', 1)));
    e(const Typed('one two', 7, 7));
    e(EditRefused(2, 'permission', 'no', doc('one', 1, editable: false)));
    expect(e.sent, hasLength(1));
    e(CoreDoc(doc('ONE!', 3, from: 2)));
    expect(e.s.text, 'one two');
    expect(e.sent, hasLength(1));
    e(const SendAgain());
    expect([e.sent.last.base, e.sent.last.text], [1, 'one two']);
    expect(e.sent, hasLength(2));
  });

  test('a peer typing the same thing does not resolve a refused edit', () {
    for (final kind in ['base', 'size']) {
      final d = Driver();
      d(CoreDoc(doc('', 0)));
      d(const Typed('a', 1, 1));
      d(EditRefused(2, kind, 'no', doc('a', 1)));
      d(CoreDoc(doc('ab', 2, from: 1, splices: const [Splice(1, 0, 'b')])));
      expect(d.sent, hasLength(1));
      d(const SendAgain());
      if (kind == 'base') {
        expect(d.s.kept, ['a']);
        expect(d.s.text, 'ab');
        expect(d.sent, hasLength(1));
      } else {
        expect(d.sent, hasLength(2));
        expect([d.sent.last.text, d.sent.last.base], ['a', 0]);
      }
    }
  });

  test('scattered edits on a retired base never undo a peer cut', () {
    final random = Random(7);
    for (final size in [1000, 2500]) {
      final base = [
        for (var i = 0; i < size; i++)
          String.fromCharCodes([
            for (var k = 2 + random.nextInt(7); k > 0; k--)
              0x61 + random.nextInt(26),
          ]),
      ].join(' ');
      final gone = base.indexOf(' ', base.length ~/ 2);
      final committed = base.replaceRange(gone - 30, gone, '');
      for (final edits in [1, 16, 256]) {
        final d = Driver();
        d(CoreDoc(doc(base, 1)));
        var ours = base;
        for (var e = 0; e < edits; e++) {
          final at = (base.length * (e + 1)) ~/ (edits + 2);
          if ((at - gone).abs() < 100) continue;
          ours = ours.replaceRange(at, at + 1, 'Q');
          d(Typed(ours, at + 1, at + 1));
        }
        d(
          EditRefused(
            d.sent.single.seq,
            'base',
            'gone',
            doc(committed, 2, from: 1, splices: [Splice(gone - 30, 30, '')]),
          ),
        );
        d(const SendAgain());
        d(const Undo());
        expect(d.s.kept, [ours]);
        expect(d.s.text, committed);
        expect(d.sent, hasLength(1));
      }
    }
  });

  test('a long note that changed unheard is not compared with the '
      'person\'s: theirs is kept whole and nothing is sent', () {
    // Prose with no spaces and few line ends, as Chinese is written.
    final random = Random(3);
    String prose(int n) => String.fromCharCodes([
      for (var i = 0; i < n; i++)
        i % 97 == 96 ? 0x0A : 0x4E00 + random.nextInt(400),
    ]);
    final base = prose(5000);
    final d = Driver();
    d(CoreDoc(doc(base, 1)));
    var mine = base;
    for (var at = 10; at < base.length; at += 250) {
      mine = mine.replaceRange(at, at + 1, '');
    }
    d(Typed(mine, 0, 0));
    final sent = d.sent.length;
    var theirs = base;
    for (var at = 5; at < base.length; at += 3) {
      theirs = theirs.replaceRange(at, at + 1, '\u{4E00}');
    }
    final watch = Stopwatch()..start();
    d(EditRefused(d.sent.last.seq, 'base', 'gone', doc(theirs, 3, from: 2)));
    watch.stop();
    expect(d.s.kept, [mine]);
    expect([d.s.text, d.s.base], [theirs, theirs]);
    expect(d.sent, hasLength(sent));
    expect(watch.elapsedMilliseconds, lessThan(200));
  });

  // Undoing.

  Doc after(Doc was, List<Splice> splices, {String? lastEdit}) => doc(
    splices.fold(was.text, (text, c) => c.apply(text)),
    was.revision + 1,
    from: was.revision,
    splices: splices,
    lastEdit: lastEdit,
  );

  test('undoing takes back what the person did and leaves what the other '
      'author has done since', () {
    final d = Driver();
    var said = doc('', 0);
    d(CoreDoc(said));
    d(const Typed('abc', 3, 3));
    said = after(said, const [Splice(0, 0, 'abc')], lastEdit: 't2');
    d(CoreDoc(said, answersSeq: 2));
    said = after(said, const [Splice(0, 0, 'Mira was here.\n')]);
    d(CoreDoc(said));
    expect(d.s.text, 'Mira was here.\nabc');
    final version = d.s.version;
    d(const Undo());
    expect(d.s.text, 'Mira was here.\n');
    expect(d.s.version, isNot(version), reason: 'the field is to be drawn');
    expect([d.s.selBase, d.s.selExtent], [15, 15]);
    expect(d.sent.last.text, 'Mira was here.\n');
    // Nothing more to undo: hers is not the person's to take back.
    d(const Undo());
    expect(d.s.text, 'Mira was here.\n');
    d(const Redo());
    expect(d.s.text, 'Mira was here.\nabc');
    expect([d.s.selBase, d.s.selExtent], [18, 18]);
    d(const Redo());
    expect(d.s.text, 'Mira was here.\nabc');
    d(const Undo());
    expect(d.s.text, 'Mira was here.\n');
  });

  test('letters typed one after another are undone together, and what was '
      'typed elsewhere or cut apart from them', () {
    final d = Driver();
    d(CoreDoc(doc('', 0)));
    for (final text in ['o', 'on', 'one']) {
      d(Typed(text, text.length, text.length));
    }
    d(const Typed('one\n', 4, 4));
    d(const Typed('one\ntwo', 7, 7));
    d(const Typed('Xone\ntwo', 1, 1));
    d(const Typed('Xone\ntw', 7, 7));
    d(const Typed('Xone\nt', 6, 6));
    final texts = <String>[];
    for (var k = 0; k < 6; k++) {
      d(const Undo());
      texts.add(d.s.text);
    }
    expect(texts, ['Xone\ntwo', 'one\ntwo', 'one\n', 'one', '', '']);
    final again = <String>[];
    for (var k = 0; k < 6; k++) {
      d(const Redo());
      again.add(d.s.text);
    }
    expect(again, [
      'one',
      'one\n',
      'one\ntwo',
      'Xone\ntwo',
      'Xone\nt',
      'Xone\nt',
    ]);
    // Something typed leaves nothing to make again.
    d(const Undo());
    d(Typed('${d.s.text}!', 0, 0));
    final now = d.s.text;
    d(const Redo());
    expect(d.s.text, now);
  });

  test('a cut undone comes back where it was, among what has arrived '
      'since, and what the other author cut of the person\'s stays cut', () {
    final d = Driver();
    var said = doc('hello world', 1);
    d(CoreDoc(said));
    d(const Typed('hello ', 6, 6));
    said = after(said, const [Splice(6, 5, '')], lastEdit: 't2');
    d(CoreDoc(said, answersSeq: 2));
    said = after(said, const [Splice(0, 0, '> '), Splice(8, 0, '!')]);
    d(CoreDoc(said));
    expect(d.s.text, '> hello !');
    d(const Undo());
    expect(d.s.text, '> hello world!');
    // Typed, then partly cut by the other author: undoing takes out
    // what is left of it and nothing of hers.
    final e = Driver();
    var note = doc('', 0);
    e(CoreDoc(note));
    e(const Typed('abcd', 4, 4));
    note = after(note, const [Splice(0, 0, 'abcd')], lastEdit: 't2');
    e(CoreDoc(note, answersSeq: 2));
    note = after(note, const [Splice(1, 2, 'X')]);
    e(CoreDoc(note));
    expect(e.s.text, 'aXd');
    e(const Undo());
    expect(e.s.text, 'X');
    e(const Redo());
    expect(e.s.text, 'aXd');
  });

  test('words cut and put back by undoing before the core heard of it are '
      'the words they were: cut by the other author meanwhile, they are '
      'gone, and are not sent back', () {
    final was = doc('one two three', 1);
    // Mira cuts the middle word while the person's edit is on its way,
    // and the core answers the edit after.
    final cut = after(was, const [Splice(4, 4, '')]);
    final taken = after(cut, const [Splice(9, 0, '!')], lastEdit: 't2');
    final d = Driver();
    d(CoreDoc(was));
    d(const Typed('one two three!', 14, 14));
    d(const Typed('one three!', 4, 4));
    d(const Undo());
    expect(d.s.text, 'one two three!');
    d(CoreDoc(cut));
    d(CoreDoc(taken, answersSeq: 2));
    expect(d.s.text, 'one three!');
    expect(d.sent, hasLength(1));
    expect(d.s.label, startsWith('Saved'));
    // And cut again by doing the undone again, put back once more.
    final e = Driver();
    e(CoreDoc(was));
    e(const Typed('one two three!', 14, 14));
    e(const Typed('one three!', 4, 4));
    e(const Undo());
    e(const Redo());
    expect(e.s.text, 'one three!');
    e(const Undo());
    expect(e.s.text, 'one two three!');
    e(CoreDoc(cut));
    e(CoreDoc(taken, answersSeq: 2));
    expect(e.s.text, 'one three!');
    expect(e.sent, hasLength(1));
    final f = Driver();
    f(CoreDoc(was));
    f(const Typed('one two three!', 14, 14));
    f(const Typed('one three!', 4, 4));
    f(const Undo());
    f(EditRefused(2, 'base', 'gone', cut));
    f(const Redo());
    expect(f.s.text, 'one three');
    expect(f.s.kept, ['one two three!']);
    expect(f.sent, hasLength(1));
  });

  test('a read-only note is not changed by undoing', () {
    final d = Driver();
    d(CoreDoc(doc('', 0)));
    d(const Typed('abc', 3, 3));
    d(CoreDoc(doc('abc', 1, editable: false, lastEdit: 't2'), answersSeq: 2));
    d(const Undo());
    expect(d.s.text, 'abc');
    d(CoreDoc(doc('abc', 1)));
    d(const Undo());
    expect(d.s.text, '');
  });

  test('another editor\'s place is never inside a character or outside the '
      'text', () {
    Doc placed(int anchor, int head) => Doc(
      chat: '#dev',
      id: 'notes',
      title: 'Notes',
      text: '😀x',
      revision: 1,
      saved: true,
      pending: false,
      shared: 0,
      retained: 0,
      editable: true,
      editors: const ['will', 'mira'],
      from: 1,
      selections: [Selection(member: 'mira', anchor: anchor, head: head)],
    );
    for (final (anchor, head) in [(2, 2), (1, 1), (1, 3), (0, 1), (50, 99)]) {
      final d = Driver();
      d(CoreDoc(placed(anchor, head)));
      final other = d.s.others.single;
      for (final at in [other.anchor, other.head]) {
        expect(at, inInclusiveRange(0, 3));
        expect(at, isNot(1), reason: '$anchor..$head');
      }
    }
  });
}
