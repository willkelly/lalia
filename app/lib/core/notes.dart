// Changes to the text of a shared note.  Pure functions over UTF-16 code
// units.

import 'dart:math' show max, min;
import 'dart:typed_data';

/// Replace [delete] units at [at] with [insert].
class Splice {
  const Splice(this.at, this.delete, this.insert);

  final int at;
  final int delete;
  final String insert;

  int get end => at + delete;
  bool get isEmpty => delete == 0 && insert.isEmpty;

  String apply(String text) {
    assert(visit(text.length));
    return text.replaceRange(at, end, insert);
  }

  Map<String, Object?> toJson() => {
    'at': at,
    'delete': delete,
    'insert': insert,
  };

  @override
  bool operator ==(Object other) =>
      other is Splice &&
      other.at == at &&
      other.delete == delete &&
      other.insert == insert;

  @override
  int get hashCode => Object.hash(at, delete, insert);

  @override
  String toString() => 'Splice($at, $delete, "$insert")';
}

/// How many units of a text, or splices, the functions of the notes went
/// over. Only tests read it, and only builds with asserts count.
int visited = 0;

/// For an assert, which a release build leaves out.
bool visit(int count) {
  visited += count;
  return true;
}

bool _high(int unit) => unit >= 0xD800 && unit <= 0xDBFF;
bool _low(int unit) => unit >= 0xDC00 && unit <= 0xDFFF;

/// Whether cutting [text] before unit [i] would part a surrogate pair.
bool splits(String text, int i) =>
    i > 0 &&
    i < text.length &&
    _high(text.codeUnitAt(i - 1)) &&
    _low(text.codeUnitAt(i));

/// The one splice that turns [from] into [to]: what follows their
/// longest common start, up to their longest common end.  Neither cut
/// parts a surrogate pair in either text.
/// A person who typed left the [caret] behind the change: in "aa" the
/// letter beside it is the new one.
Splice diff(String from, String to, {int caret = -1}) {
  assert(visit(from.length + to.length));
  final most = min(from.length, to.length);
  var first = most;
  final end = from.length - (to.length - caret);
  if (caret >= 0 &&
      caret <= to.length &&
      end >= 0 &&
      from.endsWith(to.substring(caret))) {
    first = min(end, caret);
  }
  var start = 0;
  while (start < first && from.codeUnitAt(start) == to.codeUnitAt(start)) {
    start++;
  }
  while (splits(from, start) || splits(to, start)) {
    start--;
  }
  var tail = 0;
  while (tail < most - start &&
      from.codeUnitAt(from.length - 1 - tail) ==
          to.codeUnitAt(to.length - 1 - tail)) {
    tail++;
  }
  while (splits(from, from.length - tail) || splits(to, to.length - tail)) {
    tail--;
  }
  return Splice(
    start,
    from.length - tail - start,
    to.substring(start, to.length - tail),
  );
}

/// Where each unit of one text comes from in another, earlier text: the
/// index of the unit it is there, or -1 for a unit put in since.  The
/// units kept are in the order they had.
typedef Origin = Int32List;

/// The origin of a text in itself.
Origin same(int length) => Int32List.fromList(List.generate(length, (i) => i));

/// The origin of a text once [insert] units have replaced [delete] of
/// its units at [at].
Origin spliced(Origin origin, int at, int delete, int insert) =>
    Int32List(origin.length - delete + insert)
      ..setRange(0, at, origin)
      ..fillRange(at, at + insert, -1)
      ..setRange(
        at + insert,
        origin.length - delete + insert,
        origin,
        at + delete,
      );

/// [text] once [splices] have been made to it one after another, each
/// to what the one before left, with the origin of the result given
/// that [origin] is the text's own; null if one of them does not fit.
///
/// The work is one pass over the text for every run of splices in which
/// each begins no earlier than where the one before it ended, which is
/// how a change is said from its start to its end: so a change said in
/// as many splices as the text has units takes one pass.
(String, Origin)? splicedAll(String text, Origin origin, List<Splice> splices) {
  var units = text.codeUnits;
  var from = origin;
  var next = 0;
  while (next < splices.length) {
    final out = <int>[];
    final outFrom = <int>[];
    var read = 0;
    var floor = 0;
    while (next < splices.length && splices[next].at >= floor) {
      final c = splices[next];
      final end = read + c.at - out.length;
      if (c.delete < 0 || end + c.delete > units.length) return null;
      for (; read < end; read++) {
        out.add(units[read]);
        outFrom.add(from[read]);
      }
      read += c.delete;
      for (final unit in c.insert.codeUnits) {
        out.add(unit);
        outFrom.add(-1);
      }
      floor = out.length;
      next++;
    }
    if (next < splices.length && splices[next].at < 0) return null;
    for (; read < units.length; read++) {
      out.add(units[read]);
      outFrom.add(from[read]);
    }
    assert(visit(units.length + out.length));
    units = out;
    from = Int32List.fromList(outFrom);
  }
  return (String.fromCharCodes(units), from);
}

