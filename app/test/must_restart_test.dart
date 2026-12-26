// After a fault in the core nothing can be read or saved any more. What is on
// the screen stays, and closing waits for nothing.
import 'dart:ui' show AppExitResponse;

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/core.dart' show CoreFailure;
import 'package:lalia/core/frb/api.dart';
import 'package:lalia/core/frb/api/folders.dart';
import 'package:lalia/core/frb/frb_generated.dart';
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/core/protocol.dart' show Command, generalChannel;
import 'package:lalia/core/shared_folders.dart';
import 'package:lalia/core/sign_in.dart';
import 'package:lalia/main.dart' show LaliaStart;
import 'package:lalia/ui/app.dart' show LaliaApp;
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/app.dart';
import 'support/quiet_bridge.dart';
import 'support/until.dart';

Future<Store> _open(WidgetTester tester, QuietBridge bridge) async {
  RustLib.initMock(api: bridge);
  addTearDown(RustLib.dispose);
  final store = await pumpApp(
    tester,
    core: await FrbCore.openLocal(dataDir: 'unused'),
    disposeAtEnd: false,
  );
  await tester.pumpAndSettle();
  expect(store.state.activeChat, generalChannel.id);
  expect(find.textContaining('can still be read'), findsOneWidget);
  expect(find.text('Close'), findsNothing);
  return store;
}

Future<void> _stop(WidgetTester tester, Store store, QuietBridge bridge) async {
  bridge
    ..ended = true
    ..fault.completeError(SessionEndDto.mustRestart);
  await until(store, (s) => s.coreStopped != null);
  await tester.pumpAndSettle();
  expect(find.text('Lalia has to be started again.'), findsOneWidget);
  expect(find.textContaining('can still be read'), findsOneWidget);
  expect(find.text('Close'), findsOneWidget);
}

