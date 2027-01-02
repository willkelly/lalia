@TestOn('linux')
library;

import 'dart:io';

import 'package:flutter/services.dart' show LogicalKeyboardKey;
import 'package:flutter/widgets.dart' show ValueKey;
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/frb/api.dart';
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/core/shared_folders.dart' show noFolders;
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/app.dart';
import 'support/profiles.dart';
import 'support/wire.dart';

/// Every refusal that the node can give, as its own test wrote it down.
final _refusals = [
  for (final line in File(
    '../backend/api/src/api/refusals.txt',
  ).readAsLinesSync())
    if (RegExp(r'^(\w+) (\w+): (.+)$').firstMatch(line)! case final m)
      (
        about: m[1]!,
        kind: RefusalKindDto.values.firstWhere(
          (k) => k.name.toLowerCase() == m[2]!.toLowerCase(),
        ),
        sentence: m[3]!,
      ),
];

final _general = '00' * 32, _tea = '00${'aa' * 31}';

/// The real adapter between the node's frames and the window.
class _Node {
  _Node(this.store, this.wire) {
    list();
  }

  static Future<_Node> open(WidgetTester tester) async {
    final wire = Wire(ReferenceMachine())..hold = true;
    return _Node(await pumpApp(tester, core: wire), wire);
  }

  final Store store;
  final Wire wire;
  var _state = FrbAdapterState.initial(
    defaultChatIdHex: _general,
    localEndpoint: 'local',
    networkIdHex: '07' * 32,
  );
  var _revision = 0;

  void _apply(FrbAdapterEvent event) {
    final (next, snapshot) = stepFrbAdapter(_state, event);
    _state = next;
    store.dispatch(CoreSnapshot(snapshot!));
  }

  void list({String tea = 'tea', List<ItemRowDto> lines = const []}) {
    _revision++;
    final ready = StatusDto(
      state: StateDto.ready,
      done: BigInt.zero,
      total: BigInt.zero,
    );
    _apply(
      SessionFrameReceived(
        SessionFrameDto(
          extensionRuns: const [],
          reading: const [],
          alerts: AlertsDto(rings: BigInt.zero, chats: const []),
          number: BigInt.from(_revision),
          folders: noFolders,
          folderViews: const [],
          showNumber: BigInt.zero,
          stateRev: BigInt.from(_revision),
          mentionHistory: BigInt.from(_revision),
          mentionMarks: BigInt.from(_revision),
          channels: ChannelsViewDto(
            online: true,
            relayRefusals: 0,
            localEndpoint: 'local',
            networkIdHex: '07' * 32,
            defaultChatIdHex: _general,
            personalChatIdHex: '08' * 32,
            waitingForMarks: false,
            canManageChannels: true,
            canRenameChannels: true,
            channels: [
              for (final (id, name) in [(_general, 'General'), (_tea, tea)])
                ChannelViewDto(
                  idHex: id,
                  name: name,
                  kind: 'channel',
                  archived: false,
                  unreadCount: 0,
                  status: ready,
                  dimmed: false,
                  needsNewer: false,
                  empty: false,
                  unconfirmed: BigInt.zero,
                ),
            ],
            pendingReaders: const [],
            waiting: const [],
            damagedChats: 0,
            networkNames: const [
              NetworkNameDto(
                deviceHex: 'local',
                keepsFiles: false,
                code: 'local',
                confirmed: true,
                memberActive: true,
                founder: true,
                manages: true,
                admin: false,
                canRemove: false,
                canSetAdmin: false,
                memberIdHex: 'me',
                active: true,
              ),
            ],
            routes: const [],
          ),
          windows: [
            WindowDto(
              chatIdHex: _general,
              feature: FeatureDto.chat,
              limit: 200,
              status: ready,
              rows: lines,
              older: lines.length,
              hasOlder: false,
              hasNewer: false,
              arrival: 7,
            ),
          ],
          files: const [],
        ),
      ),
    );
  }

