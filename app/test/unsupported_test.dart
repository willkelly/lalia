// What only a later version can show has a line at its place. A chat with a
// whole feature like that says so above its box.
import 'dart:async';

import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart' show FadeTransition, Text;
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/frb/api.dart';
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/shared_folders.dart' show noFolders;

import 'support/app.dart';

const _line = 'Unsupported message. Update Lalia.';
const _part = 'Part of this message needs a newer Lalia.';
const _empty = 'Empty message.';
const _notice = 'This channel has items that need a newer Lalia.';
final _general = '01' * 32, _device = '02' * 32;
final _ready = StatusDto(
  state: StateDto.ready,
  done: BigInt.zero,
  total: BigInt.zero,
);

ItemRowDto _row(
  int n,
  RowStatusDto status, {
  String? text,
  bool newer = false,
  bool edited = false,
  String? replyTo,
  OutsideDto? outside,
}) => ItemRowDto(
  id: _device + '$n'.padLeft(32, '0'),
  status: status,
  place: n,
  at: '$n',
  changed: n,
  unread: 0,
  author: 'Bob',
  authorDeviceHex: _device,
  mine: false,
  body: BodyDto(
    chat: text == null
        ? null
        : ChatBodyDto(
            canErase: false,
            text: text,
            postedMs: n,
            edited: edited,
            replyTo: replyTo,
            newer: newer,
            textNewer: false,
            namesMe: false,
            answersMe: false,
            files: const [],
            reactions: const [],
            channels: const [],
            outside: outside,
          ),
  ),
);

/// Everything it says is written in the test.
class _Node implements Core {
  final _out = StreamController<Snapshot>(sync: true);
  @override
  Stream<Snapshot> get snapshots => _out.stream;
  @override
  void send(Command command, int seq) {}
  @override
  Future<void> close() => _out.close();
}

