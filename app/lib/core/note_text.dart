/// A shared note's text as the core keeps it, so that the reference
/// machine merges edits as the core does.
///
/// The core holds the note in Automerge.  Every character typed keeps
/// its identity for good: a removed one is hidden, never forgotten, and
/// a new one is placed straight after the character that preceded it in
/// the text its author saw.  A draft from an old revision is compared
/// with that revision's text, cluster by cluster, and only what differs
/// is typed or removed; the rest stays where later changes have put it.
library;

import 'package:characters/characters.dart';

import 'notes.dart';

class _Char {
  _Char(this.text, this.born);

  /// One code point: one or two UTF-16 units.
  final String text;

  /// The revisions that typed it and that first removed it.
  final int born;
  int? died;

  bool at(int revision) =>
      born <= revision && (died ?? revision + 1) > revision;
}

class NoteText {
  /// Every character ever typed, in the order of the text.
  List<_Char> _all = [];

  /// How many changes have been made.
  int revision = 0;

  /// How many characters [change] and [since] have looked at, for tests
  /// of what they cost.
  int work = 0;

  /// The text as it stood at [revision].
  String at(int revision) {
    final text = StringBuffer();
    for (final c in _all) {
      if (c.at(revision)) text.write(c.text);
    }
    return text.toString();
  }

  /// Makes [splices], one after another and none before the end of the
  /// one before, to the text as it stood at [base], and says whether
  /// that made a revision.  Removing what a later revision has removed
  /// already does, though the text stays as it is.
  ///
  /// What a splice inserts goes straight after the character before it
  /// in that text, and so before everything typed since [base] at the
  /// same place: of two insertions after one character, the core puts
  /// the one it integrated later first.
  bool change(int base, Iterable<Splice> splices) {
    final next = revision + 1;
    // One pass over the characters: those passed are copied to [out],
    // but for what follows the last one of the text being changed,
    // which is [held] back in case more is typed after that one.
    final out = <_Char>[], held = <_Char>[];
    var i = 0, units = 0, changed = false;
    for (final s in splices) {
      while (units < s.at) {
        final c = _all[i++];
        if (c.at(base)) {
          out.addAll(held);
          held.clear();
          out.add(c);
          units += c.text.length;
        } else {
          held.add(c);
        }
      }
      for (final rune in s.insert.runes) {
        out.add(_Char(String.fromCharCode(rune), next));
      }
      units += s.insert.length;
      for (var gone = 0; gone < s.delete;) {
        final c = _all[i++];
        if (c.at(base)) {
          c.died ??= next;
          gone += c.text.length;
        }
        held.add(c);
      }
      changed = changed || !s.isEmpty;
    }
    work += i + out.length + held.length;
    _all = out
      ..addAll(held)
      ..addAll(_all.getRange(i, _all.length));
    if (changed) revision = next;
    return changed;
  }

  /// Has the last revision have come to [text] instead of what it did
  /// come to.  For a test that takes the core's word for a text which
  /// the core does not promise to reach the way this does; see
  /// [beyondComparing].
  void redo(String text) {
    final last = revision;
    final kept = <_Char>[];
    for (final c in _all) {
      if (c.died == last) c.died = null;
      if (c.born != last) kept.add(c);
    }
    _all = kept;
    revision = last - 1;
    change(revision, draftSplices(at(revision), text));
    revision = last;
  }

  /// What turns the text as it stood at [from] into the present one,
  /// to be applied in order.
  List<Splice> since(int from) {
    final out = <Splice>[];
    // A run of characters typed since, or of ones removed since.
    final typed = StringBuffer();
    var at = 0, start = 0, removed = 0;
    void close() {
      if (typed.isNotEmpty) out.add(Splice(start, 0, typed.toString()));
      if (removed > 0) out.add(Splice(start, removed, ''));
      typed.clear();
      removed = 0;
      start = at;
    }

    work += _all.length;
    for (final c in _all) {
      final was = c.at(from), now = c.at(revision);
      if (was == now) {
        if (now) {
          at += c.text.length;
          close();
        }
      } else if (now) {
        if (removed > 0) close();
        typed.write(c.text);
        at += c.text.length;
      } else {
        if (typed.isNotEmpty) close();
        removed += c.text.length;
      }
    }
    close();
    return out;
  }
}

/// How many clusters [draftSplices] and [beyondComparing] have compared
/// or stepped over, for tests of what they cost.
int draftWork = 0;

/// Whether a draft [to] of the text [from] is one the core may compare
/// by another rule than [draftSplices]: with what they share at both
/// ends set aside, more than 512 clusters are left in the two together
/// and more than 64 would have to be removed or typed.  Then only the
/// text of a draft nobody else has changed under is sure: the draft.
bool beyondComparing(String from, String to) {
  final a = from.characters.toList(), b = to.characters.toList();
  final head = _prefix(a, 0, a.length, b, 0, b.length);
  final tail = _suffix(a, head, a.length, b, head, b.length);
  return _beyond(a, b, head, tail);
}

