import 'package:flutter/material.dart';

import 'theme.dart';

// Every standalone digits/digits pair qualifies, even 12/15. An escaped
// slash splits Markdown prose into separate spans, so it stays literal.
final _figures = RegExp(
  r'(?<!\^)\^([0-9]+)\^(?!\^)|(?<!~)~([0-9]+)~(?!~)|'
  r'(?<![^\s(\[])[0-9]+/[0-9]+(?=$|[\s)\],;:!?]|\.(?:\s|$))',
);

typedef Figure = ({int start, int end, FontFeature feature});

Iterable<Figure> noteFigures(String text) sync* {
  if (!Lalia.privateFonts) return;
  for (final match in _figures.allMatches(text)) {
    final feature = match[1] != null
        ? const FontFeature.enable('sups')
        : match[2] != null
        ? const FontFeature.enable('subs')
        : const FontFeature.enable('frac');
    final inset = feature.feature == 'frac' ? 0 : 1;
    yield (
      start: match.start + inset,
      end: match.end - inset,
      feature: feature,
    );
  }
}

/// Preserve the same literal text as the public renderer. Special figures
/// replace onum/tnum locally.
TextSpan noteProse(String text, TextStyle base) {
  if (!Lalia.privateFonts) return TextSpan(text: text);
  final style = Lalia.caseFor(base, text);
  final children = <TextSpan>[];
  var at = 0;
  for (final run in noteFigures(text)) {
    if (at < run.start) {
      children.add(TextSpan(text: text.substring(at, run.start)));
    }
    children.add(
      TextSpan(
        text: text.substring(run.start, run.end),
        style: TextStyle(fontFeatures: [run.feature]),
      ),
    );
    at = run.end;
  }
  if (at < text.length) children.add(TextSpan(text: text.substring(at)));
  return TextSpan(style: style, children: children);
}
