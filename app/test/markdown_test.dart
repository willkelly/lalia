import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart'
    show Text, InlineSpan, FontWeight, FontStyle, TextDecoration, Size;
import 'package:flutter/rendering.dart' show RenderParagraph;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show booleans, integers, lists, sampled;
import 'package:lalia/core/links.dart';
import 'package:lalia/core/markup.dart';
import 'package:lalia/core/search.dart' show snippet;
import 'package:lalia/ui/desktop_alerts.dart';

import 'support/app.dart';
import 'support/hegel.dart';
import 'transcript_test.dart' show chat, clickAt, copy, drag, glyph;

void main() {
  test('nested styles stop at paragraph and spoiler boundaries', () {
    for (final (text, expected) in [
      ('**bold *slanted* and ~~gone~~**', 'bold slanted and gone'),
      ('***both*** _one_ __two__', 'both one two'),
      ('**one\ntwo**', 'one\ntwo'),
      ('**one\ntwo\nthree**', '**one\ntwo\nthree**'),
      ('>>> **one\ntwo**', 'one\ntwo'),
      ('**a `b *c*` d**', 'a b *c* d'),
      ('**a\n\nb**', '**a\n\nb**'),
      ('*one\n> two*', '*one\ntwo*'),
      ('- *one\n- two*', '- *one\n- two*'),
      ('**a ```b``` c**', '**a b c**'),
      ('**a ||b|| c**', '**a (spoiler) c**'),
      ('**a *b** c*', '**a *b** c*'),
      ('snake_case 2 * 3 * 4 a_b_c', 'snake_case 2 * 3 * 4 a_b_c'),
      ('> first\n> second\n>>> all\nthird', 'first\nsecond\nall\nthird'),
      ('* one\n12. two\n- three', '* one\n12. two\n- three'),
    ]) {
      expect(
        MessageText(text).read(hideSpoilers: true),
        expected,
        reason: text,
      );
    }
    expect(alertText('**word** ||_secret_||'), 'word (spoiler)');
    final excerpt = snippet(const MessageText('**one** ||two|| _three_'), [
      (start: 17, end: 22),
    ]);
    expect(excerpt.map((p) => p.text).join(), 'one (spoiler) three');
    expect(excerpt.where((p) => p.marked).single.text, 'three');
  });

  test('escapes protect only a mark, paths and both shrugs survive', () {
    for (final (text, expected) in [
      (r'\\server\share C:\temp', r'\\server\share C:\temp'),
      (r'¯\_(ツ)_/¯', r'¯\_(ツ)_/¯'),
      (r'¯\\\_(ツ)\_/¯', r'¯\_(ツ)_/¯'),
      (r'\*one\*', '*one*'),
      (r'\\*one*', r'\one'),
      (r'\\\*one*', r'\*one*'),
      (r'\\`one`', r'\one'),
      (r'\`@Ada`', '`@Ada`'),
      (r'\> quote', '> quote'),
      (r'1\. number', '1. number'),
      (r'1\\. number', r'1\. number'),
      (r'\\- bullet', r'\- bullet'),
      (r'\\> quote', r'\quote'),
      (r'words \> \- 1\.', r'words \> \- 1\.'),
      (r'`x\`', 'x\\'),
    ]) {
      expect(MessageText(text).read(copying: true), expected, reason: text);
    }
    expect(outsideCode(r'\`@Ada`'), contains('@Ada'));
    expect(outsideCode(r'\\`@Ada`'), isNot(contains('@Ada')));
    expect(insideFence(r'\```', 4), isFalse);
    expect(insideFence(r'\\```', 5), isTrue);
  });

  test('styles surround links and names without changing their contents', () {
    const text =
        '**https://a.example/** https://a.example/x_y_z @snake_case **<@3>**';
    expect(messageLinks(text).map((l) => l.text), [
      'https://a.example/',
      'https://a.example/x_y_z',
    ]);
    expect(previewLinks(text), messageLinks(text));
    expect(
      const MessageText(text, writers: {'3': 'Ada'}).read(),
      'https://a.example/ https://a.example/x_y_z @snake_case @Ada',
    );
    expect(
      const MessageText('@a**b**', names: [(start: 0, end: 7)]).read(),
      '@a**b**',
    );
  });

  for (final (text, words, address, style) in [
    (
      '**Watch this: https://a.example/film**',
      'Watch this: https://a.example/film',
      'https://a.example/film',
      MessageStyle.bold,
    ),
    (
      '*(https://a.example/)*',
      '(https://a.example/)',
      'https://a.example/',
      MessageStyle.italic,
    ),
    (
      '~~old https://a.example/~~',
      'old https://a.example/',
      'https://a.example/',
      MessageStyle.strike,
    ),
    (
      '(__see https://a.example/x.__).',
      '(see https://a.example/x.).',
      'https://a.example/x',
      MessageStyle.underline,
    ),
  ]) {
    test('a style can close after an address: $text', () {
      final message = MessageText(text);
      final link = messageLinks(text).single;
      expect(
        [
          link.text,
          link.uri.toString(),
          message.read(),
          ...message.signs().map((s) => s.mark?.style),
        ],
        [address, address, words, style, style],
      );
      expect(previewLinks(text).single, link);
    });
  }

  for (final (text, words, outer, inner) in [
    (
      '__**https://a.example/x**__',
      'https://a.example/x',
      MessageStyle.underline,
      MessageStyle.bold,
    ),
    (
      '**~~old https://a.example/x~~**',
      'old https://a.example/x',
      MessageStyle.bold,
      MessageStyle.strike,
    ),
  ]) {
    test('nested styles can close after an address: $text', () {
      final message = MessageText(text);
      expect(message.addresses().single.text, 'https://a.example/x');
      expect(previewLinks(text), message.addresses());
      expect(message.read(), words);
      expect(message.signs().map((s) => s.mark?.style), [
        outer,
        inner,
        inner,
        outer,
      ]);
    });
  }

  property('styles around words and addresses leave destinations intact', (tc) {
    const marks = ['*', '**', '***', '_', '__', '~~'];
    final sentences = tc.draw(lists(sampled(marks), minSize: 1, maxSize: 8));
    final plain = <String>[], styled = <String>[];
    for (final (i, mark) in sentences.indexed) {
      final styles = [mark];
      final depth = tc.draw(integers(min: 1, max: 3));
      while (styles.length < depth) {
        // Adjacent runs of the same character would be one mark.
        final choices = marks.where(
          (m) => m[0] != styles.last[0] && !styles.contains(m),
        );
        styles.add(tc.draw(sampled(choices.toList())));
      }
      final prefix = tc.draw(
        sampled([
          '',
          'watch ',
          'one\ntwo ',
          'see `*` ',
          'old https://b.example/ ',
        ]),
      );
      final (before, after) = tc.draw(
        sampled([('(', ')'), ('[', '].'), ('', ''), ('', '.')]),
      );
      final address = 'https://a.example/x_y/$i';
      final link = tc.draw(booleans()) ? '[two **words**]($address)' : address;
      final text = '$prefix$before$link$after';
      plain.add(text);
      styled.add('${styles.join()}$text${styles.reversed.join()}');
    }
    List<Uri> links(List<String> lines) =>
        messageLinks(lines.join(' ')).map((l) => l.uri).toList();
    expect(links(styled), links(plain), reason: styled.join(' '));
    expect(
      MessageText(styled.join(' ')).read(),
      MessageText(plain.join(' ')).read(),
    );
    expect(
      messageLinks('**see https://a.example/a_**').single.text,
      'https://a.example/a_',
    );
    const extra = MessageText('*see https://a.example/x*~~');
    expect(extra.addresses().single.text, 'https://a.example/x');
    expect(extra.read(), 'see https://a.example/x~~');
    for (final prefix in [
      'plain ',
      r'\*escaped ',
      '*closed* ',
      '*a ||secret|| ',
      '*a\n\n',
      '`*code` ',
    ]) {
      for (final suffix in ['_', '*']) {
        final url = 'https://a.example/x$suffix';
        expect(messageLinks('$prefix$url').single.text, url);
      }
    }
  });

  property(
    'escaping backquotes cannot expose a previously hidden character',
    (tc) {
      final text = tc
          .draw(
            lists(
              sampled([
                r'\',
                r'\\',
                r'\`',
                '||',
                '||secret||',
                ' `',
                '```',
                '``',
                '`',
                '\n',
                'a',
                '😃',
                ' ',
                '**',
              ]),
              maxSize: 65,
            ),
          )
          .join();
      for (final open in [true, false]) {
        // Prior to escapes a backslash was an ordinary non-space character.
        final before = spoilers(text.replaceAll(r'\', 'x'), open: open);
        final now = spoilers(text, open: open).toList();
        for (final secret in before) {
          expect(
            now.any((s) => s.start <= secret.start && s.end >= secret.end),
            isTrue,
            reason: text,
          );
        }
      }
      if (text.isEmpty) return;
      final from = tc.draw(integers(min: 0, max: text.length - 1));
      final to = tc.draw(integers(min: from, max: text.length));
      final read = MessageText(text);
      final copied = read.read(copying: true, start: from, end: to);
      final secrets = spoilers(text).toList();
      final hidden = read.signs(hideSpoilers: true).where((s) => s.hidden);
      for (final secret in secrets) {
        expect(
          hidden.any((s) => s.start <= secret.start && s.end >= secret.end),
          isTrue,
          reason: text,
        );
      }
      if (from == to || !secrets.any((s) => s.end > from && s.start < to)) {
        return;
      }
      final pasted = spoilers(copied).toList();
      // If the same slice occurs twice, at least one occurrence must explain
      // every hidden character in the selection in its original place.
      bool protected(int base) => secrets
          .where((s) => s.start < to && s.end > from)
          .every(
            (s) => pasted.any(
              (p) => base + p.start <= s.start && base + p.end >= s.end,
            ),
          );
      final earliest = (to - copied.length).clamp(0, from);
      expect(
        Iterable<int>.generate(
          from - earliest + 1,
          (i) => earliest + i,
        ).any((at) => text.startsWith(copied, at) && protected(at)),
        isTrue,
        reason: '$text [$from,$to) gave $copied',
      );
    },
    testCases: 1000,
  );

  testWidgets(
    'styled lines keep places for words, links and selections',
    (t) async {
      final store = await pumpApp(t, size: const Size(620, 650));
      String? copied;
      t.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async {
          if (call.method == 'Clipboard.setData') {
            copied = call.arguments['text'];
          }
          return null;
        },
      );
      const body =
          '> **one**\n> ***two***\n- ~~three~~\n12. __four__\n**https://a.example/**';
      say(store, chat, 'styled', body);
      await t.pumpAndSettle();
      Finder word(String label) => find.descendant(
        of: byId('msg:$chat:styled'),
        matching: find.byWidgetPredicate(
          (w) => w is Text && (w.data ?? w.textSpan?.toPlainText()) == label,
        ),
      );
      InlineSpan span(String label) => t
          .widget<Text>(word(label))
          .textSpan!
          .getSpanForPosition(const TextPosition(offset: 0))!;
      expect(span('one').style?.fontWeight, FontWeight.bold);
      expect(span('two').style?.fontWeight, FontWeight.bold);
      expect(span('two').style?.fontStyle, FontStyle.italic);
      expect(span('three').style?.decoration, TextDecoration.lineThrough);
      expect(span('four').style?.decoration, TextDecoration.underline);
      expect(
        t.widget<Text>(word('https://a.example/')).style!.fontWeight,
        FontWeight.bold,
      );
      expect(t.getTopLeft(word('one')).dx, t.getTopLeft(word('two')).dx);
      expect(
        t.getTopLeft(word('four')).dx,
        greaterThan(t.getTopLeft(word('12. ')).dx),
      );
      for (final w in ['one', 'two', 'three', 'four']) {
        final point = glyph(t, word(w), 1);
        await clickAt(t, point);
        await clickAt(t, point);
        await copy(t);
        expect(copied, w);
        await t.pump(kDoubleTapTimeout);
      }
      final a = t
          .renderObject<RenderParagraph>(word('one'))
          .localToGlobal(const Offset(1, 10));
      final b = glyph(t, word('four'), 3) + const Offset(2, 0);
      for (final (from, to) in [(a, b), (b, a)]) {
        await drag(t, from, to);
        await copy(t);
        expect(copied, 'one\ntwo\n- three\n12. four');
      }
      await t.tap(byId('actions:$chat:styled'));
      await t.pumpAndSettle();
      await t.tap(find.text('Copy text'));
      await t.pumpAndSettle();
      expect(copied, body);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );
}