void main() {
  testWidgets('what needs a later version says so', (tester) async {
    final node = _Node();
    final store = await pumpApp(tester, core: node);
    var adapter = FrbAdapterState.initial(
      defaultChatIdHex: _general,
      localEndpoint: 'local',
      networkIdHex: '07' * 32,
    );
    var number = BigInt.zero;
    Future<void> show(List<ItemRowDto> rows, {required bool needsNewer}) async {
      number += BigInt.one;
      final frame = SessionFrameDto(
        extensionRuns: const [],
        reading: const [],
        number: number,
        showNumber: BigInt.zero,
        alerts: AlertsDto(rings: BigInt.zero, chats: const []),
        stateRev: number,
        mentionHistory: number,
        mentionMarks: number,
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
            ChannelViewDto(
              idHex: _general,
              name: 'General',
              kind: 'channel',
              archived: false,
              unreadCount: 0,
              status: _ready,
              alert: AlertLevelDto.mentions,
              dimmed: false,
              needsNewer: needsNewer,
              empty: false,
              unconfirmed: BigInt.zero,
            ),
          ],
          pendingReaders: const [],
          waiting: const [],
          damagedChats: 0,
          networkNames: const [],
          routes: const [],
        ),
        files: const [],
        windows: [
          WindowDto(
            chatIdHex: _general,
            feature: FeatureDto.chat,
            limit: 20,
            status: _ready,
            rows: rows,
            older: rows.length,
            hasOlder: false,
            hasNewer: false,
            arrival: 7,
          ),
        ],
        folders: noFolders,
        folderViews: const [],
      );
      final (next, snapshot) = stepFrbAdapter(
        adapter,
        SessionFrameReceived(frame),
      );
      adapter = next;
      node._out.add(snapshot!);
      await tester.pumpAndSettle();
    }

    double top(Finder text) => tester.getTopLeft(text).dy;

    final first = _row(1, RowStatusDto.shown, text: 'before');
    final last = _row(3, RowStatusDto.shown, text: 'after');
    await show([
      first,
      _row(2, RowStatusDto.unsupported),
      last,
    ], needsNewer: true);
    expect(store.state.activeChat, generalChannel.id);
    expect(top(find.text(_line)), greaterThan(top(find.text('before'))));
    expect(top(find.text(_line)), lessThan(top(find.text('after'))));
    expect(find.text(_notice), findsOneWidget);

    // After the update the message itself is there, and no line is left.
    await show([
      first,
      _row(2, RowStatusDto.shown, text: 'a poll'),
      last,
    ], needsNewer: false);
    expect(find.text('a poll'), findsOneWidget);
    expect(find.text(_line), findsNothing);
    expect(find.text(_notice), findsNothing);

    // A message with a change of an unknown kind keeps its text beside it.
    await show([
      first,
      _row(2, RowStatusDto.shown, text: 'changed', newer: true),
    ], needsNewer: false);
    expect(find.text('changed'), findsOneWidget);
    expect(find.text(_part), findsOneWidget);
    expect(find.text(_line), findsNothing);
    expect(find.text(_empty), findsNothing);

    // One from Discord has its writer's name, never the device's, and what
    // is no text of the writer stands below it.
    const outside = OutsideDto(
      name: 'Ada',
      program: true,
      words: 'the words',
      stickers: ['Cat'],
      files: 2,
      title: 'Plans',
    );
    const below = ['Thread: Plans', 'Sticker: Cat', '2 files on Discord'];
    for (final text in ['hello', '']) {
      await show([
        first,
        _row(2, RowStatusDto.shown, text: text, outside: outside),
      ], needsNewer: false);
      expect(find.text('[Ada · bot]'), findsOneWidget);
      if (text.isNotEmpty) expect(find.text(text), findsOneWidget);
      for (final line in [...below, 'the words']) {
        expect(top(find.text(line)), greaterThan(top(find.text('before'))));
      }
      expect(find.text(_empty), findsNothing);
      expect(find.text(_line), findsNothing);
    }
    // An answer quotes the writer too, and a card by what stands in it.
    final card = _row(2, RowStatusDto.shown, text: '', outside: outside);
    await show([
      card,
      _row(3, RowStatusDto.shown, text: 'an answer', replyTo: card.id),
    ], needsNewer: false);
    final quote = tester.widget<Text>(find.textContaining('↳')).data!;
    expect(quote, contains('\u2068Ada · bot\u2069'));
    expect(quote, contains('Thread: Plans'));
    // Two people can have the same name, but then not the same colour.
    for (final (other, heads) in [('4', 1), ('5', 2)]) {
      await show([
        for (final (at, id) in [(2, '4'), (3, other)])
          _row(
            at,
            RowStatusDto.shown,
            text: 'hello',
            outside: OutsideDto(
              writerId: id,
              name: 'Ada',
              program: false,
              stickers: const [],
              files: 0,
            ),
          ),
      ], needsNewer: false);
      // The name of a message that goes on stays in its place, unseen.
      final names = find.text('[Ada]');
      expect(names, findsNWidgets(2));
      final unseen = find.ancestor(
        of: names,
        matching: find.byWidgetPredicate(
          (w) => w is FadeTransition && w.opacity.value == 0,
        ),
      );
      expect(unseen, findsNWidgets(2 - heads));
      final colours = {
        for (final nick in tester.widgetList<Text>(names)) nick.style!.color,
      };
      expect(colours, hasLength(heads));
    }
    // An announcement names the same writer.
    final title = store.state.alertTitle((
      chat: generalChannel.id,
      number: 1,
      count: 1,
      item: 'x',
      author: _device,
      outside: 'Ada',
      text: 'hello',
      channels: const {},
    ));
    expect(title, startsWith('\u2068Ada\u2069 in '));
    // One that nobody could read is not from the bridge's device either.
    expect(
      store.state.alertTitle((
        chat: generalChannel.id,
        number: 1,
        count: 1,
        item: 'x',
        author: _device,
        outside: '',
        text: '',
        channels: const {},
      )),
      startsWith('\u2068Unknown\u2069 in '),
    );
    // A card without a text says that it was edited, and can be copied.
    String? copied;
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      SystemChannels.platform,
      (call) async {
        if (call.method == 'Clipboard.setData') {
          copied = (call.arguments as Map)['text'] as String;
        }
        return null;
      },
    );
    addTearDown(
      () => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        null,
      ),
    );
    for (final (text, whole) in [
      ('', 'Thread: Plans\nSticker: Cat\n2 files on Discord\nthe words'),
      (
        'hello',
        'hello\nThread: Plans\nSticker: Cat\n2 files on Discord\nthe words',
      ),
    ]) {
      final card = _row(
        2,
        RowStatusDto.shown,
        text: text,
        edited: true,
        outside: outside,
      );
      await show([card], needsNewer: false);
      expect(find.textContaining('(edited)', findRichText: true), findsWidgets);
      await tester.tap(byId('actions:${generalChannel.id}:${card.id}'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Copy text'));
      await tester.pumpAndSettle();
      expect(copied, whole);
    }
    // A name is shown as it is, and a long one keeps the sign.
    for (final (name, program, shown) in [
      ('Bob :)', false, '[Bob :)]'),
      ('www.Tom <3', false, '[www.Tom ‹3]'),
      ('\u202eeve', false, '[\uFFFDeve]'),
      ('\u200b ', false, '[Unknown]'),
      ('x' * 100, true, '[${'x' * 80}… · bot]'),
    ]) {
      await show([
        _row(
          2,
          RowStatusDto.shown,
          text: 'hello',
          outside: OutsideDto(
            writerId: '4',
            name: name,
            program: program,
            stickers: const [],
            files: 0,
          ),
        ),
      ], needsNewer: false);
      expect(find.text(shown), findsOneWidget, reason: name);
    }
    // Such a name cannot look like a member's.
    await show([
      _row(
        2,
        RowStatusDto.shown,
        text: 'hello',
        outside: const OutsideDto(
          name: '<Ada>',
          program: false,
          stickers: [],
          files: 0,
        ),
      ),
    ], needsNewer: false);
    expect(find.text('[‹Ada›]'), findsOneWidget);
    expect(find.textContaining('<Ada>'), findsNothing);

    // Without a text and with nothing unknown it says that it is empty.
    for (final blank in ['', ' \n ', '\r\n\n']) {
      for (final newer in [false, true]) {
        await show([
          first,
          _row(2, RowStatusDto.shown, text: blank, newer: newer),
          last,
        ], needsNewer: false);
        final said = find.text(newer ? _line : _empty);
        expect(top(said), greaterThan(top(find.text('before'))));
        expect(top(said), lessThan(top(find.text('after'))));
        expect(find.text(newer ? _empty : _line), findsNothing);
      }
    }
  });
}
