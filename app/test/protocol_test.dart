// What the app accepts as a snapshot.

import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';

void main() {
  Map<String, Object?> sample() {
    final machine = ReferenceMachine();
    machine.handle({'op': 'submit', 'chat': '#dev', 'id': 'a', 'text': 'hi'});
    machine.handle({
      'op': 'reacted',
      'chat': '#dev',
      'msg': 'a',
      'emoji': '👍',
      'want': true,
      'opid': 'o',
      'member': 'mira',
    });
    return machine.handle({'op': 'snapshot', 'seq': 7}).toJson();
  }

  Snapshot decode(Map<String, Object?> j) => Snapshot.decode(jsonEncode(j));

  test('a snapshot survives encoding and decoding unchanged', () {
    final j = sample();
    expect(j['rows'], isNotEmpty);
    expect(decode(j).toJson(), j);
  });

  test('unknown snapshot fields survive copies, nested ones are ignored', () {
    final j = sample();
    final plain = decode(j).toJson();
    j['future'] = {'x': 1};
    final rows = j['rows'];
    final chats = j['chats'];
    if (rows is List<Object?> && chats is List<Object?>) {
      for (final r in [...rows, ...chats]) {
        if (r is Map<String, Object?>) r['future'] = [1, 2];
      }
    }
    final snapshot = decode(j);
    expect(snapshot.toJson(), {...plain, 'future': j['future']});
    expect(snapshot.unprompted.toJson()['future'], j['future']);
  });

  Map<String, Object?> firstOf(Map<String, Object?> j, String key) {
    if (j[key] case [final Map<String, Object?> first, ...]) return first;
    throw StateError('the sample has no $key');
  }

  test('a snapshot is written as the contract says', () {
    final machine = ReferenceMachine(chats: const []);
    final first = machine.handleLine(
      '{"op":"submit","chat":"#dev","id":"m42","text":"hi","seq":2}',
    );
    expect(
      jsonEncode(first.toJson()),
      '{"rev":1,"seq":2,"error":"unknown chat","online":false,'
      '"simulated":true,"chats":[],"rows":[],'
      '"account":{"origin":"https://registry.invalid",'
      '"endpoint":"${'ab' * 32}","state":"unknown"},'
      // What a core that shares files says besides, after everything
      // there was before.
      '"file_peer":"mira","file_max_bytes":8589934592,"files":[],'
      // The simulator has watched together since `doc/sim-watch.md`.
      '"watch_stream":"ready","watch_chats":[],"watch_available":true,'
      '"watch_can_retry":false,"watch":null}',
    );
    // And from a core that says nothing of watching, nothing is added.
    final silent = Map.of(first.toJson())
      ..remove('watch_stream')
      ..remove('watch_chats')
      ..remove('watch_available')
      ..remove('watch_can_retry')
      ..remove('watch');
    expect(decode(silent).watches, isFalse);
    expect(decode(silent).toJson(), silent);
    expect(
      jsonEncode(firstOf(sample(), 'rows')),
      '{"chat":"#dev","id":"a","author":"will","text":"hi","reply":null,'
      '"ts":null,"status":"queued","attempt":0,"reason":null,"peer":false,'
      '"history":false,"device":false,'
      '"reactions":{"👍":{"members":["mira"],"pending":false}}}',
    );
  });

  test('the commands for history are the contract\'s lines', () {
    expect(const Command.snapshot().encode(1), '{"op":"snapshot","seq":1}');
    expect(
      Command.openWindow('#dev', at: '01ff', limit: 50).encode(9),
      '{"op":"snapshot","chat":"#dev","at":"01ff","limit":50,"seq":9}',
    );
  });

  group('the account', () {
    const account = {
      'origin': 'https://auth.example.org',
      'endpoint':
          '445d8349eac884b12b1ecd103f94285f052431602522dd413f87c22306f6c0a9',
      'state': 'unknown',
    };

    test('is absent from a core without a registration service', () {
      final j = sample()..remove('account');
      expect(decode(j).account, isNull);
      expect(decode(j).toJson(), j);
      expect(decode({...j, 'account': null}).account, isNull);
      expect(decode({...j, 'account': null}).toJson(), j);
    });

    test('survives decoding, with what only one answer says', () {
      final j = sample();
      for (final extra in <Map<String, Object?>>[
        {},
        {'state': 'registered', 'account_id': 'A-9_', 'cached': true},
        {'error': 'rate_limited', 'retry_after': 4294967295},
        {
          'state': 'pending',
          'browser_url': 'https://auth.example.org/register/open#ticket=0',
        },
      ]) {
        j['account'] = {...account, ...extra};
        expect(decode(j).toJson(), j);
      }
      j['account'] = {...account, 'cached': false, 'future': 1};
      expect(decode(j).toJson()['account'], account);
    });

    test('keeps a state or an error it does not know as it is', () {
      final j = sample();
      j['account'] = {...account, 'state': 'suspended', 'error': 'quota'};
      final decoded = decode(j);
      expect(decoded.account?.state, 'suspended');
      expect(decoded.answer?.error, 'quota');
    });

    test('missing a field, or with one of the wrong kind, is refused', () {
      for (final key in account.keys) {
        final j = sample();
        j['account'] = {...account}..remove(key);
        expect(() => decode(j), throwsFormatException, reason: key);
      }
      for (final MapEntry(:key, :value) in <String, Object?>{
        'origin': 1,
        'endpoint': null,
        'state': ['unknown'],
        'account_id': 9,
        'cached': 'true',
        'error': false,
        'retry_after': '45',
        'browser_url': {'href': 'x'},
      }.entries) {
        final j = sample();
        j['account'] = {...account, key: value};
        expect(() => decode(j), throwsFormatException, reason: key);
      }
      expect(
        () => decode(sample()..['account'] = 'registered'),
        throwsFormatException,
      );
      expect(
        () => decode(sample()..['account'] = {...account, 'retry_after': 1.5}),
        throwsFormatException,
      );
    });

    test('is asked about in the contract\'s lines', () {
      expect(
        const Command.registerBegin().encode(10),
        '{"op":"register_begin","seq":10}',
      );
      expect(
        const Command.registerStatus().encode(11),
        '{"op":"register_status","seq":11}',
      );
      expect(
        Command.registerFinish('01234567').encode(12),
        '{"op":"register_finish","code":"01234567","seq":12}',
      );
      expect(
        const Command.registerCancel().encode(13),
        '{"op":"register_cancel","seq":13}',
      );
    });

    test('an answer about it is to the chat no answer and no failure', () {
      final j = sample()
        ..['error'] = 'invalid_code'
        ..['error_kind'] = 'invalid_code'
        ..['account'] = {...account, 'error': 'invalid_code'};
      final plain = decode(j).unprompted;
      expect(plain.seq, isNull);
      expect(plain.error, isNull);
      expect(plain.errorKind, isNull);
      expect(plain.answer, isNull);
      expect(
        plain.toJson(),
        {...j, 'seq': null, 'error': null, 'account': account}
          ..remove('error_kind'),
      );
    });

    test('what only one answer says is apart, and can be let go', () {
      const url = 'https://auth.example.org/register/open#ticket=0';
      final j = sample()
        ..['seq'] = 4
        ..['account'] = {
          ...account,
          'state': 'pending',
          'browser_url': url,
          'retry_after': 3,
        };
      final decoded = decode(j);
      expect(decoded.answer?.browserUrl, url);
      expect(decoded.answer?.retryAfter, 3);
      expect(jsonEncode(decoded.account?.toJson()), isNot(contains('ticket')));
      // The chat's part of the answer stays.
      final settled = decoded.settled;
      expect(settled.seq, 4);
      expect(settled.answer, isNull);
      expect(settled.account?.state, 'pending');
      expect(jsonEncode(settled.toJson()), isNot(contains('ticket')));
      expect(decode(sample()).settled.toJson(), sample());
    });
  });

  test('simulated may be absent and then is false', () {
    final j = sample()..remove('simulated');
    expect(decode(j).simulated, isFalse);
  });

  test('the optional reactions flag is separate from row membership', () {
    final j = sample()..['simulated'] = false;
    expect(j, isNot(contains('reactions')));
    expect(decode(j).reactions, isNull);
    expect(decode(j).rows.single.reactions, contains('👍'));
    for (final value in [true, false]) {
      j['reactions'] = value;
      expect(decode(j).reactions, value);
      expect(decode(j).toJson(), j);
    }
    for (final value in [null, 'true', {}]) {
      j['reactions'] = value;
      expect(() => decode(j), throwsFormatException);
    }
  });

  test('a field that may be null may be left out and then is null', () {
    Map<String, Object?> firstRow(Map<String, Object?> j) {
      final rows = j['rows'];
      if (rows is List<Object?>) {
        final row = rows.first;
        if (row is Map<String, Object?>) return row;
      }
      throw StateError('the sample has no rows');
    }

    // A sample in which none of them is null, so that leaving one out
    // is seen to matter.
    Map<String, Object?> full() {
      final j = sample()..['error'] = 'no such chat';
      firstRow(j)
        ..['reply'] = 'm0'
        ..['ts'] = 1700000000000
        ..['reason'] = 'not a member';
      return j;
    }

    expect(decode(full()).toJson(), full());
    for (final key in ['seq', 'error']) {
      final without = decode(full()..remove(key)).toJson();
      expect(without, full()..[key] = null, reason: 'without $key');
    }
    for (final key in ['reply', 'ts', 'reason']) {
      final j = full();
      firstRow(j).remove(key);
      final expected = full();
      firstRow(expected)[key] = null;
      expect(decode(j).toJson(), expected, reason: 'without row.$key');
    }
    // All of them at once, as a core that never writes a null would.
    final bare = full()
      ..remove('seq')
      ..remove('error');
    firstRow(bare)
      ..remove('reply')
      ..remove('ts')
      ..remove('reason');
    final decoded = decode(bare);
    expect(decoded.seq, isNull);
    expect(decoded.error, isNull);
    expect(decoded.rows.first.reply, isNull);
    expect(decoded.rows.first.ts, isNull);
    expect(decoded.rows.first.reason, isNull);
    expect(decoded.rows.first.text, 'hi');

    // Left out is not the same as wrong: a value of another kind is
    // still refused.
    for (final e in {
      'reply': 3,
      'ts': '1700000000000',
      'reason': false,
    }.entries) {
      final j = full();
      firstRow(j)[e.key] = e.value;
      expect(() => decode(j), throwsFormatException, reason: 'row.${e.key}');
    }
  });

  test('a snapshot missing what the contract promises is refused', () {
    expect(() => Snapshot.decode('{"rev":2}'), throwsFormatException);
    for (final key in ['rev', 'online', 'chats', 'rows']) {
      final j = sample()..remove(key);
      expect(() => decode(j), throwsFormatException, reason: 'without $key');
    }
    for (final key in [
      'chat',
      'id',
      'author',
      'text',
      'status',
      'attempt',
      'peer',
      'history',
      'device',
      'reactions',
    ]) {
      final j = sample();
      final rows = j['rows'];
      if (rows is List<Object?>) {
        final row = rows.first;
        if (row is Map<String, Object?>) row.remove(key);
      }
      expect(() => decode(j), throwsFormatException, reason: 'row.$key');
    }
  });

  test('a field of the wrong kind is refused, not guessed at', () {
    final wrong = <String, Object?>{
      'rev': '2',
      'seq': 1.5,
      'error': 3,
      'online': 'yes',
      'chats': {},
      'rows': 'none',
      'simulated': 1,
    };
    for (final e in wrong.entries) {
      final j = sample()..[e.key] = e.value;
      expect(() => decode(j), throwsFormatException, reason: e.key);
    }
    // A whole number written as a fraction is not a sequence number.
    final line = jsonEncode(sample()).replaceFirst('"seq":7', '"seq":7.0');
    expect(() => Snapshot.decode(line), throwsFormatException);
    for (final line in ['[]', '"snapshot"', 'null', '', '{']) {
      expect(() => Snapshot.decode(line), throwsFormatException, reason: line);
    }
  });
}
