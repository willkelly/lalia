// N03, spaces: rows of the window, each with its own strip of columns,
// driven with the keys and the mouse as a person would.

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/ui/pane.dart';
import 'package:lalia/ui/sidebar.dart' show Dot;
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/app.dart';
import 'support/invariants.dart';

const pageUp = LogicalKeyboardKey.pageUp;
const pageDown = LogicalKeyboardKey.pageDown;

/// What the title bar calls the space on screen.
String? spaceShown(WidgetTester tester) => tester
    .widgetList<Text>(
      find.descendant(of: byId('space'), matching: find.byType(Text)),
    )
    .singleOrNull
    ?.data;

Future<void> overview(WidgetTester tester) async {
  await chord(tester, LogicalKeyboardKey.space, control: true);
  await tester.pump();
}

Future<void> escape(WidgetTester tester) async {
  await tester.sendKeyEvent(LogicalKeyboardKey.escape);
  await tester.pump();
  await tester.pump();
}

/// Types [name] into the label of the space numbered [number] in
/// Overview.
Future<void> name(WidgetTester tester, int number, String name) async {
  await tester.enterText(
    find.descendant(
      of: byId('space-name:$number'),
      matching: find.byType(TextField),
    ),
    name,
  );
  await tester.pump();
}

/// #dev and #design in the first space with #dev focused, and #general
/// alone in a second one, which is on screen.
Future<Store> twoSpaces(WidgetTester tester, {Size? size}) async {
  final store = size == null
      ? await pumpApp(tester)
      : await pumpApp(tester, size: size);
  await openBeside(tester, '#design');
  await openBeside(tester, '#dev');
  await alt(tester, pageDown, shift: true);
  expect(arrangement(store.state), [
    [
      ['#dev'],
      ['#design'],
    ],
    [
      ['#general'],
    ],
  ]);
  expect(store.state.space, 1);
  return store;
}

