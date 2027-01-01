import 'dart:convert';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/ui/licenses.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/theme.dart';

import 'support/app.dart';
import 'support/fonts.dart';
import 'support/shared_peer.dart';

void main() {
  setUpAll(loadPackedFonts);
  TestWidgetsFlutterBinding.ensureInitialized();

  setUpAll(() async {
    // Asset I/O runs outside widget tests' fake clock. Replay the real
    // entries on a stream created inside each test, not cached futures
    // whose callbacks will run after the test returns.
    registerFontLicenses();
    final fonts = await LicenseRegistry.licenses.toList();
    LicenseRegistry.reset();
    // The test binding omits the SDK's NOTICES collector.
    final project = File('LICENSE').readAsStringSync();
    LicenseRegistry.addLicense(
      () => Stream.fromIterable([
        LicenseEntryWithLineBreaks(['lalia'], project),
        const LicenseEntryWithLineBreaks(['example'], 'First notice'),
        const LicenseEntryWithLineBreaks(['example'], 'Second notice'),
        ...fonts,
      ]),
    );
  });
  tearDownAll(LicenseRegistry.reset);

  test('the app license is identical to the repository license', () {
    expect(
      File('LICENSE').readAsBytesSync(),
      File('../LICENSE').readAsBytesSync(),
    );
  });

  test('source and notices include Flutter’s verbatim lalia license', () async {
    final bytes = await rootBundle.load('NOTICES.Z');
    final notices = utf8.decode(gzip.decode(Uint8List.sublistView(bytes)));
    expect(
      notices.contains('lalia\n\n${File('LICENSE').readAsStringSync()}'),
      isTrue,
    );
  });

  test(
    'each bundled family has the full license from its font directory',
    () async {
      final licenses = await LicenseRegistry.licenses.toList();
      final files = {
        'DejaVu Sans': 'DejaVu',
        'DejaVu Sans Mono': 'DejaVu',
        'Noto Color Emoji': 'NotoColorEmoji',
        'Roboto': 'Roboto',
      };
      const private = ['Concourse', 'Heliotrope', 'Triplicate'];
      expect([
        ...files.keys,
        if (Lalia.privateFonts) ...private,
      ], unorderedEquals(bundledFonts.keys));
      if (Lalia.privateFonts) {
        for (final family in private) {
          final entry = licenses
              .whereType<LicenseEntryWithLineBreaks>()
              .singleWhere((e) => e.packages.contains(family));
          expect(entry.text, contains('Copyright Matthew Butterick'));
          expect(entry.text, contains("'$family' is a trademark"));
        }
      }
      for (final MapEntry(key: family, value: file) in files.entries) {
        final entry = licenses.singleWhere((e) => e.packages.contains(family));
        expect(
          entry,
          isA<LicenseEntryWithLineBreaks>().having(
            (e) => e.text,
            family,
            File('fonts/$file-LICENSE.txt').readAsStringSync(),
          ),
        );
      }
      // Flutter adds this font via uses-material-design, separately
      // from the text families listed under fonts in pubspec.yaml.
      expect(
        licenses
            .whereType<LicenseEntryWithLineBreaks>()
            .where((e) => e.packages.contains('Material Icons'))
            .map((e) => e.text),
        contains(File('fonts/MaterialIcons-LICENSE.txt').readAsStringSync()),
      );
    },
  );

  testWidgets('Material Icons shows its attribution and the SDK’s CC BY text', (
    tester,
  ) async {
    await tester.pumpWidget(
      const MaterialApp(home: Scaffold(body: LicensesButton())),
    );
    await tester.tap(byId('licenses'));
    await tester.pumpAndSettle();
    final icons = find.text('Material Icons');
    await tester.scrollUntilVisible(
      icons,
      300,
      scrollable: find
          .descendant(
            of: find.byType(ListView),
            matching: find.byType(Scrollable),
          )
          .first,
    );
    await tester.pumpAndSettle();
    await tester.tap(icons);
    await tester.pumpAndSettle();
    expect(find.textContaining('Copyright 2019 Google LLC.'), findsOneWidget);
    expect(find.textContaining('includes the unmodified font'), findsOneWidget);
    expect(
      find.textContaining(
        'Creative Commons Attribution 4.0 International Public License',
      ),
      findsOneWidget,
    );
    expect(find.textContaining('Apache License'), findsNothing);
  });

  testWidgets('offline keyboard access and return to an unsent draft', (
    tester,
  ) async {
    final peer = SharedPeer();
    addTearDown(peer.close);
    final store = await pumpApp(tester, core: peer);
    store.dispatch(CoreSnapshot(peer.push({'account': null})));
    await tester.pumpAndSettle();
    expect(store.state.online, isFalse);
    expect(store.state.core.account, isNull);
    final chat = store.state.activeChat!;
    await tester.enterText(composer(chat), 'unsent');
    await tester.pumpAndSettle();
    expect(exposedIds(tester), contains('settings'));

    Future<void> key(LogicalKeyboardKey key) async {
      await tester.sendKeyEvent(key);
      await tester.pumpAndSettle();
    }

    Future<void> tabTo(Finder target) async {
      final seen = <FocusNode?>{};
      while (seen.add(primaryFocus)) {
        if (find
            .descendant(
              of: target,
              matching: find.byElementPredicate(
                (e) => e == primaryFocus?.context,
              ),
            )
            .evaluate()
            .isNotEmpty) {
          return;
        }
        await key(LogicalKeyboardKey.tab);
      }
      fail('Could not reach $target with Tab');
    }

    await tabTo(byId('settings'));
    await key(LogicalKeyboardKey.enter);
    final version = File('pubspec.yaml')
        .readAsLinesSync()
        .singleWhere((line) => line.startsWith('version: '))
        .substring('version: '.length)
        .split('+')
        .first;
    void showsVersion() {
      final labels = tester
          .widgetList<SelectableText>(
            find.descendant(
              of: find.byType(AppVersion),
              matching: find.byType(SelectableText),
            ),
          )
          .map((text) => text.data);
      const build = String.fromEnvironment('LALIA_BUILD');
      expect(labels, [
        'Lalia $version',
        if (build.isNotEmpty) 'built from $build',
      ]);
    }

    showsVersion();
    await tabTo(byId('licenses'));
    await key(LogicalKeyboardKey.enter);
    showsVersion();
    expect(
      find.textContaining('Copyright (C) 2026 Will Kelly'),
      findsOneWidget,
    );
    expect(
      find.textContaining(
        'either version 3 or (at your option) any later version',
      ),
      findsOneWidget,
    );
    expect(find.textContaining('no warranty'), findsOneWidget);
    expect(find.textContaining('missing Lalia’s license text'), findsNothing);
    await tabTo(find.widgetWithText(TextButton, 'Read AGPL-3.0-or-later'));
    await key(LogicalKeyboardKey.enter);
    expect(
      find.textContaining('GNU AFFERO GENERAL PUBLIC LICENSE'),
      findsOneWidget,
    );
    expect(find.textContaining('END OF TERMS AND CONDITIONS'), findsOneWidget);
    await key(LogicalKeyboardKey.escape);
    expect(find.textContaining('github.com/willkelly/lalia'), findsOneWidget);
    await tabTo(find.byType(TextField));
    tester.testTextInput.enterText('EXAMPLE');
    await tester.pumpAndSettle();
    expect(find.text('example'), findsOneWidget);
    expect(find.text('Roboto'), findsNothing);
    await key(LogicalKeyboardKey.tab);
    await key(LogicalKeyboardKey.enter);
    expect(find.text('First notice'), findsOneWidget);
    expect(find.text('Second notice'), findsOneWidget);
    await key(LogicalKeyboardKey.escape);
    expect(find.text('example'), findsOneWidget);
    expect(find.text('First notice'), findsNothing);
    await key(LogicalKeyboardKey.escape);
    expect(store.state.dialog, isA<SettingsDialog>());
    await key(LogicalKeyboardKey.escape);
    expect(typingIn(tester), [chat]);
    expect(store.state.conv(chat).draft, 'unsent');
    expect(store.state.rowsOf(chat), isEmpty);
  });

  testWidgets('font notices scroll at 300% on a narrow screen', (tester) async {
    tester.platformDispatcher.textScaleFactorTestValue = 3;
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    final store = await pumpApp(tester, size: const Size(320, 520));
    store.dispatch(const OpenSettings());
    await tester.pumpAndSettle();
    final entry = byId('licenses');
    await tester.ensureVisible(entry);
    await tester.pumpAndSettle();
    await tester.tap(entry);
    await tester.pumpAndSettle();
    final scrollable = find
        .descendant(
          of: find.byType(ListView),
          matching: find.byType(Scrollable),
        )
        .first;
    for (final target in [
      find.textContaining('THIRD-PARTY.txt'),
      find.text('Noto Color Emoji'),
    ]) {
      await tester.scrollUntilVisible(target, 300, scrollable: scrollable);
    }
    await tester.pumpAndSettle();
    await tester.tap(find.text('Noto Color Emoji'));
    await tester.pumpAndSettle();
    final license = find.textContaining('SIL Open Font License');
    expect(license, findsOneWidget);
    final top = tester.getTopLeft(license).dy;
    await tester.sendKeyEvent(LogicalKeyboardKey.pageDown);
    await tester.pumpAndSettle();
    expect(tester.getTopLeft(license).dy, lessThan(top));
    await tester.tap(find.text('Back'));
    await tester.pumpAndSettle();
    expect(license, findsNothing);
    expect(find.text('Noto Color Emoji'), findsOneWidget);
  });
}
