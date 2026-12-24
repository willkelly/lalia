@TestOn('linux')
library;

import 'dart:io';

import 'package:flutter/widgets.dart' show ValueKey;
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/frb/api.dart';
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';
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
          alerts: AlertsDto(rings: BigInt.zero, chats: const []),
          number: BigInt.from(_revision),
          showNumber: BigInt.zero,
          stateRev: BigInt.from(_revision),
          channels: ChannelsViewDto(
            online: true,
            localEndpoint: 'local',
            networkIdHex: '07' * 32,
            defaultChatIdHex: _general,
            personalChatIdHex: '08' * 32,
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
                  unconfirmed: BigInt.zero,
                ),
            ],
            pendingReaders: const [],
            waiting: const [],
            networkNames: const [
              NetworkNameDto(
                deviceHex: 'local',
                code: 'local',
                confirmed: true,
                memberActive: true,
                founder: true,
                manages: true,
                admin: false,
                canRemove: false,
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
              hasMore: false,
              arrival: 7,
            ),
          ],
          files: const [],
        ),
      ),
    );
  }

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

ItemRowDto _line({required bool mine, bool deleted = false}) => ItemRowDto(
  id: '${mine ? '02' * 32 : '04' * 32}${'1'.padLeft(32, '0')}',
  status: deleted ? RowStatusDto.deleted : RowStatusDto.shown,
  place: 1,
  changed: deleted ? 2 : 1,
  unread: 0,
  author: mine ? '' : 'Bob',
  authorDeviceHex: mine ? 'local' : '04' * 32,
  mine: mine,
  body: BodyDto(
    chat: ChatBodyDto(
      text: deleted ? '' : 'the message',
      postedMs: 1,
      edited: false,
      newer: false,
      files: const [],
      reactions: const [],
    ),
  ),
);

void main() {
  // The menu stays open while its message goes, and its line with it.
  for (final (choice, mine) in [
    ('Reply', false),
    ('React 👍', false),
    ('Edit message', true),
    ('Delete message', true),
  ]) {
    testWidgets('$choice says that the message was deleted', (tester) async {
      final node = await _Node.open(tester);
      final store = node.store;
      store.dispatch(SelectChat(generalChannel.id));
      store.dispatch(DraftChanged(generalChannel.id, 'typed', 5, 5));
      node.list(lines: [_line(mine: mine)]);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const ValueKey('message-menu')));
      await tester.pumpAndSettle();
      node.list(lines: [_line(mine: mine, deleted: true)]);
      await tester.pumpAndSettle();
      expect(find.text('Message deleted'), findsOneWidget);
      await tester.tap(
        choice.startsWith('React')
            ? find.bySemanticsLabel(choice)
            : find.textContaining(choice),
      );
      await tester.pumpAndSettle();
      // To delete it was the wish, and it is so.
      expect(
        find.textContaining('This message was deleted.'),
        choice == 'Delete message' ? findsNothing : findsOneWidget,
      );
      expect(store.state.dialog, isNull);
      expect(store.state.conv(generalChannel.id).draft, 'typed');
      expect(store.state.conv(generalChannel.id).quote, isNull);
      expect(node.wire.seqs('react'), isEmpty);
    });
  }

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

        store.dispatch(
          OpenChannel(nativeChannelId(_tea), ChannelChange.rename),
        );
        store.dispatch(const ChannelRenamed('soup'));
        store.dispatch(const SaveChannel());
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
    store.dispatch(OpenChannel(nativeChannelId(_tea), ChannelChange.rename));
    await tester.pumpAndSettle();
    expect(find.text('New name for “tea”'), findsOneWidget);
    store.dispatch(const ChannelRenamed('cake'));
    store.dispatch(const SaveChannel());
    // Somebody is faster, but this try fails for another reason.
    node.list(tea: 'soup');
    node.refuse('rename_channel', RefusalKindDto.later, 'Not saved yet.');
    await tester.pumpAndSettle();
    expect(
      find.text(
        'Not saved yet. Meanwhile somebody has renamed this channel to “soup”.',
      ),
      findsOneWidget,
    );
    expect(find.text('New name for “soup”'), findsOneWidget);
    store.dispatch(const SaveChannel());
    expect(
      [for (final op in node.wire.ops('rename_channel')) op['from']],
      ['tea', 'soup'],
    );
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
