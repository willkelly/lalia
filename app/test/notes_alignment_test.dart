import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/ui/notes_sync.dart';

import 'support/notes.dart';

/// All shortest explanations of a change to a tiny note. Prefer a
/// single insertion or deletion if possible. Otherwise enumerate every
/// common subsequence, keeping every way of matching the longest.
/// Each pair says which scalar of the submitted text survived where.
typedef Matches = List<(int, int)>;

List<Matches> explanations(List<int> a, List<int> b) {
  final shorter = a.length < b.length ? a : b;
  final longer = a.length < b.length ? b : a;
  final delta = longer.length - shorter.length;
  final answers = <Matches>[];
  for (var at = 0; at <= shorter.length; at++) {
    final pairs = <(int, int)>[];
    for (var i = 0; i < shorter.length; i++) {
      final j = i < at ? i : i + delta;
      if (shorter[i] != longer[j]) break;
      pairs.add(a.length < b.length ? (i, j) : (j, i));
    }
    if (pairs.length == shorter.length) answers.add(pairs);
  }
  if (answers.isNotEmpty) return answers;

  void visit(int start, int from, Matches pairs) {
    if (answers.isEmpty || pairs.length > answers.first.length) answers.clear();
    if (answers.isEmpty || pairs.length == answers.first.length) {
      answers.add(pairs);
    }
    for (var i = start; i < a.length; i++) {
      for (var j = from; j < b.length; j++) {
        if (a[i] == b[j]) visit(i + 1, j + 1, [...pairs, (i, j)]);
      }
    }
  }

  visit(0, 0, []);
  return answers;
}

/// Replay the peer's replacements from left to right. The local key
/// goes before a peer replacement starting at the same gap. Label
/// merged letters by position so deleting a different occurrence of
/// the same letter counts as a different edit.
String replay(Matches pairs, int length, int at, int end) {
  final out = StringBuffer();
  var start = 0, from = 0;
  for (final (i, j) in [...pairs, (-1, length)]) {
    if (at == start) out.write('!');
    for (var k = from; k < j; k++) {
      out.writeCharCode(k);
    }
    if (at > start && (i == -1 || at <= i)) out.write('!');
    if (i != -1 && (i < at || i >= end)) out.writeCharCode(j);
    start = i + 1;
    from = j + 1;
  }
  return out.toString();
}

