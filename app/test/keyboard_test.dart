// Where the keyboard is, and what a key does there.

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/model.dart';

import 'support/app.dart';

Command incoming(String chat, String id, {String text = 'hello'}) =>
    Command.incoming(chat: chat, id: id, author: 'mira', text: text, ts: 1);

void main() {
  testWidgets('the picker opens with the keyboard in its field', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    await tester.enterText(composer('#general'), 'draft');
    await chord(tester, LogicalKeyboardKey.keyK, control: true);
    await tester.pump();
    expect(store.state.dialog, isA<PickerDialog>());
    final query = find.descendant(
      of: byId('picker-query'),
      matching: find.byType(EditableText),
    );
    expect(tester.widget<EditableText>(query).focusNode.hasFocus, isTrue);
    // Typing goes to whatever has the keyboard, as it would for a person.
    tester.testTextInput.enterText('zzzz');
    await tester.pump();
    expect(store.state.conv('#general').draft, 'draft');
    expect(find.text('No matches'), findsOneWidget);
    // Enter with nothing to choose keeps the keyboard in the field.
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pump();
    expect(store.state.dialog, isA<PickerDialog>());
    expect(tester.widget<EditableText>(query).focusNode.hasFocus, isTrue);
    tester.testTextInput.enterText('wood');
    await tester.pump();
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pump();
    await tester.pump();
    expect(store.state.dialog, isNull);
    expect(store.state.activeChat, '#woodworking');
    // And the keyboard is back in a composer.
    final field = tester.widget<TextField>(composer('#woodworking'));
    expect(field.focusNode!.hasFocus, isTrue);
  });

  testWidgets('the search keeps the keyboard whatever is found', (
    tester,
  ) async {
    final store = await pumpApp(tester, size: const Size(1280, 800));
    store.dispatch(Inject(incoming('#general', 'a')));
    await chord(tester, LogicalKeyboardKey.keyF, control: true);
    await tester.pumpAndSettle();
    // Something, nothing and something is found.
    for (final text in ['h', 'hx', 'h', '', 'x', 'hello']) {
      tester.testTextInput.enterText(text);
      await tester.pumpAndSettle();
      expect(store.state.finding?.query, text);
    }
  });

  testWidgets('closing Account opened from search restores browser focus', (
    tester,
  ) async {
    final store = await pumpApp(tester, size: const Size(1280, 800));
    await chord(tester, LogicalKeyboardKey.keyF, control: true);
    await tester.pumpAndSettle();
    tester.testTextInput.enterText('hi');
    await tester.pumpAndSettle();
    await click(tester, byId('account'));
    await tester.pumpAndSettle();
    expect(store.state.dialog, isA<AccountDialog>());
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(pressedWithoutFocus(tester), isNot(contains('account')));
    expect(typingIn(tester), ['#general']);
    expect(store.state.conv('#general').draft, isEmpty);
  });

  testWidgets('Ctrl F navigates distant matches without altering a draft', (
    tester,
  ) async {
    final store = await pumpApp(tester, size: const Size(370, 650));
    await tester.enterText(composer('#general'), 'stay here');
    for (var i = 0; i < 80; i++) {
      say(store, '#general', 'line$i', i % 79 == 0 ? 'Ridge $i' : 'Line $i');
    }
    await tester.pumpAndSettle();
    await chord(tester, LogicalKeyboardKey.keyF, control: true);
    await tester.pumpAndSettle();
    tester.testTextInput.enterText('ridge');
    await tester.pumpAndSettle();
    expect(find.text('1 of 2'), findsOneWidget);
    await tester.tap(find.byTooltip('Previous match'));
    await tester.pumpAndSettle();
    expect(byId('msg:#general:line0').hitTestable(), findsOneWidget);
    await tester.tap(find.byTooltip('Next match'));
    await tester.pumpAndSettle();
    expect(byId('msg:#general:line79').hitTestable(), findsOneWidget);
    await chord(tester, LogicalKeyboardKey.enter, shift: true);
    await tester.pumpAndSettle();
    expect(find.text('2 of 2'), findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(find.text('1 of 2'), findsOneWidget);
    tester.testTextInput.enterText('no such place');
    await tester.pumpAndSettle();
    expect(find.text('No matches'), findsOneWidget);
    checkScreen(tester, store.state, 'in conversation');
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(typingIn(tester), ['#general']);
    expect(store.state.conv('#general').draft, 'stay here');
    await chord(tester, LogicalKeyboardKey.keyF, control: true);
    await tester.pumpAndSettle();
    await tester.tap(composer('#general'));
    await tester.pumpAndSettle();
    expect(store.state.finding, isNull);
    checkScreen(tester, store.state, 'back in composer');
  });

  testWidgets('Tab cannot reach what a dialog covers', (tester) async {
    final store = await pumpApp(tester);
    store.dispatch(const SelectChat('#dev', beside: true));
    await tester.pump();
    await chord(tester, LogicalKeyboardKey.space, control: true);
    await tester.pump();
    expect(store.state.dialog, isA<OverviewDialog>());
    final before = [for (final item in store.state.items) item.chat];
    for (var i = 0; i < 12; i++) {
      await tester.sendKeyEvent(LogicalKeyboardKey.tab);
      await tester.pump();
      for (final chat in before) {
        expect(typingGoesTo(tester, chat), isFalse, reason: 'Tab $i: $chat');
      }
      final focus = FocusManager.instance.primaryFocus?.context;
      if (focus != null) {
        expect(
          find.descendant(
            of: find.byWidgetPredicate(
              (w) => w is Semantics && w.properties.identifier == 'dialog',
            ),
            matching: find.byElementPredicate((e) => e == focus),
          ),
          findsOneWidget,
          reason: 'Tab $i left the dialog for ${focus.widget}',
        );
      }
    }
    expect([for (final item in store.state.items) item.chat], before);
  });

  testWidgets('Escape closes a message menu and leaves the quote', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    store.dispatch(Inject(incoming('#general', 'm1')));
    await tester.pump();
    store.dispatch(const Reply('#general', 'm1'));
    await tester.pump();
    expect(store.state.conv('#general').quote, 'm1');
    await tester.tap(find.byTooltip('React or reply'));
    await tester.pumpAndSettle();
    expect(find.text('Reply in #general'), findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(find.text('Reply in #general'), findsNothing);
    expect(store.state.conv('#general').quote, 'm1');
    // With the menu gone, Escape is the window's again.
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pump();
    expect(store.state.conv('#general').quote, isNull);
  });

  testWidgets('each reaction choice is a button of its own', (tester) async {
    final store = await pumpApp(tester);
    store.dispatch(Inject(incoming('#general', 'm1')));
    await tester.pump();
    await tester.tap(find.byTooltip('React or reply'));
    await tester.pumpAndSettle();
    final heart = tester.getSemantics(find.bySemanticsLabel('React ❤️'));
    final thumb = tester.getSemantics(find.bySemanticsLabel('React 👍'));
    expect(heart.id, isNot(thumb.id));
    expect(thumb.label, 'React 👍');
    await tester.tap(find.bySemanticsLabel('React 👍'));
    await tester.pumpAndSettle();
    expect(store.state.reacted('#general', 'm1', '👍'), isTrue);
    expect(store.state.reacted('#general', 'm1', '❤️'), isFalse);
  });

  testWidgets('a message arriving does not take the keyboard from a button', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pump();
    final tabbed = FocusManager.instance.primaryFocus;
    final field = tester.widget<TextField>(composer('#general'));
    expect(field.focusNode!.hasFocus, isFalse);
    store.dispatch(Inject(incoming('#dev', 'm1')));
    await tester.pump();
    await tester.pump();
    expect(FocusManager.instance.primaryFocus, same(tabbed));
    // Going to another conversation does move it.
    store.dispatch(const SelectChat('#dev'));
    await tester.pump();
    await tester.pump();
    expect(
      tester.widget<TextField>(composer('#dev')).focusNode!.hasFocus,
      isTrue,
    );
  });

  testWidgets('Tab never redirects the shared composer', (tester) async {
    final store = await pumpApp(tester);
    store.dispatch(const SelectChat('#dev', beside: true));
    await tester.pump();
    expect(store.state.activeChat, '#general');
    for (var i = 0; i < 40; i++) {
      await tester.sendKeyEvent(LogicalKeyboardKey.tab);
      await tester.pump();
      expect(composer('#dev'), findsNothing, reason: 'Tab $i');
      expect(composer('#general'), findsOneWidget, reason: 'Tab $i');
    }
    expect(store.state.activeChat, '#general');
    // A click still activates it.
    await tester.tap(pane('#dev'));
    await tester.pump();
    await tester.pump();
    expect(store.state.activeChat, '#dev');
    expect(
      tester.widget<TextField>(composer('#dev')).focusNode!.hasFocus,
      isTrue,
    );
  });

  testWidgets('a held Enter sends once and adds no line breaks', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    await tester.enterText(composer('#general'), 'hi');
    await tester.sendKeyDownEvent(LogicalKeyboardKey.enter);
    for (var i = 0; i < 3; i++) {
      final handled = await tester.sendKeyRepeatEvent(LogicalKeyboardKey.enter);
      expect(handled, isTrue, reason: 'repeat $i reached the text field');
    }
    await tester.sendKeyUpEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(store.state.rowsOf('#general'), hasLength(1));
    expect(store.state.conv('#general').draft, '');
  });

  testWidgets('a held shortcut acts once', (tester) async {
    final store = await pumpApp(tester);
    await tester.sendKeyDownEvent(LogicalKeyboardKey.altLeft);
    await tester.sendKeyDownEvent(LogicalKeyboardKey.equal);
    expect(store.state.activeChat, '#design');
    expect(await tester.sendKeyRepeatEvent(LogicalKeyboardKey.equal), isTrue);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.equal);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.altLeft);
    await tester.pump();
    expect(store.state.activeChat, '#design');
  });

  testWidgets('a window that starts unfocused does not read what arrives', (
    tester,
  ) async {
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    addTearDown(
      () => tester.binding.handleAppLifecycleStateChanged(
        AppLifecycleState.resumed,
      ),
    );
    final store = await pumpApp(tester);
    expect(store.state.windowFocused, isFalse);
    store.dispatch(Inject(incoming('#general', 'm1')));
    await tester.pump();
    expect(store.state.conv('#general').unread, 1);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pump();
    expect(store.state.conv('#general').unread, 0);
  });
}
