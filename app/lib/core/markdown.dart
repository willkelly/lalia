// Markdown as a shared document shows it.  Pure functions over UTF-16
// code units of the source text: every block and span says which units
// it is, nothing is left out and nothing is said twice, so the source
// can always be put back together and an edit made in the readable view
// is an ordinary splice of the source.

import 'links.dart';
import 'notes.dart';

/// The units of the source from [start] up to [end].
typedef Range = ({int start, int end});

/// One piece of a document.  The blocks of a source are in order, touch
/// and cover it all; each holds its own line endings.
sealed class Block {
  const Block(this.start, this.end);

  final int start;
  final int end;
}

/// `# Title`: [level] is the number of hashes, one to six.
final class Heading extends Block {
  const Heading(super.start, super.end, this.level, this.text);

  final int level;
  final Range text;
}

/// Lines of text that are nothing else.
final class Paragraph extends Block {
  const Paragraph(super.start, super.end, this.text);

  final Range text;
}

/// One line of a list.  [depth] counts the items it is nested under.
sealed class Item extends Block {
  const Item(super.start, super.end, this.depth, this.text);

  final int depth;
  final Range text;
}

/// `- text`, `* text` or `+ text`.
final class BulletItem extends Item {
  const BulletItem(super.start, super.end, super.depth, super.text);
}

/// `1. text` or `1) text`.
final class OrderedItem extends Item {
  const OrderedItem(
    super.start,
    super.end,
    super.depth,
    super.text,
    this.number,
  );

  final int number;
}

/// `- [ ] text` or `- [x] text`.  [mark] is where the unit between the
/// brackets is.
final class CheckItem extends Item {
  const CheckItem(
    super.start,
    super.end,
    super.depth,
    super.text, {
    required this.checked,
    required this.mark,
  });

  final bool checked;
  final int mark;
}

/// A pipe table.  Each row has the cells its line has, which may be
/// more or fewer than [header].
final class TableBlock extends Block {
  const TableBlock(super.start, super.end, this.header, this.rows);

  final List<Range> header;
  final List<List<Range>> rows;
}

/// Lines between fences.  [info] is what follows the opening fence and
/// [text] is the lines inside, line endings and all.
final class CodeBlock extends Block {
  const CodeBlock(super.start, super.end, this.info, this.text);

  final Range info;
  final Range text;
}

/// `> text`, one line of it.
final class Quote extends Block {
  const Quote(super.start, super.end, this.text);

  final Range text;
}

/// `---`, `***` or `___`.
final class Rule extends Block {
  const Rule(super.start, super.end);
}

/// Lines with nothing on them.
final class Blank extends Block {
  const Blank(super.start, super.end);
}

/// One piece of a run of text.  The spans of a range are in order,
/// touch and cover it all.
sealed class Span {
  const Span(this.start, this.end);

  final int start;
  final int end;
}

/// Text as written.
final class Plain extends Span {
  const Plain(super.start, super.end);
}

/// A backslash and the punctuation it makes plain: only the second unit
/// is shown.
final class Escape extends Span {
  const Escape(super.start, super.end);
}

/// `**strong**` or `__strong__`.  [children] cover what is between the
/// markers.
final class Strong extends Span {
  const Strong(super.start, super.end, this.children);

  final List<Span> children;
}

/// `*emphasis*` or `_emphasis_`.
final class Emphasis extends Span {
  const Emphasis(super.start, super.end, this.children);

  final List<Span> children;
}

/// `` `code` ``: [text] is what is between the backticks.
final class Code extends Span {
  const Code(super.start, super.end, this.text);

  final Range text;
}

/// `[label](address)`.  [children] cover the label.
sealed class Link extends Span {
  const Link(super.start, super.end, this.children);

  final List<Span> children;
}

/// A link to a web page.
final class WebLink extends Link {
  const WebLink(super.start, super.end, super.children, this.uri);

  final Uri uri;
}

/// A link to another document, written `lalia:doc/<id>` with the id
/// percent-encoded.
final class DocLink extends Link {
  const DocLink(super.start, super.end, super.children, this.doc);

  final String doc;
}

const _space = 0x20;
const _tab = 0x09;

bool _white(int unit) => unit == _space || unit == _tab;

