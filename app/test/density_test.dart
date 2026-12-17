// The compact look: a message is as high as its text, a header is one
// line, and an item's chrome and its lines of log fill its box exactly.

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/links.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/pane.dart';
import 'package:lalia/ui/scenario.dart';
import 'package:lalia/ui/store.dart';

import 'support/app.dart';

Finder msg(String chat, String id) => byId('msg:$chat:$id');

Finder log(String chat) =>
    find.descendant(of: pane(chat), matching: find.byType(Log));

/// #dev with [under] stacked below it, in a window whose strip gives the
/// column exactly [lines] lines of log and chrome, at 25 pixels each.
Future<Store> stackOf(
  WidgetTester tester,
  List<String> under, {
  required int lines,
}) async {
  final store = await pumpApp(tester, size: const Size(1280, 1100));
  store.dispatch(const SelectChat('#dev'));
  await tester.pump();
  await tester.pump();
  final bars =
      tester.getSize(find.byType(TitleBar)).height +
      tester.getSize(find.byType(ScenarioBar)).height;
  tester.view.physicalSize = Size(
    1280,
    16 + bars + composerHeight + lineHeight * lines,
  );
  for (final chat in under) {
    store.dispatch(SelectChat(chat, beside: true));
    store.dispatch(const Consume());
  }
  await tester.pump();
  await tester.pump();
  await tester.pump();
  return store;
}

