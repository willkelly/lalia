import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/notes.dart' show Splice;
import 'package:lalia/core/protocol.dart' show Doc;
import 'package:lalia/ui/notes_sync.dart';

typedef DiffExample = ({String from, String to, Splice splice});
typedef RebaseExample = ({
  String text,
  Splice mine,
  List<Splice> over,
  bool first,
  List<Splice> splices,
  String result,
});

/// Both the pure editor and the core process exercise the same corpus.
({List<DiffExample> diffs, List<RebaseExample> rebases}) noteExamples() {
  final file = File('../doc/vectors/notes.json');
  final Object? vectors = jsonDecode(file.readAsStringSync());
  Splice read(Object? j) => switch (j) {
    {
      'at': final int at,
      'delete': final int delete,
      'insert': final String insert,
    } =>
      Splice(at, delete, insert),
    _ => fail('not a splice: $j'),
  };
  if (vectors case {
    'diff': final List<Object?> diffs,
    'rebase': final List<Object?> rebases,
  }) {
    expect(diffs, hasLength(14));
    expect(rebases, hasLength(23));
    return (
      diffs: diffs
          .map(
            (v) => switch (v) {
              {
                'from': final String from,
                'to': final String to,
                'splice': final Object? want,
              } =>
                (from: from, to: to, splice: read(want)),
              _ => fail('not a diff example: $v'),
            },
          )
          .toList(),
      rebases: rebases
          .map(
            (v) => switch (v) {
              {
                'text': final String base,
                'mine': final Object? mine,
                'over': final List<Object?> over,
                'first': final bool first,
                'splices': final List<Object?> want,
                'result': final String result,
              } =>
                (
                  text: base,
                  mine: read(mine),
                  over: over.map(read).toList(),
                  first: first,
                  splices: want.map(read).toList(),
                  result: result,
                ),
              _ => fail('not a rebase example: $v'),
            },
          )
          .toList(),
    );
  }
  fail('not the examples: ${file.path}');
}

/// The core's word on the note.  With [from], the revision [splices]
/// lead from; without, it does not say how the text came about.
Doc doc(
  String text,
  int revision, {
  bool editable = true,
  String? lastEdit,
  bool pending = false,
  int? from,
  List<Splice> splices = const [],
}) => Doc(
  chat: '#dev',
  id: 'notes',
  title: 'Notes',
  text: text,
  revision: revision,
  saved: true,
  pending: pending,
  shared: 0,
  retained: 0,
  editable: editable,
  editors: const ['will', 'mira'],
  from: from ?? revision,
  splices: splices,
  lastEdit: lastEdit,
);

class Driver {
  NotesSync s = NotesSync(chat: '#dev', id: 'notes');
  final List<SendEdit> sent = [];
  int seq = 1;

  void call(NotesEvent e) {
    final step = notesStep(s, e, seq: seq, token: 't$seq');
    s = step.state;
    sent.addAll(step.effects);
    seq += 1;
  }
}

/// The stale field changed its own copy. The other drafts are intact,
/// and the active editor and outstanding request are untouched.
void expectCopyKey(
  NotesSync before,
  NotesSync after,
  Typed key,
  String why, {
  bool? continuesCopy,
}) {
  final copies = [...before.kept];
  if (continuesCopy ??
      (copies.isNotEmpty &&
          copies.last == key.from &&
          key.drawn == before.drawn)) {
    expect(copies.last, key.from, reason: why);
    copies.removeLast();
  }
  if (!copies.contains(key.text)) copies.add(key.text);
  expect(after.kept, copies, reason: why);
  expect([after.text, after.sent], [before.text, before.sent], reason: why);
}

/// A field that is up to date is taken at its word. If the key
/// cancels the last outstanding difference from a refused base, the
/// editor must also show any news that was waiting behind that draft.
void expectTyping(
  NotesSync before,
  NotesSync after,
  String typed,
  int a,
  int b,
  String why,
) {
  final doc = before.facts;
  if (before.sent == null &&
      typed == before.base &&
      doc != null &&
      doc.revision != before.revision) {
    expect(after.sent, isNull, reason: why);
    expect([after.text, after.revision], [doc.text, doc.revision], reason: why);
    final origin = before.ahead;
    if (origin != null) {
      // The caret and the right edge follow the preceding surviving
      // unit. The left edge excludes insertions at the boundary.
      int offset(int at, int other) {
        final prev = origin.lastIndexWhere((i) => i >= 0 && i < at);
        final gap = prev < 0 ? 0 : origin[prev] + 1;
        if (at == gap && at >= other) return prev + 1;
        final next = origin.indexWhere((i) => i >= at);
        return next < 0 ? origin.length : next;
      }

      expect(
        [after.selBase, after.selExtent],
        [offset(a, b), offset(b, a)],
        reason: why,
      );
    }
  } else {
    expect(after.text, typed, reason: why);
    expect([after.selBase, after.selExtent], [a, b], reason: why);
  }
}