  void lose(String op) =>
      _apply(CommandFailed(wire.seqs(op).last, 'No answer.'));

  void refuse(String op, RefusalKindDto kind, String sentence) => _apply(
    refusedCommand(
      wire.seqs(op).last,
      AnswerDto(
        stateRev: BigInt.from(_revision),
        item: kind == RefusalKindDto.conflict ? _tea : null,
        refusal: kind,
        reason: sentence,
      ),
    ),
  );
}

ItemRowDto _line({
  required bool mine,
  bool canErase = false,
  bool deleted = false,
  bool poll = false,
  bool newer = false,
  bool textNewer = false,
}) => ItemRowDto(
  id: '${mine ? '02' * 32 : '04' * 32}${'1'.padLeft(32, '0')}',
  status: deleted ? RowStatusDto.deleted : RowStatusDto.shown,
  at: 'at',
  place: 1,
  changed: deleted ? 2 : 1,
  unread: 0,
  author: mine ? '' : 'Bob',
  authorDeviceHex: mine ? 'local' : '04' * 32,
  mine: mine,
  body: BodyDto(
    chat: ChatBodyDto(
      canErase: canErase,
      textNewer: textNewer,
      namesMe: false,
      answersMe: false,
      text: deleted ? '' : 'the message',
      postedMs: 1,
      edited: false,
      newer: newer,
      files: const [],
      reactions: const [],
      channels: const [],
      poll: poll
          ? const PollBodyDto(
              choices: ['one', 'two'],
              most: 1,
              votes: [],
              closed: false,
              newer: false,
            )
          : null,
    ),
  ),
);

