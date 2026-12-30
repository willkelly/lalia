// Opt-in Linux exercise. The profile maker and the disposable copy of
// flutter_tester belong to this run alone. See experiments/highlights.
import 'dart:io';
import 'dart:ui' show PointerDeviceKind;

import 'package:flutter/services.dart';
import 'package:flutter/material.dart' show TextField, TextFormField;
import 'package:flutter/widgets.dart' show Focus, SizedBox;
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/frb/api.dart'
    show doArchiveChannel, doCreateChannel, handshakePing;
import 'package:lalia/core/frb/api/extension_window.dart';
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/app.dart';
import 'support/fonts.dart';
import 'support/until.dart';

void main() {
  LiveTestWidgetsFlutterBinding.ensureInitialized().framePolicy =
      LiveTestWidgetsFlutterBindingFramePolicy.fullyLive;
  final root = Platform.environment['LALIA_WINDOW_FIXTURE']!;
  final installed = switch (Platform.environment['LALIA_WINDOW_BUILD']) {
    'ordinary' => false,
    'installed' => true,
    _ => throw StateError('Choose the ordinary or installed library.'),
  };

  Future<void> exercise(WidgetTester tester, bool list) async {
    final exe = File('/proc/self/exe').resolveSymbolicLinksSync();
    final directory = Directory(root).resolveSymbolicLinksSync();
    expect(directory, startsWith('${Directory.systemTemp.path}/window-'));
    expect(exe, startsWith('$directory/sdk/'));
    expect(exe, endsWith('/flutter_tester'));
    final worker = File('${File(exe).parent.path}/lalia-highlight-worker');
    expect(await worker.exists(), isFalse);
    await tester.binding.setSurfaceSize(const Size(1280, 800));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    await loadFontsForPictures();
    final profile = list ? '$directory/solo/profile' : '$directory/profile';
    final library = Directory('$profile/extensions');
    final slot = File('${library.path}/filter-friends.lalia');
    expect(await library.exists(), isFalse);
    final core = await FrbCore.openLocal(dataDir: profile, localOnly: true);
    addTearDown(core.close);
    final id = core.opened.sessionId;
    expect(handshakePing(message: 'window'), 'lalia-v2: window');
    expect(await extensionsAvailable(sessionId: id), installed);
    final store = await pumpApp(tester, core: core, disposeAtEnd: false);
    var closed = false;
    addTearDown(() async {
      if (!closed) await store.close();
    });
    await until(store, (s) => s.core.fileUses?.length == 4);
    FileUse saved(String name) => store.state.core.fileUses!.singleWhere(
      (use) => use.file.name == '$name.lalia',
    );
    Finder card(String name, String label) {
      final use = saved(name);
      expect(use.state, FileUseState.saved);
      return find.descendant(
        of: byId(ident('message-file', use.chat, use.item, '${use.part}')),
        matching: byHint(label),
      );
    }

    if (installed) {
      await until(store, (_) => store.canReviewExtension(saved('example')));
    }
    await tester.pumpAndSettle();
    expect(card('example', 'Show in folder'), findsOneWidget);
    expect(await library.exists(), isFalse);
    if (!installed) {
      expect(byHint('Review extension'), findsNothing);
      store.dispatch(const OpenSettings());
      await tester.pumpAndSettle();
      expect(find.text('Extensions'), findsNothing);
      store.dispatch(const OpenExtensionSettings());
      expect(store.state.dialog, isA<SettingsDialog>());
      await expectLater(
        openExtension(sessionId: id),
        throwsA(ExtensionFailureDto.unavailable),
      );
      await expectLater(
        reviewExtensionSettings(sessionId: id, panel: BigInt.one),
        throwsA(ExtensionFailureDto.unavailable),
      );
      await expectLater(
        reviewDamagedExtension(sessionId: id, panel: BigInt.one),
        throwsA(ExtensionFailureDto.unavailable),
      );
      expect(await library.exists(), isFalse);
      return;
    }

    ExtensionPage? page() => switch (store.state.dialog) {
      ExtensionDialog d => d.page,
      _ => null,
    };
    Future<void> settled() async {
      await until(
        store,
        (_) =>
            page() is! LookingForExtension &&
            page() is! CheckingExtension &&
            page() is! ChangingExtension,
      );
      await tester.pumpAndSettle();
    }

    Future<void> press(Finder target) async {
      await tester.ensureVisible(target);
      await tester.tap(target);
      await settled();
    }

    Future<void> choose(String label) => press(find.text(label));
    Future<void> review(String name) => press(card(name, 'Review extension'));
    final spare = File('$directory/spare');
    const read = 'Read messages shown to you in this channel';
    if (!list) {
      await review('invalid');
      expect(page(), isA<ExtensionProblem>());
      expect(
        find.text('This file is not an extension Lalia can read.'),
        findsOneWidget,
      );
      expect(find.text('Install only'), findsNothing);
      await choose('Close');
      await review('other');
      expect(page(), isA<IncomingExtension>());
      expect(find.text('Install only'), findsNothing);
      await choose('Close');
      await review('example');
      expect(find.textContaining('Tester'), findsWidgets);
      await choose('Details');
      const digest =
          'b0ab023375dc3491eec82aacf501bd06a0147761a6dd2fa08de93a79e6b3d9fa';
      expect(find.text(digest), findsOneWidget);
      await choose('Details');
      await choose('Install only');
      expect(
        find.text('Lalia couldn’t find or read the extension worker.'),
        findsOneWidget,
      );
      expect(await slot.exists(), isFalse);
      await spare.rename(worker.path);
      await choose('Look again');
      expect(find.text('Install only'), findsOneWidget);
      expect((page() as IncomingExtension).choices?.read, isFalse);
      expect(await slot.exists(), isFalse);
      await choose(read);
      await choose('Mark messages on this device');
      await choose('Install only');
      expect(page(), isA<InstalledExtension>());
      final original = await File('$directory/example.lalia').readAsBytes();
      expect(await slot.readAsBytes(), original);
      await until(
        store,
        (_) => store.extensionRun?.phase == ExtensionPhaseDto.off,
      );
      await tester.pumpAndSettle();
      expect(store.extensionRun!.choices.read, isTrue);
      expect(store.extensionRun!.choices.mark, isTrue);
      await choose('Turn on');
      await until(
        store,
        (_) =>
            store.extensionRun?.phase == ExtensionPhaseDto.on_ ||
            store.extensionRun?.phase == ExtensionPhaseDto.failed,
      );
      expect(
        store.extensionRun?.phase,
        ExtensionPhaseDto.on_,
        reason: 'worker: ${store.extensionRun?.reason}',
      );
      await choose('Close');
      final film = store.state.core.rows.singleWhere(
        (r) => r.text == 'Which film tonight?',
      );
      await until(store, (_) => store.markedBy(film) != null);
      await tester.pumpAndSettle();
      const label = 'Marked by friends';
      final mark = byHint(label);
      expect(mark, findsOneWidget);
      expect(find.bySemanticsLabel(label), findsOneWidget);
      final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
      await mouse.addPointer(location: tester.getCenter(mark));
      await mouse.moveTo(tester.getCenter(mark));
      await tester.pumpAndSettle();
      expect(find.text(label, findRichText: true), findsOneWidget);
      await mouse.removePointer();
      await tester.pumpAndSettle();
      Focus.of(tester.element(mark), createDependency: false).requestFocus();
      await tester.pumpAndSettle();
      expect(find.text(label, findRichText: true), findsOneWidget);
      store.dispatch(const OpenSettings());
      await tester.pumpAndSettle();
      await choose('Extensions');
      expect(page(), isA<InstalledExtension>());
      expect(store.markedBy(film), 'friends');
      await choose('Turn off');
      expect(store.markedBy(film), isNull);
      await until(
        store,
        (_) => store.extensionRun?.phase == ExtensionPhaseDto.off,
      );
      await tester.pumpAndSettle();
      await choose('Mark messages on this device');
      await until(store, (_) => store.extensionRun?.choices.mark == false);
      expect(store.extensionRun!.choices.read, isTrue);
      await choose('Close');
      expect(mark, findsNothing);
      await review('example');
      expect((page() as IncomingExtension).choices?.mark, isFalse);
      await choose('Replace');
      expect(page(), isA<InstalledExtension>());
      await until(store, (_) => store.extensionRun?.choices.mark == false);
      expect(await slot.readAsBytes(), original);
      await choose('Close');
      await worker.rename(spare.path);
      await review('example');
      await choose('Show installed copy');
      expect(page(), isA<InstalledExtension>());
      await choose('Review removal');
      expect(await slot.exists(), isTrue);
      await choose('Remove');
      expect(store.state.dialog, isNull);
      expect(await slot.exists(), isFalse);
      await review('example');
      expect(find.text('Install only'), findsOneWidget);
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      expect(store.state.dialog, isNull);

      // A dismissal while opening must close its late panel. An immediate
      // second review gets its own button even for the same saved card.
      store.reviewExtension(saved('example'));
      expect(page(), isA<LookingForExtension>());
      store.dispatch(const Escape());
      store.reviewExtension(saved('example'));
      await settled();
      expect(find.text('Install only'), findsOneWidget);
      await choose('Cancel');
      await slot.writeAsString('broken');
      store.dispatch(const OpenSettings());
      await tester.pumpAndSettle();
      await choose('Extensions');
      expect(page(), isA<DamagedExtension>());
      expect(find.text('Off · Review permissions'), findsOneWidget);
      expect(find.text('Turn on'), findsNothing);
      await choose('Remove');
      expect(await slot.exists(), isFalse);
      // A readable archive cannot grant writes. A failed grant must
      // leave the installed copy Off, even after looking again.
      final created = await doCreateChannel(
        sessionId: id,
        actionId: 'archive',
        name: 'Archive',
      );
      expect(created.answer.refusal, isNull);
      final archive = created.answer.item!;
      final archived = await doArchiveChannel(
        sessionId: id,
        chatIdHex: archive,
        archived: true,
      );
      expect(archived.answer.refusal, isNull);
      final archiveId = nativeChannelId(archive);
      await until(
        store,
        (s) => s.core.chats.any((c) => c.id == archiveId && c.archived),
      );
      expect(store.extensionChannels[archive], 'Archive');
      await spare.rename(worker.path);
      // Render the new roster before using a card from this frame.
      await until(store, (_) => store.canReviewExtension(saved('list')));
      await tester.pumpAndSettle();
      await review('list');
      expect((page() as IncomingExtension).choices?.writes, isFalse);
      await choose('Read this extension’s records in this channel');
      await choose('Also save changes when I act');
      expect(page(), isA<IncomingExtension>());
      final dialog = store.state.dialog as ExtensionDialog;
      final choices = (dialog.page as IncomingExtension).choices!;
      store.dispatch(
        ChooseExtensionRights(dialog.request, choices.edit(channel: archive)),
      );
      await tester.pumpAndSettle();
      await choose('Install and turn on');
      expect(page(), isA<ExtensionProblem>());
      await choose('Look again');
      expect(page(), isA<InstalledExtension>());
      expect(store.savedChoices!.channel, archive);
      expect(store.savedChoices!.on_, isFalse);
      expect(store.savedStop, ExtensionStopDto.unavailable);
      expect(store.extensionRun, isNull);
      await choose('Review removal');
      await choose('Remove');

      // Mira sent the film post before going offline. Her Hello has
      // no declaration. Ask at Start, and keep her name after consent.
      await review('list');
      expect((page() as IncomingExtension).choices?.writes, isFalse);
      await choose('Read this extension’s records in this channel');
      await choose('Also save changes when I act');
      await choose('Install and turn on');
      expect(page(), isA<InstalledExtension>());
      await until(
        store,
        (_) =>
            store.extensionRun?.phase == ExtensionPhaseDto.on_ ||
            store.extensionRun?.phase == ExtensionPhaseDto.failed,
      );
      expect(store.extensionRun!.phase, ExtensionPhaseDto.on_);
      await tester.pumpAndSettle();
      await choose('Open beside chat');
      await until(store, (_) => store.extensionRun?.drawing != null);
      await tester.pumpAndSettle();
      expect(find.text('Start anyway'), findsNothing);
      await choose('Start');
      expect(
        find.textContaining("Mira's Lalia is too old to show shared lists."),
        findsOneWidget,
      );
      await choose('Cancel');
      expect(find.text('Start anyway'), findsNothing);
      expect(find.text('No list here yet'), findsOneWidget);
      await choose('Start');
      await choose('Start anyway');
      await until(
        store,
        (_) => store.extensionRun?.drawing?.list?.selected == true,
      );
      await tester.pumpAndSettle();
      expect(find.text('Mira can’t see this yet'), findsOneWidget);
      await choose('New list');
      await until(
        store,
        (_) => store.extensionRun?.drawing?.list?.choices.length == 1,
      );
      await tester.pumpAndSettle();
      expect(find.text('Start anyway'), findsNothing);
      expect(find.text('Mira can’t see this yet'), findsOneWidget);
      await choose('Settings');
      await choose('Review removal');
      await choose('Remove');
      await worker.rename(spare.path);
    } else {
      await spare.rename(worker.path);
      await review('list');
      expect((page() as IncomingExtension).choices?.writes, isFalse);
      await choose('Read this extension’s records in this channel');
      await choose('Also save changes when I act');
      expect(find.text(read), findsNothing);
      expect((page() as IncomingExtension).choices?.writes, isTrue);
      final space = find.byType(TextFormField).last;
      await tester.ensureVisible(space);
      await tester.enterText(space, '0');
      await tester.pumpAndSettle();
      expect(
        find.text('Enter a whole number of MB, at least 1.'),
        findsOneWidget,
      );
      await choose('Install and turn on');
      expect(page(), isA<IncomingExtension>());
      await tester.enterText(space, '5');
      await tester.pumpAndSettle();
      await choose('Install and turn on');
      await until(
        store,
        (_) =>
            store.extensionRun?.phase == ExtensionPhaseDto.on_ ||
            store.extensionRun?.phase == ExtensionPhaseDto.failed,
      );
      expect(store.extensionRun!.copy.name, 'list');
      expect(store.extensionRun!.choices.read, isFalse);
      expect(store.extensionRun!.choices.on_, isTrue);
      expect(store.extensionRun!.choices.spaceMb, 5);
      await tester.pumpAndSettle();
      expect(store.extensionRun!.phase, ExtensionPhaseDto.on_);
      await choose('Open beside chat');
      final key = store.extensionRun!.copy.pane!;
      expect(store.state.activeChat, key);
      var previous = BigInt.zero;
      Future<ExtensionDrawingDto> drawn() async {
        await until(store, (_) {
          final run = store.extensionRun;
          return run?.phase != ExtensionPhaseDto.on_ ||
              (run?.drawing?.revision ?? BigInt.zero) > previous;
        });
        final drawing = store.extensionRun!.drawing!;
        expect(drawing.error, isNull);
        previous = drawing.revision;
        await tester.pumpAndSettle();
        return drawing;
      }

      expect((await drawn()).rows, isEmpty);
      await choose('Start');
      expect((await drawn()).rows.length, 1);
      final field = find.descendant(
        of: byId(ident('pane', key)),
        matching: find.byType(TextField),
      );
      final tooLong = 'é' * 511;
      await tester.enterText(field, tooLong);
      await press(byHint('Add item'));
      expect((await drawn()).rows.length, 1);
      expect(find.text(tooLong), findsOneWidget);
      expect(find.textContaining('1,024 bytes once encoded'), findsOneWidget);
      await tester.enterText(field, 'Tea');
      await tester.pumpAndSettle();
      expect(store.extensionRun!.drawing!.revision, previous);
      await press(byHint('Add item'));
      expect((await drawn()).rows.last.first.label, 'Tea');
      await choose('Tea');
      expect((await drawn()).rows.last.first.checked, isTrue);
      await choose('New list');
      expect((await drawn()).rows.length, 1);
      expect(
        find.textContaining('another list here, by Tester'),
        findsOneWidget,
      );
      await choose('Open');
      expect((await drawn()).rows.last.first.checked, isTrue);
      await choose('Remove');
      expect((await drawn()).rows.length, 1);
      await tester.enterText(field, 'Unsent');
      final instance = store.extensionRun!.instance;
      await choose('Settings');
      expect(store.extensionOwnBytes!, greaterThan(BigInt.zero));
      expect(store.extensionTotalBytes, store.extensionOwnBytes);
      await tester.enterText(space, '9');
      await tester.pumpAndSettle();
      await choose('Allow more');
      await until(store, (_) => store.extensionRun?.choices.spaceMb == 9);
      expect(store.extensionRun!.instance, instance);
      await choose('Open beside chat');
      expect((await drawn()).rows.length, 1);
      expect(find.text('Unsent'), findsOneWidget);
      store.dispatch(CloseItem(key));
      await tester.pumpAndSettle();
      store.dispatch(ShowPage(key));
      await tester.pumpAndSettle();
      expect((await drawn()).rows.length, 1);
      expect(find.text('Unsent'), findsNothing);
      await choose('Settings');
      await choose('Turn off');
      await tester.enterText(space, '17');
      await tester.pumpAndSettle();
      expect(store.extensionRun!.choices.spaceMb, 9);
      await choose('Save');
      await until(store, (_) => store.extensionRun?.choices.spaceMb == 17);
      expect(store.extensionRun!.phase, ExtensionPhaseDto.off);
      await choose('Turn on');
      await until(
        store,
        (_) => store.extensionRun?.phase == ExtensionPhaseDto.on_,
      );
      await choose('Open beside chat');
      await until(store, (_) => store.extensionRun?.drawing != null);
      await tester.pumpAndSettle();
      await tester.enterText(field, 'Never submitted');
      await tester.pumpAndSettle();
      expect(find.text('Never submitted'), findsOneWidget);
      await tester.pumpWidget(const SizedBox.shrink());
    }
    await store.close();
    closed = true;
    await core.close();
    expect(await extensionsAvailable(sessionId: id), isFalse);
    await expectLater(
      openExtension(sessionId: id),
      throwsA(ExtensionFailureDto.unavailable),
    );
    if (list) {
      final reopened = await FrbCore.openLocal(
        dataDir: profile,
        localOnly: true,
      );
      addTearDown(reopened.close);
      final restored = await pumpApp(
        tester,
        core: reopened,
        disposeAtEnd: false,
      );
      try {
        await until(restored, (_) => restored.extensionRun?.drawing != null);
        await tester.pumpAndSettle();
        final run = restored.extensionRun!;
        expect(restored.state.activeChat, run.copy.pane);
        expect(run.phase, ExtensionPhaseDto.on_);
        expect(run.choices.spaceMb, 17);
        final field = find.descendant(
          of: byId(ident('pane', run.copy.pane!)),
          matching: find.byType(TextField),
        );
        expect(tester.widget<TextField>(field).controller!.text, isEmpty);
        expect(find.text('Never submitted'), findsNothing);
      } finally {
        await tester.pumpWidget(const SizedBox.shrink());
        await restored.close();
        await reopened.close();
        await worker.rename(spare.path);
      }
    }
  }

  testWidgets(
    'review the saved example in the window',
    (tester) => exercise(tester, false),
  );
  if (installed) {
    testWidgets(
      'share a list in the window',
      (tester) => exercise(tester, true),
    );
  }
}
