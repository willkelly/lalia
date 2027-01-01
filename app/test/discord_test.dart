import 'dart:convert';
import 'dart:ui' show PointerDeviceKind, SemanticsAction;

import 'package:flutter/foundation.dart' show defaultTargetPlatform;
import 'package:flutter/gestures.dart'
    show PointerScrollEvent, kSecondaryButton;
import 'package:flutter/material.dart' show SizedBox, Text, TextField;
import 'package:flutter/semantics.dart' show SemanticsNode;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show booleans, integers, sampled, text;
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/ui/desktop_files.dart';
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/pane.dart';
import 'package:lalia/ui/theme.dart';

import 'support/app.dart';
import 'support/hegel.dart';
import 'support/room.dart' show checkReach, pressKey, tabTo;
import 'support/time_zone.dart';
import 'support/wire.dart';

const _chat = '#general';
const _id = '18446744073709551615';
const _guild = '9007199254740993';
const _channel = '9007199254740994';
const _rowId = 'discord:$_guild:$_channel:$_id';
const _origin = {
  'source': 'discord',
  'guild': _guild,
  'channel': _channel,
  'author_id': '42',
  'author_name': 'Sam',
};
const _file = {
  'id': '91',
  'filename': 'cat.png',
  'size': 314,
  'content_type': 'image/png',
};
const _post = {
  'chat': _chat,
  'author': 'discord:42',
  'id': _rowId,
  'text': 'Hello',
  'ts': 1700000000000,
  'status': 'received',
  'attempt': 0,
  'peer': false,
  'device': false,
  'history': false,
  'reactions': <String, Object?>{},
  'origin': _origin,
  'message_id': _id,
  'edited': false,
  'deleted': false,
  'disputed': false,
  'attachments': <Object?>[],
};
final _deleted = {
  ..._post,
  'deleted': true,
  'text': 'deleted on Discord',
  'author': 'discord:unknown',
  'origin': {..._origin, 'author_id': null, 'author_name': null},
};

final _event = 'c' * 64;
final _endpoint = 'd' * 64;
final _native = Row(
  chat: _chat,
  id: 'local-log-id',
  author: _endpoint,
  eventId: _event,
  text: 'Native',
  status: 'received',
);

Map<String, Object?> _wire(List<Object?> rows, {int rev = 1}) => {
  'rev': rev,
  'online': false,
  'network_id': 'a' * 64,
  'local_endpoint': 'b' * 64,
  'default_chat': _chat,
  'routes': <String, Object?>{},
  'network_names': {
    _endpoint: {'self_name': 'Sam', 'account': 'e' * 64},
  },
  'reactions': true,
  'replies': true,
  'chats': [generalChannel.toJson()],
  'rows': rows,
};

CoreSnapshot _snapshot(List<Object?> rows, {int rev = 1}) =>
    CoreSnapshot(Snapshot.decode(jsonEncode(_wire(rows, rev: rev))));

const _older = 'opaque:before/1?+%';
const _newer = 'opaque:after/2?+%';

CoreSnapshot _page(
  List<Object?> rows, {
  required int rev,
  int? seq,
  String? older,
  String? newer,
  String? error,
}) => CoreSnapshot(
  Snapshot.fromJson({
    ..._wire(rows, rev: rev),
    'chats': [generalChannel.toJson(), safeChannel.toJson()],
    'seq': seq,
    'error': error,
    'discord_history': {'older': older, 'newer': newer},
  }),
);

Map<String, Object?> _import(int id) => {
  ..._post,
  'id': 'discord:$_guild:$_channel:$id',
  'message_id': '$id',
  'text': 'Imported $id',
};

final _msg = ident('msg', _chat, _rowId);
const _source = 'on Discord, via bridge';

// Check the actual accessibility tree, including any inline links.
List<String> _readOnlyLabels(WidgetTester tester) {
  final labels = <String>[];
  void visit(SemanticsNode node) {
    final data = node.getSemanticsData();
    expect(data.hasAction(SemanticsAction.tap), isFalse);
    expect(data.hasAction(SemanticsAction.longPress), isFalse);
    expect(data.flagsCollection.isLink, isFalse);
    expect(data.flagsCollection.isButton, isFalse);
    if (data.label.isNotEmpty) labels.add(data.label);
    node.visitChildren((child) {
      visit(child);
      return true;
    });
  }

  visit(tester.getSemantics(byId(_msg)));
  return labels;
}