/// [start] to [end] without the spaces and tabs at either edge.
Range _trim(String s, int start, int end) {
  while (start < end && _white(s.codeUnitAt(start))) {
    start++;
  }
  while (end > start && _white(s.codeUnitAt(end - 1))) {
    end--;
  }
  return (start: start, end: end);
}

/// A line: its text is [start] to [end] and the next line is at [next].
typedef _Line = ({int start, int end, int next});

List<_Line> _lines(String s) {
  final lines = <_Line>[];
  var start = 0;
  while (start < s.length) {
    final feed = s.indexOf('\n', start);
    final next = feed < 0 ? s.length : feed + 1;
    final end = feed < 0
        ? next
        : feed > start && s.codeUnitAt(feed - 1) == 0x0D
        ? feed - 1
        : feed;
    lines.add((start: start, end: end, next: next));
    start = next;
  }
  return lines;
}

final _heading = RegExp(r' {0,3}(#{1,6})(?=[ \t]|$)');
final _quote = RegExp(r' {0,3}> ?');
final _fence = RegExp(r' {0,3}(`{3,}|~{3,})');
final _item = RegExp(r'([ \t]*)(?:[-*+]|(\d{1,9})[.)])(?=[ \t]|$)');
final _check = RegExp(r'[ \t]+\[[ xX]\](?=[ \t]|$)');
final _delimiter = RegExp(r'^:?-+:?$');

bool _blank(String s, _Line line) =>
    _trim(s, line.start, line.end).start == line.end;

/// Three or more of one of `-`, `*` and `_`, and nothing else but space.
bool _rule(String text) {
  final marks = text.replaceAll(RegExp(r'[ \t]'), '');
  return marks.length >= 3 &&
      '-*_'.contains(marks[0]) &&
      marks == marks[0] * marks.length &&
      !text.startsWith(RegExp(r'\t| {4}'));
}

/// What [line] is if it is a block by itself.  [nest] holds how far the
/// list items above it are indented, and is brought up to date.
Block? _single(String s, _Line line, List<int> nest) {
  final text = s.substring(line.start, line.end);
  Range rest(int from) => _trim(s, line.start + from, line.end);

  final heading = _heading.matchAsPrefix(text);
  if (heading != null) {
    var title = rest(heading.end);
    // Hashes that close the heading are not part of it.
    var end = title.end;
    while (end > title.start && s[end - 1] == '#') {
      end--;
    }
    if (end == title.start || _white(s.codeUnitAt(end - 1))) {
      title = _trim(s, title.start, end);
    }
    return Heading(line.start, line.next, heading[1]!.length, title);
  }
  if (_rule(text)) return Rule(line.start, line.next);
  final quote = _quote.matchAsPrefix(text);
  if (quote != null) return Quote(line.start, line.next, rest(quote.end));
  final item = _item.matchAsPrefix(text);
  if (item == null) return null;

  var indent = 0;
  for (final unit in item[1]!.codeUnits) {
    indent = unit == _tab ? indent + 4 - indent % 4 : indent + 1;
  }
  while (nest.isNotEmpty && nest.last >= indent) {
    nest.removeLast();
  }
  final depth = nest.length;
  nest.add(indent);

  final number = item[2];
  if (number != null) {
    return OrderedItem(
      line.start,
      line.next,
      depth,
      rest(item.end),
      int.parse(number),
    );
  }
  final check = _check.matchAsPrefix(text, item.end);
  if (check == null) {
    return BulletItem(line.start, line.next, depth, rest(item.end));
  }
  final mark = line.start + check.end - 2;
  return CheckItem(
    line.start,
    line.next,
    depth,
    rest(check.end),
    checked: s[mark] != ' ',
    mark: mark,
  );
}

/// The fence [line] opens: its character, how many, and what follows.
({String mark, int length, Range info})? _opens(String s, _Line line) {
  final match = _fence.matchAsPrefix(s.substring(line.start, line.end));
  if (match == null) return null;
  final run = match[1]!;
  final info = _trim(s, line.start + match.end, line.end);
  if (run[0] == '`' && s.substring(info.start, info.end).contains('`')) {
    return null;
  }
  return (mark: run[0], length: run.length, info: info);
}

/// Whether [line] is text: not blank and not the start of anything else.
bool _text(String s, _Line line) =>
    !_blank(s, line) && _single(s, line, []) == null && _opens(s, line) == null;

