// N02, stacks: conversations one above the other in a column, driven
// with the keys and the mouse as a person would.

import 'dart:math';

import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart' hide Badge;
import 'package:flutter/semantics.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/pane.dart';
import 'package:lalia/ui/scenario.dart';
import 'package:lalia/ui/sidebar.dart';
import 'package:lalia/ui/store.dart';

import 'support/app.dart';
import 'support/invariants.dart';

/// A window tall enough for a stack of three and wide enough for three
/// columns.
const tall = Size(1600, 1100);

/// The window with #dev in its one column and focused.
Future<Store> withDev(
  WidgetTester tester, {
  Size size = tall,
  bool passOn = false,
}) async {
  final store = await pumpApp(tester, size: size, passOn: passOn);
  await tester.tap(byId('chat:#dev'));
  await tester.pump();
  await tester.pump();
  return store;
}

/// #dev with @mira stacked under it, and #dev focused.
Future<Store> stacked(
  WidgetTester tester, {
  Size size = tall,
  bool passOn = false,
}) async {
  final store = await withDev(tester, size: size, passOn: passOn);
  await openBeside(tester, '@mira');
  await alt(tester, LogicalKeyboardKey.bracketLeft);
  expect(arrangement(store.state), [
    [
      ['#dev', '@mira'],
    ],
  ]);
  return store;
}

Rect rect(WidgetTester tester, String chat) => tester.getRect(pane(chat));

double logHeight(WidgetTester tester, String chat) => tester
    .getSize(find.descendant(of: pane(chat), matching: find.byType(Log)))
    .height;

/// Address the composer to [chat] and let the keyboard follow.
Future<void> focusItem(WidgetTester tester, Store store, String chat) async {
  store.dispatch(FocusItem(chat));
  await tester.pump();
  await tester.pump();
  expect(typingIn(tester), [chat]);
}

/// The conversations whose panes are drawn, left to right.
List<String> shown(WidgetTester tester) => [
  for (final p in tester.widgetList<PaneView>(find.byType(PaneView))) p.chat,
];

Finder badge(String chat) =>
    find.descendant(of: pane(chat), matching: find.byType(Badge));

/// The name in the header of [chat]'s pane, which drags its column.
Finder title(String chat) =>
    find.descendant(of: pane(chat), matching: find.text(chat)).first;

/// Where a column dropped is stacked under the column ending in [chat].
Finder lowerEdge(String chat) => find.byKey(ValueKey('stack-under:$chat'));

/// Drags the column of [chat] by its header and drops it at [to].
Future<void> dragHeader(WidgetTester tester, String chat, Offset to) async {
  final drag = await tester.startGesture(tester.getCenter(title(chat)));
  await tester.pump();
  await drag.moveBy(const Offset(0, 30));
  await tester.pump();
  await drag.moveTo(to);
  await tester.pump();
  await drag.up();
  await tester.pump();
  await tester.pump();
}

/// Six lines of the log's text and the padding around them.
const sixLines = 6 * lineHeight + logPadding;

Finder _messages(String chat) => find.byWidgetPredicate(
  (widget) =>
      widget is Semantics &&
      (widget.properties.identifier?.startsWith('msg:$chat:') ?? false),
);

