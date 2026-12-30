part 'markdown.dart';

/// All offsets are UTF-16 boundaries in the original message.
typedef SourceRange = ({int start, int end});
typedef Spoiler = SourceRange;

const spoilerMark = '||';

final _bars = RegExp(r'\|{2,}|^\||\|$');

/// A pasted label cannot make a mark, even beside another label.
String copiedLabel(String label) => label
    .replaceAll('`', 'ˋ')
    .replaceAllMapped(_bars, (run) => '∣' * (run.end - run.start));

class Code {
  Code._(String text, Match left, Match right)
    : start = left.start,
      end = right.end,
      afterMark = left.end,
      beforeMark = right.start {
    var first = afterMark;
    var last = beforeMark;
    if (block) {
      first = _firstLine.matchAsPrefix(text, first)?.end ?? first;
      if (last > first && text[last - 1] == '\n') last--;
      if (last > first && text[last - 1] == '\r') last--;
    }
    from = first;
    to = last;
  }

  /// Including both marks.
  final int start, end, afterMark, beforeMark;
  bool get block => afterMark - start >= 3;

  /// The part to display or copy, without the marks or a language word.
  late final int from, to;

  /// Only the word already consumed with the opening line break.
  String language(String text) => text.substring(afterMark, from).trimRight();
}

final _ticks = RegExp(r'`+|[\r\n]');
final _firstLine = RegExp(r'[a-zA-Z0-9_+.#-]*(?:\r\n?|\n)');

/// Match runs in advance. A run with no partner stays ordinary text and
/// cannot swallow a later pair. The stack keeps the next fence at least as
/// long as this one. Each run goes on and comes off at most once.
Iterable<(Match, Match?)> _marks(String text, {bool escapes = true}) sync* {
  if (!text.contains('`')) return;
  final runs = _ticks.allMatches(text).toList();
  final closing = List<int>.filled(runs.length, -1);
  final line = [-1, -1, -1];
  final fences = <int>[];
  int width(int i) => runs[i].end - runs[i].start;
  for (var i = runs.length - 1; i >= 0; i--) {
    if (text[runs[i].start] != '`') {
      line[1] = line[2] = -1;
      continue;
    }
    final n = width(i);
    if (n < 3) {
      closing[i] = line[n];
      line[n] = i;
    } else {
      while (fences.isNotEmpty && width(fences.last) < n) {
        fences.removeLast();
      }
      if (fences.isNotEmpty) closing[i] = fences.last;
      fences.add(i);
    }
  }
  for (var i = 0; i < runs.length; i++) {
    // Backslashes inside code are always literal, including just before
    // its closing mark. Only an opening mark can be escaped.
    if (escapes && _slashes(text, runs[i].start).isOdd) continue;
    final j = closing[i];
    if (j < 0) {
      if (width(i) >= 3) yield (runs[i], null);
      continue;
    }
    yield (runs[i], runs[j]);
    i = j;
  }
}

int _slashes(String text, int end) {
  var at = end;
  while (at > 0 && text[at - 1] == r'\') {
    at--;
  }
  return end - at;
}

Iterable<Code> codeRanges(String text) => _codes(text, escapes: true);

Iterable<Code> _codes(String text, {required bool escapes}) sync* {
  for (final (left, right) in _marks(text, escapes: escapes)) {
    if (right != null) yield Code._(text, left, right);
  }
}

/// Only for deciding whom to call. Keep positions in the composer, even
/// after an emoji. The signed message itself always contains [text].
String outsideCode(String text) {
  var at = 0;
  final result = StringBuffer();
  for (final code in codeRanges(text)) {
    result
      ..write(text.substring(at, code.afterMark))
      ..write(' ' * (code.beforeMark - code.afterMark));
    at = code.beforeMark;
  }
  if (at == 0) return text;
  return (result..write(text.substring(at))).toString();
}

/// Enter inside a block makes a new line, even before the closing mark
/// has been typed. A fence inside inline code is just backquotes.
bool insideFence(String text, int caret) {
  if (caret < 3 || caret > text.length || !text.contains('```')) return false;
  for (final (left, right) in _marks(text)) {
    if (left.end > caret) break;
    if (left.end - left.start >= 3 && (right == null || caret < right.end)) {
      return true;
    }
  }
  return false;
}

/// A closing mark outside code takes precedence. If there is none, close
/// at the first pair of bars inside code: opening code after a spoiler
/// must never uncover its secret. A quote also hides an unfinished tail.
Iterable<Spoiler> _pairs(String text, Iterable<Code> codes, bool open) sync* {
  if (!text.contains(spoilerMark)) return;
  final code = codes.iterator;
  var more = code.moveNext();
  int? start;
  int? fallback;
  for (final mark in spoilerMark.allMatches(text)) {
    final at = mark.start;
    while (more && code.current.end <= at) {
      more = code.moveNext();
    }
    if (more && at >= code.current.start) {
      if (start != null) fallback ??= mark.end;
      continue;
    }
    if (start == null ||
        text.substring(start + spoilerMark.length, at).trim().isEmpty) {
      start = at;
    } else {
      yield (start: start, end: mark.end);
      start = null;
      fallback = null;
    }
  }
  if (start == null) return;
  if (fallback != null) {
    yield (start: start, end: fallback);
  } else if (open &&
      text.substring(start + spoilerMark.length).trim().isNotEmpty) {
    yield (start: start, end: text.length);
  }
}

