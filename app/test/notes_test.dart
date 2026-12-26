// Changes to the text of a shared note.

import 'package:flutter_test/flutter_test.dart' hide same;
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/notes.dart';

import 'support/hegel.dart';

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

void main() {
  property('the difference between two texts turns one into the other', (tc) {
    final from = text(tc);
    final to = text(tc);
    final caret = tc.draw(integers(min: -1, max: to.length + 1));
    final d = diff(from, to, caret: caret);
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

  property('of equal letters, those beside the caret changed', (tc) {
    final base = 'a' * tc.draw(integers(min: 0, max: 6));
    final at = tc.draw(integers(min: 0, max: base.length));
    final end = tc.draw(integers(min: at, max: base.length));
    final more = 'a' * tc.draw(integers(min: 0, max: 3));
    final to = base.replaceRange(at, end, more);
    final d = diff(base, to, caret: at + more.length);
    expect(d.apply(base), to);
    // Only one of the two is left, and it stands at the caret.
    expect(d.delete == 0 || d.insert.isEmpty, isTrue, reason: '$d');
    if (!d.isEmpty) expect(d.at + d.insert.length, at + more.length);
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
    // Every other character replaced. A pass for every splice would visit
    // the text n times.
    const n = 4000;
    final splices = [
      for (var i = 0; i < n; i += 2) ...[Splice(i, 1, ''), Splice(i, 0, 'x')],
    ];
    final (text, origin) = ('ab' * (n ~/ 2), same(n));
    final before = visited;
    final (to, from) = splicedAll(text, origin, splices)!;
    final units = visited - before;
    expect(to, 'xb' * (n ~/ 2));
    expect(from.where((unit) => unit >= 0), hasLength(n ~/ 2));
    expect(units, 2 * n);
  });
}
