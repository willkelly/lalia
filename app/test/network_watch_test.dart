import 'dart:convert';

import 'package:flutter/material.dart' show Icons, Size, TextField;
import 'package:flutter/services.dart' show LogicalKeyboardKey;
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/player.dart' show ReloadPressed, RetryPressed;
import 'package:lalia/ui/store.dart';
import 'package:lalia/ui/watch.dart';

import 'support/app.dart';
import 'support/hegel.dart';
import 'support/player.dart';
import 'support/room.dart';

const _chat = '#general';
final _studio = '#native-${'1' * 64}';
final _other = '#native-${'2' * 64}';
final _me = 'a' * 64;
final _first = 'b' * 64;
final _second = 'bbbbbbbb${'c' * 56}';
final _event = 'd' * 64;
final _blob = 'e' * 64;
final _media = 'general:$_event:$_blob';
final _key = (chat: _chat, sender: _first, id: _event);
final _open = {'op': 'open', 'chat': _chat, 'sender': _first, 'id': _event};
final _stream = {..._open, 'op': 'stream'};
final _token = '0123456789abcdef' * 4;
final _reply = {'file_path': 'lalia-stream:$_token', 'file_stamp': 'stream:10'};
const _offered = {
  'controls': ['download'],
  'download': 'offered',
  'bytes': 0,
};

Map<String, Object?> _room({
  String status = 'syncing',
  String? host,
  String? media,
  int revision = 4,
  List<String>? controls,
  List<String> asking = const [],
  List<String>? viewers,
}) {
  host ??= _first;
  return {
    ...roomJson(status: status, media: media ?? _media)..remove('peer'),
    'revision': revision,
    'host': host,
    'me': _me,
    'controller': host,
    'peer_requesting': asking.isNotEmpty,
    'members': [
      for (final id in [
        ...(viewers ?? [_first, _second]),
        if (status != 'preview') _me,
      ])
        {
          'id': id,
          'label': 'Untrusted name',
          'me': id == _me,
          'host': id == host,
          'requesting': asking.contains(id),
        },
    ],
    'controls': ?controls,
  };
}

class _Network extends Staged {
  final bool streaming;
  final Future<bool> Function(Uri)? launch;
  int rev = 0;
  int now = 1000;
  late final device = FakePlayer(Pipeline(() => now));
  late final store = Store(
    this,
    clientId: 'test',
    player: device,
    clock: () => now,
    launch: launch ?? (_) async => fail('Player opens must stay in the app'),
  );

  _Network({this.streaming = false, this.launch}) {
    addTearDown(store.dispose);
  }

  void join({Map<String, Object?> card = const {}, String chat = _chat}) {
    push(
      chat: chat,
      room: {
        ..._room(status: 'preview', controls: ['join']),
        'chat': chat,
      },
      card: card,
    );
    expect(store.watching(const ActionPressed('join', nowMs: 1000)), isTrue);
    push(
      seq: asked('watch').last.$2,
      chat: chat,
      room: {..._room(), 'chat': chat},
      card: card,
    );
  }

  Future<void> watchAsGuest(WidgetTester tester) async {
    join();
    push(seq: asked('file').single.$2, room: _room(), path: secretPath);
    device.finish();
    await tester.pump();
    device.say(device.pipe.align());
    push(
      seq: asked('watch').last.$2,
      room: {
        ..._room(
          status: 'in_sync',
          controls: ['pause_for_me', 'request', 'leave'],
        ),
        'playing': true,
        'position_ms': 12000,
        'group_position_ms': 12000,
        'target': 'playing',
      },
    );
    device.say(device.pipe.align());
    await tester.pumpWidget(LaliaApp(store: store));
    await tester.pump();
    expect(device.pipe.calls.last.$2['playing'], isTrue);
  }

  void push({
    int? seq,
    String chat = _chat,
    Map<String, Object?>? room,
    Map<String, Object?> card = const {},
    Map<String, Object?> extra = const {},
    String? path,
  }) {
    final post = Row(
      chat: chat,
      author: _first,
      id: 'mutable',
      eventId: _event,
      text: 'film.mkv',
      status: 'received',
      file: FileRef(sender: _first, id: _event),
    );
    out.add(
      Snapshot.fromJson({
        'rev': ++rev,
        'seq': seq,
        'online': true,
        'network_id': 'f' * 64,
        'local_endpoint': _me,
        'network_names': {
          for (final endpoint in [_first, _second])
            endpoint: {
              'self_name': 'Shared',
              'local_label': 'Mira',
              'account': '1' * 64,
            },
        },
        'routes': <String, Object?>{},
        'default_chat': _chat,
        'chats': [
          generalChannel.toJson(),
          safeChannel.toJson(),
          if (chat != _chat)
            for (final id in [_studio, _other])
              Chat(
                id: id,
                name: '#Studio (${id.substring(8, 16)})',
                kind: 'channel',
                encrypted: true,
              ).toJson(),
        ],
        if (chat != _chat) 'native_channels': true,
        'rows': [post.toJson()],
        'files': [
          {
            ...fileJson(),
            'chat': chat,
            'sender': _first,
            'recipient': chat,
            'id': _event,
            'post_id': post.id,
            'blob': {'id': _blob, 'size': 10},
            ...card,
          },
        ],
        'file_path': ?path,
        if (path != null) 'file_stamp': 'SECRET stamp',
        'watch_chats': [
          _chat,
          if (chat != _chat) ...[_studio, _other],
        ],
        'watch_available': true,
        'watch_stream': 'ready',
        if (streaming) 'watch_streaming': true,
        'watch_can_retry': false,
        'watch': room,
        ...extra,
      }),
    );
  }
}

// A separate download can change state without changing the signed offer.
Map<String, Object?> _drawCard(TestCase tc, int size) {
  final state = tc.draw(sampled(['offered', 'failed', 'fetching', 'cached']));
  return {
    'blob': {'id': _blob, 'size': size},
    'download': state,
    'bytes': state == 'cached' ? size : 0,
    'controls': switch (state) {
      'cached' => ['open', 'export'],
      'fetching' => ['cancel'],
      _ => ['download'],
    },
  };
}

