import 'package:flutter/foundation.dart' show listEquals;
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/notes.dart' show Splice;
import 'package:lalia/ui/notes_sync.dart';

import 'support/notes.dart';

Iterable<List<String>> submissions() sync* {
  for (var n = 1; n <= 4; n++) {
    for (var bits = 0; bits < 1 << n; bits++) {
      yield [for (var i = 0; i < n; i++) bits & (1 << i) == 0 ? 'a' : '😀'];
    }
  }
}

/// Group every subset of the submitted scalars by the text it leaves.
/// Even embeddings that take several separate cuts count.
Map<String, List<List<int>>> embeddings(List<String> sent) {
  final groups = <String, List<List<int>>>{};
  for (var mask = 0; mask < 1 << sent.length; mask++) {
    final kept = [
      for (var i = 0; i < sent.length; i++)
        if (mask & (1 << i) != 0) i,
    ];
    final text = kept.map((i) => sent[i]).join();
    (groups[text] ??= []).add(kept);
  }
  return groups;
}

/// The base has two copies. The editor cuts the second; the core cuts
/// the first. Meanwhile a peer cuts part of the second and adds [peer].
/// Thus the editor expects all of its submission to survive, but the
/// reply minus the known insertion is a *proper* subsequence instead.
Driver submit(
  List<String> letters,
  List<int> kept,
  int gap,
  String peer,
  int start,
  int end,
  String put,
) {
  final sent = letters.join();
  final survivors = kept.map((i) => letters[i]).toList();
  final offset = survivors.take(gap).join().length;
  final merged = survivors.join().replaceRange(offset, offset, peer);
  final d = Driver();
  d(CoreDoc(doc(sent + sent, 1)));
  d(Typed(sent, sent.length, sent.length));
  d(
    CoreDoc(
      doc(
        sent + merged,
        2,
        from: 1,
        splices: [
          for (var i = letters.length - 1; i >= 0; i--)
            if (!kept.contains(i))
              Splice(
                sent.length + letters.take(i).join().length,
                letters[i].length,
                '',
              ),
          Splice(sent.length + offset, 0, peer),
        ],
      ),
    ),
  );
  final left = letters.take(start).join() + put;
  d(Typed(left + letters.skip(end).join(), left.length, left.length));
  d(
    CoreDoc(
      doc(merged, 3, from: 2, splices: [Splice(0, sent.length, '')]),
      answersSeq: d.sent.single.seq,
    ),
  );
  return d;
}

/// Describe the cut by positions in the survivors, not their values:
/// removing different occurrences of the same letter is a different edit.
/// The peer's key goes just after its preceding survivor. Our key (or
/// the caret for a pure cut) goes first on a tie.
(int, int, bool) replay(List<int> match, int gap, int start, int end) {
  final peerAt = gap == 0 ? 0 : match[gap - 1] + 1;
  int before(int i) => match.where((index) => index < i).length;
  return (before(start), before(end), peerAt < start);
}

Iterable<String> disagreements(
  List<String> letters,
  List<List<int>> matches,
  List<String> survivors,
  int gap,
  String put,
) sync* {
  final sent = letters.join();
  // Include a peer letter that could be mistaken for ours, but avoid
  // the identical-reply shortcut.
  final reply = [...survivors]..insert(gap, '😀');
  if (reply.join() == sent) reply[gap] = 'P';
  final peer = reply[gap];
  final merged = reply.join();
  for (var at = 0; at <= letters.length; at++) {
    for (var end = at; end <= letters.length; end++) {
      if (put.isEmpty && at == end) continue;
      final answers = {for (final m in matches) replay(m, gap, at, end)};
      final why =
          '$sent → $merged (peer $peer at $gap), '
          '[$at,$end) → "$put", $matches give $answers';
      final d = submit(letters, matches.first, gap, peer, at, end, put);
      if (answers.length > 1) {
        final draft = letters.take(at).join() + put + letters.skip(end).join();
        if (!listEquals(d.s.kept, [draft]) ||
            d.s.text != merged ||
            d.sent.length != 1 ||
            d.s.sent != null) {
          yield '$why: expected a separate "$draft", got ${d.s.text} '
              'at ${d.s.selExtent}, kept ${d.s.kept}, sent ${d.sent.length}';
        }
        continue;
      }
      final (first, last, peerFirst) = answers.single;
      final left = survivors.take(first).toList();
      final right = survivors.skip(last).toList();
      if (peerFirst) {
        left.insert(gap, peer);
      } else {
        right.insert(gap > last ? gap - last : 0, peer);
      }
      final prefix = left.join() + put;
      final want = prefix + right.join();
      final edits = [for (final edit in d.sent) (edit.base, edit.text)];
      if (d.s.kept.isNotEmpty ||
          d.s.text != want ||
          d.s.selBase != prefix.length ||
          d.s.selExtent != prefix.length ||
          !listEquals(edits, [(1, sent), if (want != merged) (3, want)])) {
        yield '$why: expected "$want" at ${prefix.length}, got ${d.s.text} '
            'at ${d.s.selBase}:${d.s.selExtent}, kept ${d.s.kept}, sent $edits';
      }
    }
  }
}

