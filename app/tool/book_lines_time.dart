// dart tool/book_lines_time.dart. The inputs stand in for measured
// advances; no font measurement or rendering is timed here.
import 'dart:io';

import 'package:lalia/core/book_lines.dart';
import 'package:lalia/core/english_hyphens.dart';

void main() {
  const words =
      'the morning sunlight is falling across our garden and '
      'we are having a conversation about the beautiful landscape';
  final prose = words.split(' ');
  final messages = List.generate(
    40,
    (offset) => List.generate(180, (i) => prose[(offset + i) % prose.length]),
  );
  for (final pass in ['first', 'warm']) {
    final clock = Stopwatch()..start();
    final window = [
      for (final message in messages)
        [for (final word in message) ..._pieces(word)],
    ];
    final prepared = clock.elapsedMicroseconds;
    var lines = 0;
    var ragged = 0;
    for (final paragraph in window) {
      final plan = bookLines(paragraph, 420)!;
      lines += plan.lines.length;
      if (plan.ragged) ragged++;
    }
    clock.stop();
    stdout.writeln(
      '$pass: ${window.length} messages of 180 words at 420 px, '
      '$lines lines, $ragged ragged paragraphs, '
      'hyphens and pieces $prepared us, '
      'planner ${clock.elapsedMicroseconds - prepared} us',
    );
  }
}

Iterable<BookPiece> _pieces(String word) sync* {
  var start = 0;
  for (final end in englishBreaks(word)) {
    yield BookPiece(
      width: (end - start) * 8.0,
      hyphen: 5,
      hang: 5 * hangShare(45),
    );
    start = end;
  }
  yield BookPiece(width: (word.length - start) * 8.0, space: 4);
}
