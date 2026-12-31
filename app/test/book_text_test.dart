import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/rendering.dart' show RenderParagraph;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show integers, sampled;
import 'package:lalia/core/links.dart' show MessageText;
import 'package:lalia/core/protocol.dart' show Snapshot;
import 'package:lalia/core/search.dart' show snippet;
import 'package:lalia/ui/app.dart' show LaliaApp;
import 'package:lalia/ui/book_text.dart';
import 'package:lalia/ui/model.dart'
    show SetLineChoice, LineChoice, SetChatFont, JumpToLatest, CoreSnapshot;
import 'package:lalia/ui/pane.dart' show Log, clock;
import 'package:lalia/ui/theme.dart';

import 'support/app.dart';
import 'support/fonts.dart';
import 'support/hegel.dart';
import 'transcript_test.dart' show chat, clickAt, copy, drag, glyph;

const _words =
    'the morning sunlight is falling across our garden and '
    'we are having a conversation about the beautiful landscape';

Future<BookParagraph> _draw(
  WidgetTester t,
  double width,
  List<InlineSpan> words, {
  bool straight = true,
  bool hyphens = true,
  double scale = 1,
}) async {
  await t.pumpWidget(
    MediaQuery(
      data: MediaQueryData(textScaler: TextScaler.linear(scale)),
      child: Directionality(
        textDirection: TextDirection.ltr,
        child: Align(
          alignment: Alignment.topLeft,
          child: SizedBox(
            width: width,
            child: BookText(
              TextSpan(children: words),
              style: Lalia.sans.copyWith(fontSize: 15),
              strutStyle: const StrutStyle(fontSize: 15, height: 25 / 15),
              flow: (
                straight: straight,
                hyphens: hyphens,
                lines: 25 / 15,
                width: null,
              ),
            ),
          ),
        ),
      ),
    ),
  );
  return t.renderObject<BookParagraph>(find.byType(BookText));
}

