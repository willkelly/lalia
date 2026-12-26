// What the app accepts of files in a snapshot, and the lines it sends
// about them (doc/files.md, doc/sim-files.md).

import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/protocol.dart';

import 'support/hegel.dart';

/// The answer of the real core to `{"op":"file_offer","seq":3}`, but
/// for its chats and notes.
const offered = '''
{"chats":[],"error":null,"file_max_bytes":8589934592,"file_peer":"mira","files":[{"access":"open","blob":{"id":"c2ba19d8f99ad87f7d4879aa86e4c2e5020ae5e3982cf7b3fcf481094ce51b81","size":25165824},"bytes":0,"can_approve":false,"chat":"#dev","controls":["download"],"download":"offered","failure":null,"filename":"case.zip","id":"case","outgoing":false,"recipient":"will","recorder":"will","recorder_online":true,"refusal":null,"retention":"unrequested","retryable":false,"saved_bytes":null,"sender":"mira","sender_online":true,"source_status":"allowed","waiting_for":null}],"online":false,"rev":1,"rows":[{"attempt":0,"author":"mira","chat":"#dev","device":false,"file":{"id":"case","sender":"mira"},"history":false,"id":"mira:file-f354e74c49d40914422e7be9b1e30a7f9df1cfe6b6ba786642b3e30e98b1f540","peer":false,"reactions":{},"reason":null,"reply":null,"status":"received","text":"case.zip","ts":0}],"seq":3,"simulated":true}
''';

Map<String, Object?> object(Object? value) => switch (value) {
  final Map<String, Object?> j => j,
  _ => throw StateError('$value is no object'),
};

Map<String, Object?> sample() => object(jsonDecode(offered));

Map<String, Object?> only(Object? list) => switch (list) {
  [final one] => object(one),
  _ => throw StateError('$list is not a list of one'),
};

Map<String, Object?> card(Map<String, Object?> j) => only(j['files']);

/// What the sample's one row says of its file.
Map<String, Object?> ref(Map<String, Object?> j) =>
    object(only(j['rows'])['file']);

Snapshot decode(Map<String, Object?> j) => Snapshot.decode(jsonEncode(j));

