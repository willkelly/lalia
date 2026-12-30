part of 'pane.dart';

/// A margin is taken out before the spans are given to Flutter. The
/// number or bullet occupies one place, just like a link. A bar takes none.
class _Margin extends TextSpan {
  const _Margin(this.mark, this.sign);
  final MarkdownMark mark;
  final String sign;
}

Widget _prose(
  List<InlineSpan> spans,
  _LogEntry? entry,
  TextStyle style,
  Look look, {
  required ParagraphStyle? flow,
  required StrutStyle strut,
  required bool margins,
}) {
  final book = flow != null && (flow.straight || flow.hyphens);
  final previousBooks = entry?.books;
  entry?.books = null;
  Widget paragraph(List<InlineSpan> words, GlobalKey? key) {
    final span = TextSpan(children: words);
    final set =
        book &&
        entry != null &&
        words.any(
          (s) => s is TextSpan && s is! BookAtom && s.text!.contains(' '),
        );
    if (set) {
      final books = entry.books ??= [];
      final index = books.length;
      final cache = previousBooks != null && index < previousBooks.length
          ? previousBooks[index]
          : BookCache();
      books.add(cache);
      return BookText(
        span,
        cache: cache,
        key: key,
        flow: flow,
        strutStyle: strut,
        style: style,
      );
    }
    return Text.rich(span, key: key, strutStyle: strut, style: style);
  }

  final previous = entry?.paragraphs;
  if (!margins || entry == null) {
    entry?.paragraphs = null;
    return paragraph(spans, entry?.body);
  }
  // Only split messages that need different margins. Keep the original
  // line breaks in the common coordinate system used by the transcript.
  final places = entry.paragraphs = <({int start, GlobalKey key})>[];
  final children = <Widget>[];
  var words = <InlineSpan>[];
  var at = 0, start = 0;
  var rest = false;
  _Margin? margin;
  void finish() {
    final index = places.length;
    final key = previous != null && index < previous.length
        ? previous[index].key
        : GlobalKey();
    final prefix = margin;
    places.add((start: start, key: key));
    final body = paragraph(words, key);
    Widget line = body;
    if (prefix != null && prefix.mark.list) {
      line = LayoutBuilder(
        builder: (context, room) => m.Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            ConstrainedBox(
              constraints: BoxConstraints(maxWidth: room.maxWidth / 2),
              child: Text(
                prefix.mark.line == LineMark.bullet
                    ? '${prefix.mark.prefix}• '
                    : prefix.sign,
                key: entry.insets.putIfAbsent(prefix.mark.start, GlobalKey.new),
                style: style,
                strutStyle: strut,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
              ),
            ),
            Expanded(child: body),
          ],
        ),
      );
    }
    if (rest || prefix?.mark.line == LineMark.quote) {
      line = Container(
        decoration: BoxDecoration(
          border: Border(left: BorderSide(width: 3, color: look.soft)),
        ),
        padding: const EdgeInsets.only(left: 9),
        child: line,
      );
    }
    children.add(line);
    words = [];
    margin = null;
  }

  for (final span in spans) {
    if (span is _Margin) {
      margin = span;
      if (span.mark.line == LineMark.rest) rest = true;
      if (span.mark.list) {
        start = ++at;
      } else if (span.sign.isNotEmpty) {
        words.add(TextSpan(text: span.sign));
        at += span.sign.length;
      }
    } else if (span is TextSpan) {
      final text = span.text!;
      TextSpan section(int from, int to) => span is BookAtom
          ? BookAtom(text: text.substring(from, to), style: span.style)
          : TextSpan(text: text.substring(from, to), style: span.style);
      var from = 0;
      for (final split in _lineBreak.allMatches(text)) {
        if (split.start > from) {
          words.add(section(from, split.start));
        }
        finish();
        from = split.end;
        start = at + from;
      }
      if (from == 0) {
        words.add(span);
      } else if (from < text.length) {
        words.add(section(from, text.length));
      }
      at += text.length;
    } else {
      words.add(span);
      at++;
    }
  }
  finish();
  return Column(
    key: entry.body,
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: children,
  );
}

/// Paragraphs in order, with their places in the drawn message.
Iterable<(int, RenderParagraph)> _paragraphs(_LogEntry entry) sync* {
  if (entry.paragraphs case final places?) {
    for (final place in places) {
      if (_paragraph(place.key) case final text?) yield (place.start, text);
    }
  } else if (_paragraph(entry.body) case final text?) {
    yield (0, text);
  }
}

(int, RenderParagraph)? _atHeight(_LogEntry entry, Offset point) {
  (int, RenderParagraph)? last;
  for (final part in _paragraphs(entry)) {
    last = part;
    if (part.$2.globalToLocal(point).dy < part.$2.size.height) break;
  }
  return last;
}
