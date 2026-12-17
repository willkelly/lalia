import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/protocol.dart';

final _key = '0123456789abcdef' * 4;
final _id = '#native-$_key';
final _chat = Chat(
  id: _id,
  name: '#Book club (01234567)',
  kind: 'channel',
  encrypted: true,
).toJson();
final _post = Row(
  chat: _id,
  id: 'post',
  author: 'c' * 64,
  eventId: 'd' * 64,
  text: 'Next chapter?',
  status: 'received',
).toJson();
final _network = Snapshot(
  rev: 1,
  online: false,
  localEndpoint: 'a' * 64,
  networkId: 'b' * 64,
  chats: const [generalChannel, safeChannel],
  rows: const [],
).toJson();
final _directory = {
  ..._network,
  'native_channels': true,
  'chats': [generalChannel.toJson(), safeChannel.toJson(), _chat],
};

void main() {
  test('only a writable network can confirm a name change by sequence', () {
    expect(Snapshot.fromJson(_network).canSetSelfName, isFalse);
    final answer = {
      ..._network,
      'can_set_self_name': true,
      'self_name_set': 'Sam Lee',
      'seq': 3,
    };
    final ok = Snapshot.fromJson(answer);
    expect(ok.canSetSelfName, isTrue);
    expect(ok.selfNameSet, 'Sam Lee');
    expect(ok.unprompted.selfNameSet, isNull);
    for (final invalid in [
      {...answer}..remove('seq'),
      {...answer}..remove('can_set_self_name'),
      {...answer, 'can_set_self_name': false},
      {...answer, 'can_set_self_name': 1},
      {...answer, 'error': 'refused'},
      {...answer, 'network_read_only': 'paused'},
      {...answer, 'self_name_set': 'Sam\nLee'},
      {...answer, 'self_name_set': 'é' * 65},
    ]) {
      expect(() => Snapshot.fromJson(invalid), throwsFormatException);
    }
  });

  test('the network advertises creation even with no native channels', () {
    final old = Snapshot.fromJson(_network);
    expect(old.nativeChannels, isFalse);
    expect(old.toJson(), isNot(contains('native_channels')));
    final empty = Snapshot.fromJson({..._network, 'native_channels': true});
    expect(empty.nativeChannels, isTrue);
    expect(empty.createdChannel, isNull);
    expect(empty.toJson()['native_channels'], isTrue);
    for (final invalid in [1, 'true', null]) {
      expect(
        () => Snapshot.fromJson({..._network, 'native_channels': invalid}),
        throwsFormatException,
      );
    }
    final paused = {
      ..._directory,
      'native_channels': false,
      'rows': [_post],
    };
    final saved = Snapshot.fromJson(paused);
    expect(saved.nativeChannels, isFalse);
    expect(saved.rows.single.chat, _id);
    expect(
      () => Snapshot.fromJson({...paused, 'created_channel': _id}),
      throwsFormatException,
    );
    expect(
      () => Snapshot.fromJson({
        ..._network,
        'chats': [_chat],
      }),
      throwsFormatException,
    );
  });

  test('creation uses a client ID and returns a listed chat ID', () {
    expect(Command.createChannel('op-1', 'Book club').toJson(), {
      'op': 'create_channel',
      'id': 'op-1',
      'name': 'Book club',
    });
    final wire = {
      ..._directory,
      'seq': 3,
      'created_channel': _id,
      'rows': [_post],
    };
    final snapshot = Snapshot.decode(jsonEncode(wire));
    expect(snapshot.nativeChannels, isTrue);
    expect(snapshot.createdChannel, _id);
    expect(snapshot.rows.single.chat, _id);
    expect(snapshot.toJson(), wire);
    expect(snapshot.unprompted.createdChannel, isNull);
    expect(snapshot.unprompted.nativeChannels, isTrue);
    for (final bad in [42, generalChannel.id, '#native-${'e' * 64}']) {
      expect(
        () => Snapshot.fromJson({...wire, 'created_channel': bad}),
        throwsFormatException,
      );
    }
    expect(
      () => Snapshot.fromJson({...wire, 'error': 'refused'}),
      throwsFormatException,
    );
  });

  test('only canonical IDs identify encrypted native channels', () {
    expect(isNativeChannel(_id), isTrue);
    expect(isNativeChannel(_key), isFalse);
    expect(isNativeChannel(generalChannel.id), isFalse);
    void reject(Map<String, Object?> changes) {
      expect(
        () => Snapshot.fromJson({
          ..._directory,
          'chats': [
            {..._chat, ...changes},
          ],
        }),
        throwsFormatException,
      );
    }

    for (final bad in [
      _id.substring(0, _id.length - 1),
      '${_id}0',
      '#native-${_key.toUpperCase()}',
      '#native-${'z' * 64}',
    ]) {
      expect(isNativeChannel(bad), isFalse);
      reject({'id': bad});
    }
    reject({'kind': 'dm'});
    reject({'encrypted': false});
    reject({'encrypted': null});
    reject({'name': 'Book club'});
    reject({'name': '#'});
    reject({'name': '#room\u2069'});
    reject({'name': '#room\nname'});
    reject({'name': '#${'é' * 65}'});
    reject({'name': '#${'é' * 64} (ffffffff)'});
    final longest = '#${'é' * 64} ($_key)';
    final qualified = Snapshot.fromJson({
      ..._directory,
      'chats': [
        {..._chat, 'name': longest},
      ],
    });
    expect(qualified.chats.single.name, longest);
  });

  test('native rows allow only text or a matching file', () {
    final file = {'sender': _post['author'], 'id': _post['event_id']};
    final view = Snapshot.fromJson({
      ..._directory,
      'rows': [
        {..._post, 'file': file},
      ],
    });
    expect(view.rows.single.file?.toJson(), file);
    expect(view.fileOf(view.rows.single), isNull);
    for (final changes in <Map<String, Object?>>[
      {'chat': '#native-${'e' * 64}'},
      {'chat': '#native-short'},
      {'reply': 'parent'},
      {'reply_event': 'e' * 64},
      {'reply_unavailable': true},
      {
        'quoted': {'author': localMember, 'text': 'old'},
      },
      {
        'preview': const LinkPreview(
          'https://example.org',
          'Link',
          '',
        ).toJson(),
      },
      {
        'file': {'sender': localMember, 'id': 'file'},
      },
      {
        'file': {...file, 'sender': 'a' * 64},
      },
      {
        'file': {...file, 'id': 'f' * 64},
      },
      {'file': file, 'reply': 'parent'},
      {
        'reactions': {
          '!': {
            'members': [localMember],
            'pending': false,
          },
        },
      },
      {
        'origin': {'source': 'discord', 'guild': '1', 'channel': '2'},
        'id': 'discord:3',
        'author': 'discord:unknown',
        'message_id': '3',
        'ts': 1,
        'event_id': null,
        'attachments': <Object?>[],
        'disputed': false,
        'edited': false,
        'deleted': false,
      },
    ]) {
      expect(
        () => Snapshot.fromJson({
          ..._directory,
          'rows': [
            {..._post, ...changes},
          ],
        }),
        throwsFormatException,
        reason: '$changes',
      );
    }
  });

  test('paired chat IDs and extensions have no network semantics', () {
    final wire = {
      ...Snapshot.empty.toJson(),
      'remote_endpoint': 'peer',
      'native_channels': true,
      'created_channel': _id,
      'chats': [
        Chat(id: _id, name: 'Friend', kind: 'dm').toJson(),
        const Chat(
          id: '#native-short',
          name: 'Other',
          kind: 'channel',
        ).toJson(),
      ],
      'rows': [
        {..._post, 'author': 'peer', 'reply': 'parent'},
      ],
    };
    final snapshot = Snapshot.fromJson(wire);
    expect(snapshot.nativeChannels, isFalse);
    expect(snapshot.createdChannel, isNull);
    expect(snapshot.toJson(), wire);
  });
}
