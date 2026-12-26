import 'dart:typed_data';

import 'package:lalia/core/notes.dart';

/// The text, the caret and the steps of one person, said the slow way: each
/// step is made over the whole text, and [merge] says what two changes come
/// to. A step holds splices that are made one after another.
class SlowSteps {
  SlowSteps(this.text);

  String text;
  int base = 0, extent = 0;
  List<List<Splice>> undo = [], redo = [];

  void typed(Splice splice) {
    redo = [];
    undo.add([_inverse(splice, text)]);
    if (undo.length > 50) undo.removeAt(0);
    text = splice.apply(text);
  }

  void back() => _back(undo, redo);
  void forth() => _back(redo, undo);

  void _back(List<List<Splice>> from, List<List<Splice>> to) {
    final step = from.removeLast();
    final before = text;
    final forth = <Splice>[];
    for (final splice in step) {
      forth.insert(0, _inverse(splice, text));
      text = splice.apply(text);
    }
    // The opposite is said from the start of the text to its end as well, so
    // the caret of the next step is where that ends in the text.
    final (_, back) = splicedAll(text, same(text.length), forth)!;
    to.add(inTurn(changeOf(text.length, before, back)).toList());
    base = extent = step.last.at + step.last.insert.length;
  }

  /// Others have made [next], whose units come [from] the text.
  void others(String next, Origin from) {
    final now = same(text.length);
    final to = merge(text.length, text, now, next, from, oursFirst: true);
    final (start, end) = to.range(base, extent);
    base = start;
    extent = end;
    _carry(undo, to);
    _carry(redo, to);
    text = next;
  }

  void _carry(List<List<Splice>> stack, Merged to) {
    var now = text;
    var next = to.text;
    var from = to.fromOurs;
    for (var i = stack.length - 1; i >= 0; i--) {
      final (before, origin) = splicedAll(now, same(now.length), stack[i])!;
      final merged = merge(
        now.length,
        before,
        origin,
        next,
        from,
        oursFirst: true,
      );
      stack[i] = inTurn(
        changeOf(next.length, merged.text, merged.fromTheirs),
      ).toList();
      now = before;
      next = merged.text;
      from = merged.fromOurs;
    }
    stack.removeWhere((step) => step.isEmpty);
  }
}

Splice _inverse(Splice s, String before) =>
    Splice(s.at, s.insert.length, before.substring(s.at, s.end));

/// What [merge] made of two texts.
class Merged {
  const Merged._(
    this.text,
    this.fromOurs,
    this.fromTheirs,
    this._before,
    this._after,
  );

  final String text;

  /// The origin of [text] in each of the two texts.
  final Origin fromOurs;
  final Origin fromTheirs;

  /// For each offset in `ours`, the place in [text] just before the
  /// unit that followed it and just after the unit that preceded it.
  /// They differ where `theirs` inserted between the two.
  final Int32List _before;
  final Int32List _after;

  /// Where a caret at [offset] in `ours` is in [text]: still just after
  /// what it followed, before anything `theirs` inserted there.
  int at(int offset) => _after[offset.clamp(0, _after.length - 1)];

  /// Where the run of `ours` between two offsets is in [text], the same
  /// way round.  What `theirs` inserted at either end is left outside.
  (int, int) range(int a, int b) {
    if (a == b) return (at(a), at(a));
    final (low, high) = a < b ? (a, b) : (b, a);
    final start = _before[low.clamp(0, _before.length - 1)];
    return a < b ? (start, at(high)) : (at(high), start);
  }
}

/// What two changes to a text of [base] units come to, one making it
/// [ours] and the other [theirs], each said exactly by the origin of
/// its text in the base.  The result is the base without what either
/// removed, with what each inserted where it inserted it; where both
/// inserted at one place, [oursFirst] says whose text goes first.
Merged merge(
  int base,
  String ours,
  Origin oursFrom,
  String theirs,
  Origin theirsFrom, {
  required bool oursFirst,
}) {
  final out = <int>[];
  final fromOurs = <int>[];
  final fromTheirs = <int>[];
  final before = Int32List(ours.length + 1);
  final after = Int32List(ours.length + 1);
  var j = 0; // The next unit of ours, and of theirs.
  var k = 0;
  var last = 0; // Where the previous unit of ours ended in [out].
  // A unit of ours goes by: into the result with [keep], where it is
  // also unit [theirs] of theirs if they kept it from the base too.
  void pass({required bool keep, int theirs = -1}) {
    after[j] = last;
    before[j] = out.length;
    if (keep) {
      out.add(ours.codeUnitAt(j));
      fromOurs.add(j);
      fromTheirs.add(theirs);
    }
    last = out.length;
    j++;
  }

  void inserted() {
    while (j < ours.length && oursFrom[j] < 0) {
      pass(keep: true);
    }
  }

  for (var i = 0; ; i++) {
    if (oursFirst) inserted();
    while (k < theirs.length && theirsFrom[k] < 0) {
      out.add(theirs.codeUnitAt(k));
      fromOurs.add(-1);
      fromTheirs.add(k++);
    }
    inserted();
    if (i == base) break;
    final kept = k < theirs.length && theirsFrom[k] == i;
    if (j < ours.length && oursFrom[j] == i) {
      pass(keep: kept, theirs: kept ? k : -1);
    }
    if (kept) k++;
  }
  before[j] = after[j] = last;
  return Merged._(
    String.fromCharCodes(out),
    Int32List.fromList(fromOurs),
    Int32List.fromList(fromTheirs),
    before,
    after,
  );
}
