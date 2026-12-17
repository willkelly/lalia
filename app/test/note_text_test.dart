// The cost of keeping a note's text as the core does, and the bound on
// comparing drafts.  That the text comes out as the core's does is
// differential_test.dart's to say.

import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/note_text.dart';
import 'package:lalia/core/notes.dart';

import 'support/commands.dart';
import 'support/hegel.dart';

String apply(String text, List<Splice> splices) =>
    splices.fold(text, (text, splice) => splice.apply(text));

void main() {
  test('changing a whole note costs in proportion to its size', () {
    // Steps for each character of the note, whatever the note's size.
    int cost(int n) {
      final note = NoteText();
      // Typed, replaced, thinned to every other letter, then emptied.
      expect(note.change(0, draftSplices('', 'x' * n)), isTrue);
      expect(note.change(1, [Splice(0, n, 'z' * n)]), isTrue);
      expect(apply('x' * n, note.since(1)), 'z' * n);
      expect(
        note.change(2, [for (var i = 0; i < n ~/ 2; i++) Splice(i, 1, '')]),
        isTrue,
      );
      expect(apply('z' * n, note.since(2)), 'z' * (n - n ~/ 2));
      expect(note.change(3, draftSplices(note.at(3), '')), isTrue);
      expect(apply('x' * n, note.since(1)), '');
      expect(note.at(4), '');
      return note.work ~/ n;
    }

    expect(cost(16 * 1024), lessThanOrEqualTo(cost(1024)));
    expect(cost(16 * 1024), lessThan(40));
  });

  test('replacing a whole note costs in proportion to its size', () {
    // Nothing shared and nothing alike: the search for a shortest
    // script would take steps with the square of the size.
    int cost(int n) {
      final from = 'abcdefgh' * (n ~/ 8), to = from.toUpperCase();
      final before = draftWork;
      final splices = draftSplices(from, to);
      expect(apply(from, splices), to);
      expect(splices, hasLength(2));
      return (draftWork - before) ~/ n;
    }

    final small = cost(1024), large = cost(16 * 1024);
    expect(large, lessThanOrEqualTo(small));
    expect(large, lessThan(400));
  });

  test('a draft beyond comparing keeps only what the ends share', () {
    final old = 'k' * 40 + 'abcdefghij' * 30 + 'z' * 40;
    final draft = 'k' * 40 + 'ABCDEFGHIJ' * 30 + 'z' * 40;
    expect(beyondComparing(old, draft), isTrue);
    final splices = draftSplices(old, draft);
    expect(splices.map((s) => s.toJson()), [
      {'at': 40, 'delete': 300, 'insert': ''},
      {'at': 40, 'delete': 0, 'insert': 'ABCDEFGHIJ' * 30},
    ]);
    expect(apply(old, splices), draft);
    // Only removing, and only typing.
    expect(apply('x' * 600, draftSplices('x' * 600, '')), '');
    expect(draftSplices('', 'x' * 600), hasLength(1));
    // One short of the bound is still searched: the shared run in the
    // middle stays.
    final near = '${'a' * 128}MID${'b' * 125}';
    final other = '${'c' * 128}MID${'d' * 125}';
    expect(beyondComparing(near, other), isFalse);
    expect(draftSplices(near, other).length, greaterThan(2));
  });

  test('a draft is beyond comparing when it is both large and far', () {
    final old = 'abcdefghij' * 30;
    // 600 clusters between them, and none shared.
    expect(beyondComparing(old, 'ABCDEFGHIJ' * 30), isTrue);
    // Large, and 66 changes apart, then 64.
    expect(
      beyondComparing('${old}y$old', 'x' * 33 + old + 'z' * 32 + old),
      isTrue,
    );
    expect(
      beyondComparing('${old}y$old', 'x' * 32 + old + 'z' * 31 + old),
      isFalse,
    );
    // Far, but 512 clusters between them, then 513.
    expect(beyondComparing('a' * 256, 'b' * 256), isFalse);
    expect(beyondComparing('a' * 256, 'b' * 257), isTrue);
    // What they share at the ends does not count.
    expect(
      beyondComparing('k' * 900 + 'a' * 256, 'k' * 900 + 'b' * 256),
      isFalse,
    );
    expect(beyondComparing('', 'x' * 513), isTrue);
  });

  property('splices from an earlier revision lead to the text now', (tc) {
    final note = NoteText();
    final texts = [''];
    final n = tc.draw(integers(min: 1, max: 8));
    for (var i = 0; i < n; i++) {
      final base = tc.draw(integers(min: 0, max: note.revision));
      if (note.change(base, draftSplices(texts[base], drawNoteText(tc)))) {
        texts.add(note.at(note.revision));
        // Told that it came to something else, it came to that.
        if (tc.draw(booleans(p: 0.3))) {
          texts.last = drawNoteText(tc);
          note.redo(texts.last);
        }
      }
      expect(texts.length, note.revision + 1);
      for (final (revision, text) in texts.indexed) {
        expect(note.at(revision), text);
        expect(apply(text, note.since(revision)), texts.last);
      }
    }
  });
}
