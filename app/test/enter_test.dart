// Enter in a composer.  The key events here are in order with the text,
// as a desktop runner's fence and a browser deliver them.

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/app.dart';
import 'support/room.dart' show focusedId, pressKey;

const chat = '#general';

List<String> sent(Store store) => [
  for (final r in store.state.rowsOf(chat)) r.text,
];

String field(WidgetTester tester) =>
    tester.widget<TextField>(composer(chat)).controller!.text;

void main() {
  testWidgets(
    'composer buttons can take focus in the first frame they are enabled',
    (tester) async {
      final store = await pumpApp(tester);
      Future<void> check(String why) async {
        await tester.pump();
        expect(clickedWithoutFocus(tester), isEmpty, reason: why);
        expect(focusActions(tester, 'destination:$chat'), 1, reason: why);
        expect(focusActions(tester, 'send:$chat'), 1, reason: why);
        expect(focusActions(tester, 'emoji:$chat'), 1, reason: why);
        await pressKey(tester, LogicalKeyboardKey.tab);
        expect(focusedId(), 'send:$chat');
        await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
        await pressKey(tester, LogicalKeyboardKey.tab);
        expect(typingIn(tester), [chat]);
        await pressKey(tester, LogicalKeyboardKey.tab);
        await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
        expect(focusedId(), 'emoji:$chat');
        await pressKey(tester, LogicalKeyboardKey.tab);
        expect(typingIn(tester), [chat]);
      }

      expect(focusActions(tester, 'send:$chat'), 0);
      tester.testTextInput.enterText('hi');
      await check('typed');

      await alt(tester, LogicalKeyboardKey.keyJ);
      expect(focusActions(tester, 'send:$chat'), 0);
      expect(focusActions(tester, 'emoji:$chat'), 0);
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await check('jump cancelled');

      await chord(tester, LogicalKeyboardKey.keyK, control: true);
      await tester.pumpAndSettle();
      expect(exposedIds(tester), isNot(contains('send:$chat')));
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await check('picker closed');

      await pressKey(tester, LogicalKeyboardKey.tab);
      expect(focusedId(), 'send:$chat');
      store.dispatch(const DraftChanged(chat, '', 0, 0));
      await tester.pumpAndSettle();
      expect(focusActions(tester, 'send:$chat'), 0);
      expect(typingIn(tester), [chat], reason: focusedId());
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'Tab and Shift+Tab across a submission return to the composer',
    (tester) async {
      final store = await pumpApp(tester);
      await tester.enterText(composer(chat), 'z');
      await tester.pumpAndSettle();
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await pressKey(tester, LogicalKeyboardKey.tab);
      await tester.pumpAndSettle();
      final target = focusedId();
      expect(typingIn(tester), isEmpty, reason: target);
      await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
      await pressKey(tester, LogicalKeyboardKey.tab);
      await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
      await tester.pumpAndSettle();
      expect(typingIn(tester), [chat], reason: '$target then ${focusedId()}');
      expect(sent(store), ['z']);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets('Enter sends exactly what was typed and empties the field', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    for (final text in ['desktop test', ' two  spaces ', 'a\nb']) {
      await tester.enterText(composer(chat), text);
      // Taken by the composer: the platform adds no line break.
      expect(await tester.sendKeyDownEvent(LogicalKeyboardKey.enter), isTrue);
      expect(sent(store).last, text);
      expect(store.state.conv(chat).draft, '');
      expect(field(tester), '');
      // The platform is told that the field is empty.
      expect(tester.testTextInput.editingState!['text'], '');
      await tester.sendKeyUpEvent(LogicalKeyboardKey.enter);
      await tester.pump();
    }
    expect(sent(store), hasLength(3));
  });

  testWidgets('Shift+Enter is left to the platform, whose line break is '
      'kept and not sent', (tester) async {
    final store = await pumpApp(tester);
    await tester.enterText(composer(chat), 'line');
    await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
    expect(await tester.sendKeyDownEvent(LogicalKeyboardKey.enter), isFalse);
    tester.testTextInput.enterText('line\n');
    await tester.sendKeyUpEvent(LogicalKeyboardKey.enter);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
    await tester.pump();
    expect(sent(store), isEmpty);
    expect(store.state.pending, isEmpty);
    expect(store.state.conv(chat).draft, 'line\n');
    expect(field(tester), 'line\n');
    // Shift released, Enter sends both lines' worth.
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    expect(sent(store), ['line\n']);
  });

  testWidgets('Enter while an input method composes is left to it', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    await tester.enterText(composer(chat), 'to ');
    tester.testTextInput.updateEditingValue(
      const TextEditingValue(
        text: 'to ni',
        selection: TextSelection.collapsed(offset: 5),
        composing: TextRange(start: 3, end: 5),
      ),
    );
    expect(await tester.sendKeyDownEvent(LogicalKeyboardKey.enter), isFalse);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.enter);
    expect(sent(store), isEmpty);
    expect(store.state.pending, isEmpty);
    // The input method commits its candidate; the next Enter sends.
    tester.testTextInput.enterText('to 你');
    expect(sent(store), isEmpty);
    expect(store.state.conv(chat).draft, 'to 你');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    expect(sent(store), ['to 你']);
  });

  testWidgets('Enter in a blank draft sends nothing and adds no line', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    expect(await tester.sendKeyDownEvent(LogicalKeyboardKey.enter), isTrue);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.enter);
    for (final blank in ['   ', '\n', ' \n ']) {
      await tester.enterText(composer(chat), blank);
      expect(
        await tester.sendKeyDownEvent(LogicalKeyboardKey.enter),
        isTrue,
        reason: '"$blank"',
      );
      await tester.sendKeyUpEvent(LogicalKeyboardKey.enter);
      await tester.pump();
      expect(sent(store), isEmpty);
      expect(store.state.pending, isEmpty);
      expect(field(tester), blank);
    }
  });

  testWidgets(
    'GTK preedit is cancelled by Escape, a button, a dialog or the drawer',
    (tester) async {
      final store = await pumpApp(tester, size: const Size(680, 800));
      const draft = TextEditingValue(
        text: 'kept',
        selection: TextSelection(baseOffset: 4, extentOffset: 3),
      );
      final input = tester.widget<TextField>(composer(chat));
      tester.testTextInput.updateEditingValue(draft);
      for (final leave in ['escape', 'button', 'dialog', 'drawer']) {
        tester.testTextInput.updateEditingValue(
          const TextEditingValue(
            text: 'kep´',
            selection: TextSelection.collapsed(offset: 4),
            composing: TextRange(start: 3, end: 4),
          ),
        );
        if (leave == 'button') {
          await tester.sendKeyEvent(LogicalKeyboardKey.tab);
          await tester.pumpAndSettle();
          expect(input.focusNode!.hasFocus, isFalse);
          input.focusNode!.requestFocus();
        } else {
          if (leave == 'dialog') store.dispatch(const OpenPicker());
          if (leave == 'drawer') store.dispatch(const DrawerChanged(true));
          await tester.pumpAndSettle();
          if (leave != 'escape') expect(input.focusNode!.hasFocus, isFalse);
          await tester.sendKeyEvent(LogicalKeyboardKey.escape);
        }
        await tester.pumpAndSettle();
        expect(input.controller!.value, draft, reason: leave);
        expect(typingIn(tester), [chat]);
        expect(store.state.conv(chat).draft, draft.text);
      }
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'switching away during GTK preedit restores the draft and selection',
    (tester) async {
      final store = await pumpApp(tester);
      store.dispatch(const SelectChat('#dev', beside: true));
      await tester.pumpAndSettle();
      const draft = TextEditingValue(
        text: 'a😀b',
        selection: TextSelection(baseOffset: 3, extentOffset: 1),
      );
      const preview = TextEditingValue(
        text: 'a´b',
        selection: TextSelection.collapsed(offset: 2),
        composing: TextRange(start: 1, end: 2),
      );
      tester.testTextInput.updateEditingValue(draft);
      tester.testTextInput.updateEditingValue(preview);
      store.dispatch(const DraftChanged('#dev', 'next', 4, 4));
      await tester.pump();
      expect(
        tester.widget<TextField>(composer(chat)).controller!.value,
        preview,
      );
      await tester.tap(pane('#dev'));
      await tester.pumpAndSettle();
      expect(typingIn(tester), ['#dev']);
      expect(composer(chat), findsNothing);
      expect(byId('emoji:$chat'), findsNothing);
      expect(focusActions(tester, 'emoji:#dev'), 1);
      expect(tester.testTextInput.editingState!['text'], 'next');
      tester.testTextInput.enterText('nexte');
      await tester.tap(pane(chat));
      await tester.pumpAndSettle();
      expect(typingIn(tester), [chat]);
      expect(tester.widget<TextField>(composer(chat)).controller!.value, draft);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      expect(sent(store), [draft.text]);
      expect(store.state.conv('#dev').draft, 'nexte');
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets('a held Enter sends one message and no empty one, though '
      'more is typed while it is held', (tester) async {
    final store = await pumpApp(tester);
    await tester.enterText(composer(chat), 'once');
    await tester.sendKeyDownEvent(LogicalKeyboardKey.enter);
    expect(await tester.sendKeyRepeatEvent(LogicalKeyboardKey.enter), isTrue);
    tester.testTextInput.enterText('more');
    for (var i = 0; i < 3; i++) {
      expect(await tester.sendKeyRepeatEvent(LogicalKeyboardKey.enter), isTrue);
    }
    await tester.sendKeyUpEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(sent(store), ['once']);
    expect(store.state.conv(chat).draft, 'more');
  });
}
