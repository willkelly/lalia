// The rule for merging edits to a shared note.

import 'package:flutter_test/flutter_test.dart' hide same;
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/notes.dart';
import 'package:lalia/ui/notes_sync.dart' show CoreDoc, Typed;

import 'support/hegel.dart';
import 'support/notes.dart';

/// Short texts over few letters, so that equal runs and shared starts
/// and ends are common, with a character that takes two units.
String text(TestCase tc, {int max = 8}) {
  const letters = ['a', 'b', '\n', '😀'];
  final length = tc.draw(integers(min: 0, max: max));
  return [
    for (var i = 0; i < length; i++)
      letters[tc.draw(integers(min: 0, max: letters.length - 1))],
  ].join();
}

/// A place in [s] that parts no surrogate pair.
int place(TestCase tc, String s, {int from = 0}) {
  var i = tc.draw(integers(min: from, max: s.length));
  while (splits(s, i)) {
    i++;
  }
  return i;
}

Splice splice(TestCase tc, String s) {
  final at = place(tc, s);
  final end = place(tc, s, from: at);
  return Splice(at, end - at, text(tc, max: 3));
}

/// What two changes to one text come to, said without rebasing: walk
/// the text; a unit stays unless either removed it; each insertion goes
/// in at its own place, and at a shared place [aFirst] decides.
String both(String base, Splice a, Splice b, {required bool aFirst}) {
  final out = StringBuffer();
  for (var i = 0; i <= base.length; i++) {
    for (final s in aFirst ? [a, b] : [b, a]) {
      if (s.at == i) out.write(s.insert);
    }
    final gone = (i >= a.at && i < a.end) || (i >= b.at && i < b.end);
    if (i < base.length && !gone) out.writeCharCode(base.codeUnitAt(i));
  }
  return out.toString();
}

bool wellFormedPairs(String s) {
  for (var i = 0; i <= s.length; i++) {
    if (splits(s, i)) continue;
    final lone =
        i < s.length &&
        ((s.codeUnitAt(i) & 0xFC00) == 0xDC00 ||
            ((s.codeUnitAt(i) & 0xFC00) == 0xD800 && !splits(s, i + 1)));
    if (lone) return false;
  }
  return true;
}

/// Characters nobody has used before, some of them two units long, so
/// that every one can be followed through a merge.
class Fresh {
  Fresh(this.tc);
  final TestCase tc;
  int _next = 0;

  int call() => (tc.draw(booleans(p: 0.25)) ? 0xF0000 : 0xE000) + _next++;

  List<int> some(int max) => [
    for (var n = tc.draw(integers(min: 0, max: max)); n > 0; n--) call(),
  ];
}

/// Any change to a text of characters: for each of them whether it
/// goes, and what is put in before each and after the last.
class Change {
  Change._(this.gone, this.inserted);

  factory Change(TestCase tc, List<int> base, Fresh fresh) {
    final gone = [for (final _ in base) tc.draw(booleans(p: 0.3))];
    return Change._(gone, [
      for (var i = 0; i <= base.length; i++)
        (i == 0 || !gone[i - 1]) && tc.draw(booleans(p: 0.3))
            ? fresh.some(2)
            : const [],
    ]);
  }

  final List<bool> gone;
  final List<List<int>> inserted;

  List<int> apply(List<int> base) => [
    for (var i = 0; i <= base.length; i++) ...[
      ...inserted[i],
      if (i < base.length && !gone[i]) base[i],
    ],
  ];

  /// Where each unit of the text made comes from in the base's.
  Origin origin(List<int> base) {
    final from = <int>[];
    var at = 0;
    for (var i = 0; i <= base.length; i++) {
      for (final rune in inserted[i]) {
        from.addAll(List.filled(str([rune]).length, -1));
      }
      if (i == base.length) break;
      final width = str([base[i]]).length;
      if (!gone[i]) from.addAll([for (var k = 0; k < width; k++) at + k]);
      at += width;
    }
    return Origin.fromList(from);
  }
}

