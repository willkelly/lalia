// What is hidden in `||marks like these||`. The only place that looks for
// them: see doc/design/spoilers.md.

/// Where a spoiler stands in its message, with its marks.
typedef Spoiler = ({int start, int end});

const spoilerMark = '||';

final _bars = RegExp(r'\|{2,}|^\||\|$');

/// A pasted label cannot make a spoiler mark, even beside another label.
String copiedLabel(String label) =>
    label.replaceAllMapped(_bars, (run) => '∣' * (run.end - run.start));

/// The spoilers of [text] from left to right. A mark that is not closed hides
/// the rest of the text if [open] is set, and is plain text otherwise: a
/// reader who cannot open anything must rather see too little.
Iterable<Spoiler> spoilers(String text, {bool open = false}) sync* {
  var at = 0;
  while (true) {
    final start = text.indexOf(spoilerMark, at);
    if (start < 0) return;
    final close = text.indexOf(spoilerMark, start + spoilerMark.length);
    if (close < 0) {
      if (open &&
          text.substring(start + spoilerMark.length).trim().isNotEmpty) {
        yield (start: start, end: text.length);
      }
      return;
    }
    // Between these two marks is nothing, but the second one can begin one.
    if (text.substring(start + spoilerMark.length, close).trim().isEmpty) {
      at = close;
      continue;
    }
    at = close + spoilerMark.length;
    yield (start: start, end: at);
  }
}

/// [text] for a place where nothing can be opened: a notification, a quote.
String withoutSpoilers(String text) {
  final words = StringBuffer();
  var at = 0;
  for (final (:start, :end) in spoilers(text, open: true)) {
    words
      ..write(text.substring(at, start))
      ..write('(spoiler)');
    at = end;
  }
  words.write(text.substring(at));
  return words.toString();
}
