import 'dart:math';

import 'package:flutter/foundation.dart' show listEquals;
import 'package:flutter/rendering.dart';
import 'package:flutter/widgets.dart';

import '../core/book_lines.dart';
import '../core/english_hyphens.dart';
import 'theme.dart';

/// A signed name or code in the line. Its spaces are part of the text.
class BookAtom extends TextSpan {
  const BookAtom({required super.text, super.style, super.semanticsLabel});
}

/// Use the ordinary paragraph's offsets (one per widget, tabs already
/// expanded) on the way to and from the transcript's typed places.
/// A newline for a space takes its place. Only "-\n" adds two places.
class BookPlaces {
  BookPlaces(this.plain, this.splits);
  final String plain;
  final List<int> splits;

  int drawn(int at, {bool after = false}) {
    var offset = at;
    for (final split in splits) {
      if (split > at || split == at && !after) break;
      offset += 2;
    }
    return offset;
  }

  int original(int at) {
    for (final split in splits) {
      if (split >= at) break;
      if (at <= split + 2) return split;
      at -= 2;
    }
    return at;
  }

  TextRange word(int glyph) {
    final at = original(glyph);
    final painter = TextPainter(
      text: TextSpan(text: plain),
      textDirection: TextDirection.ltr,
    )..layout();
    try {
      return painter.getWordBoundary(TextPosition(offset: at));
    } finally {
      painter.dispose();
    }
  }
}

/// The widget's text is always the unbroken reading. The render object
/// sets the lines after laying out any links and spoiler buttons.
class BookText extends Text {
  const BookText(
    super.textSpan, {
    required this.flow,
    this.cache,
    required super.style,
    required super.strutStyle,
    super.key,
  }) : super.rich();

  final ParagraphStyle flow;
  final BookCache? cache;

  @override
  Widget build(BuildContext context) {
    final defaults = DefaultTextStyle.of(context);
    var face = defaults.style.merge(style);
    if (MediaQuery.boldTextOf(context)) {
      face = face.merge(const TextStyle(fontWeight: FontWeight.bold));
    }
    final words = textSpan;
    if (words is! TextSpan || Directionality.of(context) != TextDirection.ltr) {
      return super.build(context);
    }
    return _Book(
      flow,
      cache,
      text: TextSpan(style: face, children: words.children),
      textScaler: MediaQuery.textScalerOf(context),
      strutStyle: strutStyle,
      locale: Localizations.maybeLocaleOf(context),
      textHeightBehavior: defaults.textHeightBehavior,
    );
  }
}

class _Book extends RichText {
  _Book(
    this.flow,
    this.cache, {
    required TextSpan text,
    required super.strutStyle,
    required super.locale,
    required super.textScaler,
    required super.textHeightBehavior,
  }) : super(text: text, textDirection: TextDirection.ltr);

  final ParagraphStyle flow;
  final BookCache? cache;

  @override
  BookParagraph createRenderObject(BuildContext context) =>
      BookParagraph._(this);

  @override
  void updateRenderObject(BuildContext context, BookParagraph renderObject) {
    renderObject._update(this);
  }
}

enum BookLayout { ordinary, straight, ragged, extraBreak }

/// The last setting of a paragraph, kept with its row across lazy disposal.
/// Keep only text and measurements. A link or spoiler's widget and callbacks
/// must always come from the current row.
class BookCache {
  (
    double,
    ParagraphStyle,
    TextStyle?,
    TextScaler,
    StrutStyle?,
    Locale?,
    TextHeightBehavior?,
  )?
  _key;
  List<PlaceholderDimensions>? _insets;
  List<TextSpan?>? _source;
  late List<TextSpan?> _lines;
  BookPlaces? _places;
  late BookLayout _kind;

  static List<TextSpan?> _text(TextSpan span) => [
    for (final child in span.children!) child is TextSpan ? child : null,
  ];

