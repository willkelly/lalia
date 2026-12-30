import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/links.dart';
import 'package:lalia/core/markup.dart';

void main() {
  // What the chat covers, and what a notification or a quote says.
  for (final (text, covered, elsewhere) in const [
    ('no marks', <String>[], 'no marks'),
    ('it was ||the butler||!', ['||the butler||'], 'it was (spoiler)!'),
    ('||a|| and ||b||', ['||a||', '||b||'], '(spoiler) and (spoiler)'),
    ('||two\nlines||', ['||two\nlines||'], '(spoiler)'),
    ('||a|b||', ['||a|b||'], '(spoiler)'),
    ('a || b', <String>[], 'a (spoiler)'),
    ('||a|| b ||c', ['||a||'], '(spoiler) b (spoiler)'),
    ('||||', <String>[], '||||'),
    ('|| ||', <String>[], '|| ||'),
    ('||||a||', ['||a||'], '||(spoiler)'),
    ('ends with ||', <String>[], 'ends with ||'),
    ('', <String>[], ''),
  ]) {
    test('"$text"', () {
      expect([
        for (final s in spoilers(text)) text.substring(s.start, s.end),
      ], covered);
      expect(MessageText(text).read(hideSpoilers: true), elsewhere);
    });
  }

  test('a link in a spoiler ends with it and gets no card', () {
    const text = '||https://a.example/|| https://b.example/';
    expect(messageLinks(text).map((l) => l.text), [
      'https://a.example/',
      'https://b.example/',
    ]);
    expect(previewLinks(text).map((l) => l.text), ['https://b.example/']);
  });
}