void main() {
  // The test binding ends no application, so these ask as the engine does
  // after the button.
  final general = generalChannel.id;

  testWidgets('a fault in the core keeps the text and lets the app close', (
    tester,
  ) async {
    final bridge = QuietBridge();
    final store = await _open(tester, bridge);
    await tester.enterText(composer(general), 'on its way');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    await bridge.posted.future;
    await _stop(tester, store, bridge);
    // Nobody knows whether it was posted, so it is kept beside the composer.
    expect(store.state.conv(general).copies.single.draft.text, 'on its way');
    final kept = store.state;
    await tester.enterText(composer(general), 'too late');
    await tester.pumpAndSettle();
    expect(store.state.conv(general).draft, kept.conv(general).draft);
    expect(find.text('too late'), findsNothing);

    // It was saved before it was sent, so closing asks nothing and waits for
    // nothing.
    expect(bridge.drafts.single.text, 'on its way');
    final answer = tester.binding.handleRequestAppExit();
    await tester.pump();
    expect(await answer, AppExitResponse.exit);
  });

  testWidgets('a damaged database asks at once, with the text to copy', (
    tester,
  ) async {
    final bridge = QuietBridge()
      ..rows.add(quietMessage(2, 'said before', mine: true));
    RustLib.initMock(api: bridge);
    addTearDown(RustLib.dispose);
    final core = await FrbCore.openLocal(dataDir: '/home/a/default');
    var asked = 0;
    await tester.pumpWidget(
      LaliaStart(
        core,
        devices: (_) => null,
        goOn: () async {
          expect(bridge.closed, isTrue, reason: 'its files cannot move yet');
          asked++;
          return LostCore('/home/a/default');
        },
      ),
    );
    await tester.pumpAndSettle();
    await tester.enterText(composer(general), 'half a thought');
    await tester.pumpAndSettle();
    final store = tester.widget<LaliaApp>(find.byType(LaliaApp)).store;
    final mine = store.state.core.rows.singleWhere(
      (r) => r.text == 'said before',
    );
    store.dispatch(EditPost(general, mine.eventId!));
    await tester.pumpAndSettle();
    expect(store.state.conv(general).editing, isNotNull);
    await tester.enterText(composer(general), 'said better');
    core.notes
      ..openChat(quietChat)
      ..newNote()
      ..open!.typed('half a note', 11, 11)
      ..changed();
    await tester.pumpAndSettle();
    bridge
      ..ended = true
      ..fault.completeError(SessionEndDto.databaseUnreadable);
    await tester.pumpAndSettle();
    expect(find.text('Lalia cannot read its database'), findsOneWidget);
    expect(find.textContaining('Starting it again can help'), findsOneWidget);
    for (final (title, text) in const [
      ('General · Unsent', 'half a thought'),
      ('General · Edit of a message · Not saved', 'said better'),
      ('General · Note · Not saved', 'half a note'),
    ]) {
      expect(find.textContaining(title), findsOneWidget);
      expect(find.text(text), findsOneWidget);
    }
    expect(composer(general), findsNothing);
    expect(asked, 0);
    await tester.ensureVisible(find.text('Continue'));
    await tester.tap(find.text('Continue'));
    await tester.pumpAndSettle();
    expect(asked, 1);
    expect(find.text('Sign in with Discord'), findsOneWidget);
  });

  testWidgets('damage before the first frame asks as well', (tester) async {
    final bridge = QuietBridge()..silent = true;
    RustLib.initMock(api: bridge);
    addTearDown(RustLib.dispose);
    await tester.pumpWidget(
      LaliaStart(
        await FrbCore.openLocal(dataDir: '/home/a/default'),
        devices: (_) => null,
        goOn: () async => fail('nobody chose it'),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('Lalia cannot read its database'), findsNothing);
    bridge
      ..ended = true
      ..fault.completeError(SessionEndDto.databaseUnreadable);
    await tester.pumpAndSettle();
    expect(find.text('Lalia cannot read its database'), findsOneWidget);
    expect(find.text('Continue'), findsOneWidget);
  });

  testWidgets('a core that cannot close says so, and nothing goes on', (
    tester,
  ) async {
    final bridge = QuietBridge()..closes = false;
    RustLib.initMock(api: bridge);
    addTearDown(RustLib.dispose);
    await tester.pumpWidget(
      LaliaStart(
        await FrbCore.openLocal(dataDir: '/home/a/default'),
        devices: (_) => null,
        goOn: () async => fail('its files are still open'),
      ),
    );
    await tester.pumpAndSettle();
    await tester.enterText(composer(general), 'half a thought');
    await tester.pumpAndSettle();
    bridge
      ..ended = true
      ..fault.completeError(SessionEndDto.databaseUnreadable);
    await tester.pumpAndSettle();
    await tester.ensureVisible(find.text('Continue'));
    await tester.tap(find.text('Continue'));
    await tester.pumpAndSettle();
    expect(find.textContaining('synthetic: not closed'), findsOneWidget);
    expect(find.textContaining('open Lalia again'), findsOneWidget);
    expect(find.text('Continue'), findsNothing);
    expect(find.text('One moment…'), findsNothing);
    expect(find.text('half a thought'), findsOneWidget);
  });

  testWidgets('folders that could not start are started by the next click', (
    tester,
  ) async {
    const known = FoldersDto(
      known: true,
      can: FoldersCanDto(share: true, load: true, follow: true, watch: true),
      shared: [],
      newFiles: 0,
      asked: [],
      waited: [],
    );
    // Once when Lalia starts, and once more.
    final bridge = QuietBridge()
      ..failingStarts = 2
      ..folders = known;
    final core = (await _open(tester, bridge)).core as FolderStore;
    expect(bridge.failingStarts, 1);
    expect(core.folders.value, known);
    await expectLater(
      core.lookAgain('films'),
      throwsA(
        isA<CoreFailure>().having(
          (failure) => '$failure',
          'its words',
          'Lalia cannot open its shared folders right now. Try again.',
        ),
      ),
    );
    expect(bridge.lookedAgain, isEmpty);
    await expectLater(core.lookAgain('films'), completes);
    expect(bridge.lookedAgain, ['films']);
  });

  testWidgets('only a new answer to a view of a folder is told', (
    tester,
  ) async {
    final bridge = QuietBridge();
    final core = (await _open(tester, bridge)).core as FolderStore;
    var told = 0;
    core.folderAnswers.addListener(() => told++);
    final answer = FolderAnswerDto(
      question: const FolderQuestionDto(
        place: FolderPlaceDto.all,
        path: '',
        words: '',
        notHere: false,
        order: FolderOrderDto.name,
        descending: false,
      ),
      gone: false,
      files: 0,
      bytes: BigInt.zero,
      canGet: 0,
      kinds: const [],
      folders: const [],
      rows: const [],
      missing: const [],
      lists: const [],
    );
    bridge.folderViews = [FolderViewDto(key: 'all', answer: answer)];
    bridge.news();
    await tester.pumpAndSettle();
    expect((told, core.folderAnswers.value['all']), (1, answer));
    bridge.folderViews = const [FolderViewDto(key: 'all')];
    bridge.news();
    await tester.pumpAndSettle();
    expect((told, core.folderAnswers.value['all']), (1, answer));
    bridge.folderViews = const [];
    bridge.news();
    await tester.pumpAndSettle();
    expect((told, core.folderAnswers.value.length), (2, 0));
  });

  testWidgets('saving or showing a file that is gone says what is gone', (
    tester,
  ) async {
    final core = (await _open(tester, QuietBridge())).core;
    final errors = <int, String?>{};
    final told = core.snapshots.listen((now) {
      if (now.seq case final seq?) errors[seq] = now.error;
    });
    var seq = 1000;
    for (final (item, words) in [
      ('${inFolder}aa', 'This folder is no longer shared.'),
      ('aa', 'This file is no longer in the chat.'),
    ]) {
      for (final op in ['save_file', 'show_file']) {
        core.send(
          Command(op, {'chat': general, 'item': item, 'part': 0}),
          ++seq,
        );
        await tester.pumpAndSettle();
        expect(errors[seq], words, reason: '$op $item');
      }
    }
    told.cancel().ignore();
  });

  testWidgets('a view of a folder that cannot be shown says so', (
    tester,
  ) async {
    final store = await _open(tester, QuietBridge());
    (store.core as FolderStore).showFolderViews(const []);
    await tester.pumpAndSettle();
    expect(find.text('Lalia has to be started again.'), findsOneWidget);
  });

  // The log listens from the start, and the screens a moment later.
  testWidgets('whoever listens later hears the newest state and the fault', (
    tester,
  ) async {
    final bridge = QuietBridge();
    RustLib.initMock(api: bridge);
    addTearDown(RustLib.dispose);
    final core = await FrbCore.openLocal(dataDir: '/home/a/default');
    List<String> listen() {
      final heard = <String>[];
      final listener = core.snapshots.listen(
        (s) => heard.add(
          '${s.chats.length} chats, online: ${s.online}, answer to ${s.seq}',
        ),
        onError: (Object e) => heard.add('$e'),
      );
      addTearDown(listener.cancel);
      return heard;
    }

    // An answer needs no frame, but nobody knows the chats before the first.
    final log = listen();
    core.send(Command.discordChannels(const []), 1);
    final screens = listen();
    await tester.pump();
    const first = '1 chats, online: true, answer to null';
    const answer = '1 chats, online: true, answer to 1';
    expect((log.first, log.last), (first, answer));
    expect(screens, log);

    final other = listen();
    await tester.pump();
    expect(other, [first]);
    // What comes next is newer than what they began with.
    bridge.channels['0a' * 32] = 'Films';
    bridge.news();
    await tester.pump();
    const newest = '2 chats, online: true, answer to null';
    expect([log.last, screens.last, other.last], [newest, newest, newest]);
    bridge
      ..ended = true
      ..fault.completeError(SessionEndDto.mustRestart);
    await tester.pump();
    const ended = 'Lalia has to be started again.';
    expect([log.last, screens.last, other.last], [ended, ended, ended]);
    final late = listen();
    await tester.pump();
    expect(late, [newest, ended]);
  });

  final early = Command.submit(
    chat: general,
    id: '${'0' * 31}1',
    text: 'early',
  );

  for (final what in ['a fault', 'an end that nobody asked for']) {
    testWidgets('$what before the first frame is said and ends what waited', (
      tester,
    ) async {
      final bridge = QuietBridge()..silent = true;
      RustLib.initMock(api: bridge);
      addTearDown(RustLib.dispose);
      final core = await FrbCore.openLocal(dataDir: 'unused');
      final heard = <String>[];
      final log = core.snapshots.listen(
        (s) => heard.add('${s.chats.length} chats'),
        onError: (Object e) => heard.add('$e'),
      );
      addTearDown(log.cancel);
      final store = await pumpApp(tester, core: core, disposeAtEnd: false);
      core.send(early, 1000);
      await tester.pumpAndSettle();
      expect([...bridge.done, ...heard], isEmpty);
      expect(store.state.baseline, isFalse);

      if (what == 'a fault') {
        bridge.fault.completeError(SessionEndDto.mustRestart);
      } else {
        await bridge.crateApiCloseSession(sessionId: BigInt.one);
        bridge.answer = Future.error('unknown session')..ignore();
        bridge.done.clear();
      }
      bridge.ended = true;
      await tester.pumpAndSettle();
      const said = 'Lalia has to be started again.';
      expect(find.text(said), findsOneWidget);
      expect(heard, [said]);
      // Whoever asks later is not left waiting either.
      expect(bridge.done, ['early']);
      core.send(const Command('no such command', {}), 1001);
      final answer = tester.binding.handleRequestAppExit();
      await tester.pump();
      expect(await answer, AppExitResponse.exit);
      expect(heard, [said]);
    });
  }

  for (final saves in [true, false]) {
    testWidgets(
      'closing before the first frame ${saves ? 'saves' : 'does not wait for'} '
      'what waited',
      (tester) async {
        final bridge = QuietBridge()..silent = true;
        if (saves) {
          bridge.answer = Future.value(
            AnswerDto(stateRev: BigInt.one, reason: ''),
          );
        }
        RustLib.initMock(api: bridge);
        addTearDown(RustLib.dispose);
        final core = await FrbCore.openLocal(dataDir: 'unused');
        final heard = <Object>[];
        var ended = false;
        core.snapshots.listen(
          heard.add,
          onError: heard.add,
          onDone: () => ended = true,
        );
        core.send(early, 1);
        await tester.pump();
        expect(bridge.done, isEmpty);
        if (saves) await core.save();
        await core.close();
        await tester.pump();
        expect(bridge.done, ['early', if (saves) 'stopped', 'closed']);
        expect(heard, isEmpty);
        expect(ended, isTrue);
      },
    );
  }

  testWidgets('a text that the fault left unsaved is shown before closing', (
    tester,
  ) async {
    final bridge = QuietBridge();
    final store = await _open(tester, bridge);
    bridge.ended = true;
    await tester.enterText(composer(general), 'not saved');
    await tester.pumpAndSettle();
    await _stop(tester, store, bridge);
    expect(bridge.drafts, isEmpty);

    final first = tester.binding.handleRequestAppExit();
    await tester.pumpAndSettle();
    expect(await first, AppExitResponse.cancel);
    expect(store.state.dialog, isA<DraftsDialog>());
    expect(find.text('not saved'), findsWidgets);
    store.dispatch(const Escape());
    await tester.pumpAndSettle();
    final second = tester.binding.handleRequestAppExit();
    await tester.pump();
    expect(await second, AppExitResponse.exit);
  });
}