/// What was done to one text: splices in its order, all of whose places
/// count in the text before. Between two of them at least one unit stays,
/// so what touches is one splice, with its letters before what it takes out.
typedef Change = List<Splice>;

/// The change of a text of [length] units into [to], whose units come [from]
/// there.
Change changeOf(int length, String to, Origin from) {
  assert(visit(length + to.length));
  final out = <Splice>[];
  var i = 0, j = 0;
  while (i < length || j < to.length) {
    if (j < to.length && from[j] == i) {
      i++;
      j++;
      continue;
    }
    final start = j;
    while (j < to.length && from[j] < 0) {
      j++;
    }
    final next = j < to.length ? from[j] : length;
    out.add(Splice(i, next - i, to.substring(start, j)));
    i = next;
  }
  return out;
}

/// The splices of [change] with their places in the text that the ones
/// before them left, to be made one after another.
Iterable<Splice> inTurn(Change change) sync* {
  var shift = 0;
  for (final s in change) {
    yield Splice(s.at + shift, s.delete, s.insert);
    shift += s.insert.length - s.delete;
  }
}

/// The change that takes back [change], which was made to [before].
Change inverse(Change change, String before) {
  var i = 0;
  return [
    for (final s in inTurn(change))
      Splice(
        s.at,
        s.insert.length,
        before.substring(change[i].at, change[i++].end),
      ),
  ];
}

/// Two changes of one text, each as a change of what the other left. Where
/// both put letters at one place of the common text, [ours] stand first.
(Change, Change) carried(Change ours, Change theirs) {
  final a = _Side(ours), b = _Side(theirs);
  var at = 0;
  while (true) {
    a.put(at, b);
    b.put(at, a);
    assert(visit(1));
    // For so many units neither side does anything new.
    final steps = [?a.until(at), ?b.until(at)];
    if (steps.isEmpty) return (a.done(), b.done());
    final units = steps.reduce(min);
    if (a.left == 0 && b.left == 0) {
      a.keep(units);
      b.keep(units);
    } else if (b.left == 0) {
      a.cut += units;
    } else if (a.left == 0) {
      b.cut += units;
    }
    a.left = max(0, a.left - units);
    b.left = max(0, b.left - units);
    at += units;
  }
}

/// One of the two changes of [carried], with what becomes of it.
class _Side {
  _Side(this.change);

  final Change change;
  int next = 0;

  /// How much more the last splice takes out of the common text.
  int left = 0;

  final Change out = [];

  /// Where the open splice of [out] begins, and what it does so far.
  int start = 0, cut = 0;
  String letters = '';

  int? until(int at) {
    if (left > 0) return left;
    return next < change.length ? change[next].at - at : null;
  }

  void put(int at, _Side other) {
    if (next == change.length || change[next].at != at) return;
    final splice = change[next++];
    left = splice.delete;
    letters += splice.insert;
    other.keep(splice.insert.length);
  }

  void keep(int units) {
    if (units == 0) return;
    if (cut > 0 || letters.isNotEmpty) out.add(Splice(start, cut, letters));
    start += cut + units;
    cut = 0;
    letters = '';
  }

  Change done() {
    keep(1);
    return out;
  }
}

/// Where a selection is after [change]. A caret stays just after what it
/// followed. What was put in at either end is left outside.
(int, int) selectionAfter(Change change, int base, int extent) {
  int place(int offset, {required bool start}) {
    var shift = 0;
    for (final s in change) {
      if (offset < s.at || offset == s.at && !start) break;
      if (offset <= s.end) return s.at + shift + s.insert.length;
      shift += s.insert.length - s.delete;
    }
    return offset + shift;
  }

  return (
    place(base, start: base < extent),
    place(extent, start: extent < base),
  );
}