/// [beyondComparing] for the clusters [a] and [b] of two texts, which
/// share [head] of them at the start and [tail] more at the end.
bool _beyond(List<String> a, List<String> b, int head, int tail) {
  final n = a.length - head - tail, m = b.length - head - tail;
  if (n + m <= 512) return false;
  // The furthest reached on each diagonal with d changes, d rising,
  // until the ends are reached or 64 have not been enough.
  const most = 64;
  final v = List.filled(2 * most + 3, 0);
  for (var d = 0; d <= most; d++) {
    for (var k = -d; k <= d; k += 2) {
      final below = v[k - 1 + most + 1], above = v[k + 1 + most + 1];
      var x = k == -d || (k != d && below < above) ? above : below + 1;
      var y = x - k;
      draftWork++;
      while (x < n && y < m && a[head + x] == b[head + y]) {
        x++;
        y++;
        draftWork++;
      }
      v[k + most + 1] = x;
      if (x >= n && y >= m) return false;
    }
  }
  return true;
}

/// The splices, to be made in order, that turn [from] into [to] the way
/// the core does for a draft not [beyondComparing]: Myers' shortest edit
/// script over grapheme clusters, as Automerge's `update_text` computes
/// it (its `text_diff/myers.rs`, from the `similar` crate).  Which of
/// several shortest scripts this is matters: it decides which of two
/// equal letters a draft keeps when somebody else has changed the text
/// meanwhile.  This is the one place that says how a draft is compared.
///
/// A draft that is [beyondComparing] is not searched at all, as that
/// would take time with the square of its size: what the two share at
/// their ends stays and all between is replaced at once.  That comes to
/// the same text where nobody else has changed the note meanwhile, and
/// where somebody has, the text is the core's to choose anyway.
List<Splice> draftSplices(String from, String to) {
  final a = from.characters.toList(), b = to.characters.toList();
  final out = <Splice>[];
  var at = 0;
  int width(List<String> clusters, int start, int end) {
    var units = 0;
    for (var i = start; i < end; i++) {
      units += clusters[i].length;
    }
    return units;
  }

  final head = _prefix(a, 0, a.length, b, 0, b.length);
  final tail = _suffix(a, head, a.length, b, head, b.length);
  if (_beyond(a, b, head, tail)) {
    final start = width(a, 0, head);
    return [
      if (head + tail < a.length)
        Splice(start, width(a, head, a.length - tail), ''),
      if (head + tail < b.length)
        Splice(start, 0, b.sublist(head, b.length - tail).join()),
    ];
  }

  void conquer(int a0, int a1, int b0, int b1) {
    final head = _prefix(a, a0, a1, b, b0, b1);
    at += width(a, a0, a0 + head);
    a0 += head;
    b0 += head;
    final tail = _suffix(a, a0, a1, b, b0, b1);
    a1 -= tail;
    b1 -= tail;
    final middle = a0 == a1 || b0 == b1 ? null : _middle(a, a0, a1, b, b0, b1);
    if (middle != null) {
      conquer(a0, middle.$1, b0, middle.$2);
      conquer(middle.$1, a1, middle.$2, b1);
    } else {
      if (a0 < a1) out.add(Splice(at, width(a, a0, a1), ''));
      if (b0 < b1) {
        final insert = b.sublist(b0, b1).join();
        out.add(Splice(at, 0, insert));
        at += insert.length;
      }
    }
    at += width(a, a1, a1 + tail);
  }

  conquer(0, a.length, 0, b.length);
  return out;
}

int _prefix(List<String> a, int a0, int a1, List<String> b, int b0, int b1) {
  var n = 0;
  while (a0 + n < a1 && b0 + n < b1 && a[a0 + n] == b[b0 + n]) {
    n++;
  }
  draftWork += n + 1;
  return n;
}

int _suffix(List<String> a, int a0, int a1, List<String> b, int b0, int b1) {
  var n = 0;
  while (a1 - n > a0 && b1 - n > b0 && a[a1 - 1 - n] == b[b1 - 1 - n]) {
    n++;
  }
  draftWork += n + 1;
  return n;
}

/// Where the middle snake of a shortest edit script from `a[a0..a1)` to
/// `b[b0..b1)` starts, searching from both ends at once.
(int, int)? _middle(
  List<String> a,
  int a0,
  int a1,
  List<String> b,
  int b0,
  int b1,
) {
  final n = a1 - a0, m = b1 - b0;
  final delta = n - m;
  final most = (n + m + 1) ~/ 2 + 1;
  // The furthest x reached on each diagonal k, kept at k + most + 1.
  final forward = List.filled(2 * most + 3, 0);
  final backward = List.filled(2 * most + 3, 0);
  int next(List<int> v, int k, int d) {
    final below = v[k - 1 + most + 1], above = v[k + 1 + most + 1];
    return k == -d || (k != d && below < above) ? above : below + 1;
  }

  for (var d = 0; d < most; d++) {
    for (var k = d; k >= -d; k -= 2) {
      var x = next(forward, k, d);
      final y = x - k;
      final start = (a0 + x, b0 + y);
      if (x < n && y >= 0 && y < m) x += _prefix(a, a0 + x, a1, b, b0 + y, b1);
      forward[k + most + 1] = x;
      if (delta.isOdd &&
          (k - delta).abs() <= d - 1 &&
          x + backward[delta - k + most + 1] >= n) {
        return start;
      }
    }
    for (var k = d; k >= -d; k -= 2) {
      var x = next(backward, k, d);
      var y = x - k;
      if (x < n && y >= 0 && y < m) {
        final advance = _suffix(a, a0, a1 - x, b, b0, b1 - y);
        x += advance;
        y += advance;
      }
      backward[k + most + 1] = x;
      if (delta.isEven &&
          (k - delta).abs() <= d &&
          x + forward[delta - k + most + 1] >= n) {
        return (a1 - x, b1 - y);
      }
    }
  }
  return null;
}
