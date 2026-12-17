import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/ui/model.dart';

import 'support/app.dart';

void main() {
  final desktop = TargetPlatformVariant.only(TargetPlatform.linux);

  testWidgets(
    'an emoji replaces the selection in the chosen pane and typing follows it',
    (tester) async {
      final store = await pumpApp(tester, passOn: true);
      store.dispatch(const SelectChat('#dev', beside: true));
      store.dispatch(const DraftChanged('#general', 'keep', 4, 4));
      store.dispatch(const DraftChanged('#dev', '🌲old!', 5, 2));
      await tester.pumpAndSettle();
      expect(typingIn(tester), ['#general']);
      expect(byId('emoji:#dev'), findsNothing);
      await click(tester, pane('#dev'));
      await tester.pumpAndSettle();
      expect(focusActions(tester, 'emoji:#dev'), 1);
      await click(tester, byId('emoji:#dev'));
      await tester.pumpAndSettle();
      expect(tester.getSemantics(find.text('👍')).label, 'Insert 👍');
      await click(tester, find.text('👍'));
      await tester.pumpAndSettle();

      expect(typingIn(tester), ['#dev']);
      expect(store.state.activeChat, '#dev');
      expect(store.state.conv('#general').draft, 'keep');
      expect(store.state.conv('#dev').draft, '🌲👍!');
      expect(store.state.conv('#dev').selBase, 4);
      expect(store.state.conv('#dev').selExtent, 4);
      expect(store.state.rowsOf('#general'), isEmpty);
      expect(store.state.rowsOf('#dev'), isEmpty);
    },
    variant: desktop,
  );

  testWidgets(
    'the keyboard inserts at the caret without sending; Escape cancels',
    (tester) async {
      final store = await pumpApp(tester);
      store.dispatch(const DraftChanged('#general', 'ab', 1, 1));
      await tester.pumpAndSettle();
      await chord(tester, LogicalKeyboardKey.tab, shift: true);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      expect(find.text('❤️'), findsOneWidget);
      await tester.sendKeyEvent(LogicalKeyboardKey.tab);
      await tester.pump();
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      expect(typingIn(tester), ['#general']);
      final field = tester.widget<TextField>(composer('#general')).controller!;
      expect(field.text, 'a❤️b');
      expect(field.selection, const TextSelection.collapsed(offset: 3));
      expect(store.state.rowsOf('#general'), isEmpty);

      await tester.tap(byId('emoji:#general'));
      await tester.pumpAndSettle();
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      expect(find.text('👍'), findsNothing);
      expect(field.text, 'a❤️b');
      expect(field.selection, const TextSelection.collapsed(offset: 3));
      expect(typingIn(tester), ['#general']);
    },
    variant: desktop,
  );

  testWidgets(
    'the emoji button sits between Attach and the field only with room',
    (tester) async {
      await pumpApp(tester);
      final button = byId('emoji:#general');
      final attach = byId('attach:#general');
      final field = composer('#general');
      expect(
        tester.getRect(attach).right,
        lessThan(tester.getRect(button).left),
      );
      expect(
        tester.getRect(button).right,
        lessThan(tester.getRect(field).left),
      );

      tester.view.physicalSize = const Size(360, 740);
      await tester.pumpAndSettle();
      expect(button, findsNothing);
      expect(tester.getRect(field).left - tester.getRect(attach).right, 4);
    },
    variant: desktop,
  );
}