  TextSpan _layout(
    BookParagraph p,
    TextSpan source,
    double width,
    List<PlaceholderDimensions> insets,
  ) {
    final key = (
      width,
      p._book.flow,
      source.style,
      p.textScaler,
      p.strutStyle,
      p.locale,
      p.textHeightBehavior,
    );
    final words = _text(source);
    if (key == _key &&
        listEquals(_insets, insets) &&
        listEquals(_source, words)) {
      p.places = _places;
      p.layoutKind = _kind;
      if (_places == null) return source;
      final widgets = source.children!.whereType<WidgetSpan>().toList();
      var i = 0;
      return TextSpan(
        style: source.style,
        children: [for (final line in _lines) line ?? widgets[i++]],
      );
    }
    final lines = p._lines(source, width, insets);
    _key = key;
    _source = words;
    _insets = insets;
    _lines = identical(source, lines) ? words : _text(lines);
    _places = p.places;
    _kind = p.layoutKind;
    return lines;
  }
}

class BookParagraph extends RenderParagraph {
  BookParagraph._(_Book book)
    : _book = book,
      super(
        book.text,
        textDirection: TextDirection.ltr,
        textScaler: book.textScaler,
        strutStyle: book.strutStyle,
        locale: book.locale,
        textHeightBehavior: book.textHeightBehavior,
      );

  _Book _book;
  BookPlaces? places;
  BookLayout layoutKind = BookLayout.ordinary;
  double? _width;
  List<PlaceholderDimensions>? _insets;

  void _update(_Book book) {
    if (book.flow == _book.flow &&
        book.cache == _book.cache &&
        book.text == _book.text &&
        book.textScaler == textScaler &&
        book.strutStyle == strutStyle &&
        book.locale == locale &&
        book.textHeightBehavior == textHeightBehavior) {
      return;
    }
    _book = book;
    _width = null;
    text = book.text;
    textScaler = book.textScaler;
    strutStyle = book.strutStyle;
    locale = book.locale;
    textHeightBehavior = book.textHeightBehavior;
    markNeedsLayout();
  }

  @override
  void systemFontsDidChange() {
    _width = null;
    _book.cache?._key = null;
    super.systemFontsDidChange();
  }

  @override
  void performLayout() {
    final width = constraints.maxWidth;
    final insets = layoutInlineChildren(
      width,
      ChildLayoutHelper.layoutChild,
      ChildLayoutHelper.getBaseline,
    );
    if (_width != width || !listEquals(_insets, insets)) {
      _insets = insets;
      _width = width;
      places = null;
      layoutKind = BookLayout.ordinary;
      final source = _book.text;
      final lines = source is TextSpan
          ? _book.cache?._layout(this, source, width, insets) ??
                _lines(source, width, insets)
          : source;
      // The new inline children depend on the width of the widgets. Install
      // them synchronously, before RenderParagraph lays out the text.
      if (text != lines) {
        invokeLayoutCallback<BoxConstraints>((_) => text = lines);
      }
    }
    super.performLayout();
  }

  TextPainter _measure(InlineSpan span) => TextPainter(
    text: span,
    textDirection: textDirection,
    textScaler: textScaler,
    strutStyle: strutStyle,
    locale: locale,
    textHeightBehavior: textHeightBehavior,
  );