void main() {
  property('only a chosen, current General offer can open a stream', (tc) {
    final core = _Network(streaming: true);
    final store = core.store;
    final pipe = core.device.pipe;
    final size = tc.draw(integers(min: 1, max: 1 << 32));
    final reply = {..._reply, 'file_stamp': 'stream:$size'};
    final statuses = tc.draw(
      lists(
        sampled(['preview', 'syncing', 'in_sync', 'interrupted']),
        minSize: 1,
        maxSize: 8,
      ),
    );
    for (final status in statuses) {
      core.push(
        room: {
          ..._room(status: status, revision: core.rev),
          'playing': tc.draw(booleans()),
        },
        card: _drawCard(tc, size),
        extra: tc.draw(booleans()) ? reply : const {},
      );
      if (tc.draw(booleans())) store.watching(const PanelOpened(_chat));
      expect(core.asked('file'), isEmpty);
      expect(core.asked('watch'), isEmpty);
      expect(pipe.calls, isEmpty);
    }

    final hosting = tc.draw(booleans());
    final room = hosting ? null : _room();
    if (hosting) {
      core.push(card: _drawCard(tc, size));
      expect(core.asked('file'), isEmpty);
      store.hostFile(_key);
    } else {
      core.push(
        room: _room(status: 'preview', controls: ['join']),
        card: _drawCard(tc, size),
      );
      expect(core.asked('watch'), isEmpty);
      expect(store.watching(const ActionPressed('join', nowMs: 1000)), isTrue);
      expect(core.asked('file'), isEmpty);
      core.push(
        seq: core.asked('watch').single.$2,
        room: room,
        card: _drawCard(tc, size),
      );
    }
    final (request, seq) = core.asked('file').single;
    expect(request.args, {'action': _stream});
    expect(pipe.calls, isEmpty);

    // An overtaken answer is stale even if the offer itself hasn't changed.
    final rev = core.rev;
    core.push(room: room, card: _drawCard(tc, size));
    if (tc.draw(booleans(p: 0.2))) {
      core.push(
        seq: seq,
        room: room,
        card: _drawCard(tc, size),
        extra: {
          ...reply,
          'rev': tc.draw(sampled([rev, core.rev])),
        },
      );
      expect(pipe.calls, isEmpty);
      expect(core.asked('file'), hasLength(1));
      return;
    }

    // The withdrawal can overtake the reply, arrive in that reply, or
    // reach a player that has already started to open the stream.
    final when = tc.draw(sampled(['before', 'with', 'after']));
    final change = tc.draw(
      sampled(['post', 'access', 'blob', 'grant', 'mode']),
    );
    if (when == 'after') {
      core.push(seq: seq, room: room, card: _drawCard(tc, size), extra: reply);
      final (op, args) = pipe.calls.single;
      expect(op, 'open');
      expect(args['path'], reply['file_path']);
      expect(args['stamp'], reply['file_stamp']);
    }
    core.push(
      seq: when == 'with' ? seq : null,
      room: room,
      card: {
        ..._drawCard(tc, size),
        if (change == 'access') 'access': 'revoked',
        if (change == 'blob') 'blob': {'id': _second, 'size': size},
      },
      extra: {
        if (when == 'with') ...reply,
        if (change == 'post') 'rows': [],
        if (change == 'grant') 'watch_chats': [],
        if (change == 'mode') 'watch_streaming': false,
      },
    );
    expect(pipe.count, 0);
    expect(core.asked('file'), hasLength(1));
    // Even restoring the original offer cannot validate the old answer.
    core.push(
      seq: seq,
      room: room,
      card: _drawCard(tc, size),
      extra: {...reply, if (tc.draw(booleans())) 'rev': rev},
    );
    expect(
      pipe.calls.map((call) => call.$1),
      when == 'after' ? ['open', 'close'] : isEmpty,
    );
    expect(core.asked('watch'), hasLength(hosting ? 0 : 1));
    expect(store.state.core.filePath, isNull);
    expect(store.state.core.fileStamp, isNull);
  });

  property('only a matching continuation can inherit the paused player', (tc) {
    final chat = tc.draw(sampled([_chat, _studio]));
    final core = _Network(streaming: true)..join(card: _offered, chat: chat);
    core.push(
      seq: core.asked('file').single.$2,
      chat: chat,
      room: {..._room(), 'chat': chat},
      card: _offered,
      extra: _reply,
    );
    final pipe = core.device.pipe;
    final player = pipe.player;
    final at = tc.draw(integers(min: 0, max: 60000));
    final rate = tc.draw(integers(min: 250, max: 4000));
    final ended = {
      ..._room(status: 'ended', controls: ['solo', 'rehost', 'dismiss']),
      'chat': chat,
      'members': [],
      'reason': 'host_left',
      'position_ms': at,
      'group_position_ms': at,
      'rate_milli': rate,
      'target': null,
    };
    core.push(chat: chat, room: ended, card: _offered);
    expect(pipe.player, player);
    final solo = tc.draw(booleans());
    final op = solo ? 'solo' : 'rehost';
    expect(core.store.watching(ActionPressed(op, nowMs: 1000)), isTrue);
    final seq = core.asked('watch').last.$2;
    final change = tc.draw(
      sampled([
        'none',
        'unsolicited',
        'host',
        'file',
        'channel',
        'mode',
        'duration',
        'grant',
        'error',
      ]),
    );
    final destination = change == 'channel' ? _other : chat;
    core.push(
      chat: destination,
      seq: change == 'unsolicited' ? null : seq,
      room: {
        ..._room(host: change == 'host' ? _second : _me),
        'chat': destination,
        'session': 'next',
        'solo': change == 'mode' ? !solo : solo,
        'position_ms': at,
        'group_position_ms': at,
        'rate_milli': rate,
        if (change == 'file') 'media_id': 'general:$_second:$_blob',
        if (change == 'duration') 'duration_ms': 60001,
      },
      extra: {
        if (change == 'grant') 'watch_chats': [],
        if (change == 'error') 'error': 'not_allowed',
      },
      card: _offered,
    );
    if (change == 'none') {
      expect(pipe.player, player);
      final loss = tc.draw(
        sampled(['same', 'duration', 'session', 'file', 'channel']),
      );
      core.push(
        chat: chat,
        room: {
          ..._room(host: _me),
          'chat': loss == 'channel' ? _other : chat,
          'session': loss == 'session' ? 'different' : 'next',
          'solo': true,
          'local_only': true,
          if (loss == 'duration') 'duration_ms': 60001,
          if (loss == 'file') 'media_id': 'general:$_second:$_blob',
        },
        extra: {'watch_chats': [], 'network_read_only': 'Access ended.'},
        card: {'access': 'revoked'},
      );
      core.store.playing(const ReloadPressed());
      core.store.playing(const RetryPressed());
      if (solo && loss == 'same') {
        expect(pipe.player, player);
      } else {
        expect(pipe.count, 0);
      }
    } else {
      expect(pipe.count, 0);
    }
    expect(core.asked('file'), hasLength(1));
  });

  property('only the chosen copy can reach the launcher during a stream', (tc) {
    final launched = <Uri>[];
    final core = _Network(
      streaming: true,
      launch: (uri) async {
        launched.add(uri);
        return true;
      },
    )..join();
    final store = core.store;
    final seq = core.asked('file').single.$2;
    core.push(seq: seq, room: _room(), extra: _reply);
    expect(core.device.pipe.calls.single.$2['path'], _reply['file_path']);
    expect(launched, isEmpty);

    final open = tc.draw(booleans());
    final path = '/copies/Film #${tc.draw(integers(min: 1, max: 1000))}.mkv';
    store.dispatch(FileAct(_key, open ? 'open' : 'export'));
    store.dispatch(ExportPath(path));
    store.dispatch(const ConfirmExport());
    final (export, request) = core.asked('file').skip(1).single;
    expect(export.args['action'], containsPair('op', 'export'));
    // Neither an unsolicited capability nor a duplicate stream answer
    // completes the copy, even though it is the very same file.
    core.push(
      seq: tc.draw(booleans()) ? seq : null,
      room: _room(),
      extra: _reply,
    );
    expect(launched, isEmpty);
    final failed = tc.draw(booleans());
    core.push(
      seq: request,
      room: _room(),
      extra: {..._reply, if (failed) 'error': 'unavailable'},
    );
    expect(launched, [if (open && !failed) Uri.file(path)]);
    expect(core.device.pipe.calls, hasLength(1));
    expect(jsonEncode(store.state.toJson()), isNot(contains(_token)));
    for (final (command, _) in core.sent) {
      expect(command.encode(), isNot(contains(_token)));
    }
  });

  property('a control decision applies only to the observed room and '
      'a current requester', (tc) {
    final core = _Network(streaming: true);
    final store = core.store;
    final op = tc.draw(sampled(['grant', 'decline']));
    final revision = tc.draw(integers(min: 1, max: 100000));
    final viewers = [_first, _second];
    final member = tc.draw(sampled(viewers));
    final other = viewers.singleWhere((id) => id != member);
    final original = _room(
      host: _me,
      status: 'in_sync',
      revision: revision,
      asking: viewers,
      controls: ['grant', 'decline'],
    );
    core.push(room: original);
    final observed = store.watch.room!;
    final changed = tc.draw(sampled(['none', 'session', 'revision', 'media']));
    final asking = tc.draw(booleans(p: 0.75));
    final allowed = tc.draw(booleans(p: 0.75));
    final controls = [
      if (allowed) op,
      if (tc.draw(booleans())) op == 'grant' ? 'decline' : 'grant',
    ];
    core.push(
      room: {
        ..._room(
          host: _me,
          status: 'in_sync',
          revision: changed == 'revision' ? revision + 1 : revision,
          viewers: viewers.reversed.toList(),
          asking: [other, if (asking) member],
          controls: controls,
        ),
        if (changed == 'session') 'session': 's2',
        if (changed == 'media') 'media_id': 'general:$_event:$_second',
      },
    );
    final sent = store.watching(
      ActionPressed(op, member: member, nowMs: 1000),
      observed: observed,
    );
    final valid = changed == 'none' && asking && allowed;
    expect(sent, valid);
    expect(core.asked('watch').map((c) => c.$1.args), [
      if (valid)
        {
          'session': 's1',
          'revision': revision,
          'action': {'op': op, 'member': member},
        },
    ]);
    expect(core.asked('file'), isEmpty);
  });

  testWidgets('only the signed channel can carry an invitation or its Join', (
    tester,
  ) async {
    final core = _Network(streaming: true);
    final store = core.store;
    final preview = _room(status: 'preview', controls: ['join', 'dismiss']);
    void invite(String target) => core.push(
      chat: _studio,
      card: _offered,
      room: {...preview, 'chat': target},
    );
    invite(_chat);
    await tester.pumpWidget(LaliaApp(store: store));
    await tester.pumpAndSettle();
    expect(store.watch.room, isNull);
    invite(_other);
    expect(store.watch.room, isNull);
    invite(_studio);
    await tester.pumpAndSettle();
    expect(typingIn(tester), [_chat]);
    expect(byId('watch-invite:$_chat'), findsNothing);
    store.dispatch(SelectChat(_studio));
    await tester.pumpAndSettle();
    expect(
      find.descendant(
        of: byId('file:$_studio:$_first:$_event'),
        matching: byId('watch-invite:$_studio'),
      ),
      findsOneWidget,
    );
    expect(core.asked('file'), isEmpty);
    await clickButton(tester, 'watch-action:join');
    final seq = core.asked('watch').single.$2;
    expect(core.asked('file'), isEmpty);
    core.push(
      chat: _studio,
      seq: seq,
      card: _offered,
      room: {..._room(), 'chat': _studio},
    );
    expect(core.asked('file').single.$1.args['action'], {
      ..._stream,
      'chat': _studio,
    });
    core.push(
      chat: _studio,
      seq: core.asked('file').single.$2,
      card: _offered,
      room: {..._room(), 'chat': _studio},
      extra: {
        ..._reply,
        'watch_chats': [_chat, _other],
      },
    );
    expect(store.watch.room, isNull);
    expect(core.device.pipe.calls, isEmpty);
  });

  testWidgets('hosting discloses the signed channel and network audience', (
    tester,
  ) async {
    final core = _Network(streaming: true)..push(chat: _studio, card: _offered);
    final store = core.store;
    await tester.pumpWidget(LaliaApp(store: store));
    await tester.pumpAndSettle();
    store.dispatch(SelectChat(_studio));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Stream together'));
    await tester.pump();
    final (request, seq) = core.asked('file').single;
    expect(request.args['action'], {..._stream, 'chat': _studio});
    core.push(seq: seq, chat: _studio, card: _offered, extra: _reply);
    core.device.finish();
    await tester.pumpAndSettle();
    expect(
      find.textContaining('#Studio (11111111)', findRichText: true),
      findsWidgets,
    );
    expect(
      find.textContaining('Network members can see the invitation'),
      findsOneWidget,
    );
    expect(core.asked('watch'), isEmpty);
    await tester.tap(byId('host-confirm'));
    expect(
      core.asked('watch').single.$1.args['action'],
      containsPair('chat', _studio),
    );
  });

  testWidgets('only the current signed file carries a live invitation', (
    tester,
  ) async {
    final core = _Network(streaming: true);
    final preview = _room(status: 'preview', controls: ['join', 'dismiss']);
    core.push(card: _offered);
    await tester.pumpWidget(LaliaApp(store: core.store));
    await tester.pumpAndSettle();
    final card = byId('file:$_chat:$_first:$_event');
    final invite = byId('watch-invite:$_chat');
    expect(card, findsOneWidget);
    expect(invite, findsNothing);
    core.push(room: preview, card: _offered);
    await tester.pumpAndSettle();
    expect(find.descendant(of: card, matching: invite), findsOneWidget);
    expect(invite, findsOneWidget);
    expect(typingIn(tester), [_chat]);
    final press = await tester.startGesture(
      tester.getCenter(byId('watch-action:join')),
    );
    core.push(room: {...preview, 'session': 'replacement'}, card: _offered);
    await tester.pumpAndSettle();
    await press.up();
    await tester.pump();
    for (final change in [
      {
        'blob': {'id': '9' * 64, 'size': 10},
      },
      {'access': 'withdrawn'},
      {'post_rejected': true},
    ]) {
      core.push(room: preview, card: {..._offered, ...change});
      await tester.pumpAndSettle();
      expect(invite, findsNothing, reason: '$change');
    }
    core.push(room: preview, card: _offered);
    await tester.pumpAndSettle();
    expect(invite, findsOneWidget);
    core.push(card: _offered);
    await tester.pumpAndSettle();
    expect(invite, findsNothing);
    expect(core.asked('watch'), isEmpty);
    expect(core.asked('file'), isEmpty);
    expect(core.device.pipe.calls, isEmpty);
  });

  testWidgets('Join streams an offered file without starting a download', (
    tester,
  ) async {
    final core = _Network(streaming: true)
      ..push(room: _room(), card: _offered)
      ..push(
        room: _room(status: 'preview', controls: ['join', 'dismiss']),
        card: _offered,
        extra: _reply,
      );
    final store = core.store;
    await tester.pumpWidget(LaliaApp(store: store));
    await tester.pumpAndSettle();
    expect(find.text('Join and stream'), findsOneWidget);
    expect(find.text('Download'), findsOneWidget);
    expect(core.asked('file'), isEmpty);
    expect(core.device.pipe.calls, isEmpty);
    expect(store.state.core.filePath, isNull);
    await tester.tap(byId('watch-action:join'));
    final (join, seq) = core.asked('watch').single;
    expect(join.args['action'], {'op': 'join'});
    expect(core.asked('file'), isEmpty);
    core.push(seq: seq, room: _room(), card: _offered);
    await tester.pump();
    expect(find.text('Opening the stream…'), findsOneWidget);
    expect(byId('watch-fetch'), findsNothing);
    final (stream, request) = core.asked('file').single;
    expect(stream.args, {'action': _stream});
    final raw = core.snapshots.first;
    core.push(seq: request, room: _room(), card: _offered, extra: _reply);
    final pipe = core.device.pipe;
    expect(pipe.calls.single.$1, 'open');
    expect(pipe.calls.single.$2['path'], _reply['file_path']);
    expect(pipe.calls.single.$2['stamp'], _reply['file_stamp']);
    expect(store.state.core.filePath, isNull);
    expect(store.state.core.fileStamp, isNull);
    for (final json in [
      (await raw).toJson(),
      store.state.toJson(),
      store.watch.toJson(),
    ]) {
      expect(jsonEncode(json), isNot(contains(_token)));
      expect(jsonEncode(json), isNot(contains('stream:10')));
    }
    core.device.finish();
    await tester.pump();
    expect(pipe.calls.last.$1, 'target');
    expect(core.asked('watch'), hasLength(1));
    core.device.say(pipe.align());
    expect(core.asked('watch').last.$1.args['action'], {
      'op': 'ready',
      'target': 't1',
    });
    // Finishing a separate download does not replace the playing stream.
    core.push(
      room: _room(),
      card: {
        'download': 'fetching',
        'controls': ['cancel'],
      },
    );
    core.push(room: _room());
    expect(pipe.count, 1);
    store.playing(const ReloadPressed());
    expect(pipe.count, 0);
    expect(core.asked('file').skip(1).single.$1.args, {'action': _stream});
    core.push(
      room: _room(),
      seq: core.asked('file').last.$2,
      extra: {..._reply, 'file_path': 'lalia-stream:${'9' * 64}'},
    );
    expect(pipe.calls.last.$2['path'], 'lalia-stream:${'9' * 64}');
    core.push(room: _room(), extra: {'watch_streaming': false});
    expect(pipe.count, 0);
    expect(core.asked('file'), hasLength(2));
    for (final (command, _) in core.sent) {
      expect(command.encode(), isNot(contains(_token)));
    }
  });

  testWidgets('a host streams a preview, then confirms its measured length', (
    tester,
  ) async {
    final core = _Network(streaming: true)..push(card: _offered);
    final store = core.store;
    await tester.pumpWidget(LaliaApp(store: store));
    await tester.pumpAndSettle();
    expect(core.asked('file'), isEmpty);
    await tester.tap(find.text('Stream together'));
    await tester.pump();
    expect(find.text('Opening the stream…'), findsOneWidget);
    final (stream, seq) = core.asked('file').single;
    expect(stream.args, {'action': _stream});
    core.push(seq: seq, card: _offered, extra: _reply);
    store.confirmHost();
    expect(core.asked('watch'), isEmpty);
    core.device.finish();
    await tester.pumpAndSettle();
    expect(find.textContaining('download it separately'), findsOneWidget);
    expect(core.asked('watch'), isEmpty);
    await tester.tap(byId('host-confirm'));
    final (host, request) = core.asked('watch').single;
    expect(host.args['action'], {
      'op': 'host',
      'chat': _chat,
      'media_id': _media,
      'title': 'film.mkv',
      'duration_ms': 60000,
    });
    core.push(
      seq: request,
      room: _room(host: _me),
      card: _offered,
    );
    expect(core.device.pipe.calls.map((c) => c.$1), ['open', 'target']);
    expect(core.asked('file'), hasLength(1));
    core.push(
      room: _room(host: _me),
      card: {'access': 'revoked'},
    );
    expect(core.device.pipe.count, 0);
  });

  test('cached network playback requires a fresh, exact stream reply', () {
    for (final reply in [
      {'file_path': _reply['file_path']},
      for (final path in [
        secretPath,
        'https://example.org/video',
        'lalia-stream:${_token.toUpperCase()}',
        'lalia-stream:${_token.substring(1)}',
        'lalia-stream:$_token\n',
      ])
        {..._reply, 'file_path': path},
      for (final stamp in [
        null,
        10,
        '',
        'stream:11',
        'stream:010',
        'stream:+10',
      ])
        {..._reply, 'file_stamp': stamp},
      {..._reply, 'watch_streaming': false},
      {..._reply, 'watch': _room(status: 'preview')},
      {..._reply, 'rows': []},
      {..._reply, 'error': 'unavailable'},
    ]) {
      final core = _Network(streaming: true)..join();
      final (stream, seq) = core.asked('file').single;
      expect(stream.args, {'action': _stream});
      core.push(seq: seq, room: _room(), extra: reply);
      expect(core.device.pipe.calls, isEmpty);
      expect(core.asked('file'), hasLength(1));
      expect(core.asked('watch'), hasLength(1));
      expect(core.store.state.core.filePath, isNull);
    }
  });

  test('a stream cannot change size between the request and its answer', () {
    final core = _Network(streaming: true)..join(card: _offered);
    core.push(
      seq: core.asked('file').single.$2,
      room: _room(),
      card: {
        ..._offered,
        'blob': {'id': _blob, 'size': 11},
      },
      extra: {..._reply, 'file_stamp': 'stream:11'},
    );
    expect(core.device.pipe.calls, isEmpty);
  });

  test('only an explicit streaming grant can play an uncached offer', () {
    for (final value in [null, false, 'true', 1]) {
      final core = _Network()
        ..push(card: _offered, extra: {'watch_streaming': value});
      core.store.hostFile(_key);
      expect(core.store.state.dialog, isNull);
      expect(core.asked('file'), isEmpty);
    }
    final core = _Network(streaming: true)..push();
    final store = core.store;
    store.dispatch(FileAct(_key, 'stream'));
    store.dispatch(
      Inject(
        Command.file(op: 'stream', chat: _chat, id: _event, sender: _first),
        locating: _key,
      ),
    );
    store.dispatch(
      Inject.watch(
        Command.file(op: 'open', chat: _chat, id: _event, sender: _first),
        store.state.core,
        locating: _key,
      ),
    );
    expect(core.asked('file'), isEmpty);
  });

  test('a paired player ignores a streaming flag and rejects capabilities', () {
    final core = Staged();
    final device = FakePlayer(Pipeline(() => 1000));
    final store = Store(core, clientId: 'paired', player: device);
    addTearDown(store.dispose);
    core.show(
      watch: roomJson(),
      files: [fileJson()],
      extra: {'watch_streaming': true},
    );
    final (open, seq) = core.asked('file').single;
    expect(open.args['action'], containsPair('op', 'open'));
    core.show(seq: seq, extra: _reply);
    expect(device.pipe.calls, isEmpty);
    expect(store.state.core.filePath, isNull);
  });

  testWidgets(
    'hosting isolates the RTL title for display only and asks first',
    (tester) async {
      const card = {'filename': '\u202eالرحلة ٢.mkv'};
      final core = _Network()..push(card: card);
      final store = core.store;
      await tester.pumpWidget(LaliaApp(store: store));
      await tester.pumpAndSettle();
      expect(store.state.canShare(_chat), isFalse);
      expect(core.asked('file'), isEmpty);
      await tester.tap(byId('file-watch:$_chat:$_first:$_event'));
      await tester.pump();
      final (open, seq) = core.asked('file').single;
      expect(open.args, {'action': _open});
      core.push(seq: seq, path: secretPath, card: card);
      final pipe = core.device.pipe;
      expect(pipe.calls.single.$2['path'], secretPath);
      expect(pipe.calls.single.$2['stamp'], 'SECRET stamp');
      expect(jsonEncode(store.state.toJson()), isNot(contains('SECRET')));
      core.device.finish();
      await tester.pumpAndSettle();
      expect(find.text('Title \u2068الرحلة ٢.mkv\u2069'), findsOneWidget);
      expect(
        find.textContaining('Others choose whether to join'),
        findsOneWidget,
      );
      expect(core.asked('watch'), isEmpty);
      expect(pipe.calls.single.$1, 'open');
      await tester.tap(byId('host-confirm'));
      await tester.pump();
      final (host, request) = core.asked('watch').single;
      expect(host.args, {
        'action': {
          'op': 'host',
          'chat': _chat,
          'media_id': _media,
          'title': 'الرحلة ٢.mkv',
          'duration_ms': 60000,
        },
      });
      core.push(
        seq: request,
        room: _room(host: _me),
      );
      expect(core.asked('file'), hasLength(1));
      expect(pipe.calls.map((c) => c.$1), ['open', 'target']);
      core.device.say(pipe.align());
      expect(core.asked('watch').last.$1.args, {
        'session': 's1',
        'revision': 4,
        'action': {'op': 'ready', 'target': 't1'},
      });
      core.push(
        room: _room(host: _me),
        extra: {'watch_chats': []},
      );
      await tester.pumpAndSettle();
      expect(pipe.count, 0);
      expect(byId('watch'), findsNothing);
      expect(byId('file-watch:$_chat:$_first:$_event'), findsNothing);
    },
  );

  testWidgets('an RTL invitation keeps the host and time outside the title', (
    tester,
  ) async {
    final core = _Network()
      ..push(
        room: {
          ..._room(status: 'preview', controls: ['join', 'dismiss']),
          'title': '\u202eالرحلة ٢\u2069',
          'position_ms': 42000,
          'group_position_ms': 42000,
        },
      );
    await tester.pumpWidget(LaliaApp(store: core.store));
    await tester.pumpAndSettle();
    const title = '\u2068الرحلة ٢\u2069';
    expect(find.textContaining('is hosting $title · 00:42'), findsOneWidget);
    core.store.watching(const PanelOpened(_chat));
    await tester.pumpAndSettle();
    expect(
      tester.getSemantics(byId('watch-surface')).label,
      startsWith('$title,'),
    );
    expect(core.asked('watch'), isEmpty);
  });

  testWidgets('a speed menu cannot change a newer playback revision', (
    tester,
  ) async {
    final core = _Network();
    void show(int rev) => core.push(
      room: _room(
        revision: rev,
        status: 'in_sync',
        host: _me,
        controls: ['set_rate', 'play', 'leave'],
      ),
    );
    show(4);
    core.store.watching(const PanelOpened(_chat));
    await tester.pumpWidget(LaliaApp(store: core.store));
    await tester.pumpAndSettle();
    for (final stale in [true, false]) {
      await clickButton(tester, 'watch-action:set_rate');
      await tester.pumpAndSettle();
      if (stale) show(5);
      await tester.tap(find.text('0.75×'));
      await tester.pumpAndSettle();
      if (stale) expect(core.asked('watch'), isEmpty);
    }
    expect(core.asked('watch').single.$1.args, {
      'session': 's1',
      'revision': 5,
      'action': {'op': 'set_rate', 'rate_milli': 750},
    });
  });

  testWidgets('viewer pause becomes play at the group’s current position', (
    tester,
  ) async {
    final core = _Network();
    await core.watchAsGuest(tester);
    expect(
      find.text('\u2068Mira\u2069 · Device 1 controls playback'),
      findsOneWidget,
    );
    expect(byId('watch-action:request'), findsOneWidget);
    expect(byId('watch-action:pause'), findsNothing);
    final pauseX = tester.getCenter(find.byIcon(Icons.pause)).dx;
    final before = core.asked('watch').length;
    await clickButton(tester, 'watch-action:pause_for_me');
    final (pause, seq) = core.asked('watch').skip(before).single;
    expect(pause.args, {
      'session': 's1',
      'revision': 4,
      'action': {'op': 'pause_for_me', 'position_ms': 12000},
    });
    core.push(
      seq: seq,
      room: {
        ..._room(status: 'paused_here'),
        'playing': true,
        'position_ms': 12000,
        'group_position_ms': 18000,
      },
    );
    final target = core.device.pipe.calls.last.$2;
    expect(target['playing'], isFalse);
    expect(target['position_ms'], 12000);
    core.device.say(core.device.pipe.align());
    await tester.pump();
    final marker = byId('watch-group');
    final start = tester.getCenter(marker);
    expect(tester.getSemantics(marker).value, '00:18');
    core.now += 5000;
    await tester.pump(const Duration(seconds: 5));
    expect(tester.getCenter(marker).dx, greaterThan(start.dx));
    expect(tester.getSemantics(marker).value, '00:23');
    expect(find.text('00:12 / 01:00'), findsOneWidget);
    expect(core.store.watch.room!.playing, isTrue);
    expect(core.asked('watch'), hasLength(before + 1));
    expect(find.text('Rejoin'), findsNothing);
    expect(find.byIcon(Icons.pause), findsNothing);
    expect(tester.getCenter(find.byIcon(Icons.play_arrow)).dx, pauseX);
    await clickButton(tester, 'watch-action:rejoin');
    final (rejoin, request) = core.asked('watch').skip(before + 1).single;
    expect(rejoin.args['action'], {'op': 'rejoin'});
    core.push(
      seq: request,
      room: {
        ..._room(),
        'target': 'return',
        'playing': true,
        'group_position_ms': 20000,
        'position_ms': 20000,
      },
    );
    expect(core.device.pipe.calls.last.$2['playing'], isTrue);
    expect(core.device.pipe.calls.last.$2['position_ms'], 20000);
  });

  testWidgets('switching invitations does not join or open either file', (
    tester,
  ) async {
    final core = _Network(streaming: true);
    final preview = {
      ..._room(
        status: 'preview',
        controls: ['join', 'next_invitation', 'dismiss'],
      ),
      'invitations_waiting': 1,
    };
    core.push(room: preview, card: _offered);
    await tester.pumpWidget(LaliaApp(store: core.store));
    await tester.pumpAndSettle();
    expect(find.text('Next invitation (1 more)'), findsOneWidget);
    await clickButton(tester, 'watch-action:next_invitation');
    final (command, seq) = core.asked('watch').single;
    expect(command.args['action'], {'op': 'next_invitation'});
    core.push(
      seq: seq,
      room: {...preview, 'host': _second, 'session': 's2'},
      card: _offered,
    );
    await tester.pumpAndSettle();
    expect(core.store.watch.room?.session, 's2');
    expect(find.text('Join and stream'), findsOneWidget);
    expect(core.asked('file'), isEmpty);
    expect(core.device.pipe.calls, isEmpty);
  });

  for (final op in ['solo', 'rehost']) {
    testWidgets('a joined guest can $op from the host’s final frame', (
      tester,
    ) async {
      final core = _Network(streaming: true)..join(card: _offered);
      core.push(
        seq: core.asked('file').single.$2,
        room: _room(),
        card: _offered,
        extra: _reply,
      );
      core.device.finish();
      await tester.pumpWidget(LaliaApp(store: core.store));
      await tester.pump();
      final pipe = core.device.pipe;
      final player = pipe.player;
      core.device.say(pipe.align());
      core.push(
        seq: core.asked('watch').last.$2,
        room: {
          ..._room(status: 'in_sync'),
          'playing': true,
          'target': 'moving',
        },
        card: _offered,
      );
      core.device.say(pipe.align());
      expect(pipe.calls.last.$2['playing'], true);
      final ended = {
        ..._room(
          status: 'ended',
          revision: 7,
          controls: ['solo', 'rehost', 'host', 'dismiss'],
        ),
        'members': [],
        'controller': null,
        'reason': 'host_left',
        'position_ms': 23456,
        'group_position_ms': 23456,
        'rate_milli': 1500,
        'target': null,
      };
      final sent = core.asked('watch').length;
      core.push(room: ended, card: _offered);
      await tester.pump();
      expect(pipe.player, player);
      expect(pipe.calls.last.$2['playing'], false);
      expect(pipe.calls.last.$2['position_ms'], 23456);
      core.device.say(pipe.align());
      await tester.pumpAndSettle();
      expect(core.asked('watch'), hasLength(sent));
      expect(find.text('Continue on my own'), findsOneWidget);
      expect(find.text('Start a watch party'), findsOneWidget);
      expect(find.textContaining('ended the party at 00:23'), findsOneWidget);
      core.push(room: {...ended, 'invitations_waiting': 1}, card: _offered);
      await tester.pumpAndSettle();
      expect(find.text('Leave this video and view invitation'), findsOneWidget);
      expect(pipe.player, player);
      final offline = <String, Object?>{
        'watch_available': false,
        'watch_stream': 'offline',
      };
      final solo = op == 'solo';
      if (solo) {
        core.push(room: ended, card: _offered, extra: offline);
        await tester.pumpAndSettle();
        expect(find.text('Start a watch party'), findsNothing);
        expect(pipe.player, player);
      }
      await clickButton(tester, 'watch-action:$op');
      final (choice, seq) = core.asked('watch').skip(sent).single;
      expect(choice.args, {
        'session': 's1',
        'revision': 7,
        'action': {'op': op},
      });
      final next = {
        ..._room(
          host: _me,
          viewers: [],
          controls: ['ready', 'seek', 'leave', if (!solo) 'play'],
        ),
        'session': 'fresh',
        'target': 'fresh-target',
        'solo': solo,
        'position_ms': 23456,
        'group_position_ms': 23456,
        'rate_milli': 1500,
        'playing': false,
        'can_control': true,
      };
      core.push(
        seq: seq,
        room: next,
        card: _offered,
        extra: solo ? offline : {},
      );
      await tester.pump();
      expect(pipe.player, player);
      expect(pipe.calls.last.$2['playing'], false);
      expect(pipe.calls.last.$2['position_ms'], 23456);
      expect(pipe.calls.last.$2['rate_milli'], 1500);
      expect(core.asked('file'), hasLength(1));
      expect(
        find.text(solo ? 'Stop watching' : 'End for everyone'),
        findsOneWidget,
      );
      if (solo) {
        core.device.say(pipe.align());
        final (ready, answer) = core.asked('watch').last;
        expect(ready.args['action'], {'op': 'ready', 'target': 'fresh-target'});
        core.push(
          seq: answer,
          room: {
            ...next,
            'revision': 5,
            'playing': true,
            'target': 'moving-again',
            'controls': ['ready', 'seek', 'leave', 'pause'],
          },
          card: _offered,
          extra: offline,
        );
        await tester.pump();
        expect(pipe.calls.last.$2['playing'], true);
        expect(pipe.calls.last.$2['position_ms'], 23456);
        expect(find.textContaining('Watching on your own'), findsWidgets);
        expect(find.textContaining('You are hosting'), findsNothing);
        expect(find.byTooltip('Pause'), findsOneWidget);
        expect(find.textContaining('for everyone'), findsNothing);
        expect(watchView(core.store.watch, nowMs: 1000).canSeek, isTrue);
        final detached = {
          ...next,
          'revision': 5,
          'playing': true,
          'target': 'moving-again',
          'local_only': true,
          'controls': ['ready', 'seek', 'leave', 'pause'],
        };
        final removed = {
          ...offline,
          'network_read_only': 'Your membership has ended.',
          'watch_chats': [],
        };
        core.push(room: detached, card: {'access': 'revoked'}, extra: removed);
        await tester.pump();
        expect(pipe.player, player);
        expect(find.textContaining('Access ended.'), findsOneWidget);
        expect(find.text('Start a watch party'), findsNothing);
        expect(core.store.playerShown!.canReload, isFalse);
        await clickButton(tester, 'watch-action:pause');
        final (pause, reply) = core.asked('watch').last;
        expect(pause.args['action'], {'op': 'pause'});
        core.push(
          seq: reply,
          room: {
            ...detached,
            'playing': false,
            'controls': ['play', 'leave'],
          },
          card: {'access': 'revoked'},
          extra: removed,
        );
        await tester.pump();
        expect(pipe.calls.last.$2['playing'], isFalse);
        core.device.say(pipe.fail());
        await tester.pump();
        expect(
          find.textContaining('Playback stopped. This part'),
          findsOneWidget,
        );
        expect(find.byTooltip('Play'), findsNothing);
        expect(core.store.watching(TogglePressed(nowMs: 1100)), isFalse);
        expect(core.store.watching(SeekBy(1000, nowMs: 1100)), isFalse);
        expect(core.asked('file'), hasLength(1));
        await clickButton(tester, 'watch-action:leave');
        expect(core.asked('watch').last.$1.args['action'], {'op': 'leave'});
        return;
      }
      core.push(room: next, card: {'access': 'revoked'});
      await tester.pump();
      expect(pipe.count, 0);
    });
  }

  testWidgets('host loss stops playback; a fresh offer needs its own Join', (
    tester,
  ) async {
    final core = _Network();
    await core.watchAsGuest(tester);
    final before = core.asked('watch').length;
    final interruption = {
      ..._room(
        status: 'interrupted',
        controls: ['host', 'dismiss', 'resume', 'rejoin'],
      ),
      'members': [],
      'controller': null,
      'reason': 'disconnected',
    };
    core.push(
      room: interruption,
      extra: {'watch_available': false, 'watch_stream': 'offline'},
    );
    await tester.pumpAndSettle();
    expect(core.device.pipe.count, 0);
    expect(
      find.textContaining('Wait for a new invitation, then choose Join.'),
      findsOneWidget,
    );
    Iterable<String> actions() =>
        exposedIds(tester).where((id) => id.startsWith('watch-action:'));
    expect(
      actions(),
      unorderedEquals(['watch-action:close', 'watch-action:dismiss']),
    );
    core.push(room: interruption);
    await tester.pumpAndSettle();
    expect(
      actions(),
      unorderedEquals([
        'watch-action:close',
        'watch-action:dismiss',
        'watch-action:host',
      ]),
    );
    expect(find.text('Host a new room'), findsOneWidget);
    expect(
      find.textContaining('Host a new room or wait for an invitation'),
      findsOneWidget,
    );
    for (final op in ['resume', 'rejoin']) {
      expect(core.store.watching(ActionPressed(op, nowMs: 1000)), isFalse);
    }
    core.push(
      room: {
        ..._room(status: 'preview', controls: ['join', 'dismiss']),
        'session': 's2',
        'playing': true,
      },
    );
    await tester.pumpAndSettle();
    expect(core.device.pipe.count, 0);
    expect(core.asked('file'), hasLength(1));
    expect(core.asked('watch'), hasLength(before));
    await clickButton(tester, 'watch-action:join');
    final (join, seq) = core.asked('watch').skip(before).single;
    expect(join.args, {
      'session': 's2',
      'revision': 4,
      'action': {'op': 'join'},
    });
    expect(core.asked('file'), hasLength(1));
    core.push(seq: seq, room: {..._room(revision: 5), 'session': 's2'});
    expect(core.asked('file').skip(1).single.$1.args, {'action': _open});
  });

  testWidgets(
    'a preview waits for Join, then follows only verified local media',
    (tester) async {
      final preview = _room(status: 'preview', controls: ['join', 'dismiss']);
      final core = _Network()..push(room: {...preview, 'playing': true});
      final store = core.store;
      await tester.pumpWidget(LaliaApp(store: store));
      await tester.pumpAndSettle();
      expect(byId('watch-invite:$_chat'), findsOneWidget);
      expect(
        find.textContaining('Mira\u2069 · Device 1 is hosting'),
        findsOneWidget,
      );
      expect(find.textContaining('Untrusted name'), findsNothing);
      expect(core.asked('watch'), isEmpty);
      expect(core.asked('file'), isEmpty);
      expect(core.device.pipe.calls, isEmpty);
      await tester.tap(byId('watch-action:join'));
      final (join, seq) = core.asked('watch').single;
      expect(join.args, {
        'session': 's1',
        'revision': 4,
        'action': {'op': 'join'},
      });
      expect(core.asked('file'), isEmpty);
      final room = _room(revision: 5);
      core.push(
        seq: seq,
        room: room,
        card: {
          'controls': ['download'],
          'download': 'offered',
        },
      );
      await tester.pumpAndSettle();
      expect(byId('watch-fetch'), findsOneWidget);
      expect(core.asked('file'), isEmpty);
      expect(core.asked('watch'), hasLength(1));
      core.push(room: room);
      final (open, request) = core.asked('file').single;
      expect(open.args, {'action': _open});
      core.push(seq: request, room: room, path: secretPath);
      core.device.finish();
      await tester.pump();
      expect(core.device.pipe.calls.last.$1, 'target');
      expect(core.asked('watch'), hasLength(1));
      core.device.say(core.device.pipe.align());
      expect(core.asked('watch').last.$1.args, {
        'session': 's1',
        'revision': 5,
        'action': {'op': 'ready', 'target': 't1'},
      });
      core.push(room: room, card: {'access': 'revoked'});
      expect(core.device.pipe.count, 0);
      expect(store.playerShown?.texture, isNull);
    },
  );

  testWidgets(
    'requesters with colliding account and device codes stay distinct',
    (tester) async {
      final third = '3' * 64;
      final viewers = [_first, _second, third];
      final core = _Network()
        ..push(
          room: _room(
            host: _me,
            status: 'in_sync',
            viewers: viewers,
            asking: viewers,
            controls: ['grant', 'decline', 'leave'],
          ),
          extra: {
            'network_names': {
              _first: {'local_label': 'Mira', 'account': '1' * 64},
              _second: {
                'local_label': 'Mira',
                'account': '11111111${'2' * 56}',
              },
              third: {'self_name': 'Noor', 'account': null},
            },
          },
        );
      core.store.watching(const PanelOpened(_chat));
      await tester.pumpWidget(LaliaApp(store: core.store));
      await tester.pumpAndSettle();

      await clickButton(tester, 'watch-viewers');
      for (final (id, label) in [
        (_first, '\u2068Mira\u2069 · Device 1'),
        (_second, '\u2068Mira\u2069 · Device 2'),
        (third, '\u2068Noor\u2069'),
      ]) {
        expect(
          find.descendant(
            of: byId('watch-action:grant:$id'),
            matching: find.text('Give control to $label'),
          ),
          findsOneWidget,
        );
        expect(
          find.descendant(
            of: byId('watch-member:$id'),
            matching: find.textContaining(label),
          ),
          findsOneWidget,
        );
      }
      expect(find.textContaining('null /'), findsNothing);
    },
  );

  testWidgets(
    'separate control decisions target the observed requester and revision',
    (tester) async {
      final core = _Network();
      void show(int rev, {int? seq, required List<String> asking}) => core.push(
        seq: seq,
        room: _room(
          host: _me,
          revision: rev,
          status: 'in_sync',
          asking: asking,
          controls: ['grant', 'decline', 'leave', 'retry', 'resume', 'abandon'],
        ),
      );
      show(6, asking: [_first, _second]);
      final store = core.store;
      store.watching(const PanelOpened(_chat));
      await tester.pumpWidget(LaliaApp(store: store));
      await tester.pumpAndSettle();
      expect(find.textContaining('3 watching'), findsOneWidget);
      expect(find.text('You control playback'), findsOneWidget);
      expect(
        find.textContaining('Give control to \u2068Mira\u2069 · Device 2'),
        findsOneWidget,
      );
      for (final op in ['grant', 'decline']) {
        for (final id in [_first, _second]) {
          expect(byId('watch-action:$op:$id'), findsOneWidget);
        }
      }
      for (final op in ['grant', 'decline', 'retry', 'resume', 'abandon']) {
        expect(byId('watch-action:$op'), findsNothing);
        store.watching(ActionPressed(op, nowMs: 1000));
      }
      // A newer view arrived after layout but before the click.
      final grant = byId('watch-action:grant:$_second');
      await tester.ensureVisible(grant);
      await tester.pumpAndSettle();
      show(7, asking: [_second, _first]);
      await tester.tap(grant);
      expect(core.asked('watch'), isEmpty);
      await tester.pumpAndSettle();
      // The request under the pointer disappears during a press.
      final held = await tester.startGesture(
        tester.getCenter(byId('watch-action:grant:$_first')),
      );
      show(8, asking: [_second]);
      await tester.pump();
      await held.up();
      expect(core.asked('watch'), isEmpty);
      show(9, asking: [_first, _second]);
      await tester.pumpAndSettle();
      await tester.tap(grant);
      final (sent, seq) = core.asked('watch').single;
      expect(sent.args, {
        'session': 's1',
        'revision': 9,
        'action': {'op': 'grant', 'member': _second},
      });
      show(10, asking: [_first], seq: seq);
      await tester.pumpAndSettle();
      expect(grant, findsNothing);
      final decline = byId('watch-action:decline:$_first');
      await tester.ensureVisible(decline);
      await tester.pumpAndSettle();
      await tester.tap(decline);
      expect(core.asked('watch').last.$1.args, {
        'session': 's1',
        'revision': 10,
        'action': {'op': 'decline', 'member': _first},
      });
    },
  );

  testWidgets(
    'a narrow room keeps the draft and every requester reachable by Tab',
    (tester) async {
      tester.view.devicePixelRatio = 1;
      tester.view.physicalSize = const Size(320, 640);
      addTearDown(tester.view.reset);
      tester.platformDispatcher.textScaleFactorTestValue = 1.5;
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      final core = _Network()..push();
      final store = core.store;
      await tester.pumpWidget(LaliaApp(store: store));
      await tester.pumpAndSettle();
      const draft = 'Where did we stop?';
      await tester.enterText(composer(_chat), draft);
      final viewers = [for (var i = 1; i <= 8; i++) '$i' * 64];
      core.push(
        room: _room(
          host: _me,
          status: 'in_sync',
          controls: [
            'play',
            'seek',
            'set_rate',
            'pause_for_me',
            'grant',
            'decline',
            'leave',
          ],
          viewers: viewers,
          asking: viewers,
        ),
        extra: {
          'network_names': {
            for (final id in viewers)
              id: {'local_label': 'Mira', 'account': 'f' * 64},
          },
        },
      );
      store.watching(const PanelOpened(_chat));
      await tester.pumpAndSettle();
      expect(composer(_chat).hitTestable(), findsOneWidget);
      final buttons = [
        for (final id in viewers)
          for (final op in ['grant', 'decline']) 'watch-action:$op:$id',
      ];
      await tabTo(tester, 'watch-action:close');
      expect(
        await tabTo(tester, buttons.first),
        containsAllInOrder([
          'watch-surface',
          'watch-seek',
          'watch-action:play',
          'watch-action:set_rate',
        ]),
      );
      for (final id in buttons) {
        if (id != buttons.first) await pressKey(tester, LogicalKeyboardKey.tab);
        await tester.pumpAndSettle();
        expect(focusedId(), id);
        expect(byId(id).hitTestable(), findsOneWidget, reason: id);
        expect(focusActions(tester, id), 1, reason: id);
      }
      checkReach(tester, 'watch', 'many requests');
      await pressKey(tester, LogicalKeyboardKey.enter);
      expect(core.asked('watch').single.$1.args['action'], {
        'op': 'decline',
        'member': viewers.last,
      });
      await clickButton(tester, 'watch-action:close');
      await tester.pumpAndSettle();
      expect(typingGoesTo(tester, _chat), isTrue);
      expect(tester.widget<TextField>(composer(_chat)).controller!.text, draft);
      expect(store.state.conv(_chat).draft, draft);
      expect(core.asked('submit'), isEmpty);
    },
  );

  test('Safe, read-only, unlisted and ungranted views cannot enable watch', () {
    final core = _Network();
    final store = core.store;
    for (final restriction in [
      {'watch_chats': null},
      {'watch_chats': []},
      {
        'watch_chats': [safeChannel.id],
      },
      {'network_read_only': 'Membership ended'},
      {'safe_mode': 'text_only'},
      {
        'chats': [safeChannel.toJson()],
      },
    ]) {
      core.push(extra: restriction);
      store.hostFile(_key);
      expect(store.state.dialog, isNull, reason: '$restriction');
      core.push(extra: restriction, room: _room());
      store.watching(const PanelOpened(_chat));
      expect(store.watch.watches, isFalse, reason: '$restriction');
      expect(store.watch.open, isFalse);
      expect(store.watch.room, isNull);
    }
    core.push(room: {..._room(), 'chat': safeChannel.id});
    store.watching(PanelOpened(safeChannel.id));
    expect(store.watch.open, isFalse);
    expect(store.watch.room, isNull);
    for (final restriction in [
      {'watch_stream': 'offline'},
      {'watch_available': false},
    ]) {
      core.push(extra: restriction);
      store.hostFile(_key);
      core.push(
        extra: restriction,
        room: _room(status: 'preview', controls: ['join']),
      );
      store.watching(const ActionPressed('join', nowMs: 1000));
    }
    expect(core.asked('watch'), isEmpty);
    expect(core.asked('file'), isEmpty);
  });

  test('no direct commands, unsolicited playback, paired digests or URLs', () {
    final core = _Network()..push();
    final store = core.store;
    store.dispatch(
      Inject(
        Command.file(op: 'open', chat: _chat, id: _event, sender: _first),
        locating: _key,
      ),
    );
    store.dispatch(
      Inject(Command.file(op: 'download', chat: _chat, id: _event)),
    );
    store.dispatch(const Inject(Command.watchRetry()));
    store.watching(
      HostFile(chat: _chat, mediaId: _media, title: 'film', durationMs: 1),
    );
    core.push(room: {..._room(), 'playing': true});
    for (final media in [
      'blake3:$_blob',
      'general:mutable:$_blob',
      _media.toUpperCase(),
      '$_media:extra',
      'https://example.org/film',
      secretPath,
    ]) {
      core.push(
        room: _room(status: 'preview', media: media, controls: ['join']),
        path: secretPath,
      );
      store.watching(const ActionPressed('join', nowMs: 1000));
    }
    expect(core.asked('file'), isEmpty);
    expect(core.asked('watch'), isEmpty);
    expect(core.device.pipe.calls, isEmpty);
  });

  test('only the current signed offer may host, join or open', () {
    final core = _Network();
    void reject({Map<String, Object?> card = const {}, String? media}) {
      core.push(
        room: _room(status: 'preview', controls: ['join'], media: media),
        card: card,
      );
      expect(core.store.watch.room, isNull);
      expect(
        core.store.watching(const ActionPressed('join', nowMs: 1000)),
        isFalse,
      );
      core.push(
        room: _room(media: media),
        card: card,
      );
      expect(core.asked('file'), isEmpty);
    }

    for (final card in [
      {'access': 'expired'},
      {'post_id': 'other'},
      {'sender': _second},
      {
        'blob': {'id': _blob.toUpperCase(), 'size': 10},
      },
      {
        'blob': {'id': '/file', 'size': 10},
      },
    ]) {
      core.push(card: card);
      core.store.hostFile(_key);
      expect(core.store.state.dialog, isNull, reason: '$card');
      reject(card: card);
    }
    reject(media: 'general:$_second:$_blob');
    reject(media: 'general:$_event:$_first');
    expect(core.asked('watch'), isEmpty);
    // A visible, authorized file can be joined before it can be played.
    const exportOnly = {
      'controls': ['export'],
    };
    core.push(card: exportOnly);
    core.store.hostFile(_key);
    expect(core.store.state.dialog, isNull);
    core.join(card: exportOnly);
    expect(core.asked('file'), isEmpty);
    expect(core.device.pipe.calls, isEmpty);
  });

  test('recheck access, media, session and local path when open completes', () {
    for (final change in [
      {'watch_chats': []},
      {'network_read_only': 'Membership ended'},
      {'rows': []},
      {
        'watch': {..._room(), 'session': 'different'},
      },
      {'watch': _room(media: 'general:$_event:$_first')},
      {'file_path': 'https://example.org/video'},
      {'file_path': '/video/../other'},
      {'file_stamp': ''},
    ]) {
      final core = _Network()..join();
      final seq = core.asked('file').single.$2;
      core.push(room: _room(), seq: seq, path: secretPath, extra: change);
      expect(core.device.pipe.calls, isEmpty, reason: '$change');
      expect(core.asked('watch'), hasLength(1));
    }
  });

  test('a changed blob cancels a measured host preview for good', () async {
    final core = _Network()..push();
    final store = core.store;
    store.hostFile(_key);
    core.push(seq: core.asked('file').single.$2, path: secretPath);
    core.device.finish();
    await pumpEventQueue();
    expect(store.hostShown?.canConfirm, isTrue);
    core.push(
      card: {
        'blob': {'id': _second, 'size': 10},
      },
    );
    expect(core.device.pipe.count, 0);
    core.push();
    store.confirmHost();
    expect(core.asked('watch'), isEmpty);
    expect(store.hostShown, isNull);
  });
}