void main() {
  testWidgets('a permanent deletion needs its own current confirmation', (
    tester,
  ) async {
    final node = await _Node.open(tester);
    final store = node.store;
    final chat = generalChannel.id;
    store.dispatch(SelectChat(chat));
    store.dispatch(DraftChanged(chat, 'draft', 5, 5));
    Future<void> show(bool eligible) async {
      node.list(lines: [_line(mine: true, canErase: eligible)]);
      await tester.pumpAndSettle();
    }

    Future<PostDialog> ask() async {
      await tester.tap(find.byKey(const ValueKey('message-menu')));
      await tester.pumpAndSettle();
      expect(find.text('Delete message'), findsNothing);
      await tester.tap(find.text('Delete for good'));
      await tester.pumpAndSettle();
      expect(find.text('Delete this message for good?'), findsOneWidget);
      expect(find.text('Delete'), findsNothing);
      return switch (store.state.dialog) {
        final PostDialog d => d,
        _ => fail('no question'),
      };
    }

    await show(true);
    final cancelled = await ask();
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    await ask();
    store.dispatch(ConfirmDelete(cancelled));
    expect(node.wire.ops('withdraw_post'), isEmpty);
    await show(false);
    await tester.tap(find.text('Delete for good'));
    await tester.pumpAndSettle();
    expect(store.state.dialog, isNull);
    expect(store.state.lastError, 'This changed just now. Look again.');
    expect(node.wire.ops('withdraw_post'), isEmpty);
    await show(true);
    final confirmed = await ask();
    store.dispatch(ConfirmDelete(confirmed));
    store.dispatch(ConfirmDelete(confirmed));
    expect(node.wire.ops('withdraw_post').single['for_good'], isTrue);
    const changed = 'This changed just now. Look again.';
    node.refuse('withdraw_post', RefusalKindDto.changed, changed);
    await tester.pumpAndSettle();
    expect(find.text(changed), findsOneWidget);
    expect(node.wire.ops('withdraw_post'), hasLength(1));
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await show(false);
    await tester.tap(find.byKey(const ValueKey('message-menu')));
    await tester.pumpAndSettle();
    expect(find.text('Delete for good'), findsNothing);
    await tester.tap(find.text('Delete message'));
    await tester.pumpAndSettle();
    await show(true);
    await tester.tap(find.text('Delete'));
    await tester.pumpAndSettle();
    expect(store.state.dialog, isNull);
    expect(store.state.lastError, changed);
    expect(node.wire.ops('withdraw_post'), hasLength(1));
    expect(store.state.conv(chat).draft, 'draft');
  });

  // Something can be chosen just before the menu goes with its message.
  for (final (choice, mine) in [
    ('Reply', false),
    ('React 👍', false),
    ('Edit message', true),
    ('Delete message', true),
    ('Close poll', true),
  ]) {
    testWidgets('$choice says that the message was deleted', (tester) async {
      final node = await _Node.open(tester);
      final store = node.store;
      store.dispatch(SelectChat(generalChannel.id));
      store.dispatch(DraftChanged(generalChannel.id, 'typed', 5, 5));
      node.list(
        lines: [_line(mine: mine, poll: choice == 'Close poll')],
      );
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const ValueKey('message-menu')));
      await tester.pumpAndSettle();
      final item = choice.startsWith('React')
          ? find.bySemanticsLabel(choice)
          : find.textContaining(choice);
      node.list(lines: [_line(mine: mine, deleted: true)]);
      await tester.idle();
      await tester.tap(item);
      await tester.pumpAndSettle();
      expect(find.text('Message deleted'), findsOneWidget);
      expect(item, findsNothing);
      // To delete it was the wish, and it is so.
      expect(
        find.textContaining('This message was deleted.'),
        choice == 'Delete message' ? findsNothing : findsOneWidget,
      );
      expect(store.state.dialog, isNull);
      expect(store.state.conv(generalChannel.id).draft, 'typed');
      expect(store.state.conv(generalChannel.id).quote, isNull);
      expect(node.wire.seqs('react'), isEmpty);
      expect(node.wire.seqs('close_poll'), isEmpty);
    });
  }

  testWidgets('only a text with a part that this version cannot show has no '
      '"Edit message"', (tester) async {
    final node = await _Node.open(tester);
    node.store.dispatch(SelectChat(generalChannel.id));
    for (final (newer, textNewer) in [
      (false, false),
      (true, false),
      (true, true),
    ]) {
      node.list(
        lines: [_line(mine: true, newer: newer, textNewer: textNewer)],
      );
      await tester.pumpAndSettle();
      expect(
        find.text('Part of this message needs a newer Lalia.'),
        newer ? findsOneWidget : findsNothing,
      );
      await tester.tap(find.byKey(const ValueKey('message-menu')));
      await tester.pumpAndSettle();
      expect(
        find.text('Edit message'),
        textNewer ? findsNothing : findsOneWidget,
      );
      expect(find.text('Delete message'), findsOneWidget);
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
    }
  });

  testWidgets(
    '"Edit message" does nothing for a text that just got such a part',
    (tester) async {
      const why = 'Update Lalia to edit this message.';
      final node = await _Node.open(tester);
      final store = node.store;
      final chat = generalChannel.id;
      store.dispatch(SelectChat(chat));
      node.list(lines: [_line(mine: true)]);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const ValueKey('message-menu')));
      await tester.pumpAndSettle();
      // It comes from another device while the menu is open.
      node.list(lines: [_line(mine: true, newer: true, textNewer: true)]);
      await tester.pumpAndSettle();
      await tester.tap(find.text('Edit message'));
      await tester.pumpAndSettle();
      expect(find.textContaining(why), findsOneWidget);
      expect(store.state.conv(chat).editing, isNull);
    },
  );

  testWidgets('words for a text that got such a part stay in the box', (
    tester,
  ) async {
    const why = 'Update Lalia to edit this message.';
    final node = await _Node.open(tester);
    final store = node.store;
    final chat = generalChannel.id;
    store.dispatch(SelectChat(chat));
    node.list(lines: [_line(mine: true)]);
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('message-menu')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Edit message'));
    await tester.pumpAndSettle();
    await tester.enterText(composer(chat), 'my words');
    node.list(lines: [_line(mine: true, newer: true, textNewer: true)]);
    await tester.pumpAndSettle();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    expect(node.wire.seqs('edit_post'), hasLength(1));
    node.refuse('edit_post', RefusalKindDto.feature, why);
    await tester.pumpAndSettle();
    expect(find.textContaining(why), findsOneWidget);
    expect(find.text('my words'), findsOneWidget);
    expect(store.state.conv(chat).editing!.draft.text, 'my words');
  });

  test('the list has refusals of both sorts', () {
    expect({for (final r in _refusals) r.about}, {'channel', 'message'});
  });

  for (final (:about, :kind, :sentence) in _refusals) {
    testWidgets('$about ${kind.name}: $sentence', (tester) async {
      final node = await _Node.open(tester);
      final store = node.store;
      Future<void> shows(String text) async {
        await tester.pumpAndSettle();
        expect(find.textContaining(text), findsOneWidget);
      }

      if (about == 'message') {
        store.dispatch(SelectChat(generalChannel.id));
        await tester.pumpAndSettle();
        store.dispatch(DraftChanged(generalChannel.id, 'hello', 5, 5));
        store.dispatch(Submit(generalChannel.id));
        node.refuse('submit', kind, sentence);
        // Whatever the reason, what the person wrote is still there.
        expect(store.state.conv(generalChannel.id).draft, 'hello');
        if (kind == RefusalKindDto.conflict) {
          // The composer asks which text to keep.
          expect(store.state.conv(generalChannel.id).sentAs, isNotNull);
          return;
        }
        expect(store.state.lastError, sentence);
        return shows(sentence);
      }
      // In the dialog that asked, and above the chat once it is closed.
      for (final closed in [false, true]) {
        store.dispatch(const OpenNewChannel());
        store.dispatch(const ChannelNameChanged('soup'));
        store.dispatch(const CreateChannel());
        if (closed) store.dispatch(const Escape());
        node.refuse('create_channel', kind, sentence);
        await shows(sentence);
        store.dispatch(const Escape());
        node.list();
        await tester.pumpAndSettle();

        store.dispatch(EditTitle(nativeChannelId(_tea)));
        store.dispatch(const ChannelRenamed('soup'));
        store.dispatch(const SaveTitle());
        if (closed) store.dispatch(const Escape());
        node.refuse('rename_channel', kind, sentence);
        await shows(sentence);
        store.dispatch(const Escape());
        node.list();
        await tester.pumpAndSettle();
      }
    });
  }

  testWidgets('a rename starts only from a name that the person has seen', (
    tester,
  ) async {
    final node = await _Node.open(tester);
    final store = node.store;
    store.dispatch(EditTitle(nativeChannelId(_tea)));
    store.dispatch(const ChannelRenamed('cake'));
    store.dispatch(const SaveTitle());
    // Somebody is faster, but this try fails for another reason.
    node.list(tea: 'soup');
    node.refuse('rename_channel', RefusalKindDto.later, 'Not saved yet.');
    await tester.pumpAndSettle();
    expect(
      find.text('Not saved yet. Somebody has renamed this channel to “soup”.'),
      findsOneWidget,
    );
    store.dispatch(const SaveTitle());
    expect(
      [for (final op in node.wire.ops('rename_channel')) op['from']],
      ['tea', 'soup'],
    );
  });

  for (final first in [null, 'coffee', '#1 fans']) {
    final when = first == null ? 'on the first try' : 'after losing “$first”';
    testWidgets('a rename refused by the present name $when', (tester) async {
      final node = await _Node.open(tester);
      final store = node.store;
      store.dispatch(EditTitle(nativeChannelId(_tea)));
      if (first != null) {
        store.dispatch(ChannelRenamed(first));
        store.dispatch(const SaveTitle());
        node.lose('rename_channel');
        expect(store.state.title!.tried, {first});
      }
      store.dispatch(const ChannelRenamed('General'));
      store.dispatch(const SaveTitle());
      node.list(tea: '#1 fans');
      // Use distinct words so we can tell where the explanation came from.
      const message = 'now called #1 fans';
      node.refuse('rename_channel', RefusalKindDto.feature, message);
      await tester.pumpAndSettle();
      const renamed = 'Somebody has renamed this channel to “#1 fans”.';
      final explanation = switch (first) {
        null => '$message $renamed',
        '#1 fans' => '“#1 fans” was saved after all. Press Enter to change it.',
        _ => renamed,
      };
      expect(find.text(explanation), findsOneWidget);
      expect(store.state.title!.text, 'General');
      expect(store.state.title!.name, '#1 fans');
    });
  }

  testWidgets('the old name can be taken once an answer was lost', (
    tester,
  ) async {
    final node = await _Node.open(tester);
    final store = node.store;
    final taken = find.text('A channel already has this name.');
    // Two channels are called General. One of them gets another name.
    node.list(tea: 'General');
    store.dispatch(EditTitle(generalChannel.id));
    store.dispatch(const ChannelRenamed('General '));
    await tester.pumpAndSettle();
    expect(taken, findsNothing, reason: 'it is still the name of this one');
    store.dispatch(const ChannelRenamed('tea'));
    store.dispatch(const SaveTitle());
    node.lose('rename_channel');
    await tester.pumpAndSettle();
    expect(find.text('No answer.'), findsOneWidget);
    store.dispatch(const ChannelRenamed('General'));
    await tester.pumpAndSettle();
    expect(taken, findsOneWidget, reason: 'whether the name is taken');
  });

  test('the real node gives the sentences of the list', () async {
    final tmp = await Directory.systemTemp.createTemp('lalia_refusals_');
    addTearDown(() => tmp.delete(recursive: true));
    final alice = await foundCore('${tmp.path}/alice', memberName: 'Alice');
    addTearDown(alice.close);
    final bob = await joinCore(alice, '${tmp.path}/bob', memberName: 'Bob');
    addTearDown(bob.close);
    var seq = 100;
    Future<Snapshot> ask(FrbCore core, Command command) {
      final asked = ++seq;
      final answer = core.snapshots.firstWhere((s) => s.seq == asked);
      core.send(command, asked);
      return answer;
    }

    final made = await ask(alice, Command.createChannel('a', 'tea'));
    final tea = made.createdChannel!;
    await listed(bob, tea);
    final general = generalChannel.id;
    final errors = [
      for (final (core, command) in [
        (alice, Command.createChannel('a', 'soup')),
        (alice, Command.createChannel('b', '')),
        (alice, Command.renameChannel(tea, from: 'soup', to: 'cake')),
        (alice, Command.archiveChannel(general, archived: true)),
        (bob, Command.createChannel('c', 'soup')),
        (bob, Command.renameChannel(tea, from: 'tea', to: 'cake')),
      ])
        (await ask(core, command)).error,
    ];
    final channel = [
      for (final r in _refusals)
        if (r.about == 'channel') r.sentence,
    ];
    expect(channel, containsAll(errors.toSet()));
    expect(errors.toSet(), hasLength(5));
  });

  test('without an answer no internal text shows', () async {
    final tmp = await Directory.systemTemp.createTemp('lalia_refusals_');
    addTearDown(() => tmp.delete(recursive: true));
    final core = await foundCore('${tmp.path}/alice', memberName: 'Alice');
    addTearDown(core.close);
    await core.snapshots.first;
    await closeSession(sessionId: core.opened.sessionId);
    for (final (seq, command) in [
      Command.createChannel('a', 'tea'),
      Command.renameChannel(nativeChannelId(_tea), from: 'tea', to: 'soup'),
      Command.archiveChannel(nativeChannelId(_tea), archived: true),
    ].indexed) {
      final answer = core.snapshots.firstWhere((s) => s.seq == 100 + seq);
      core.send(command, 100 + seq);
      expect((await answer).error, unconfirmed);
    }
  });
}