  // Keep the paragraph's widgets, typed breaks and one coordinate system
  // even when some lines need ordinary wrapping.
  TextSpan _lines(
    TextSpan source,
    double width,
    List<PlaceholderDimensions> insets,
  ) {
    if (!width.isFinite || width <= 0) return source;
    final plain = source.toPlainText(includeSemanticsLabels: false);
    if (plain.length > 4096) return source;
    final splits = <int>[];
    final lines = <InlineSpan>[];
    final dimensions = <PlaceholderDimensions>[];
    final words = <InlineSpan>[];
    var index = 0, start = 0;
    void finish(int end) {
      final line = plain.substring(start, end);
      final result = line.contains(' ') && !_ordinary.hasMatch(line)
          ? _set(
              TextSpan(style: source.style, children: words),
              line,
              width,
              dimensions,
              splits,
              start,
            )
          : null;
      lines.addAll(result?.children ?? words);
      words.clear();
      dimensions.clear();
    }

    var at = 0;
    for (final span in source.children!) {
      if (span is! TextSpan) {
        dimensions.add(insets[index++]);
        words.add(span);
        at++;
        continue;
      }
      final value = span.text!;
      var from = 0;
      for (final match in _breaks.allMatches(value)) {
        if (span is BookAtom) return source;
        if (from < match.start) {
          words.add(
            TextSpan(
              text: value.substring(from, match.start),
              style: span.style,
            ),
          );
        }
        finish(at + match.start);
        lines.add(TextSpan(text: match[0], style: span.style));
        from = match.end;
        start = at + from;
      }
      if (from == 0) {
        words.add(span);
      } else if (from < value.length) {
        words.add(TextSpan(text: value.substring(from), style: span.style));
      }
      at += value.length;
    }
    finish(plain.length);
    if (layoutKind == BookLayout.ordinary) return source;
    places = BookPlaces(plain, splits);
    return TextSpan(style: source.style, children: lines);
  }

  TextSpan? _set(
    TextSpan source,
    String plain,
    double width,
    List<PlaceholderDimensions> insets,
    List<int> splits,
    int start,
  ) {
    final natural = _measure(source)..setPlaceholderDimensions(insets);
    try {
      natural.layout();
      if (natural.width <= width) return null;
      final typeset = _Setting(source, plain, natural, _measure);
      final plan = typeset.plan(width, _book.flow);
      // With both switches off, leave line breaking entirely to Flutter.
      if (plan == null || plan.ragged && !_book.flow.hyphens) return null;
      final result = typeset.draw(plan);
      // Check the same shaped spans at the actual constraint. A fallback
      // face or a ligature cut by a hyphen can change an advance.
      final check = _measure(result)..setPlaceholderDimensions(insets);
      try {
        check.layout(maxWidth: width);
        final lines = check.computeLineMetrics();
        if (lines.length != plan.lines.length ||
            lines.any((l) => l.width > width + .01)) {
          layoutKind = BookLayout.extraBreak;
          return null;
        }
      } finally {
        check.dispose();
      }
      splits.addAll(typeset.splits.map((offset) => start + offset));
      if (layoutKind != BookLayout.extraBreak) {
        layoutKind = plan.ragged ? BookLayout.ragged : BookLayout.straight;
      }
      return result;
    } finally {
      natural.dispose();
    }
  }
}

// Leave bidirectional text and scripts with their own break opportunities
// to the platform. Preserve indentation and unusual spaces too.
final _breaks = RegExp(r'\r\n|[\r\n\u0085\u2028\u2029]');
final _ordinary = RegExp(
  r'^\s|\s$|  |[^\S ]|[\u0590-\u08ff\u0e00-\u0eff\u1100-\u11ff'
  r'\u200b-\u200f\u202a-\u202e\u2066-\u2069\u2e80-\ua4cf\uac00-\ud7af'
  r'\uf900-\ufeff\uff00-\uffef\u{10000}-\u{10fff}\u{1e800}-\u{1efff}\u{20000}-\u{3ffff}]',
  unicode: true,
);
// Match the whole run so a part of an address, path, option or compound
// never acquires a dash. En and em dashes separate words like spaces.
final _runs = RegExp(r'[^ –—]+');
final _word = RegExp(
  r'''^([("'\[{“‘«]*)([a-z]+)(?:['’]s)?[)"'\]}”’».,:;!?…]*$''',
);

class _Setting {
  _Setting(this.source, this.plain, this.natural, this.measure);
  final TextSpan source;
  final String plain;
  final TextPainter natural;
  final TextPainter Function(InlineSpan) measure;
  final ends = <int>[];
  final splits = <int>[];
  final _dashes = <TextStyle?, double>{};