/// The cells of [line] if it is a row of a table: text with a pipe.
List<Range>? _row(String s, _Line line) {
  var (:start, :end) = _trim(s, line.start, line.end);
  if (!s.substring(start, end).contains('|') || !_text(s, line)) return null;
  if (s[start] == '|') start++;
  final cells = <Range>[];
  var from = start;
  for (var i = start; i < end; i++) {
    final unit = s[i];
    if (unit == r'\') {
      i++;
    } else if (unit == '|') {
      cells.add(_trim(s, from, i));
      from = i + 1;
    }
  }
  if (from < end) cells.add(_trim(s, from, end));
  return cells;
}

/// The header of the table that starts at line [i], if one does: a row
/// and under it a row of as many cells, each of dashes.
List<Range>? _table(String s, List<_Line> lines, int i) {
  if (i + 1 >= lines.length) return null;
  final header = _row(s, lines[i]);
  final under = _row(s, lines[i + 1]);
  if (header == null ||
      under == null ||
      header.isEmpty ||
      header.length != under.length ||
      !under.every((c) => _delimiter.hasMatch(s.substring(c.start, c.end)))) {
    return null;
  }
  return header;
}

/// The blocks of [source].  Any text has them: what is not recognised
/// is a paragraph.
List<Block> blocks(String source) {
  final lines = _lines(source);
  final out = <Block>[];
  final nest = <int>[];
  var i = 0;
  while (i < lines.length) {
    final line = lines[i];
    var j = i + 1;
    int end() => lines[j - 1].next;
    Block block;
    if (_blank(source, line)) {
      while (j < lines.length && _blank(source, lines[j])) {
        j++;
      }
      block = Blank(line.start, end());
    } else if (_single(source, line, nest) case final single?) {
      block = single;
    } else if (_opens(source, line) case final fence?) {
      bool closes(_Line l) {
        final close = _opens(source, l);
        return close != null &&
            close.mark == fence.mark &&
            close.length >= fence.length &&
            close.info.start == close.info.end;
      }

      while (j < lines.length && !closes(lines[j])) {
        j++;
      }
      final inside = (
        start: line.next,
        end: j < lines.length ? lines[j].start : source.length,
      );
      if (j < lines.length) j++;
      block = CodeBlock(line.start, end(), fence.info, inside);
    } else if (_table(source, lines, i) case final header?) {
      final rows = <List<Range>>[];
      j++;
      while (j < lines.length) {
        final row = _row(source, lines[j]);
        if (row == null) break;
        rows.add(row);
        j++;
      }
      block = TableBlock(line.start, end(), header, rows);
    } else {
      while (j < lines.length &&
          _text(source, lines[j]) &&
          _table(source, lines, j) == null) {
        j++;
      }
      block = Paragraph(
        line.start,
        end(),
        _trim(source, line.start, lines[j - 1].end),
      );
    }
    // A blank line does not end a list; anything else does.
    if (block is! Item && block is! Blank) nest.clear();
    out.add(block);
    i = j;
  }
  return out;
}

/// The splice of [source] that ticks or unticks [item].
Splice toggle(String source, CheckItem item) =>
    Splice(item.mark, 1, source[item.mark] == ' ' ? 'x' : ' ');

/// The document a link to `lalia:doc/<id>` names.
final _doc = RegExp(r'^lalia:doc/((?:[A-Za-z0-9._~-]|%[0-9A-Fa-f]{2})+)$');

String? _docId(String address) {
  final match = _doc.firstMatch(address);
  if (match == null) return null;
  try {
    return Uri.decodeComponent(match[1]!);
  } on FormatException {
    return null;
  }
}

/// Markers nest no deeper than this; further in, text is plain.
const _deepest = 16;

/// No address is longer than this.
const _longest = 2048;

const _backslash = 0x5C;
const _tick = 0x60;
const _star = 0x2A;
const _under = 0x5F;
const _bracket = 0x5B;
const _closing = 0x5D;
const _round = 0x28;
const _rounded = 0x29;

bool _word(int unit) =>
    (unit >= 0x30 && unit <= 0x39) ||
    (unit >= 0x41 && unit <= 0x5A) ||
    (unit >= 0x61 && unit <= 0x7A) ||
    unit > 0x7F;