void main() {
  final desktop = TargetPlatformVariant.only(TargetPlatform.linux);

  testWidgets('a pane stays itself where it goes, and only what touches it '
      'draws it again', (tester) async {
    final store = await withDev(tester);
    await openBeside(tester, '@mira');
    await openBeside(tester, '#music');
    await tester.pumpAndSettle();
    const open = ['#dev', '@mira', '#music'];
    Finder log(String chat) => find.byWidgetPredicate(
      (widget) => widget is Log && widget.chat == chat,
    );
    Map<String, Object> states() => {
      for (final chat in open) chat: tester.state(log(chat)),
    };
    Future<Set<String>> drawnBy(Future<void> Function() change) async {
      final before = {for (final chat in open) chat: tester.widget(log(chat))};
      await change();
      await tester.pumpAndSettle();
      return {
        for (final chat in open)
          if (tester.widget(log(chat)) != before[chat]) chat,
      };
    }

    final first = states();
    final active = store.state.activeChat!;
    expect(
      await drawnBy(() async => say(store, '#dev', 'new', 'hello there')),
      {'#dev'},
    );
    expect(find.text('hello there'), findsOneWidget);
    expect(
      await drawnBy(() => tester.enterText(composer(active), 'half a word')),
      {active},
    );
    final next = open.firstWhere((chat) => chat != active);
    expect(await drawnBy(() async => store.dispatch(FocusItem(next))), {
      active,
      next,
    });
    store.dispatch(const FocusItem('#dev'));
    for (var i = 0; i < 60; i++) {
      say(store, '#dev', 'line $i', 'line $i');
    }
    await tester.pumpAndSettle();
    await tester.drag(log('#dev'), const Offset(0, 400));
    await tester.pumpAndSettle();
    // Where the reader is: how far it is scrolled, and the first whole line.
    (double, String) place() {
      final top = tester.getTopLeft(log('#dev')).dy;
      final lines = {
        for (final e in _messages('#dev').evaluate())
          tester.getTopLeft(find.byElementPredicate((it) => it == e)).dy:
              (e.widget as Semantics).properties.identifier!,
      };
      final scroll = tester.state<ScrollableState>(
        find
            .descendant(of: log('#dev'), matching: find.byType(Scrollable))
            .first,
      );
      return (
        scroll.position.pixels,
        lines[lines.keys.where((y) => y >= top).reduce(min)]!,
      );
    }

    final read = place();
    expect(read.$2, isNot(contains('line 59')));
    say(store, '@mira', 'elsewhere', 'news for another chat');
    await tester.pumpAndSettle();
    expect(place(), read);
    for (final key in const [
      LogicalKeyboardKey.bracketLeft,
      LogicalKeyboardKey.bracketRight,
    ]) {
      final before = arrangement(store.state);
      await alt(tester, key);
      await tester.pumpAndSettle();
      expect(arrangement(store.state), isNot(before));
      expect(states(), first);
      expect(place().$2, read.$2);
    }
    expect(place(), read);
    store.dispatch(const OpenOverview());
    await tester.pumpAndSettle();
    final before = arrangement(store.state);
    store.dispatch(ReorderColumn(before[0][0][0], before[0][2][0]));
    await tester.pumpAndSettle();
    expect(arrangement(store.state), isNot(before));
    expect(states(), first);
    expect(place(), read);
  }, variant: desktop);

  testWidgets('Alt+[ puts the column on the right under the focused one, '
      'splits the height evenly and leaves focus where it was', (tester) async {
    final store = await withDev(tester);
    await openBeside(tester, '@mira');
    await openBeside(tester, '#music');
    expect(arrangement(store.state), [
      [
        ['#dev'],
        ['#music'],
        ['@mira'],
      ],
    ]);
    expect(rect(tester, '#music').left, rect(tester, '#dev').right + 8);
    await alt(tester, LogicalKeyboardKey.bracketLeft);
    expect(arrangement(store.state), [
      [
        ['#dev', '#music'],
        ['@mira'],
      ],
    ]);
    final top = rect(tester, '#dev');
    final under = rect(tester, '#music');
    expect(under.left, top.left);
    expect(under.width, top.width);
    expect(under.top, greaterThan(top.bottom));
    // Evenly, to within the odd line and the divider between them.
    expect((top.height - under.height).abs(), lessThan(40));
    expect(rect(tester, '@mira').left, top.right + 8);
    expect(rect(tester, '@mira').height, greaterThan(1.9 * top.height));
    expect(typingIn(tester), ['#dev']);
    checkScreen(tester, store.state, 'stacked');
  });

  testWidgets('Alt+[ with no column on the right changes nothing', (
    tester,
  ) async {
    final store = await stacked(tester);
    final before = rect(tester, '#dev');
    await alt(tester, LogicalKeyboardKey.bracketLeft);
    expect(arrangement(store.state), [
      [
        ['#dev', '@mira'],
      ],
    ]);
    expect(rect(tester, '#dev'), before);
    expect(typingIn(tester), ['#dev']);
  });

  testWidgets('a stack takes a third item and no fourth', (tester) async {
    final store = await stacked(tester);
    await openBeside(tester, '#music');
    await openBeside(tester, '#design');
    await alt(tester, LogicalKeyboardKey.bracketLeft);
    expect(arrangement(store.state), [
      [
        ['#dev', '@mira', '#design'],
        ['#music'],
      ],
    ]);
    await alt(tester, LogicalKeyboardKey.bracketLeft);
    expect(arrangement(store.state), [
      [
        ['#dev', '@mira', '#design'],
        ['#music'],
      ],
    ]);
    expect(rect(tester, '#music').left, rect(tester, '#dev').right + 8);
    checkScreen(tester, store.state, 'three and one');
  });

  testWidgets('the header button stacks a column under the one on its left, '
      'and is offered only where that can be done', (tester) async {
    final store = await withDev(tester);
    // Nothing is on the left of the first column.
    expect(byHint('Stack under #dev'), findsNothing);
    await openBeside(tester, '@mira');
    // The buttons are the active item's: clicking @mira brings them.
    expect(byHint('Stack under #dev'), findsNothing);
    await tester.tap(find.text('Start the conversation').last);
    await tester.pump();
    await tester.pump();
    expect(store.state.activeChat, '@mira');
    await tester.tap(byHint('Stack under #dev'));
    await tester.pump();
    await tester.pump();
    expect(arrangement(store.state), [
      [
        ['#dev', '@mira'],
      ],
    ]);
    // Whoever clicked keeps the keyboard.
    expect(typingIn(tester), ['@mira']);
    expect(rect(tester, '@mira').top, greaterThan(rect(tester, '#dev').bottom));
    checkScreen(tester, store.state, 'stacked by button');
  });

  testWidgets('a column dragged by its header and dropped on another\'s '
      'lower edge is stacked under it, and focus stays where it was', (
    tester,
  ) async {
    final store = await withDev(tester);
    await openBeside(tester, '@mira');
    await openBeside(tester, '#music');
    final drag = await tester.startGesture(tester.getCenter(title('@mira')));
    await tester.pump();
    await drag.moveBy(const Offset(0, 30));
    await tester.pump();
    // Held over the middle of a column it is offered nothing; the lower
    // edge says what a drop there does.
    await drag.moveTo(rect(tester, '#dev').center);
    await tester.pump();
    expect(find.text('Stack under #dev'), findsNothing);
    await drag.moveTo(tester.getCenter(lowerEdge('#dev')));
    await tester.pump();
    expect(find.text('Stack under #dev'), findsOneWidget);
    await drag.up();
    await tester.pump();
    await tester.pump();
    expect(arrangement(store.state), [
      [
        ['#dev', '@mira'],
        ['#music'],
      ],
    ]);
    expect(find.text('Stack under #dev'), findsNothing);
    expect(rect(tester, '@mira').top, greaterThan(rect(tester, '#dev').bottom));
    expect(rect(tester, '@mira').left, rect(tester, '#dev').left);
    expect(typingIn(tester), ['#dev']);
    checkScreen(tester, store.state, 'stacked by a drop');
    // A stack is dragged whole by any of its headers, and joins as many
    // as there is room for.
    await dragHeader(tester, '@mira', tester.getCenter(lowerEdge('#music')));
    expect(arrangement(store.state), [
      [
        ['#music', '#dev', '@mira'],
      ],
    ]);
    expect(typingIn(tester), ['#dev']);
    checkScreen(tester, store.state, 'a stack dropped');
  });

  testWidgets('a column dropped away from a lower edge, on its own or on a '
      'full stack stays where it is', (tester) async {
    final store = await stacked(tester);
    await openBeside(tester, '#music');
    await alt(tester, LogicalKeyboardKey.bracketLeft);
    await openBeside(tester, '#design');
    final before = arrangement(store.state);
    expect(before, [
      [
        ['#dev', '@mira', '#music'],
        ['#design'],
      ],
    ]);
    for (final to in [
      rect(tester, '#dev').center,
      tester.getCenter(lowerEdge('#design')),
      tester.getCenter(lowerEdge('#music')),
    ]) {
      await dragHeader(tester, '#design', to);
      expect(arrangement(store.state), before, reason: '$to');
    }
    expect(typingIn(tester), ['#dev']);
    // A click through the drop target reaches the pane and addresses
    // the composer to it.
    await tester.tapAt(tester.getCenter(lowerEdge('#design')));
    await tester.pump();
    await tester.pump();
    expect(typingIn(tester), ['#design']);
    checkScreen(tester, store.state, 'nothing stacked');
  });

  testWidgets('a pane moves with the pointer resting on it and its tooltip '
      'showing', (tester) async {
    final store = await withDev(tester);
    await openBeside(tester, '@mira');
    final pointer = TestPointer(1, PointerDeviceKind.mouse);
    await tester.sendEventToBinding(
      pointer.hover(tester.getCenter(title('@mira'))),
    );
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 100));
    expect(
      find.text('Drag onto the lower edge of a column to stack'),
      findsOneWidget,
    );
    await alt(tester, LogicalKeyboardKey.bracketLeft);
    expect(tester.takeException(), isNull);
    await alt(tester, LogicalKeyboardKey.arrowDown);
    await alt(tester, LogicalKeyboardKey.bracketRight);
    expect(tester.takeException(), isNull);
    expect(arrangement(store.state), [
      [
        ['#dev'],
        ['@mira'],
      ],
    ]);
    checkScreen(tester, store.state, 'moved under the pointer');
  });

  testWidgets('a window one column wide offers no header to drag', (
    tester,
  ) async {
    await stacked(tester, size: const Size(900, 1100));
    expect(find.byType(Draggable<String>), findsNothing);
  });

  testWidgets('a full stack on the left offers no room', (tester) async {
    final store = await stacked(tester);
    await openBeside(tester, '#music');
    await alt(tester, LogicalKeyboardKey.bracketLeft);
    await openBeside(tester, '#design');
    await tester.tap(
      find.descendant(of: pane('#design'), matching: find.byType(Log)),
    );
    await tester.pump();
    await tester.pump();
    expect(store.state.activeChat, '#design');
    expect(byHint(RegExp('^Stack under')), findsNothing);
  });

  testWidgets('Alt+Up and Alt+Down address the composer to each item, and '
      'each keeps its own draft and selection (N02 check)', (tester) async {
    final store = await stacked(tester);
    await alt(tester, LogicalKeyboardKey.arrowDown);
    expect(store.state.activeChat, '@mira');
    expect(typingIn(tester), ['@mira']);
    // Select a word in @mira's draft.
    await tester.enterText(composer('@mira'), 'bring the saw');
    await tester.pump();
    await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
    for (var i = 0; i < 3; i++) {
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowLeft);
    }
    await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
    await tester.pump();
    TextSelection selection() =>
        tester.widget<TextField>(composer('@mira')).controller!.selection;
    expect(selection().textInside('bring the saw'), 'saw');

    await alt(tester, LogicalKeyboardKey.arrowUp);
    expect(store.state.activeChat, '#dev');
    expect(typingIn(tester), ['#dev']);
    expect(textIn('destination:#dev', '#dev'), findsOneWidget);
    // What is typed now goes to #dev and nowhere else.
    tester.testTextInput.enterText('hi');
    await tester.pump();
    expect(store.state.conv('#dev').draft, 'hi');
    expect(store.state.conv('@mira').draft, 'bring the saw');

    await alt(tester, LogicalKeyboardKey.arrowDown);
    expect(typingIn(tester), ['@mira']);
    expect(textIn('destination:@mira', '@mira'), findsOneWidget);
    expect(selection().textInside('bring the saw'), 'saw');
    expect(composer('#dev'), findsNothing);
    expect(store.state.conv('@mira').draft, 'bring the saw');
    expect(store.state.conv('#dev').draft, 'hi');

    // Past the ends of the stack focus stays on the last item.
    await alt(tester, LogicalKeyboardKey.arrowDown);
    expect(typingIn(tester), ['@mira']);
    await alt(tester, LogicalKeyboardKey.arrowUp);
    await alt(tester, LogicalKeyboardKey.arrowUp);
    expect(typingIn(tester), ['#dev']);
    expect(tester.widget<TextField>(composer('#dev')).controller!.text, 'hi');
    checkScreen(tester, store.state, 'after moving about the stack');
  });

  testWidgets('a post in the item without focus leaves its badge until that '
      'item is focused at its latest line (N02 check)', (tester) async {
    final store = await stacked(tester);
    await alt(tester, LogicalKeyboardKey.arrowDown);
    say(store, '#dev', 'p1', 'are the notes ready?');
    await tester.pump();
    await tester.pump();
    // Its line is on screen and it still counts as unread.
    expect(find.text('are the notes ready?').hitTestable(), findsOneWidget);
    expect(
      find.descendant(of: badge('#dev'), matching: find.text('1')),
      findsOneWidget,
    );
    expect(badge('@mira'), findsNothing);
    expect(typingIn(tester), ['@mira']);
    // Overview and coming back do not read it.
    await chord(tester, LogicalKeyboardKey.space, control: true);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pump();
    await tester.pump();
    expect(store.state.conv('#dev').unread, 1);
    expect(badge('#dev'), findsOneWidget);
    await alt(tester, LogicalKeyboardKey.arrowUp);
    expect(store.state.conv('#dev').unread, 0);
    expect(badge('#dev'), findsNothing);
  });

  testWidgets('focusing an item scrolled above its latest line does not '
      'read it', (tester) async {
    final store = await stacked(tester);
    for (var i = 0; i < 40; i++) {
      say(store, '#dev', 'm$i', 'line $i');
    }
    await tester.pump();
    await tester.pump();
    await tester.drag(
      find.descendant(of: pane('#dev'), matching: find.byType(Log)),
      const Offset(0, 300),
    );
    await tester.pump();
    expect(store.state.conv('#dev').atEnd, isFalse);
    await alt(tester, LogicalKeyboardKey.arrowDown);
    say(store, '#dev', 'late', 'one more');
    await tester.pump();
    await alt(tester, LogicalKeyboardKey.arrowUp);
    expect(typingIn(tester), ['#dev']);
    expect(store.state.conv('#dev').unread, 1);
    expect(find.text('1 new message'), findsOneWidget);
    await tester.tap(byId('latest:#dev'));
    await tester.pumpAndSettle();
    expect(store.state.conv('#dev').unread, 0);
  });

  testWidgets('Alt+Shift+Down and Alt+Shift+Up resize the focused item', (
    tester,
  ) async {
    final store = await stacked(tester);
    final before = rect(tester, '#dev');
    final under = rect(tester, '@mira');
    await alt(tester, LogicalKeyboardKey.arrowDown, shift: true);
    final grown = rect(tester, '#dev');
    expect(grown.height, greaterThan(before.height + 20));
    expect(grown.top, before.top);
    expect(rect(tester, '@mira').bottom, under.bottom);
    expect(rect(tester, '@mira').height, lessThan(under.height - 20));
    expect(typingIn(tester), ['#dev']);
    await alt(tester, LogicalKeyboardKey.arrowUp, shift: true);
    expect(rect(tester, '#dev').height, closeTo(before.height, 0.01));
    checkScreen(tester, store.state, 'resized');
  });

  testWidgets('dragging the divider resizes both items, never below six '
      'lines of log, and the heights are remembered', (tester) async {
    final store = await stacked(tester);
    for (var i = 0; i < 30; i++) {
      say(store, '#dev', 'd$i', 'line $i');
      say(store, '@mira', 'm$i', 'line $i');
    }
    await tester.pump();
    await tester.pump();
    final before = rect(tester, '#dev');
    await tester.drag(byId('divider:#dev'), const Offset(0, 200));
    await tester.pump();
    await tester.pump();
    // It follows the pointer to within a line.
    expect(rect(tester, '#dev').height, closeTo(before.height + 200, 30));
    expect(typingIn(tester), ['#dev']);

    // Far past the end: the item below keeps its six lines.
    await tester.drag(byId('divider:#dev'), const Offset(0, 3000));
    await tester.pump();
    await tester.pump();
    expect(logHeight(tester, '@mira'), greaterThanOrEqualTo(sixLines));
    expect(logHeight(tester, '@mira'), lessThan(sixLines + 60));
    expect(tester.takeException(), isNull);
    await tester.drag(byId('divider:#dev'), const Offset(0, -3000));
    await tester.pump();
    await tester.pump();
    expect(logHeight(tester, '#dev'), greaterThanOrEqualTo(sixLines));
    expect(logHeight(tester, '#dev'), lessThan(sixLines + 60));
    final small = rect(tester, '#dev');

    // Another conversation in the item, another space, Overview: the
    // divider is where it was left.
    // The sidebar scrolls now that it lists the notes too.
    await tester.ensureVisible(byId('chat:#music'));
    await tester.pump();
    await tester.tap(byId('chat:#music'));
    await tester.pump();
    await tester.pump();
    expect(rect(tester, '#music'), small);
    await alt(tester, LogicalKeyboardKey.slash);
    await chord(tester, LogicalKeyboardKey.space, control: true);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pump();
    await tester.pump();
    expect(rect(tester, '#dev'), small);
    checkScreen(tester, store.state, 'after dragging');
  });

  testWidgets('the divider can be moved by assistive technology', (
    tester,
  ) async {
    final handle = tester.ensureSemantics();
    final store = await stacked(tester);
    final before = rect(tester, '#dev');
    final node = tester.getSemantics(byId('divider:#dev'));
    expect(node.label, 'Resize #dev and @mira');
    expect(node.value, endsWith(' lines'));
    tester.semantics.increase(
      find.semantics.byPredicate((n) => n.identifier == 'divider:#dev'),
    );
    await tester.pump();
    await tester.pump();
    expect(rect(tester, '#dev').height, greaterThan(before.height + 20));
    expect(store.state.activeChat, '#dev');
    handle.dispose();
  });

  testWidgets('Alt+] gives the focused item its own column on the right and '
      'it keeps focus', (tester) async {
    final store = await stacked(tester);
    await openBeside(tester, '#music');
    await alt(tester, LogicalKeyboardKey.bracketRight);
    expect(arrangement(store.state), [
      [
        ['@mira'],
        ['#dev'],
        ['#music'],
      ],
    ]);
    expect(typingIn(tester), ['#dev']);
    expect(rect(tester, '#dev').left, rect(tester, '@mira').right + 8);
    expect(rect(tester, '#dev').height, rect(tester, '@mira').height);
    // A column of one has nothing to expel.
    await alt(tester, LogicalKeyboardKey.bracketRight);
    expect(arrangement(store.state), [
      [
        ['@mira'],
        ['#dev'],
        ['#music'],
      ],
    ]);
    checkScreen(tester, store.state, 'expelled');
  });

  testWidgets('a log stays at its latest line while its item moves to '
      'another column', (tester) async {
    final store = await stacked(tester);
    for (var i = 0; i < 60; i++) {
      say(store, '#dev', 'm$i', 'line $i');
    }
    await tester.pumpAndSettle();
    expect(find.text('line 59').hitTestable(), findsOneWidget);
    // The very next frame: no flash of the top of the history.
    await chord(tester, LogicalKeyboardKey.bracketRight, alt: true);
    expect(rect(tester, '#dev').left, rect(tester, '@mira').right + 8);
    expect(find.text('line 59').hitTestable(), findsOneWidget);
    expect(find.text('line 0'), findsNothing);
    expect(typingIn(tester), ['#dev']);
  });

  testWidgets('the header button moves the item to its own column, and is '
      'not offered to a column of one', (tester) async {
    final store = await withDev(tester);
    expect(byHint('Move to its own column'), findsNothing);
    await openBeside(tester, '@mira');
    await alt(tester, LogicalKeyboardKey.bracketLeft);
    await tester.enterText(composer('#dev'), 'kept');
    await tester.tap(byHint('Move to its own column'));
    await tester.pump();
    await tester.pump();
    expect(arrangement(store.state), [
      [
        ['@mira'],
        ['#dev'],
      ],
    ]);
    expect(typingIn(tester), ['#dev']);
    expect(tester.widget<TextField>(composer('#dev')).controller!.text, 'kept');
    expect(byHint('Move to its own column'), findsNothing);
  });

  testWidgets('closing an item lets the other fill the column and take focus', (
    tester,
  ) async {
    final store = await stacked(tester);
    await openBeside(tester, '#music');
    await tester.enterText(composer('#dev'), 'not lost');
    await tester.pump();
    final column = rect(tester, '#music');
    await tester.tap(byHint('Close #dev'));
    await tester.pump();
    await tester.pump();
    expect(arrangement(store.state), [
      [
        ['@mira'],
        ['#music'],
      ],
    ]);
    expect(pane('#dev'), findsNothing);
    expect(rect(tester, '@mira').height, column.height);
    expect(rect(tester, '@mira').top, column.top);
    expect(typingIn(tester), ['@mira']);
    expect(byId('divider:#dev'), findsNothing);
    // What was being typed in the closed item is still its own.
    expect(store.state.conv('#dev').draft, 'not lost');
    // Closing the unfocused item of a stack leaves focus alone.
    await alt(tester, LogicalKeyboardKey.bracketLeft);
    await tester.tap(byHint('Close #music'));
    await tester.pump();
    await tester.pump();
    expect(typingIn(tester), ['@mira']);
    // The last item in the window cannot be closed.
    expect(byHint('Close @mira'), findsNothing);
    checkScreen(tester, store.state, 'closed');
  });

  testWidgets('Tab never readdresses the composer to another item', (
    tester,
  ) async {
    final store = await stacked(tester);
    for (var i = 0; i < 30; i++) {
      await tester.sendKeyEvent(LogicalKeyboardKey.tab);
      await tester.pump();
      expect(composer('#dev'), findsOneWidget, reason: 'tab $i');
      expect(composer('@mira'), findsNothing, reason: 'tab $i');
    }
    expect(store.state.activeChat, '#dev');
  });

  testWidgets('Overview shows a stack as one column with its items in order', (
    tester,
  ) async {
    final handle = tester.ensureSemantics();
    final store = await stacked(tester);
    await openBeside(tester, '#music');
    await chord(tester, LogicalKeyboardKey.space, control: true);
    await tester.pump();
    expect(
      tester.getSemantics(byId('overview-column:#dev')).label,
      'Column #dev, @mira',
    );
    expect(
      tester.getSemantics(byId('overview-column:#music')).label,
      'Column #music',
    );
    final top = tester.getRect(byId('overview:#dev'));
    final under = tester.getRect(byId('overview:@mira'));
    final beside = tester.getRect(byId('overview:#music'));
    expect(under.left, top.left);
    expect(under.top, greaterThanOrEqualTo(top.bottom));
    expect(beside.left, greaterThan(top.right));
    expect(beside.top, top.top);
    // A card focuses its item within the stack.
    await tester.tap(byId('overview:@mira'));
    await tester.pump();
    await tester.pump();
    expect(store.state.dialog, isNull);
    expect(typingIn(tester), ['@mira']);
    handle.dispose();
  });

  testWidgets('a window too short for the stack shows its focused item, '
      'says where it is in the stack, and Alt+Down shows the next', (
    tester,
  ) async {
    final store = await stacked(tester, size: const Size(1280, 480));
    expect(pane('#dev'), findsOneWidget);
    expect(pane('@mira'), findsNothing);
    expect(find.text('1/2'), findsOneWidget);
    await alt(tester, LogicalKeyboardKey.arrowDown);
    expect(pane('#dev'), findsNothing);
    expect(typingIn(tester), ['@mira']);
    expect(find.text('2/2'), findsOneWidget);
    checkScreen(tester, store.state, 'folded');
    // Given the height, both show again.
    tester.view.physicalSize = tall;
    await tester.pump();
    await tester.pump();
    expect(pane('#dev'), findsOneWidget);
    expect(find.textContaining(RegExp(r'^\d/\d$')), findsNothing);
    expect(typingIn(tester), ['@mira']);
    checkScreen(tester, store.state, 'unfolded');
  });

  testWidgets('a phone shows the active item alone and reaches the others '
      'through Overview', (tester) async {
    final handle = tester.ensureSemantics();
    final store = await pumpApp(tester, size: const Size(320, 640));
    await alt(tester, LogicalKeyboardKey.digit3);
    await alt(tester, LogicalKeyboardKey.digit7, shift: true);
    await alt(tester, LogicalKeyboardKey.bracketLeft);
    expect(arrangement(store.state), [
      [
        ['#dev', '@mira'],
      ],
    ]);
    expect(find.byType(PaneView), findsOneWidget);
    expect(typingIn(tester), ['#dev']);
    // No buttons for arranging what cannot be seen.
    expect(byHint('Move to its own column'), findsNothing);
    await tester.tap(byHint('Overview'));
    await tester.pump();
    expect(tester.takeException(), isNull);
    await tester.tap(byId('overview:@mira'));
    await tester.pump();
    await tester.pump();
    expect(find.byType(PaneView), findsOneWidget);
    expect(typingIn(tester), ['@mira']);
    checkScreen(tester, store.state, 'phone');
    handle.dispose();
  });

  testWidgets(
    'widening the window reveals a pane but keeps the active draft and '
    'its focusable buttons',
    (tester) async {
      final store = await pumpApp(tester, size: const Size(940, 700));
      await tester.enterText(composer('#general'), 'hi');
      await openBeside(tester, '#dev');
      await alt(tester, LogicalKeyboardKey.arrowRight);
      await tester.enterText(composer('#dev'), 'here');
      await tester.pump();
      expect(shown(tester), ['#dev']);
      expect(store.state.canSubmit('#general'), isFalse);
      expect(exposedIds(tester), isNot(contains('send:#general')));
      expect(exposedIds(tester), isNot(contains('emoji:#general')));

      tester.view.physicalSize = const Size(1280, 800);
      // The frame that reveals the pane and the one after the size report.
      for (var frame = 0; frame < 2; frame++) {
        await tester.pump();
        expect(shown(tester), ['#general', '#dev']);
        expect(composer('#general'), findsNothing);
        expect(exposedIds(tester), isNot(contains('send:#general')));
        expect(exposedIds(tester), isNot(contains('emoji:#general')));
        expect(focusActions(tester, 'send:#dev'), 1);
        expect(focusActions(tester, 'emoji:#dev'), 1);
        expectButtonName(tester, byId('emoji:#dev'), 'Insert emoji in #dev');
        expect(clickedWithoutFocus(tester), isEmpty);
      }
      expect(typingIn(tester), ['#dev']);
      expect(
        tester.widget<TextField>(composer('#dev')).controller!.text,
        'here',
      );
      await focusItem(tester, store, '#general');
      expect(
        tester.widget<TextField>(composer('#general')).controller!.text,
        'hi',
      );
      expect(focusActions(tester, 'send:#general'), 1);
      expect(focusActions(tester, 'emoji:#general'), 1);
      expect(clickedWithoutFocus(tester), isEmpty);
    },
    variant: desktop,
  );

  /// #dev, #design, #music and @mira in a strip that shows two of them.
  Future<Store> strip(WidgetTester tester) async {
    final store = await withDev(tester, size: const Size(1280, 800));
    for (final chat in const ['@mira', '#music', '#design']) {
      await openBeside(tester, chat);
    }
    expect(shown(tester), ['#dev', '#design']);
    return store;
  }

  testWidgets('peeks reveal a neighbour without mounting a hidden log', (
    tester,
  ) async {
    final store = await strip(tester);
    final peek = byId('peek:#music');
    expect(tester.getSize(peek).width, inInclusiveRange(24, 40));
    expect(pane('#music'), findsNothing);
    await tester.enterText(composer('#dev'), 'unfinished');
    await tester.tap(peek);
    await tester.pump();
    final start = rect(tester, '#design').left;
    await tester.pump(const Duration(milliseconds: 60));
    final midway = rect(tester, '#design').left;
    await tester.pumpAndSettle();
    expect(midway, lessThan(start));
    expect(midway, greaterThan(rect(tester, '#design').left));
    expect(typingIn(tester), ['#music']);
    expect(pane('#dev'), findsNothing);
    await tester.tap(byId('peek:#dev'));
    await tester.pumpAndSettle();
    expect(typingIn(tester), ['#dev']);
    expect(store.state.conv('#dev').draft, 'unfinished');
    checkScreen(tester, store.state, 'back from peek');
  }, variant: desktop);

  testWidgets('a lone chat fills the window, also after it is maximized', (
    tester,
  ) async {
    await withDev(tester, size: const Size(1280, 800));
    final strip = find.byKey(const ValueKey('strip')).last;
    for (final size in const [Size(1280, 800), Size(2560, 1400)]) {
      tester.view.physicalSize = size;
      await tester.pumpAndSettle();
      expect(shown(tester), ['#dev']);
      expect(rect(tester, '#dev').left, tester.getRect(strip).left);
      expect(rect(tester, '#dev').right, tester.getRect(strip).right);
    }
    await alt(tester, LogicalKeyboardKey.keyW);
    expect(
      rect(tester, '#dev').width,
      closeTo(tester.getSize(strip).width / 2, 1),
    );
  }, variant: desktop);

  testWidgets(
    'width presets follow focus, yield to narrow windows and Open beside',
    (tester) async {
      final store = await strip(tester);
      await alt(tester, LogicalKeyboardKey.keyW);
      expect(
        rect(tester, '#dev').width,
        closeTo(2 * rect(tester, '#design').width, 1),
      );
      await tester.tap(byId('pane-actions:#dev'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Cycle column width'));
      await tester.pumpAndSettle();
      expect(shown(tester), ['#dev']);
      expect(byId('peek:#design'), findsOneWidget);
      tester.view.physicalSize = const Size(370, 720);
      await tester.pumpAndSettle();
      expect(byId('peek:#design'), findsNothing);
      expect(rect(tester, '#dev').width, greaterThan(340));
      await alt(tester, LogicalKeyboardKey.keyW);
      tester.view.physicalSize = const Size(1280, 680);
      await tester.pumpAndSettle();
      expect(shown(tester), ['#dev']);
      await tester.tap(byId('chat:#general'), buttons: kSecondaryMouseButton);
      await tester.pumpAndSettle();
      await tester.tap(find.text('Open beside'));
      await tester.pumpAndSettle();
      expect(shown(tester), ['#dev', '#general']);
      expect(rect(tester, '#dev').width, rect(tester, '#general').width);
      checkScreen(tester, store.state, 'beside a full column');
    },
    variant: desktop,
  );

  testWidgets('mouse buttons follow visits in just the active pane', (
    tester,
  ) async {
    final store = await strip(tester);
    await focusItem(tester, store, '#design');
    store.dispatch(const SelectChat('#general'));
    await tester.pumpAndSettle();
    expect(shown(tester), ['#dev', '#general']);
    for (final (buttons, chat) in [
      (kBackMouseButton, '#design'),
      (kBackMouseButton, '#design'),
      (kForwardMouseButton | kPrimaryButton, '#design'),
      (kForwardMouseButton, '#general'),
      (kForwardMouseButton, '#general'),
    ]) {
      await tester.tapAt(
        const Offset(10, 10),
        kind: PointerDeviceKind.mouse,
        buttons: buttons,
      );
      await tester.pumpAndSettle();
      expect(typingIn(tester), [chat]);
      expect(shown(tester), ['#dev', chat]);
    }
  });

  testWidgets('Alt+Left and Alt+Right move the keyboard to the neighbouring '
      'column, and the strip scrolls only to show it', (tester) async {
    final store = await strip(tester);
    await alt(tester, LogicalKeyboardKey.arrowLeft);
    expect(typingIn(tester), ['#dev']);
    await alt(tester, LogicalKeyboardKey.arrowRight);
    expect(typingIn(tester), ['#design']);
    expect(shown(tester), ['#dev', '#design']);
    await alt(tester, LogicalKeyboardKey.arrowRight);
    expect(typingIn(tester), ['#music']);
    expect(shown(tester), ['#design', '#music']);
    await alt(tester, LogicalKeyboardKey.arrowRight);
    await alt(tester, LogicalKeyboardKey.arrowRight);
    expect(typingIn(tester), ['@mira']);
    expect(shown(tester), ['#music', '@mira']);
    await alt(tester, LogicalKeyboardKey.arrowLeft);
    expect(typingIn(tester), ['#music']);
    expect(shown(tester), ['#music', '@mira']);
    await tester.pumpAndSettle();
    checkScreen(tester, store.state, 'along the strip');
  });

  testWidgets('a wheel turned sideways scrolls the strip a column for each '
      'notch, and one turned up or down leaves it alone', (tester) async {
    final store = await strip(tester);
    final pointer = TestPointer(1, PointerDeviceKind.mouse);
    Future<void> turn(Offset by) async {
      await tester.sendEventToBinding(pointer.scroll(by));
      await tester.pump();
      await tester.pump();
    }

    await tester.sendEventToBinding(
      pointer.hover(
        tester.getCenter(
          find.descendant(of: pane('#dev'), matching: find.byType(Log)),
        ),
      ),
    );
    await turn(const Offset(0, stripNotch));
    expect(shown(tester), ['#dev', '#design']);
    // Small turns add up to a column.
    await turn(const Offset(stripNotch / 2, 0));
    expect(shown(tester), ['#dev', '#design']);
    await turn(const Offset(stripNotch / 2, 0));
    expect(shown(tester), ['#design', '#music']);
    // Focus left the screen with #dev: the nearest column has it.
    expect(typingIn(tester), ['#design']);
    await turn(const Offset(5 * stripNotch, 0));
    expect(shown(tester), ['#music', '@mira']);
    expect(typingIn(tester), ['#music']);
    await turn(const Offset(-stripNotch, 0));
    expect(shown(tester), ['#design', '#music']);
    expect(typingIn(tester), ['#music']);
    // An ordinary wheel does it with Shift held.
    await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
    await turn(const Offset(0, -stripNotch));
    await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
    expect(shown(tester), ['#dev', '#design']);
    expect(typingIn(tester), ['#design']);
    checkScreen(tester, store.state, 'scrolled');
  });

  /// #dev over @mira in a window that leaves each exactly [each] lines.
  Future<Store> sixEach(WidgetTester tester, {int each = 6}) async {
    final store = await stacked(tester);
    final bars =
        tester.getSize(find.byType(TitleBar)).height +
        tester.getSize(find.byType(ScenarioBar)).height;
    tester.view.physicalSize = Size(
      1280,
      16 + bars + composerHeight + lineHeight * 2 * (each + itemChromeLines),
    );
    await tester.pump();
    await tester.pump();
    expect(store.state.heights(store.state.activeSpace.column!), [each, each]);
    return store;
  }

  testWidgets('what is typed before the frame after Alt+Down goes to the '
      'item that has just become the active one', (tester) async {
    final store = await stacked(tester, passOn: true);
    await tester.enterText(composer('#dev'), 'for the channel');
    await tester.pump();
    await tester.sendKeyDownEvent(LogicalKeyboardKey.altLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.altLeft);
    expect(store.state.activeChat, '@mira');
    // No frame yet: the platform is still editing #dev's draft.
    tester.testTextInput.updateEditingValue(
      const TextEditingValue(
        text: 'for the channelx',
        selection: TextSelection.collapsed(offset: 16),
      ),
    );
    expect(store.state.conv('@mira').draft, 'x');
    expect(store.state.conv('#dev').draft, 'for the channel');
    await tester.pump();
    await tester.pump();
    expect(typingIn(tester), ['@mira']);
  });

  /// #dev over @mira with a draft in #dev, Alt+Down pressed and no frame
  /// since: the composer is still showing #dev's draft.
  Future<Store> inGap(
    WidgetTester tester, {
    String here = 'for the channel',
    TextSelection? selection,
    bool passOn = true,
    Size size = tall,
    String there = '',
    int caret = 0,
    int? extent,
  }) async {
    final store = await stacked(tester, size: size, passOn: passOn);
    store.dispatch(DraftChanged('@mira', there, caret, extent ?? caret));
    await tester.enterText(composer('#dev'), here);
    if (selection != null) {
      tester.testTextInput.updateEditingValue(
        TextEditingValue(text: here, selection: selection),
      );
    }
    await tester.pump();
    await tester.sendKeyDownEvent(LogicalKeyboardKey.altLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.altLeft);
    expect(store.state.activeChat, '@mira');
    return store;
  }

  void arrives(
    WidgetTester tester,
    String text,
    int caret, {
    TextRange? composing,
  }) => tester.testTextInput.updateEditingValue(
    TextEditingValue(
      text: text,
      selection: TextSelection.collapsed(offset: caret),
      composing: composing ?? TextRange.empty,
    ),
  );

  testWidgets('what is typed over a selection before the frame after '
      'Alt+Down goes to the new item and replaces nothing in the old', (
    tester,
  ) async {
    final store = await inGap(
      tester,
      selection: const TextSelection(baseOffset: 8, extentOffset: 15),
    );
    arrives(tester, 'for the x', 9);
    expect(store.state.conv('@mira').draft, 'x');
    expect(store.state.conv('#dev').draft, 'for the channel');
    await tester.pump();
    await tester.pump();
    expect(typingIn(tester), ['@mira']);
    await focusItem(tester, store, '#dev');
    expect(
      tester.widget<TextField>(composer('#dev')).controller!.text,
      'for the channel',
    );
  });

  testWidgets('what is pasted before the frame after Alt+Down goes whole to '
      'the new item', (tester) async {
    final store = await inGap(tester);
    arrives(tester, 'for the channeltwo\nlines', 24);
    expect(store.state.conv('@mira').draft, 'two\nlines');
    expect(store.state.conv('#dev').draft, 'for the channel');
    expect(store.state.core.rows, isEmpty);
  });

  const channel = TextSelection(baseOffset: 8, extentOffset: 15);

  for (final (what, selection, text, caret, there, at, want) in const [
    (
      'letters that begin as the selection does',
      channel,
      'for the cat',
      11,
      '',
      0,
      'cat',
    ),
    (
      'letters that begin and end as it does',
      channel,
      'for the cl',
      10,
      '',
      0,
      'cl',
    ),
    (
      'a letter over the whole draft',
      TextSelection(baseOffset: 0, extentOffset: 15),
      'q',
      1,
      '',
      0,
      'q',
    ),
    (
      'a paste over the selection',
      channel,
      'for the two\nlines',
      17,
      'so ',
      3,
      'so two\nlines',
    ),
    (
      'BackSpace with nothing passed on',
      null,
      'for the channe',
      14,
      'hello',
      5,
      'hell',
    ),
    ('BackSpace over a selection', channel, 'for the ', 8, 'hello', 5, 'hell'),
    (
      'Delete',
      TextSelection.collapsed(offset: 4),
      'for he channel',
      4,
      'hello',
      0,
      'ello',
    ),
  ]) {
    testWidgets('$what before the frame after Alt+Down is done in the new '
        'item, and the old draft and its selection stay', (tester) async {
      final store = await inGap(
        tester,
        selection: selection,
        there: there,
        caret: at,
      );
      final before = store.state.conv('#dev');
      final (base, extent) = (before.selBase, before.selExtent);
      arrives(tester, text, caret);
      expect(store.state.conv('@mira').draft, want);
      final after = store.state.conv('#dev');
      expect(after.draft, 'for the channel');
      expect((after.selBase, after.selExtent), (base, extent));
      await tester.pump();
      await tester.pump();
      expect(typingIn(tester), ['@mira']);
      await focusItem(tester, store, '#dev');
      expect(
        tester.widget<TextField>(composer('#dev')).controller!.value,
        TextEditingValue(
          text: 'for the channel',
          selection: TextSelection(baseOffset: base, extentOffset: extent),
        ),
      );
    });
  }

  for (final (what, selection, reports, want, caret) in const [
    ('BackSpace', null, [('for the channe', 14)], 'hello ', 6),
    (
      'Delete',
      TextSelection.collapsed(offset: 4),
      [('for he channel', 4)],
      'hello ',
      6,
    ),
    ('a letter', null, [('for the channelx', 16)], 'hello x', 7),
    (
      'BackSpace twice',
      null,
      [('for the channe', 14), ('for the chann', 13)],
      'hello',
      5,
    ),
  ]) {
    testWidgets('$what before the frame after Alt+Down, where the new item '
        'has a selection, does there what it does to a selection', (
      tester,
    ) async {
      final store = await inGap(
        tester,
        selection: selection,
        there: 'hello world',
        caret: 6,
        extent: 11,
      );
      for (final (text, at) in reports) {
        arrives(tester, text, at);
      }
      final there = store.state.conv('@mira');
      expect(there.draft, want);
      expect((there.selBase, there.selExtent), (caret, caret));
      expect(store.state.conv('#dev').draft, 'for the channel');
    });
  }

  // The two keys leave the same text in the old input. Only the caret
  // says which character to delete in the new one.
  for (final (letter, middle) in const [
    ('a', 'y'),
    ('👍🏽', 'e\u0301'),
    ('e\u0301', '👍🏽'),
  ]) {
    for (final key in ['BackSpace', 'Delete']) {
      testWidgets('$key between two $letter before focus follows Alt+Down '
          'deletes on the same side in the new item', (tester) async {
        final here = '$letter$letter';
        final at = TextSelection.collapsed(offset: letter.length);
        final store = await inGap(
          tester,
          here: here,
          selection: at,
          there: 'x${middle}z',
          caret: 1 + middle.length,
        );
        final back = key == 'BackSpace';
        arrives(tester, letter, back ? 0 : letter.length);
        final want = back ? 'xz' : 'x$middle';
        final caret = back ? 1 : want.length;
        await tester.pump();
        await tester.pump();
        expect(typingIn(tester), ['@mira']);
        final there = store.state.conv('@mira');
        expect(there.draft, want);
        expect((there.selBase, there.selExtent), (caret, caret));
        expect(
          tester.widget<TextField>(composer('@mira')).controller!.value,
          TextEditingValue(
            text: want,
            selection: TextSelection.collapsed(offset: caret),
          ),
        );
        await focusItem(tester, store, '#dev');
        expect(
          tester.widget<TextField>(composer('#dev')).controller!.value,
          TextEditingValue(text: here, selection: at),
        );
      });
    }
  }

  testWidgets('typing the selected text before focus follows Alt+Down '
      'leaves the caret after it for the next key', (tester) async {
    final store = await inGap(tester, there: 'xyz', caret: 2, extent: 1);
    arrives(tester, 'for the channely', 16);
    await tester.pump();
    await tester.pump();
    expect(typingIn(tester), ['@mira']);
    final field = tester.widget<TextField>(composer('@mira')).controller!;
    expect(field.selection, const TextSelection.collapsed(offset: 2));
    final at = field.selection;
    arrives(
      tester,
      field.text.replaceRange(at.start, at.end, '!'),
      at.start + 1,
    );
    expect(store.state.conv('@mira').draft, 'xy!z');
  });

  testWidgets('when edits before focus follows Alt+Down leave the old '
      'text intact its selection is restored too', (tester) async {
    final store = await inGap(tester, selection: channel);
    arrives(tester, 'for the ', 8);
    arrives(tester, 'for the channel', 15);
    await tester.pump();
    await tester.pump();
    expect(store.state.conv('@mira').draft, 'channel');
    await focusItem(tester, store, '#dev');
    expect(
      tester.widget<TextField>(composer('#dev')).controller!.selection,
      channel,
    );
  });

  testWidgets('what an input method commits over a selection before the '
      'frame after Alt+Down goes to the new item', (tester) async {
    final store = await inGap(tester, selection: channel);
    arrives(
      tester,
      'for the に',
      9,
      composing: const TextRange(start: 8, end: 9),
    );
    arrives(tester, 'for the 日', 9);
    expect(store.state.conv('@mira').draft, '日');
    expect(store.state.conv('#dev').draft, 'for the channel');
  });

  testWidgets('what an input method composes before the frame after '
      'Alt+Down goes to the new item when it is committed, once', (
    tester,
  ) async {
    final store = await inGap(tester);
    arrives(
      tester,
      'for the channelに',
      16,
      composing: const TextRange(start: 15, end: 16),
    );
    expect(store.state.conv('@mira').draft, '');
    arrives(tester, 'for the channel日', 16);
    expect(store.state.conv('@mira').draft, '日');
    expect(store.state.conv('#dev').draft, 'for the channel');
    await tester.pump();
    await tester.pump();
    await focusItem(tester, store, '#dev');
    expect(
      tester.widget<TextField>(composer('#dev')).controller!.text,
      'for the channel',
    );
  });

  testWidgets('the platform reports the whole text each time: what was '
      'passed on is not passed on again with the next key', (tester) async {
    final store = await inGap(tester);
    arrives(tester, 'for the channelx', 16);
    arrives(tester, 'for the channelxy', 17);
    // BackSpace takes back the last letter passed on, not the old
    // draft's own, and held longer nothing of the old draft at all.
    arrives(tester, 'for the channelx', 16);
    arrives(tester, 'for the channelxz', 17);
    expect(store.state.conv('@mira').draft, 'xz');
    arrives(tester, 'for the channelx', 16);
    arrives(tester, 'for the channel', 15);
    arrives(tester, 'for the channe', 14);
    expect(store.state.conv('@mira').draft, '');
    expect(store.state.conv('#dev').draft, 'for the channel');
  });

  testWidgets('where keys are kept in order by the platform nothing is '
      'passed on or taken back', (tester) async {
    final store = await inGap(tester, passOn: false);
    arrives(tester, 'for the channelx', 16);
    expect(store.state.conv('#dev').draft, 'for the channelx');
    expect(store.state.conv('@mira').draft, '');
  });

  testWidgets('what is typed after two changes of the active item before a '
      'frame goes to the last one', (tester) async {
    final store = await inGap(tester);
    store.dispatch(const SelectChat('#general'));
    expect(store.state.activeChat, '#general');
    arrives(tester, 'for the channelx', 16);
    expect(store.state.conv('#general').draft, 'x');
    expect(store.state.conv('@mira').draft, '');
    expect(store.state.conv('#dev').draft, 'for the channel');
    await tester.pump();
    await tester.pump();
    expect(typingGoesTo(tester, '#general'), isTrue);
  });

  testWidgets('what is typed before the frame after Alt+Down in a folded '
      'stack, where the item left goes out of sight, goes to the new item', (
    tester,
  ) async {
    final store = await inGap(tester, size: const Size(1280, 480));
    expect(store.state.visible('#dev'), isFalse);
    arrives(tester, 'for the channelx', 16);
    expect(store.state.conv('@mira').draft, 'x');
    expect(store.state.conv('#dev').draft, 'for the channel');
    await tester.pump();
    await tester.pump();
    expect(typingIn(tester), ['@mira']);
  });

  testWidgets('Enter after what is typed before the frame after Alt+Down '
      'sends it in the new item, and nothing from the old', (tester) async {
    final store = await inGap(tester);
    arrives(tester, 'for the channelx', 16);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    expect(store.state.conv('#dev').draft, 'for the channel');
    expect(store.state.conv('@mira').draft, '');
    expect([for (final r in store.state.rowsOf('@mira')) r.text], ['x']);
    expect(store.state.rowsOf('#dev'), isEmpty);
  });

  testWidgets('Alt+Up straight after Alt+Down leaves what is typed next in '
      'the item gone back to', (tester) async {
    final store = await inGap(tester);
    await tester.sendKeyDownEvent(LogicalKeyboardKey.altLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowUp);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.altLeft);
    expect(store.state.activeChat, '#dev');
    arrives(tester, 'for the channelx', 16);
    expect(store.state.conv('#dev').draft, 'for the channelx');
    expect(store.state.conv('@mira').draft, '');
  });

  testWidgets('Enter pressed before the frame after Alt+Down sends nothing '
      'from the item that just lost the keyboard', (tester) async {
    final store = await stacked(tester);
    await tester.enterText(composer('#dev'), 'for the channel');
    await tester.pump();
    expect(typingIn(tester), ['#dev']);
    // No frame between the keys: the composer still shows #dev's draft
    // when Enter arrives.
    await tester.sendKeyDownEvent(LogicalKeyboardKey.altLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.altLeft);
    expect(store.state.activeChat, '@mira');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    expect(store.state.core.rows, isEmpty);
    expect(store.state.pending, isEmpty);
    expect(store.state.conv('#dev').draft, 'for the channel');
    await tester.pump();
    await tester.pump();
    // Enter sends to @mira. Send reaches #dev only after switching back.
    expect(typingIn(tester), ['@mira']);
    expect(byId('send:#dev'), findsNothing);
    await tester.enterText(composer('@mira'), 'for mira');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(
      [for (final r in store.state.core.rows) (r.chat, r.text)],
      [('@mira', 'for mira')],
    );
    await focusItem(tester, store, '#dev');
    expect(
      tester.widget<TextField>(composer('#dev')).controller!.text,
      'for the channel',
    );
    await tester.tap(byHint('Send to #dev'));
    await tester.pump();
    expect(
      [for (final r in store.state.core.rows) (r.chat, r.text)],
      [('@mira', 'for mira'), ('#dev', 'for the channel')],
    );
  });

  testWidgets('"Open beside" from the last column on screen shows the new '
      'column', (tester) async {
    final store = await withDev(tester, size: const Size(1280, 800));
    await openBeside(tester, '@mira');
    await tester.tap(
      find.descendant(of: pane('@mira'), matching: find.byType(Log)),
    );
    await tester.pump();
    await tester.pump();
    expect(typingIn(tester), ['@mira']);
    await tester.tap(byHint('Open beside'));
    await tester.pump();
    await tester.tap(byId('picker:#music'));
    await tester.pump();
    await tester.pump();
    expect(shown(tester), ['@mira', '#music']);
    expect(typingIn(tester), ['@mira']);
    await tester.pumpAndSettle();
    checkScreen(tester, store.state, 'opened beside the last column');
  });

  testWidgets('a folded stack says where its item is even in a header too '
      'narrow for the rest', (tester) async {
    await pumpApp(tester, size: const Size(320, 640));
    await alt(tester, LogicalKeyboardKey.digit3);
    await alt(tester, LogicalKeyboardKey.digit7, shift: true);
    await alt(tester, LogicalKeyboardKey.bracketLeft);
    await alt(tester, LogicalKeyboardKey.arrowDown);
    final where = find.descendant(
      of: pane('@mira'),
      matching: find.text('2/2'),
    );
    final text = tester.widget<Text>(where);
    expect(text.semanticsLabel, '2 of 2 in stack');
    final painter = TextPainter(
      text: TextSpan(text: text.data, style: text.style),
      textDirection: TextDirection.ltr,
    )..layout();
    addTearDown(painter.dispose);
    // Drawn whole, inside the pane.
    expect(tester.getSize(where).width, greaterThanOrEqualTo(painter.width));
    expect(tester.getRect(where).right, lessThanOrEqualTo(320));
    expect(tester.takeException(), isNull);
  });

  testWidgets('a divider never offers assistive technology fewer than six '
      'lines for either item', (tester) async {
    const lines = 8;
    final handle = tester.ensureSemantics();
    final store = await sixEach(tester, each: lines);
    SemanticsNode node() => tester.getSemantics(byId('divider:#dev'));
    // Down to the least the upper item may have.
    store.dispatch(const MoveDivider(-100, above: '#dev'));
    await tester.pump();
    expect(node().value, '$minItemLines lines');
    expect(node().decreasedValue, isEmpty);
    expect(
      node().getSemanticsData().hasAction(SemanticsAction.decrease),
      isFalse,
    );
    expect(node().increasedValue, '${minItemLines + 1} lines');
    // And up to where the lower item has its least.
    store.dispatch(const MoveDivider(100, above: '#dev'));
    await tester.pump();
    expect(node().value, '${2 * lines - minItemLines} lines');
    expect(node().increasedValue, isEmpty);
    expect(
      node().getSemanticsData().hasAction(SemanticsAction.increase),
      isFalse,
    );
    expect(node().decreasedValue, '${2 * lines - minItemLines - 1} lines');
    handle.dispose();
  }, variant: desktop);

  testWidgets('half a notch of the wheel in one space does not count in '
      'the next', (tester) async {
    final store = await strip(tester);
    store.dispatch(const FocusItem('#dev'));
    for (final chat in const ['#general', '#photos', '@noah']) {
      store.dispatch(SelectChat(chat, beside: true));
    }
    // #dev, @noah, #photos and #general above; three columns below.
    for (final chat in const ['@mira', '#music', '#design']) {
      store.dispatch(FocusItem(chat));
      store.dispatch(const MoveColumn(1));
    }
    store.dispatch(const SwitchSpace(-1));
    store.dispatch(const FocusItem('#dev'));
    await tester.pump();
    await tester.pump();
    expect(shown(tester), ['#dev', '@noah']);
    final pointer = TestPointer(1, PointerDeviceKind.mouse);
    await tester.sendEventToBinding(
      pointer.hover(tester.getCenter(find.byType(Shell))),
    );
    await tester.sendEventToBinding(
      pointer.scroll(const Offset(stripNotch * 0.75, 0)),
    );
    await alt(tester, LogicalKeyboardKey.pageDown);
    await alt(tester, LogicalKeyboardKey.arrowLeft);
    await alt(tester, LogicalKeyboardKey.arrowLeft);
    final below = shown(tester);
    await tester.sendEventToBinding(
      pointer.scroll(const Offset(stripNotch * 0.75, 0)),
    );
    await tester.pump();
    await tester.pump();
    expect(shown(tester), below);
    await tester.sendEventToBinding(
      pointer.scroll(const Offset(stripNotch * 0.25, 0)),
    );
    await tester.pump();
    await tester.pump();
    expect(shown(tester), isNot(below));
    await tester.pumpAndSettle();
    checkScreen(tester, store.state, 'scrolled in the second space');
  });

  testWidgets('a tall draft and a quote leave both logs six lines and '
      'preserve the folding threshold', (tester) async {
    // A window that gives each of two items exactly six lines.
    final store = await sixEach(tester);
    final size = tester.view.physicalSize;
    say(store, '#dev', 'q', 'who brings what?');
    await tester.pump();
    store.dispatch(const Reply('#dev', 'q'));
    const draft = 'one\ntwo\nthree\nfour\nfive\nsix';
    await tester.enterText(composer('#dev'), draft);
    await tester.pump();
    await tester.pump();
    void checkStack() {
      expect(store.state.heights(store.state.activeSpace.column!), [6, 6]);
      expect(shown(tester), ['#dev', '@mira']);
      expect(logHeight(tester, '#dev'), greaterThanOrEqualTo(sixLines));
      expect(logHeight(tester, '@mira'), greaterThanOrEqualTo(sixLines));
      expect(byId('quote:#dev').hitTestable(), findsOneWidget);
      expect(byHint('Cancel reply').hitTestable(), findsOneWidget);
      // The draft scrolls inside the bar below the entire stack.
      final bar = tester.getRect(find.byType(ComposerBar));
      expect(bar.top, rect(tester, '@mira').bottom);
      expect(bar.height, composerHeight);
      final field = tester.getRect(composer('#dev'));
      expect(field.height, greaterThan(0));
      expect(field.top, greaterThanOrEqualTo(bar.top));
      expect(field.bottom, lessThanOrEqualTo(bar.bottom));
      expect(
        tester.widget<TextField>(composer('#dev')).controller!.text,
        draft,
      );
      checkScreen(tester, store.state, 'tall draft');
    }

    checkStack();
    tester.view.physicalSize = Size(size.width, size.height - 1);
    await tester.pump();
    await tester.pump();
    expect(shown(tester), ['#dev']);
    expect(find.text('1/2'), findsOneWidget);
    tester.view.physicalSize = size;
    await tester.pump();
    await tester.pump();
    checkStack();
  }, variant: desktop);

  testWidgets('a multiline draft uses spare height only while the smallest '
      'pane can give it up', (tester) async {
    final store = await sixEach(tester, each: 9);
    final bottom = rect(tester, '@mira').bottom;
    expect(tester.getSize(find.byType(ComposerBar)).height, composerHeight);
    await tester.enterText(composer('#dev'), 'one\ntwo\nthree\nfour');
    await tester.pump();
    await tester.pump();
    expect(store.state.heights(store.state.activeSpace.column!), [9, 9]);
    expect(rect(tester, '@mira').bottom, lessThan(bottom));
    // Leave the *other* pane at the minimum. The draft has to scroll
    // even though the addressed pane now has twelve lines.
    store.dispatch(const MoveDivider(3, above: '#dev'));
    await tester.pump();
    await tester.pump();
    expect(store.state.heights(store.state.activeSpace.column!), [12, 6]);
    expect(logHeight(tester, '@mira'), greaterThanOrEqualTo(sixLines));
    expect(rect(tester, '@mira').bottom, bottom);
    checkScreen(tester, store.state, 'tall draft after resizing');
  }, variant: desktop);

  for (final width in const [320.0, 700.0, 1000.0, 1600.0]) {
    for (final height in const [640.0, 1100.0]) {
      testWidgets('three columns, one a stack of three, fit a window '
          '${width.toInt()} by ${height.toInt()}', (tester) async {
        final handle = tester.ensureSemantics();
        final store = await pumpApp(tester, size: Size(width, height));
        await alt(tester, LogicalKeyboardKey.digit3);
        for (final digit in const [
          LogicalKeyboardKey.digit7,
          LogicalKeyboardKey.digit8,
        ]) {
          await alt(tester, digit, shift: true);
          await alt(tester, LogicalKeyboardKey.bracketLeft);
        }
        await alt(tester, LogicalKeyboardKey.digit2, shift: true);
        await alt(tester, LogicalKeyboardKey.digit4, shift: true);
        expect(arrangement(store.state), [
          [
            ['#dev', '@mira', '@noah'],
            ['#music'],
            ['#design'],
          ],
        ]);
        // Everything a header can carry: a draft, unread, a long name.
        for (final chat in ['#dev', '@mira', '@noah', '#music', '#design']) {
          for (var i = 0; i < 12; i++) {
            say(
              store,
              chat,
              'm$i',
              'a line long enough to wrap in a narrow '
                  'column, number $i',
            );
          }
        }
        await tester.pump();
        await tester.pump();
        expect(tester.takeException(), isNull);
        checkScreen(tester, store.state, 'arranged');
        // Each item in turn, then each column, then Overview.
        for (final key in const [
          LogicalKeyboardKey.arrowDown,
          LogicalKeyboardKey.arrowDown,
          LogicalKeyboardKey.digit4,
          LogicalKeyboardKey.digit2,
          LogicalKeyboardKey.digit8,
        ]) {
          await alt(tester, key);
          await tester.enterText(
            composer(store.state.activeChat!),
            'a draft that is being written here',
          );
          await tester.pumpAndSettle();
          expect(tester.takeException(), isNull, reason: key.keyLabel);
          checkScreen(tester, store.state, key.keyLabel);
        }
        await chord(tester, LogicalKeyboardKey.space, control: true);
        await tester.pump();
        expect(tester.takeException(), isNull, reason: 'Overview');
        checkScreen(tester, store.state, 'Overview');
        handle.dispose();
      });
    }
  }
}
