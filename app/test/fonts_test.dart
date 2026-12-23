// Nothing the app draws may need a font it does not carry: in a browser
// the engine would ask a font server for it, and a chat client must not
// tell a third party that it started or that someone sent a heart.
//
// LALIA_WEB names a built web client (`build/web`) to check as well.

import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/ui/pane.dart';
import 'package:lalia/ui/theme.dart';

import 'support/app.dart';
import 'support/fonts.dart';

void main() {
  test('every font the theme names is bundled', () {
    final text = Lalia.theme().textTheme;
    final styles = [
      Lalia.mono, Lalia.sans, Lalia.document, Lalia.code,
      text.bodyLarge!, text.bodyMedium!, text.titleLarge!, //
      text.labelLarge!, Lalia.theme().primaryTextTheme.bodyMedium!,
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
        theme: Lalia.theme(),
        home: const Center(
          child: Tooltip(message: title, child: Text('Notes')),
        ),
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
      for (final style in [Lalia.mono, Lalia.theme().textTheme.bodyMedium!]) {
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
        theme: Lalia.theme(),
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

  final web = Platform.environment['LALIA_WEB'];
  test(
    'a built web client carries every font the app bundles',
    () {
      final assets = Directory('$web/assets');
      expect(Directory('${assets.path}/private-fonts').existsSync(), isFalse);
      final manifest = {
        for (final {'family': String family, 'fonts': List<Object?> fonts}
            in jsonDecode(
              File('${assets.path}/FontManifest.json').readAsStringSync(),
            ))
          family: [
            for (final font in fonts)
              if (font case {'asset': final String asset}) asset,
          ],
      };
      expect(
        manifest.keys,
        unorderedEquals([...bundledFonts.keys, 'MaterialIcons']),
      );
      for (final MapEntry(key: family, value: files) in bundledFonts.entries) {
        expect(manifest[family], files, reason: family);
      }
      for (final file in manifest.values.expand((files) => files)) {
        final built = File('${assets.path}/$file');
        expect(
          built.existsSync() && built.lengthSync() > 0,
          isTrue,
          reason: file,
        );
      }
    },
    skip: web == null ? 'LALIA_WEB is not set' : null,
  );
}
