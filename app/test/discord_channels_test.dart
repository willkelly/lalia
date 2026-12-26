import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/protocol.dart';

const _guild = '9007199254740993';
const _channel = '18446744073709551615';
const _chat = '#discord-$_guild-$_channel';
const _other = '#discord-$_guild-2';
const _token = '000000000000000a0020000000000001ffffffffffffffff';
const _window = {'count': 101, 'older': _token, 'newer': null, 'loaded': true};
const _hidden = {'count': 7, 'older': null, 'newer': null, 'loaded': false};

Map<String, Object?> _entry(String id) => {
  'id': id,
  'name': '#discord-${id.split('-').last}',
  'kind': 'channel',
  'encrypted': true,
};

Map<String, Object?> _post(int id, {String channel = _channel}) => {
  'chat': '#discord-$_guild-$channel',
  'id': 'discord:$_guild:$channel:$id',
  'author': 'discord:9',
  'text': 'Post $id',
  'ts': 1700000000000,
  'status': 'received',
  'attempt': 0,
  'peer': false,
  'device': false,
  'history': false,
  'reactions': <String, Object?>{},
  'origin': {
    'source': 'discord',
    'guild': _guild,
    'channel': channel,
    'author_id': '9',
  },
  'message_id': '$id',
  'edited': false,
  'deleted': false,
  'disputed': false,
  'attachments': <Object?>[],
};

Map<String, Object?> _wire({
  Map<String, Object?> channels = const {_chat: _window},
  List<Object?> rows = const [],
}) => {
  'rev': 1,
  'online': true,
  'network_id': 'a' * 64,
  'local_endpoint': 'b' * 64,
  'routes': <String, Object?>{},
  'discord_channels': channels,
  'chats': [generalChannel.toJson(), ...channels.keys.map(_entry)],
  'rows': rows,
};

