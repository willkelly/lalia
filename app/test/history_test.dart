// What the app knows of each chat when the core sends windows of its
// history ("History scaling" in doc/contract.md), checked against a
// machine that is sent the same events and always answers in full.

import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/history.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';

import 'support/commands.dart';
import 'support/hegel.dart';

/// [s] as it arrives over the wire.
Snapshot wire(Snapshot s) => Snapshot.decode(jsonEncode(s.toJson()));

/// A row as a full snapshot shows it.
String plain(Row r) => jsonEncode(
  r.toJson()
    ..remove('index')
    ..remove('quoted'),
);

/// A client that keeps a [History] of a machine answering as asked, and
/// the truth: the full answers of a second machine sent the same events.
class Client {
  Client() {
    truth = _full.handle({'op': 'snapshot'});
  }

  final ReferenceMachine _asked = ReferenceMachine();
  final ReferenceMachine _full = ReferenceMachine();
  final List<String> _sent = [];
  late Snapshot truth;
  History history = History.empty;

  /// The subscription the commands so far leave, by the contract: the
  /// last limit subscribed to, or null after a plain snapshot.
  int? limit;

  /// Whether an answer went missing since the last one that arrived.
  bool lost = false;

  /// Whether, since an answer went missing, only pages have arrived, so
  /// that the latest rows are yet to come.
  bool partial = false;

  /// Whether a subscription has to be asked for again, and the `seq` of
  /// the request for one that is on its way.
  bool unsure = false;
  int? asked;

  String get why => 'commands:\n${_sent.join('\n')}';

  List<Row> all(String chat) => [
    for (final r in truth.rows)
      if (r.chat == chat) r,
  ];

  /// Sends [c] to both machines.  Unless the answer is [lose]d on the
  /// way, the history takes it in and is checked against the truth.
  void send(HistoryCommand c, {bool lose = false}) {
    final (:command, :kind) = c;
    final line = jsonEncode({...command, 'seq': _sent.length});
    _sent.add('$line${lose ? ' (answer lost)' : ''}');
    final answer = wire(_asked.handleLine(line));
    if (kind == 'subscribe' || kind == 'full') {
      history = history.subscribing(_sent.length - 1);
      asked = _sent.length - 1;
    }
    truth = _full.handleLine(kind == 'event' ? line : '{"op":"snapshot"}');
    if (kind == 'full') limit = null;
    if (command['limit'] case final int n when kind == 'subscribe') limit = n;

    expect(truth.error, isNull, reason: why);
    expect(answer.seq, _sent.length - 1, reason: why);
    expect(answer.error != null, kind == 'refused', reason: why);
    expect(
      answer.windows != null,
      kind == 'page' || limit != null,
      reason: why,
    );
    if (lose) {
      lost = true;
      return;
    }
    history = history.apply(answer);
    partial = kind == 'page' && (partial || lost);
    // An answer that does not follow the last makes a new subscription
    // necessary, and only the answer to a request for one settles it.
    if (asked == answer.seq) {
      unsure = false;
      asked = null;
    } else if (lost) {
      unsure = true;
      asked = null;
    }
    expect(history.resubscribe, unsure && asked == null, reason: why);
    lost = false;
    expect(history.latest, same(answer), reason: why);
    expect(history.rev, answer.rev, reason: why);
    expect(history.windowed, answer.windows != null, reason: why);
    expect(history.latest.online, truth.online, reason: why);
    check();
  }

