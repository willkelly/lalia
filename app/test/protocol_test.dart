// What the app accepts as a snapshot.

import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/notes.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';

import 'support/commands.dart';
import 'support/hegel.dart';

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
    return machine.handle({
      'op': 'edit',
      'chat': '#dev',
      'id': 'notes',
      'base': 0,
      'text': 'Bring a cable',
      'seq': 7,
    }).toJson();
  }

  /// The sample's note that has been edited.
  Map<String, Object?> firstDoc(Map<String, Object?> j) {
    if (j['docs'] case final List<Object?> docs) {
      for (final doc in docs) {
        if (doc case final Map<String, Object?> doc when doc['revision'] == 1) {
          return doc;
        }
      }
    }
    throw StateError('the sample has no edited note');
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
    final docs = j['docs'];
    if (rows is List<Object?> &&
        chats is List<Object?> &&
        docs is List<Object?>) {
      for (final r in [...rows, ...chats, ...docs]) {
        if (r is Map<String, Object?>) r['future'] = [1, 2];
      }
    }
    if (firstDoc(j)['splices'] case [final Map<String, Object?> splice]) {
      splice['future'] = 'x';
    } else {
      fail('the sample has no splice');
    }
    final snapshot = decode(j);
    expect(snapshot.toJson(), {...plain, 'future': j['future']});
    expect(snapshot.unprompted.toJson()['future'], j['future']);
  });

  property('whatever the machine says of notes survives decoding', (tc) {
    final machine = ReferenceMachine();
    var docs = machine.handle({'op': 'snapshot'}).docs;
    final n = tc.draw(integers(min: 1, max: 10));
    for (var i = 0; i < n; i++) {
      final snapshot = machine.handle(drawCommand(tc, notes: docs));
      docs = snapshot.docs;
      final j = snapshot.toJson();
      expect(j['docs'], hasLength(snapshot.chats.length));
      expect(decode(j).toJson(), j);
    }
  });

  test('a core without notes leaves docs out, and so does the app', () {
    final j = sample()..remove('docs');
    expect(decode(j).docs, isNull);
    expect(decode(j).toJson(), j);
    expect(decode(j).toJson().containsKey('docs'), isFalse);
    expect(Snapshot.empty.toJson().containsKey('docs'), isFalse);
    // None is not the same as no notes yet, nor as nonsense.
    expect(decode(sample()..['docs'] = <Object?>[]).docs, isEmpty);
    for (final wrong in [
      7,
      'none',
      {},
      [7],
      [null],
    ]) {
      final j = sample()..['docs'] = wrong;
      expect(() => decode(j), throwsFormatException, reason: '$wrong');
    }
  });

  test('a note missing a field, or with one of the wrong kind, is refused', () {
    final doc = firstDoc(sample());
    expect(doc.keys, [
      'chat',
      'id',
      'title',
      'text',
      'revision',
      'saved',
      'pending',
      'shared',
      'retained',
      'editable',
      'editors',
      'selections',
      'from',
      'splices',
      'edit_tokens',
    ]);
    expect(doc['splices'], [
      {'at': 0, 'delete': 0, 'insert': 'Bring a cable'},
    ]);
    for (final key in doc.keys) {
      if (key == 'edit_tokens') continue; // Optional capability, tested below.
      for (final wrong in [
        null,
        1.5,
        [7],
        {},
      ]) {
        final j = sample();
        firstDoc(j)[key] = wrong;
        expect(() => decode(j), throwsFormatException, reason: '$key $wrong');
      }
      final j = sample();
      firstDoc(j).remove(key);
      if (key == 'selections') {
        // An older core says nothing of them: there are none.
        expect(decode(j).docs?.expand((d) => d.selections), isEmpty);
      } else {
        expect(() => decode(j), throwsFormatException, reason: 'without $key');
      }
    }
    for (final key in ['at', 'delete', 'insert']) {
      for (final change in [
        (Map<String, Object?> s) => s.remove(key),
        (Map<String, Object?> s) => s[key] = true,
      ]) {
        final j = sample();
        if (firstDoc(j)['splices'] case [final Map<String, Object?> splice]) {
          change(splice);
        }
        expect(() => decode(j), throwsFormatException, reason: 'splice.$key');
      }
    }
  });

  test('only a positive capability or a previous token proves support', () {
    for (final flag in [null, true, false, 'true', 1, {}, []]) {
      final j = sample();
      final note = firstDoc(j)..['edit_tokens'] = flag;
      Doc edited() => decode(j).docs!.singleWhere((d) => d.revision == 1);
      expect(edited().supportsEditTokens, flag == true);
      note.remove('edit_tokens');
      expect(edited().supportsEditTokens, isFalse);
      note['last_edit'] = 'previous';
      expect(edited().supportsEditTokens, isTrue);
      expect(decode(j).toJson(), j);
      note['edit_tokens'] = flag;
      expect(edited().supportsEditTokens, isTrue);
    }
  });

  test('what a core says only sometimes of a note or an error is kept', () {
    final j = sample();
    expect(decode(j).errorKind, isNull);
    expect(decode(j).docs?.map((d) => d.refused), everyElement(isNull));
    j['error'] = 'no';
    j['error_kind'] = 'base';
    firstDoc(j)['refused'] = 'not now';
    firstDoc(j)['last_edit'] = 'draft-72';
    firstDoc(j)['selections'] = [
      {'member': 'Mira', 'anchor': 13, 'head': 8},
    ];
    final decoded = decode(j);
    final edited = decoded.docs?.where((d) => d.revision == 1).single;
    expect(edited?.lastEdit, 'draft-72');
    expect([
      for (final s in edited?.selections ?? const <Selection>[]) s.toJson(),
    ], firstDoc(j)['selections']);
    expect(decoded.errorKind, 'base');
    expect(
      decoded.docs?.where((d) => d.revision == 1).single.refused,
      'not now',
    );
    expect(decoded.toJson(), j);
    // A kind this app has not heard of is kept as it is.
    expect(decode(j..['error_kind'] = 'novel').errorKind, 'novel');
    for (final change in [
      (Map<String, Object?> j) => j['error_kind'] = 7,
      (Map<String, Object?> j) => firstDoc(j)['refused'] = 7,
      (Map<String, Object?> j) => firstDoc(j)['last_edit'] = 7,
      (Map<String, Object?> j) => firstDoc(j)['selections'] = [7],
      (Map<String, Object?> j) => firstDoc(j)['selections'] = [
        {'member': 'Mira', 'anchor': 13},
      ],
      (Map<String, Object?> j) => firstDoc(j)['selections'] = [
        {'member': 'Mira', 'anchor': 13, 'head': 1.5},
      ],
    ]) {
      final j = sample();
      change(j);
      expect(() => decode(j), throwsFormatException);
    }
  });

  test('a note\'s splices lead from the revision it names and no other', () {
    Doc doc(
      int revision,
      int from, [
      List<Splice> splices = const [],
      String chat = '#dev',
      String id = 'notes',
    ]) => Doc(
      chat: chat,
      id: id,
      title: 'Notes',
      text: '',
      revision: revision,
      saved: true,
      pending: false,
      shared: 0,
      retained: 0,
      editable: true,
      editors: const [],
      from: from,
      splices: splices,
    );
    const splices = [Splice(0, 0, 'a')];
    expect(doc(3, 2, splices).since(doc(2, 2)), splices);
    expect(doc(3, 3).since(doc(3, 2)), isEmpty);
    // One answer was missed, or this is the first.
    expect(doc(3, 2, splices).since(doc(1, 1)), isNull);
    expect(doc(3, 3).since(doc(2, 2)), isNull);
    // Another note's revisions are not this one's.
    expect(doc(3, 2, splices).since(doc(2, 2, const [], '@mira')), isNull);
    expect(doc(3, 2, splices).since(doc(2, 2, const [], '#dev', 'b')), isNull);
  });

  test('the commands for notes are the contract\'s lines', () {
    expect(
      Command.edit(
        chat: '#dev',
        id: 'notes',
        base: 0,
        text: 'Bring a cable',
      ).encode(1),
      '{"op":"edit","chat":"#dev","id":"notes","base":0,'
      '"text":"Bring a cable","seq":1}',
    );
    expect(
      Command.edited(
        chat: '#dev',
        id: 'notes',
        author: 'mira',
        at: 13,
        delete: 0,
        insert: '\nMeet at six',
      ).encode(),
      '{"op":"edited","chat":"#dev","id":"notes","author":"mira","at":13,'
      r'"delete":0,"insert":"\nMeet at six"}',
    );
    expect(
      Command.docReceipt(
        chat: '#dev',
        id: 'notes',
        revision: 1,
        kind: 'peer',
      ).encode(),
      '{"op":"doc_receipt","chat":"#dev","id":"notes","revision":1,'
      '"kind":"peer"}',
    );
    expect(
      Command.edit(
        chat: '#dev',
        id: 'notes',
        base: 0,
        text: 'Bring a cable',
        editToken: 'draft-72',
      ).encode(1),
      '{"op":"edit","chat":"#dev","id":"notes","base":0,'
      '"text":"Bring a cable","edit_token":"draft-72","seq":1}',
    );
    expect(
      Command.docSelection(
        chat: '#dev',
        id: 'notes',
        base: 1,
        anchor: 13,
        head: 8,
      ).encode(2),
      '{"op":"doc_selection","chat":"#dev","id":"notes","base":1,'
      '"anchor":13,"head":8,"seq":2}',
    );
    expect(
      Command.docSelection(
        chat: '#dev',
        id: 'notes',
        base: 1,
        anchor: null,
        head: null,
      ).encode(3),
      '{"op":"doc_selection","chat":"#dev","id":"notes","base":1,'
      '"anchor":null,"head":null,"seq":3}',
    );
    expect(
      Command.docAccess(chat: '#dev', id: 'notes', editable: false).encode(),
      '{"op":"doc_access","chat":"#dev","id":"notes","editable":false}',
    );
  });

  /// A windowed answer with a reply in `rows` and a row in `extra`.
  Map<String, Object?> windowed() {
    final machine = ReferenceMachine();
    var last = Snapshot.empty;
    for (final line in windowScript.take(3)) {
      last = machine.handleLine(line);
    }
    // As decoded from a line, so that any part of it can be replaced.
    if (jsonDecode(jsonEncode(last.toJson()))
        case final Map<String, Object?> j) {
      return j;
    }
    throw StateError('a snapshot is not an object');
  }

  Map<String, Object?> firstOf(Map<String, Object?> j, String key) {
    if (j[key] case [final Map<String, Object?> first, ...]) return first;
    throw StateError('the sample has no $key');
  }

  Map<String, Object?> inside(Map<String, Object?> j, String key) {
    if (j[key] case final Map<String, Object?> value) return value;
    throw StateError('the sample has no $key');
  }

  test('a full snapshot is written as it was before there were windows', () {
    final machine = ReferenceMachine(chats: const []);
    final first = machine.handleLine(
      '{"op":"submit","chat":"#dev","id":"m42","text":"hi","seq":2}',
    );
    expect(
      jsonEncode(first.toJson()),
      '{"rev":1,"seq":2,"error":"unknown chat","online":false,'
      '"simulated":true,"chats":[],"rows":[],"docs":[],'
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
    final decoded = decode(sample());
    expect(decoded.windows, isNull);
    expect(decoded.extra, isNull);
    expect([decoded.rows.first.index, decoded.rows.first.quoted], [null, null]);
  });

  test('a windowed snapshot says where each row lies and what it quotes', () {
    final decoded = decode(windowed());
    expect(decoded.windows?.length, decoded.chats.length);
    final dev = decoded.windows?['#dev'];
    expect([dev?.start, dev?.total], [1, 2]);
    final reply = decoded.rows.single, unsent = decoded.extra?.single;
    expect([reply.id, reply.index], ['b', 1]);
    expect([reply.quoted?.author, reply.quoted?.text], ['will', 'hi']);
    expect([unsent?.id, unsent?.index, unsent?.quoted], ['a', 0, null]);
    expect(decoded.toJson(), windowed());
  });

  property('whatever the machine says of windows survives decoding', (tc) {
    final machine = ReferenceMachine();
    var rows = const <Row>[];
    final n = tc.draw(integers(min: 1, max: 15));
    for (var i = 0; i < n; i++) {
      final snapshot = machine.handle(
        drawCommand(tc, aim: rows, windows: true),
      );
      rows = [...snapshot.rows, ...?snapshot.extra];
      final j = snapshot.toJson();
      expect(j.containsKey('windows'), j.containsKey('extra'));
      expect(decode(j).toJson(), j);
    }
  });

  test('a windowed snapshot missing what windows promise is refused', () {
    for (final key in ['rows', 'extra']) {
      expect(
        () => decode(windowed()..remove(key)),
        throwsFormatException,
        reason: 'without $key',
      );
      for (final field in ['index', 'chat']) {
        final j = windowed();
        firstOf(j, key).remove(field);
        expect(() => decode(j), throwsFormatException, reason: '$key.$field');
      }
    }
    for (final field in ['start', 'total']) {
      final j = windowed();
      inside(inside(j, 'windows'), '#dev').remove(field);
      expect(() => decode(j), throwsFormatException, reason: 'window.$field');
    }
    for (final field in ['author', 'text']) {
      final j = windowed();
      inside(firstOf(j, 'rows'), 'quoted').remove(field);
      expect(() => decode(j), throwsFormatException, reason: 'quoted.$field');
    }
    // A reply need not say what it quotes, and then says nothing.
    final j = windowed();
    firstOf(j, 'rows').remove('quoted');
    expect(decode(j).rows.single.quoted, isNull);
    expect(decode(j).toJson(), j);
    // A full snapshot promises none of it, and may still say some.
    final full = sample();
    firstOf(full, 'rows')['index'] = 0;
    full['extra'] = <Object?>[];
    expect(decode(full).rows.first.index, 0);
    expect(decode(full).extra, isEmpty);
    expect(decode(full).toJson(), full);
  });

  test('a window, index or quote of the wrong kind is refused', () {
    final changes = <String, void Function(Map<String, Object?>)>{
      'windows': (j) => j['windows'] = [1],
      'a window': (j) => inside(j, 'windows')['#dev'] = 7,
      'start': (j) => inside(inside(j, 'windows'), '#dev')['start'] = '1',
      'total': (j) => inside(inside(j, 'windows'), '#dev')['total'] = 1.5,
      'extra': (j) => j['extra'] = {},
      'an extra row': (j) => j['extra'] = [7],
      'index': (j) => firstOf(j, 'rows')['index'] = '1',
      'fractional index': (j) => firstOf(j, 'extra')['index'] = 0.5,
      'quoted': (j) => firstOf(j, 'rows')['quoted'] = 'hi',
      'quoted author': (j) =>
          inside(firstOf(j, 'rows'), 'quoted')['author'] = 1,
    };
    for (final change in changes.entries) {
      final j = windowed();
      change.value(j);
      expect(() => decode(j), throwsFormatException, reason: change.key);
    }
  });

  test('fields the app does not know are ignored in windows and quotes', () {
    final j = windowed();
    final plain = decode(j).toJson();
    inside(inside(j, 'windows'), '#dev')['future'] = 1;
    inside(firstOf(j, 'rows'), 'quoted')['future'] = [1];
    firstOf(j, 'extra')['future'] = 'x';
    expect(decode(j).toJson(), plain);
  });

  test('the commands for history are the contract\'s lines', () {
    expect(const Command.snapshot().encode(1), '{"op":"snapshot","seq":1}');
    expect(
      Command.subscribe(limit: 50).encode(),
      '{"op":"snapshot","limit":50}',
    );
    expect(
      Command.page(chat: '#dev', limit: 50, before: 'm80').encode(9),
      '{"op":"snapshot","chat":"#dev","limit":50,"before":"m80","seq":9}',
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
