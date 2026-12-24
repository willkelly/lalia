// The one composer follows the active chat, even between frames.

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/links.dart';
import 'package:lalia/ui/model.dart';

import 'support/app.dart';

void main() {
  testWidgets('a phone-width composer names the destination while typing', (
    tester,
  ) async {
    await pumpApp(tester, size: const Size(360, 640));
    tester.testTextInput.enterText('A draft hides the field hint');
    await tester.pumpAndSettle();
    expect(textIn('destination:#general', '#general'), findsOneWidget);
    await click(tester, byId('destination:#general'));
    await tester.pumpAndSettle();
    await click(tester, byId('picker:#dev'));
    await tester.pumpAndSettle();
    expect(textIn('destination:#dev', '#dev'), findsOneWidget);
  });

  testWidgets('each edit and Enter follow rapid switches before a frame', (
    tester,
  ) async {
    final store = await pumpApp(tester, passOn: true);
    await openBeside(tester, '#dev');
    tester.testTextInput.enterText('here');
    store.dispatch(const DraftChanged('#dev', 'there', 5, 5));
    await tester.pump();
    checkScreen(tester, store.state, 'two panes');

    // The browser is still editing "here" throughout. Only the new
    // character in each report belongs to the chat active at that key.
    store.dispatch(const FocusItem('#dev'));
    tester.testTextInput.enterText('here1');
    store.dispatch(const FocusItem('#general'));
    tester.testTextInput.enterText('here12');
    store.dispatch(const FocusItem('#dev'));
    tester.testTextInput.enterText('here123');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();

    expect(store.state.rowsOf('#dev').single.text, 'there13');
    expect(store.state.rowsOf('#general'), isEmpty);
    expect(store.state.conv('#general').draft, 'here2');
    expect(store.state.conv('#dev').draft, isEmpty);
    expect(store.state.activeChat, '#dev');
    checkScreen(tester, store.state, 'after Enter');
    tester.testTextInput.enterText('next');
    expect(store.state.conv('#dev').draft, 'next');
  });

  testWidgets('the destination picker changes chats without moving a draft', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    tester.testTextInput.enterText('keep here');
    await tester.pump();
    expect(focusActions(tester, 'destination:#general'), 1);
    await click(tester, byId('destination:#general'));
    await tester.pumpAndSettle();
    expect(store.state.dialog, isA<PickerDialog>());
    checkScreen(tester, store.state, 'choosing a destination');

    tester.testTextInput.enterText('dev');
    await tester.pump();
    await click(tester, byId('picker:#dev'));
    await tester.pumpAndSettle();
    expect(store.state.dialog, isNull);
    expect(store.state.activeChat, '#dev');
    expect(store.state.conv('#dev').draft, isEmpty);
    checkScreen(tester, store.state, 'picked #dev');

    tester.testTextInput.enterText('send there');
    await tester.pump();
    await click(tester, byId('send:#dev'));
    expect(store.state.rowsOf('#dev').single.text, 'send there');
    expect(store.state.rowsOf('#general'), isEmpty);
    expect(store.state.conv('#general').draft, 'keep here');
  });

  testWidgets('switching replies restores the quote, draft and selection', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    await openBeside(tester, '#dev');
    say(store, '#general', 'when', 'When?');
    say(store, '#dev', 'where', 'Where?');
    store.dispatch(const Reply('#general', 'when'));
    await tester.pumpAndSettle();
    const draft = TextEditingValue(
      text: 'Friday',
      selection: TextSelection(baseOffset: 3, extentOffset: 0),
    );
    tester.testTextInput.updateEditingValue(draft);
    await tester.pump();
    checkScreen(tester, store.state, 'reply in #general');

    await click(tester, byId('actions:#dev:where'));
    await tester.pumpAndSettle();
    await click(tester, find.text('Reply in #dev'));
    await tester.pumpAndSettle();
    expect(store.state.activeChat, '#dev');
    expect(store.state.conv('#dev').draft, isEmpty);
    expect(textIn('quote:#dev', 'Replying to mira: Where?'), findsOneWidget);
    checkScreen(tester, store.state, 'reply in #dev');
    tester.testTextInput.enterText('Kitchen');
    await tester.pump();

    await click(tester, pane('#general'));
    await tester.pumpAndSettle();
    expect(
      tester.widget<TextField>(composer('#general')).controller!.value,
      draft,
    );
    expect(textIn('quote:#general', 'Replying to mira: When?'), findsOneWidget);
    checkScreen(tester, store.state, 'back in #general');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    final sent = store.state.rowsOf('#general').last;
    expect((sent.text, sent.reply), ('Friday', 'when'));
    expect(store.state.rowsOf('#dev'), hasLength(1));
    await click(tester, pane('#dev'));
    await tester.pumpAndSettle();
    expect(store.state.activeChat, '#dev');
    expect(store.state.conv('#dev').draft, 'Kitchen');
    expect(store.state.conv('#dev').quote, 'where');
    checkScreen(tester, store.state, 'other reply still waiting');
  });

  testWidgets('reacting in another pane leaves typing addressed here', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    await openBeside(tester, '#dev');
    say(store, '#dev', 'm', 'Ready?');
    tester.testTextInput.enterText('here');
    await tester.pumpAndSettle();
    await click(tester, byId('actions:#dev:m'));
    await tester.pumpAndSettle();
    checkScreen(tester, store.state, 'reaction menu');
    await click(tester, find.bySemanticsLabel('React 👍'));
    await tester.pumpAndSettle();
    expect(store.state.reacted('#dev', 'm', '👍'), isTrue);
    expect(store.state.activeChat, '#general');
    checkScreen(tester, store.state, 'reacted');

    await click(tester, byId('reaction:#dev:m:👍'));
    expect(store.state.reacted('#dev', 'm', '👍'), isFalse);
    expect(store.state.activeChat, '#general');
    expect(store.state.conv('#general').draft, 'here');
    checkScreen(tester, store.state, 'removed reaction');
    tester.testTextInput.enterText('here too');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    expect(store.state.rowsOf('#general').single.text, 'here too');
    expect(store.state.rowsOf('#dev'), hasLength(1));
    expect(store.state.conv('#dev').draft, isEmpty);
  });

  testWidgets('an active note leaves only its own editor for typing', (
    tester,
  ) async {
    final store = await pumpApp(tester, size: const Size(1600, 900));
    final note = noteLink('#dev', 'notes');
    tester.testTextInput.enterText('chat draft');
    store.dispatch(const OpenNote('#dev', 'notes', beside: true));
    await tester.pumpAndSettle();
    checkScreen(tester, store.state, 'note beside chat');
    await tester.tap(composer(note));
    await tester.pumpAndSettle();
    expect(store.state.activeChat, note);
    checkScreen(tester, store.state, 'writing in the note');
    tester.testTextInput.enterText('meeting notes');
    await tester.pumpAndSettle();
    await click(tester, pane('#general'));
    await tester.pumpAndSettle();
    expect(store.state.activeChat, '#general');
    expect(store.state.conv('#general').draft, 'chat draft');
    expect(store.state.notes[note]!.text, 'meeting notes');
    checkScreen(tester, store.state, 'back in chat');
  });
}