void main() {
  test('what the core says of a file survives decoding unchanged', () {
    final s = Snapshot.decode(offered);
    expect(s.toJson(), sample());
    expect(s.filePeer, 'mira');
    expect(s.fileMaxBytes, 8589934592);
    final file = s.files!.single;
    expect(file.blob.size, 25165824);
    expect(file.controls, ['download']);
    // The post is joined to its card by chat, sender and id.
    expect(s.fileOf(s.rows.single), same(file));
    expect(s.rows.single.file!.toJson(), {'sender': 'mira', 'id': 'case'});
  });

  test('settling an account answer keeps everything said of files', () {
    final j = sample()
      ..['account'] = {
        'origin': 'https://registry.invalid',
        'endpoint': 'ab' * 32,
        'state': 'pending',
        'browser_url': 'https://registry.invalid/r/1',
      }
      ..['file_error'] = 'file_post_failed'
      ..['chosen_files'] = [
        [5, 17, null],
        [7, 18, 42],
        [8, 19, null, true],
      ]
      ..['file_pending'] = {
        'seq': 4,
        'op': 'export',
        'chat': '#dev',
        'id': 'case',
      }
      ..['file_path'] = '/cache/blob';
    final s = decode(j);
    expect(s.answer, isNotNull);
    expect(s.toJson(), j);
    object(j['account']).remove('browser_url');
    expect(s.settled.toJson(), j);
    expect(s.settled.answer, isNull);
    // To the chat it answers nothing, and the notice still stands.
    expect(s.unprompted.fileError, 'file_post_failed');
    expect(s.unprompted.files, hasLength(1));
    expect(s.unprompted.filePath, isNull);
    expect(s.unprompted.chosenFiles, {
      5: (number: 17, percent: null, mayHavePlace: false),
      7: (number: 18, percent: 42, mayHavePlace: false),
      8: (number: 19, percent: null, mayHavePlace: true),
    });
  });

  test(
    'what a newer core adds to cards, work on disk and accounts is kept',
    () {
      final j = sample()
        ..['account'] = {
          'origin': 'https://registry.invalid',
          'endpoint': 'ab' * 32,
          'state': 'pending',
          'in_flight': 15,
          'completion': {'seq': 11, 'error': 'rate_limited', 'retry_after': 3},
        }
        ..['file_pending'] = {
          'seq': 4,
          'op': 'export',
          'chat': '#dev',
          'id': 'case',
          'filename': 'case.zip',
          'phase': 'copying',
          'bytes': 5,
          'total': null,
          'cancelling': true,
        };
      card(j).addAll({'checking': true, 'last_check': 'verified'});
      final s = decode(j);
      expect(s.toJson(), j);
      expect(s.files!.single.checking, isTrue);
      expect(s.files!.single.lastCheck, 'verified');
      expect(s.filePending?.phase, 'copying');
      expect(s.filePending?.cancelling, isTrue);
      expect(s.account?.inFlight, 15);
      expect(s.answer?.completion?.seq, 11);
      expect(s.answer?.completion?.retryAfter, 3);
      // The request held back is the account's; how another ended is
      // said once.
      expect(s.settled.account?.inFlight, 15);
      expect(s.settled.answer, isNull);
      object(j['account']).remove('completion');
      expect(s.settled.toJson(), j);
      // A core that checks nothing says nothing of checks.
      card(j)
        ..remove('checking')
        ..remove('last_check');
      expect(decode(j).toJson(), j);
      expect(decode(j).files!.single.checking, isNull);
    },
  );

  test('a post finds no card of another chat, sender or id', () {
    for (final (key, value) in [
      ('chat', '#general'),
      ('sender', 'noah'),
      ('id', 'other'),
    ]) {
      final j = sample();
      card(j)[key] = value;
      final s = decode(j);
      expect(s.fileOf(s.rows.single), isNull, reason: key);
    }
    final j = sample()..remove('files');
    final s = decode(j);
    expect(s.files, isNull);
    expect(s.fileOf(s.rows.single), isNull);
  });

  test(
    'a core that shares no files says nothing of them, nor does the app',
    () {
      final j = sample()
        ..remove('files')
        ..remove('file_peer')
        ..remove('file_max_bytes')
        ..['rows'] = <Object?>[];
      final s = decode(j);
      expect([
        s.filePeer,
        s.fileMaxBytes,
        s.files,
        s.fileError,
      ], everyElement(isNull));
      expect([s.filePending, s.filePath], everyElement(isNull));
      expect(s.toJson(), j);
    },
  );

  test('states this app does not know are kept as they were said', () {
    final j = sample();
    card(j).addAll({
      'access': 'paused',
      'download': 'teleporting',
      'waiting_for': 'moon',
      'failure': 'gremlins',
      'refusal': 'mood',
      'source_status': 'shy',
      'retention': 'engraved',
      'controls': ['download', 'levitate'],
      'future': {'x': 1},
    });
    final file = decode(j).files!.single;
    expect(
      [file.access, file.download, file.waitingFor, file.failure],
      ['paused', 'teleporting', 'moon', 'gremlins'],
    );
    expect(
      [file.refusal, file.sourceStatus, file.retention],
      ['mood', 'shy', 'engraved'],
    );
    expect(file.controls, ['download', 'levitate']);
    // A field nobody promised is not carried along.
    expect(file.toJson().containsKey('future'), isFalse);
  });

  test('what only some cores say of a file is kept when it is said', () {
    final j = sample();
    j['file_error'] = 'file_post_failed';
    j['file_pending'] = {
      'seq': 6,
      'op': 'export',
      'chat': '#dev',
      'id': 'case',
    };
    j['file_path'] = '/store/blob';
    card(j).addAll({'post_id': 'p1', 'ts': 5, 'saved_bytes': 7});
    final s = decode(j);
    expect(s.toJson(), j);
    expect([s.fileError, s.filePath], ['file_post_failed', '/store/blob']);
    expect(s.filePending!.op, 'export');
    expect([s.files!.single.postId, s.files!.single.ts], ['p1', 5]);
    expect(s.files!.single.savedBytes, 7);
    // A pending command need not have said which number it is.
    j['file_pending'] = {'op': 'open', 'chat': '#dev', 'id': 'case'};
    expect(decode(j).filePending!.seq, isNull);
  });

  test('the ids a paired peer gives the two sides are kept, and settled', () {
    final local = 'a1' * 32, remote = 'b2' * 32;
    final j = sample()
      ..['local_endpoint'] = local
      ..['remote_endpoint'] = remote;
    final s = decode(j);
    expect((s.localEndpoint, s.remoteEndpoint), (local, remote));
    expect(s.toJson(), j);
    expect(s.settled.localEndpoint, local);
    expect(s.settled.remoteEndpoint, remote);
    // A core that says neither says nothing of them.
    final plain = decode(sample());
    expect((plain.localEndpoint, plain.remoteEndpoint), (null, null));
    expect(plain.toJson().containsKey('local_endpoint'), isFalse);
    expect(
      () => decode(sample()..['local_endpoint'] = 7),
      throwsFormatException,
    );
  });

  test('the sender a command on disk names is kept, and may be absent', () {
    final j = sample()
      ..['file_pending'] = {
        'seq': 5,
        'op': 'open',
        'chat': '#dev',
        'sender': 'mira',
        'id': 'case',
      };
    final s = decode(j);
    expect(s.filePending?.sender, 'mira');
    expect(s.toJson(), j);
    object(j['file_pending']).remove('sender');
    expect(decode(j).filePending?.sender, isNull);
    expect(decode(j).toJson(), j);
    object(j['file_pending'])['sender'] = 5;
    expect(() => decode(j), throwsFormatException);
  });

  test('what the peer did not take of a request is kept on its card', () {
    final j = sample();
    card(j)['handoff_errors'] = {
      'approve': {'reason': 'unsupported', 'lease': 1, 'later': true},
      'engrave': 7,
    };
    final s = decode(j);
    final file = s.files!.single;
    expect(file.handoffFailure('approve'), 'unsupported');
    expect(file.handoffFailure('engrave'), 'unknown');
    expect(file.handoffFailure('offer'), isNull);
    expect(s.toJson(), j);
    expect(s.settled.files!.single.handoffFailure('approve'), 'unsupported');
    // None said is none known, and none written.
    final plain = decode(sample());
    expect(plain.files!.single.handoffErrors, isNull);
    expect(card(plain.toJson()).containsKey('handoff_errors'), isFalse);
    card(j)['handoff_errors'] = 'no';
    expect(() => decode(j), throwsFormatException);
  });

  test('a refused post is kept on its card, and absent is no', () {
    final j = sample();
    card(j)['post_rejected'] = true;
    final s = decode(j);
    expect(s.files!.single.postRejected, isTrue);
    expect(s.toJson(), j);
    card(j)['post_rejected'] = false;
    expect(decode(j).files!.single.postRejected, isFalse);
    expect(decode(j).toJson(), j);
    expect(decode(sample()).files!.single.postRejected, isNull);
    card(j)['post_rejected'] = 'yes';
    expect(() => decode(j), throwsFormatException);
  });

  test('a file missing what the contract promises is refused', () {
    const mayBeAbsent = {'waiting_for', 'failure', 'refusal', 'saved_bytes'};
    for (final key in card(sample()).keys) {
      final j = sample();
      card(j).remove(key);
      if (mayBeAbsent.contains(key)) {
        expect(decode(j).files, hasLength(1), reason: key);
      } else {
        expect(() => decode(j), throwsFormatException, reason: key);
      }
    }
    for (final key in ['id', 'size']) {
      final j = sample();
      object(card(j)['blob']).remove(key);
      expect(() => decode(j), throwsFormatException, reason: 'blob.$key');
    }
    for (final key in ['id', 'sender']) {
      final j = sample();
      ref(j).remove(key);
      expect(() => decode(j), throwsFormatException, reason: 'file.$key');
    }
  });

  property('a field of the wrong kind is refused, not guessed at', (tc) {
    final j = sample();
    j['file_error'] = 'storage';
    j['file_path'] = '/p';
    j['file_pending'] = {'seq': 6, 'op': 'open', 'chat': '#dev', 'id': 'case'};
    card(j).addAll({'post_id': 'p', 'ts': 1});
    // Every place something is said about files.
    final places = [
      j,
      card(j),
      object(card(j)['blob']),
      object(j['file_pending']),
      ref(j),
    ];
    final place = tc.draw(sampled(places));
    final keys = [
      for (final key in place.keys)
        if (identical(place, j) ? key.startsWith('file') : true) key,
    ];
    final key = tc.draw(sampled(keys));
    final was = place[key];
    final junk = tc.draw(
      sampled(<Object?>[
        7,
        1.5,
        true,
        'x',
        <Object?>[],
        <String, Object?>{},
        [7],
      ]),
    );
    // Something of another kind than what was there, and not a list of
    // words where a list of words was.
    final sameKind = switch (was) {
      String() => junk is String,
      bool() => junk is bool,
      int() => junk is int,
      List() => junk is List && junk.isEmpty,
      Map() =>
        junk is Map && key != 'blob' && key != 'file_pending' && key != 'file',
      _ => false,
    };
    tc.assume(!sameKind && was != null);
    place[key] = junk;
    expect(() => decode(j), throwsFormatException, reason: '$key: $junk');
  });

  test('the commands for files are the contract\'s lines', () {
    Object? line(Command c, [int? seq]) => jsonDecode(c.encode(seq));
    expect(
      line(Command.file(op: 'download', chat: '#dev', id: 'f1'), 3),
      jsonDecode(
        '{"op":"file","seq":3,"action":{"op":"download","chat":"#dev","id":"f1"}}',
      ),
    );
    expect(
      line(
        Command.file(op: 'open', chat: '#dev', id: 'f1', sender: 'ENDPOINT'),
        6,
      ),
      jsonDecode(
        '{"op":"file","seq":6,"action":{"op":"open","chat":"#dev","sender":"ENDPOINT","id":"f1"}}',
      ),
    );
    expect(
      line(
        Command.file(op: 'export', chat: '#dev', id: 'f1', path: '/d/case.zip'),
        5,
      ),
      jsonDecode(
        '{"op":"file","seq":5,"action":{"op":"export","chat":"#dev","id":"f1","path":"/d/case.zip"}}',
      ),
    );
    // doc/sim-files.md: what is left out is left to the core.
    expect(line(Command.fileOffer()), {'op': 'file_offer'});
    expect(
      line(
        Command.fileOffer(
          chat: '#dev',
          id: 'case',
          filename: 'case.zip',
          size: 25165824,
          ts: 0,
        ),
      ),
      {
        'op': 'file_offer',
        'chat': '#dev',
        'id': 'case',
        'filename': 'case.zip',
        'size': 25165824,
        'ts': 0,
      },
    );
    expect(line(Command.fileSource(reachable: false)), {
      'op': 'file_source',
      'reachable': false,
    });
    expect(line(Command.fileProgress(bytes: 8388608)), {
      'op': 'file_progress',
      'bytes': 8388608,
    });
    expect(line(Command.fileProgress(bytes: 1, chat: '@mira', id: 'n')), {
      'op': 'file_progress',
      'bytes': 1,
      'chat': '@mira',
      'id': 'n',
    });
    expect(line(Command.fileRevoke()), {'op': 'file_revoke'});
    expect(line(Command.fileRevoke(chat: '#dev', id: 'x'), 2), {
      'op': 'file_revoke',
      'chat': '#dev',
      'id': 'x',
      'seq': 2,
    });
  });
}
