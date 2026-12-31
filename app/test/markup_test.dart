import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show integers, lists, sampled;
import 'package:lalia/core/links.dart';
import 'package:lalia/core/markup.dart';

import 'support/hegel.dart';

void main() {
  test('the first mark decides whether bars are code or a secret', () {
    for (final (text, covered, excerpt) in [
      ('`||` ||secret||', '||secret||', '|| (spoiler)'),
      ('||secret `||`', '||secret `||', '(spoiler)'),
      ('||use `a || b` here||', '||use `a || b` here||', '(spoiler)'),
      ('``` ||secret||', '||secret||', '``` (spoiler)'),
      ('||secret|| `||`', '||secret||', '(spoiler) ||'),
    ]) {
      final s = spoilers(text).single;
      expect(text.substring(s.start, s.end), covered);
      expect(MessageText(text).read(hideSpoilers: true), excerpt);
      final copied = MessageText(
        text,
      ).read(copying: true, start: s.start + 2, end: s.end - 1);
      final again = spoilers(copied).single;
      expect(copied.substring(again.start, again.end), covered);
    }
    for (final (text, start) in [
      ('``x `||` ||secret||', 1),
      ('`x\n||secret||`', 0),
      ('||open|| and ||secret||', 3),
    ]) {
      final copy = MessageText(text).read(
        start: start,
        copying: true,
        transcript: true,
        spoilerOpen: (at) => at == 0,
      );
      expect(copy, text);
      expect(spoilers(copy).last.start, copy.indexOf('||secret'));
    }
  });

  test('code has no working links, lookups, calls or preview cards', () {
    const body = 'https://a.example/ <@1> <#2> <t:30:R> @Ada';
    const text = '```dart\n$body\n``` https://b.example/ `$body`';
    expect(
      messageLinks(text, channels: const {'<#2>': 'room'}).map((l) => l.text),
      ['https://b.example/'],
    );
    expect(previewLinks(text).single.text, 'https://b.example/');
    expect(mentionedWriters(text), isEmpty);
    expect(relativeTimes(text), isEmpty);
    expect(outsideCode(text), isNot(contains('@Ada')));
    expect(copiedLabel('Ada` ||'), 'Adaˋ ∣∣');
    expect(insideFence('`a ``` b`', 7), isFalse);
    expect(insideFence('````x```', 8), isTrue);
    expect(insideFence('```x````', 8), isFalse);
  });

  property(
    'the pieces partition whole messages before and after hiding spoilers',
    (tc) {
      final body = tc
          .draw(
            lists(
              sampled([
                '||',
                '|',
                '\t',
                '😀',
                '\n',
                '```',
                '`',
                '``',
                '````',
                '[a [b] @Ada](https://example.org/p_(q))',
                '[next](<http://example.org>)',
                '](https://a.example/',
                '[',
                ' ',
                'a',
                'ß',
              ]),
              maxSize: 100,
            ),
          )
          .join();
      final text = body + tc.draw(sampled(['', '\n', '\r\n', '\n\n']));
      for (final hide in [false, true]) {
        var at = 0;
        final closed = spoilers(text).toList();
        final actual = <Spoiler>[];
        for (final piece in markup(
          text,
          hideSpoilers: hide,
          spoilerOpen: (_) => false,
        )) {
          expect(piece.start, at);
          expect(piece.end, greaterThan(at));
          if (piece.hidden) actual.add((start: at, end: piece.end));
          at = piece.end;
        }
        expect(at, text.length);
        expect(actual.take(closed.length), closed);
        if (!hide) expect(actual, closed);
      }
      expect(outsideCode(text).length, text.length);
      expect(outsideLinksAndCode(text).length, text.length);
    },
  );

  property('a mixed copy cannot uncover a spoiler on paste', (tc) {
    final ticks = '`' * tc.draw(integers(min: 1, max: 5));
    final bars = tc.draw(sampled(['||', '||x||', '<@7>', 'x\t|| y']));
    final code = '${ticks}a $bars b$ticks';
    final secret = '||first $code [second](https://example.org/)||';
    expect(previewLinks(secret), isEmpty);
    final text = '$code $secret $code';
    final message = MessageText(text, writers: const {'7': 'Ada`||'});
    final start = tc.draw(integers(min: 0, max: code.length + 1));
    final end = tc.draw(
      integers(min: text.length - code.length - 1, max: text.length),
    );
    final copy = message.read(
      copying: true,
      start: start,
      end: end,
      spoilerOpen: (_) => tc.draw(sampled([true, false])),
    );
    expect(copy, contains(secret));
    final hidden = spoilers(copy).single;
    expect(copy.substring(hidden.start, hidden.end), secret);
    final at = text.indexOf(secret);
    final first = tc.draw(integers(min: at, max: at + secret.length - 1));
    final last = tc.draw(integers(min: first + 1, max: text.length));
    final partial = message.read(
      copying: true,
      transcript: true,
      start: first,
      end: last,
    );
    final covered = spoilers(partial).single;
    expect(partial.substring(covered.start, covered.end), secret);
    final from = text.indexOf(code, code.length) + ticks.length;
    expect(
      message.read(
        copying: true,
        start: from,
        end: from + 'a $bars b'.length,
        spoilerOpen: (_) => true,
      ),
      'a $bars b',
    );
  });

  property(
    'code copies exactly, even in a transcript and a partial selection',
    (tc) {
      final n = tc.draw(integers(min: 3, max: 7));
      final fence = '`' * n;
      final line = tc.draw(sampled(['\n', '\r\n']));
      final body = tc
          .draw(
            lists(
              sampled([
                'x',
                ' ',
                '😀',
                '||',
                '@Ada',
                '\t',
                line,
                ' ` ',
                ' `` ',
                '  ',
                '<@7>',
              ]),
              maxSize: 25,
            ),
          )
          .join();
      final prefix = 'before\n${fence}dart$line';
      final text = '$prefix$body$line$fence\nafter';
      final message = MessageText(text, writers: const {'7': 'Ada'});
      expect(
        message.read(copying: true, transcript: true),
        'before $body after',
      );
      final first = tc.draw(integers(min: 0, max: body.runes.length));
      final last = tc.draw(integers(min: first, max: body.runes.length));
      final start = String.fromCharCodes(body.runes.take(first)).length;
      final end = String.fromCharCodes(body.runes.take(last)).length;
      expect(
        message.read(
          start: prefix.length + start,
          end: prefix.length + end,
          copying: true,
        ),
        body.substring(start, end),
      );
    },
  );
}