void main() {
  for (final last in [1, 51]) {
    testWidgets('a live pane reopens with 99 unread posts after row $last', (
      tester,
    ) async {
      final wire = Wire(ReferenceMachine())..hold = true;
      final store = await pumpApp(tester, core: wire);
      String event(int i) => i.toRadixString(16).padLeft(64, '0');
      store.dispatch(
        CoreSnapshot(
          Snapshot.fromJson({
            ..._wire([
              for (var i = 1; i <= last + 99; i++)
                {
                  ..._native.toJson(),
                  'event_id': event(i),
                  'id': 'row-$i',
                  'text': 'message $i',
                  if (i <= last) 'already_displayed': true,
                },
            ]),
            'draft_database': '9' * 64,
            'pane_layout': {
              'focus': _chat,
              'panes': [
                {'chat': _chat, 'column': 0, 'selected': true, 'weight': 1},
              ],
            },
          }),
        ),
      );
      await tester.pumpAndSettle();
      expect(store.state.conv(_chat).atEnd, isFalse);
      expect(store.state.conv(_chat).unread, 99);
      final bottom = tester.getRect(find.byType(Log)).bottom;
      expect(
        tester.getBottomLeft(byId(ident('msg', _chat, 'row-$last'))).dy,
        closeTo(bottom, 0.1),
      );
      expect(wire.ops('displayed').map((e) => e['event_id']), [event(last)]);
      store.dispatch(const JumpToLatest(_chat));
      await tester.pumpAndSettle();
      expect(store.state.conv(_chat).unread, 0);
      expect(wire.ops('displayed').last['event_id'], event(last + 99));
    });
  }

  testWidgets('restart restores both panes, focus and the exact scrolled row', (
    tester,
  ) async {
    const chat = '#discord-$_guild-$_channel';
    const row = 'discord:$_guild:$_channel:52';
    final wire = Wire(ReferenceMachine())..hold = true;
    final store = await pumpApp(
      tester,
      core: wire,
      size: const Size(1600, 640),
    );
    final layout = {
      'focus': chat,
      'panes': [
        {'chat': _chat, 'column': 0, 'selected': true, 'weight': 1},
        {
          'chat': chat,
          'column': 1,
          'selected': true,
          'weight': 1,
          'anchor': {'id': row, 'top': -3},
        },
      ],
    };
    CoreSnapshot view(int rev, {bool pending = false, bool loaded = false}) =>
        CoreSnapshot(
          Snapshot.fromJson({
            ..._wire([
              _native.toJson(),
              if (loaded)
                for (var i = 1; i <= 100; i++) {..._import(i), 'chat': chat},
            ], rev: rev),
            'draft_database': '9' * 64,
            'pane_layout': layout,
            'discord_preparing': pending,
            'chats': [
              generalChannel.toJson(),
              if (!pending)
                const Chat(
                  id: chat,
                  name: '#garden',
                  kind: 'channel',
                  encrypted: true,
                ).toJson(),
            ],
            'discord_channels': {
              if (!pending)
                chat: {
                  'count': 100,
                  'loaded': loaded,
                  'older': null,
                  'newer': null,
                },
            },
          }),
        );
    store.dispatch(view(1, pending: true));
    await tester.pumpAndSettle();
    expect(store.state.activeChat, _chat);
    expect(store.state.checkpointPanes({}), isNull);
    final manual = step(store.state, const FocusItem(_chat)).state;
    expect(step(manual, view(2)).state.activeChat, _chat);
    expect(step(manual, view(2)).state.isOpen(chat), isFalse);
    final typing = step(
      store.state,
      const DraftChanged(_chat, 'draft', 5, 5),
    ).state;
    for (final action in [typing, step(typing, const Submit(_chat)).state]) {
      final ready = step(action, view(2)).state;
      expect(ready.activeChat, _chat);
      expect(ready.visibleItems.map((item) => item.chat), [_chat, chat]);
      expect(ready.conv(chat).draft, isEmpty);
    }
    expect(step(typing, view(2)).state.conv(_chat).draft, 'draft');
    store.dispatch(view(2));
    await tester.pumpAndSettle();
    expect(store.state.activeChat, chat);
    expect(store.state.visibleItems.map((item) => item.chat), [_chat, chat]);
    expect(wire.ops('snapshot').last['discord_channels'], [chat]);
    store.dispatch(view(3, loaded: true));
    await tester.pumpAndSettle();
    expect(store.state.conv(chat).atEnd, isFalse);
    expect(store.paneAnchors[chat]?.id, row);
    expect(store.paneAnchors[chat]?.top, closeTo(-3, 1));
    expect(store.state.checkpointPanes(store.paneAnchors)?.toJson(), layout);
    expect(wire.ops('submit'), isEmpty);
    expect(wire.ops('displayed'), isEmpty);
  });

  test('channels beyond two-digit shortcuts stay reachable across renames', () {
    final sources = [for (var i = 1; i <= 120; i++) '#discord-$_guild-$i'];
    var s = UiState(clientId: 'client');
    void apply(UiEvent event) => s = step(s, event).state;
    void directory(int rev, List<String> ids) {
      apply(
        CoreSnapshot(
          Snapshot.fromJson({
            ..._wire([], rev: rev),
            'chats': [
              generalChannel.toJson(),
              for (final id in ids)
                Chat(
                  id: id,
                  name: '#room-${id.split('-').last}-$rev',
                  kind: 'channel',
                  encrypted: true,
                ).toJson(),
            ],
            'discord_channels': {
              for (final id in ids)
                id: {'count': 0, 'loaded': false, 'older': null, 'newer': null},
            },
          }),
        ),
      );
    }

    directory(1, sources);
    final numbered = Map.of(s.numbers);
    expect(numbered.values.toSet(), hasLength(numbered.length));
    expect(numbered.values, contains(99));
    expect(numbered.values, everyElement(inInclusiveRange(1, 99)));
    expect(numbered[sources.last], isNull);
    apply(const SelectChat(_chat));
    apply(const OpenPicker());
    apply(const PickerQuery('99'));
    expect(numbered[s.pickerMatches.first.id], 99);
    apply(PickerQuery(sources.last));
    apply(const PickerChoose());
    expect(s.activeChat, sources.last);
    expect(s.shownOrder.map((c) => c.id), contains(s.activeChat));
    directory(2, sources.reversed.toList());
    expect(s.numbers, numbered);
    expect(s.name(s.activeChat!), '#room-120-2');
    apply(SelectChat(sources[101], beside: true));
    apply(const OpenOverview());
    apply(OverviewChoose(sources[101]));
    expect(s.activeChat, sources[101]);
    expect(s.shownOrder.map((c) => c.id), contains(s.activeChat));
  });

  test('rapid A → B → A keeps the page boundary and foreground error', () {
    const a = '#discord-$_guild-$_channel';
    const b = '#discord-$_guild-42';
    const cursor = '000000000000000a00200000000000010020000000000002';
    var s = UiState(clientId: 'client');
    var revision = 0;
    List<SendCommand> apply(UiEvent event) {
      final result = step(s, event);
      s = result.state;
      return result.effects.whereType<SendCommand>().toList();
    }

    void push(String? loaded, {int? seq, bool older = false, int count = 100}) {
      apply(
        CoreSnapshot(
          Snapshot.fromJson({
            ..._wire([
              if (loaded == a) {..._import(10), 'chat': a},
            ], rev: ++revision),
            'seq': seq,
            'chats': [
              generalChannel.toJson(),
              for (final chat in [a, b])
                Chat(
                  id: chat,
                  name: chat,
                  kind: 'channel',
                  encrypted: true,
                ).toJson(),
            ],
            'discord_channels': {
              a: {
                'count': 101,
                'loaded': loaded == a,
                'older': loaded == a && !older ? cursor : null,
                'newer': loaded == a && older ? cursor : null,
              },
              b: {
                'count': count,
                'loaded': loaded == b,
                'older': null,
                'newer': null,
              },
            },
          }),
        ),
      );
    }

    push(null);
    final first = apply(const SelectChat(a)).single;
    push(a, seq: first.seq);
    final history = apply(
      BrowseDiscord(s.discordHistory!, DiscordDirection.older, chat: a),
    ).single;
    final away = apply(const SelectChat(b)).single;
    final back = apply(const SelectChat(a)).single;
    expect(away.command.args['discord_channels'], [b]);
    expect(back.command.args['discord_channels'], [a]);
    push(a, seq: history.seq, older: true);
    s.lastError = 'Could not save the file';
    push(b, seq: away.seq, count: 101);
    expect(s.conv(b).unread, 1);
    push(a, seq: back.seq, older: true);
    expect(s.conv(b).unread, 0);
    expect(s.lastError, 'Could not save the file');
    expect(s.revealDiscord[a], s.rowsOf(a).single.id);
    apply(DiscordRevealed(s.rowsOf(a).single.id));
    expect(s.revealDiscord, isEmpty);

    final beside = apply(const SelectChat(b, beside: true)).single;
    expect(s.activeChat, a);
    expect(beside.command.args['discord_channels'], [a, b]);
    final focus = apply(const FocusItem(b)).single;
    expect(focus.command.args['discord_channels'], [b, a]);
    final refocus = apply(const FocusItem(a)).single;
    expect(refocus.command.args['discord_channels'], [a, b]);
    expect(apply(const FocusItem(a)), isEmpty);
    expect(s.discordHistory?.newer, cursor);
    final again = apply(const FocusItem(b)).single;
    expect(again.command.args['discord_channels'], [b, a]);
  });

  testWidgets('Discord headers identify the Lalia roster even when narrow', (
    tester,
  ) async {
    const chat = '#discord-$_guild-$_channel';
    const name = '#שלום\u2069\u202eclub';
    const label = '\u2068#שלום\uFFFD\uFFFDclub\u2069';
    final store = await pumpApp(
      tester,
      core: Wire(ReferenceMachine())..hold = true,
    );
    store.dispatch(
      CoreSnapshot(
        Snapshot.fromJson({
          ..._wire([]),
          'network_member_count': 8,
          'chats': [
            generalChannel.toJson(),
            const Chat(
              id: chat,
              name: name,
              kind: 'channel',
              encrypted: true,
            ).toJson(),
          ],
          'discord_channels': {
            chat: {'count': 0, 'loaded': true, 'older': null, 'newer': null},
          },
        }),
      ),
    );
    store.dispatch(const SelectChat(chat));
    await tester.pumpAndSettle();
    expect(textIn('members:$chat', 'Lalia members · 8'), findsOneWidget);
    expect(
      tester.getSemantics(byId('chat:$chat')).label,
      contains('Discord, incoming only'),
    );
    expect(byHint('Imported from Discord · Incoming only'), findsOneWidget);
    expect(
      tester.getSemantics(byId('members:$chat')).label,
      startsWith('8 Lalia members.'),
    );
    const destination = 'Typing in $label. Change conversation';
    expect(tester.getSemantics(byId('destination:$chat')).label, destination);
    expect(byHint(destination), findsOneWidget);
    expect(byHint('Discord · Incoming only'), findsOneWidget);

    tester.view.physicalSize = const Size(320, 720);
    await tester.pumpAndSettle();
    expect(byId('members:$chat'), findsNothing);
    expect(
      find.bySemanticsLabel('$label, Discord · Incoming only, 8 Lalia members'),
      findsOneWidget,
    );
  });

  testWidgets('renames and paging keep one addressed pane per source', (
    tester,
  ) async {
    const chat = '#discord-$_guild-$_channel';
    const other = '#discord-$_guild-42';
    const cursor = '000000000000000a00200000000000010020000000000002';
    final wire = Wire(ReferenceMachine())..hold = true;
    final store = await pumpApp(
      tester,
      core: wire,
      size: const Size(1600, 780),
    );
    expect(wire.ops('snapshot').single['discord_channels'], isEmpty);
    void push(
      int rev, {
      bool loaded = false,
      bool revoked = false,
      String name = '#lobby',
      int otherCount = 0,
      int? seq,
    }) {
      final view = {
        ..._wire([
          _native.toJson(),
          if (loaded && !revoked) {..._import(10), 'chat': chat},
        ], rev: rev),
        'seq': seq,
        'chats': [
          generalChannel.toJson(),
          if (!revoked)
            Chat(
              id: chat,
              name: name,
              kind: 'channel',
              encrypted: true,
            ).toJson(),
          const Chat(
            id: other,
            name: '#music',
            kind: 'channel',
            encrypted: true,
          ).toJson(),
        ],
        'discord_channels': {
          if (!revoked)
            chat: {
              'count': 101,
              'older': loaded ? cursor : null,
              'newer': null,
              'loaded': loaded,
            },
          other: {
            'count': otherCount,
            'older': null,
            'newer': null,
            'loaded': false,
          },
        },
      };
      store.dispatch(CoreSnapshot(Snapshot.fromJson(view)));
    }

    push(1);
    store.dispatch(const SelectChat(_chat));
    await tester.pumpAndSettle();
    await tester.enterText(composer(_chat), 'private draft');
    store.dispatch(const SelectChat(chat, beside: true));
    store.dispatch(const FocusItem(chat));
    expect(wire.ops('snapshot').last['discord_channels'], [chat]);
    push(2, loaded: true);
    await tester.pumpAndSettle();
    final number = store.state.numbers[chat];
    expect(store.state.rowsOf(_chat).single.text, 'Native');
    expect(store.state.rowsOf(chat).single.text, 'Imported 10');
    expect(store.state.conv(chat).unread, 0);
    expect(store.state.canAttachIn(chat), isFalse);
    await tester.enterText(composer(chat), 'local only');
    await pressKey(tester, LogicalKeyboardKey.enter);
    expect(wire.ops('submit'), isEmpty);
    push(3, loaded: true, name: '#chat', otherCount: 2);
    await tester.pumpAndSettle();
    expect(store.state.activeChat, chat);
    expect(store.state.name(chat), '#chat');
    expect(store.state.numbers[chat], number);
    expect(store.state.conv(chat).draft, 'local only');
    expect(store.state.conv(_chat).draft, 'private draft');
    expect(store.state.conv(other).unread, 2);
    expect(wire.ops('snapshot'), hasLength(2));
    final history = store.state.discordHistory!;
    await tester.tap(await headerAction(tester, chat, 'discord-older'));
    final request = wire.ops('discord-history').single;
    expect(request['chat'], chat);
    expect(request['cursor'], cursor);
    push(4, revoked: true, seq: request['seq'] as int, otherCount: 2);
    await tester.pumpAndSettle();
    expect(store.state.activeChat, chat);
    expect(store.state.conv(chat).draft, 'local only');
    expect(store.state.rowsOf(chat), isEmpty);
    expect(find.text('Discord history unavailable'), findsOneWidget);
    expect(wire.ops('snapshot').last['discord_channels'], isEmpty);
    store.dispatch(BrowseDiscord(history, DiscordDirection.older, chat: chat));
    expect(wire.ops('discord-history'), hasLength(1));
    await tester.enterText(composer(chat), '/join general');
    await pressKey(tester, LogicalKeyboardKey.enter);
    expect(store.state.activeChat, _chat);
    expect(wire.ops('submit'), isEmpty);
    expect(wire.ops('displayed').every((e) => e['chat'] == _chat), isTrue);
  });

  test('Discord IDs and attribution survive a snapshot round trip', () {
    for (final post in [
      _deleted,
      {..._post, 'id': 'discord:$_id'},
      {
        ..._post,
        'edited': true,
        'disputed': true,
        'attachments': [
          _file,
          {..._file, 'id': '92', 'size': _id, 'content_type': null},
        ],
      },
    ]) {
      final first = Snapshot.decode(jsonEncode(_wire([post])));
      final row = Snapshot.decode(jsonEncode(first.toJson())).rows.single;
      expect(row.toJson(), {...post, 'reply': null, 'reason': null});
      expect(row.outgoing, isFalse);
      expect(row.eventId, isNull);
      expect(row.discord!.messageId, _id);
      expect(row.discord!.guild, '9007199254740993');
    }
  });

  test('equal message IDs in different channels remain distinct', () {
    final snapshot = Snapshot.fromJson(
      _wire([
        _post,
        {
          ..._deleted,
          'origin': {
            ..._origin,
            'channel': '2',
            'author_id': null,
            'author_name': null,
          },
          'id': 'discord:$_guild:2:$_id',
        },
      ]),
    );
    expect(snapshot.rows.map((r) => r.text), ['Hello', 'deleted on Discord']);
  });

  test('only unambiguous received General imports bypass endpoint checks', () {
    expect(Snapshot.fromJson(_wire([_post])).rows.single.id, _rowId);
    for (final change in <Map<String, Object?>>[
      {'origin': null},
      {'origin': null, 'author': _endpoint, 'event_id': _event},
      {
        'origin': {..._origin, 'source': 'other'},
      },
      {
        'origin': {..._origin, 'guild': 123},
      },
      {
        'origin': {..._origin, 'channel': '18446744073709551616'},
      },
      {
        'origin': {..._origin, 'author_id': '042'},
      },
      {
        'origin': {..._origin, 'author_id': '43'},
      },
      {'author': _endpoint},
      {'author': localMember},
      {'id': 'discord:23'},
      {'id': 'discord:1:$_channel:$_id'},
      {'id': 'discord:$_guild:2:$_id'},
      {'id': 'discord:$_guild:$_channel:3'},
      {'id': 'discord:$_guild:$_id'},
      {'message_id': '0', 'id': 'discord:0'},
      {'chat': safeChannel.id},
      {'chat': '@sam'},
      {'gap': 'missing'},
      {'event_id': _event},
      {'ts': null},
      {'status': 'sent'},
      {'attempt': 1},
      for (final key in ['peer', 'device', 'history']) {key: true},
      {'reply_event': _event},
      {'reply': 'parent'},
      {
        'file': {'sender': _endpoint, 'id': _event},
      },
      {
        'preview': {
          'url': 'https://example.invalid',
          'title': '',
          'description': '',
        },
      },
      {
        'reactions': {
          '👍': {
            'members': [_endpoint],
            'pending': false,
          },
        },
      },
      {'deleted': true},
      {
        ..._deleted,
        'attachments': [_file],
      },
      {'disputed': null},
      {'edited': 1},
      {
        'attachments': [
          {..._file, 'size': -1},
        ],
      },
      {
        'attachments': [
          {..._file, 'id': 'xyz'},
        ],
      },
    ]) {
      expect(
        () => Snapshot.fromJson(
          _wire([
            {..._post, ...change},
          ]),
        ),
        throwsFormatException,
        reason: '$change',
      );
    }
    expect(
      () => Snapshot.fromJson(_wire([_post])..remove('network_id')),
      throwsFormatException,
    );
    for (final id in [_rowId, 'discord:$_id']) {
      expect(
        () => Snapshot.fromJson(
          _wire([
            _post,
            {..._deleted, 'id': id},
          ]),
        ),
        throwsFormatException,
      );
    }
  });

  test('unusable cursors disable navigation but preserve the snapshot', () {
    for (final history in <Object?>[
      null,
      'bad',
      {'older': 3, 'newer': null},
      {'older': _older},
      {'older': null, 'newer': []},
    ]) {
      final snapshot = Snapshot.fromJson({
        ..._wire([_post]),
        'discord_history': history,
      });
      expect(snapshot.discordHistory, isNull);
      expect(snapshot.rows.single.text, 'Hello');
      expect(snapshot.unprompted.toJson()['discord_history'], history);
    }
  });

  testWidgets(
    'bounded pages reveal the adjacent import inside a long native log',
    (tester) async {
      final wire = Wire(ReferenceMachine())..hold = true;
      final store = await pumpApp(
        tester,
        core: wire,
        size: const Size(1100, 540),
      );
      final native = [
        for (var i = 0; i < 180; i++)
          {
            ..._native.toJson(),
            'id': 'n$i',
            'event_id': i.toRadixString(16).padLeft(64, '0'),
            'text': 'Native $i${i % 3 == 0 ? '\nextra' : ''}',
          },
      ];
      List<Object?> page(int start) => [
        ...native.take(46),
        for (var i = start; i < start + 40; i++) _import(i),
        ...native.skip(46),
      ];
      store.dispatch(_page(page(81), rev: 1, older: _older));
      store.dispatch(const SelectChat(_chat));
      await tester.pumpAndSettle();
      expect(find.text('Native 179').hitTestable(), findsOneWidget);
      expect(find.text('Imported 120'), findsNothing);
      expect(byId('discord-newer:$_chat'), findsNothing);
      expect(byId('discord-latest:$_chat'), findsNothing);
      expect(find.bySemanticsLabel('Older Discord messages'), findsOneWidget);
      await tester.enterText(composer(_chat), 'keep this draft');
      Future<int> request(
        String action,
        String direction, [
        String? cursor,
      ]) async {
        final seq = store.state.nextSeq;
        await tester.tap(byId('$action:$_chat'));
        await tester.pumpAndSettle();
        expect(wire.ops('discord-history').last, {
          'op': 'discord-history',
          'chat': _chat,
          'direction': direction,
          'cursor': ?cursor,
          'seq': seq,
        });
        return seq;
      }

      final first = await request('discord-older', 'older', _older);
      store.dispatch(
        _page(page(41), rev: 2, seq: first, older: 'before 41', newer: _newer),
      );
      await tester.pumpAndSettle();
      expect(find.text('Imported 80').hitTestable(), findsOneWidget);
      expect(store.state.conv(_chat).atEnd, isFalse);
      expect(store.state.conv(_chat).unread, 0);
      final second = await request('discord-older', 'older', 'before 41');
      store.dispatch(_page(page(1), rev: 3, seq: second, newer: 'after 40'));
      await tester.pumpAndSettle();
      expect(find.text('Imported 40').hitTestable(), findsOneWidget);
      expect(byId('discord-older:$_chat'), findsNothing);
      final third = await request('discord-newer', 'newer', 'after 40');
      store.dispatch(
        _page(page(41), rev: 4, seq: third, older: 'before 41', newer: _newer),
      );
      await tester.pumpAndSettle();
      expect(find.text('Imported 41').hitTestable(), findsOneWidget);
      expect(
        store.state.rowsOf(_chat).where((r) => r.discord != null),
        hasLength(40),
      );
      expect(
        store.state
            .rowsOf(_chat)
            .where((r) => r.discord == null)
            .map((r) => r.id),
        native.map((r) => r['id']),
      );
      expect(store.state.conv(_chat).draft, 'keep this draft');
      expect(store.state.conv(_chat).unread, 0);
      native.add(_native.toJson());
      store.dispatch(
        _page(page(41), rev: 5, older: 'before 41', newer: _newer),
      );
      await tester.pumpAndSettle();
      expect(find.text('Imported 41').hitTestable(), findsOneWidget);
      expect(store.state.conv(_chat).unread, 1);
      expect(find.text('1 new message'), findsOneWidget);
      final last = await request('latest', 'latest');
      store.dispatch(_page(page(81), rev: 6, seq: last, older: _older));
      await tester.pumpAndSettle();
      expect(find.text('Native').hitTestable(), findsOneWidget);
      expect(store.state.conv(_chat).atEnd, isTrue);
      expect(store.state.conv(_chat).unread, 0);
      expect(byId('latest:$_chat'), findsNothing);
      expect(byId('discord-latest:$_chat'), findsNothing);
      expect(wire.ops('discord-history'), hasLength(4));
    },
  );

  testWidgets(
    'only active General offers history; a refusal permits a keyboard retry',
    (tester) async {
      final wire = Wire(ReferenceMachine())..hold = true;
      final store = await pumpApp(tester, core: wire);
      store.dispatch(_page([_post], rev: 1, older: _older));
      store.dispatch(SelectChat(safeChannel.id));
      await tester.pumpAndSettle();
      expect(byHint('Older Discord messages'), findsNothing);
      store.dispatch(const SelectChat(_chat));
      await tester.pumpAndSettle();
      const older = 'discord-older:$_chat';
      expect(byHint('Older Discord messages'), findsOneWidget);
      checkReach(tester, older, 'keyboard history access');
      final history = store.state.discordHistory!;
      await tabTo(tester, older);
      await pressKey(tester, LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      final seq = wire.seqs('discord-history').single;
      store.dispatch(_page([_post], rev: 2, older: _older));
      store.dispatch(BrowseDiscord(history, DiscordDirection.older));
      expect(wire.seqs('discord-history'), [seq]);
      store.dispatch(
        _page(
          [_post],
          rev: 3,
          seq: seq,
          older: 'changed',
          error: 'Cursor expired',
        ),
      );
      await tester.pumpAndSettle();
      expect(store.state.lastError, 'Cursor expired');
      store.dispatch(BrowseDiscord(history, DiscordDirection.older));
      expect(wire.seqs('discord-history'), [seq]);
      await tabTo(tester, older);
      await pressKey(tester, LogicalKeyboardKey.enter);
      expect(wire.ops('discord-history').last['cursor'], 'changed');
      store.dispatch(SelectChat(safeChannel.id));
      store.dispatch(
        _page(
          [_import(1)],
          rev: 4,
          newer: _newer,
          seq: wire.seqs('discord-history').last,
        ),
      );
      await tester.pumpAndSettle();
      expect(store.state.activeChat, safeChannel.id);
      expect(store.state.conv(_chat).unread, 0);
      expect(byHint('Newer Discord messages'), findsNothing);
      store.dispatch(const SelectChat(_chat));
      await tester.pumpAndSettle();
      expect(find.text('Imported 1').hitTestable(), findsOneWidget);
      expect(byHint('Latest Discord messages'), findsOneWidget);
      expect(wire.ops('displayed'), isEmpty);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'large touch controls return directly to latest from the overflow menu',
    (tester) async {
      tester.platformDispatcher.textScaleFactorTestValue = 3;
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      final wire = Wire(ReferenceMachine())..hold = true;
      final store = await pumpApp(
        tester,
        core: wire,
        size: const Size(320, 720),
      );
      store.dispatch(_page([_post], rev: 1, newer: _newer));
      store.dispatch(const SelectChat(_chat));
      await tester.pumpAndSettle();
      final latest = await headerAction(tester, _chat, 'discord-latest');
      await tester.ensureVisible(latest);
      await tester.pumpAndSettle();
      expect(find.text('Latest Discord messages'), findsOneWidget);
      await tester.tap(latest);
      await tester.pumpAndSettle();
      final command = wire.ops('discord-history').single;
      expect(command['direction'], 'latest');
      expect(command.containsKey('cursor'), isFalse);
      store.dispatch(
        _page([_import(2)], rev: 2, seq: wire.seqs('discord-history').single),
      );
      await tester.pumpAndSettle();
      expect(find.text('Imported 2').hitTestable(), findsOneWidget);
      expect(byId('discord-latest:$_chat'), findsNothing);
      expect(byHint('Older Discord messages'), findsNothing);
      expect(tester.takeException(), isNull);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.android),
  );

  testWidgets(
    'imports interleave without acquiring native actions or receipts',
    (tester) async {
      final wire = Wire(ReferenceMachine())..hold = true;
      final store = await pumpApp(tester, core: wire);
      store.dispatch(_snapshot([_post]));
      store.dispatch(const SelectChat(_chat));
      await tester.pumpAndSettle();
      expect(wire.ops('displayed'), isEmpty);
      expect(tester.getSize(byId(_msg)).height, lineHeight);
      for (final part in ['[', 'Sam', ']']) {
        final text = tester.widget<Text>(textIn(_msg, part));
        expect(text.style!.color, Look.standard.nickColor('discord:42'));
      }
      expect(find.textContaining(_source), findsNothing);
      expect(_readOnlyLabels(tester), contains('\u2068Sam\u2069 $_source'));
      await tester.tap(textIn(_msg, 'Sam'));
      await tester.pumpAndSettle();
      expect(find.text('\u2068Sam\u2069 $_source'), findsOneWidget);
      await tester.tap(textIn(_msg, 'Hello'));
      await tester.pumpAndSettle();
      expect(byId(ident('actions', _chat, _rowId)), findsNothing);
      final post = store.state.row(_chat, _rowId)!;
      expect(store.state.canReply(post), isFalse);
      expect(store.state.canReact(post), isFalse);
      store.dispatch(const Reply(_chat, _rowId));
      store.dispatch(const ToggleReaction(_chat, _rowId, '👍'));
      store.dispatch(Displayed(post));
      expect(store.state.conv(_chat).quote, isNull);
      expect(wire.ops('react'), isEmpty);
      expect(wire.ops('displayed'), isEmpty);

      store.dispatch(
        _snapshot([
          {..._post, 'message_id': '1', 'id': 'discord:1', 'text': 'Before'},
          _native.toJson(),
          _post,
        ], rev: 2),
      );
      await tester.pumpAndSettle();
      final y = tester.getTopLeft(find.text('Native')).dy;
      expect(tester.getTopLeft(find.text('Before')).dy, lessThan(y));
      expect(tester.getTopLeft(find.text('Hello')).dy, greaterThan(y));
      expect(find.text('<Sam>'), findsOneWidget);
      expect(byHint('\u2068Sam\u2069'), findsOneWidget);
      expect(byHint(_endpoint), findsNothing);
      final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
      await mouse.addPointer(location: tester.getCenter(textIn(_msg, 'Sam')));
      await tester.pumpAndSettle();
      expect(find.text('\u2068Sam\u2069 $_source'), findsOneWidget);
      await mouse.removePointer();
      await tester.pumpAndSettle();
      expect(wire.ops('displayed').single['event_id'], _event);
      await tester.tap(byId(ident('actions', _chat, _native.id)));
      await tester.pumpAndSettle();
      expect(find.text('Reply in General'), findsOneWidget);
      expect(find.bySemanticsLabel('React 👍'), findsOneWidget);
      expect(find.text('Copy author ID'), findsOneWidget);
    },
  );

  testWidgets('imports stay inert beside native posts and deletion clears '
      'even an open attribution tooltip', (tester) async {
    await checkProperty((tc) async {
      final wire = Wire(ReferenceMachine())..hold = true;
      final store = await pumpApp(
        tester,
        core: wire,
        // Even a body of line breaks plus ten files must fit for taps.
        size: const Size(1280, 1280),
        disposeAtEnd: false,
      );
      try {
        String run(int first, int last, int max) => tc.draw(
          text(
            minSize: 1,
            maxSize: max,
            minCodepoint: first,
            maxCodepoint: last,
          ),
        );
        final rtl = run(0x5d0, 0x5ea, 9);
        final symbol = run(0x1f600, 0x1f64f, 1);
        final controls = run(0x2066, 0x2069, 4);
        // Also exercise defensive rendering of hostile snapshot metadata:
        // a conforming bridge filters markup and directional controls.
        final plain = '$rtl-$symbol';
        final (raw, name) = tc.draw(
          sampled([
            (plain, plain),
            (
              '$rtl$controls$symbol',
              '$rtl${'\uFFFD' * controls.length}$symbol',
            ),
            ('<$plain>', 'Unknown'),
            ('www.$plain.invalid', 'Unknown'),
          ]),
        );
        final content = tc.draw(text(minSize: 1, maxSize: 20));
        final body =
            'Imported body $rtl$controls$content\n'
            'https://example.invalid/$symbol lalia:doc/%23general/n <@42>';
        final count = tc.draw(integers(min: 1, max: 10));
        final files = <Map<String, Object?>>[];
        final metadata = <String>[];
        for (var i = 1; i <= count; i++) {
          final suffix = run(0x4e00, 0x9fff, 8);
          final filename = 'secret$i-$rtl-$suffix$symbol.png';
          // Dart integers are signed. The bridge sends decimal strings
          // once JSON numbers could lose precision on the web.
          const boundary = 1 << 53;
          final bytes = tc.draw(booleans())
              ? boundary + tc.draw(integers(min: -2, max: 2))
              : tc.draw(integers(min: 0));
          files.add({
            ..._file,
            'id': '$i',
            'filename': filename,
            'size': bytes < boundary ? bytes : '$bytes',
            'url': 'https://hidden.invalid/$i',
          });
          metadata.add('Attachment: \u2068$filename\u2069 · $bytes B');
        }
        final edited = tc.draw(booleans());
        final disputed = tc.draw(booleans());
        final post = {
          ..._post,
          'origin': {..._origin, 'author_name': raw},
          'text': body,
          'edited': edited,
          'disputed': disputed,
          'attachments': files,
        };
        final native = _native.toJson();
        final first = tc.draw(booleans());
        store.dispatch(_snapshot(first ? [post, native] : [native, post]));
        store.dispatch(const SelectChat(_chat));
        store.dispatch(Reply(_chat, _event));
        await tester.pumpAndSettle();
        final labels = _readOnlyLabels(tester);
        final source = '\u2068$name\u2069 $_source';
        final time = clock(store.state.row(_chat, _rowId)!.ts);
        expect(
          labels,
          unorderedEquals([
            time,
            source,
            body,
            if (edited) 'Edited on Discord',
            if (disputed) 'Disputed Discord import',
            ...metadata,
          ]),
        );
        expect(labels.where((s) => s.startsWith('Attachment:')), metadata);
        expect(find.textContaining('hidden.invalid'), findsNothing);
        final nativeY = tester.getTopLeft(find.text('Native')).dy;
        expect(
          tester.getTopLeft(byId(_msg)).dy,
          first ? lessThan(nativeY) : greaterThan(nativeY),
        );
        expect(byId(ident('actions', _chat, _rowId)), findsNothing);
        expect(byId(ident('actions', _chat, _native.id)), findsOneWidget);
        await tester.tap(textIn(_msg, body));
        await tester.tap(textIn(_msg, metadata.last));
        await tester.tap(textIn(_msg, name));
        await tester.pumpAndSettle();
        expect(find.text(source), findsOneWidget);
        store.dispatch(const Reply(_chat, _rowId));
        store.dispatch(const ToggleReaction(_chat, _rowId, '👍'));
        store.dispatch(Displayed(store.state.row(_chat, _rowId)!));

        // Replace the row without dismissing the overlay first.
        store.dispatch(
          _snapshot(first ? [_deleted, native] : [native, _deleted], rev: 2),
        );
        await tester.pumpAndSettle();
        final spoken = _readOnlyLabels(tester);
        expect(
          spoken,
          unorderedEquals([
            time,
            'deleted on Discord',
            '\u2068Unknown\u2069 $_source',
          ]),
        );
        if (name != 'Unknown') expect(textIn(_msg, name), findsNothing);
        for (final stale in [
          'Imported body',
          'secret',
          'Attachment:',
          'Edited on Discord',
          'Disputed Discord import',
          if (name != 'Unknown') source,
        ]) {
          expect(find.textContaining(stale), findsNothing);
        }
        expect(store.state.conv(_chat).quote, _event);
        expect(wire.sent.map((c) => c['op']), ['snapshot', 'displayed']);
        expect(wire.ops('displayed').single['event_id'], _event);
      } finally {
        await tester.pumpWidget(const SizedBox());
        await store.close();
        await wire.close();
      }
    }, testCases: 40);
  });

  testWidgets(
    'wheel extends a drag through 1000 mixed rows and profile loss clears it',
    (t) async {
      final wire = Wire(ReferenceMachine())..hold = true;
      final store = await pumpApp(t, core: wire);
      const samples = [
        'a',
        '👩🏾‍💻',
        '🐈',
        'https://example.org/',
        'one\ntwo',
      ];
      final bodies = [
        for (var i = 1; i <= 1000; i++) '$i ${samples[i % samples.length]}',
      ];
      final rows = [
        for (var i = 0; i < bodies.length; i++)
          {..._import(i + 1), 'text': bodies[i]},
      ];
      store.dispatch(_snapshot(rows));
      store.dispatch(const SelectChat(_chat));
      await t.pumpAndSettle();
      String? primary;
      t.binding.defaultBinaryMessenger.setMockMethodCallHandler(desktopPaths, (
        call,
      ) async {
        expect(call.method, primary == null ? 'setPrimary' : 'clearPrimary');
        primary = call.arguments;
        return null;
      });
      final end = t.getCenter(find.text(bodies.last));
      final gesture = await t.startGesture(end, kind: PointerDeviceKind.mouse);
      final point = t.getTopLeft(find.text(bodies[bodies.length - 2]));
      await gesture.moveTo(point);
      await t.sendEventToBinding(
        PointerScrollEvent(
          position: point,
          scrollDelta: const Offset(0, -100000),
        ),
      );
      await t.pumpAndSettle();
      expect(find.text(bodies.first), findsOneWidget);
      expect(find.text(bodies.last), findsNothing);
      await gesture.moveTo(t.getCenter(find.text(bodies.first)));
      await gesture.up();
      final time = clock(1700000000000);
      expect(
        primary,
        bodies
            .map((body) => '$time [Sam] ${body.replaceAll('\n', ' ')}')
            .join('\n'),
      );
      store.dispatch(
        CoreSnapshot(
          Snapshot.fromJson({..._wire(rows, rev: 2), 'network_id': 'f' * 64}),
        ),
      );
      await t.pumpAndSettle();
      expect(store.state.coreStopped, isNotNull);
      expect(primary, isNull);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'a zone notice keeps the selected rows, bottom line and focused draft',
    (t) async {
      final wire = Wire(ReferenceMachine())..hold = true;
      var zone = 0;
      final midnight = DateTime.utc(2026, 12, 15).millisecondsSinceEpoch;
      final store = await pumpApp(
        t,
        core: wire,
        calendarOffset: (_) => zone,
        wallClock: () => midnight + 5 * Duration.millisecondsPerDay,
      );
      store.dispatch(
        _snapshot([
          {..._post, 'ts': midnight - 1},
          {..._native.toJson(), 'ts': midnight},
        ]),
      );
      store.dispatch(const SelectChat(_chat));
      await t.pumpAndSettle();
      final input = t.widget<TextField>(composer(_chat));
      const draft = TextEditingValue(
        text: 'to ni',
        selection: TextSelection.collapsed(offset: 5),
      );
      t.testTextInput.updateEditingValue(draft);
      await t.pumpAndSettle();
      final copies = <String>[];
      final messenger = t.binding.defaultBinaryMessenger;
      messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
        if (call.method == 'Clipboard.setData') {
          copies.add(call.arguments['text']);
        }
        return null;
      });
      messenger.setMockMethodCallHandler(desktopPaths, (call) async {
        fail('Unexpected path request: ${call.method}');
      });
      final modifier = defaultTargetPlatform == TargetPlatform.macOS
          ? LogicalKeyboardKey.metaLeft
          : LogicalKeyboardKey.controlLeft;
      Future<void> copy({bool taken = true}) async {
        await t.sendKeyDownEvent(modifier);
        expect(await t.sendKeyDownEvent(LogicalKeyboardKey.keyC), taken);
        await t.sendKeyUpEvent(LogicalKeyboardKey.keyC);
        await t.sendKeyUpEvent(modifier);
        await t.pump();
      }

      const monday = 'Monday, 14 December 2026';
      const tuesday = 'Tuesday, 15 December 2026';
      const utc = '23:59 [Sam] Hello\n-- $tuesday --\n00:00 <Sam> Native';
      const east = '00:59 [Sam] Hello\n01:00 <Sam> Native';
      final last = find.text('Native');
      final bottom = t.getBottomLeft(last).dy;
      final drag = await t.startGesture(
        t.getCenter(last),
        kind: PointerDeviceKind.mouse,
      );
      await drag.moveTo(t.getCenter(find.text('Hello')));
      await drag.up();
      await drag.removePointer();
      await t.pump();
      await copy();
      expect(copies, [utc]);

      Future<void> change(int offset, TextEditingValue value) async {
        zone = offset;
        await signalZone(t);
        await t.pumpAndSettle();
        expect(find.text(monday), zone == 0 ? findsOneWidget : findsNothing);
        expect(find.text(tuesday), findsOneWidget);
        expect(find.text(zone == 0 ? '23:59' : '00:59'), findsOneWidget);
        expect(find.text(zone == 0 ? '00:00' : '01:00'), findsOneWidget);
        expect(t.getBottomLeft(last).dy, closeTo(bottom, 0.1));
        expect(input.focusNode!.hasPrimaryFocus, isTrue);
        expect(input.controller!.value, value);
      }

      await change(Duration.millisecondsPerHour, draft);
      expect(copies, [utc]);
      await copy();
      expect(copies, [utc, east]);
      final preview = draft.copyWith(
        composing: const TextRange(start: 3, end: 5),
      );
      t.testTextInput.updateEditingValue(preview);
      await change(0, preview);
      await copy(taken: false);
      expect(copies, [utc, east]);
      t.testTextInput.updateEditingValue(draft);
      await copy();
      expect(copies, [utc, east, utc]);
      expect(wire.ops('submit'), isEmpty);
    },
    variant: zonePlatforms,
  );

  testWidgets(
    'midnight dividers follow prepends and the live zone without shifting a drag',
    (t) async {
      final wire = Wire(ReferenceMachine())..hold = true;
      var zone = 0;
      final store = await pumpApp(t, core: wire, calendarOffset: (_) => zone);
      final midnight = DateTime.utc(2026, 12, 15).millisecondsSinceEpoch;
      const monday = 'Monday, 14 December 2026';
      const tuesday = 'Tuesday, 15 December 2026';
      void push(int rev) {
        store.dispatch(
          _snapshot([
            if (rev > 1) {..._import(1), 'ts': midnight - 60000},
            {..._post, 'ts': midnight - 1},
            {..._native.toJson(), 'ts': midnight},
            if (rev > 2) {..._import(2), 'ts': midnight - 1000},
          ], rev: rev),
        );
      }

      push(1);
      store.dispatch(const SelectChat(_chat));
      await t.pumpAndSettle();
      final messenger = t.binding.defaultBinaryMessenger;
      String? primary;
      messenger.setMockMethodCallHandler(desktopPaths, (call) async {
        primary = call.arguments;
        return null;
      });
      String? copied;
      messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
        if (call.method == 'Clipboard.setData') copied = call.arguments['text'];
        return null;
      });
      expect(find.text(monday), findsOneWidget);
      expect(find.text(tuesday), findsOneWidget);
      final before = find.text('Hello');
      final after = find.text('Native');
      final divider = find.text(tuesday);
      expect(
        t.getCenter(divider).dx,
        closeTo(t.getCenter(byId('msg:$_chat:${_native.id}')).dx, 1),
      );
      expect(t.getTopLeft(divider).dy, greaterThan(t.getBottomLeft(before).dy));
      expect(t.getBottomLeft(divider).dy, lessThan(t.getTopLeft(after).dy));
      final empty = await t.startGesture(
        t.getCenter(divider),
        kind: PointerDeviceKind.mouse,
      );
      await empty.moveTo(t.getCenter(before));
      await empty.up();
      await empty.removePointer();
      await t.pump();
      expect(primary, isNull);
      for (final (from, expected) in [
        (before, '23:59 [Sam] Hello'),
        (after, '00:00 <Sam> Native'),
      ]) {
        final source = from == before
            ? byId(_msg)
            : byId('msg:$_chat:${_native.id}');
        final edge = t.getRect(source).centerRight - const Offset(45, 0);
        final gesture = await t.startGesture(
          edge,
          kind: PointerDeviceKind.mouse,
        );
        await gesture.moveTo(t.getCenter(divider));
        await gesture.up();
        await gesture.removePointer();
        await t.pump();
        expect(primary, expected);
      }
      final g = await t.startGesture(
        t.getCenter(after),
        kind: PointerDeviceKind.mouse,
      );
      await g.moveTo(t.getCenter(before));
      push(2);
      await t.pumpAndSettle();
      expect(find.text(monday), findsOneWidget);
      expect(
        t.getBottomLeft(find.text(monday)).dy,
        lessThan(t.getTopLeft(find.text('Imported 1')).dy),
      );
      await g.moveTo(t.getCenter(before));
      await g.up();
      await t.pump();
      const expected = '23:59 [Sam] Hello\n-- $tuesday --\n00:00 <Sam> Native';
      expect(primary, expected);
      push(3);
      await t.pumpAndSettle();
      expect(find.text(monday), findsNWidgets(2));
      Future<void> copy() async {
        await t.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
        await t.sendKeyEvent(LogicalKeyboardKey.keyC);
        await t.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
        await t.pump();
      }

      await copy();
      expect(copied, expected);
      zone = Duration.millisecondsPerHour;
      await signalZone(t);
      await t.pumpAndSettle();
      expect(find.text(monday), findsNothing);
      expect(find.text(tuesday), findsOneWidget);
      expect(primary, '00:59 [Sam] Hello\n01:00 <Sam> Native');
      expect(copied, expected);
      await copy();
      expect(copied, '00:59 [Sam] Hello\n01:00 <Sam> Native');
      // Starting outside the body selects a whole attributed row.
      final row = t.getRect(byId('msg:$_chat:${_native.id}'));
      final single = await t.startGesture(
        row.centerRight - const Offset(45, 0),
        kind: PointerDeviceKind.mouse,
      );
      await single.moveTo(t.getCenter(after));
      await single.up();
      await single.removePointer();
      await t.pump();
      expect(primary, '01:00 <Sam> Native');
      zone = 0;
      await signalZone(t);
      await t.pumpAndSettle();
      expect(primary, '00:00 <Sam> Native');
      expect(copied, '00:59 [Sam] Hello\n01:00 <Sam> Native');
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'a drag survives prepended history but a native edit releases PRIMARY',
    (t) async {
      final wire = Wire(ReferenceMachine())..hold = true;
      final store = await pumpApp(t, core: wire);
      final native = _native.toJson();
      void push(int rev, {bool edited = false}) {
        store.dispatch(
          _snapshot([
            for (var i = rev; i > 1; i--) _import(i),
            {..._post, 'text': 'Hello `literal`'},
            {...native, if (edited) 'text': 'Changed'},
          ], rev: rev),
        );
      }

      push(1);
      store.dispatch(const SelectChat(_chat));
      await t.pumpAndSettle();
      String? primary;
      t.binding.defaultBinaryMessenger.setMockMethodCallHandler(desktopPaths, (
        call,
      ) async {
        expect(call.method, primary == null ? 'setPrimary' : 'clearPrimary');
        primary = call.arguments;
        return null;
      });
      String? copied;
      t.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async {
          if (call.method == 'Clipboard.setData') {
            copied = call.arguments['text'];
          }
          return null;
        },
      );
      final g = await t.startGesture(
        t.getCenter(find.text('Native')),
        kind: PointerDeviceKind.mouse,
      );
      await g.moveTo(t.getCenter(byId(_msg)));
      push(2);
      await t.pumpAndSettle();
      await g.moveTo(t.getCenter(byId(_msg)));
      await g.up();
      final expected =
          '${clock(1700000000000)} [Sam] Hello `literal`\n<Sam> Native';
      expect(primary, expected);
      push(3);
      await t.pumpAndSettle();
      await t.tap(
        find.text('Native'),
        kind: PointerDeviceKind.mouse,
        buttons: kSecondaryButton,
      );
      await t.pumpAndSettle();
      await t.tap(find.text('Copy'));
      await t.pumpAndSettle();
      expect(copied, expected);
      expect(primary, expected);
      await t.sendKeyEvent(LogicalKeyboardKey.arrowLeft);
      push(4);
      await t.pumpAndSettle();
      expect(primary, expected);
      push(5, edited: true);
      await t.pumpAndSettle();
      expect(primary, isNull);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'transcript distinguishes an edited import and drops a deleted selection',
    (t) async {
      final wire = Wire(ReferenceMachine())..hold = true;
      final store = await pumpApp(t, core: wire);
      final native = _native.toJson();
      store.dispatch(
        _snapshot([
          {
            ..._post,
            'edited': true,
            'attachments': [
              {..._file, 'url': 'https://hidden.invalid'},
            ],
          },
          native,
        ]),
      );
      store.dispatch(const SelectChat(_chat));
      await t.pumpAndSettle();
      final copies = <String>[];
      String? primary;
      t.binding.defaultBinaryMessenger.setMockMethodCallHandler(desktopPaths, (
        call,
      ) async {
        if (call.method == 'setPrimary') {
          primary = call.arguments;
        } else {
          expect(call.method, 'clearPrimary');
          primary = null;
        }
        return null;
      });
      t.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async {
          if (call.method == 'Clipboard.setData') {
            copies.add(call.arguments['text']);
          }
          return null;
        },
      );
      final g = await t.startGesture(
        t.getCenter(byId(_msg)),
        kind: PointerDeviceKind.mouse,
      );
      await g.moveTo(t.getCenter(find.text('Native')));
      await g.up();
      expect(copies, isEmpty);
      expect(primary, contains('cat.png'));
      Future<void> copy() async {
        await t.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
        await t.sendKeyEvent(LogicalKeyboardKey.keyC);
        await t.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
        await t.pump();
      }

      await copy();
      expect(
        copies.single,
        '${clock(1700000000000)} [Sam] Edited on Discord Hello cat.png\n<Sam> Native',
      );
      store.dispatch(_snapshot([_deleted, native], rev: 2));
      await t.pumpAndSettle();
      await copy();
      expect(copies, hasLength(1));
      expect(primary, isNull);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets('plain text and metadata disappear on deletion, even in speech', (
    tester,
  ) async {
    final wire = Wire(ReferenceMachine())..hold = true;
    final store = await pumpApp(tester, core: wire);
    const body = 'https://example.invalid/ lalia:doc/%23general/n';
    const metadata = 'Attachment: \u2068cat.png\u2069 · 314 B';
    store.dispatch(
      _snapshot([
        {
          ..._post,
          'text': '$body\r\n\n',
          'disputed': true,
          'edited': true,
          'attachments': [
            {..._file, 'url': 'https://example.invalid/secret'},
          ],
        },
      ]),
    );
    store.dispatch(const SelectChat(_chat));
    await tester.pumpAndSettle();
    for (final text in [
      body,
      metadata,
      'Edited on Discord',
      'Disputed Discord import',
    ]) {
      expect(textIn(_msg, text), findsOneWidget);
      expect(_readOnlyLabels(tester), contains(text));
    }
    expect(find.textContaining('Disputed order'), findsNothing);
    expect(find.textContaining('secret'), findsNothing);
    expect(find.textContaining('image/png'), findsNothing);
    await tester.tap(find.text(body));
    await tester.tap(find.text(metadata));
    await tester.pumpAndSettle();
    expect(wire.sent.map((c) => c['op']), ['snapshot']);

    store.dispatch(_snapshot([_deleted], rev: 2));
    await tester.pumpAndSettle();
    expect(textIn(_msg, 'deleted on Discord'), findsOneWidget);
    expect(textIn(_msg, 'Unknown'), findsOneWidget);
    final labels = _readOnlyLabels(tester);
    expect(labels, contains('\u2068Unknown\u2069 $_source'));
    expect(labels, contains('deleted on Discord'));
    for (final stale in [body, metadata, 'Edited', 'Sam', 'Disputed']) {
      expect(find.textContaining(stale), findsNothing);
      expect(labels.join(), isNot(contains(stale)));
    }
    expect(wire.ops('displayed'), isEmpty);
  });

  testWidgets('a hostile name cannot truncate or reorder bridge attribution', (
    tester,
  ) async {
    tester.platformDispatcher.textScaleFactorTestValue = 2.5;
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    final store = await pumpApp(
      tester,
      core: Wire(ReferenceMachine())..hold = true,
      size: const Size(320, 960),
    );
    final prefix = 'שלום\u2069\u202e\n${'a' * 16}';
    final name = '${prefix}e\u0301${'b' * 140}';
    store.dispatch(
      _snapshot([
        {
          ..._post,
          'origin': {..._origin, 'author_name': name},
          'text': '',
          'attachments': [
            {..._file, 'filename': 'א\u2069\u202e.png'},
          ],
        },
      ]),
    );
    store.dispatch(const SelectChat(_chat));
    await tester.pumpAndSettle();
    final visible = 'שלום\uFFFD\uFFFD\uFFFD${'a' * 16}';
    expect(textIn(_msg, '$visible…'), findsOneWidget);
    final left = textIn(_msg, '[').hitTestable();
    final right = textIn(_msg, ']').hitTestable();
    final nameBox = tester.getRect(textIn(_msg, '$visible…'));
    expect(tester.getTopRight(left), nameBox.topLeft);
    expect(tester.getTopLeft(right), nameBox.topRight);
    final labels = _readOnlyLabels(tester);
    expect(
      labels,
      contains('\u2068${visible}e\u0301${'b' * 55}…\u2069 $_source'),
    );
    expect(
      labels,
      contains('Attachment: \u2068א\uFFFD\uFFFD.png\u2069 · 314 B'),
    );
    expect(tester.takeException(), isNull);
  });

  testWidgets('metadata cannot impersonate a member, link or file offer', (
    tester,
  ) async {
    final wire = Wire(ReferenceMachine())..hold = true;
    final store = await pumpApp(tester, core: wire);
    for (final (index, name) in [
      '<Sam>',
      '\u2800\u200b',
      'www.example.invalid',
    ].indexed) {
      store.dispatch(
        _snapshot([
          {
            ..._post,
            'origin': {..._origin, 'author_name': name},
            'text': '',
            'attachments': [
              {
                ..._file,
                'filename': 'https://example.invalid',
                'size': 9007199254740992,
              },
              {..._file, 'id': '92', 'size': _id},
            ],
          },
        ], rev: index + 1),
      );
      store.dispatch(const SelectChat(_chat));
      await tester.pumpAndSettle();
      final labels = _readOnlyLabels(tester);
      expect(labels, contains('\u2068Unknown\u2069 $_source'));
      expect(labels, contains('Attachment: \u2068unnamed\u2069'));
      expect(labels, contains('Attachment: \u2068cat.png\u2069 · $_id B'));
      expect(find.textContaining('example.invalid'), findsNothing);
      expect(textIn(_msg, name), findsNothing);
    }
    expect(wire.ops('displayed'), isEmpty);
  });
}