/// The spans of [source] from [start] to [end].  A marker with no
/// partner is plain text.
List<Span> spans(String source, int start, int end) =>
    _spans(source, start, end, 0);

List<Span> _spans(String s, int start, int end, int depth) {
  // Searches that found nothing; a later one for the same would not either.
  final none = <(int, int)>{};

  bool white(int i) => i < start || i >= end || ' \t\r\n'.contains(s[i]);
  bool word(int i) => i >= start && i < end && _word(s.codeUnitAt(i));
  int run(int i) {
    final unit = s.codeUnitAt(i);
    var j = i + 1;
    while (j < end && s.codeUnitAt(j) == unit) {
      j++;
    }
    return j;
  }

  /// Where the [length] units that close what as many of [mark] opened
  /// start, looking from [from]; -1 if nowhere.
  int closer(int mark, int length, int from) {
    if (none.contains((mark, length))) return -1;
    for (var a = from; a < end; a++) {
      final unit = s.codeUnitAt(a);
      if (unit == _backslash && mark != _tick) a++;
      if (unit != mark) continue;
      final b = run(a);
      final fits = switch (mark) {
        _tick => b - a == length,
        _star || _under =>
          b - a >= length &&
              (length == 2 || (b - a).isOdd) &&
              !white(a - 1) &&
              !(mark == _under && word(b)),
        _ => true,
      };
      if (fits) return b - length;
      a = b - 1;
    }
    none.add((mark, length));
    return -1;
  }

  /// The link whose label opens at [i], if there is one.
  Link? link(int i) {
    final label = closer(_closing, 1, i + 1);
    if (label < 0 || label + 1 >= end || s.codeUnitAt(label + 1) != _round) {
      return null;
    }
    var open = 1;
    var close = label + 2;
    for (; close < end && close - label < _longest; close++) {
      final unit = s.codeUnitAt(close);
      if (unit == _round) open++;
      if (unit == _rounded && --open == 0) break;
    }
    if (close >= end || open != 0) return null;
    final address = s.substring(label + 2, close);
    List<Span> children() => _spans(s, i + 1, label, depth + 1);
    final uri = webAddress(address);
    if (uri != null) return WebLink(i, close + 1, children(), uri);
    final doc = _docId(address);
    if (doc != null) return DocLink(i, close + 1, children(), doc);
    return null;
  }

  /// The span that starts at [i], if a marker there has its partner.
  Span? marked(int i) {
    final unit = s.codeUnitAt(i);
    if (unit == _backslash) {
      final escapes =
          i + 1 < end &&
          r"""!"#$%&'()*+,-./:;<=>?@[\]^_`{|}~""".contains(s[i + 1]);
      return escapes ? Escape(i, i + 2) : null;
    }
    if (unit == _tick) {
      final open = run(i);
      final close = closer(_tick, open - i, open);
      return close < 0
          ? null
          : Code(i, close + open - i, (start: open, end: close));
    }
    if (depth >= _deepest) return null;
    if (unit == _bracket) return link(i);
    if (unit != _star && unit != _under) return null;
    final open = run(i);
    if (white(open) || (unit == _under && word(i - 1))) return null;
    final length = open - i > 1 ? 2 : 1;
    final close = closer(unit, length, open);
    if (close < 0) return null;
    final children = _spans(s, i + length, close, depth + 1);
    return length == 2
        ? Strong(i, close + 2, children)
        : Emphasis(i, close + 1, children);
  }

  final out = <Span>[];
  var plain = start;
  var i = start;
  while (i < end) {
    final span = marked(i);
    if (span == null) {
      // A run of backticks opens as a whole or not at all.  A run of
      // stars or underscores that opens nothing at its start opens
      // nothing from its middle either; only its last marker may still
      // open on its own, as in `**a*`.
      final unit = s.codeUnitAt(i);
      if (unit == _tick) {
        i = run(i);
      } else if (unit == _star || unit == _under) {
        final past = run(i);
        i = past - i > 1 ? past - 1 : i + 1;
      } else {
        i++;
      }
      continue;
    }
    if (plain < i) out.add(Plain(plain, i));
    out.add(span);
    i = plain = span.end;
  }
  if (plain < end) out.add(Plain(plain, end));
  return out;
}
