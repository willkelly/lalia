import 'dart:async';
import 'dart:typed_data';
import 'dart:ui' show PointerDeviceKind, SemanticsAction;

import 'package:flutter/material.dart'
    show
        AppLifecycleState,
        debugOnRebuildDirtyWidget,
        Focus,
        Rect,
        Size,
        SizedBox,
        TargetPlatform,
        Text,
        TextButton,
        TextField,
        ValueKey;
import 'package:flutter/services.dart' show TextInputAction, LogicalKeyboardKey;
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/frb/api.dart';
import 'package:lalia/core/frb/api/extension_window.dart';
import 'package:lalia/core/frb/frb_generated.dart';
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/core/protocol.dart' show nativeChannelId;
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/key_fence.dart' show focusedController;
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/reader_warning.dart';
import 'package:lalia/ui/store.dart';
import 'package:lalia/ui/theme.dart' show Look;

import 'extension_adapter.dart' show ExtensionBridge;
import 'support/app.dart';
import 'support/fonts.dart';
import 'support/quiet_bridge.dart';

void main() {
  testWidgets(
    'a private command at 320 pixels waits for Submit and preserves a newer draft',
    (tester) async {
      const copy = ExtensionCopyDto(
        requestsRandom: false,
        requestsDate: false,
        cleanup: false,
        requestsPost: false,
        name: 'metric',
        command: 'units',
        publisher: 'Ada',
        digest: 'unit-test',
        bytes: 123,
      );
      Uint8List package(String name) => Uint8List.fromList([
        for (var i = 0; i < 32; i++) i,
        ...name.codeUnits,
      ]);
      final bridge = ExtensionBridge()
        ..installed = copy
        ..commandPackage = package('dice')
        ..show(0);
      // Only the separate blocked-exit test holds draft writes open.
      bridge.answerSave.complete();
      RustLib.initMock(api: bridge);
      addTearDown(RustLib.dispose);
      final core = await FrbCore.openLocal(dataDir: 'unused');
      final store = await pumpApp(
        tester,
        size: const Size(320, 680),
        core: core,
        disposeAtEnd: false,
      );
      const chat = '#general';
      try {
        await tester.pumpAndSettle();
        // The author can claim any package, even one not installed here.
        const publisher =
            'ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f';
        Future<void> checkClaim(String name) async {
          final claim =
              'The author says the extension $name wrote this. Publisher: $publisher';
          final via = find.text('via $name');
          expect(via, findsOneWidget);
          expect(find.textContaining(publisher), findsNothing);
          expect(find.bySemanticsLabel(claim), findsOneWidget);
          expect(tester.getRect(via).right, lessThanOrEqualTo(320));
          final mouse = await tester.createGesture(
            kind: PointerDeviceKind.mouse,
          );
          await mouse.addPointer(location: tester.getCenter(via));
          await tester.pumpAndSettle();
          final hint = find.text(claim, findRichText: true);
          expect(hint, findsOneWidget);
          final box = tester.getRect(hint);
          expect(box.left, greaterThanOrEqualTo(0));
          expect(box.right, lessThanOrEqualTo(320));
          await mouse.removePointer();
          await tester.pumpAndSettle();
        }

        await checkClaim('dice');
        final longest = 'w' * 32;
        bridge
          ..commandPackage = package(longest)
          ..show(1)
          ..news();
        await tester.pumpAndSettle();
        await checkClaim(longest);
        expect(store.state.core.rows.single.text, 'revision 1');
        bridge.show(2);
        // Whether the store said that any pane may show it.
        Future<bool> runs(ExtensionPhaseDto phase, {bool post = false}) async {
          bridge.extensionRun = ExtensionRunDto(
            grant: BigInt.one,
            instance: BigInt.two,
            copy: copy,
            phase: phase,
            choices: commandAccess(
              quietChat,
            ).edit(submit: true, postAnswer: post, on: true),
            marked: const [],
          );
          final touched = <Set<String>?>[];
          void hear() => touched.add(store.touched);
          store.addListener(hear);
          bridge.news();
          await tester.pumpAndSettle();
          store.removeListener(hear);
          return touched.contains(null);
        }

        await runs(.waitingCapacity);
        expect(find.text('via $longest'), findsNothing);
        expect(
          find.bySemanticsLabel(RegExp('The author says the extension')),
          findsNothing,
        );
        expect(store.state.core.rows.single.text, 'revision 2');
        final field = composer(chat);
        await tester.enterText(field, '/units 3 km');
        await tester.pumpAndSettle();
        expect(
          find.textContaining('/units · metric · Private result\nAda'),
          findsOneWidget,
        );
        // From here on a frame changes only the run.
        bridge.omitRows = true;
        expect(await runs(.waitingHistory), isTrue);
        expect(find.textContaining('/units · metric'), findsNothing);
        expect(find.text('Choose an extension:'), findsNothing);
        expect(await runs(.waitingCapacity), isTrue);
        expect(await runs(.waitingCapacity), isFalse);
        expect(await runs(.waitingCapacity, post: true), isTrue);
        expect(await runs(.waitingCapacity), isTrue);
        expect(find.text('Choose an extension:'), findsOneWidget);
        final choice = find.textContaining('metric · Private result');
        await tester.tap(choice);
        await tester.pumpAndSettle();
        expect(find.textContaining('/units · metric'), findsOneWidget);
        expect(bridge.submissions, isEmpty);
        await tester.sendKeyEvent(LogicalKeyboardKey.enter);
        await tester.pumpAndSettle();
        final sent = bridge.submissions.single;
        expect(sent.copy, copy);
        expect(sent.argument, '3 km');
        expect(sent.channel, quietChat);
        expect(
          find.textContaining('Other extensions are busy.'),
          findsOneWidget,
        );
        expect(await runs(.on_), isTrue);
        expect(find.textContaining('Other extensions are busy.'), findsNothing);
        expect(find.text('Working…'), findsOneWidget);
        await runs(.waitingCapacity);
        expect(
          find.textContaining('Other extensions are busy.'),
          findsOneWidget,
        );
        bridge.omitRows = false;
        await tester.tap(find.text('Dismiss'));
        await tester.pumpAndSettle();
        expect(bridge.submissions.last.argument, isNull);
        expect(bridge.submissions.last.submission, sent.submission);
        bridge.replies.single.complete(
          const ExtensionAnswerDto(title: 'late', lines: ['late']),
        );
        await tester.pumpAndSettle();
        expect(store.state.privateCard, isNull);
        for (final edit in [true, false]) {
          await tester.enterText(field, '/units 3 km');
          await tester.pumpAndSettle();
          await tester.sendKeyEvent(LogicalKeyboardKey.enter);
          await tester.pumpAndSettle();
          if (edit) await tester.enterText(field, 'my newer draft');
          bridge.replies.last.complete(
            const ExtensionAnswerDto(title: 'Units', lines: ['3 km = 3,000 m']),
          );
          await tester.pumpAndSettle();
          final use = find.widgetWithText(TextButton, 'Use as draft');
          expect(tester.widget<TextButton>(use).onPressed != null, !edit);
          await tester.tap(edit ? find.text('Dismiss') : use);
          await tester.pumpAndSettle();
          expect(
            store.state.conv(chat).draft,
            edit ? 'my newer draft' : '3 km = 3,000 m',
          );
        }
        expect(store.state.commandHistory, isEmpty);
        expect(bridge.done, isEmpty);
        expect(typingGoesTo(tester, chat), isTrue);
        expect(store.state.privateCard, isNull);
        await tester.enterText(field, '/units 999 km');
        await tester.pumpAndSettle();
        await tester.sendKeyEvent(LogicalKeyboardKey.enter);
        await tester.pumpAndSettle();
        expect(bridge.submissions.last.argument, '999 km');
        final lines = [for (var i = 0; i < 8; i++) '$i${'x' * 127}'];
        bridge.replies.last.complete(
          ExtensionAnswerDto(title: 'Full result', lines: lines),
        );
        await tester.pumpAndSettle();
        for (final label in ['Full result', 'Dismiss', 'Use as draft']) {
          final part = find.textContaining(label);
          await tester.ensureVisible(part);
          await tester.pumpAndSettle();
          expect(part.hitTestable(), findsOneWidget);
        }
        await tester.tap(find.text('Use as draft'));
        await tester.pumpAndSettle();
        expect(store.state.conv(chat).draft, lines.join('\n'));
        expect(store.state.privateCard, isNull);
        expect(typingGoesTo(tester, chat), isTrue);

        const dice = ExtensionCopyDto(
          requestsRandom: true,
          requestsDate: false,
          cleanup: false,
          requestsPost: true,
          name: 'dice',
          command: 'roll',
          publisher: 'Sam',
          digest: 'roll-test',
          bytes: 123,
        );
        bridge.installed = dice;
        bridge.extensionRun = ExtensionRunDto(
          grant: BigInt.from(3),
          instance: BigInt.from(4),
          copy: dice,
          phase: ExtensionPhaseDto.waitingOpen,
          choices: commandAccess(
            quietChat,
          ).edit(submit: true, postAnswer: true, on: true),
          marked: const [],
        );
        bridge.news();
        await tester.pumpAndSettle();
        await tester.enterText(field, '/roll help');
        await tester.pumpAndSettle();
        await tester.sendKeyEvent(LogicalKeyboardKey.enter);
        await tester.pumpAndSettle();
        expect(bridge.submissions.last.argument, 'help');
        bridge.replies.last.complete(
          const ExtensionAnswerDto(title: 'Dice', lines: ['Write it like 4d6']),
        );
        await tester.pumpAndSettle();
        expect(find.textContaining('Private result · dice'), findsOneWidget);
        expect(find.text('Send this answer'), findsNothing);
        expect(find.text('Use as draft'), findsOneWidget);
        await tester.tap(find.text('Dismiss'));
        await tester.pumpAndSettle();
        expect(store.state.conv(chat).draft, '/roll help');
        await tester.enterText(field, '/roll 4d6');
        await tester.pumpAndSettle();
        expect(
          find.textContaining('/roll · dice · Posts as you\nSam'),
          findsOneWidget,
        );
        await tester.sendKeyEvent(LogicalKeyboardKey.enter);
        await tester.pumpAndSettle();
        final roll = bridge.submissions.last;
        expect(roll.postAnswer, isTrue);
        expect(roll.retry, isFalse);
        expect(roll.argument, '4d6');
        bridge.replies.last.complete(
          const ExtensionAnswerDto(
            title: 'Dice',
            lines: ['4d6: 14'],
            posted: false,
          ),
        );
        await tester.pumpAndSettle();
        expect(find.text('Use as draft'), findsNothing);
        await tester.tap(find.text('Send this answer'));
        await tester.pumpAndSettle();
        final retry = bridge.submissions.last;
        expect(retry.retry, isTrue);
        expect(retry.submission, roll.submission);
        expect(retry.window, roll.window);
        expect(retry.argument, roll.argument);
        bridge.replies.last.complete(
          const ExtensionAnswerDto(title: '', lines: [], posted: true),
        );
        await tester.pumpAndSettle();
        expect(store.state.conv(chat).draft, isEmpty);
        expect(store.state.privateCard, isNull);
        expect(store.state.commandHistory, isEmpty);
        expect(bridge.done, isEmpty);
      } finally {
        await tester.pumpWidget(const SizedBox.shrink());
        await store.close();
        await core.close();
      }
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'only the changed pane rebuilds; a displaced grant keeps its draft',
    (tester) async {
      const second = ExtensionCopyDto(
        records: RecordAccess(read: true, save: true),
        requestsRandom: false,
        requestsDate: false,
        cleanup: false,
        requestsPost: false,
        name: 'tasks',
        pane:
            'extension:93b6c2cd97e6d5e13528e96145af603864c66e0367f1342e5a72018cdf4a4d71:tasks:home',
        publisher: 'Ada',
        digest: 'tasks',
        bytes: 8405,
      );
      final bridge = ExtensionBridge()..installed = _list;
      bridge.otherCopies.add(second);
      RustLib.initMock(api: bridge);
      addTearDown(RustLib.dispose);
      final core = await FrbCore.openLocal(dataDir: 'unused');
      final store = await pumpApp(
        tester,
        size: const Size(1800, 800),
        core: core,
        disposeAtEnd: false,
      );
      final b = second.pane!;
      ExtensionFrameDto frame(
        ExtensionCopyDto copy,
        int instance,
        int revision, {
        ExtensionPhaseDto phase = ExtensionPhaseDto.on_,
      }) {
        final id = BigInt.from(instance);
        final rev = BigInt.from(revision);
        final view = bridge.paneViews[copy.pane];
        return ExtensionFrameDto(
          instance: id,
          revision: rev,
          run: ExtensionRunDto(
            grant: copy == _list ? BigInt.one : BigInt.two,
            instance: id,
            copy: copy,
            phase: phase,
            choices: noAccess.edit(
              channel: quietChat,
              records: const RecordAccess(read: true, save: true),
              on: true,
            ),
            marked: const [],
            drawing: view?.$2 == null || phase != ExtensionPhaseDto.on_
                ? null
                : ExtensionDrawingDto(
                    exposure: view!.$1,
                    revision: rev,
                    rows: [
                      [
                        ExtensionLeafDto(
                          role: .field,
                          key: 1,
                          label: '${copy.name} $revision',
                          checked: false,
                          enabled: true,
                        ),
                      ],
                    ],
                  ),
          ),
        );
      }

      Future<void> publish(
        ExtensionFrameDto first,
        ExtensionFrameDto other,
      ) async {
        bridge.frames = [first, other];
        bridge.news();
        await tester.pumpAndSettle();
      }

      Finder field(String key) => find.descendant(
        of: byId(ident('pane', key)),
        matching: find.byType(TextField),
      );
      try {
        await tester.pumpAndSettle();
        await publish(frame(_list, 1, 1), frame(second, 2, 1));
        store.dispatch(const ShowPage(_key));
        await tester.pumpAndSettle();
        store.dispatch(ShowPage(b));
        await tester.pumpAndSettle();
        expect(bridge.visibility.last.$2, [_key, b]);
        await publish(frame(_list, 1, 2), frame(second, 2, 2));
        await tester.enterText(field(b), 'never sent');
        await tester.pumpAndSettle();
        final before = store.runFor(second);
        final aField = tester.element(field(_key));
        final bField = tester.element(field(b));
        var changed = 0, unchanged = 0;
        final previous = debugOnRebuildDirtyWidget;
        debugOnRebuildDirtyWidget = (element, built) {
          if (element == aField) changed++;
          if (element == bField) unchanged++;
        };
        try {
          await publish(
            frame(_list, 1, 3),
            ExtensionFrameDto(instance: BigInt.two, revision: BigInt.two),
          );
        } finally {
          debugOnRebuildDirtyWidget = previous;
        }
        expect(changed, greaterThan(0));
        expect(unchanged, 0);
        expect(store.runFor(second), same(before));
        expect(tester.element(field(b)), same(bField));
        final expired = tester.widget<TextField>(field(b)).onSubmitted!;
        await publish(
          frame(_list, 1, 4),
          frame(second, 2, 3, phase: .waitingCapacity),
        );
        expect(
          find.textContaining('Other extensions are busy.'),
          findsOneWidget,
        );
        await publish(frame(_list, 1, 5), frame(second, 3, 1));
        await publish(frame(_list, 1, 6), frame(second, 3, 2));
        expect(
          tester.widget<TextField>(field(b)).controller!.text,
          'never sent',
        );
        expect(tester.widget<TextField>(field(_key)).controller!.text, isEmpty);
        await publish(
          frame(_list, 1, 7, phase: .failed),
          ExtensionFrameDto(instance: BigInt.from(3), revision: BigInt.two),
        );
        expect(find.text('never sent'), findsOneWidget);
        expired('never sent');
        await tester.pumpAndSettle();
        expect(bridge.actions, isEmpty);
        await tester.enterText(field(b), 'B only');
        await tester.testTextInput.receiveAction(TextInputAction.done);
        await tester.pumpAndSettle();
        expect(bridge.recipients, [(b, BigInt.from(3))]);
        expect(bridge.actions.single.control, 1);
        expect(bridge.actions.single.text, 'B only');
        expect(tester.widget<TextField>(field(b)).controller!.text, isEmpty);
        store.dispatch(CloseItem(b));
        await tester.pumpAndSettle();
        expect(bridge.visibility.last.$2, [_key]);
        store.dispatch(const CloseItem(_key));
        await tester.pumpAndSettle();
        expect(bridge.visibility.last.$2, isEmpty);
        expect(
          bridge.visibility.map((v) => v.$1),
          orderedEquals(
            List.generate(bridge.visibility.length, (i) => BigInt.from(i + 1)),
          ),
        );
      } finally {
        await tester.pumpWidget(const SizedBox.shrink());
        await store.close();
        await core.close();
      }
    },
  );

  testWidgets('a shared calendar signs only a current, confirmed change', (
    tester,
  ) async {
    await tester.runAsync(loadFontsForPictures);
    const copy = ExtensionCopyDto(
      requestsRandom: false,
      requestsDate: true,
      cleanup: false,
      requestsPost: false,
      name: 'dates',
      pane:
          'extension:93b6c2cd97e6d5e13528e96145af603864c66e0367f1342e5a72018cdf4a4d71:dates:home',
      publisher: 'Ada',
      digest: 'checked',
      bytes: 9000,
      records: RecordAccess(read: true, save: true),
    );
    const warning = ReaderWarningDto(
      old: ['Jo'],
      unknown: ['Pat'],
      inline: ['Jo'],
    );
    final bridge = ExtensionBridge()..installed = copy;
    RustLib.initMock(api: bridge);
    final core = await FrbCore.openLocal(dataDir: 'unused');
    final store = await pumpApp(
      tester,
      core: core,
      disposeAtEnd: false,
      wallClock: () => 0,
      // At 02:00 the clock returns to 01:00 for a second time.
      calendarOffset: (stamp) => stamp < 7200000 ? 0 : -3600000,
    );
    try {
      var revision = 0;
      Future<void> show({
        bool save = true,
        String? version,
        bool warn = false,
        bool damage = false,
        ExtensionCalendarStepDto step = ExtensionCalendarStepDto.month,
        int first = 1,
        int last = 31,
        bool more = false,
        ExtensionDrawingErrorDto? error,
        ExtensionSpaceDto? space,
      }) async {
        bridge.extensionRun = ExtensionRunDto(
          grant: BigInt.one,
          instance: BigInt.one,
          copy: copy,
          phase: ExtensionPhaseDto.on_,
          space: space,
          choices: noAccess.edit(
            channel: quietChat,
            on: true,
            records: RecordAccess(read: true, save: save),
            localDate: true,
          ),
          marked: const [],
          drawing: bridge.views.lastOrNull?.$2 == null
              ? null
              : ExtensionDrawingDto(
                  exposure: bridge.views.last.$1,
                  revision: BigInt.from(++revision),
                  rows: const [],
                  error: error,
                  calendar: ExtensionCalendarDto(
                    year: 1970,
                    month: 1,
                    step: step,
                    firstDay: first,
                    lastDay: last,
                    more: more,
                    moreUnreadable: false,
                    unreadable: [
                      if (damage)
                        const ExtensionUnreadableEventDto(
                          target: 'broken',
                          author: 'Pat',
                        ),
                    ],
                    budget: 901,
                    readers: warn ? warning : null,
                    rules: const [
                      ExtensionFieldDto(
                        label: 'Title',
                        multiline: false,
                        mandatory: true,
                      ),
                      ExtensionFieldDto(
                        label: 'Details',
                        multiline: true,
                        mandatory: false,
                      ),
                    ],
                    events: [
                      if (version != null)
                        ExtensionEventDto(
                          target: 'create',
                          version: version,
                          damaged: damage,
                          author: 'Jo',
                          budget: 892,
                          value: const ExtensionEventValueDto(
                            allDay: true,
                            start: 0,
                            end: 1,
                            fields: ['Picnic', 'Park'],
                          ),
                        ),
                    ],
                  ),
                ),
        );
        bridge.news();
        await tester.pumpAndSettle();
      }

      Future<void> tap(String word) async {
        final button = find.text(word).last;
        await tester.ensureVisible(button);
        await tester.pumpAndSettle();
        await tester.tap(button);
        await tester.pumpAndSettle();
      }

      Future<void> type(String field, String text) async {
        final box = find.widgetWithText(TextField, field);
        await tester.ensureVisible(box);
        await tester.enterText(box, text);
        await tester.pumpAndSettle();
      }

      final presses = bridge.calendarPresses;
      final submit = find.widgetWithText(TextButton, 'Submit');
      await tester.pumpAndSettle();
      await show();
      store.dispatch(ShowPage(copy.pane!));
      await tester.pumpAndSettle();
      await show(warn: true);
      expect(find.text('Jo can’t see this yet'), findsOneWidget);
      await tap('New event');
      expect(tester.widget<TextButton>(submit).onPressed, isNull);
      await type('Title (required)', 'é' * 448);
      expect(find.text('1 byte over the limit'), findsOneWidget);
      expect(tester.widget<TextButton>(submit).onPressed, isNull);
      await type('Title (required)', 'Picnic');
      await type('Last date (YYYY-MM-DD)', '1970-02-31');
      expect(tester.widget<TextButton>(submit).onPressed, isNull);
      await type('Last date (YYYY-MM-DD)', '1970-01-01');
      await tap('Submit');
      expect(
        find.text(warning.question(ReaderKind.dated, 'General')),
        findsOneWidget,
      );
      await tap('Cancel');
      expect(find.text('Picnic'), findsOneWidget);
      await tap('Submit');
      store.dispatch(const OpenOverview());
      await tester.pumpAndSettle();
      expect(bridge.views.last.$2, isNull);
      store.dispatch(const Escape());
      await tester.pumpAndSettle();
      await show(warn: true);
      expect(find.text('Start anyway'), findsNothing);
      expect(find.text('Picnic'), findsOneWidget);
      expect(presses, isEmpty);
      await tap('Submit');
      await tap('Start anyway');
      expect(presses.single.action, ExtensionCalendarActionDto.createAnyway);
      expect(presses.single.actionId, isNotEmpty);
      expect(presses.single.value!.fields, ['Picnic', '']);
      expect(presses.single.value!.start, 0);
      expect(presses.single.value!.end, 1);
      await show(version: 'one');
      expect(find.text('1 January 1970 · All day'), findsOneWidget);
      expect(find.bySemanticsLabel('Remove Picnic'), findsOneWidget);
      await tap('Edit Picnic');
      expect(find.text('878 bytes left'), findsOneWidget);
      await type('Title (required)', 'Lunch');
      // A change even to a field this editor cannot see expires Submit.
      await show(version: 'two');
      expect(find.text('Lunch'), findsOneWidget);
      expect(tester.widget<TextButton>(submit).onPressed, isNull);
      await tap('Keep editing my draft');
      bridge.actionFailure = ExtensionFailureDto.changed;
      await tap('Submit');
      await show(version: 'two', space: ExtensionSpaceDto.full);
      expect(find.text('Lunch'), findsOneWidget);
      expect(find.text('Allow more'), findsOneWidget);
      expect(presses, hasLength(2));
      expect(presses.last.action, ExtensionCalendarActionDto.edit);
      expect(presses.last.target, 'create');
      expect(presses.last.value!.fields, ['Lunch', 'Park']);
      bridge.actionFailure = null;
      await tap('Cancel');
      await tap('Remove Picnic');
      expect(find.text('Remove ‘Picnic’ by Jo for everyone?'), findsOneWidget);
      await show(version: 'three');
      expect(find.text('Remove for everyone'), findsNothing);
      await tap('Remove Picnic');
      await tap('Remove for everyone');
      expect(presses, hasLength(3));
      expect(presses.last.action, ExtensionCalendarActionDto.remove);
      expect(presses.last.target, 'create');
      expect(presses.last.value, isNull);
      await show(save: false, version: 'three');
      expect(find.text('Picnic'), findsOneWidget);
      for (final action in ['New event', 'Edit Picnic', 'Remove Picnic']) {
        expect(find.text(action), findsNothing);
      }
      await show(save: false, error: ExtensionDrawingErrorDto.tooMuch);
      expect(find.text('Too much to show here'), findsOneWidget);
      expect(find.text('Picnic'), findsNothing);
      await tap('Next month');
      expect(presses, hasLength(4));
      expect(presses.last.action, ExtensionCalendarActionDto.next);
      expect(presses.last.actionId, isNull);
      expect(presses.last.value, isNull);
      await show();
      await tap('New event');
      await type('Title (required)', 'Night shift');
      await tap('All day');
      await type('Start time (HH:MM)', '01:15');
      await type('End time (HH:MM)', '01:45');
      expect(tester.widget<TextButton>(submit).onPressed, isNull);
      await tap('Start UTC');
      await tap('End UTC-01:00');
      final reply = bridge.calendarReply = Completer<void>();
      await tap('Submit');
      expect(presses.last.value!.start, 4500000);
      expect(presses.last.value!.end, 9900000);
      // A fresh frame can arrive before the answer to Submit. No text
      // changes when the user picks the later occurrence of 01:15.
      await show();
      await tap('Start UTC-01:00');
      reply.complete();
      await tester.pumpAndSettle();
      expect(find.text('Night shift'), findsOneWidget);
      bridge.calendarReply = null;
      await tap('Submit');
      expect(presses.last.value!.start, 8100000);
      expect(presses.last.value!.end, 9900000);
      expect(find.text('Night shift'), findsNothing);
      await show(version: 'four');
      await tap('Edit Picnic');
      await type('Title (required)', 'Bring a blanket');
      await show(warn: true);
      expect(
        find.text('This event is no longer in this month.'),
        findsOneWidget,
      );
      expect(tester.widget<TextButton>(submit).onPressed, isNull);
      final count = presses.length;
      await tap('Keep as a new event');
      expect(find.text('Bring a blanket'), findsOneWidget);
      await tap('Submit');
      expect(presses, hasLength(count));
      await tap('Start anyway');
      expect(presses.last.action, ExtensionCalendarActionDto.createAnyway);
      expect(presses.last.target, isNull);
      expect(presses.last.value!.fields, ['Bring a blanket', 'Park']);
      await show(damage: true, save: false, version: 'five');
      expect(find.text("One event can't be read here."), findsOneWidget);
      expect(
        find.text("One version of this event can't be read here."),
        findsOneWidget,
      );
      expect(find.text('Remove'), findsNothing);
      await show(damage: true, version: 'five');
      expect(find.text('Edit Picnic'), findsOneWidget);
      await tap('Remove');
      expect(
        find.text("Remove an event by Pat that can't be read, for everyone?"),
        findsOneWidget,
      );
      await show(damage: true, version: 'six');
      expect(find.text('Remove for everyone'), findsNothing);
      await tap('Remove');
      await tap('Remove for everyone');
      expect(presses, hasLength(count + 2));
      expect(presses.last.action, ExtensionCalendarActionDto.remove);
      expect(presses.last.target, 'broken');
      expect(presses.last.value, isNull);
      await show(save: false, error: ExtensionDrawingErrorDto.tooMuch);
      await tap('Show by week');
      expect(presses.last.action, ExtensionCalendarActionDto.narrow);
      expect(presses.last.actionId, isNull);
      await show(
        step: ExtensionCalendarStepDto.week,
        first: 8,
        last: 14,
        error: ExtensionDrawingErrorDto.tooMuch,
      );
      expect(find.text('8–14 January 1970'), findsOneWidget);
      expect(find.text('Previous week'), findsOneWidget);
      await tap('Show by day');
      expect(presses.last.action, ExtensionCalendarActionDto.narrow);
      await show(
        step: ExtensionCalendarStepDto.day,
        first: 8,
        last: 8,
        more: true,
        version: 'six',
      );
      expect(
        find.text('More events on this day than fit here'),
        findsOneWidget,
      );
      expect(find.text('Remove Picnic'), findsOneWidget);
      expect(find.text('Next day'), findsOneWidget);
      await tap('New event');
      expect(find.text('1970-01-08'), findsNWidgets(2));
      await tap('Cancel');
      await tap('Whole month');
      expect(presses.last.action, ExtensionCalendarActionDto.wholeMonth);
      expect(presses.last.actionId, isNull);
      expect(bridge.actions, isEmpty);
    } finally {
      await tester.pumpWidget(const SizedBox.shrink());
      await store.close();
      await core.close();
      RustLib.dispose();
    }
  });

  for (final people in [false, true]) {
    testWidgets(
      'directory opens only the checked ${people ? 'person' : 'channel'}',
      (tester) async {
        await tester.runAsync(loadFontsForPictures);
        final archive = '00${'02' * 31}';
        final private = '04' * 32;
        final bridge = ExtensionBridge()..installed = _directory;
        bridge.channels.addAll({archive: 'Outings', private: 'Private chat'});
        bridge.archived.add(archive);
        bridge.direct.add(private);
        final jo = '11' * 32, other = '12' * 32;
        final person = ExtensionDestinationDto(person: true, id: jo);
        bridge.privatePartners[private] = jo;
        for (final account in [jo, other]) {
          bridge.people.add(
            NetworkNameDto(
              memberIdHex: account,
              deviceHex: account == jo ? '21' * 32 : '22' * 32,
              displayName: 'Jo',
              keepsFiles: false,
              code: 'code',
              confirmed: true,
              memberActive: true,
              founder: false,
              manages: false,
              admin: false,
              canRemove: false,
              canSetAdmin: false,
              active: true,
            ),
          );
        }
        RustLib.initMock(api: bridge);
        final core = await FrbCore.openLocal(dataDir: 'unused');
        final store = await pumpApp(tester, core: core, disposeAtEnd: false);
        try {
          final channel = ExtensionDestinationDto(person: false, id: archive);
          final general = ExtensionDestinationDto(person: false, id: quietChat);
          var revision = 0;
          Future<void> publish({bool details = false}) async {
            bridge.extensionRun = ExtensionRunDto(
              grant: BigInt.one,
              instance: BigInt.one,
              copy: _directory,
              phase: ExtensionPhaseDto.on_,
              choices: noAccess.edit(
                spaceMb: 0,
                on: true,
                sources: noSources.change(
                  channels: !people,
                  unread: details,
                  people: people,
                  presence: details,
                ),
              ),
              marked: const [],
              drawing: bridge.views.lastOrNull?.$2 == null
                  ? null
                  : ExtensionDrawingDto(
                      exposure: bridge.views.last.$1,
                      revision: BigInt.from(++revision),
                      rows: const [],
                      directory: ExtensionDirectoryDto(
                        entries: [
                          general,
                          // Even a bad native frame cannot expose a DM as a channel.
                          ExtensionDestinationDto(person: false, id: private),
                          channel,
                          person,
                          ExtensionDestinationDto(person: true, id: other),
                        ],
                        more: true,
                        back: false,
                      ),
                    ),
            );
            bridge.news();
            await tester.pumpAndSettle();
          }

          await tester.pumpAndSettle();
          await publish();
          final key = _directory.pane!;
          store.dispatch(ShowPage(key));
          await tester.pumpAndSettle();
          expect(bridge.views.last.$2!.focused, isTrue);
          await publish();
          Finder inPane(String label) => find.descendant(
            of: byId(ident('pane', key)),
            matching: find.textContaining(label),
          );
          expect(inPane('Private chat'), findsNothing);
          expect(inPane('unread'), findsNothing);
          expect(inPane('Not connected'), findsNothing);
          expect(bridge.selections, isEmpty);
          if (people) {
            expect(inPane('Outings'), findsNothing);
            final name = store.state.networkAccountName(jo);
            expect(name, contains('Jo'));
            expect(name, endsWith('#1'));
            expect(inPane(name), findsOneWidget);
            expect(
              inPane(store.state.networkAccountName(other)),
              findsOneWidget,
            );
            bridge.selected = person;
            await tester.tap(inPane(name));
            await tester.pumpAndSettle();
            expect(bridge.selections.single.index, 3);
            expect(
              store.state.dialog,
              isA<MembersDialog>().having((d) => d.query, 'person', jo).having(
                (d) => d.expanded,
                'expanded',
                {ident('member', jo)},
              ),
            );
            store.dispatch(const Escape());
            await tester.pumpAndSettle();
            await publish(details: true);
            expect(inPane('Not connected'), findsNWidgets(2));
            await tester.tap(
              find.descendant(
                of: byId(ident('pane', key)),
                matching: byHint('Message $name'),
              ),
            );
            await tester.pumpAndSettle();
            expect(store.state.activeChat, private);
            expect(bridge.selections.map((p) => p.index), [3, 3]);
            expect(bridge.actions, isEmpty);
            return;
          }
          expect(inPane('Jo'), findsNothing);
          expect(inPane('Outings'), findsOneWidget);
          expect(inPane('Archived'), findsOneWidget);
          await tester.tap(inPane('More'));
          await tester.pumpAndSettle();
          expect(
            bridge.selections.single.action,
            ExtensionDirectoryActionDto.more,
          );
          await publish(details: true);
          expect(inPane('Archived · 0 unread'), findsOneWidget);
          bridge.selected = general;
          await tester.tap(inPane('Outings'));
          await tester.pumpAndSettle();
          expect(inPane('This changed just now. Look again.'), findsOneWidget);
          expect(store.state.activeChat, key);
          expect(bridge.selections.last.index, 2);
          bridge.selected = channel;
          await publish(details: true);
          await tester.tap(inPane('Outings'));
          await tester.pumpAndSettle();
          expect(store.state.activeChat, nativeChannelId(archive));
          expect(bridge.selections, hasLength(3));
          expect(bridge.actions, isEmpty);
        } finally {
          await tester.pumpWidget(const SizedBox.shrink());
          await store.close();
          await core.close();
          RustLib.dispose();
        }
      },
    );
  }

  testWidgets(
    'opening a pane moves focus away from a live chat selection',
    (tester) async {
      final store = await pumpApp(tester);
      const chat = '#general';
      final field = composer(chat);
      await tester.enterText(field, 'a draft beside the list');
      await tester.pumpAndSettle();
      await tester.tap(field);
      await tester.pumpAndSettle();
      expect(typingGoesTo(tester, chat), isTrue);
      final input = tester.widget<TextField>(field).controller!;
      final selection = input.selection;
      expect(selection.isValid, isTrue);

      // Opening beside chat rebuilds the field and takes focus in one frame.
      store.dispatch(const ShowPage(_key));
      await tester.pumpAndSettle();
      expect(store.state.activeChat, _key);
      expect(typingGoesTo(tester, chat), isFalse);
      expect(tester.widget<TextField>(field).controller!.selection, selection);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets('restart restores the On pane without a click or an old draft', (
    tester,
  ) async {
    await tester.runAsync(loadFontsForPictures);
    final first = ExtensionBridge()..installed = _list;
    final field = find.descendant(
      of: byId(ident('pane', _key)),
      matching: find.byType(TextField),
    );
    for (final bridge in [first, ExtensionBridge()..installed = _list]) {
      final restarting = bridge != first;
      if (restarting) bridge.preferences = first.preferences!;
      RustLib.initMock(api: bridge);
      final core = await FrbCore.openLocal(dataDir: 'unused');
      final store = await pumpApp(tester, core: core, disposeAtEnd: false);
      try {
        await tester.pumpAndSettle();
        if (!restarting) store.dispatch(ShowPage(_key));
        await tester.pumpAndSettle();
        expect(store.state.activeChat, _key);
        expect(bridge.resumed, [_key]);
        expect(bridge.switches, isEmpty);
        expect(bridge.actions, isEmpty);
        await _pane(tester, 1280, store, bridge, restart: true);
        expect(tester.widget<TextField>(field).controller!.text, isEmpty);
        if (!restarting) {
          await tester.enterText(field, 'private old draft');
          await tester.pumpAndSettle();
          expect(find.text('private old draft'), findsOneWidget);
        }
        expect(bridge.actions, isEmpty);
      } finally {
        await tester.pumpWidget(const SizedBox.shrink());
        await store.close();
        await core.close();
        RustLib.dispose();
      }
    }
  });
  for (final width in [320.0, 1100.0]) {
    testWidgets('only Submit releases pane text at $width', (tester) async {
      await tester.runAsync(loadFontsForPictures);
      final bridge = ExtensionBridge()..installed = _list;
      bridge.rows
        ..clear()
        ..addAll([
          quietMessage(1, 'Shall we have a picnic by the lake?', mine: false),
          quietMessage(2, 'Yes! I can bring the tea.', mine: true),
          quietMessage(3, 'I’ll bring apples and a blanket.', mine: false),
        ]);
      RustLib.initMock(api: bridge);
      addTearDown(RustLib.dispose);
      final core = await FrbCore.openLocal(dataDir: 'unused');
      final store = await pumpApp(
        tester,
        size: Size(width, 800),
        core: core,
        calendarOffset: (_) => 5400000,
        disposeAtEnd: false,
      );
      try {
        await _pane(tester, width, store, bridge);
      } finally {
        await tester.pumpWidget(const SizedBox.shrink());
        await store.close();
        await core.close();
      }
    });
  }
  for (final width in [320.0, 1280.0]) {
    testWidgets('marks leave all three messages in place at $width', (
      tester,
    ) async {
      final bridge = ExtensionBridge()
        ..outside = const OutsideDto(
          name: 'Mira',
          writerId: '42',
          program: false,
          stickers: [],
          files: 0,
        )
        ..show(1);
      bridge.rows.addAll([
        quietMessage(2, 'film', mine: false),
        quietMessage(3, 'A film tonight?\n' * 4, mine: false),
      ]);
      RustLib.initMock(api: bridge);
      addTearDown(RustLib.dispose);
      final core = await FrbCore.openLocal(dataDir: 'unused');
      final store = await pumpApp(
        tester,
        size: Size(width, 800),
        core: core,
        disposeAtEnd: false,
      );
      try {
        await _check(tester, width, store, bridge);
      } finally {
        // Drain the mock frame stream within the widget test's clock.
        await store.close();
        await core.close();
      }
    });
  }
}

const _key =
    'extension:93b6c2cd97e6d5e13528e96145af603864c66e0367f1342e5a72018cdf4a4d71:list:home';
const _directory = ExtensionCopyDto(
  requestsRandom: false,
  requestsDate: false,
  cleanup: false,
  requestsPost: false,
  name: 'directory',
  pane:
      'extension:93b6c2cd97e6d5e13528e96145af603864c66e0367f1342e5a72018cdf4a4d71:directory:home',
  publisher: 'Ada',
  digest: 'checked',
  bytes: 8405,
  sources: ExtensionSourcesDto(
    people: true,
    presence: true,
    channels: true,
    unread: true,
  ),
);
const _list = ExtensionCopyDto(
  records: RecordAccess(read: true, save: true),
  requestsRandom: false,
  requestsDate: false,
  cleanup: false,
  requestsPost: false,
  name: 'list',
  pane: _key,
  publisher: 'Ada',
  digest: 'checked',
  bytes: 8405,
);

Future<void> _pane(
  WidgetTester tester,
  double width,
  Store store,
  ExtensionBridge bridge, {
  bool restart = false,
}) async {
  var revision = 0;
  ExtensionLeafDto leaf(
    ExtensionRoleDto role,
    int key,
    String label, {
    bool checked = false,
    bool enabled = true,
    int? column,
    int? tone,
    String? spoken,
    int? stampMs,
    bool? creates,
  }) => ExtensionLeafDto(
    role: role,
    key: key,
    label: label,
    checked: checked,
    enabled: key != 0 && enabled,
    column: column,
    tone: tone,
    spoken: spoken,
    stampMs: stampMs,
    creates: creates,
  );
  Future<void> publish({
    BigInt? exposure,
    bool sameRevision = false,
    bool items = false,
    bool tea = false,
    bool earlier = false,
    bool save = true,
    List<List<ExtensionLeafDto>>? tree,
    int fieldKey = 1,
    ExtensionDrawingErrorDto? error,
    ExtensionSpaceDto? space,
    ExtensionPhaseDto phase = ExtensionPhaseDto.on_,
    ExtensionRecordsDto records = const ExtensionRecordsDto(
      missing: 0,
      more: false,
      back: false,
    ),
  }) async {
    bridge.extensionRun = ExtensionRunDto(
      grant: BigInt.one,
      instance: BigInt.one,
      copy: _list,
      phase: phase,
      space: space,
      choices: ExtensionChoicesDto(
        postAnswer: false,
        spaceMb: 50,
        on_: true,
        channel: quietChat,
        read: false,
        mark: false,
        random: false,
        localDate: false,
        records: RecordAccess(read: true, save: save),
      ),
      marked: const [],
      drawing: exposure == null
          ? null
          : ExtensionDrawingDto(
              exposure: exposure,
              revision: BigInt.from(sameRevision ? revision : ++revision),
              error: error,
              records: records,
              rows: error != null && !items
                  ? []
                  : tree ??
                        [
                          [leaf(ExtensionRoleDto.field, fieldKey, 'Add item')],
                          if (earlier)
                            [
                              leaf(ExtensionRoleDto.checkbox, 304, 'Bread'),
                              leaf(ExtensionRoleDto.button, 305, 'Remove'),
                            ],
                          if (tea)
                            [leaf(ExtensionRoleDto.checkbox, 256, 'Tea')],
                          if (items)
                            for (final (i, label) in [
                              'Tea',
                              'Apples',
                              'Picnic blanket',
                            ].indexed)
                              [
                                leaf(
                                  ExtensionRoleDto.checkbox,
                                  256 + 16 * i,
                                  label,
                                  checked: i == 0,
                                ),
                                leaf(
                                  ExtensionRoleDto.button,
                                  257 + 16 * i,
                                  'Remove',
                                ),
                              ],
                        ],
            ),
    );
    bridge.news();
    await tester.pumpAndSettle();
  }

  await tester.pumpAndSettle();
  await publish();
  if (restart) {
    final (exposure, view) = bridge.views.last;
    expect(view, isNotNull);
    await publish(exposure: exposure);
    return;
  }
  store.dispatch(const OpenSettings());
  store.dispatch(const OpenExtensionSettings());
  await tester.pumpAndSettle();
  expect(
    find.text('Read this extension’s records in this channel'),
    findsOneWidget,
  );
  expect(find.text('Read messages shown to you in this channel'), findsNothing);
  final open = find.text('Open beside chat');
  await tester.ensureVisible(open);
  await tester.tap(open);
  await tester.pumpAndSettle();
  final s = store.state;
  expect(s.activeChat, _key);
  expect(s.name(_key), 'list');
  expect(byHint('Extension by 93b6c2cd…'), findsOneWidget);
  expect(s.comesBack(_key), isTrue);
  expect(s.page('extension:bad:list:home'), isNull);
  expect(s.visibleItems.length, width == 320 ? 1 : 2);
  final (first, view) = bridge.views.last;
  expect(view!.focused, isTrue);
  final field = find.descendant(
    of: byId(ident('pane', _key)),
    matching: find.byType(TextField),
  );
  // The initial selection has no earlier page or guest controls to fall back on.
  await publish(exposure: first, error: .tooMuch);
  final overflow = find.text('Too much to show here');
  expect(overflow, findsOneWidget);
  final overflowStatus = tester.getSemantics(overflow).getSemanticsData();
  expect(overflowStatus.flagsCollection.isLiveRegion, isTrue);
  expect(find.text('First'), findsNothing);
  expect(find.text('More'), findsNothing);
  expect(field, findsNothing);
  expect(bridge.actions, isEmpty);
  await publish(exposure: first);
  Future<void> type(String text) async {
    await tester.enterText(field, text);
    await tester.pump();
  }

  await type('Tea');
  await publish(exposure: first, space: ExtensionSpaceDto.near);
  expect(find.textContaining('80% of its 50 MB'), findsOneWidget);
  await publish(exposure: first, space: ExtensionSpaceDto.full);
  expect(find.text('This extension has used its 50 MB here.'), findsOneWidget);
  expect(find.text('Allow more'), findsOneWidget);
  expect(find.text('Tea'), findsOneWidget);
  await publish(exposure: first);
  expect(find.text('Allow more'), findsNothing);
  expect(focusedController?.text, 'Tea');
  expect(bridge.actions, isEmpty, reason: 'text before Submit');
  await tester.sendKeyEvent(LogicalKeyboardKey.enter);
  await tester.pumpAndSettle();
  final sent = bridge.actions.single;
  expect(
    (sent.exposure, sent.control, sent.text, sent.checked),
    (first, 1, 'Tea', null),
  );
  await tester.testTextInput.receiveAction(TextInputAction.done);
  expect(bridge.actions, hasLength(1), reason: 'duplicate activation');
  await publish();
  expect(field, findsOneWidget, reason: 'field during draw');
  expect(focusedController?.text, '', reason: 'Enter keeps focus');
  await publish(exposure: first, tea: true);
  tester.testTextInput.enterText('Apples');
  await tester.pump();
  await tester.sendKeyEvent(LogicalKeyboardKey.enter);
  await tester.pumpAndSettle();
  expect(bridge.actions.map((a) => a.text), ['Tea', 'Apples']);
  expect(bridge.actions.map((a) => a.actionId).toSet(), hasLength(2));
  await publish();
  expect(find.text('Tea'), findsOneWidget, reason: 'list during draw');
  expect(find.text('Opening…'), findsNothing);
  await publish(exposure: first, items: true);
  expect(find.bySemanticsLabel('Apples'), findsOneWidget);
  final height =
      tester.getCenter(find.text('Apples')).dy -
      tester.getCenter(find.text('Tea')).dy;
  // The test font can wrap the Remove button at phone width.
  expect(height, inInclusiveRange(40, width == 320 ? 56 : 54));
  await tester.runAsync(() => picture(tester, 'list-${width.toInt()}'));
  if (width == 320) {
    final apple = tester.getSemantics(find.bySemanticsLabel('Apples'));
    expect(apple.getSemanticsData().hasAction(SemanticsAction.tap), isTrue);
    apple.owner!.performAction(apple.id, SemanticsAction.tap);
  } else {
    // The suffix, Tea and its Remove button precede Apples.
    for (var i = 0; i < 4; i++) {
      await tester.sendKeyEvent(LogicalKeyboardKey.tab);
      await tester.pumpAndSettle();
    }
    final checkbox = Focus.of(tester.element(find.text('Apples')));
    expect(checkbox.hasPrimaryFocus, isTrue, reason: 'Tab to Apples');
    // A backdated operation arrived from the other computer.
    await publish(exposure: first, items: true, earlier: true);
    expect(
      Focus.of(tester.element(find.text('Apples'))).hasPrimaryFocus,
      isTrue,
      reason: 'focus follows Apples after insertion',
    );
    await tester.sendKeyEvent(LogicalKeyboardKey.space);
    expect(bridge.actions.last.control, 272);
    await publish();
    expect(checkbox.hasPrimaryFocus, isTrue, reason: 'tick keeps focus');
    await publish(exposure: first, items: true);
    expect(checkbox.hasPrimaryFocus, isTrue, reason: 'tick keeps focus');
  }
  await tester.pump();
  expect(bridge.actions.last.checked, isTrue);
  expect(bridge.actions.last.text, isNull);
  await publish(exposure: first, items: true);
  await tester.tap(find.text('Remove').last);
  await tester.pump();
  expect(bridge.actions.last.control, 289);
  expect(bridge.actions.last.text, isNull);
  await publish(exposure: first);
  if (width == 1100) {
    await type('in progress');
    store.dispatch(const FocusColumn(-1));
    await tester.pumpAndSettle();
    expect(bridge.views.last.$2!.focused, isFalse);
    await publish(exposure: bridge.views.last.$1);
    await tester.tap(field);
    await tester.pumpAndSettle();
    expect(store.state.activeChat, _key);
    expect(bridge.views.last.$2!.focused, isTrue);
    expect(field, findsOneWidget, reason: 'return to field');
    tester.widget<TextField>(field).onSubmitted!('in progress');
    expect(bridge.actions, hasLength(4), reason: 'expired while focusing');
    await publish(exposure: bridge.views.last.$1);
    expect(focusedController?.text, 'in progress', reason: 'return to field');
    expect(bridge.actions, hasLength(4));
  }
  await type('é' * 513);
  await tester.tap(byHint('Add item'));
  await tester.pump();
  expect(find.textContaining('Too long.'), findsOneWidget);
  expect(find.text('é' * 513), findsOneWidget);
  await type('private');
  final hiddenSubmit = tester.widget<TextField>(field).onSubmitted!;
  await tester.sendKeyEvent(LogicalKeyboardKey.tab);
  await tester.pump();
  expect(focusedController?.text, isNot('private'), reason: 'Tab leaves field');
  store.dispatch(const OpenOverview());
  await tester.pumpAndSettle();
  expect(bridge.views.last.$2, isNull, reason: 'covered pane');
  expect(field, findsNothing);
  hiddenSubmit('private');
  store.dispatch(const Escape());
  await tester.pumpAndSettle();
  final second = bridge.views.last.$1;
  expect(second, greaterThan(first));
  await publish(exposure: first);
  expect(field, findsNothing, reason: 'late reply');
  await publish(exposure: second);
  expect(find.text('private'), findsOneWidget, reason: 'draft under overview');
  await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
  await tester.sendKeyEvent(LogicalKeyboardKey.keyK);
  await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
  await tester.pumpAndSettle();
  expect(field, findsNothing);
  expect(bridge.views.last.$2, isNull, reason: 'picker covers the pane');
  await tester.sendKeyEvent(LogicalKeyboardKey.escape);
  await tester.pumpAndSettle();
  await publish(exposure: bridge.views.last.$1);
  expect(find.text('private'), findsOneWidget, reason: 'draft under picker');
  for (final (cover, uncover) in [
    (const OpenSettings(), const Escape()),
    if (width == 320) (const DrawerChanged(true), const DrawerChanged(false)),
    (const JumpStart(), const JumpCancel()),
    if (width == 320) (const FocusColumn(-1), const FocusItem(_key)),
  ]) {
    store.dispatch(cover);
    await tester.pumpAndSettle();
    expect(field, findsNothing, reason: '$cover');
    expect(bridge.views.last.$2, isNull, reason: '$cover');
    store.dispatch(uncover);
    await tester.pumpAndSettle();
    await publish(exposure: bridge.views.last.$1);
    expect(find.text('private'), findsOneWidget, reason: '$uncover');
  }
  await publish(exposure: bridge.views.last.$1, fieldKey: 5);
  await publish(exposure: bridge.views.last.$1);
  expect(find.text('private'), findsNothing, reason: 'reused field key');
  await type('closed');
  final closedSubmit = tester.widget<TextField>(field).onSubmitted!;
  store.dispatch(const CloseItem(_key));
  await tester.pumpAndSettle();
  expect(bridge.views.last.$2, isNull, reason: 'closed pane');
  closedSubmit('closed');
  store.dispatch(const ShowPage(_key));
  await tester.pumpAndSettle();
  final third = bridge.views.last.$1;
  await publish(exposure: third, error: ExtensionDrawingErrorDto.newer);
  expect(find.text('This pane needs a newer Lalia.'), findsOneWidget);
  expect(field, findsNothing);
  await publish(exposure: third, items: true);
  expect(find.text('closed'), findsNothing);

  List<List<ExtensionLeafDto>> board({bool moved = false}) => [
    [leaf(.text, 0, 'To do')],
    if (!moved) [leaf(.field, 1, 'Add item', column: 0)],
    [leaf(.button, 2, 'Move tea')],
    [
      for (var i = 0; i < 4; i++)
        leaf(.cell, 0, 'ABCD'[i], spoken: 'Tile $i', tone: i),
    ],
    [leaf(.cell, 0, 'E', spoken: 'Last tile')],
    [leaf(.text, 0, 'Completed', column: 1)],
    [leaf(.page, 3, 'Next board', column: 1)],
    if (moved) [leaf(.field, 1, 'Add item', column: 1)],
    [leaf(.time, 0, '', stampMs: 0, column: 1)],
    [leaf(.page, 4, 'Previous board', column: 1, enabled: false)],
  ];

  await publish(exposure: third, tree: board());
  final left = find.text('To do'), right = find.text('Completed');
  void checkBoard({required bool stacked}) {
    final first = tester.getRect(left), second = tester.getRect(right);
    if (stacked) {
      expect(second.left, first.left);
      final edge = tester.getBottomLeft(find.bySemanticsLabel('Last tile'));
      expect(second.top, greaterThan(edge.dy));
    } else {
      expect(second.top, first.top);
      expect(second.left, greaterThan(first.right));
    }
  }

  checkBoard(stacked: width == 320);
  expect(find.text('1970-01-01 01:30 UTC+01:30'), findsOneWidget);
  final look = Look.of(tester.element(left));
  final tones = [look.text, look.accent, look.warning, look.dim];
  final tile = tester.getSize(find.bySemanticsLabel('Last tile'));
  expect(tile.width, tile.height);
  for (final (i, ink) in tones.indexed) {
    final spoken = find.bySemanticsLabel('Tile $i');
    expect(tester.getSize(spoken), tile);
    final data = tester.getSemantics(spoken).getSemanticsData();
    expect(data.label, 'Tile $i');
    expect(data.hasAction(SemanticsAction.tap), isFalse);
    final symbol = find.descendant(of: spoken, matching: find.text('ABCD'[i]));
    expect(tester.widget<Text>(symbol).style!.color, ink);
  }
  await type('unsubmitted');
  for (var i = 0; i < 2; i++) {
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pumpAndSettle();
  }
  expect(Focus.of(tester.element(find.text('Move tea'))).hasFocus, isTrue);
  await type('keep this');
  await publish(exposure: third, tree: board(moved: true));
  expect(focusedController?.text, 'keep this');
  final oldSubmit = tester.widget<TextField>(field).onSubmitted!;
  tester.platformDispatcher.textScaleFactorTestValue = 2;
  addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
  await tester.pumpAndSettle();
  final (resized, large) = bridge.views.last;
  expect(large!.scale, 2000);
  expect(resized, greaterThan(third));
  oldSubmit('keep this');
  expect(bridge.actions, hasLength(4));
  expect(focusedController?.text, 'keep this');
  await publish(exposure: resized, tree: board(moved: true));
  checkBoard(stacked: true);
  expect(
    tester.getSize(find.bySemanticsLabel('Tile 0')).width,
    greaterThan(tile.width),
  );
  expect(focusedController?.text, 'keep this');
  await publish(exposure: resized, items: true);
  expect(find.bySemanticsLabel('Apples'), findsOneWidget);
  tester.view.physicalSize = Size(width, 360);
  await tester.pumpAndSettle();
  await publish(exposure: bridge.views.last.$1, items: true);
  final last = find.text('Remove').last;
  await tester.ensureVisible(last);
  await tester.pumpAndSettle();
  expect(last.hitTestable(), findsOneWidget);
  tester.view.physicalSize = Size(width, 800);
  await tester.pumpAndSettle();
  await publish(exposure: bridge.views.last.$1, items: true);
  await type('recipe');
  final beforeBlur = tester.widget<TextField>(field).onSubmitted!;
  final lifecycle = tester.binding.handleAppLifecycleStateChanged;
  lifecycle(AppLifecycleState.inactive);
  await tester.pumpAndSettle();
  expect(find.text('Apples'), findsOneWidget, reason: 'read while inactive');
  expect(bridge.views.last.$2?.focused, isFalse);
  beforeBlur('recipe');
  await publish(exposure: bridge.views.last.$1, items: true);
  expect(find.text('recipe'), findsOneWidget);
  tester.widget<TextField>(field).onSubmitted!('recipe');
  try {
    lifecycle(AppLifecycleState.hidden);
    // Flutter suspends painting while minimized.
    expect(bridge.views.last.$2, isNull, reason: 'minimized');
  } finally {
    lifecycle(AppLifecycleState.inactive);
    lifecycle(AppLifecycleState.resumed);
  }
  await tester.pumpAndSettle();
  await publish(exposure: bridge.views.last.$1, items: true);
  expect(find.text('recipe'), findsOneWidget);
  await type('revoked');
  final revokedSubmit = tester.widget<TextField>(field).onSubmitted!;
  bridge
    ..extensionRun = null
    ..news();
  await tester.pumpAndSettle();
  revokedSubmit('revoked');
  expect(find.bySemanticsLabel('Apples'), findsNothing);
  expect(find.text('revoked'), findsNothing);
  expect(find.text('Unavailable'), findsOneWidget);
  for (final phase in [
    ExtensionPhaseDto.waitingHistory,
    ExtensionPhaseDto.waitingOpen,
  ]) {
    await publish(phase: phase);
    expect(find.text('On · Waiting\n${phase.waitingReason}'), findsOneWidget);
    expect(field, findsNothing);
    store.dispatch(const OpenSettings());
    store.dispatch(const OpenExtensionSettings());
    await tester.pumpAndSettle();
    expect(find.text('On · Waiting'), findsOneWidget);
    expect(find.text(phase.waitingReason!), findsOneWidget);
    final close = find.text('Close').last;
    await tester.ensureVisible(close);
    await tester.tap(close);
    await tester.pumpAndSettle();
  }
  await publish();
  await publish(exposure: bridge.views.last.$1);
  expect(field, findsOneWidget);
  expect(find.text('revoked'), findsNothing);
  expect(
    bridge.actions,
    hasLength(4),
    reason: 'hide, close or revocation sent input',
  );

  Future<void> tap(Finder target) async {
    await tester.ensureVisible(target);
    await tester.pumpAndSettle();
    await tester.tap(target);
    await tester.pumpAndSettle();
  }

  final current = bridge.views.last.$1;
  Finder button(String label) => find.descendant(
    of: byId(ident('pane', _key)),
    matching: find.widgetWithText(TextButton, label),
  );
  Future<void> pageRecords(
    String label,
    ExtensionRecordsActionDto action,
  ) async {
    final count = bridge.actions.length;
    final target = button(label);
    await tester.ensureVisible(target);
    await tester.pumpAndSettle();
    final data = tester.getSemantics(target).getSemanticsData();
    expect(data.label, label);
    expect(data.hasAction(SemanticsAction.tap), isTrue);
    await tester.tap(target);
    await tester.pumpAndSettle();
    expect(bridge.actions, hasLength(count + 1));
    final sent = bridge.actions.last;
    expect((sent.exposure, sent.revision), (current, BigInt.from(revision)));
    expect(
      (sent.records, sent.control, sent.text, sent.checked),
      (action, 0, null, null),
    );
  }

  // Host paging also works when there are no guest controls to draw.
  expect(button('More'), findsNothing);
  expect(button('First'), findsNothing);
  Future<void> missing() => publish(
    exposure: current,
    save: false,
    tree: const [],
    records: const ExtensionRecordsDto(
      missing: 0,
      more: false,
      back: true,
      notice: 'This is no longer here.',
    ),
  );
  await missing();
  expect(find.text('This is no longer here.'), findsOneWidget);
  expect(field, findsNothing);
  expect(button('More'), findsNothing);
  expect(button('Open'), findsNothing);
  expect(button('Start'), findsNothing);
  final expiredFirst = tester.widget<TextButton>(button('First')).onPressed!;
  await publish(save: false);
  expiredFirst();
  await tester.pumpAndSettle();
  expect(bridge.actions, hasLength(4), reason: 'paging during a redraw');
  await missing();
  await pageRecords('First', .first);
  await publish(
    exposure: current,
    save: false,
    error: .tooMuch,
    records: const ExtensionRecordsDto(
      missing: 2,
      more: true,
      back: false,
      notice: 'Waiting for records',
    ),
  );
  expect(find.text('Waiting for records'), findsOneWidget);
  expect(find.text('Too much to show here'), findsOneWidget);
  expect(find.text("2 changes can't be shown yet."), findsOneWidget);
  expect(button('First'), findsNothing);
  expiredFirst();
  await tester.pumpAndSettle();
  expect(bridge.actions, hasLength(5), reason: 'expired page');
  await pageRecords('More', .more);
  await publish(
    exposure: current,
    items: true,
    error: .tooMuch,
    records: const ExtensionRecordsDto(missing: 0, more: false, back: true),
  );
  expect(button('First'), findsOneWidget);
  expect(tester.widget<TextField>(field).enabled, isFalse);
  await tap(find.text('Apples'));
  expect(bridge.actions, hasLength(6));
  await pageRecords('First', .first);

  await publish(exposure: current);
  await type('Milk');
  final shown = revision;
  await publish();
  bridge.actionFailure = ExtensionFailureDto.changed;
  await tap(byHint('Add item'));
  expect(bridge.actions, hasLength(8));
  expect(bridge.actions.last.revision, BigInt.from(shown));
  expect(bridge.actions.last.text, 'Milk');
  await publish(exposure: current, earlier: true);
  expect(find.text('This changed just now. Look again.'), findsOneWidget);
  expect(find.text('Milk'), findsOneWidget);
  bridge.actionFailure = null;
  await tap(byHint('Add item'));
  expect(find.text('This changed just now. Look again.'), findsNothing);
  expect(find.text('Milk'), findsNothing);
  expect(bridge.actions, hasLength(9));

  const warning = ReaderWarningDto(
    old: ['Leo'],
    unknown: ['Mia'],
    inline: ['Leo', 'Kim', 'Jo'],
  );
  expect(
    warning.question(ReaderKind.groups, 'General'),
    "Leo's Lalia is too old to show groups. Leo will see a notice in General "
    "until the next update. We don't know if Mia's Lalia can show groups.",
  );
  Future<void> controls({
    bool same = false,
    bool enabled = true,
    ReaderWarningDto readers = warning,
  }) => publish(
    exposure: current,
    sameRevision: same,
    records: ExtensionRecordsDto(
      missing: 1,
      more: false,
      back: false,
      readers: readers,
    ),
    tree: [
      [leaf(.field, 5, 'New', creates: true, enabled: enabled)],
      [leaf(.checkbox, 6, 'Bring tea', creates: true)],
      [leaf(.button, 7, 'Add bread', creates: true)],
    ],
  );
  await controls();
  await tap(find.text('3 people can’t see this yet'));
  expect(find.text('Leo, Kim and Jo'), findsOneWidget);
  expect(find.text("1 change can't be shown yet."), findsOneWidget);
  final anyway = button('Start anyway');
  await type('Private draft');
  await tap(byHint('New'));
  expect(
    find.text(warning.question(ReaderKind.records, 'General')),
    findsOneWidget,
  );
  await tap(button('Cancel'));
  expect(anyway, findsNothing);
  expect(find.text('Private draft'), findsOneWidget);
  await tap(byHint('New'));
  await controls(
    same: true,
    readers: const ReaderWarningDto(old: ['Jo'], unknown: [], inline: ['Jo']),
  );
  expect(anyway, findsNothing, reason: 'reader changed');
  await controls();
  await tap(byHint('New'));
  final stale = tester.widget<TextButton>(anyway).onPressed!;
  await type('Newer draft');
  expect(anyway, findsNothing);
  await tap(byHint('New'));
  stale();
  await tester.pumpAndSettle();
  expect(bridge.actions, hasLength(9));
  await controls(same: true, enabled: false);
  expect(anyway, findsNothing, reason: 'changed control');
  await controls();
  await tap(byHint('New'));
  await controls(same: true);
  expect(anyway, findsOneWidget, reason: 'unrelated frame');
  bridge.actionFailure = ExtensionFailureDto.changed;
  await tap(anyway);
  final refused = bridge.actions.last;
  expect(refused.revision, BigInt.from(revision));
  expect(refused.records, ExtensionRecordsActionDto.createAnyway);
  expect(
    (refused.control, refused.text, refused.checked),
    (5, 'Newer draft', null),
  );
  bridge.actionFailure = null;
  await controls();
  expect(find.text('Newer draft'), findsOneWidget);
  expect(find.text('This changed just now. Look again.'), findsOneWidget);
  await tap(find.text('Add bread'));
  expect(anyway, findsOneWidget);
  await controls();
  expect(anyway, findsNothing, reason: 'new revision');
  await tap(find.text('Bring tea'));
  await tap(anyway);
  final tick = bridge.actions.last;
  expect(tick.records, ExtensionRecordsActionDto.createAnyway);
  expect((tick.control, tick.text, tick.checked), (6, null, true));
  expect(find.text('Newer draft'), findsOneWidget);
  expect(bridge.actions, hasLength(11));

  // Rename is a separate guest field. Only a successful submission
  // clears its draft, leaving the other field untouched.
  Future<void> edit({String? notice}) => publish(
    exposure: current,
    records: ExtensionRecordsDto(
      missing: 0,
      more: false,
      back: false,
      notice: notice,
    ),
    tree: [
      [leaf(.field, 5, 'New', creates: true)],
      [leaf(.field, 8, 'Rename')],
      [leaf(.page, 9, 'Open')],
    ],
  );
  await edit();
  await tester.enterText(find.widgetWithText(TextField, 'Rename'), 'Saturday');
  await tester.pumpAndSettle();
  bridge.actionFailure = ExtensionFailureDto.uncertain;
  await tap(byHint('Rename'));
  const notice = 'Check whether your change was saved.';
  await edit(notice: notice);
  expect(find.text(notice), findsOneWidget);
  expect(find.text('Saturday'), findsOneWidget);
  expect(find.text('Newer draft'), findsOneWidget);
  expect(bridge.actions, hasLength(12), reason: 'no automatic retry');
  bridge.actionFailure = null;
  await tap(byHint('Rename'));
  final rename = bridge.actions.last;
  expect((rename.control, rename.text, rename.records), (8, 'Saturday', null));
  expect(find.text('Saturday'), findsNothing);
  expect(find.text('Newer draft'), findsOneWidget);
  await edit();
  await tap(button('Open'));
  final openRecord = bridge.actions.last;
  expect(
    (openRecord.control, openRecord.text, openRecord.records),
    (9, null, null),
  );
  expect(find.text('Newer draft'), findsOneWidget);

  await publish(exposure: current, tree: board(), save: false);
  final move = find.widgetWithText(TextButton, 'Move tea');
  final back = find.widgetWithText(TextButton, 'Previous board');
  expect(tester.widget<TextButton>(move).onPressed, isNull);
  expect(tester.widget<TextButton>(back).onPressed, isNull);
  expect(tester.widget<TextField>(field).enabled, isFalse);
  await tap(find.text('Next board'));
  final page = bridge.actions.last;
  expect(
    (page.control, page.text, page.checked, page.records),
    (3, null, null, null),
  );
  // A saved item name can be whitespace. Keep the pane and the original
  // control, including its accessible name, usable for every reader.
  const blank = ' \u00a0\u2003';
  const fallback = '(no name)';
  await publish(
    exposure: current,
    tree: [
      [leaf(.text, 0, blank)],
      [leaf(.checkbox, 11, blank)],
      [leaf(.button, 12, ' \t')],
      [leaf(.page, 13, '  ', enabled: false)],
      [leaf(.field, 14, '\u2003')],
      [leaf(.button, 15, ' Tea ')],
      [leaf(.button, 16, '\u0000\u2069\u202e')],
    ],
  );
  expect(find.text(blank), findsOneWidget, reason: 'passive text is verbatim');
  expect(find.text(' Tea '), findsOneWidget);
  expect(find.text('���'), findsOneWidget);
  expect(find.text(fallback), findsNWidgets(4));
  final unnamed = find.text(fallback).first;
  expect(tester.getSemantics(unnamed).label, fallback);
  await tap(unnamed);
  expect(
    (bridge.actions.last.control, bridge.actions.last.checked),
    (11, true),
  );
  final other = _key.replaceFirst('93b6c2cd', '12345678');
  store.dispatch(ShowPage(other));
  expect(store.state.name(_key), 'list · 93b6c2cd');
  expect(store.state.name(other), 'list · 12345678');
  store.dispatch(CloseItem(other));
  expect(store.state.name(_key), 'list');
  store.dispatch(const CloseItem(_key));
  await tester.pumpAndSettle();
  await tester.pump();
  expect(bridge.actions, hasLength(16));
}

Future<void> _check(
  WidgetTester tester,
  double width,
  Store store,
  ExtensionBridge bridge,
) async {
  await tester.pumpAndSettle();
  final rows = store.state.core.rows;
  expect(rows, hasLength(3));
  expect(rows.first.outside?.name, 'Mira');
  const copy = ExtensionCopyDto(
    requestsRandom: false,
    requestsDate: false,
    cleanup: false,
    requestsPost: false,
    name: 'cinema',
    publisher: 'Mira',
    digest: 'checked',
    bytes: 42,
  );
  const label = 'Marked by cinema';
  final marks = byHint(label);
  expect(marks, findsNothing);
  expect(find.bySemanticsLabel(label), findsNothing);
  final lines = [for (final row in rows) byId(ident('msg', row.chat, row.id))];
  Finder body(Finder line) => find.descendant(
    of: line,
    matching: find.byKey(const ValueKey('message-body')),
  );
  List<(Rect, Rect)> bounds() => [
    for (final line in lines)
      (tester.getRect(line), tester.getRect(body(line))),
  ];

  // The author shares the body column only when stacked above the text.
  final author = byHint(store.state.memberName(rows.last.author));
  expect(find.descendant(of: lines.last, matching: author), findsOneWidget);
  expect(
    find.descendant(of: body(lines.last), matching: author),
    width == 320 ? findsOneWidget : findsNothing,
  );
  final before = bounds();
  bridge
    ..omitRows = true
    ..extensionRun = ExtensionRunDto(
      grant: BigInt.one,
      instance: BigInt.one,
      copy: copy,
      choices: ExtensionChoicesDto(
        postAnswer: false,
        spaceMb: 50,
        on_: true,
        channel: quietChat,
        read: true,
        mark: true,
        random: false,
        localDate: false,
      ),
      phase: ExtensionPhaseDto.on_,
      marked: [for (final row in bridge.rows) row.id],
    )
    ..news();
  await tester.pumpAndSettle();
  expect(store.extensionRun, isNotNull);
  expect(marks.hitTestable(), findsNWidgets(3));
  expect(find.bySemanticsLabel(label), findsNWidgets(3));
  expect(bounds(), before, reason: 'mark moved a message');
  final stars = [for (var i = 0; i < 3; i++) tester.getRect(marks.at(i))];
  for (final (line, _) in before) {
    final star = stars.singleWhere(
      (r) => r.center.dy >= line.top && r.center.dy < line.bottom,
    );
    expect(star.right, lessThanOrEqualTo(line.left));
  }
  bridge
    ..extensionRun = null
    ..news();
  await tester.pumpAndSettle();
  expect(store.extensionRun, isNull);
  expect(marks, findsNothing);
  expect(find.bySemanticsLabel(label), findsNothing);
  expect(bounds(), before);

  bridge
    ..installed = copy
    ..extensionRun = ExtensionRunDto(
      grant: BigInt.two,
      instance: BigInt.two,
      copy: copy,
      choices: ExtensionChoicesDto(
        postAnswer: false,
        spaceMb: 50,
        on_: false,
        channel: quietChat,
        read: true,
        mark: true,
        random: false,
        localDate: false,
      ),
      phase: ExtensionPhaseDto.failed,
      reason: ExtensionStopDto.tooSlow,
      marked: const [],
    )
    ..news();
  await tester.pumpAndSettle();
  store.dispatch(const OpenSettings());
  store.dispatch(const OpenExtensionSettings());
  await tester.pumpAndSettle();
  expect(find.text('cinema was too slow and is off.'), findsOneWidget);
  expect(find.text('Turn on'), findsOneWidget);
  bridge
    ..extensionRun = ExtensionRunDto(
      grant: BigInt.from(3),
      instance: BigInt.from(3),
      copy: const ExtensionCopyDto(
        requestsRandom: false,
        requestsDate: false,
        cleanup: false,
        requestsPost: false,
        name: 'cinema',
        publisher: 'Mira',
        digest: 'different',
        bytes: 42,
      ),
      choices: ExtensionChoicesDto(
        postAnswer: false,
        spaceMb: 50,
        on_: true,
        channel: quietChat,
        read: true,
        mark: true,
        random: false,
        localDate: false,
      ),
      phase: ExtensionPhaseDto.on_,
      marked: const [],
    )
    ..news();
  await tester.pumpAndSettle();
  expect(find.text('Installed · On'), findsNothing);
  expect(find.text('Turn off'), findsNothing);
}