  void check() {
    for (final chat in truth.chats.map((c) => c.id)) {
      final all = this.all(chat);
      final known = history.known(chat);
      final total = history.total(chat);

      // Whatever is held is the true row at that place.
      for (final MapEntry(key: i, value: row) in known.entries) {
        expect(i, inInclusiveRange(0, all.length - 1), reason: why);
        expect(plain(row), plain(all[i]), reason: '$chat $i: $why');
        // A row that came in a full snapshot does not say where it lies
        // or what it quotes; one that says must be right.
        expect(row.index, anyOf(isNull, i), reason: why);
        final parent = all.where((r) => r.id == row.reply).firstOrNull;
        if (row.quoted case final quoted?) {
          expect(
            [quoted.author, quoted.text],
            [parent?.author, parent?.text],
            reason: '$chat $i: $why',
          );
        }
      }

      // Nothing unfinished is ever let go.
      for (final (i, row) in all.indexed) {
        if (row.unfinished) {
          expect(known, contains(i), reason: 'unfinished $chat $i: $why');
        }
      }

      // The total is the truth, and so are the rows of the window.
      expect(total, partial ? anyOf(isNull, all.length) : all.length);
      if (!partial) {
        final n = limit;
        final first = n == null || n > all.length ? 0 : all.length - n;
        for (var i = first; i < all.length; i++) {
          expect(known, contains(i), reason: 'window $chat $i: $why');
        }
      }

      // What is shown is the end of the chat with nothing skipped, as
      // far back as is known.
      final shown = history.rowsOf(chat);
      expect(shown.length, lessThanOrEqualTo(all.length), reason: why);
      final start = all.length - shown.length;
      expect(
        shown.map(plain),
        all.skip(start).map(plain),
        reason: '$chat: $why',
      );
      if (total != null) {
        expect(history.start(chat), start, reason: why);
        expect(known, isNot(contains(start - 1)), reason: '$chat: $why');
      }

      // More is offered exactly when there is more, by the page before
      // the first row shown.
      final offer = history.earlier(chat, limit: 3);
      expect(history.hasEarlier(chat), offer != null, reason: why);
      if (start > 0) expect(offer, isNotNull, reason: '$chat: $why');
      if (!partial) expect(offer != null, start > 0, reason: '$chat: $why');
      if (offer != null && shown.isNotEmpty) {
        expect(offer.toJson(), {
          'op': 'snapshot',
          'chat': chat,
          'limit': 3,
          'before': shown.first.id,
        }, reason: why);
      }
    }
  }

  /// What [History.earlier] offers for [chat], as a command to send.
  HistoryCommand? earlier(String chat, int limit) {
    final offer = history.earlier(chat, limit: limit);
    return offer == null
        ? null
        : (
            command: offer.toJson(),
            kind: offer.args.containsKey('before') ? 'page' : 'subscribe',
          );
  }
}