/// A text with some splices made to it one after another, and where
/// the text they make comes from in it.
(String, Origin) made(String base, List<Splice> splices) =>
    splicedAll(base, same(base.length), splices)!;

String str(List<int> runes) => String.fromCharCodes(runes);

void main() {
  property('the difference between two texts turns one into the other', (tc) {
    final from = text(tc);
    final to = text(tc);
    final d = diff(from, to);
    expect(d.apply(from), to);
    expect(splits(from, d.at) || splits(from, d.end), isFalse);
    expect(wellFormedPairs(d.insert), isTrue, reason: '$d');
    expect(d.isEmpty, from == to);
    // Nothing shared is left at either edge of what changed.
    final removed = from.substring(d.at, d.end);
    if (removed.isNotEmpty && d.insert.isNotEmpty) {
      expect(removed.runes.first == d.insert.runes.first, isFalse);
      expect(removed.runes.last == d.insert.runes.last, isFalse);
    }
  });

  property('splices made one after another are followed as each alone is, '
      'and one that does not fit is not followed', (tc) {
    var now = text(tc, max: 12);
    final start = now;
    var origin = same(now.length);
    final splices = <Splice>[];
    // Runs that go on from where the last ended, as a change is said,
    // and ones that begin anywhere.
    var floor = 0;
    for (var n = tc.draw(integers(min: 0, max: 8)); n > 0; n--) {
      if (floor > now.length || tc.draw(booleans(p: 0.3))) floor = 0;
      final at = place(tc, now, from: floor);
      final end = place(tc, now, from: at);
      final c = Splice(at, end - at, text(tc, max: 3));
      splices.add(c);
      origin = spliced(origin, c.at, c.delete, c.insert.length);
      now = c.apply(now);
      floor = c.at + c.insert.length;
    }
    final (text_, from) = splicedAll(start, same(start.length), splices)!;
    expect(text_, now, reason: '"$start" $splices');
    expect(from, origin, reason: '"$start" $splices');
    // What is kept is what it was, in the order it had.
    var last = -1;
    for (var i = 0; i < from.length; i++) {
      if (from[i] < 0) continue;
      expect(from[i], greaterThan(last));
      expect(now.codeUnitAt(i), start.codeUnitAt(from[i]));
      last = from[i];
    }
    final bad = [
      ...splices,
      tc.draw(booleans())
          ? Splice(now.length + 1, 0, 'x')
          : Splice(now.length, 1, ''),
    ];
    expect(splicedAll(start, same(start.length), bad), isNull);
    expect(
      splicedAll(start, same(start.length), [const Splice(-1, 0, 'x')]),
      isNull,
    );
  });

  test('a change said in as many splices as the text has units is followed '
      'in one pass', () {
    // Every other character replaced: twice the text, four times the
    // work would be a pass for every splice.
    Duration time(int n) {
      final splices = [
        for (var i = 0; i < n; i += 2) ...[Splice(i, 1, ''), Splice(i, 0, 'x')],
      ];
      final text = 'ab' * (n ~/ 2);
      final watch = Stopwatch()..start();
      final (to, from) = splicedAll(text, same(n), splices)!;
      watch.stop();
      expect(to, 'xb' * (n ~/ 2));
      expect(from.where((unit) => unit >= 0), hasLength(n ~/ 2));
      return watch.elapsed;
    }

    time(4000);
    final small = time(64000);
    final large = time(512000);
    expect(
      large.inMicroseconds,
      lessThan(small.inMicroseconds * 32),
      reason: '$small for 64000 units, $large for 512000',
    );
  });

  property('merging with a side that changed nothing gives the other', (tc) {
    final base = text(tc);
    final (other, from) = made(base, [splice(tc, base)]);
    final kept = same(base.length);
    for (final first in [true, false]) {
      final theirs = merge(
        base.length,
        base,
        kept,
        other,
        from,
        oursFirst: first,
      );
      expect(theirs.text, other);
      expect(theirs.fromTheirs, same(other.length));
      final ours = merge(
        base.length,
        other,
        from,
        base,
        kept,
        oursFirst: first,
      );
      expect(ours.text, other);
      expect(ours.fromOurs, same(other.length));
      // Nothing moved under our own text.
      for (var i = 0; i <= other.length; i++) {
        if (splits(other, i)) continue;
        expect(ours.at(i), i);
        expect(ours.range(i, other.length), (i, other.length));
      }
    }
  });

  property('a merge is all that either side did, and nothing else, whichever '
      'side is called ours', (tc) {
    // Every character is its own, so each can be followed: what either
    // side removed is gone, and what each put in is there once, where
    // it was put.
    final fresh = Fresh(tc);
    final base = fresh.some(8);
    final a = Change(tc, base, fresh);
    final b = Change(tc, base, fresh);
    final first = tc.draw(booleans());
    final want = [
      for (var i = 0; i <= base.length; i++) ...[
        ...(first ? a : b).inserted[i],
        ...(first ? b : a).inserted[i],
        if (i < base.length && !a.gone[i] && !b.gone[i]) base[i],
      ],
    ];
    final ours = str(a.apply(base));
    final theirs = str(b.apply(base));
    final common = str(base).length;
    final merged = merge(
      common,
      ours,
      a.origin(base),
      theirs,
      b.origin(base),
      oursFirst: first,
    );
    expect(merged.text.runes, want);
    expect(wellFormedPairs(merged.text), isTrue);
    expect(
      merge(
        common,
        theirs,
        b.origin(base),
        ours,
        a.origin(base),
        oursFirst: !first,
      ).text,
      merged.text,
    );
    // Each unit of the result is the unit it is said to come from.
    for (var i = 0; i < merged.text.length; i++) {
      final unit = merged.text.codeUnitAt(i);
      final (o, t) = (merged.fromOurs[i], merged.fromTheirs[i]);
      expect(o >= 0 || t >= 0, isTrue);
      if (o >= 0) expect(ours.codeUnitAt(o), unit);
      if (t >= 0) expect(theirs.codeUnitAt(t), unit);
    }

    // A place in ours stays between the same characters of ours, and
    // never comes to be inside a character.
    final put = {
      ...b.inserted.expand((run) => run).map((r) => str([r])),
    };
    final kept = merged.text.runes.toSet();
    String rest(String s, bool Function(String) keep) =>
        s.runes.map((r) => str([r])).where(keep).join();
    for (var i = 0; i <= ours.length; i++) {
      if (splits(ours, i)) continue;
      final to = merged.at(i);
      expect(splits(merged.text, to), isFalse);
      expect(
        rest(merged.text.substring(0, to), (c) => !put.contains(c)),
        rest(ours.substring(0, i), (c) => kept.contains(c.runes.single)),
        reason: 'offset $i of ${ours.runes} in ${merged.text.runes}',
      );
    }
    // What ours put in at one place is in one piece: a place inside it
    // is the same place inside it, and selecting it selects just it.
    var at = 0;
    for (var i = 0; i <= base.length; i++) {
      final run = str(a.inserted[i]);
      final start = merged.text.indexOf(run);
      expect(start, isNot(-1));
      for (var j = 1; j <= run.length; j++) {
        if (!splits(run, j)) expect(merged.at(at + j), start + j);
      }
      if (run.isNotEmpty) {
        final end = start + run.length;
        expect(merged.range(at, at + run.length), (start, end));
        expect(merged.range(at + run.length, at), (end, start));
      }
      at += run.length;
      if (i < base.length && !a.gone[i]) at += str([base[i]]).length;
    }
  });

  property('two single changes merge as walking the text says, however '
      'much of the text is alike', (tc) {
    final base = text(tc);
    final a = splice(tc, base);
    final b = splice(tc, base);
    final first = tc.draw(booleans());
    final (ours, oursFrom) = made(base, [a]);
    final (theirs, theirsFrom) = made(base, [b]);
    expect(
      merge(
        base.length,
        ours,
        oursFrom,
        theirs,
        theirsFrom,
        oursFirst: first,
      ).text,
      both(base, a, b, aFirst: first),
      reason: '"$base" $a $b first=$first',
    );
  });

  test('a line like others is not taken for another of them', () {
    // Each fills the empty first item and adds an empty one at the end:
    // the item between them is nobody's to remove or to write again.
    const base = '- [ ] \n- [ ] milk\n';
    final (ours, oursFrom) = made(base, const [
      Splice(6, 0, 'ham'),
      Splice(21, 0, '- [ ] \n'),
    ]);
    final (theirs, theirsFrom) = made(base, const [
      Splice(6, 0, 'eggs'),
      Splice(22, 0, '- [ ] \n'),
    ]);
    expect(
      merge(
        base.length,
        ours,
        oursFrom,
        theirs,
        theirsFrom,
        oursFirst: true,
      ).text,
      '- [ ] hameggs\n- [ ] milk\n- [ ] \n- [ ] \n',
    );
  });

  test('what was removed stays removed when the other side puts a tie '
      'first', () {
    // "LM" was sent; the core put the other person's "R" before it,
    // where this side would have put it after; "M" has been removed
    // since.
    final (ours, oursFrom) = made('aLMb', const [Splice(2, 1, '')]);
    final (theirs, theirsFrom) = made('aLMb', const [Splice(1, 0, 'R')]);
    final merged = merge(
      4,
      ours,
      oursFrom,
      theirs,
      theirsFrom,
      oursFirst: true,
    );
    expect(merged.text, 'aRLb');
    expect(merged.range(1, 2), (2, 3));
    expect(merged.at(2), 3);
  });

  property('a clear replacement carries even a cut across peer typing', (tc) {
    final fresh = Fresh(tc);
    final sent = str(fresh.some(12));
    Splice replacement() {
      final at = place(tc, sent);
      return Splice(at, place(tc, sent, from: at) - at, str([fresh()]));
    }

    final mine = replacement(), over = replacement();
    final (draft, since) = made(sent, [mine]);
    final result = rebased(sent, draft, since, over.apply(sent));
    expect(result?.text, both(sent, mine, over, aFirst: true));
    final caret = result!.at(mine.at + mine.insert.length);
    expect(result.text.substring(0, caret), endsWith(mine.insert));
    expect(result.text, contains(over.insert));
  });

  property('a repeated run with two answers never chooses one for us', (tc) {
    final letter = tc.draw(sampled(['a', '😀']));
    final n = tc.draw(integers(min: 2, max: 20));
    final sent = letter * n;
    final at = tc.draw(integers(min: 1, max: n - 1)) * letter.length;
    final (draft, since) = made(sent, [Splice(at, 0, '!')]);
    expect(rebased(sent, draft, since, letter * (n - 1)), isNull);
    expect(rebased(sent, draft, since, letter * (n + 1)), isNull);
  });

  test('rebase follows unambiguous changes, including overlaps', () {
    (String, Origin) typed(String sent, Splice splice) => made(sent, [splice]);
    String? carry(String sent, Splice mine, String merged) {
      final (draft, since) = typed(sent, mine);
      return rebased(sent, draft, since, merged)?.text;
    }

    // Nothing typed since, or nothing changed by the core.
    expect(carry('one', const Splice(3, 0, ''), 'ONE'), 'ONE');
    expect(carry('one', const Splice(3, 0, ' two'), 'one'), 'one two');
    // Apart.
    expect(carry('one two', const Splice(7, 0, '!'), 'ONE two'), 'ONE two!');
    expect(carry('one two', const Splice(0, 1, 'O'), 'one two.'), 'One two.');
    // A line end of two units, a family of people joined, a letter with
    // its accent and two faces: typed between or beside, never inside.
    expect(carry('a\r\nb', const Splice(1, 0, 'x'), 'a\r\nbQ'), 'ax\r\nbQ');
    expect(carry('a\r\nb', const Splice(2, 0, 'X'), '😀\r\nb'), '😀\rX\nb');
    expect(
      carry(
        '\u{1F468}\u200D\u{1F469}\u200D\u{1F467}.',
        const Splice(9, 0, '!'),
        'Q\u{1F468}\u200D\u{1F469}\u200D\u{1F467}.',
      ),
      'Q\u{1F468}\u200D\u{1F469}\u200D\u{1F467}.!',
    );
    expect(
      carry('e\u0301 ok', const Splice(5, 0, '!'), 'Qe\u0301 ok'),
      'Qe\u0301 ok!',
    );
    expect(
      carry(
        '\u{1F600}\u{1F600} end',
        const Splice(2, 0, 'x'),
        '\u{1F600}\u{1F600} end.',
      ),
      '\u{1F600}x\u{1F600} end.',
    );
    // The same place changed twice, as the shared examples have it:
    // both put text there, the same text or not, or one took out what
    // the other typed in or beside.
    expect([
      'aLRb',
      'aRLb',
    ], contains(carry('ab', const Splice(1, 0, 'L'), 'aRb')));
    expect(carry('ab', const Splice(1, 0, 'X'), 'aXb'), 'aXXb');
    expect(carry('one two', const Splice(4, 0, 'x'), 'one'), 'onex');
    expect(carry('one two', const Splice(3, 4, ''), 'one twos'), 'ones');
    // Replacements, and changes on both sides of the typing.
    expect(carry('one two', const Splice(7, 0, '!'), 'ONE TWO'), 'ONE TWO!');
    expect(carry('ab', const Splice(1, 0, 'x'), 'QabQ'), 'QaxbQ');
    expect(carry('one two.', const Splice(8, 0, '!'), 'ONE two.'), 'ONE two.!');
    // A letter gone from where there were two alike: either of them.
    expect(carry('aa', const Splice(1, 0, 'X'), 'a'), isNull);
    expect(carry('aa b', const Splice(4, 0, 'X'), 'a b'), 'a bX');
  });

  test('the shared examples hold', () {
    final (:diffs, :rebases) = noteExamples();
    for (final v in diffs) {
      expect(diff(v.from, v.to), v.splice, reason: '$v');
    }
    for (final v in rebases) {
      final base = v.text;
      final first = v.first;
      final result = v.result;
      // The splices say how one change is carried over others;
      // the text they come to is what merging the two sides gives.
      final change = v.mine;
      final (ours, oursFrom) = made(base, [change]);
      final (theirs, theirsFrom) = made(base, v.over);
      final merged = merge(
        base.length,
        ours,
        oursFrom,
        theirs,
        theirsFrom,
        oursFirst: first,
      );
      expect(merged.text, result, reason: '$v');
      expect(v.splices.fold(theirs, (t, o) => o.apply(t)), result);
      // The same by the rule a reply is reconciled with a draft
      // by, which is told the two texts and no more: what it
      // makes is the result with the tie either way, where the
      // example has one. These examples all have a clear result.
      final other = merge(
        base.length,
        ours,
        oursFrom,
        theirs,
        theirsFrom,
        oursFirst: !first,
      );
      final carried = rebased(base, ours, oursFrom, theirs);
      expect([merged.text, other.text], contains(carried?.text), reason: '$v');
      // Give the editor just the merged text, as after a gap.
      // The next edit must describe only the change since submission.
      final d = Driver();
      d(CoreDoc(doc('', 0)));
      d(Typed(base, base.length, base.length));
      final sent = d.sent.single;
      final head = change.at + change.insert.length;
      d(Typed(ours, head, head));
      d(CoreDoc(doc(theirs, 2), answersSeq: sent.seq));
      expect(d.s.kept, isEmpty, reason: '$v');
      expect(
        [d.s.text, d.s.base, d.s.revision],
        [carried!.text, theirs, 2],
        reason: '$v',
      );
      expect(
        [d.s.selBase, d.s.selExtent],
        [carried.at(head), carried.at(head)],
        reason: '$v',
      );
      if (carried.text == theirs) {
        expect(d.sent, hasLength(1));
      } else {
        expect(d.sent, hasLength(2));
        expect(d.sent.last.token, isNot(sent.token));
        expect([d.sent.last.text, d.sent.last.base], [carried.text, 2]);
      }
    }
  });
}