void main() {
  testWidgets('Alt+Page Down and Alt+Page Up show the adjacent space with '
      'the column it had focused', (tester) async {
    final store = await twoSpaces(tester);
    expect(spaceShown(tester), isNull);
    expect(find.text('Space 2'), findsNothing);
    expect(pane('#general'), findsOneWidget);
    expect(pane('#dev'), findsNothing);
    await alt(tester, pageUp);
    expect(spaceShown(tester), isNull);
    expect(find.text('Space 1'), findsNothing);
    expect(pane('#general'), findsNothing);
    expect(typingIn(tester), ['#dev']);
    // Focus the other column here, leave and come back.
    await tester.tap(
      find.descendant(of: pane('#design'), matching: find.byType(Log)),
    );
    await tester.pump();
    await tester.pump();
    expect(typingIn(tester), ['#design']);
    await alt(tester, pageDown);
    expect(typingIn(tester), ['#general']);
    expect(find.byType(PaneView), findsOneWidget);
    await alt(tester, pageUp);
    expect(typingIn(tester), ['#design']);
    expect(pane('#dev'), findsOneWidget);
    checkScreen(tester, store.state, 'back in the first space');
    // There is no space above the first, and only the empty one below
    // the last.
    await alt(tester, pageUp);
    expect(store.state.space, 0);
    await alt(tester, pageDown);
    await alt(tester, pageDown);
    expect(store.state.space, 1);
    expect(typingIn(tester), ['#general']);
    expect(arrangement(store.state), hasLength(2));
  });

  testWidgets('a space returns scrolled to where its strip was', (
    tester,
  ) async {
    // Two columns fit; the space has three.
    final store = await twoSpaces(tester);
    await alt(tester, pageUp);
    await openBeside(tester, '#music');
    await alt(tester, LogicalKeyboardKey.digit2);
    expect(arrangement(store.state).first, [
      ['#dev'],
      ['#music'],
      ['#design'],
    ]);
    expect(pane('#dev'), findsNothing);
    expect(pane('#music'), findsOneWidget);
    expect(typingIn(tester), ['#design']);
    await alt(tester, pageDown);
    await alt(tester, pageUp);
    expect(pane('#dev'), findsNothing);
    expect(pane('#music'), findsOneWidget);
    expect(typingIn(tester), ['#design']);
    await tester.pumpAndSettle();
    checkScreen(tester, store.state, 'scrolled');
  });

  testWidgets('Alt+Shift+Page Down moves the focused stack whole to the next '
      'space and focus goes with it', (tester) async {
    final store = await pumpApp(tester, size: const Size(1280, 1000));
    await openBeside(tester, '#dev');
    await alt(tester, LogicalKeyboardKey.bracketLeft);
    await openBeside(tester, '#design');
    await tester.enterText(composer('#general'), 'comes along');
    await tester.pump();
    await alt(tester, pageDown, shift: true);
    expect(arrangement(store.state), [
      [
        ['#design'],
      ],
      [
        ['#general', '#dev'],
      ],
    ]);
    expect(spaceShown(tester), isNull);
    expect(pane('#dev'), findsOneWidget);
    expect(pane('#design'), findsNothing);
    expect(typingIn(tester), ['#general']);
    expect(
      tester.widget<TextField>(composer('#general')).controller!.text,
      'comes along',
    );
    checkScreen(tester, store.state, 'moved down');
    // And back up, beside what is there.
    await alt(tester, pageUp, shift: true);
    expect(arrangement(store.state), [
      [
        ['#design'],
        ['#general', '#dev'],
      ],
    ]);
    expect(spaceShown(tester), isNull);
    expect(typingIn(tester), ['#general']);
    checkScreen(tester, store.state, 'moved back');
  });

  testWidgets('one empty space always waits at the bottom and no other '
      'empty space is kept', (tester) async {
    final handle = tester.ensureSemantics();
    final store = await pumpApp(tester);
    // A column alone in the last space has nowhere further down to go.
    await alt(tester, pageDown, shift: true);
    expect(arrangement(store.state), [
      [
        ['#general'],
      ],
    ]);
    expect(spaceShown(tester), isNull);
    await openBeside(tester, '#dev');
    await overview(tester);
    expect(
      tester.getSemantics(byId('space:1')).label,
      '#general + 1 more, on screen',
    );
    expect(byId('space:2'), findsNothing);
    expect(store.state.spaces.last.columns, isEmpty);
    expect(byId('space:3'), findsNothing);
    await escape(tester);
    // Moved below the last space, it starts a new one.
    await alt(tester, pageDown, shift: true);
    expect(store.state.activeChat, '#general');
    await overview(tester);
    expect(tester.getSemantics(byId('space:2')).label, '#general, on screen');
    expect(tester.getSemantics(byId('space:3')).label, 'New space');
    expect(byId('space-name:3'), findsNothing);
    await escape(tester);
    // Moved back, the space it leaves empty goes.
    await alt(tester, pageUp, shift: true);
    expect(arrangement(store.state), hasLength(1));
    await overview(tester);
    expect(byId('space:2'), findsNothing);
    expect(store.state.spaces.last.columns, isEmpty);
    expect(byId('space:3'), findsNothing);
    handle.dispose();
  });

  testWidgets('Overview reorders whole columns and closes individual cards', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    await openBeside(tester, '#dev');
    await alt(tester, LogicalKeyboardKey.bracketLeft);
    await openBeside(tester, '#music');
    await tester.tap(byId('overview'));
    await tester.pumpAndSettle();
    final drag = await tester.startGesture(
      tester.getCenter(byId('overview-column:#general')),
    );
    await drag.moveBy(const Offset(30, 0));
    await tester.pump();
    await drag.moveTo(tester.getCenter(byId('overview:#music')));
    await drag.up();
    await tester.pumpAndSettle();
    expect(arrangement(store.state).single, [
      ['#music'],
      ['#general', '#dev'],
    ]);
    expect(store.state.activeChat, '#general');
    await tester.tap(byId('move:#music'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Move right'));
    await tester.pumpAndSettle();
    expect(arrangement(store.state).single, [
      ['#general', '#dev'],
      ['#music'],
    ]);
    final dialog = byId('dialog');
    Finder close(String chat) =>
        find.descendant(of: dialog, matching: find.byTooltip('Close $chat'));
    for (final id in ['#general', '#music']) {
      await tester.tap(close(id));
      await tester.pumpAndSettle();
    }
    expect(close('#dev'), findsNothing);
    await tester.tap(byId('overview:#dev'));
    await tester.pumpAndSettle();
    expect(typingIn(tester), ['#dev']);
    checkScreen(tester, store.state, 'last card');
  });

  testWidgets('in Overview a column dragged by its header to another row '
      'moves there, focus stays, and Escape returns to it', (tester) async {
    final store = await twoSpaces(tester);
    await alt(tester, pageUp);
    await tester.enterText(composer('#dev'), 'still here');
    await tester.pump();
    await overview(tester);
    final drag = await tester.startGesture(
      tester.getCenter(byId('overview-column:#design')),
    );
    await tester.pump();
    await drag.moveBy(const Offset(0, 30));
    await tester.pump();
    await drag.moveTo(tester.getCenter(byId('space:2')));
    await tester.pump();
    await drag.up();
    await tester.pump();
    expect(arrangement(store.state), [
      [
        ['#dev'],
      ],
      [
        ['#general'],
        ['#design'],
      ],
    ]);
    expect(store.state.space, 0);
    expect(store.state.activeChat, '#dev');
    expect(store.state.dialog, isNotNull);
    // The card is drawn in its new row.
    expect(
      tester
          .getRect(byId('space:2'))
          .contains(tester.getCenter(byId('overview:#design'))),
      isTrue,
    );
    await escape(tester);
    expect(typingIn(tester), ['#dev']);
    expect(pane('#design'), findsNothing);
    expect(
      tester.widget<TextField>(composer('#dev')).controller!.text,
      'still here',
    );
    checkScreen(tester, store.state, 'after the drag');
  });

  testWidgets('a column dropped on its own row, or alone on the empty row, '
      'stays where it is', (tester) async {
    final store = await twoSpaces(tester);
    await overview(tester);
    final before = arrangement(store.state);
    for (final row in ['space:2', 'space:3']) {
      final drag = await tester.startGesture(
        tester.getCenter(byId('overview-column:#general')),
      );
      await tester.pump();
      await drag.moveBy(const Offset(0, 30));
      await tester.pump();
      await drag.moveTo(tester.getCenter(byId(row)));
      await tester.pump();
      await drag.up();
      await tester.pump();
      expect(arrangement(store.state), before, reason: row);
    }
    expect(store.state.activeChat, '#general');
  });

  testWidgets('"Move column" moves a column without the mouse, to a named '
      'space or a new one', (tester) async {
    final handle = tester.ensureSemantics();
    final store = await twoSpaces(tester);
    await overview(tester);
    await name(tester, 1, 'Meetup prep');
    // A column alone in its space is offered the other space only.
    await tester.tap(
      find.descendant(
        of: byId('move:#general'),
        matching: find.byTooltip('Move column'),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('New space'), findsOneWidget, reason: 'the row only');
    expect(find.widgetWithText(PopupMenuItem<int>, 'New space'), findsNothing);
    await tester.tap(find.widgetWithText(PopupMenuItem<int>, 'Meetup prep'));
    await tester.pumpAndSettle();
    expect(arrangement(store.state), [
      [
        ['#dev'],
        ['#general'],
        ['#design'],
      ],
    ]);
    // It held the focused item, so the window went with it.
    expect(store.state.activeChat, '#general');
    expect(store.state.dialog, isNotNull);
    // With neighbours, it can start a new space.
    await tester.tap(
      find.descendant(
        of: byId('move:#design'),
        matching: find.byTooltip('Move column'),
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.widgetWithText(PopupMenuItem<int>, 'New space'));
    await tester.pumpAndSettle();
    expect(arrangement(store.state), [
      [
        ['#dev'],
        ['#general'],
      ],
      [
        ['#design'],
      ],
    ]);
    expect(store.state.activeChat, '#general');
    await escape(tester);
    expect(typingIn(tester), ['#general']);
    checkScreen(tester, store.state, 'after the menu');
    handle.dispose();
  });

  testWidgets('a space describes its conversations until named in '
      'Overview, and the title bar shows the name', (tester) async {
    final handle = tester.ensureSemantics();
    final store = await twoSpaces(tester);
    expect(spaceShown(tester), isNull);
    await overview(tester);
    expect(tester.getSemantics(byId('space:2')).label, '#general, on screen');
    // As typed, a letter at a time: the space inside the name survives.
    await name(tester, 2, 'Hang');
    await name(tester, 2, 'Hang ');
    await name(tester, 2, 'Hang out');
    expect(store.state.spaces[1].name, 'Hang out');
    expect(find.text('Hang out'), findsWidgets);
    expect(tester.getSemantics(byId('space:2')).label, 'Hang out, on screen');
    expect(tester.getSemantics(byId('space:1')).label, '#dev + 1 more');
    expect(spaceShown(tester), 'Hang out');
    await escape(tester);
    expect(spaceShown(tester), 'Hang out');
    await alt(tester, pageUp);
    expect(spaceShown(tester), isNull);
    // The name stays with its space when the spaces are renumbered.
    await alt(tester, pageDown, shift: true);
    expect(arrangement(store.state), [
      [
        ['#design'],
      ],
      [
        ['#general'],
        ['#dev'],
      ],
    ]);
    expect(spaceShown(tester), 'Hang out');
    // Cleared, it reflects the new contents.
    await overview(tester);
    await name(tester, 2, '  ');
    expect(store.state.spaces[1].name, isNull);
    expect(
      tester.getSemantics(byId('space:2')).label,
      '#general + 1 more, on screen',
    );
    await escape(tester);
    expect(spaceShown(tester), isNull);
    expect(typingIn(tester), ['#dev']);
    handle.dispose();
  });

  testWidgets('a number, a jump or the picker goes to where the conversation '
      'is open, in whichever space (N03 check)', (tester) async {
    final store = await twoSpaces(tester);
    await overview(tester);
    await name(tester, 2, 'Hangout');
    await name(tester, 1, 'Meetup prep');
    await escape(tester);
    await openBeside(tester, '@mira');
    await alt(tester, pageUp);
    expect(spaceShown(tester), 'Meetup prep');
    await tester.enterText(composer('#dev'), 'see you at six');
    await tester.pump();
    final before = arrangement(store.state);

    // Alt+1: #general is open in Hangout.
    await alt(tester, LogicalKeyboardKey.digit1);
    expect(spaceShown(tester), 'Hangout');
    expect(typingIn(tester), ['#general']);
    expect(pane('#dev'), findsNothing);
    expect(arrangement(store.state), before);
    checkScreen(tester, store.state, 'Alt+1');

    // Alt+Page Up: back with the same column focused and its draft.
    await alt(tester, pageUp);
    expect(spaceShown(tester), 'Meetup prep');
    expect(typingIn(tester), ['#dev']);
    expect(
      tester.widget<TextField>(composer('#dev')).controller!.text,
      'see you at six',
    );
    expect(pane('#design'), findsOneWidget);

    // Alt+J, 0, 7: @mira, beside #general.
    await alt(tester, LogicalKeyboardKey.keyJ);
    await tester.sendKeyEvent(LogicalKeyboardKey.digit0);
    await tester.sendKeyEvent(LogicalKeyboardKey.digit7);
    await tester.pump();
    await tester.pump();
    expect(spaceShown(tester), 'Hangout');
    expect(typingIn(tester), ['@mira']);
    expect(arrangement(store.state), before);

    // The picker, from Hangout, for #dev.
    await chord(tester, LogicalKeyboardKey.keyK, control: true);
    await tester.enterText(
      find.descendant(
        of: byId('picker-query'),
        matching: find.byType(TextField),
      ),
      'dev',
    );
    await tester.pump();
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pump();
    await tester.pump();
    expect(spaceShown(tester), 'Meetup prep');
    expect(typingIn(tester), ['#dev']);
    expect(arrangement(store.state), before);
    expect(store.state.conv('#dev').draft, 'see you at six');

    // The sidebar row does the same.
    await tester.tap(byId('chat:#general'));
    await tester.pump();
    await tester.pump();
    expect(spaceShown(tester), 'Hangout');
    expect(typingIn(tester), ['#general']);
    expect(arrangement(store.state), before);
    checkScreen(tester, store.state, 'sidebar');
  });

  testWidgets('a number for a conversation that is open nowhere opens it '
      'in the space on screen', (tester) async {
    final store = await twoSpaces(tester);
    await alt(tester, LogicalKeyboardKey.digit4);
    expect(arrangement(store.state), [
      [
        ['#dev'],
        ['#design'],
      ],
      [
        ['#music'],
      ],
    ]);
    expect(spaceShown(tester), isNull);
    expect(typingIn(tester), ['#music']);
    await alt(tester, LogicalKeyboardKey.digit7, shift: true);
    expect(arrangement(store.state).last, [
      ['#music'],
      ['@mira'],
    ]);
    expect(store.state.space, 1);
  });

  testWidgets('a post in another space shows in the activity bar by number '
      'and as a dot in Overview, and focus stays', (tester) async {
    final handle = tester.ensureSemantics();
    final store = await twoSpaces(tester);
    await overview(tester);
    await name(tester, 2, 'Hangout');
    await escape(tester);
    await alt(tester, pageUp);
    await tester.enterText(composer('#dev'), 'mid-sentence');
    await tester.pump();
    expect(byId('activity:#general'), findsNothing);

    say(store, '#general', 'g1', 'anyone around?');
    say(store, '#general', 'g2', 'hello?');
    await tester.pump();
    await tester.pump();
    expect(spaceShown(tester), isNull);
    expect(typingIn(tester), ['#dev']);
    expect(store.state.conv('#dev').draft, 'mid-sentence');
    expect(
      tester.getSemantics(byId('activity:#general')).label,
      '#general, 2 unread, in Hangout',
    );
    expect(textIn('activity:#general', '01'), findsOneWidget);
    expect(textIn('activity:#general', '2'), findsOneWidget);
    // A post in an item of this space is its header's to show.
    say(store, '#design', 'd1', 'new mockups');
    await tester.pump();
    expect(byId('activity:#design'), findsNothing);
    expect(store.state.conv('#design').unread, 1);

    await overview(tester);
    expect(tester.getSemantics(byId('space:2')).label, 'Hangout, activity');
    expect(
      find.descendant(of: byId('space:2'), matching: find.byType(Dot)),
      findsOneWidget,
    );
    expect(
      tester.getSemantics(byId('space:1')).label,
      '#dev + 1 more, on screen',
    );
    expect(
      find.descendant(of: byId('space:1'), matching: find.byType(Dot)),
      findsNothing,
    );
    // Overview reads nothing.
    expect(store.state.conv('#general').unread, 2);
    await escape(tester);
    expect(typingIn(tester), ['#dev']);
    expect(byId('activity:#general'), findsOneWidget);

    // Choosing it in the bar goes there, and being there reads it.
    await tester.tap(byId('activity:#general'));
    await tester.pump();
    await tester.pump();
    expect(spaceShown(tester), 'Hangout');
    expect(typingIn(tester), ['#general']);
    expect(store.state.conv('#general').unread, 0);
    expect(byId('activity:#general'), findsNothing);
    // What was left unread behind now waits there.
    expect(
      tester.getSemantics(byId('activity:#design')).label,
      '#design, 1 unread',
    );
    checkScreen(tester, store.state, 'after the activity bar');
    handle.dispose();
  });

  testWidgets('an Overview card in another space switches to it', (
    tester,
  ) async {
    final store = await twoSpaces(tester);
    await overview(tester);
    await tester.tap(byId('overview:#design'));
    await tester.pump();
    await tester.pump();
    expect(store.state.dialog, isNull);
    expect(spaceShown(tester), isNull);
    expect(typingIn(tester), ['#design']);
    expect(pane('#general'), findsNothing);
    checkScreen(tester, store.state, 'card');
  });

  testWidgets('nothing under Overview can be typed in or is offered to '
      'assistive technology', (tester) async {
    final handle = tester.ensureSemantics();
    final store = await twoSpaces(tester);
    await overview(tester);
    final ids = exposedIds(tester);
    expect(ids, contains('space-name:2'));
    for (final hidden in [
      'pane:#general',
      'compose:#general',
      'space',
      'sidebar',
    ]) {
      expect(ids, isNot(contains(hidden)));
    }
    expect(typingIn(tester), isEmpty);
    // The space keys are the dialog's to ignore.
    await alt(tester, pageUp);
    await alt(tester, pageUp, shift: true);
    expect(store.state.space, 1);
    expect(arrangement(store.state), hasLength(2));
    handle.dispose();
  });

  for (final width in const [320.0, 700.0, 1000.0, 1600.0]) {
    testWidgets('three spaces with their activity fit a window '
        '${width.toInt()} wide, and Overview reaches every item', (
      tester,
    ) async {
      final handle = tester.ensureSemantics();
      final store = await pumpApp(tester, size: Size(width, 640));
      // [#general, #dev] [@mira] / [#design] [#music] / [@noah]
      await alt(tester, LogicalKeyboardKey.digit3, shift: true);
      await alt(tester, LogicalKeyboardKey.bracketLeft);
      await alt(tester, LogicalKeyboardKey.digit7, shift: true);
      await alt(tester, LogicalKeyboardKey.digit4, shift: true);
      await alt(tester, LogicalKeyboardKey.digit4);
      await alt(tester, pageDown, shift: true);
      await alt(tester, LogicalKeyboardKey.digit2, shift: true);
      await alt(tester, LogicalKeyboardKey.digit8, shift: true);
      await alt(tester, LogicalKeyboardKey.digit8);
      await alt(tester, pageDown, shift: true);
      expect(arrangement(store.state), [
        [
          ['#general', '#dev'],
          ['@mira'],
        ],
        [
          ['#music'],
          ['#design'],
        ],
        [
          ['@noah'],
        ],
      ]);
      await overview(tester);
      await name(tester, 1, 'A long name for the first of the spaces');
      await name(tester, 2, 'Hangout');
      await escape(tester);
      for (final chat in ['#general', '#dev', '@mira', '#music', '#design']) {
        for (var i = 0; i < 101; i++) {
          say(store, chat, 'm$i', 'line $i');
        }
        store.dispatch(DraftChanged(chat, 'half a thought', 0, 0));
      }
      await tester.pump();
      await tester.pump();
      expect(store.state.activity, hasLength(5));
      expect(tester.takeException(), isNull);
      checkScreen(tester, store.state, 'activity');
      await alt(tester, pageUp);
      await alt(tester, pageUp);
      expect(spaceShown(tester), 'A long name for the first of the spaces');
      expect(tester.takeException(), isNull);
      checkScreen(tester, store.state, 'long name');
      await tester.tap(find.byTooltip('Overview').first);
      await tester.pump();
      expect(tester.takeException(), isNull);
      // The card furthest away, in a row below.
      await tester.ensureVisible(byId('overview:@noah'));
      await tester.pump();
      await tester.tap(byId('overview:@noah'));
      await tester.pump();
      await tester.pump();
      expect(store.state.space, 2);
      expect(typingIn(tester), ['@noah']);
      expect(tester.takeException(), isNull);
      checkScreen(tester, store.state, 'chosen');
      handle.dispose();
    });
  }
}