void main() {
  test(
    'missing Discord revisions cannot display stale details or a deletion',
    () {
      final gap = {
        ..._post(10),
        'discord_gap': true,
        'author': 'discord:unknown',
        'origin': {'source': 'discord', 'guild': _guild, 'channel': _channel},
        'text': 'Discord message unavailable',
      };
      final snapshot = Snapshot.fromJson(_wire(rows: [gap]));
      final copy = Snapshot.decode(jsonEncode(snapshot.unprompted));
      final imported = copy.rows.single.discord!;
      expect(imported.unavailable, isTrue);
      expect(imported.deleted, isFalse);
      expect(imported.authorId, isNull);
      final damaged = {
        ...gap,
        'discord_gap': false,
        'discord_damaged': true,
        'text': 'This message is damaged on this device',
      };
      final damagedView = Snapshot.fromJson(_wire(rows: [damaged, _post(11)]));
      final rows = Snapshot.decode(jsonEncode(damagedView.unprompted)).rows;
      expect(rows.first.discord!.damaged, isTrue);
      expect(rows.first.discord!.unavailable, isFalse);
      expect(rows.first.text, 'This message is damaged on this device');
      expect(rows.last.text, 'Post 11');
      expect(
        () => Snapshot.fromJson(
          _wire(
            rows: [
              {...damaged, 'discord_gap': true},
            ],
          ),
        ),
        throwsFormatException,
      );
      for (final change in [
        {'text': 'older body'},
        {'deleted': true, 'text': 'deleted on Discord'},
        {'edited': true},
        {'disputed': true},
        {'author': 'discord:9', 'origin': _post(10)['origin']},
        {
          'attachments': [
            {'id': '3', 'filename': 'stale', 'size': 4},
          ],
        },
      ]) {
        for (final row in [gap, damaged]) {
          expect(
            () => Snapshot.fromJson(
              _wire(
                rows: [
                  {...row, ...change},
                ],
              ),
            ),
            throwsFormatException,
          );
        }
      }
    },
  );

  test('opt in with zero to 32 visible chats and page one source', () {
    final visible = [for (var i = 1; i <= 32; i++) '#discord-1-$i'];
    for (final ids in [<String>[], visible]) {
      expect(Command.discordChannels(ids).toJson(5), {
        'op': 'snapshot',
        'discord_channels': ids,
        'seq': 5,
      });
    }
    expect(
      () => Command.discordChannels([...visible, _chat]),
      throwsRangeError,
    );
    expect(
      Command.discordHistory(
        DiscordDirection.older,
        _token,
        chat: _chat,
      ).toJson(),
      {
        'op': 'discord-history',
        'chat': _chat,
        'direction': 'older',
        'cursor': _token,
      },
    );
    expect(Command.discordHistory(DiscordDirection.latest, null).toJson(), {
      'op': 'discord-history',
      'chat': '#general',
      'direction': 'latest',
    });
  });

  test('empty network directory opts in; paired fields stay opaque', () {
    final wire = _wire(channels: {});
    final empty = Snapshot.fromJson(wire);
    expect(empty.discordChannels, isEmpty);
    expect(empty.unprompted.toJson()['discord_channels'], isEmpty);
    expect(
      Snapshot.fromJson(wire..remove('discord_channels')).discordChannels,
      isNull,
    );

    final paired = Snapshot.fromJson({
      ..._wire()..remove('network_id'),
      'remote_endpoint': 'c' * 64,
      'rows': [
        const Row(
          chat: _chat,
          id: 'x',
          author: 'Sam',
          text: 'Hi',
          status: 'received',
        ).toJson(),
      ],
    });
    expect(paired.discordChannels, isNull);
    expect(paired.unprompted.toJson()['discord_channels'], {_chat: _window});
  });

  test(
    'labels, precise source-bound windows and extensions survive copies',
    () {
      final channels = {
        _chat: {..._window, 'future': 'hint'},
        _other: _hidden,
      };
      final wire = {
        ..._wire(channels: channels, rows: [_post(10)]),
        'chats': [
          generalChannel.toJson(),
          {..._entry(_chat), 'name': 'Future label'},
          _entry(_other),
        ],
        'future': [1, 2],
      };
      final copy = Snapshot.decode(jsonEncode(wire)).unprompted;
      expect(copy.discordChannels?[_chat]?.older, _token);
      expect(copy.toJson()['discord_channels'], channels);
      expect(copy.toJson()['future'], [1, 2]);
      final snapshot = Snapshot.decode(jsonEncode(copy));
      expect(snapshot.discordChannels, {
        _chat: (count: 101, older: _token, newer: null, loaded: true),
        _other: (count: 7, older: null, newer: null, loaded: false),
      });
      expect(snapshot.discordHistory, isNull);
      expect(snapshot.chats[1].name, 'Future label');
      expect(snapshot.rows.single.chat, _chat);
      expect(snapshot.rows.single.discord!.channel, _channel);
    },
  );

  test('only canonical source IDs with matching encrypted chats', () {
    for (final id in [
      '#general',
      '#discord-1',
      '#discord-01-2',
      '#discord-1-0',
      '#discord-1-18446744073709551616',
      '#discord-1-2-3',
    ]) {
      expect(() => Command.discordChannels([id]), throwsFormatException);
      expect(
        () => Snapshot.fromJson(_wire(channels: {id: _hidden})),
        throwsFormatException,
        reason: id,
      );
    }
    for (final entries in [
      [],
      [_entry(_other)],
      [_entry(_chat), _entry(_other)],
      [
        {..._entry(_chat), 'kind': 'dm'},
      ],
      [
        {..._entry(_chat), 'encrypted': false},
      ],
      [_entry(_chat)..remove('encrypted')],
    ]) {
      expect(
        () => Snapshot.fromJson({..._wire(), 'chats': entries}),
        throwsFormatException,
      );
    }
  });

  test('malformed directories, windows and foreign cursors fail closed', () {
    for (final channels in <Object?>[
      null,
      [],
      for (final window in <Object?>[
        null,
        {..._window, 'count': -1},
        {..._window, 'count': '2'},
        {..._window, 'loaded': 1},
        {..._window}..remove('older'),
        {..._window}..remove('newer'),
        {..._window, 'older': _token.toUpperCase()},
        {..._window, 'older': _token.substring(1)},
        {..._window, 'older': _token.replaceRange(0, 16, '0' * 16)},
        {..._window, 'older': _token.replaceRange(31, 32, '0')},
        {..._window, 'newer': _token.replaceRange(47, 48, 'e')},
      ])
        {_chat: window},
    ]) {
      expect(
        () => Snapshot.fromJson({..._wire(), 'discord_channels': channels}),
        throwsFormatException,
        reason: '$channels',
      );
    }
  });

  test('only verified imports in their own loaded source are accepted', () {
    final post = _post(10);
    final aggregate = {...post, 'chat': '#general'};
    final native = Row(
      chat: _chat,
      id: 'x',
      author: 'a' * 64,
      text: 'Hi',
      status: 'received',
    );
    for (final row in [
      aggregate,
      native.toJson(),
      {...post, 'id': 'discord:10'},
      {...post, 'id': 'discord:$_guild:2:10'},
      {...post, 'message_id': '11'},
      {..._post(10, channel: '2'), 'chat': _chat},
      {...post, 'reply': 'x'},
      {...post, 'event_id': 'c' * 64},
      {...post, 'peer': true},
      {...post, 'origin': null},
      _post(10, channel: '2'),
    ]) {
      expect(
        () => Snapshot.fromJson(_wire(rows: [row])),
        throwsFormatException,
        reason: '$row',
      );
    }
    expect(
      () => Snapshot.fromJson(_wire(rows: [post, aggregate])),
      throwsFormatException,
    );
    expect(
      () => Snapshot.fromJson(_wire(rows: [post], channels: {_chat: _hidden})),
      throwsFormatException,
    );
    expect(
      () => Snapshot.fromJson(_wire(rows: [post])..remove('discord_channels')),
      throwsFormatException,
    );
  });

  test('only loaded sources count toward the visibility limit', () {
    final channels = {for (var i = 1; i <= 33; i++) '#discord-1-$i': _hidden};
    expect(
      Snapshot.fromJson(_wire(channels: channels)).discordChannels,
      hasLength(33),
    );
    final loaded = channels.map(
      (id, w) => MapEntry(id, {...w, 'loaded': true}),
    );
    expect(
      () => Snapshot.fromJson(_wire(channels: loaded)),
      throwsFormatException,
    );
  });

  test('row bounds apply per source', () {
    final channels = {
      _chat: _window,
      _other: {..._hidden, 'loaded': true},
    };
    final page = _wire(
      channels: channels,
      rows: [
        for (var i = 10; i < 110; i++) _post(i),
        _post(10, channel: '2'),
      ],
    );
    expect(Snapshot.fromJson(page).rows, hasLength(101));
    expect(
      () => Snapshot.fromJson({
        ...page,
        'rows': [...page['rows']! as List, _post(110)],
      }),
      throwsFormatException,
    );
    expect(
      () => Snapshot.fromJson(
        _wire(
          channels: {
            _chat: {..._window, 'count': 1},
          },
          rows: [_post(10), _post(11)],
        ),
      ),
      throwsFormatException,
    );
  });
}