void main() {
  test('every insertion and replacement among repeated scalars after a gap', () {
    final texts = [
      for (var length = 0; length <= 4; length++)
        for (var bits = 0; bits < 1 << length; bits++)
          [
            for (var i = 0; i < length; i++) bits & (1 << i) == 0 ? 'a' : '😀',
          ].join(),
      'ababa',
      'babab',
      'a\n\na',
      '\na\n',
      'e\u0301e',
      'e\u0301e\u0301',
    ];
    var carried = 0, kept = 0;
    for (final sent in texts) {
      final a = sent.runes.toList();
      for (final merged in texts) {
        final b = merged.runes.toList();
        final possible = explanations(a, b);
        for (var at = 0; at <= a.length; at++) {
          for (var end = at; end <= a.length; end++) {
            final answers = {
              for (final p in possible) replay(p, b.length, at, end),
            };
            final offset = String.fromCharCodes(a, 0, at).length;
            final draft = sent.replaceRange(
              offset,
              String.fromCharCodes(a, 0, end).length,
              '!',
            );
            final why =
                '$sent -> $merged, draft $draft, ${answers.length} possibilities';
            final d = Driver();
            d(CoreDoc(doc('#', 0)));
            d(Typed(sent, 0, 0));
            d(Typed(draft, offset + 1, offset + 1));
            final reply = CoreDoc(
              doc(merged, 2),
              answersSeq: d.sent.single.seq,
            );
            d(reply);
            d(reply); // Never resolve the next submission with the old answer.
            if (answers.length == 1) {
              carried++;
              final want = String.fromCharCodes(
                answers.single.runes.map(
                  (i) => i == '!'.codeUnitAt(0) ? i : b[i],
                ),
              );
              expect(d.s.kept, isEmpty, reason: why);
              expect(d.sent, hasLength(2), reason: why);
              expect(
                [d.s.text, d.s.selExtent, d.s.sent?.base, d.s.sent?.text],
                [want, want.indexOf('!') + 1, 2, want],
                reason: why,
              );
            } else {
              kept++;
              expect(d.s.kept, [draft], reason: why);
              expect(d.sent, hasLength(1), reason: why);
              expect([d.s.text, d.s.sent], [merged, null], reason: why);
            }
          }
        }
      }
    }
    expect(carried, greaterThan(1000));
    expect(kept, greaterThan(100));
  });

  test(
    'ordinary edits to a long note carry typing across a missed snapshot',
    () {
      final para = 'The morning train stops here twice a day.\n' * 100;
      final sent = '${para}café 🐈\n${para}station\n$para';
      final draft = '$sent!';
      for (final merged in [
        sent.replaceFirst('station', 'platform'),
        sent.replaceFirst('morning', 'evening').replaceFirst('station', 'stop'),
      ]) {
        final d = Driver();
        d(CoreDoc(doc('', 0)));
        d(Typed(sent, sent.length, sent.length));
        d(Typed(draft, draft.length, draft.length));
        d(CoreDoc(doc(merged, 2), answersSeq: 2));
        expect(d.s.kept, isEmpty);
        expect(d.s.selExtent, merged.length + 1);
        expect(d.sent.last.text, '$merged!');
        expect(d.sent.last.base, 2);
      }
    },
  );

  test('a common end cannot pin which repeated letter was cut', () {
    final prose = 'The afternoon train stops here.\n' * 80;
    for (final (left, right) in [('aa', prose), (prose, 'aa')]) {
      final sent = '${left}X$right';
      final at = left == 'aa' ? 1 : sent.length - 1;
      final draft = sent.replaceRange(at, at, '!');
      final merged = left == 'aa' ? 'aX${prose}Y' : 'Y${prose}Xa';
      final d = Driver();
      d(CoreDoc(doc('', 0)));
      d(Typed(sent, 0, 0));
      d(Typed(draft, at + 1, at + 1));
      d(CoreDoc(doc(merged, 2), answersSeq: 2));
      expect(d.s.kept, [draft]);
      expect(d.s.text, merged);
      expect(d.sent, hasLength(1));
    }
  });

  test('a paragraph and a word change far apart in a 16k note', () {
    final prose = 'The morning train stops here twice a day.\n' * 400;
    final sent = '${prose.substring(0, 15997)}:aa';
    final evening = sent.replaceFirst('morning', 'evening');
    final paragraph = 'Z' * 150;
    for (final merged in [
      evening.replaceRange(15500, 15500, paragraph),
      evening.replaceRange(15500, 15650, paragraph),
    ]) {
      final d = Driver();
      d(CoreDoc(doc('', 0)));
      d(Typed(sent, sent.length, sent.length));
      d(Typed('$sent!', sent.length + 1, sent.length + 1));
      d(CoreDoc(doc(merged, 2), answersSeq: d.sent.single.seq));
      expect(d.s.kept, isEmpty);
      expect(d.s.selExtent, merged.length + 1);
      expect([d.sent.last.base, d.sent.last.text], [2, '$merged!']);
    }

    // Even at this size, a surviving 'a' does not tell us which side
    // of the key it was on.
    final merged = evening.replaceRange(15500, 15500, paragraph);
    final draft = sent.replaceRange(15999, 15999, '!');
    final d = Driver();
    d(CoreDoc(doc('', 0)));
    d(Typed(sent, 0, 0));
    d(Typed(draft, 16000, 16000));
    d(CoreDoc(doc(merged.substring(0, merged.length - 1), 2), answersSeq: 2));
    expect(d.s.kept, [draft]);
    expect(d.sent, hasLength(1));
  });
}