/// Escaping an opening backquote can change the partner of a later one.
/// Cover the union: no secret from before escapes may become visible.
Iterable<Spoiler> _spoilers(String text, Iterable<Code> codes, bool open) {
  final current = _pairs(text, codes, open);
  if (!text.contains(r'\`') || !text.contains(spoilerMark)) return current;
  return _union(current, _pairs(text, _codes(text, escapes: false), open));
}

Iterable<SourceRange> _union(
  Iterable<SourceRange> a,
  Iterable<SourceRange> b,
) sync* {
  final left = a.iterator, right = b.iterator;
  var l = left.moveNext(), r = right.moveNext();
  SourceRange? last;
  while (l || r) {
    final SourceRange next;
    if (!r || l && left.current.start <= right.current.start) {
      next = left.current;
      l = left.moveNext();
    } else {
      next = right.current;
      r = right.moveNext();
    }
    if (last == null || last.end <= next.start) {
      if (last != null) yield last;
      last = next;
    } else if (last.end < next.end) {
      last = (start: last.start, end: next.end);
    }
  }
  if (last != null) yield last;
}

Iterable<Spoiler> spoilers(String text, {bool open = false}) =>
    _spoilers(text, codeRanges(text), open);

/// A mixed copy with a spoiler must read the same way on paste. Take a
/// slice of the source, widening through marks at either end. In particular,
/// a spoiler can end inside code, and a cut can shorten an unmatched run
/// of backquotes into a matching one. Null means copy the displayed words.
String? spoilerCopy(
  String text,
  int start,
  int end,
  bool Function(int)? opened,
) {
  if (!text.contains(spoilerMark)) return null;
  final codes = codeRanges(text).toList();
  var from = start;
  var to = end;
  var mixed = false;
  for (final s in _spoilers(text, codes, false)) {
    if (s.start >= end) break;
    if (s.end <= start) continue;
    if (opened?.call(s.start) == true) {
      if (start >= s.start + spoilerMark.length &&
          end <= s.end - spoilerMark.length) {
        return null;
      }
      // A closing pair of bars may itself be inside the selected code.
      if (start >= s.start &&
          codes.any((c) => start >= c.from && end <= c.to)) {
        return null;
      }
    }
    mixed = true;
    if (from > s.start) from = s.start;
    if (to < s.end) to = s.end;
  }
  if (!mixed) return null;
  Iterable<Spoiler> spans(Iterable<Code> source) =>
      source.map((c) => (start: c.start, end: c.end));
  var ranges = spans(codes);
  if (text.contains(r'\`')) {
    ranges = _union(ranges, spans(_codes(text, escapes: false)));
  }
  for (final range in _union(ranges, _spoilers(text, codes, false))) {
    if (range.start >= to) break;
    if (range.end <= from) continue;
    if (from > range.start) from = range.start;
    if (to < range.end) to = range.end;
  }
  bool cut(int at) =>
      at > 0 && at < text.length && text[at - 1] == '`' && text[at] == '`';
  while (cut(from)) {
    from--;
  }
  if (text[from] == '`' || text[from] == r'\') from -= _slashes(text, from);
  while (cut(to)) {
    to++;
  }
  return text.substring(from, to);
}

/// A partition of the source. Code includes its two marks. A spoiler
/// that closes inside code can leave a visible suffix of that code.
typedef Piece = ({int start, int end, Code? code, bool hidden});

Iterable<Piece> markup(
  String text, {
  bool hideSpoilers = false,
  bool Function(int)? spoilerOpen,
}) sync* {
  final codes = codeRanges(text).toList();
  final hidden = _spoilers(
    text,
    codes,
    hideSpoilers,
  ).where((s) => hideSpoilers || spoilerOpen?.call(s.start) == false).iterator;
  var more = (hideSpoilers || spoilerOpen != null) && hidden.moveNext();
  var at = 0;
  var i = 0;
  while (at < text.length) {
    while (i < codes.length && codes[i].end <= at) {
      i++;
    }
    if (more && hidden.current.start == at) {
      final end = hidden.current.end;
      yield (start: at, end: end, code: null, hidden: true);
      at = end;
      more = hidden.moveNext();
      continue;
    }
    final next = i == codes.length ? null : codes[i];
    final code = next != null && next.start <= at ? next : null;
    var end = code?.end ?? next?.start ?? text.length;
    if (more && hidden.current.start < end) end = hidden.current.start;
    yield (start: at, end: end, code: code, hidden: false);
    at = end;
  }
}
