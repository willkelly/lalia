// Merging edits to a shared note.  Pure functions over UTF-16 code
// units, so the editor can merge what is typed with what arrives.
//
// Where two people insert at one place the caller says which goes
// first.  The core's order there is its own and is not promised to be
// this one, so the editor never predicts the core's text with these
// functions: it merges its own text with whatever the core says.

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

  String apply(String text) => text.replaceRange(at, end, insert);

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
Splice diff(String from, String to) {
  final most = from.length < to.length ? from.length : to.length;
  var start = 0;
  while (start < most && from.codeUnitAt(start) == to.codeUnitAt(start)) {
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
    units = out;
    from = Int32List.fromList(outFrom);
  }
  return (String.fromCharCodes(units), from);
}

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

/// The editor's text once the core has taken the text [sent] and made
/// [merged] of it, when [draft] is what [sent] has become by typing
/// since ([since], the origin of [draft] in [sent]): the merged text
/// with that typing carried over to it.  Or null when that cannot be
/// done without guessing.
///
/// [observed] is an alignment verified against intervening snapshots.
/// Without it, compare the submitted and committed texts directly.
/// The answer's splices start at a different text, never at [sent].
Merged? rebased(
  String sent,
  String draft,
  Origin since,
  String merged, {
  Origin? observed,
}) {
  if (sent == draft) {
    return mappedSelection(sent, merged, observed: observed);
  }
  if (sent == merged) {
    return merge(
      sent.length,
      draft,
      since,
      merged,
      same(sent.length),
      oursFirst: true,
    );
  }
  // Collapse typing since submission to one interval. Keep the
  // original offsets: the last 'a' in 'aa' needn't be the one cut.
  var first = 0;
  while (first < since.length && first < sent.length && since[first] == first) {
    first++;
  }
  var end = since.length;
  var sentEnd = sent.length;
  while (end > first && sentEnd > first && since[end - 1] == sentEnd - 1) {
    end--;
    sentEnd--;
  }
  if (observed != null &&
      first == end &&
      _ambiguousCut(sent, observed, first)) {
    return null;
  }
  final over = observed ?? _alignment(sent, merged, first, sentEnd, true);
  if (over == null) return null;
  // If the collapsed splice includes unchanged islands, a concurrent
  // change between the edits would be swallowed or moved by the paste.
  // Away from those edits keep the finer origin map for undo and carets.
  if (since.getRange(first, end).any((unit) => unit >= 0)) {
    final start = over.indexWhere((unit) => unit >= first);
    if (start < 0 && sentEnd > first) return null;
    for (var i = first; i < sentEnd; i++) {
      final j = start + i - first;
      if (j >= over.length || over[j] != i) return null;
    }
  }
  return merge(sent.length, draft, since, merged, over, oursFirst: true);
}

/// A cut leaves its caret before a peer insertion tied at [first].
/// If the preceding survivor was matched earlier, the insertion goes
/// before the caret instead. Could that same survivor end at [first]?
bool _ambiguousCut(String sent, Origin observed, int first) {
  final prev = observed.lastIndexWhere((i) => i >= 0 && i < first);
  if (prev < 0 ||
      observed[prev] + 1 == first ||
      prev + 1 == observed.length ||
      observed[prev + 1] >= 0) {
    return false;
  }
  String before(int end) =>
      sent.substring(splits(sent, end - 1) ? end - 2 : end - 1, end);
  if (before(observed[prev] + 1) != before(first)) return false;

  // Only the leftmost embedding can come from matching survivors
  // after the snapshots failed to account for the reply. Any other
  // map identifies the actual occurrences, so trust it.
  var next = 0;
  for (final i in observed) {
    if (i < 0) continue;
    if (i > next) {
      final letter = sent.substring(i, splits(sent, i + 1) ? i + 2 : i + 1);
      if (sent.indexOf(letter, next) != i) return false;
    }
    next = i + 1;
  }
  return true;
}

/// With no typing to carry, even an ambiguous alignment is sufficient
/// for mapping a selection. The result is always the committed text.
Merged mappedSelection(String from, String to, {Origin? observed}) {
  var over = observed ?? _alignment(from, to, 0, 0, false);
  if (over == null) {
    final d = diff(from, to);
    over = spliced(same(from.length), d.at, d.delete, d.insert.length);
  }
  return merge(from.length, from, same(from.length), to, over, oursFirst: true);
}

