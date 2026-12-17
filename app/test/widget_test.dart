// The widgets, driven the way a person drives them.

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/pane.dart';

import 'support/app.dart';

void main() {
  testWidgets('a window that is closed leaves the platform nothing still '
      'to answer, which would keep the window in memory', (tester) async {
    // What the test itself answers is answered; what it leaves to the
    // test's engine never is.
    final unanswered = <String>{};
    final messenger = tester.binding.defaultBinaryMessenger;
    messenger.allMessagesHandler = (channel, handler, message) {
      if (handler == null) unanswered.add(channel);
      return handler?.call(message);
    };
    addTearDown(() => messenger.allMessagesHandler = null);
    final store = await pumpApp(tester, disposeAtEnd: false);
    store.dispatch(const OpenPicker());
    await tester.pump();
    await tester.pumpWidget(const SizedBox());
    store.dispose();
    expect(unanswered, isEmpty);
  });

  testWidgets('Enter sends nothing from underneath the drawer', (tester) async {
    final store = await pumpApp(tester, size: const Size(700, 600));
    final chat = store.state.activeChat!;
    await tester.enterText(composer(chat), 'not yet');
    await tester.pump();
    await tester.tap(find.byTooltip('Conversations'));
    await tester.pump();
    expect(store.state.drawerOpen, isTrue);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(store.state.rowsOf(chat), isEmpty);
    expect(store.state.pending, isEmpty);
    expect(store.state.conv(chat).draft, 'not yet');
    // Typing is refused too, and nothing covered is exposed.
    await tester.enterText(composer(chat), 'more');
    await tester.pump();
    expect(store.state.conv(chat).draft, 'not yet');
    expect(exposedIds(tester), isNot(contains('compose:$chat')));
    expect(exposedIds(tester), isNot(contains('pane:$chat')));
    await tester.tapAt(const Offset(600, 300));
    await tester.pump();
    expect(store.state.drawerOpen, isFalse);
    expect(exposedIds(tester), contains('compose:$chat'));
    expect(tester.takeException(), isNull);
  });

  testWidgets('a long refusal reason wraps in a phone sized window', (
    tester,
  ) async {
    final store = await pumpApp(tester, size: const Size(320, 640));
    final chat = store.state.activeChat!;
    await tester.enterText(composer(chat), 'hi');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    store.dispatch(Inject(Command.online(true)));
    final row = store.state.rowsOf(chat).single;
    final reason = 'the peer refused this message ' * 6;
    store.dispatch(
      Inject(
        Command.reject(
          chat: chat,
          id: row.id,
          attempt: store.state.rowsOf(chat).single.attempt,
          reason: reason.trim(),
        ),
      ),
    );
    await tester.pump();
    expect(store.state.rowsOf(chat).single.status, 'rejected');
    expect(tester.takeException(), isNull);
    expect(find.textContaining('Not sent: the peer refused'), findsOneWidget);
  });

  testWidgets('Enter during a number jump cancels it and sends nothing', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    final chat = store.state.activeChat!;
    await tester.enterText(composer(chat), 'unfinished text');
    await tester.pump();
    await chord(tester, LogicalKeyboardKey.keyJ, alt: true);
    expect(store.state.jump, '');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(store.state.jump, isNull);
    expect(store.state.rowsOf(chat), isEmpty);
    expect(store.state.pending, isEmpty);
    expect(store.state.conv(chat).draft, 'unfinished text');
  });

  testWidgets('shrinking a two pane window never overflows', (tester) async {
    final store = await pumpApp(tester);
    store.dispatch(const SelectChat('#dev', beside: true));
    await tester.pump();
    expect(store.state.visibleItems, hasLength(2));
    // Clicking the other pane readdresses the input and moves the keyboard.
    expect(composer('#dev'), findsNothing);
    await tester.tap(pane('#dev'));
    await tester.pumpAndSettle();
    expect(store.state.activeChat, '#dev');
    expect(typingIn(tester), ['#dev']);
    tester.testTextInput.enterText('hihi');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(store.state.rowsOf('#dev').single.text, 'hihi');
    expect(store.state.rowsOf('#general'), isEmpty);
    tester.view.physicalSize = const Size(700, 600);
    // The first frame at the new size is laid out before the model hears
    // of it.
    await tester.pump();
    expect(tester.takeException(), isNull);
    await tester.pump();
    expect(store.state.narrow, isTrue);
    expect(find.byType(PaneView), findsOneWidget);
    checkScreen(tester, store.state, 'shrunk');
  });

  test('any timestamp the core can hold has a clock label or none', () {
    expect(clock(null), '');
    expect(clock(0), matches(r'^\d\d:\d\d$'));
    // Dart cannot negate the smallest 64-bit integer, so abs() leaves it
    // negative.
    for (final ts in [
      -9223372036854775808,
      9223372036854775807,
      8640000000000001,
      -8640000000000001,
    ]) {
      expect(clock(ts), '', reason: '$ts');
    }
    expect(clock(8640000000000000), isNotEmpty);
    expect(clock(-8640000000000000), isNotEmpty);
  });

  testWidgets('typing and Enter send to the addressed conversation', (
    tester,
  ) async {
    final handle = tester.ensureSemantics();
    final store = await pumpApp(tester);
    checkScreen(tester, store.state, 'start');
    expect(store.state.activeChat, '#general');

    await tester.tap(byId('chat:#dev'));
    await tester.pump();
    expect(store.state.activeChat, '#dev');
    await tester.enterText(composer('#dev'), 'hello there');
    await tester.pump();
    expect(store.state.conv('#dev').draft, 'hello there');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(store.state.rowsOf('#dev').single.text, 'hello there');
    expect(find.text('hello there'), findsOneWidget);
    expect(find.text('Queued on this device'), findsOneWidget);
    checkScreen(tester, store.state, 'sent');

    // Shift+Enter is a line break, not a send.
    await tester.enterText(composer('#dev'), 'line');
    await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
    await tester.pump();
    expect(store.state.rowsOf('#dev'), hasLength(1));

    await tester.tap(byId('sim:online'));
    await tester.pump();
    expect(find.text('Sending…'), findsOneWidget);
    // The bar scrolls: each control is brought into view before its tap.
    await tester.ensureVisible(byId('sim:timeout'));
    await tester.tap(byId('sim:timeout'));
    await tester.pump();
    expect(find.text('No confirmation'), findsOneWidget);
    await tester.tap(find.text('Retry'));
    await tester.pump();
    expect(find.text('Retrying…'), findsOneWidget);
    await tester.ensureVisible(byId('sim:confirm'));
    await tester.tap(byId('sim:confirm'));
    await tester.pump();
    expect(store.state.rowsOf('#dev').single.confirmed, isTrue);
    expect(find.text('Retrying…'), findsNothing);
    checkScreen(tester, store.state, 'confirmed');
    handle.dispose();
  });

  testWidgets('a second pane, Overview and the reading rule', (tester) async {
    final handle = tester.ensureSemantics();
    final store = await pumpApp(tester);
    await tester.tap(byId('chat:#dev'));
    await tester.pump();
    await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
    await tester.tap(byId('chat:@mira'));
    await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
    await tester.pump();
    expect(
      [for (final item in store.state.items) item.chat],
      ['#dev', '@mira'],
    );
    expect(store.state.activeChat, '#dev');
    checkScreen(tester, store.state, 'two panes');

    // A DM arrives in the visible, unfocused pane: it stays unread.
    await tester.tap(byId('sim:dm'));
    await tester.pump();
    expect(find.text('Need a lift?'), findsOneWidget);
    expect(store.state.conv('@mira').unread, 1);

    await chord(tester, LogicalKeyboardKey.space, control: true);
    expect(store.state.dialog, isA<OverviewDialog>());
    checkScreen(tester, store.state, 'overview');
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pump();
    expect(store.state.dialog, isNull);
    expect(store.state.conv('@mira').unread, 1);
    checkScreen(tester, store.state, 'overview closed');

    await tester.tap(pane('@mira'));
    await tester.pump();
    await tester.pump();
    expect(store.state.activeChat, '@mira');
    expect(store.state.conv('@mira').unread, 0);
    checkScreen(tester, store.state, 'dm focused');

    // Narrow: both stay open, one shows.
    tester.view.physicalSize = const Size(900, 800);
    await tester.pump();
    await tester.pump();
    expect(store.state.narrow, isTrue);
    expect(store.state.items, hasLength(2));
    checkScreen(tester, store.state, 'narrow');
    handle.dispose();
  });

  testWidgets('Alt+J digits jump and never reach the draft', (tester) async {
    final handle = tester.ensureSemantics();
    final store = await pumpApp(tester);
    await chord(tester, LogicalKeyboardKey.digit3, alt: true);
    expect(store.state.activeChat, '#dev');
    await tester.enterText(composer('#dev'), 'draft');
    await chord(tester, LogicalKeyboardKey.keyJ, alt: true);
    expect(find.text('Jump to __ · Esc cancels'), findsOneWidget);
    // Text arriving from an input method during the jump is refused.
    await tester.enterText(composer('#dev'), 'draft1');
    await tester.pump();
    expect(store.state.conv('#dev').draft, 'draft');
    await tester.sendKeyEvent(LogicalKeyboardKey.digit1);
    await tester.pump();
    expect(find.text('Jump to 1_ · Esc cancels'), findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.digit1);
    await tester.pump();
    expect(store.state.activeChat, '#woodworking');
    expect(store.state.conv('#dev').draft, 'draft');
    expect(byId('chat:#trading'), findsOneWidget);
    checkScreen(tester, store.state, 'jumped');

    // The prompt gives up on its own.
    await chord(tester, LogicalKeyboardKey.keyJ, alt: true);
    await tester.pump(jumpWait);
    expect(store.state.jump, isNull);
    expect(find.textContaining('Jump to'), findsNothing);
    handle.dispose();
  });

  testWidgets('the picker finds a hidden channel', (tester) async {
    final handle = tester.ensureSemantics();
    final store = await pumpApp(tester);
    await tester.tap(byId('sim:hidden'));
    await tester.tap(byId('sim:hidden'));
    await tester.pump();
    expect(store.state.hiddenUnread, 2);
    expect(
      tester.getSemantics(byId('more')).label,
      'More channels, 18, 2 unread',
    );
    await chord(tester, LogicalKeyboardKey.keyK, control: true);
    await tester.pump();
    await tester.enterText(
      find.descendant(
        of: byId('picker-query'),
        matching: find.byType(TextField),
      ),
      'wood',
    );
    await tester.pump();
    expect(byId('picker:#woodworking'), findsOneWidget);
    expect(byId('picker:#dev'), findsNothing);
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pump();
    expect(store.state.activeChat, '#woodworking');
    expect(store.state.conv('#woodworking').unread, 0);
    checkScreen(tester, store.state, 'picked');
    handle.dispose();
  });

  testWidgets('reacting from another pane keeps the caret; Reply moves it', (
    tester,
  ) async {
    final handle = tester.ensureSemantics();
    final store = await pumpApp(tester);
    await tester.tap(byId('chat:#dev'));
    await tester.pump();
    store.dispatch(const SelectChat('@mira', beside: true));
    store.dispatch(
      Inject(
        Command.incoming(
          chat: '@mira',
          id: 'd1',
          author: 'mira',
          text: 'Need a lift?',
        ),
      ),
    );
    await tester.pump();
    await tester.tap(byId('actions:@mira:d1'));
    await tester.pumpAndSettle();
    await tester.tap(find.byTooltip('React ❤️'));
    await tester.pumpAndSettle();
    expect(store.state.rowsOf('@mira').single.reactions['❤️']!.mine, isTrue);
    expect(store.state.activeChat, '#dev');
    expect(find.text('Reaction pending'), findsOneWidget);
    checkScreen(tester, store.state, 'reacted');

    await tester.tap(byId('reaction:@mira:d1:❤️'));
    await tester.pump();
    expect(store.state.rowsOf('@mira').single.reactions, isEmpty);

    await tester.tap(byId('actions:@mira:d1'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Reply in @mira'));
    await tester.pumpAndSettle();
    expect(store.state.activeChat, '@mira');
    expect(find.text('Replying to mira: Need a lift?'), findsOneWidget);
    checkScreen(tester, store.state, 'replying');

    await tester.tap(pane('#dev'));
    await tester.pumpAndSettle();
    expect(store.state.activeChat, '#dev');
    expect(store.state.conv('@mira').quote, 'd1');
    expect(byId('quote:@mira'), findsNothing);
    checkScreen(tester, store.state, 'reply out of view');

    await click(tester, byId('destination:#dev'));
    expect(store.state.dialog, isA<PickerDialog>());
    await tester.ensureVisible(byId('picker:@mira'));
    await tester.pump();
    await click(tester, byId('picker:@mira'));
    expect(store.state.activeChat, '@mira');
    expect(find.text('Replying to mira: Need a lift?'), findsOneWidget);
    checkScreen(tester, store.state, 'reply restored');
    handle.dispose();
  });

  testWidgets('history stays put while messages arrive', (tester) async {
    final handle = tester.ensureSemantics();
    final store = await pumpApp(tester, size: const Size(1280, 500));
    for (var i = 0; i < 40; i++) {
      store.dispatch(
        Inject(
          Command.incoming(
            chat: '#general',
            id: 'h$i',
            author: 'kai',
            text: 'line $i',
          ),
        ),
      );
    }
    await tester.pumpAndSettle();
    // Following: the newest line is on screen and counted as read.
    expect(find.text('line 39'), findsOneWidget);
    expect(store.state.conv('#general').unread, 0);

    await tester.drag(find.text('line 39'), const Offset(0, 300));
    await tester.pumpAndSettle();
    expect(store.state.conv('#general').atEnd, isFalse);
    // Whatever older line is in view must not move.
    final anchor = find.byKey(
      tester.widgetList<MessageLine>(find.byType(MessageLine)).first.key!,
    );
    final top = tester.getTopLeft(anchor);
    await tester.ensureVisible(byId('sim:two'));
    await tester.tap(byId('sim:two'));
    await tester.pumpAndSettle();
    expect(store.state.conv('#general').unread, 2);
    expect(tester.getTopLeft(anchor), top);
    expect(find.text('2 new messages'), findsOneWidget);

    await tester.tap(byId('latest:#general'));
    await tester.pumpAndSettle();
    expect(store.state.conv('#general').unread, 0);
    expect(find.text('never mind, found it'), findsOneWidget);
    expect(byId('latest:#general'), findsNothing);
    handle.dispose();
  });

  for (final size in const [
    Size(1600, 900),
    Size(960, 700),
    Size(700, 600),
    Size(360, 640),
  ]) {
    testWidgets('lays out without overflow at $size', (tester) async {
      final store = await pumpApp(tester, size: size);
      store.dispatch(const SelectChat('@mira', beside: true));
      store.dispatch(DraftChanged('@mira', 'a fairly long draft ' * 12, 0, 0));
      store.dispatch(const SelectChat('@mira'));
      store.dispatch(const ToggleMore());
      await tester.pump();
      await tester.pump();
      checkScreen(tester, store.state, 'long draft');
      store.dispatch(const OpenOverview());
      await tester.pump();
      expect(tester.takeException(), isNull);
      store.dispatch(const Escape());
      store.dispatch(const OpenPicker());
      await tester.pump();
      expect(tester.takeException(), isNull);
      store.dispatch(const Escape());
      store.dispatch(const DrawerChanged(true));
      await tester.pump();
      await tester.pump();
      expect(tester.takeException(), isNull);
    });
  }
}