void main() {
  property('the history agrees with the full view of the same machine', (tc) {
    final client = Client();
    client.send((
      command: {'op': 'snapshot', 'limit': tc.draw(integers(min: 1, max: 4))},
      kind: 'subscribe',
    ));
    final n = tc.draw(integers(min: 1, max: 50));
    for (var i = 0; i < n; i++) {
      final offered = tc.draw(booleans(p: 0.15))
          ? client.earlier(
              tc.draw(sampled(historyChats)),
              tc.draw(integers(min: 1, max: 4)),
            )
          : null;
      client.send(
        offered ?? drawHistoryCommand(tc, client.truth, 'o$i'),
        lose: tc.draw(booleans(p: 0.1)),
      );
    }

    // Paging back by what is offered reaches the start of every chat,
    // each row once.  It starts from an answer that arrived.
    client.send((
      command: {'op': 'online', 'value': client.truth.online},
      kind: 'event',
    ));
    for (final chat in historyChats) {
      final all = client.all(chat);
      for (var asked = 0; client.history.hasEarlier(chat); asked++) {
        expect(asked, lessThanOrEqualTo(all.length), reason: client.why);
        final before = client.history.rowsOf(chat).length;
        final page = client.earlier(chat, tc.draw(integers(min: 1, max: 4)));
        if (page == null) fail('nothing offered: ${client.why}');
        client.send(page);
        if (page.kind == 'page') {
          expect(
            client.history.rowsOf(chat).length,
            greaterThan(before),
            reason: client.why,
          );
        }
      }
      expect(
        client.history.rowsOf(chat).map(plain),
        all.map(plain),
        reason: client.why,
      );
    }
  }, testCases: 500);

  group('for example', () {
    late ReferenceMachine machine;
    late History history;

    /// Sends [command] and takes the answer in, unless it is [lost].
    /// A request for a subscription or for full snapshots is announced.
    var sent = 0;
    Snapshot send(Command command, {bool lost = false}) {
      final seq = sent++;
      if (command.op == 'snapshot' && !command.args.containsKey('before')) {
        history = history.subscribing(seq);
      }
      final answer = wire(machine.handleLine(command.encode(seq)));
      if (!lost) history = history.apply(answer);
      return answer;
    }

    /// The command offered for more of [chat].
    Command offered(String chat) =>
        history.earlier(chat, limit: 3) ?? fail('nothing offered for $chat');

    List<String> shown(String chat) => [
      for (final r in history.rowsOf(chat)) r.id,
    ];

    setUp(() {
      machine = ReferenceMachine();
      history = History.empty;
      // One message of mine that stays unsent, then five from Mira, all
      // before the app looks.
      machine.handle({
        'op': 'submit',
        'chat': '#dev',
        'id': 'mine',
        'text': 'hi',
      });
      for (var i = 1; i <= 5; i++) {
        machine.handle({
          'op': 'incoming',
          'chat': '#dev',
          'id': 'm$i',
          'author': 'mira',
          'text': 'message $i',
          'reply': i == 5 ? 'm1' : null,
        });
      }
    });

    test('nothing is known before the first snapshot', () {
      expect(History.empty.rowsOf('#dev'), isEmpty);
      expect(History.empty.total('#dev'), isNull);
      expect(History.empty.hasEarlier('#dev'), isFalse);
      expect(History.empty.earlier('#dev', limit: 2), isNull);
      expect(History.empty.resubscribe, isFalse);
    });

    test('a full snapshot knows every row and offers nothing earlier', () {
      send(const Command.snapshot());
      expect(history.windowed, isFalse);
      expect(shown('#dev'), ['mine', 'm1', 'm2', 'm3', 'm4', 'm5']);
      expect(history.total('#dev'), 6);
      expect(history.total('@mira'), 0);
      expect(history.hasEarlier('#dev'), isFalse);
      expect(history.earlier('#dev', limit: 2), isNull);
      expect(history.rowsOf('#nope'), isEmpty);
      expect(history.total('#nope'), isNull);
    });

    test('a subscription shows the latest rows and offers the page before '
        'them, until the start', () {
      send(Command.subscribe(limit: 2));
      expect(history.windowed, isTrue);
      expect(shown('#dev'), ['m4', 'm5']);
      expect([history.start('#dev'), history.total('#dev')], [4, 6]);
      expect(history.rowsOf('#dev').last.quoted?.text, 'message 1');
      expect(
        history.earlier('#dev', limit: 3)?.encode(9),
        '{"op":"snapshot","chat":"#dev","limit":3,"before":"m4","seq":9}',
      );
      // An empty chat has nothing earlier.
      expect(history.total('@mira'), 0);
      expect(history.earlier('@mira', limit: 3), isNull);

      final page = send(offered('#dev'));
      expect(page.windows?.keys, ['#dev']);
      // The page reaches the unsent first row, which was held already.
      expect(shown('#dev'), ['mine', 'm1', 'm2', 'm3', 'm4', 'm5']);
      expect(history.hasEarlier('#dev'), isFalse);
      expect(history.earlier('#dev', limit: 3), isNull);
    });

    test('an unfinished row far back is kept, but not shown as if it '
        'came just before the window', () {
      send(Command.subscribe(limit: 2));
      expect(history.known('#dev').keys, unorderedEquals([0, 4, 5]));
      expect(history.known('#dev')[0]?.status, 'queued');
      expect(shown('#dev'), ['m4', 'm5']);
      // Rows 2 and 3 arrive; row 1 is still missing.
      send(Command.page(chat: '#dev', limit: 2, before: 'm4'));
      expect(shown('#dev'), ['m2', 'm3', 'm4', 'm5']);
      expect(history.hasEarlier('#dev'), isTrue);
      send(Command.page(chat: '#dev', limit: 1, before: 'm2'));
      expect(shown('#dev'), ['mine', 'm1', 'm2', 'm3', 'm4', 'm5']);
    });

    test('a change to a row outside the window reaches the row held', () {
      send(Command.subscribe(limit: 1));
      send(Command.page(chat: '#dev', limit: 9, before: 'm5'));
      expect(history.rowsOf('#dev').first.status, 'queued');
      send(Command.receipt(chat: '#dev', id: 'mine', kind: 'history'));
      expect(history.rowsOf('#dev').first.status, 'retained');
      // New rows move the window on; what was known stays.
      send(Command.incoming(chat: '#dev', id: 'm6', author: 'mira', text: 'x'));
      send(Command.incoming(chat: '#dev', id: 'm7', author: 'mira', text: 'y'));
      expect(shown('#dev').length, 8);
      expect(history.total('#dev'), 8);
    });

    test('a refused request leaves what is known as it was', () {
      send(Command.subscribe(limit: 2));
      final before = history;
      final answer = send(
        Command.page(chat: '#dev', limit: 2, before: 'never'),
      );
      expect(answer.error, isNotNull);
      expect(history.rev, before.rev + 1);
      expect(shown('#dev'), ['m4', 'm5']);
      expect(history.known('#dev').keys, before.known('#dev').keys);
      // The value held before is not changed by what came after.
      send(Command.page(chat: '#dev', limit: 2, before: 'm4'));
      expect(before.rowsOf('#dev').map((r) => r.id), ['m4', 'm5']);
    });

    test('after a lost answer only what the next one says is known', () {
      send(Command.subscribe(limit: 2));
      send(Command.page(chat: '#dev', limit: 2, before: 'm4'));
      expect(shown('#dev'), ['m2', 'm3', 'm4', 'm5']);
      send(Command.online(true), lost: true);
      send(Command.receipt(chat: '#dev', id: 'mine', kind: 'peer'));
      // The rows paged in may have changed unseen: they are gone.
      expect(shown('#dev'), ['m4', 'm5']);
      expect(history.known('#dev').keys, unorderedEquals([0, 4, 5]));
      expect(history.resubscribe, isTrue);
      send(Command.subscribe(limit: 2));
      expect(history.resubscribe, isFalse);
    });

    test('a core started again is believed over the one before, and '
        'has to be subscribed to again', () {
      send(Command.subscribe(limit: 2));
      send(Command.page(chat: '#dev', limit: 2, before: 'm4'));
      send(Command.online(true));
      expect([history.rev, history.latest.online], [9, true]);
      expect(shown('#dev'), ['m2', 'm3', 'm4', 'm5']);
      // The new one knows one message, answers in full and counts from
      // one, however far the old one had counted.
      machine = ReferenceMachine();
      history = history.restart();
      expect([history.rev, history.resubscribe], [0, isTrue]);
      expect(shown('#dev'), isEmpty);
      send(Command.submit(chat: '#dev', id: 'again', text: 'hi'));
      expect([history.rev, history.latest.online], [1, false]);
      expect(history.resubscribe, isTrue);
      expect(history.windowed, isFalse);
      expect(shown('#dev'), ['again']);
      expect(history.total('#dev'), 1);
      send(Command.subscribe(limit: 2));
      expect(history.resubscribe, isFalse);
      expect(history.windowed, isTrue);
      expect(shown('#dev'), ['again']);
    });

    test('a new core whose first answers are lost is not taken for the '
        'old one going on', () {
      send(Command.subscribe(limit: 2));
      expect(history.rev, 7);
      expect(shown('#dev'), ['m4', 'm5']);
      // The new one's eighth answer is the first to arrive.
      machine = ReferenceMachine();
      history = history.restart();
      for (var i = 0; i < 7; i++) {
        send(Command.online(i.isEven), lost: true);
      }
      final first = send(
        Command.incoming(chat: '#dev', id: 'new', author: 'mira', text: 'x'),
      );
      expect([first.rev, history.rev], [8, 8]);
      expect(shown('#dev'), ['new']);
      expect(history.resubscribe, isTrue);
    });

    test('a snapshot that comes again, or late, changes nothing', () {
      send(Command.subscribe(limit: 2));
      final old = send(Command.online(true));
      final newest = send(
        Command.incoming(chat: '#dev', id: 'm6', author: 'mira', text: 'x'),
      );
      final before = history;
      for (final again in [newest, old]) {
        history = history.apply(again);
        expect(history, same(before));
      }
      expect(history.resubscribe, isFalse);
      expect(shown('#dev'), ['m4', 'm5', 'm6']);
      expect(history.latest.online, isTrue);
    });

    test('rows that look complete after a lost answer do not stand for '
        'the subscription: only the answer to a request for one does', () {
      // One chat, whose newest row is unsent and so comes with every
      // windowed answer, pages included.
      machine = ReferenceMachine(
        chats: const [Chat(id: '#dev', name: '#dev', kind: 'channel')],
      );
      for (final id in ['a', 'b', 'c']) {
        machine.handleLine(
          Command.submit(chat: '#dev', id: id, text: id).encode(),
        );
      }
      machine.handleLine(
        Command.receipt(chat: '#dev', id: 'a', kind: 'peer').encode(),
      );
      machine.handleLine(
        Command.receipt(chat: '#dev', id: 'b', kind: 'peer').encode(),
      );
      send(Command.subscribe(limit: 1));
      expect(history.resubscribe, isFalse);
      send(Command.online(true), lost: true);
      final page = send(Command.page(chat: '#dev', limit: 1, before: 'c'));
      expect(page.windows?.keys, ['#dev']);
      expect(shown('#dev'), ['b', 'c']);
      expect(history.resubscribe, isTrue);
      // More of the same does not settle it, nor a request refused.
      send(Command.page(chat: '#dev', limit: 1, before: 'b'));
      expect(history.resubscribe, isTrue);
      send(Command.subscribe(limit: 0));
      expect(history.resubscribe, isTrue);
      // Once asked, there is nothing to ask until the answer is in.
      history = history.subscribing(99);
      expect(history.resubscribe, isFalse);
      send(Command.page(chat: '#dev', limit: 1, before: 'b'));
      expect(history.resubscribe, isFalse);
      // An answer lost on the way may have been that one.
      send(Command.online(false), lost: true);
      send(Command.online(true));
      expect(history.resubscribe, isTrue);
      send(Command.subscribe(limit: 1));
      expect(history.resubscribe, isFalse);
    });

    test('what the newest answer says of the core is what is believed', () {
      Snapshot answer(int rev, {String? error, String? storage, bool? can}) =>
          wire(
            Snapshot(
              rev: rev,
              error: error,
              storageError: storage,
              online: rev.isOdd,
              reactions: can,
              chats: const [],
              rows: const [],
              windows: const {},
              extra: const [],
            ),
          );
      history = history.apply(answer(1, error: 'no', storage: 'full'));
      expect(
        [
          history.latest.error,
          history.latest.storageError,
          history.latest.reactions,
          history.latest.online,
        ],
        ['no', 'full', null, true],
      );
      history = history.apply(answer(2, can: true));
      expect(
        [
          history.latest.error,
          history.latest.storageError,
          history.latest.reactions,
          history.latest.online,
        ],
        [null, null, true, false],
      );
    });

    test('a row beyond a chat\'s stated length makes the chat longer', () {
      send(Command.subscribe(limit: 2));
      final next = send(
        Command.incoming(chat: '#dev', id: 'm6', author: 'mira', text: 'x'),
        lost: true,
      );
      // The same news as a page of another chat would carry it.
      history = history.apply(
        Snapshot(
          rev: history.rev + 1,
          online: false,
          chats: next.chats,
          rows: const [],
          windows: const {'@mira': Window(start: 0, total: 0)},
          extra: [next.rows.last],
        ),
      );
      expect(history.total('#dev'), 7);
      expect(shown('#dev'), ['m4', 'm5', 'm6']);
    });

    test('a page after a lost answer shows nothing as the latest, and '
        'subscribing again is what is offered', () {
      send(Command.subscribe(limit: 2));
      send(Command.online(true), lost: true);
      send(Command.page(chat: '#dev', limit: 2, before: 'm4'));
      expect(history.resubscribe, isTrue);
      // The unsent row comes with every answer; the latest rows did not.
      expect(history.known('#dev').keys, unorderedEquals([0, 2, 3]));
      expect(shown('#dev'), isEmpty);
      expect(history.hasEarlier('#dev'), isTrue);
      expect(history.total('@mira'), isNull);
      expect(history.hasEarlier('@mira'), isTrue);
      expect(offered('@mira').encode(), '{"op":"snapshot","limit":3}');
      send(offered('@mira'));
      expect(history.resubscribe, isFalse);
      expect(shown('#dev'), ['m2', 'm3', 'm4', 'm5']);
      expect(history.hasEarlier('@mira'), isFalse);
    });

    test('a plain snapshot after windows knows everything again, and '
        'windows after that forget none of it', () {
      send(Command.subscribe(limit: 2));
      send(const Command.snapshot());
      expect(history.windowed, isFalse);
      expect(shown('#dev').length, 6);
      expect(history.rowsOf('#dev').last.quoted, isNull);
      send(Command.subscribe(limit: 2));
      send(Command.receipt(chat: '#dev', id: 'mine', kind: 'peer'));
      expect(history.windowed, isTrue);
      expect(shown('#dev').length, 6);
      expect(history.rowsOf('#dev').first.status, 'sent');
      expect(history.hasEarlier('#dev'), isFalse);
    });
  });
}