/// Align on Unicode scalars, then return UTF-16 positions. If all the
/// letters common to the texts occur in the same order and counts,
/// every shortest script keeps exactly those letters. This includes
/// arbitrarily many scattered insertions/deletions of distinct text.
Origin? _alignment(String sent, String merged, int first, int end, bool typed) {
  // Prefer one splice to several. In particular, a line appended
  // after "cable" didn't replace its final 'e' with one in "Meet".
  final d = diff(sent, merged);
  if (d.insert.isEmpty || d.delete == 0) {
    var tail = 0;
    while (tail < sent.length &&
        tail < merged.length &&
        sent.codeUnitAt(sent.length - 1 - tail) ==
            merged.codeUnitAt(merged.length - 1 - tail)) {
      tail++;
    }
    var earliest = sent.length - d.delete - tail;
    if (splits(sent, earliest)) earliest++;
    // At the left edge our insertion goes first. At the right edge
    // a deletion has already ended, but an insertion may still tie.
    if (typed &&
        earliest < d.at &&
        (d.delete == 0 ? first <= d.at : first < d.end) &&
        end > earliest &&
        !(d.delete > 0 && first <= earliest && end >= d.end)) {
      return null;
    }
    return spliced(same(sent.length), d.at, d.delete, d.insert.length);
  }
  final a = sent.runes.toList(), b = merged.runes.toList();
  final left = a.toSet(), right = b.toSet();
  final map = Origin(merged.length)..fillRange(0, merged.length, -1);
  int width(int rune) => rune > 0xffff ? 2 : 1;
  var i = 0, j = 0, x = 0, y = 0;
  void match() {
    map[y++] = x++;
    if (a[i] > 0xffff) map[y++] = x++;
    i++;
    j++;
  }

  while (i < a.length || j < b.length) {
    if (i < a.length && !right.contains(a[i])) {
      x += width(a[i++]);
    } else if (j < b.length && !left.contains(b[j])) {
      y += width(b[j++]);
    } else if (i < a.length && j < b.length && a[i] == b[j]) {
      match();
    } else {
      break;
    }
  }
  if (i == a.length && j == b.length) return map;

  final grid = _EditGrid.between(a, b);
  if (grid == null || (typed && !grid.agrees(a, b, first, end))) return null;
  map.fillRange(0, map.length, -1);
  i = j = x = y = 0;
  while (i < a.length && j < b.length) {
    if (a[i] == b[j]) {
      match();
    } else if (grid.canDelete(grid.at(i, j))) {
      x += width(a[i++]);
    } else {
      y += width(b[j++]);
    }
  }
  return map;
}

/// Which insertions and deletions begin a shortest path from each pair
/// of scalar offsets to the end. Keep only a band of diagonals.
/// Even the common ends participate: a repeated letter there can be
/// matched to a different occurrence in an equally short script.
class _EditGrid {
  _EditGrid(int rows, this.low, this.high)
    : paths = Uint8List(rows * (high - low + 3));

  static const _delete = 1, _insert = 2;
  final int low, high;
  final Uint8List paths;
  int get stride => high - low + 3;
  int at(int i, int j) => i * stride + (j - i) - low + 1;
  bool canDelete(int k) => paths[k] & _delete != 0;

  static _EditGrid? between(List<int> a, List<int> b) {
    final delta = b.length - a.length;
    // Leaving the band and reaching the final diagonal would require
    // at least |delta| + 2 * (margin + 1) edits. Widen geometrically
    // until *all* shortest paths fit, or decline a dense rewrite.
    // One byte per pair, plus one row of 32-bit distances.
    const budget = 8 * 1024 * 1024;
    final room = budget ~/ (a.length + 1 + 4) - delta.abs() - 3;
    if (room < 0) return null;
    final limit = min(room ~/ 2, min(a.length, b.length));
    var margin = min(4, limit);
    while (true) {
      final grid = _EditGrid(
        a.length + 1,
        min(0, delta) - margin,
        max(0, delta) + margin,
      );
      // Work backwards in place. On diagonal d, d-1 and d still
      // belong to the next row; d+1 is already in this row. Leave
      // one unreachable diagonal on either side of the band.
      final cost = Int32List(grid.stride)..fillRange(0, grid.stride, 1 << 29);
      for (var i = a.length; i >= 0; i--) {
        final start = max(0, i + grid.low);
        for (var j = min(b.length, i + grid.high); j >= start; j--) {
          final d = j - i - grid.low + 1;
          final delete = cost[d - 1] + 1, insert = cost[d + 1] + 1;
          if (i == a.length || j == b.length) {
            cost[d] = a.length - i + b.length - j;
          } else if (a[i] != b[j]) {
            cost[d] = min(delete, insert);
          }
          // Equal letters can match for free along d. Keep every
          // deletion or insertion that costs just as little, too.
          grid.paths[i * grid.stride + d] =
              (i < a.length && cost[d] == delete ? _delete : 0) |
              (j < b.length && cost[d] == insert ? _insert : 0);
        }
      }
      final edits = cost[grid.at(0, 0)];
      if (edits <= delta.abs() + 2 * margin) return grid;
      if (margin == limit) return null;
      // The path just found is an upper bound even when a shorter
      // path might have left the band.
      margin = min(min(4 * margin, limit), (edits - delta.abs()) ~/ 2);
    }
  }

  /// Walk the union of all optimal paths. They must put my insertion
  /// at the same gap and remove the same scalars of the merged text.
  /// When the scalar immediately before my insertion was deleted,
  /// the peer's replacement comes first: wait for the next match.
  bool agrees(List<int> a, List<int> b, int first, int end) {
    const reached = 4, waiting = 8;
    paths[at(0, 0)] |= reached;
    final removed = Uint8List(b.length);
    int? gap;
    var offset = 0;
    for (var i = 0; i <= a.length; i++) {
      final next = offset + (i < a.length && a[i] > 0xffff ? 2 : 1);
      final last = min(b.length, i + high);
      for (var j = max(0, i + low); j <= last; j++) {
        final k = at(i, j);
        final path = paths[k] & (reached | waiting);
        if (path == 0) continue;
        if (i < a.length && canDelete(k)) {
          paths[k + stride - 1] |= next == first ? waiting : path;
        }
        if (j == b.length) {
          if (path & waiting != 0 && (gap ??= j) != j) return false;
          continue;
        }
        if (paths[k] & _insert != 0) {
          paths[k + 1] |= path;
          removed[j] |= 1;
        }
        if (i < a.length && a[i] == b[j]) {
          if (path & waiting != 0 && (gap ??= j) != j) return false;
          if (next == first && (gap ??= j + 1) != j + 1) return false;
          paths[k + stride] |= reached;
          removed[j] |= offset >= first && offset < end ? 2 : 1;
        }
        if (removed[j] == 3) return false;
      }
      offset = next;
    }
    return true;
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