void main() {
  testWidgets('final line breaks add no height to a message', (t) async {
    await t.runAsync(loadBundledFonts);
    final store = await pumpApp(t, size: const Size(960, 9000));
    const block = 'C:\n```\none\ntwo\nthree\nfour\n```';
    const cases = {
      'code': block,
      'plain': 'a few words',
      'spoiler': 'a ||hidden word||',
      'link': 'a https://a.example/',
      'emoji': 'a 🌱',
      'quote': '> quoted words',
      'list': '- list item',
      'quotedCode': '>>> quoted words\n$block',
      'afterQuote': '> a line\nlast ||secret||',
      'afterList': '1. first\nsee https://a.example/',
      'afterCode': '$block\n\nmore text',
      'middle': 'one\n\nmore text',
      'spaces': 'one\n \t',
    };
    const endings = ['', '\n', '\r\n\n', '\r\u0085\u2028\u2029'];
    for (final MapEntry(:key, :value) in cases.entries) {
      for (final (j, end) in endings.indexed) {
        say(store, chat, '$key-$j', '$value$end');
      }
    }
    final errors = <String>[];
    for (final on in [true, false]) {
      for (final option in LineChoice.values) {
        store.dispatch(SetLineChoice(store.state.channelScope, option, on));
      }
      for (final width in [960.0, 390.0]) {
        t.view.physicalSize = Size(width, 9000);
        await t.pumpAndSettle();
        double height(String key, [int j = 0]) =>
            t.getSize(byId('msg:$chat:$key-$j')).height;
        for (final key in cases.keys) {
          final heights = [
            for (var j = 0; j < endings.length; j++) height(key, j),
          ];
          if (heights.toSet().length != 1) {
            errors.add('book=$on width=$width $key: $heights');
          }
        }
        final pitch = height('plain');
        expect(height('afterCode'), greaterThan(height('code') + pitch));
        expect(height('middle'), greaterThan(2 * pitch));
        expect(height('spaces'), greaterThan(pitch));
      }
    }
    expect(errors, isEmpty);
  });

  testWidgets(
    'hyphenate prose inside punctuation but leave technical runs intact',
    (t) async {
      await t.runAsync(loadBundledFonts);
      final split = <String>{};
      const prose = [
        '(conversation),',
        '“conversation”',
        'conversation’s',
        "conversation's",
        'garden—conversation',
        'garden–conversation',
      ];
      for (final run in [
        ...prose,
        'configuration.yaml',
        'someone.important@example.com',
        'src/generated/configuration',
        '--configuration',
        'well-established',
        '@conversation',
        '#conversation',
        'conversation2',
        '2conversation',
      ]) {
        final text = 'the and $run in the garden';
        final start = text.indexOf(run);
        for (var width = 62.0; width <= 172; width += 5) {
          final p = await _draw(t, width, [
            TextSpan(text: text),
          ], straight: false);
          if (p.places?.splits.any(
                (i) =>
                    i > start &&
                    i < start + run.length &&
                    (!prose.contains(run) || i > text.indexOf('conversation')),
              ) ??
              false) {
            split.add(run);
            break;
          }
        }
      }
      expect(split, unorderedEquals(prose));
    },
  );

  testWidgets(
    'theme line height aligns the time, name, list and inline widgets',
    (t) async {
      await t.runAsync(loadBundledFonts);
      final store = await pumpApp(t, size: const Size(2400, 1200));
      final app = t.widget<LaliaApp>(find.byType(LaliaApp));
      const text =
          'x the garden\nx https://a.example/\nx ||secret||\nx <@1>\nx `code`\nx the end';
      say(store, chat, 'row', text);
      say(store, chat, 'list', '- x an item', author: 'jo');
      await t.pumpAndSettle();
      final core = store.state.core;
      store.dispatch(
        CoreSnapshot(
          Snapshot.fromJson({
            ...core.toJson(),
            'rev': core.rev + 1,
            'writer_names': {'1': 'Ada'},
            'rows': [
              for (final row in core.rows)
                {
                  ...row.toJson(),
                  if (row.id == 'row')
                    'outside': {
                      'name': 'Bea',
                      'program': false,
                      'files': 0,
                      'stickers': <String>[],
                    },
                },
            ],
          }),
        ),
      );
      addTearDown(t.platformDispatcher.clearTextScaleFactorTestValue);
      final errors = <String>[];
      for (final scale in [1.0, 2.0]) {
        t.platformDispatcher.textScaleFactorTestValue = scale;
        for (final lines in [25 / 15, 1.3, 1.8]) {
          final look = Look.standard.copyWith(
            paragraph: (
              straight: true,
              hyphens: true,
              lines: lines,
              width: null,
            ),
          );
          await t.pumpWidget(LaliaApp(key: app.key, store: store, look: look));
          await t.pumpAndSettle();
          final spoiler = byId('spoiler:$chat:row:${text.indexOf('||')}');
          for (final open in [false, true]) {
            expect(find.text('@Ada'), findsOneWidget);
            final reason = 'lines=$lines scale=$scale open=$open';
            double baseline(RenderParagraph p) {
              const abc = TextBaseline.alphabetic;
              final y = p.getDryBaseline(p.constraints, abc);
              return p.localToGlobal(Offset(0, y!)).dy;
            }

            void check(String what, double got, double want) {
              if ((got - want).abs() > .01) {
                errors.add('$reason $what: $got vs $want');
              }
            }

            for (final id in ['row', 'list']) {
              final message = byId('msg:$chat:$id');
              final p = t.renderObject<BookParagraph>(
                find.descendant(of: message, matching: find.byType(BookText)),
              );
              final plain = p.text.toPlainText(includeSemanticsLabels: false);
              final nick = find.descendant(
                of: message,
                matching: find.textContaining(id == 'row' ? 'Bea' : 'jo'),
              );
              final first = baseline(p);
              check(
                '$id clock',
                baseline(t.renderObject(textIn('msg:$chat:$id', clock(1)))),
                first,
              );
              check('$id name', baseline(t.renderObject(nick.first)), first);
              if (id == 'list') {
                check(
                  'bullet',
                  baseline(t.renderObject(textIn('msg:$chat:$id', '• '))),
                  first,
                );
                continue;
              }
              expect(plain.contains('secret'), open);
              final tops = [
                for (final m in RegExp(
                  r'^x',
                  multiLine: true,
                ).allMatches(plain))
                  p
                      .getBoxesForSelection(
                        TextSelection(baseOffset: m.start, extentOffset: m.end),
                      )
                      .first
                      .top,
              ];
              expect(tops, hasLength(6));
              final pitch = (15 * scale * lines).roundToDouble();
              for (var i = 1; i < tops.length; i++) {
                check('line $i', tops[i] - tops[i - 1], pitch);
              }
              for (final (i, label) in [
                (1, 'https://a.example/'),
                (2, open ? ' Hide ' : ' Spoiler '),
                (3, '@Ada'),
              ]) {
                final child = t.renderObject<RenderParagraph>(
                  textIn('msg:$chat:$id', label),
                );
                check(label, baseline(child), first + tops[i] - tops[0]);
              }
            }
            await t.tap(spoiler);
            await t.pumpAndSettle();
          }
        }
      }
      expect(errors, isEmpty);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets('a better balanced paragraph can have a shorter shortest line', (
    t,
  ) async {
    await t.runAsync(loadBundledFonts);
    const text =
        'understanding garden conversation a classification lighthouse';
    final face = Lalia.mono.copyWith(fontSize: 15);
    final painter = TextPainter(
      text: TextSpan(text: text, style: face),
      textDirection: TextDirection.ltr,
    )..layout();
    addTearDown(painter.dispose);
    final cell = painter.width / text.length;
    final width = cell * 20 + .1;
    painter.layout(maxWidth: width);
    expect(painter.computeLineMetrics().map((l) => (l.width / cell).round()), [
      20,
      14,
      14,
      10,
    ]);
    final p = await _draw(t, width, [
      TextSpan(text: text, style: face),
    ], straight: false);
    // Squared shortfalls in cells: 49 + 1 + 16 beats 0 + 36 + 36.
    expect(
      p.text
          .toPlainText(includeSemanticsLabels: false)
          .split('\n')
          .map((s) => s.length),
      [13, 19, 16, 10],
    );
  });

  testWidgets(
    'scrolling away and back reuses lines but keeps live spoiler controls',
    (t) async {
      await t.runAsync(loadBundledFonts);
      final store = await pumpApp(t, size: const Size(520, 620));
      for (var i = 0; i < 75; i++) {
        say(store, chat, 'm$i', 'Earlier message $i');
      }
      const text = '$_words `a b` and https://a.example/ ||secret|| $_words';
      say(store, chat, 'last', text);
      await t.pumpAndSettle();
      final body = find.descendant(
        of: byId('msg:$chat:last'),
        matching: find.byType(BookText),
      );
      BookParagraph drawn() => t.renderObject<BookParagraph>(body);
      final before = drawn();
      final places = before.places!;
      expect(places.plain, isNot(contains('secret')));
      await toFirstRow(t, find.byType(Log));
      expect(before.attached, isFalse);
      store.dispatch(const JumpToLatest(chat));
      await t.pumpAndSettle();
      expect(drawn(), isNot(same(before)));
      expect(drawn().places, same(places));
      await t.tap(byId('spoiler:$chat:last:${text.indexOf('||')}'));
      await t.pumpAndSettle();
      expect(drawn().places!.plain, contains('secret'));
      final open = drawn().places;
      t.view.physicalSize = const Size(460, 620);
      await t.pumpAndSettle();
      expect(drawn().places, isNot(same(open)));
      expect(drawn().places!.plain, open!.plain);
    },
  );

  testWidgets('ordinary wrapping is local to the affected paragraph', (
    t,
  ) async {
    await t.runAsync(loadBundledFonts);
    const first = '$_words $_words';
    for (final other in [
      '  $first',
      'עברית $first',
      '日本語 $first',
      'two  spaces $first',
    ]) {
      final text = '$first\n$other\n$first';
      final p = await _draw(t, 320, [TextSpan(text: text)]);
      final drawn = p.text.toPlainText(includeSemanticsLabels: false);
      final parts = drawn.split('\n$other\n');
      expect(parts, hasLength(2));
      expect(parts.first, contains('\n'));
      expect(parts.last, parts.first);
      expect(p.places!.plain, text);
      expect(p.text.toPlainText(), text);
    }
    final pasted = 'and the garden ' * 300;
    final p = await _draw(t, 320, [TextSpan(text: pasted)]);
    expect(p.layoutKind, BookLayout.ordinary);
    expect(p.places, isNull);
    expect(p.text.toPlainText(includeSemanticsLabels: false), pasted);
  });

  testWidgets('lines keep places through changes of style, size and width', (
    t,
  ) async {
    await t.runAsync(loadBundledFonts);
    const words = [
      TextSpan(text: 'The sun is shining and the conver'),
      TextSpan(
        text: 'sation',
        style: TextStyle(fontWeight: FontWeight.bold),
      ),
      TextSpan(text: ' about the '),
      BookAtom(text: 'beautiful garden'),
      TextSpan(text: ' and the '),
      WidgetSpan(child: SizedBox(width: 48, height: 15)),
      TextSpan(text: ' continues. $_words.'),
    ];
    const span = TextSpan(children: words);
    final plain = span.toPlainText();
    final counts = <BookLayout, int>{};
    var splits = 0;
    for (final scale in [1.0, 1.25, 2.0]) {
      for (final width in [300.0, 380.0, 420.0, 620.0]) {
        String? fallback;
        for (final straight in [true, false]) {
          for (final hyphens in [true, false]) {
            if (!straight && !hyphens) continue;
            final p = await _draw(
              t,
              width,
              words,
              scale: scale,
              straight: straight,
              hyphens: hyphens,
            );
            counts.update(p.layoutKind, (n) => n + 1, ifAbsent: () => 1);
            expect(p.text.toPlainText(), plain);
            final places = p.places;
            if (places == null) continue;
            final drawn = p.text.toPlainText(includeSemanticsLabels: false);
            expect(drawn.replaceAll('-\n', '').replaceAll('\n', ' '), plain);
            expect(drawn, contains('beautiful garden'));
            if (!hyphens) expect(places.splits, isEmpty);
            splits += places.splits.length;
            if (!straight) {
              expect(p.layoutKind, BookLayout.ragged);
              if (fallback != null) expect(drawn, fallback);
            } else if (hyphens && p.layoutKind == BookLayout.ragged) {
              fallback = drawn;
            }
            for (var i = 0; i <= plain.length; i++) {
              expect(places.original(places.drawn(i)), i);
              expect(places.original(places.drawn(i, after: true)), i);
            }
            final boxes = p.getBoxesForSelection(
              TextSelection(baseOffset: 0, extentOffset: drawn.length),
            );
            for (final box in boxes) {
              expect(box.right, lessThanOrEqualTo(width + .01));
            }
          }
        }
      }
    }
    debugPrint('Book lines: $counts; splits $splits');
    expect(counts[BookLayout.straight], isNotNull);
    expect(counts[BookLayout.ragged], isNotNull);
    expect(splits, greaterThan(0));
  });

  testWidgets(
    'double click and drag on either side of a drawn hyphen',
    (t) async {
      await t.runAsync(loadBundledFonts);
      final store = await pumpApp(t, size: const Size(420, 800));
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
      final long = 'conversation' * 5;
      final message = '> the **$long** and the garden';
      say(store, chat, 'book', message);
      await t.pumpAndSettle();
      final body = find.descendant(
        of: byId('msg:$chat:book'),
        matching: find.byType(BookText),
      );
      final p = t.renderObject<BookParagraph>(body);
      final places = p.places!;
      final plain = places.plain;
      debugPrint(
        'Book at ${p.size}: ${p.text.toPlainText(includeSemanticsLabels: false)}',
      );
      expect(places.splits, isNotEmpty);
      final split = places.splits.first;
      final start = message.indexOf(long);
      final excerpt = snippet(MessageText(message), [
        (start: start, end: start + long.length),
      ]);
      expect(excerpt.where((e) => e.marked).single.text, long);
      for (final at in [
        places.drawn(split) - 1,
        places.drawn(split),
        places.drawn(split, after: true),
      ]) {
        final point = glyph(t, body, at);
        await clickAt(t, point);
        await clickAt(t, point);
        await copy(t);
        expect(copied, long);
        copied = null;
        await t.pump(kDoubleTapTimeout);
      }
      final row = find
          .ancestor(
            of: body,
            matching: find.byWidgetPredicate(
              (w) => w is CustomPaint && w.foregroundPainter != null,
            ),
          )
          .first;
      final colour = Look.standard.transcriptSelection(called: false);
      final painted = <Rect>[];
      expect(
        t.renderObject(row),
        paints..everything((method, args) {
          if (args case [
            final Rect rect,
            Paint(:final color),
          ] when method == #drawRect && color.toARGB32() == colour.toARGB32()) {
            painted.add(rect.shift(t.getTopLeft(row)));
          }
          return true;
        }),
      );
      final drawn = p.text.toPlainText(includeSemanticsLabels: false);
      for (final i in [
        drawn.indexOf('con'),
        drawn.indexOf('-'),
        drawn.lastIndexOf('tion'),
        drawn.lastIndexOf('garden'),
      ]) {
        final point = glyph(t, body, i);
        expect(
          painted.any((rect) => rect.contains(point)),
          i < drawn.lastIndexOf('garden'),
        );
      }
      final a = glyph(t, body, 0) - const Offset(1, 0);
      final b =
          glyph(t, body, places.drawn(plain.length) - 1) + const Offset(1, 0);
      for (final (from, to) in [(a, b), (b, a)]) {
        await drag(t, from, to);
        await copy(t);
        expect(copied, plain);
        copied = null;
      }
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets('a named link wraps with the surrounding prose in both looks', (
    t,
  ) async {
    await t.runAsync(loadBundledFonts);
    final store = await pumpApp(t, size: const Size(480, 420));
    final app = t.widget<LaliaApp>(find.byType(LaliaApp));
    const label =
        'A field guide to the birds, flowers and butterflies '
        'of the meadows along the river';
    say(
      store,
      chat,
      'guide',
      'I borrowed “[$label](https://example.org/guide)” yesterday, '
          'and we spotted a kingfisher on the way home.',
    );
    for (final (name, look) in const [
      ('dark', Look.standard),
      ('light', Look.light),
    ]) {
      await t.pumpWidget(LaliaApp(key: app.key, store: store, look: look));
      await t.pumpAndSettle();
      await t.runAsync(() => picture(t, 'named-link-$name'));
      final first = textIn('msg:$chat:guide', 'A');
      final last = textIn('msg:$chat:guide', 'river');
      expect(t.getTopLeft(last).dy, greaterThan(t.getTopLeft(first).dy));
      for (final word in [first, last]) {
        final style = t.widget<Text>(word).style!;
        expect(style.color, look.accent);
        expect(style.fontWeight, FontWeight.w600);
      }
    }
  });

  testWidgets(
    'copy the same range in both directions with and without book lines',
    (t) async {
      await t.runAsync(loadBundledFonts);
      final store = await pumpApp(t, size: const Size(620, 800));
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
      var id = 0;
      await checkProperty((tc) async {
        final tag = tc.draw(sampled(['**', '_', '~~', '***']));
        final word = tc.draw(
          sampled(['morning', 'conversation', 'landscape', 'cafe\u0301', '🌱']),
        );
        final width = tc.draw(integers(min: 360, max: 530));
        const address = 'https://a.example/';
        final long = 'conversation' * 9;
        final phrase = 'early $word $_words tonight';
        final label = tc.draw(sampled([null, '', long, phrase, 'early $word']));
        final (middle, shown) = switch (label) {
          null => (word, word),
          '' => (address, '\uFFFC'),
          _ => (
            '[$label]($address)',
            label.replaceAll(RegExp(r'\S+'), '\uFFFC'),
          ),
        };
        final plain = '$_words $shown and the $_words';
        final expected = '$_words $middle and the $_words';
        final from = tc.draw(
          sampled([
            for (var i = 0; i < 27; i++)
              if (plain[i] != ' ') i,
          ]),
        );
        final tail = tc.draw(
          sampled([
            for (var i = 1; i < 27; i++)
              if (plain[plain.length - i] != ' ') i,
          ]),
        );
        final key = 'flow${id++}';
        final end = tc.draw(sampled(['', '\n', '\r\n', '\n\n']));
        say(store, chat, key, '$_words $tag$middle$tag and the $_words$end');
        for (final on in [true, false]) {
          for (final option in LineChoice.values) {
            store.dispatch(SetLineChoice(store.state.channelScope, option, on));
          }
          t.view.physicalSize = Size(on ? width.toDouble() : 620, 800);
          await t.pumpAndSettle();
          final body = find.descendant(
            of: byId('msg:$chat:$key'),
            matching: find.text(plain, findRichText: true),
          );
          final p = t.renderObject<RenderParagraph>(body);
          expect(p is BookParagraph, on);
          final drawn = p.text.toPlainText(includeSemanticsLabels: false);
          Offset edge(int at) {
            var offset = at;
            for (final dash in '-\n'.allMatches(drawn)) {
              if (dash.start <= offset) offset += 2;
            }
            final boxes = p.getBoxesForSelection(
              TextSelection(baseOffset: offset, extentOffset: offset + 1),
            );
            return p.localToGlobal(
              boxes.first.toRect().centerLeft + const Offset(.2, 0),
            );
          }

          final a = edge(from);
          final b = edge(plain.length - tail);
          await drag(t, on ? a : b, on ? b : a);
          await copy(t);
          expect(copied, expected.substring(from, expected.length - tail));
          copied = null;
          if (label == '' && !on) {
            // Leave the address hint open as the next row arrives and the
            // narrower window puts the same messages on more lines.
            final rect = t.getRect(textIn('msg:$chat:$key', address));
            await drag(t, b, rect.centerLeft + const Offset(1, 0));
            await copy(t);
            expect(
              copied,
              expected.substring(_words.length + 1, expected.length - tail),
            );
            copied = null;
          }
          if (label == long) {
            final link = textIn('msg:$chat:$key', long);
            expect(
              glyph(t, link, long.length - 1).dy,
              greaterThan(glyph(t, link, 0).dy),
            );
          }
          if (label == phrase) {
            final first = t.getRect(textIn('msg:$chat:$key', 'early'));
            final last = t.getRect(textIn('msg:$chat:$key', 'tonight'));
            expect(last.top, greaterThan(first.top));
            // The hidden marks share the carets at both ends of the label.
            final left = first.centerLeft + const Offset(1, 0);
            final right = last.centerRight - const Offset(1, 0);
            await drag(t, on ? left : right, on ? right : left);
            await copy(t);
            expect(copied, label);
            copied = null;
          }
        }
      }, testCases: 16);
      store.dispatch(
        SetChatFont(store.state.channelScope, variableWidth: false),
      );
      for (final option in LineChoice.values) {
        store.dispatch(SetLineChoice(store.state.channelScope, option, true));
      }
      await t.pumpAndSettle();
      expect(find.byType(BookText), findsNothing);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );
}