  double _width(int start, int end) {
    final boxes = natural.getBoxesForSelection(
      TextSelection(baseOffset: start, extentOffset: end),
    );
    if (boxes.isEmpty) return 0;
    return boxes.last.right - boxes.first.left;
  }

  double _dash(int end) {
    final style = source
        .getSpanForPosition(
          TextPosition(offset: end, affinity: TextAffinity.upstream),
        )
        ?.style;
    return _dashes.putIfAbsent(style, () {
      final dash = measure(
        TextSpan(text: '-', style: source.style?.merge(style)),
      );
      try {
        dash.layout();
        return dash.computeLineMetrics().single.width;
      } finally {
        dash.dispose();
      }
    });
  }

  BookPlan? plan(double width, ParagraphStyle flow) {
    final letters = plain.codeUnits.toList();
    var at = 0;
    for (final span in source.children!) {
      final end = at + (span is TextSpan ? span.text!.length : 1);
      if (span is BookAtom) letters.fillRange(at, end, 0xfffc);
      at = end;
    }
    final prose = String.fromCharCodes(letters);
    final cuts = <int>{};
    if (flow.hyphens && looksEnglish(prose)) {
      for (final run in _runs.allMatches(prose)) {
        final word = _word.firstMatch(run[0]!);
        if (word == null) continue;
        final start = run.start + word[1]!.length;
        for (final point in englishBreaks(word[2]!)) {
          cuts.add(start + point);
          if (cuts.length > 1024) return null;
        }
      }
    }
    for (var i = 0; i < letters.length; i++) {
      if (letters[i] == 32 || cuts.contains(i)) ends.add(i);
      if (ends.length >= 1024) return null;
    }
    ends.add(letters.length);
    var start = 0;
    var reserve = 0.0;
    final pieces = <BookPiece>[];
    for (final end in ends) {
      final split = cuts.contains(end);
      final dash = split ? _dash(end) : 0.0;
      final share = hangShare(split ? 45 : letters[end - 1]);
      final hang = !flow.straight || share == 0
          ? 0.0
          : share * (split ? dash : _width(end - 1, end));
      reserve = max(reserve, hang);
      final space = !split && end != plain.length;
      pieces.add(
        BookPiece(
          width: _width(start, end),
          space: space ? _width(end, end + 1) : 0,
          hyphen: dash,
          hang: hang,
        ),
      );
      start = space ? end + 1 : end;
    }
    // The extra pixel allows for rounding when Flutter spaces a line.
    // A ragged line has neither extra spacing nor protruding punctuation.
    return bookLines(
      pieces,
      width,
      reserve: reserve + 1,
      ragged: !flow.straight,
    );
  }

  TextSpan draw(BookPlan plan) {
    final spans = <InlineSpan>[];
    var line = 0;
    var at = 0;
    for (final span in source.children!) {
      if (span is! TextSpan || span is BookAtom) {
        spans.add(span);
        at += span is TextSpan ? span.text!.length : 1;
        continue;
      }
      final stop = at + span.text!.length;
      while (at < stop) {
        final setting = plan.lines[line];
        final end = ends[setting.end - 1];
        final cut =
            end < plain.length && (end < stop || end == stop && setting.hyphen);
        final to = cut ? end : stop;
        final body = plain.substring(at, to);
        if (cut && setting.hyphen) splits.add(end);
        spans.add(
          TextSpan(
            text: cut ? '$body${setting.hyphen ? '-' : ''}\n' : body,
            semanticsLabel: cut ? '$body${setting.hyphen ? '' : ' '}' : null,
            style: (span.style ?? const TextStyle()).copyWith(
              wordSpacing: setting.stretch,
            ),
          ),
        );
        if (cut) line++;
        at = cut && !setting.hyphen ? end + 1 : to;
      }
    }
    return TextSpan(style: source.style, children: spans);
  }
}