void main() {
  final desktop = TargetPlatformVariant.only(TargetPlatform.linux);

  testWidgets('a one-line message is one line high, with nothing between it '
      'and the next, whatever it carries at its end', (tester) async {
    final store = await pumpApp(tester, wallClock: () => 1);
    for (var i = 0; i < 3; i++) {
      say(store, '#general', 'm$i', 'line $i');
    }
    // One of our own, waiting to be sent, says so on its own line.
    await tester.enterText(composer('#general'), 'on my way');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    await tester.pump();
    final rows = store.state.rowsOf('#general');
    expect(rows, hasLength(4));
    expect(find.text('Queued on this device'), findsOneWidget);
    final rects = [for (final r in rows) tester.getRect(msg('#general', r.id))];
    for (final (i, r) in rects.indexed) {
      expect(r.height, lineHeight, reason: 'row $i');
      if (i > 0) expect(r.top, rects[i - 1].bottom, reason: 'row $i');
    }
    // Its menu is on the line, not under it.
    final menu = tester.getRect(byId('actions:#general:m0'));
    expect(menu.top, greaterThanOrEqualTo(rects.first.top));
    expect(menu.bottom, lessThanOrEqualTo(rects.first.bottom));
    expect(tester.takeException(), isNull);
  });

  testWidgets('a message that wraps is as many lines high as its text', (
    tester,
  ) async {
    final store = await pumpApp(tester, size: const Size(1000, 800));
    say(store, '#general', 'long', List.filled(60, 'word').join(' '));
    await tester.pump();
    final height = tester.getSize(msg('#general', 'long')).height;
    expect(height, greaterThan(lineHeight));
    expect(height % lineHeight, 0);
  });

  for (final each in const [6, 9]) {
    testWidgets('a stacked item with $each lines of log shows $each '
        'one-line messages, and its chrome is the rest of its box', (
      tester,
    ) async {
      final store = await stackOf(tester, const [
        '@mira',
      ], lines: 2 * (each + itemChromeLines));
      final column = store.state.activeSpace.column!;
      expect(store.state.heights(column), [each, each]);
      for (final chat in const ['#dev', '@mira']) {
        for (var i = 0; i < each; i++) {
          say(store, chat, 'm$i', 'line $i');
        }
      }
      await tester.pump();
      await tester.pump();
      await tester.pump();
      for (final chat in const ['#dev', '@mira']) {
        final view = tester.getRect(log(chat));
        for (var i = 0; i < each; i++) {
          final row = tester.getRect(msg(chat, 'm$i'));
          expect(row.top, greaterThanOrEqualTo(view.top), reason: '$chat $i');
          expect(
            row.bottom,
            lessThanOrEqualTo(view.bottom),
            reason: '$chat $i',
          );
        }
      }
      // The lower item's box is its divider and its pane: the lines of
      // its log and exactly the lines the model counts for chrome.
      final box = tester.getSize(pane('@mira')).height + StackDivider.height;
      expect(box, (each + itemChromeLines) * lineHeight);
      expect(
        tester.getSize(log('@mira')).height - logPadding,
        each * lineHeight,
      );
      expect(tester.takeException(), isNull);
    }, variant: desktop);
  }

  testWidgets('three items stack from the height that gives each six lines, '
      'and fold a pixel below it', (tester) async {
    // Six lines of log and three of chrome per pane, one composer below.
    const lines = 3 * (6 + 3);
    final store = await stackOf(tester, const [
      '@mira',
      '#music',
    ], lines: lines);
    expect(store.state.heights(store.state.activeSpace.column!), [6, 6, 6]);
    expect(find.byType(PaneView), findsNWidgets(3));
    final size = tester.view.physicalSize;
    final top = tester.getRect(pane('#dev')).top;
    final bottom = tester.getRect(pane('#music')).bottom;
    expect(bottom - top, lines * 25);
    expect(tester.getRect(find.byType(ScenarioBar)).top - bottom, 64);
    tester.view.physicalSize = Size(size.width, size.height - 1);
    await tester.pump();
    await tester.pump();
    expect(find.byType(PaneView), findsOneWidget);
    expect(find.text('1/3'), findsOneWidget);
    tester.view.physicalSize = size;
    await tester.pump();
    await tester.pump();
    expect(find.byType(PaneView), findsNWidgets(3));
    expect(store.state.heights(store.state.activeSpace.column!), [6, 6, 6]);
  }, variant: desktop);

  testWidgets(
    'a header is one line: number, name and kind side by side',
    (tester) async {
      final handle = tester.ensureSemantics();
      await pumpApp(tester);
      await tester.tap(byId('chat:@mira'));
      await tester.pump();
      await tester.pump();
      Finder inHeader(String text) =>
          find.descendant(of: pane('@mira'), matching: find.text(text)).first;
      final number = tester.getRect(inHeader('07'));
      final name = tester.getRect(inHeader('@mira'));
      final kind = tester.getRect(inHeader('Direct message · Private'));
      // Touch targets take 48 dp, plus the line separating the log.
      final height = defaultTargetPlatform == TargetPlatform.android
          ? 49.0
          : headerHeight;
      expect(number.right, lessThanOrEqualTo(name.left));
      expect(name.right, lessThanOrEqualTo(kind.left));
      for (final r in [number, kind]) {
        expect(r.top, lessThan(name.bottom));
        expect(r.bottom, greaterThan(name.top));
      }
      expect(
        kind.bottom,
        lessThanOrEqualTo(tester.getRect(pane('@mira')).top + height),
      );
      expect(
        tester.getRect(log('@mira')).top,
        tester.getRect(pane('@mira')).top + height,
      );
      // Said to assistive technology as before.
      expect(
        find.bySemanticsLabel(RegExp('Direct message · Private')),
        findsWidgets,
      );
      handle.dispose();
    },
    variant: TargetPlatformVariant({
      TargetPlatform.android,
      TargetPlatform.linux,
    }),
  );

  for (final draft in const ['', 'a draft']) {
    testWidgets('one stationary composer spans both columns and keeps '
        'the addressed draft "$draft"', (tester) async {
      await pumpApp(tester);
      await openBeside(tester, '#dev');
      if (draft.isNotEmpty) {
        await tester.enterText(composer('#general'), draft);
        await tester.pump();
      }
      final left = tester.getRect(pane('#general'));
      final right = tester.getRect(pane('#dev'));
      final bar = find.byType(Composer);
      expect(bar, findsOneWidget);
      expect(
        find.ancestor(of: bar, matching: find.byType(PaneView)),
        findsNothing,
      );
      final within = tester.getRect(bar);
      expect(within.left, left.left);
      expect(within.right, right.right);
      expect(left.bottom, right.bottom);
      expect(within.top - left.bottom, 8);
      final destination = tester.getRect(
        textIn('destination:#general', '#general'),
      );
      final send = tester.getRect(byId('send:#general'));
      final field = tester.getRect(composer('#general'));
      expect(destination.right, lessThan(field.left));
      expect(within.right - send.right, inInclusiveRange(0, 28));
      expect(send.left - field.right, inInclusiveRange(0, 12));
      expect(field.width, greaterThan(150));
      // Typing underneath another column must not switch destinations.
      await tester.tapAt(Offset(right.center.dx, within.center.dy));
      await tester.pumpAndSettle();
      expect(typingIn(tester), ['#general']);
      expect(
        tester.widget<TextField>(composer('#general')).controller!.text,
        draft,
      );
      await tester.tapAt(right.center);
      await tester.pumpAndSettle();
      expect(typingIn(tester), ['#dev']);
      expect(tester.getRect(bar), within);
      expect(textIn('destination:#dev', '#dev'), findsOneWidget);
      expect(
        tester.widget<TextField>(composer('#dev')).controller!.text,
        isEmpty,
      );
      await tester.tapAt(left.center);
      await tester.pumpAndSettle();
      expect(
        tester.widget<TextField>(composer('#general')).controller!.text,
        draft,
      );
    });
  }

  testWidgets('focusing a shared note hides the chat composer even with '
      'a chat beside it', (tester) async {
    final store = await pumpApp(tester);
    store.dispatch(const OpenNote('#dev', 'notes', beside: true));
    await tester.pump();
    await tester.pump();
    expect(composer('#general'), findsOneWidget);
    final note = noteLink('#dev', 'notes');
    store.dispatch(FocusItem(note));
    await tester.pump();
    await tester.pump();
    expect(typingIn(tester), [note]);
    expect(pane('#general'), findsOneWidget);
    expect(find.byType(Composer), findsNothing);
    store.dispatch(const FocusItem('#general'));
    await tester.pump();
    await tester.pump();
    expect(typingIn(tester), ['#general']);
    expect(find.byType(Composer), findsOneWidget);
  });

  testWidgets('the caret of an empty composer stands clear of its '
      'placeholder', (tester) async {
    await pumpApp(tester);
    final field = tester.getRect(composer('#general'));
    final caret = tester.widget<TextField>(composer('#general')).cursorWidth;
    final hint = tester.getRect(find.text('Message #general'));
    expect(hint.left - field.left, greaterThanOrEqualTo(caret + 2));
  });

  testWidgets('the brand mark is drawn, not a character a font may lack', (
    tester,
  ) async {
    await pumpApp(tester);
    expect(find.textContaining('◆'), findsNothing);
    expect(find.byKey(const ValueKey('brand')), findsOneWidget);
    expect(find.text('Lalia'), findsOneWidget);
  });
}
