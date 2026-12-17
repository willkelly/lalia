import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/ui/key_fence.dart';
import 'package:lalia/ui/model.dart';

import 'support/app.dart';
import 'support/hegel.dart';

Future<String?> ask(WidgetTester tester, [String message = 'sync']) async {
  const codec = StringCodec();
  return codec.decodeMessage(
    await tester.binding.defaultBinaryMessenger.handlePlatformMessage(
      keyFence.name,
      codec.encodeMessage(message),
      null,
    ),
  );
}

void main() {
  testWidgets(
    'a delayed GTK reset can commit only its original composition',
    (tester) async {
      answerKeyFence();
      addTearDown(() => keyFence.setMessageHandler(null));
      final messenger = tester.binding.defaultBinaryMessenger;
      addTearDown(() => messenger.setMockDecodedMessageHandler(keyFence, null));
      for (final channel in [
        SystemChannels.processText,
        SystemChannels.platform,
      ]) {
        messenger.setMockMethodCallHandler(channel, (_) async => null);
      }
      await checkProperty((tc) async {
        // A shrink can stop on any draw. Finish drawing before opening a
        // reset that the keyboard fence must await across widget disposal.
        final emptied = tc.draw(booleans());
        final ended = tc.draw(booleans());
        final blur = tc.draw(booleans());
        final edit = tc.draw(
          sampled(['none', 'different', 'undo', 'new preedit']),
        );
        final dispose = edit != 'new preedit' && tc.draw(booleans());
        final result = tc.draw(sampled(['committed', 'reset', 'ending']));
        const draft = TextEditingValue(
          text: 'a🦊z',
          selection: TextSelection(baseOffset: 3, extentOffset: 1),
        );
        const preview = TextEditingValue(
          text: 'a글z',
          selection: TextSelection.collapsed(offset: 2),
          composing: TextRange(start: 1, end: 2),
        );
        const empty = TextEditingValue(
          text: 'az',
          selection: TextSelection.collapsed(offset: 1),
        );
        final controller = DraftController()..value = draft;
        final detached = <TextEditingValue>[];
        controller.onDetachedCommit = detached.add;
        await tester.pumpWidget(
          MaterialApp(
            home: Material(
              child: TextField(controller: controller, autofocus: true),
            ),
          ),
        );
        await tester.pump();
        final reset = Completer<String>();
        messenger.setMockDecodedMessageHandler(keyFence, (_) => reset.future);
        controller.value = preview;
        resetPreedit();
        expect(controller.resettingPreedit, isTrue);
        if (emptied) controller.value = empty;
        if (ended) await ask(tester, 'preedit-end');
        if (blur) controller.clearComposing();
        const newer = TextEditingValue(
          text: 'later',
          selection: TextSelection.collapsed(offset: 5),
        );
        if (edit != 'none') {
          controller.value = newer;
          if (edit != 'different') controller.value = draft;
          if (edit == 'new preedit') controller.value = preview;
        }
        if (dispose) {
          await tester.pumpWidget(const SizedBox());
          controller.dispose();
        }
        reset.complete(result);
        await tester.idle();
        expect(await ask(tester), 'ok');
        messenger.setMockDecodedMessageHandler(keyFence, null);
        final commit = result == 'committed' && edit == 'none';
        final committed = preview.copyWith(composing: TextRange.empty);
        expect(detached, [if (dispose && commit) committed]);
        if (!dispose) {
          expect(controller.resettingPreedit, isFalse);
          expect(controller.value, switch (edit) {
            'different' => newer,
            'new preedit' => preview,
            _ => commit ? committed : draft,
          });
          if (result == 'ending' && edit == 'none') {
            await ask(tester, 'preedit-empty');
            controller.value = empty;
            await ask(tester, 'preedit-applied');
            expect(controller.value, draft);
            // The identical change outside this pair of signals is a cut.
            controller.value = empty;
            await ask(tester, 'preedit-end');
            expect(controller.value, empty);
          }
          await tester.pumpWidget(const SizedBox());
          controller.dispose();
        }
      }, testCases: 80);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'a reset commit belongs to the unmounted composer',
    (tester) async {
      answerKeyFence();
      addTearDown(() => keyFence.setMessageHandler(null));
      final messenger = tester.binding.defaultBinaryMessenger;
      final store = await pumpApp(tester);
      await tester.pumpAndSettle();
      expect(await ask(tester), 'ok');
      const old = '#general';
      const next = '#dev';
      tester.testTextInput.updateEditingValue(
        const TextEditingValue(
          text: '한x9',
          selection: TextSelection(baseOffset: 2, extentOffset: 1),
        ),
      );
      tester.testTextInput.updateEditingValue(
        const TextEditingValue(
          text: '한글9',
          selection: TextSelection.collapsed(offset: 2),
          composing: TextRange(start: 1, end: 2),
        ),
      );
      final reset = Completer<String>();
      var first = true;
      messenger.setMockDecodedMessageHandler(keyFence, (message) async {
        if (!first) return 'idle';
        first = false;
        expect(message, 'reset');
        return reset.future;
      });
      tester.testTextInput.log.clear();
      store.dispatch(const SelectChat(next));
      // Sending the old draft back now can undo GTK's commit when
      // the daemon hides the preedit, even in a still-mounted field.
      expect(
        tester.testTextInput.log.map((call) => call.method),
        isNot(contains('TextInput.setEditingState')),
      );
      // GTK empties the preedit while the old client is still attached.
      // The subsequent commit arrives after that client has gone away.
      tester.testTextInput.updateEditingValue(
        const TextEditingValue(
          text: '한9',
          selection: TextSelection.collapsed(offset: 1),
        ),
      );
      var released = false;
      final reply = ask(tester).whenComplete(() => released = true);
      await tester.pump();
      expect(composer(old), findsNothing);
      expect(released, isFalse);
      expect(store.state.conv(old).draft, '한x9');
      reset.complete('committed');
      await tester.idle();
      expect(await reply, 'ok');
      expect(store.state.conv(old).draft, '한글9');
      expect(store.state.conv(old).selExtent, 2);
      expect(store.state.conv(next).draft, isEmpty);
      await tester.pump();
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'a second empty IBus preedit cannot delete the selection on a switch',
    (tester) async {
      answerKeyFence();
      addTearDown(() => keyFence.setMessageHandler(null));
      final messenger = tester.binding.defaultBinaryMessenger;
      final store = await pumpApp(tester);
      store.dispatch(const SelectChat('#dev', beside: true));
      await tester.pumpAndSettle();
      expect(await ask(tester), 'ok');
      const draft = TextEditingValue(
        text: 'stack',
        selection: TextSelection(baseOffset: 5, extentOffset: 4),
      );
      const empty = TextEditingValue(
        text: 'stac',
        selection: TextSelection.collapsed(offset: 4),
      );
      tester.testTextInput.updateEditingValue(draft);
      tester.testTextInput.updateEditingValue(
        const TextEditingValue(
          text: 'stac´',
          selection: TextSelection.collapsed(offset: 5),
          composing: TextRange(start: 4, end: 5),
        ),
      );
      final reset = Completer<String>();
      messenger.setMockDecodedMessageHandler(keyFence, (_) => reset.future);
      store.dispatch(const SelectChat('#dev'));
      messenger.setMockDecodedMessageHandler(keyFence, (_) async => 'idle');
      tester.testTextInput.updateEditingValue(empty);
      reset.complete('ending');
      await tester.idle();
      final c = tester.widget<TextField>(composer('#general')).controller!;
      expect(c.value, draft);
      // The daemon hides the preedit after the reset reply, but before
      // Flutter has detached the old client or GTK has seen the restore.
      await ask(tester, 'preedit-empty');
      tester.testTextInput.updateEditingValue(empty);
      expect(store.state.conv('#general').draft, 'stack');
      await ask(tester, 'preedit-applied');
      await tester.pumpAndSettle();
      expect(typingIn(tester), ['#dev']);
      expect(c.value, draft);
      // The old preedit ends after the other field has taken focus.
      tester.testTextInput.updateEditingValue(draft);
      await ask(tester, 'preedit-empty');
      tester.testTextInput.updateEditingValue(empty);
      await ask(tester, 'preedit-applied');
      await ask(tester, 'preedit-end');
      expect(store.state.conv('#dev').draft, 'stac');
      expect(await ask(tester), 'ok');
      store.dispatch(const SelectChat('#general'));
      await tester.pumpAndSettle();
      expect(await ask(tester), 'ok');
      await tester.sendKeyEvent(LogicalKeyboardKey.backspace);
      expect(store.state.conv('#general').draft, 'stac');
      await tester.pumpWidget(const SizedBox());
      expect(await ask(tester), 'ok');
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'window focus loss cancels the preview, not the next cut or Backspace',
    (tester) async {
      answerKeyFence();
      addTearDown(() => keyFence.setMessageHandler(null));
      final store = await pumpApp(tester);
      await tester.pumpAndSettle();
      expect(await ask(tester), 'ok');
      const chat = '#general';
      final c = tester.widget<TextField>(composer(chat)).controller!;
      const draft = TextEditingValue(
        text: 'selx',
        selection: TextSelection(baseOffset: 4, extentOffset: 3),
      );
      const preview = TextEditingValue(
        text: 'sel´',
        selection: TextSelection.collapsed(offset: 4),
        composing: TextRange(start: 3, end: 4),
      );
      tester.binding.defaultBinaryMessenger.setMockDecodedMessageHandler(
        keyFence,
        (_) async => 'ending',
      );
      for (final cut in [false, true]) {
        tester.testTextInput.updateEditingValue(draft);
        tester.testTextInput.updateEditingValue(preview);
        expect(await ask(tester, 'focus-out'), 'ok');
        expect(c.value, draft);
        // The IM can keep the preedit open, with or without an editing
        // update for each empty signal. Neither starts a new composition.
        if (cut) {
          await ask(tester, 'preedit-empty');
          tester.testTextInput.updateEditingValue(
            const TextEditingValue(
              text: 'sel',
              selection: TextSelection.collapsed(offset: 3),
            ),
          );
          await ask(tester, 'preedit-applied');
        }
        await ask(tester, 'preedit-empty');
        await ask(tester, 'preedit-applied');
        expect(c.value, draft);
        if (cut) {
          await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
          await tester.sendKeyEvent(LogicalKeyboardKey.keyX);
          await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
        } else {
          await tester.sendKeyEvent(LogicalKeyboardKey.backspace);
        }
        await ask(tester, 'preedit-end');
        expect(c.text, 'sel');
        expect(store.state.conv(chat).draft, 'sel');
      }
      await tester.pump();
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'a later reset retires the last selection even without preedit-end',
    (tester) async {
      answerKeyFence();
      addTearDown(() => keyFence.setMessageHandler(null));
      await pumpApp(tester);
      await tester.pumpAndSettle();
      expect(await ask(tester), 'ok');
      tester.testTextInput.updateEditingValue(
        const TextEditingValue(
          text: 'selx',
          selection: TextSelection(baseOffset: 4, extentOffset: 3),
        ),
      );
      tester.testTextInput.updateEditingValue(
        const TextEditingValue(
          text: 'sel´',
          selection: TextSelection.collapsed(offset: 4),
          composing: TextRange(start: 3, end: 4),
        ),
      );
      final messenger = tester.binding.defaultBinaryMessenger;
      messenger.setMockDecodedMessageHandler(keyFence, (_) async => 'ending');
      await ask(tester, 'focus-out');
      messenger.setMockDecodedMessageHandler(keyFence, (_) async => 'idle');
      await ask(tester, 'focus-out');
      // The user moves to the start of the old selection. A late end
      // from GTK must not select the last character again.
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowLeft);
      await ask(tester, 'preedit-end');
      final field = tester.widget<TextField>(composer('#general'));
      expect(
        field.controller!.selection,
        const TextSelection.collapsed(offset: 3),
      );
      await tester.pump();
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'IBus hiding the preedit after reset cannot collapse the selection',
    (tester) async {
      answerKeyFence();
      addTearDown(() => keyFence.setMessageHandler(null));
      final messenger = tester.binding.defaultBinaryMessenger;
      await pumpApp(tester);
      await tester.pumpAndSettle();
      expect(await ask(tester), 'ok');
      const draft = TextEditingValue(
        text: 'selx',
        selection: TextSelection(baseOffset: 4, extentOffset: 3),
      );
      tester.testTextInput.updateEditingValue(draft);
      tester.testTextInput.updateEditingValue(
        const TextEditingValue(
          text: 'sel´',
          selection: TextSelection.collapsed(offset: 4),
          composing: TextRange(start: 3, end: 4),
        ),
      );
      messenger.setMockDecodedMessageHandler(keyFence, (_) async => 'ending');
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.idle();
      tester.testTextInput.updateEditingValue(
        draft.copyWith(selection: const TextSelection.collapsed(offset: 3)),
      );
      expect(await ask(tester, 'preedit-end'), 'ok');
      expect(tester.testTextInput.editingState!['selectionBase'], 4);
      expect(tester.testTextInput.editingState!['selectionExtent'], 3);
      await tester.pump();
      expect(await ask(tester), 'ok');
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'Backspace cancels a GTK replacement; Enter sends what is shown',
    (tester) async {
      answerKeyFence();
      addTearDown(() => keyFence.setMessageHandler(null));
      final store = await pumpApp(tester);
      await tester.pumpAndSettle();
      expect(await ask(tester), 'ok');
      const chat = '#general';
      final field = tester.widget<TextField>(composer(chat)).controller!;
      const draft = TextEditingValue(
        text: 'selx',
        selection: TextSelection(baseOffset: 4, extentOffset: 3),
      );
      tester.testTextInput.updateEditingValue(draft);
      tester.testTextInput.updateEditingValue(
        const TextEditingValue(
          text: 'sel´',
          selection: TextSelection.collapsed(offset: 4),
          composing: TextRange(start: 3, end: 4),
        ),
      );
      // The IM, not Flutter's delete action, removes the accent.
      expect(await tester.sendKeyEvent(LogicalKeyboardKey.backspace), isFalse);
      expect(field.text, 'sel´');
      tester.testTextInput.updateEditingValue(
        const TextEditingValue(
          text: 'sel',
          selection: TextSelection.collapsed(offset: 3),
        ),
      );
      expect(await ask(tester, 'preedit-end'), 'ok');
      expect(field.value, draft);
      final shown = field.text;
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      expect(store.state.rowsOf(chat).single.text, shown);
      await tester.pump();
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'a focus change without a key resets GTK, an unrelated update does not',
    (tester) async {
      answerKeyFence();
      addTearDown(() => keyFence.setMessageHandler(null));
      final resets = <String?>[];
      tester.binding.defaultBinaryMessenger.setMockDecodedMessageHandler(
        keyFence,
        (message) async {
          resets.add(message);
          return 'idle';
        },
      );
      final store = await pumpApp(tester);
      await tester.pumpAndSettle();
      resets.clear();
      store.dispatch(const DraftChanged('#dev', 'other', 5, 5));
      await tester.pump();
      expect(resets, isEmpty);
      final input = primaryFocus!;
      input.nextFocus();
      await tester.pump();
      expect(input.hasFocus, isFalse);
      expect(store.state.activeChat, '#general');
      expect(resets, contains('reset'));
      await tester.pumpAndSettle();
      expect(input.hasFocus, isTrue);
      expect(await ask(tester), 'ok');
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets('the runner\'s fence is answered once the app listens', (
    tester,
  ) async {
    addTearDown(() => keyFence.setMessageHandler(null));
    expect(keyFence.name, 'lalia/key-fence');
    // Nobody answers before: a runner must not take silence for an answer.
    expect(await ask(tester), isNull);
    answerKeyFence();
    expect(await ask(tester), 'ok');
    expect(await ask(tester), 'ok');
  });

  testWidgets('the next edit waits for the new composer to take focus', (
    tester,
  ) async {
    answerKeyFence();
    addTearDown(() => keyFence.setMessageHandler(null));
    final store = await pumpApp(tester);
    await tester.pumpAndSettle();
    expect(await ask(tester), 'ok');
    final first = store.state.activeChat!;
    final next = store.state.core.chats.firstWhere((c) => c.id != first).id;
    store.dispatch(SelectChat(next));
    expect(composer(next), findsNothing);
    FocusNode? atReply;
    final reply = ask(tester).then((value) {
      atReply = primaryFocus;
      return value;
    });
    await tester.idle();
    expect(atReply, isNull);
    await tester.pump();
    expect(await reply, 'ok');
    expect(typingGoesTo(tester, next), isTrue);
    expect(atReply, same(primaryFocus));
    tester.testTextInput.enterText('next');
    expect(await ask(tester), 'ok'); // No frame needed for ordinary edits.
    expect(store.state.conv(next).draft, 'next');
    expect(store.state.conv(first).draft, isEmpty);
  });
}
