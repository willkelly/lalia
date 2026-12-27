// LocalDraftFile needs the Linux private file and lock operations.
@TestOn('linux')
library;

import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:crypto/crypto.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show booleans, integers, sampled;
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/ui/drafts.dart';
import 'package:lalia/ui/drafts_io.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/hegel.dart';
import 'support/wire.dart';

const _other = Chat(id: '#other', name: 'Other', kind: 'channel');
final _network = 'a' * 64;
final _local = 'b' * 64;

Snapshot _snapshot(
  List<Chat> chats, {
  int rev = 1,
  List<Row> rows = const [],
  bool replies = false,
}) => Snapshot.fromJson({
  'rev': rev,
  'online': false,
  'network_id': _network,
  if (replies) 'replies': true,
  'local_endpoint': _local,
  'routes': <String, Object?>{},
  'rows': [for (final row in rows) row.toJson()],
  'chats': [for (final chat in chats) chat.toJson()],
});

Uint8List _pack(String body) =>
    utf8.encode('${sha256.convert(utf8.encode(body))}\n$body');

class _Disk extends LocalDraftFile {
  _Disk(super.path);

  bool full = false;

  @override
  void replace(Uint8List? contents) {
    if (full) throw DraftFailure.full;
    super.replace(contents);
  }
}

enum _Outcome { accepted, refused, unanswered }

enum _History {
  missing,
  own,
  incoming,
  remote,
  changed,
  disputed,
  unsigned,
  rejected,
  alias,
}

