// Edits started in one chat must not follow the shared composer to another.

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/protocol.dart' show Snapshot, generalChannel;
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/ui/desktop_files.dart';
import 'package:lalia/ui/key_fence.dart';
import 'package:lalia/ui/model.dart';

import 'support/app.dart';
import 'support/wire.dart';

void main() {
  final desktop = TargetPlatformVariant.only(TargetPlatform.linux);

  testWidgets('invalid commands leave the selection ready to correct', (
    tester,
  ) async {
    final wire = Wire(ReferenceMachine());
    final store = await pumpApp(tester, core: wire, size: const Size(360, 600));
    const chat = '#general';
    for (final text in ['/msg missing private', '/query missing']) {
      final value = TextEditingValue(
        text: text,
        selection: TextSelection(
          baseOffset: text.indexOf('missing') + 7,
          extentOffset: text.indexOf('missing'),
        ),
      );
      tester.testTextInput.updateEditingValue(value);
      await tester.pump();
      if (text.startsWith('/msg')) {
        await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      } else {
        await tester.tap(byId('send:$chat'));
      }
      await tester.pump();
      expect(store.state.dialog, isNull);
      expect(wire.ops('submit'), isEmpty);
      expect(typingGoesTo(tester, chat), isTrue);
      expect(tester.widget<TextField>(composer(chat)).controller!.value, value);
      final error = find.textContaining('No listed direct chat');
      expect(error, findsOneWidget);
      expect(exposedIds(tester), contains('command-error:$chat'));
      expect(
        tester.getBottomLeft(error).dy,
        lessThanOrEqualTo(tester.getTopLeft(composer(chat)).dy),
      );
      final moved = value.copyWith(
        selection: TextSelection.collapsed(offset: text.length),
      );
      tester.testTextInput.updateEditingValue(moved);
      await tester.pump();
      expect(error, findsOneWidget);
      tester.testTextInput.enterText('$text!');
      await tester.pump();
      expect(store.state.conv(chat).draft, '$text!');
      expect(error, findsNothing);
    }
  }, variant: desktop);

  testWidgets(
    'recalling a restored command sends only an accepted change to storage',
    (tester) async {
      final wire = Wire(ReferenceMachine())..hold = true;
      final store = await pumpApp(tester, core: wire);
      const text = '/msg Sam private';
      final remote = 'c' * 64;
      final account = '2' * 64;
      store.dispatch(
        CoreSnapshot(
          Snapshot.fromJson({
            ...Snapshot(
              rev: 1,
              online: true,
              networkId: 'a' * 64,
              localEndpoint: 'b' * 64,
              chats: const [generalChannel],
              rows: const [],
            ).toJson(),
            'direct_messages': true,
            'seq': wire.seqs('snapshot').single,
            'network_members': {'b' * 64: '1' * 64, remote: account},
            'network_names': {
              remote: {'account': account, 'self_name': 'Sam'},
            },
            'command_history': [
              [text, '@old'],
            ],
          }),
        ),
      );
      store.dispatch(const SelectChat('#general'));
      await tester.pumpAndSettle();
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowUp);
      expect(store.state.conv('#general').draft, text);
      expect(store.state.toJson().toString(), isNot(contains(text)));
      // Flutter keeps only text, not the recipient, in its own undo stack.
      const undoInterval = Duration(milliseconds: 500);
      await tester.pump(undoInterval);
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
      await tester.pump(undoInterval);
      await chord(tester, LogicalKeyboardKey.keyZ, control: true);
      expect(store.state.conv('#general').draft, text);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      expect(wire.ops('submit'), isEmpty);
      expect(wire.ops('remember_command'), isEmpty);
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      tester.testTextInput.enterText('/msg S');
      tester.testTextInput.enterText(text);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      expect(wire.ops('submit').single['chat'], '@$account');
      expect(wire.ops('remember_command').single, {
        'op': 'remember_command',
        'text': text,
        'target': '@$account',
        'seq': isA<int>(),
      });
      expect(store.state.commandHistory.map((e) => e.target), [
        '@old',
        '@$account',
      ]);
    },
    variant: desktop,
  );

  testWidgets(
    'Up and Down recall commands across chats without stealing typing',
    (tester) async {
      final store = await pumpApp(tester);
      for (final text in ['/me  hello', 'ordinary', '//help']) {
        tester.testTextInput.enterText(text);
        await tester.sendKeyEvent(LogicalKeyboardKey.enter);
        await tester.pump();
      }
      await openBeside(tester, '#dev');
      store.dispatch(const FocusItem('#dev'));
      await tester.pumpAndSettle();
      const draft = TextEditingValue(
        text: 'typing',
        selection: TextSelection(baseOffset: 5, extentOffset: 1),
      );
      tester.testTextInput.updateEditingValue(draft);
      await tester.pump();
      final field = tester.widget<TextField>(composer('#dev')).controller!;
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowUp);
      expect(field.text, '/me  hello');
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
      expect(field.value, draft);
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowUp);
      tester.testTextInput.enterText('/me  hello again');
      await tester.pump();
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
      expect(field.text, '/me  hello again');
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowUp);
      store.dispatch(const FocusItem('#general'));
      await tester.pump();
      expect(store.state.conv('#dev').draft, '/me  hello again');
      expect(store.state.conv('#general').draft, isEmpty);
    },
    variant: desktop,
  );

  testWidgets(
    'history respects composition, multiline movement and Shift+Up',
    (tester) async {
      await pumpApp(tester);
      tester.testTextInput.enterText('/me action');
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pump();
      final field = tester.widget<TextField>(composer('#general')).controller!;
      const preview = TextEditingValue(
        text: 'a´',
        selection: TextSelection.collapsed(offset: 2),
        composing: TextRange(start: 1, end: 2),
      );
      tester.testTextInput.updateEditingValue(preview);
      await tester.pump();
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowUp);
      expect(field.value, preview);
      for (final text in ['one\ntwo', 'wrapped ' * 60]) {
        tester.testTextInput.enterText(text);
        await tester.pump();
        await tester.sendKeyEvent(LogicalKeyboardKey.arrowUp);
        expect(field.text, text);
        expect(field.selection.extentOffset, lessThan(text.length));
      }
      tester.testTextInput.enterText('hello');
      await tester.pump();
      await chord(tester, LogicalKeyboardKey.arrowUp, shift: true);
      expect(field.text, 'hello');
      expect(field.selection.isCollapsed, isFalse);
    },
    variant: desktop,
  );

  testWidgets(
    'an unfinished preedit cannot replace a selection when the composer unmounts',
    (tester) async {
      final store = await pumpApp(tester);
      await openBeside(tester, '#dev');
      store.dispatch(const DraftChanged('#dev', 'there', 5, 5));
      const draft = TextEditingValue(
        text: 'aBCd',
        selection: TextSelection(baseOffset: 3, extentOffset: 1),
      );
      const preview = TextEditingValue(
        text: 'a´d',
        selection: TextSelection.collapsed(offset: 2),
        composing: TextRange(start: 1, end: 2),
      );
      tester.testTextInput.updateEditingValue(draft);
      tester.testTextInput.updateEditingValue(preview);
      await tester.pump();
      final old = tester.widget<TextField>(composer('#general')).controller!;
      expect(old.value, preview);

      // GTK hasn't answered the reset when the old field disappears.
      final reset = Completer<String>();
      tester.binding.defaultBinaryMessenger.setMockDecodedMessageHandler(
        keyFence,
        (_) => reset.future,
      );
      store.dispatch(const FocusItem('#dev'));
      await tester.pump();
      expect(composer('#general'), findsNothing);
      expect(typingGoesTo(tester, '#dev'), isTrue);
      reset.complete('idle');
      await tester.idle();
      expect(old.value, draft);
      expect(tester.testTextInput.editingState!['text'], 'there');

      tester.testTextInput.enterText('there!');
      await tester.pump();
      final general = store.state.conv('#general');
      expect(general.draft, draft.text);
      expect((general.selBase, general.selExtent), (3, 1));
      expect(store.state.conv('#dev').draft, 'there!');
      checkScreen(tester, store.state, 'typed after unfinished preedit');
    },
    variant: desktop,
  );

  testWidgets('releasing Send after a switch sends neither draft', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    await openBeside(tester, '#dev');
    store.dispatch(const DraftChanged('#dev', 'there', 5, 5));
    tester.testTextInput.enterText('here');
    await tester.pump();
    expect(focusActions(tester, 'send:#general'), 1);
    final press = await tester.startGesture(
      tester.getCenter(byId('send:#general')),
    );

    // Both panes remain visible. Release before the next frame removes
    // the old button, while the model would still accept its submission.
    store.dispatch(const FocusItem('#dev'));
    expect(store.state.activeChat, '#dev');
    expect(store.state.canSubmit('#general'), isTrue);
    await press.up();
    await tester.pump();
    expect(store.state.rowsOf('#general'), isEmpty);
    expect(store.state.rowsOf('#dev'), isEmpty);
    expect(store.state.conv('#general').draft, 'here');
    expect(store.state.conv('#dev').draft, 'there');

    await tester.tap(byId('send:#dev'));
    await tester.pump();
    expect(store.state.rowsOf('#dev').single.text, 'there');
    expect(store.state.conv('#general').draft, 'here');
  }, variant: desktop);

  testWidgets('neither a pending undo entry nor a redo crosses chats', (
    tester,
  ) async {
    // Flutter's UndoHistory coalesces edits over this interval.
    const undoInterval = Duration(milliseconds: 500);
    final store = await pumpApp(tester);
    await openBeside(tester, '#dev');
    store.dispatch(const DraftChanged('#dev', 'there', 5, 5));

    // Switch before Flutter records this edit. Its pending history entry
    // must not become the starting value for Undo in #dev.
    tester.testTextInput.enterText('only here');
    store.dispatch(const FocusItem('#dev'));
    await tester.pump();
    await tester.pump(undoInterval);
    checkScreen(tester, store.state, 'switched with a pending edit');
    tester.testTextInput.enterText('there!');
    await tester.pump(undoInterval);
    await chord(tester, LogicalKeyboardKey.keyZ, control: true);
    expect(store.state.conv('#dev').draft, 'there');
    await chord(tester, LogicalKeyboardKey.keyZ, control: true, shift: true);
    expect(store.state.conv('#dev').draft, 'there!');
    await chord(tester, LogicalKeyboardKey.keyZ, control: true);
    expect(store.state.conv('#dev').draft, 'there');

    // Leave a real redo available, then try it in #general.
    store.dispatch(const FocusItem('#general'));
    await tester.pump();
    await chord(tester, LogicalKeyboardKey.keyZ, control: true, shift: true);
    expect(store.state.activeChat, '#general');
    expect(store.state.conv('#general').draft, 'only here');
    expect(store.state.conv('#dev').draft, 'there');
    checkScreen(tester, store.state, 'redo after switching back');
  }, variant: desktop);

  testWidgets(
    'select all and paste over a refused literal cannot post a private command',
    (tester) async {
      final wire = Wire(ReferenceMachine())..hold = true;
      final store = await pumpApp(tester, core: wire);
      CoreSnapshot view(int rev, {int? refused}) => CoreSnapshot(
        Snapshot(
          rev: rev,
          online: false,
          seq: refused,
          error: refused == null ? null : 'Refused',
          networkId: 'a' * 64,
          localEndpoint: 'b' * 64,
          chats: const [generalChannel],
          rows: const [],
        ),
      );
      store.dispatch(view(1));
      store.dispatch(const SelectChat('#general'));
      await tester.pumpAndSettle();
      tester.testTextInput.enterText('//help');
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      expect(wire.ops('submit').single['text'], '/help');
      store.dispatch(view(2, refused: wire.seqs('submit').single));
      await tester.pumpAndSettle();
      expect(store.state.conv('#general').composer.postId, isNotNull);

      const command = '/msg mira private';
      final messenger = tester.binding.defaultBinaryMessenger;
      messenger.setMockMethodCallHandler(desktopPaths, (_) async => null);
      messenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async =>
            call.method == 'Clipboard.getData' ? {'text': command} : null,
      );
      await chord(tester, LogicalKeyboardKey.keyA, control: true);
      await chord(tester, LogicalKeyboardKey.keyV, control: true);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      expect(wire.ops('submit'), hasLength(1));
      expect(store.state.conv('#general').draft, command);
      expect(find.textContaining('No listed direct chat'), findsOneWidget);
    },
    variant: desktop,
  );

  testWidgets(
    'a late clipboard reply cannot replace the selection in another chat',
    (tester) async {
      final store = await pumpApp(tester);
      await openBeside(tester, '#dev');
      store.dispatch(const DraftChanged('#dev', 'aBCd', 3, 1));
      tester.testTextInput.enterText('here');
      await tester.pump();

      final clipboard = Completer<String>();
      var reads = 0;
      final messenger = tester.binding.defaultBinaryMessenger;
      // GTK checks for files before asking for plain text.
      messenger.setMockMethodCallHandler(desktopPaths, (_) async => null);
      messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
        if (call.method != 'Clipboard.getData') return null;
        reads++;
        return {'text': reads == 1 ? await clipboard.future : 'new'};
      });
      await chord(tester, LogicalKeyboardKey.keyV, control: true);
      expect(reads, 1);
      await click(tester, pane('#dev'));
      await tester.pumpAndSettle();
      expect(store.state.activeChat, '#dev');
      clipboard.complete('only for #general');
      await tester.pumpAndSettle();
      checkScreen(tester, store.state, 'old paste completed');
      expect(store.state.conv('#general').draft, 'hereonly for #general');
      expect(store.state.conv('#dev').draft, 'aBCd');

      await chord(tester, LogicalKeyboardKey.keyV, control: true);
      expect(store.state.conv('#dev').draft, 'anewd');
      expect(store.state.conv('#general').draft, 'hereonly for #general');
    },
    variant: TargetPlatformVariant({
      TargetPlatform.linux,
      TargetPlatform.windows,
    }),
  );

  testWidgets(
    'an emoji picker opened in the previous chat cannot redirect typing',
    (tester) async {
      final store = await pumpApp(tester, passOn: true);
      await openBeside(tester, '#dev');
      store.dispatch(const DraftChanged('#dev', 'there', 5, 5));
      tester.testTextInput.enterText('here');
      await tester.pump();
      await click(tester, byId('emoji:#general'));
      await tester.pumpAndSettle();
      final choice = find.text('👍');
      expect(tester.getSemantics(choice).label, 'Insert 👍');

      // The menu covers the panes. Change the destination underneath it.
      store.dispatch(const FocusItem('#dev'));
      await tester.pumpAndSettle();
      if (choice.evaluate().isNotEmpty) {
        await click(tester, choice);
        await tester.pumpAndSettle();
      }
      expect(choice, findsNothing);
      expect(store.state.activeChat, '#dev');
      expect(store.state.conv('#general').draft, 'here');
      expect(store.state.conv('#dev').draft, 'there');
      checkScreen(tester, store.state, 'old emoji picker closed');

      await click(tester, byId('emoji:#dev'));
      await tester.pumpAndSettle();
      await click(tester, choice);
      await tester.pumpAndSettle();
      expect(store.state.conv('#dev').draft, 'there👍');
      tester.testTextInput.enterText('there👍!');
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      expect(store.state.rowsOf('#dev').single.text, 'there👍!');
      expect(store.state.rowsOf('#general'), isEmpty);
      expect(store.state.conv('#general').draft, 'here');
    },
    variant: desktop,
  );
}
