// Nothing the app draws may need a font it does not carry.

import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/ui/hint.dart' show Hint;
import 'package:lalia/ui/pane.dart';
import 'package:lalia/ui/theme.dart';

import 'support/app.dart';
import 'support/fonts.dart';

void main() {
  test('every font the theme names is bundled', () {
    final text = Look.standard.theme().textTheme;
    final styles = [
      Lalia.mono, Lalia.sans, Lalia.document, Lalia.code,
      text.bodyLarge!, text.bodyMedium!, text.titleLarge!, //
      text.labelLarge!, Look.standard.theme().primaryTextTheme.bodyMedium!,
    ];
    for (final style in styles) {
      final named = [style.fontFamily, ...?style.fontFamilyFallback];
      expect(bundledFonts.keys, containsAll(named), reason: '$named');
    }
    for (final file in bundledFonts.values.expand((files) => files)) {
      expect(File(file).existsSync(), isTrue, reason: file);
    }
  });

  // Without a family of this name the web engine fetches one at startup,
  // whatever the theme says.
  test('the web engine\'s default family is bundled', () {
    expect(bundledFonts.keys, contains('Roboto'));
  });

  testWidgets('the opening screen draws only from bundled fonts', (
    tester,
  ) async {
    await pumpApp(tester);
    // The simulation's mark is outside ASCII, so this proves something.
    expect(find.textContaining('·'), findsWidgets);
    expect(undrawable(tester), isEmpty);
  });

  testWidgets('note tooltips draw from bundled fonts in the overlay', (
    tester,
  ) async {
    const title = 'Meetup notes · #dev';
    await tester.pumpWidget(
      MaterialApp(
        theme: Look.standard.theme(),
        home: const Center(child: Hint(title, child: Text('Notes'))),
      ),
    );
    await tester.longPress(find.text('Notes'));
    await tester.pumpAndSettle();
    expect(find.text(title), findsOneWidget);
    expect(undrawable(tester), isEmpty);
  });

  testWidgets('every reaction on offer is in the bundled emoji font', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    say(store, '#general', 'm1', 'hello');
    await tester.pump();
    await tester.tap(byId('actions:#general:m1'));
    await tester.pumpAndSettle();
    for (final emoji in reactionChoices) {
      expect(find.text(emoji), findsOneWidget);
      for (final style in [
        Lalia.mono,
        Look.standard.theme().textTheme.bodyMedium!,
      ]) {
        final named = [?style.fontFamily, ...?style.fontFamilyFallback];
        expect(emoji.runes.every((r) => drawable(r, named)), isTrue);
      }
    }
    expect(undrawable(tester), isEmpty);
  });

  testWidgets(
    'a reply\'s arrow and a sent heart are drawn from bundled fonts',
    (tester) async {
      final store = await pumpApp(tester);
      say(store, '#general', 'm1', 'on my way ❤️ 👍🏽');
      say(store, '#general', 'm2', 'see you there', reply: 'm1');
      await tester.pump();
      expect(find.textContaining('↳'), findsOneWidget);
      expect(undrawable(tester), isEmpty);
    },
  );

  testWidgets('a character no bundled font has is noticed', (tester) async {
    final store = await pumpApp(tester);
    say(store, '#general', 'm1', '你好');
    await tester.pump();
    expect(undrawable(tester), [
      startsWith('U+4F60 in "你好"'),
      startsWith('U+597D in "你好"'),
    ]);
  });

  testWidgets('a style naming a font that is not bundled is noticed', (
    tester,
  ) async {
    await tester.pumpWidget(
      MaterialApp(
        theme: Look.standard.theme(),
        home: const Text('–', style: TextStyle(fontFamily: 'monospace')),
      ),
    );
    expect(undrawable(tester), [startsWith('U+2013')]);
  });

  testWidgets(
    'a greeting beside the name wraps once at most',
    (tester) async {
      await tester.runAsync(() async {
        for (final family in {
          Lalia.mono.fontFamily!,
          Lalia.chat(true).fontFamily!,
        }) {
          final loader = FontLoader(family);
          for (final asset in bundledFonts[family]!) {
            loader.addFont(rootBundle.load(asset));
          }
          await loader.load();
        }
      });
      final store = await pumpApp(tester);
      const text = 'Save it for after the game?';
      say(store, '#general', 'm', text, author: 'Christy');
      for (final width in [320.0, 360.0, 370.0, 380.0, 410.0]) {
        tester.view.physicalSize = Size(width, 720);
        await tester.pumpAndSettle();
        final author = tester.getRect(find.text('<Christy>'));
        final words = tester.getRect(find.text(text));
        if (words.top == author.top) {
          expect(
            words.height,
            lessThanOrEqualTo(2 * lineHeight),
            reason: 'wrapped inline at $width',
          );
        } else {
          expect(words.left, author.left);
        }
      }
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );
}