void main() {
  test('submitting ab over aab and then cutting a leaves the peer’s a', () {
    final d = Driver();
    d(CoreDoc(doc('aab', 1)));
    d(const Typed('ab', 1, 1)); // Cut the second a.
    d(const Typed('b', 0, 0));
    // The peer cut the first a and replaced b. The core also cut
    // the first a, so one original a survives despite the two cuts.
    d(
      CoreDoc(
        doc(
          'aa',
          2,
          from: 1,
          splices: const [Splice(0, 1, ''), Splice(1, 1, 'a')],
        ),
      ),
    );
    d(CoreDoc(doc('aa', 3, from: 2), answersSeq: d.sent.single.seq));
    expect(d.s.kept, isEmpty);
    expect([d.s.text, d.s.selExtent], ['a', 0]);
    expect((d.sent.last.base, d.sent.last.text), (3, 'a'));
  });

  test('aab → ab: only one a survived and the b belongs to the peer', () {
    final sent = ['a', 'a', 'b'];
    final both = submit(sent, [0], 1, 'b', 0, 2, '');
    expect(both.s.kept, isEmpty);
    expect(both.sent.last.text, 'b');
    final one = submit(sent, [0], 1, 'b', 0, 1, '');
    expect(one.s.kept, ['ab']);
    expect(one.sent, hasLength(1));
    // The key ties with the peer only if the second a survived.
    final tie = submit(sent, [0], 1, 'b', 2, 2, '!');
    expect(tie.s.kept, ['aa!b']);
    expect(tie.sent, hasLength(1));
  });

  test('an ambiguous astral survivor can change a cut or a tie', () {
    final sent = ['😀', '😀', 'a'];
    final cut = submit(sent, [1], 1, '😀', 1, 2, '');
    expect(cut.s.kept, ['😀a']);
    expect(cut.sent, hasLength(1));
    final tie = submit(sent, [1], 1, '😀', 2, 3, '!');
    expect(tie.s.kept, ['😀😀!']);
    expect(tie.sent, hasLength(1));
  });

  test('a cut after aab becomes ab can land either side of the peer', () {
    // Only one a survives, and b survives too. The cut removes b in
    // both cases, but the caret would be at 1 (a|😀) or 3 (a😀|).
    final d = submit(['a', 'a', 'b'], [0, 2], 1, '😀', 2, 3, '');
    expect(d.s.kept, ['aa']);
    expect(d.s.text, 'a😀b');
    expect(d.sent, hasLength(1));
  });

  test('the same low surrogate does not make a cut ambiguous', () {
    final sent = ['😀', '\u{1F200}', 'b'];
    final d = submit(sent, [0, 2], 1, 'P', 2, 3, '');
    expect(d.s.kept, isEmpty);
    expect([d.s.text, d.s.selExtent], ['😀P', 3]);
    expect((d.sent.last.base, d.sent.last.text), (3, '😀P'));
  });

  test('an observed middle occurrence fixes the cut after the peer', () {
    final d = Driver();
    d(CoreDoc(doc('aaab#', 1)));
    d(const Typed('aaab', 4, 4));
    d(const Typed('aaa', 3, 3));
    // The snapshot accounts for every letter: the peer deleted the
    // first a and replaced the third. The second is the only survivor.
    d(
      CoreDoc(
        doc(
          'aPb#',
          2,
          from: 1,
          splices: const [Splice(0, 1, ''), Splice(1, 1, 'P')],
        ),
      ),
    );
    d(
      CoreDoc(
        doc('aPb', 3, from: 2, splices: const [Splice(3, 1, '')]),
        answersSeq: d.sent.single.seq,
      ),
    );
    expect(d.s.kept, isEmpty);
    expect([d.s.text, d.s.selExtent], ['aP', 2]);
    expect((d.sent.last.base, d.sent.last.text), (3, 'aP'));
  });

  for (final put in ['!', '']) {
    final kind = put.isEmpty ? 'cuts' : 'insertions and replacements';
    test('all embeddings across an observed peer insertion: $kind', () {
      final failures = <String>[];
      for (final letters in submissions()) {
        for (final entry in embeddings(letters).entries) {
          final survivors = entry.key.runes.map(String.fromCharCode).toList();
          if (survivors.length == letters.length) continue;
          for (var gap = 0; gap <= survivors.length; gap++) {
            failures.addAll(
              disagreements(letters, entry.value, survivors, gap, put),
            );
          }
        }
      }
      expect(failures.length, 0, reason: failures.take(5).join('\n'));
    });
  }
}
