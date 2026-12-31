part of 'markup.dart';

enum MessageStyle { bold, italic, both, underline, strike }

enum LineMark { quote, rest, bullet, number }

/// The typed characters which change the drawing. Only a list keeps its
/// sign when reading the words of a message. A pair of style marks has
/// one opening and one closing edge; unpaired marks never reach the view.
class MarkdownMark {
  const MarkdownMark.link(int start, int end, {bool direction = false})
    : this._(start, end, link: true, linkDirection: direction);

  const MarkdownMark._(
    this.start,
    this.end, {
    this.line,
    this.prefix = '',
    this.style,
    this.close = false,
    this.link = false,
    this.linkDirection = false,
  });

  final int start, end;
  final MessageStyle? style;
  final bool close;
  final bool link, linkDirection;
  final LineMark? line;
  // Digits and any literal backslashes before a line mark.
  final String prefix;

  bool get list => line == LineMark.bullet || line == LineMark.number;

  String label(String text) =>
      list ? prefix + text.substring(end - 2, end) : prefix;
}

final _maybeMarkdown = RegExp(r'[*_~\\]|^(?:>{1,3}|-|\d+\.) ', multiLine: true);
final _marksInProse = RegExp(
  r'¯\\_\(ツ\)_/¯|^(?:\\*(?:>>>|>|-|\*)|\d+\\*\.) |'
  r'\\+|\*+|_+|~+|\r\n|[\r\n\u0085\u2028\u2029]',
  multiLine: true,
);
final _letterBefore = RegExp(r'(?<=[\p{L}\p{N}\p{M}])', unicode: true);
final _letterAfter = RegExp(r'[\p{L}\p{N}\p{M}]', unicode: true);
const _styles = {
  '*': MessageStyle.italic,
  '_': MessageStyle.italic,
  '**': MessageStyle.bold,
  '***': MessageStyle.both,
  '__': MessageStyle.underline,
  '~~': MessageStyle.strike,
};

/// Inside a link, sign or name no punctuation can begin or end a style.
/// At the very end of a possible link, the top style can close. This is
/// what distinguishes `*see https://a.example/x*` from `https://a.example/x*`.
Iterable<MarkdownMark> markdown(
  String text, {
  required Iterable<SourceRange> links,
  required Iterable<SourceRange> signs,
  Iterable<SourceRange> names = const [],
}) sync* {
  if (!_maybeMarkdown.hasMatch(text)) return;
  final codes = codeRanges(text).toList();
  final secrets = _spoilers(text, codes, false).toList();
  final barriers = <int>[
    for (final secret in secrets) ...[secret.start, secret.end],
  ];
  final blocks = [
    for (final c in codes)
      if (c.block) c.start,
  ];
  final skip = _union(
    _union(signs, names),
    codes.map((c) => (start: c.start, end: c.end)),
  ).iterator;
  final link = links.iterator;
  var linked = link.moveNext();
  var tail = -1;
  var skipping = skip.moveNext();
  var edge = 0, block = 0;
  final result = <MarkdownMark?>[];
  // At most one outstanding opener of each spelling. A crossed pair
  // invalidates the openers it crosses, leaving their signs in the text.
  final stack = <(String, int, int)>[];
  var escaped = -1;
  var lineStart = 0;
  var markedLine = false;
  for (final match in _marksInProse.allMatches(text)) {
    final start = match.start, end = match.end;
    while (skipping && skip.current.end <= start) {
      skipping = skip.moveNext();
    }
    if (skipping && skip.current.start < end) continue;
    while (edge < barriers.length && barriers[edge] <= start) {
      stack.clear();
      edge++;
    }
    while (block < blocks.length && blocks[block] <= start) {
      stack.clear();
      block++;
    }
    final mark = match[0]!;
    while (linked && link.current.end <= start) {
      linked = link.moveNext();
    }
    if (linked && link.current.start < end) {
      // Find the terminal runs just once per address. The first one
      // closing an open style leaves the rest to ordinary prose.
      if (tail < link.current.start) {
        tail = link.current.end;
        while (tail > link.current.start && '*_~'.contains(text[tail - 1])) {
          tail--;
        }
      }
      if (start < tail || stack.isEmpty || stack.last.$1 != mark) continue;
      linked = link.moveNext();
    }
    if (mark.startsWith('¯')) continue;
    if (mark.trim().isEmpty) {
      if (markedLine || text.substring(lineStart, start).trim().isEmpty) {
        stack.clear();
      } else {
        stack.removeWhere((opener) => opener.$2 < lineStart);
      }
      lineStart = end;
      markedLine = false;
      continue;
    }
    if (mark.endsWith(' ')) {
      final numbered = mark.endsWith('. ');
      final sign = numbered ? end - 2 : start;
      final slashes = numbered
          ? _slashes(text, sign)
          : mark.lastIndexOf(r'\') + 1;
      final first = numbered ? sign - slashes : start;
      if (slashes.isOdd) {
        result.add(MarkdownMark._(first, first + (slashes + 1) ~/ 2));
        continue;
      }
      stack.clear();
      final line = numbered
          ? LineMark.number
          : switch (mark.substring(slashes).trim()) {
              '>' => LineMark.quote,
              '>>>' => LineMark.rest,
              _ => LineMark.bullet,
            };
      markedLine = line != LineMark.rest;
      result.add(
        MarkdownMark._(
          start,
          end,
          line: line,
          prefix: text.substring(start, first + slashes ~/ 2),
        ),
      );
      continue;
    }
    if (mark.startsWith(r'\')) {
      if (end == text.length || !'*_~`'.contains(text[end])) continue;
      result.add(MarkdownMark._(start, start + (mark.length + 1) ~/ 2));
      if (mark.length.isOdd) escaped = end;
      continue;
    }
    final style = _styles[mark];
    if (start == escaped || style == null) continue;
    final underscore = mark.startsWith('_');
    final canClose =
        start > 0 &&
        text[start - 1].trim().isNotEmpty &&
        (!underscore || _letterAfter.matchAsPrefix(text, end) == null);
    final i = stack.indexWhere((item) => item.$1 == mark);
    if (canClose && i >= 0) {
      final (_, from, index) = stack[i];
      if (i == stack.length - 1) {
        result[index] = MarkdownMark._(from, from + mark.length, style: style);
        result.add(MarkdownMark._(start, end, style: style, close: true));
      }
      stack.length = i;
    } else if (end < text.length &&
        text[end].trim().isNotEmpty &&
        (!underscore || _letterBefore.matchAsPrefix(text, start) == null)) {
      if (i >= 0) stack.length = i;
      stack.add((mark, start, result.length));
      result.add(null);
    }
  }
  yield* result.nonNulls;
}