void main() {
  late Directory dir;
  late File saved;
  late Map<String, Object?> archive;
  final profile = _snapshot([safeChannel]).identity;
  const setting = {'setting': true};
  const composer = ['typing', 5, 1, null, setting, null];
  const metadata = [1, 'two'];
  const copy = ['earlier', 0, 4, 'reply', metadata, false];
  const entry = {
    'chat': '#other',
    'drafts': [composer, copy],
    'future': {
      'value': [null, '🦊'],
    },
  };

  setUp(() {
    dir = Directory.systemTemp.createTempSync('chat-drafts-');
    addTearDown(() => dir.deleteSync(recursive: true));
    final file = LocalDraftFile(dir.path);
    final (path, _) = file.open(profile);
    saved = File('$path.drafts/saved');
    archive = {
      'profile': path,
      'genesis': _network,
      'local': _local,
      'chats': [entry],
      'extension': ['future', null],
    };
    file.replace(_pack(jsonEncode(archive)));
    file.close();
  });

  Future<Store> open(
    List<Chat> chats, {
    bool healthy = true,
    int submits = 0,
    List<Row> rows = const [],
    bool replies = false,
  }) async {
    final wire = Wire(ReferenceMachine())..hold = true;
    final store = Store(
      wire,
      clientId: 'test',
      drafts: SessionDrafts(DraftWorker(dir.path)),
    )..dispatch(CoreSnapshot(_snapshot(chats, rows: rows, replies: replies)));
    addTearDown(() async {
      await store.close();
      await wire.close();
      expect(wire.ops('submit'), hasLength(submits));
    });
    expect(await store.flushDrafts(), healthy, reason: store.draftError);
    return store;
  }

  Object? read() => jsonDecode(saved.readAsStringSync().substring(65));

  test('closing during recall saves only the displaced draft', () async {
    final store = await open([generalChannel]);
    const chat = '#general';
    store.dispatch(const SelectChat(chat));
    store.dispatch(const DraftChanged(chat, '/help msg', 9, 9));
    store.dispatch(const Submit(chat));
    store.dispatch(const Escape());
    store.dispatch(const DraftChanged(chat, 'unfinished', 7, 2));
    store.dispatch(const RecallCommand(chat, older: true));
    expect(store.state.conv(chat).draft, '/help msg');
    await store.close();
    expect(jsonEncode(read()), isNot(contains('/help msg')));
    final next = await open([generalChannel]);
    next.dispatch(const SelectChat(chat));
    next.dispatch(const RecallCommand(chat, older: true));
    final c = next.state.conv(chat);
    expect((c.draft, c.selBase, c.selExtent), ('unfinished', 7, 2));
  });

  test('a mixed identity opens no draft file', () {
    List<String> files() => [for (final f in dir.listSync()) f.path]..sort();
    final before = files();
    final file = LocalDraftFile(dir.path);
    addTearDown(file.close);
    expect(
      () => file.open((
        simulated: false,
        localEndpoint: _local,
        remoteEndpoint: _network,
        networkId: _network,
      )),
      throwsA(DraftFailure.identity),
    );
    expect(files(), before);
  });

  for (final (kind, id) in [
    ('Discord', '#discord-9007199254740993-18446744073709551615'),
    ('native', '#native-${'a' * 64}'),
  ]) {
    test(
      'a revoked $kind draft reopens locally without a subscription',
      () async {
        final source = Chat(
          id: id,
          name: '#lobby',
          kind: 'channel',
          encrypted: true,
        );
        Snapshot view(int rev, {bool listed = false}) => Snapshot.fromJson({
          ..._snapshot([safeChannel], rev: rev).toJson(),
          if (listed) 'chats': [safeChannel.toJson(), source.toJson()],
          if (kind == 'native') 'native_channels': true,
          if (kind == 'Discord')
            'discord_channels': <String, Object?>{
              if (listed)
                id: {'loaded': false, 'count': 0, 'older': null, 'newer': null},
            },
        });
        final wire = Wire(ReferenceMachine())..hold = true;
        addTearDown(wire.close);
        Future<Store> start(Snapshot snapshot) async {
          final store = Store(
            wire,
            clientId: 'test',
            drafts: SessionDrafts(DraftWorker(dir.path)),
          )..dispatch(CoreSnapshot(snapshot));
          addTearDown(store.close);
          expect(await store.flushDrafts(), isTrue);
          return store;
        }

        final first = await start(view(1, listed: true));
        first.dispatch(SelectChat(id));
        first.dispatch(DraftChanged(id, 'private', 5, 2));
        first.dispatch(CoreSnapshot(view(2)));
        await first.close();
        wire.sent.clear();

        final next = await start(view(1));
        expect(next.state.name(id), 'Unavailable conversation');
        expect(next.state.listed(id), isFalse);
        expect(next.state.activeChat, isNull);
        next.dispatch(SelectChat(id));
        expect(next.state.activeChat, id);
        expect(next.state.canSendText(id), isFalse);
        next.dispatch(Submit(id));
        final c = next.state.conv(id);
        expect((c.draft, c.selBase, c.selExtent), ('private', 5, 2));
        expect(next.state.pending, isEmpty);
        next.dispatch(DraftChanged(id, 'edited', 3, 1));
        await next.close();
        expect(wire.sent.single['discord_channels'], isEmpty);

        final again = await start(view(1));
        expect(again.state.conv(id).draft, 'edited');
        again.dispatch(SelectChat(id));
        again.dispatch(DraftChanged(id, 'latest', 2, 1));
        again.dispatch(CoreSnapshot(view(2, listed: true)));
        expect(again.state.name(id), source.name);
        expect(again.state.conv(id).draft, 'latest');
        expect(again.state.conv(id).otherDrafts, isEmpty);
        expect(again.state.canSendText(id), kind == 'native');
      },
    );
  }

  test(
    'a missing chat survives another save and restores once on return',
    () async {
      final hidden = [
        entry,
        for (final id in [
          '#discord-1',
          '#discord-01-2',
          '#discord-0-2',
          '#discord-1-0',
          '#discord-1-18446744073709551616',
          '#discord-1-2-extra',
        ])
          {...entry, 'chat': id},
      ];
      saved.writeAsBytesSync(_pack(jsonEncode({...archive, 'chats': hidden})));
      final first = await open([safeChannel]);
      expect(first.state.convs.keys, [safeChannel.id]);
      expect(first.state.conv(safeChannel.id).hasDraft, isFalse);
      expect(first.state.conv(safeChannel.id).otherDrafts, isEmpty);
      first.dispatch(const DraftChanged('#safe-mode', 'new', 1, 2));
      await first.close();
      expect(read(), {
        ...archive,
        'chats': [
          ...hidden,
          {
            'chat': '#safe-mode',
            'drafts': [
              ['new', 1, 2, null],
            ],
          },
        ],
      });

      final next = await open([safeChannel]);
      expect(next.state.conv(safeChannel.id).draft, 'new');
      expect(next.state.convs, isNot(contains(_other.id)));
      next.dispatch(CoreSnapshot(_snapshot([safeChannel, _other], rev: 2)));
      final c = next.state.conv(_other.id);
      expect((c.draft, c.selBase, c.selExtent), ('typing', 5, 1));
      expect(c.otherDrafts.single, (
        text: 'earlier',
        base: 0,
        extent: 4,
        quote: 'reply',
      ));
      next.dispatch(const DraftChanged('#other', 'edited', 6, 6));
      next.dispatch(CoreSnapshot(_snapshot([safeChannel, _other], rev: 3)));
      expect(next.state.conv(_other.id).draft, 'edited');
      expect(next.state.conv(_other.id).otherDrafts, hasLength(1));
      expect(next.state.pending, isEmpty);
    },
  );

  test('extensions stay with each copy through edits and rotation', () async {
    final store = await open([_other]);
    store.dispatch(const SelectChat('#other'));
    store.dispatch(const DraftChanged('#other', 'edited', 1, 3));
    store.dispatch(const NextDraft('#other'));
    expect(store.state.conv(_other.id).draft, 'earlier');
    await store.close();
    expect(read(), {
      ...archive,
      'chats': [
        {
          ...entry,
          'drafts': [
            copy,
            ['edited', 1, 3, null, setting, null],
          ],
        },
      ],
    });
  });

  test(
    'clearing the last draft keeps chat extensions across restart',
    () async {
      final single = {
        ...entry,
        'drafts': [
          ['clear me', 0, 0, null],
        ],
      };
      saved.writeAsBytesSync(
        _pack(
          jsonEncode({
            ...archive,
            'chats': [single],
          }),
        ),
      );
      final first = await open([_other]);
      first.dispatch(const DraftChanged('#other', '', 0, 0));
      await first.close();
      final next = await open([_other]);
      expect(next.state.conv(_other.id).hasDraft, isFalse);
      expect(next.state.conv(_other.id).otherDrafts, isEmpty);
      next.dispatch(const DraftChanged('#other', 'again', 2, 3));
      await next.close();
      expect(read(), {
        ...archive,
        'chats': [
          {
            ...entry,
            'drafts': [
              ['again', 2, 3, null],
            ],
          },
        ],
      });
    },
  );

  test(
    'an unanswered post keeps its extensions separate from later typing',
    () async {
      final store = await open([_other], submits: 1);
      store.dispatch(const SelectChat('#other'));
      store.dispatch(const Submit('#other'));
      store.dispatch(const DraftChanged('#other', 'new', 1, 1));
      expect(await store.flushDrafts(), isTrue);
      expect(store.state.pending, hasLength(1));
      final expected = {
        ...archive,
        'chats': [
          {
            ...entry,
            'drafts': [
              ['new', 1, 1, null],
              copy,
              ['typing', 6, 6, null, setting, null, isA<List<Object?>>()],
            ],
          },
        ],
      };
      expect(read(), expected);
      store.dispatch(const CoreStopped('lost'));
      await store.close();
      expect(read(), expected);
      final next = await open([_other]);
      expect(next.state.pending, isEmpty);
      expect(next.state.conv(_other.id).otherDrafts.map((d) => d.text), [
        'earlier',
        'typing',
      ]);
    },
  );

  test(
    'duplicate and stale submission markers cannot discard a copy',
    () async {
      final first = await open([_other], submits: 1);
      first.dispatch(const SelectChat('#other'));
      first.dispatch(const Submit('#other'));
      final id = first.state.pending.values.single.id;
      expect(await first.flushDrafts(), isTrue);
      await first.close();
      final row = Row(
        chat: _other.id,
        id: id,
        eventId: 'e' * 64,
        author: localMember,
        text: 'typing',
        status: 'sent',
      );
      if (read() case {
        'chats': [{'drafts': [final List<Object?> submitted, _]}],
      }) {
        // An older client may have duplicated a copy or edited its payload
        // while preserving our opaque extension.
        for (final alternate in ['typing', 'another']) {
          final changed = [alternate, ...submitted.skip(1)];
          saved.writeAsBytesSync(
            _pack(
              jsonEncode({
                ...archive,
                'chats': [
                  {
                    ...entry,
                    'drafts': [composer, submitted, changed, copy],
                  },
                ],
              }),
            ),
          );
          final next = await open([_other], rows: [row]);
          final c = next.state.conv(_other.id);
          expect(c.draft, 'typing');
          expect(c.otherDrafts.map((d) => d.text), [
            'typing',
            alternate,
            'earlier',
          ]);
          next.dispatch(const SelectChat('#other'));
          next.dispatch(const NextDraft('#other'));
          await next.close();
          final again = await open([_other], rows: [row]);
          expect(again.state.conv(_other.id).draft, 'typing');
          expect(again.state.conv(_other.id).otherDrafts.map((d) => d.text), [
            alternate,
            'earlier',
            'typing',
          ]);
          await again.close();
        }
      } else {
        fail('Missing submitted copy');
      }
    },
  );

  test(
    'a push during retry can confirm the original, but not later typing',
    () async {
      final first = await open([safeChannel], submits: 1);
      const chat = '#safe-mode';
      first.dispatch(const SelectChat(chat));
      first.dispatch(const DraftChanged(chat, 'signed', 1, 0));
      first.dispatch(const Submit(chat));
      final id = first.state.pending.values.single.id;
      expect(await first.flushDrafts(), isTrue);
      await first.close();
      final next = await open([safeChannel]);
      next.dispatch(const SelectChat(chat));
      next.dispatch(const NextDraft(chat));
      next.dispatch(const Submit(chat));
      next.dispatch(const DraftChanged(chat, 'signed', 2, 1));
      final row = Row(
        chat: chat,
        id: id,
        eventId: 'e' * 64,
        author: localMember,
        text: 'signed',
        status: 'queued',
      );
      next.dispatch(
        CoreSnapshot(_snapshot([safeChannel], rev: 2, rows: [row])),
      );
      expect(await next.flushDrafts(), isTrue);
      expect(next.state.pending, isEmpty);
      await next.close();
      final last = await open([safeChannel]);
      final c = last.state.conv(chat);
      expect((c.draft, c.selBase, c.selExtent), ('signed', 2, 1));
      expect(c.otherDrafts, isEmpty);
    },
  );

  test('changing only the reply target starts a different post', () async {
    saved.deleteSync();
    const chat = '#general';
    final original = '1' * 64;
    final replacement = '2' * 64;
    final targets = [
      for (final (id, event) in [
        ('original', original),
        ('replacement', replacement),
      ])
        Row(
          chat: chat,
          id: id,
          eventId: event,
          author: 'c' * 64,
          text: id,
          status: 'received',
        ),
    ];
    final first = await open(
      [generalChannel],
      replies: true,
      rows: targets,
      submits: 1,
    );
    first.dispatch(const SelectChat(chat));
    first.dispatch(const DraftChanged(chat, 'answer', 6, 6));
    first.dispatch(Reply(chat, original));
    first.dispatch(const Submit(chat));
    expect(await first.flushDrafts(), isTrue);
    final sent = first.state.pending.values.single;
    expect(sent.quote, original);
    await first.close();

    final next = await open(
      [generalChannel],
      replies: true,
      rows: targets,
      submits: 1,
    );
    next.dispatch(const SelectChat(chat));
    next.dispatch(const NextDraft(chat));
    expect(next.state.conv(chat).quote, original);
    next.dispatch(Reply(chat, replacement));
    next.dispatch(const Submit(chat));
    expect(await next.flushDrafts(), isTrue);
    final reply = next.state.pending.values.single;
    expect(reply.id, isNot(sent.id));
    expect(reply.draft, sent.draft);
    expect(reply.quote, replacement);
  });

  test(
    'a reused client ID cannot acknowledge or retry another General reply',
    () async {
      const chat = '#general';
      final event = '1' * 64;
      final parent = Row(
        chat: chat,
        id: 'question',
        eventId: event,
        author: 'c' * 64,
        text: 'question',
        status: 'received',
      );
      final first = await open(
        [generalChannel],
        replies: true,
        rows: [parent],
        submits: 1,
      );
      first.dispatch(const SelectChat(chat));
      first.dispatch(Reply(chat, event));
      first.dispatch(const DraftChanged(chat, 'answer', 6, 6));
      first.dispatch(const Submit(chat));
      expect(await first.flushDrafts(), isTrue);
      final sent = first.state.pending.entries.single;
      Row echo(String? target) => Row(
        chat: chat,
        id: sent.value.id,
        eventId: '3' * 64,
        author: localMember,
        text: 'answer',
        status: 'queued',
        replyEvent: target,
      );
      final other = echo('2' * 64);
      first.dispatch(
        CoreSnapshot(
          Snapshot.fromJson({
            ..._snapshot(
              [generalChannel],
              rev: 2,
              rows: [parent, other],
            ).toJson(),
            'seq': sent.key,
          }),
        ),
      );
      expect(first.state.conv(chat).otherDrafts.single.quote, event);
      await first.close();

      final savedCopy = saved.readAsBytesSync();
      for (final conflict in [other, echo(null)]) {
        saved.writeAsBytesSync(savedCopy);
        final retry = await open(
          [generalChannel],
          replies: true,
          rows: [parent, conflict],
          submits: 1,
        );
        retry.dispatch(const SelectChat(chat));
        retry.dispatch(const NextDraft(chat));
        retry.dispatch(const Submit(chat));
        expect(await retry.flushDrafts(), isTrue);
        final retried = retry.state.pending.values.single;
        expect(retried.quote, event);
        expect(retried.id, isNot(sent.value.id));
        await retry.close();
      }
      saved.writeAsBytesSync(savedCopy);
      final confirmed = await open([generalChannel], rows: [echo(event)]);
      expect(confirmed.state.conv(chat).otherDrafts, isEmpty);
      expect(confirmed.state.conv(chat).hasDraft, isFalse);
    },
  );

  test(
    'the signed row matches the wire text of an incomplete surrogate',
    () async {
      const chat = '#safe-mode';
      final first = await open([safeChannel], submits: 1);
      first.dispatch(const SelectChat(chat));
      first.dispatch(const DraftChanged(chat, 'lost \ud800', 0, 0));
      first.dispatch(const Submit(chat));
      expect(await first.flushDrafts(), isTrue);
      final id = first.state.pending.values.single.id;
      await first.close();
      final row = Row(
        chat: chat,
        id: id,
        eventId: 'e' * 64,
        author: localMember,
        text: 'lost \ufffd',
        status: 'queued',
      );
      final next = await open([safeChannel], rows: [row]);
      expect(next.state.conv(chat).otherDrafts, isEmpty);
      expect(next.state.conv(chat).hasDraft, isFalse);
    },
  );

  test('an explicit retry of a rejected row gets a fresh ID', () async {
    const chat = '#safe-mode';
    final first = await open([safeChannel], submits: 1);
    first.dispatch(const SelectChat(chat));
    first.dispatch(const DraftChanged(chat, 'same', 0, 0));
    first.dispatch(const Submit(chat));
    expect(await first.flushDrafts(), isTrue);
    final id = first.state.pending.values.single.id;
    await first.close();
    final next = await open(
      [safeChannel],
      rows: [
        Row(
          chat: chat,
          id: id,
          author: localMember,
          text: 'same',
          status: 'rejected',
        ),
      ],
      submits: 1,
    );
    next.dispatch(const SelectChat(chat));
    next.dispatch(const NextDraft(chat));
    next.dispatch(const Submit(chat));
    expect(await next.flushDrafts(), isTrue);
    expect(next.state.pending.values.single.id, isNot(id));
  });

  test('an uncertain retry stays recoverable until a signed match', () async {
    const chat = '#safe-mode';
    final first = await open([safeChannel], submits: 1);
    first.dispatch(const SelectChat(chat));
    first.dispatch(const DraftChanged(chat, 'same', 0, 0));
    first.dispatch(const Submit(chat));
    expect(await first.flushDrafts(), isTrue);
    final id = first.state.pending.values.single.id;
    await first.close();

    Row post({String? event, bool disputed = false}) => Row(
      chat: chat,
      id: id,
      eventId: event,
      disputed: disputed,
      author: localMember,
      text: 'same',
      status: 'queued',
    );
    final next = await open([safeChannel], rows: [post()], submits: 1);
    next.dispatch(const SelectChat(chat));
    next.dispatch(const NextDraft(chat));
    next.dispatch(const Submit(chat));
    expect(await next.flushDrafts(), isTrue);
    final retry = next.state.pending.entries.single;
    expect(retry.value.id, id);
    final event = 'e' * 64;
    final disputed = post(event: event, disputed: true);
    next.dispatch(
      CoreSnapshot(
        Snapshot.fromJson({
          ..._snapshot([safeChannel], rev: 2, rows: [disputed]).toJson(),
          'seq': retry.key,
        }),
      ),
    );
    expect(next.state.conv(chat).otherDrafts.single.text, 'same');
    await next.close();
    final last = await open([safeChannel], rows: [disputed]);
    expect(last.state.conv(chat).otherDrafts.single.text, 'same');
    last.dispatch(
      CoreSnapshot(
        _snapshot([safeChannel], rev: 2, rows: [post(event: event)]),
      ),
    );
    expect(last.state.conv(chat).otherDrafts, isEmpty);
  });

  test(
    'a journal failure can leave a signed position behind a refusal',
    () async {
      const chat = '#safe-mode';
      final first = await open([safeChannel], submits: 1);
      first.dispatch(const SelectChat(chat));
      first.dispatch(const DraftChanged(chat, 'original', 0, 0));
      first.dispatch(const Submit(chat));
      expect(await first.flushDrafts(), isTrue);
      final sent = first.state.pending.entries.single;
      first.dispatch(
        CoreSnapshot(
          Snapshot.fromJson({
            ...first.state.core.toJson(),
            'rev': 2,
            'seq': sent.key,
            'error': 'Journal write failed',
            'network_read_only': 'Reopen this network',
          }),
        ),
      );
      expect(first.state.conv(chat).draft, 'original');
      await first.close();

      final retry = await open([safeChannel], submits: 1);
      retry.dispatch(const SelectChat(chat));
      retry.dispatch(const Submit(chat));
      final second = retry.state.pending.entries.single;
      expect(second.value.id, sent.value.id);
      expect(await retry.flushDrafts(), isTrue);
      // A conflicting row in the retry's own reply is not proof either.
      final conflict = Row(
        chat: chat,
        id: sent.value.id,
        eventId: 'e' * 64,
        author: localMember,
        text: 'different',
        status: 'sent',
      );
      retry.dispatch(
        CoreSnapshot(
          Snapshot.fromJson({
            ..._snapshot([safeChannel], rev: 2, rows: [conflict]).toJson(),
            'seq': second.key,
          }),
        ),
      );
      await retry.close();

      final editing = await open([safeChannel], submits: 1);
      editing.dispatch(const SelectChat(chat));
      editing.dispatch(const NextDraft(chat));
      expect(editing.state.conv(chat).draft, 'original');
      editing.dispatch(const DraftChanged(chat, 'different', 3, 1));
      editing.dispatch(
        CoreSnapshot(_snapshot([safeChannel], rev: 2, rows: [conflict])),
      );
      expect(editing.state.conv(chat).draft, 'different');
      editing.dispatch(const Submit(chat));
      expect(editing.state.pending.values.single.id, isNot(sent.value.id));
      expect(await editing.flushDrafts(), isTrue);
    },
  );

  test('an overtaken refusal cannot turn a retry into a second post', () async {
    const chat = '#safe-mode';
    final store = await open([safeChannel], submits: 1);
    store.dispatch(const SelectChat(chat));
    store.dispatch(const DraftChanged(chat, 'signed', 0, 0));
    store.dispatch(const Submit(chat));
    expect(await store.flushDrafts(), isTrue);
    final sent = store.state.pending.entries.single;
    final row = Row(
      chat: chat,
      id: sent.value.id,
      eventId: 'e' * 64,
      author: localMember,
      text: 'signed',
      status: 'queued',
    );
    store.dispatch(CoreSnapshot(_snapshot([safeChannel], rev: 3, rows: [row])));
    expect(store.state.pending, hasLength(1));
    store.dispatch(
      CoreSnapshot(
        Snapshot.fromJson({
          ..._snapshot([safeChannel], rev: 2).toJson(),
          'seq': sent.key,
          'error': 'Journal write failed',
        }),
      ),
    );
    store.dispatch(const Submit(chat));
    expect(await store.flushDrafts(), isTrue);
    expect(store.state.conv(chat).hasDraft, isFalse);
    expect(store.state.pending, isEmpty);
  });

  test('a moved checkpoint needs no discard until there is new work', () async {
    const discord = '#discord-1-2';
    final original = _pack(
      jsonEncode({
        ...archive,
        'profile': '/old/profile',
        'chats': [
          entry,
          {...entry, 'chat': discord},
        ],
      }),
    );
    saved.writeAsBytesSync(original);
    final first = await open([safeChannel, _other], healthy: false);
    expect(first.draftError, contains('another network or profile'));
    expect(first.state.conv(_other.id).hasDraft, isFalse);
    expect(first.state.chat(discord), isNull);
    expect(await first.requestExit(), isTrue);
    expect(saved.readAsBytesSync(), original);

    final next = await open([safeChannel, _other], healthy: false);
    expect(next.canSetAside, isTrue);
    next.dispatch(const DraftChanged('#other', 'new', 3, 3));
    next.dispatch(const SelectChat('#safe-mode'));
    next.dispatch(const OpenPicker());
    expect(next.state.dialog, isA<PickerDialog>());
    expect(await next.requestExit(), isFalse);
    expect(next.exitWarning, isNull);
    next.dispatch(const Escape());
    expect(await next.requestExit(), isFalse);
    expect(next.state.dialog, isA<DraftsDialog>());
    expect(next.state.conv(_other.id).draft, 'new');
    expect(await next.requestExit(button: 'Open account setup'), isFalse);
    expect(saved.readAsBytesSync(), original);
  });

  test('a pending send alone needs review after moving a profile', () async {
    final original = _pack(jsonEncode({...archive, 'profile': '/old/profile'}));
    saved.writeAsBytesSync(original);
    final store = await open([safeChannel], healthy: false, submits: 1);
    store.dispatch(const SelectChat('#safe-mode'));
    store.dispatch(const DraftChanged('#safe-mode', 'fresh', 5, 5));
    store.dispatch(const Submit('#safe-mode'));
    expect(store.state.conv(safeChannel.id).hasDraft, isFalse);
    expect(store.state.pending.values.single.draft, 'fresh');
    expect(await store.requestExit(), isFalse);
    expect(store.state.dialog, isA<DraftsDialog>());
    expect(saved.readAsBytesSync(), original);
  });

  test(
    'damage warns without blocking Send or replacing the original',
    () async {
      final broken = saved.readAsBytesSync()..last ^= 1;
      saved.writeAsBytesSync(broken);
      final store = await open(
        [safeChannel, _other],
        healthy: false,
        submits: 1,
      );
      expect(store.draftError, contains('damaged'));
      expect(store.draftError, contains('still send'));
      expect(store.draftError, contains('Pending and unsent posts'));
      expect(store.draftError, contains('lost when you close'));
      expect(store.canSetAside, isTrue);
      expect(store.state.conv(_other.id).hasDraft, isFalse);
      store.dispatch(const SelectChat('#safe-mode'));
      store.dispatch(const DraftChanged('#safe-mode', 'fresh', 1, 1));
      store.dispatch(const Submit('#safe-mode'));
      expect(store.state.dialog, isNull);
      expect(store.state.pending.values.single.draft, 'fresh');
      store.dispatch(const DraftChanged('#safe-mode', 'newer', 2, 1));
      store.dispatch(const CoreStopped('lost reply'));
      expect(await store.flushDrafts(), isFalse);
      expect(store.state.conv(safeChannel.id).otherDrafts.single.text, 'fresh');
      expect(await store.requestExit(), isFalse);
      expect(saved.readAsBytesSync(), broken);
      store.setDraftsAside();
      expect(await store.flushDrafts(), isTrue);
      expect(File(store.draftBackup!).readAsBytesSync(), broken);
      await store.close();
      final next = await open([safeChannel, _other]);
      expect(next.state.conv(safeChannel.id).draft, 'newer');
      expect(next.state.conv(safeChannel.id).otherDrafts.single.text, 'fresh');
      expect(next.state.conv(_other.id).hasDraft, isFalse);
    },
  );

  property(
    'a lost reply reconciles only its signed post or retries on explicit Send',
    (tc) async {
      saved.writeAsBytesSync(_pack(jsonEncode(archive)));
      const chat = '#safe-mode';
      final count = tc.draw(integers(min: 1, max: 5));
      final posts = [
        for (var i = 0; i < count; i++)
          tc.draw(booleans()) ? 'same 🐈' : 'post $i',
      ];
      final wire = Wire(ReferenceMachine())..hold = true;
      Store start(String prefix, List<Row> rows) => Store(
        wire,
        clientId: prefix,
        drafts: SessionDrafts(NetworkDraftStorage(_Disk(dir.path))),
      )..dispatch(CoreSnapshot(_snapshot([safeChannel], rows: rows)));
      var store = start('first', []);
      try {
        expect(await store.flushDrafts(), isTrue);
        store.dispatch(const SelectChat(chat));
        for (final text in posts) {
          store.dispatch(DraftChanged(chat, text, 0, 0));
          store.dispatch(const Submit(chat));
        }
        store.dispatch(const DraftChanged(chat, 'newer', 3, 1));
        if (tc.draw(booleans())) store.dispatch(const CoreStopped('lost'));
        await store.close();
        final sent = wire.ops('submit');
        expect(sent, hasLength(count));
        final rows = <Row>[];
        final keep = <(int, _History)>[];
        for (final (i, command) in sent.indexed) {
          final id = command['id'];
          if (id is! String) fail('Missing client ID');
          final history = tc.draw(sampled(_History.values));
          if (history != _History.own) keep.add((i, history));
          if (history == _History.missing) continue;
          final event = '$i' * 64;
          final remote = 'c' * 64;
          final incoming =
              history == _History.incoming || history == _History.remote;
          rows.add(
            Row(
              chat: chat,
              id: switch (history) {
                _History.alias => 'event:$event',
                _History.remote => '$remote:$id',
                _ => id,
              },
              eventId: history == _History.unsigned ? null : event,
              disputed: history == _History.disputed,
              author: incoming ? remote : localMember,
              status: history == _History.rejected
                  ? 'rejected'
                  : incoming
                  ? 'received'
                  : 'queued',
              text: history == _History.changed ? 'different' : posts[i],
            ),
          );
        }
        final late = tc.draw(booleans());
        store = start(
          tc.draw(booleans()) ? 'first' : 'restart',
          late ? [] : rows,
        );
        expect(await store.flushDrafts(), isTrue);
        if (late) {
          store.dispatch(
            CoreSnapshot(_snapshot([safeChannel], rev: 2, rows: rows)),
          );
        }
        final c = store.state.conv(chat);
        expect((c.draft, c.selBase, c.selExtent), ('newer', 3, 1));
        expect(c.otherDrafts.map((d) => d.text), [
          for (final (i, _) in keep) posts[i],
        ]);
        expect(store.state.pending, isEmpty);
        expect(wire.ops('submit'), sent);
        store.dispatch(const SelectChat(chat));
        final allocated = {for (final cmd in sent) cmd['id']};
        for (final (i, history) in keep) {
          store.dispatch(const NextDraft(chat));
          expect(store.state.conv(chat).draft, posts[i]);
          final edit = tc.draw(booleans());
          final text = edit ? '${posts[i]} edited' : posts[i];
          store.dispatch(DraftChanged(chat, text, 1, 0));
          store.dispatch(const Submit(chat));
          final retry = wire.ops('submit').last;
          expect(retry['text'], text);
          if (!edit &&
              history != _History.incoming &&
              history != _History.rejected &&
              history != _History.changed) {
            expect(retry['id'], sent[i]['id']);
          } else {
            expect(allocated.add(retry['id']), isTrue);
          }
        }
        expect(wire.ops('submit'), hasLength(count + keep.length));
        expect(await store.flushDrafts(), isTrue);
      } finally {
        await store.close();
        await wire.close();
      }
    },
    testCases: 60,
  );

  property(
    'only confirmed posts disappear through disk failure and restart',
    (tc) async {
      saved.writeAsBytesSync(_pack(jsonEncode(archive)));
      final disk = _Disk(dir.path);
      final wire = Wire(ReferenceMachine())..hold = true;
      final initial = _snapshot([safeChannel]);
      final store = Store(
        wire,
        clientId: 'burst',
        drafts: SessionDrafts(NetworkDraftStorage(disk)),
      )..dispatch(CoreSnapshot(initial));
      final keep = <String>[];
      const chat = '#safe-mode';
      try {
        expect(await store.flushDrafts(), isTrue);
        store.dispatch(const SelectChat(chat));
        final count = tc.draw(integers(min: 1, max: 6));
        final failAt = tc.draw(integers(min: 0, max: count - 1));
        final posts = [for (var i = 0; i < count; i++) 'post $i 🐈'];
        late Uint8List before;
        for (final (i, text) in posts.indexed) {
          store.dispatch(DraftChanged(chat, text, 0, 0));
          if (i == failAt) {
            before = saved.readAsBytesSync();
            disk.full = true;
          }
          store.dispatch(const Submit(chat));
        }
        store.dispatch(const DraftChanged(chat, 'unsent', 4, 1));
        expect(store.draftError, contains('No room'));
        final sent = wire.ops('submit');
        expect(sent.map((c) => c['text']), posts);

        // Any subset of replies can be lost or overtaken by a push.
        // A push alone never settles even an exact client ID match.
        final rows = <Map<String, Object?>>[];
        var rev = initial.rev;
        final order = List.generate(count, (i) => i);
        for (final i in tc.draw(booleans()) ? order : order.reversed) {
          final outcome = tc.draw(sampled(_Outcome.values));
          if (outcome != _Outcome.accepted) keep.add(posts[i]);
          if (outcome != _Outcome.refused) {
            final id = sent[i]['id'];
            if (id is! String) fail('Missing client ID');
            rows.add(
              Row(
                chat: chat,
                id: id,
                eventId: '$i' * 64,
                author: localMember,
                status: 'queued',
                text: posts[i].toUpperCase(),
              ).toJson(),
            );
          }
          final reply = Snapshot.fromJson({
            ...initial.toJson(),
            'rev': ++rev,
            'seq': sent[i]['seq'],
            'rows': rows,
            if (outcome == _Outcome.refused) 'error': 'No permission to post',
          });
          final push = Snapshot.fromJson({
            ...initial.toJson(),
            'rev': ++rev,
            'rows': rows,
          });
          store.dispatch(CoreSnapshot(push));
          if (outcome != _Outcome.unanswered) {
            store.dispatch(CoreSnapshot(reply));
          }
        }
        expect(saved.readAsBytesSync(), before);
        disk.full = false;
        expect(await store.flushDrafts(), isTrue);
        expect(wire.ops('submit'), sent);
      } finally {
        await store.close();
        await wire.close();
      }
      final next = await open([safeChannel]);
      final c = next.state.conv(chat);
      expect((c.draft, c.selBase, c.selExtent), ('unsent', 4, 1));
      expect(c.otherDrafts.map((d) => d.text), unorderedEquals(keep));
      expect(next.state.pending, isEmpty);
      await next.close();
    },
    testCases: 40,
  );

  test(
    'a valid checksum cannot excuse malformed entries or allow overwrite',
    () {
      final valid = jsonEncode(archive);
      for (final body in [
        valid.replaceFirst('"future":', '"future":1,"future":'),
        jsonEncode({
          ...archive,
          'chats': [entry, entry],
        }),
        for (final invalid in [
          ['short', 1, 1],
          ['wrong quote', 1, 1, 2, 'extra'],
          ['invalid selection', -1, 0, null, 'extra'],
        ])
          jsonEncode({
            ...archive,
            'chats': [
              {
                ...entry,
                'drafts': [composer, invalid],
              },
            ],
          }),
      ]) {
        final bytes = _pack(body);
        saved.writeAsBytesSync(bytes);
        final writer = NetworkDraftStorage(LocalDraftFile(dir.path));
        try {
          expect(() => writer.open(profile), throwsA(DraftFailure.corrupt));
          expect(
            () => writer.replace(const DraftCheckpoint()),
            throwsA(isA<DraftFailure>()),
          );
          expect(saved.readAsBytesSync(), bytes);
        } finally {
          writer.close();
        }
      }
    },
  );
}
