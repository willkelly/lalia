// Properties of the chat state machine in doc/contract.md, checked on
// the Dart reference implementation.

import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';

import 'support/commands.dart';
import 'support/hegel.dart';

/// The state a snapshot shows.  A note's `from` and `splices` say how
/// it got there, not where it is.
String body(Snapshot s) => jsonEncode({
  'online': s.online,
  'rows': [for (final r in s.rows) r.toJson()],
  'docs': [
    for (final d in s.docs ?? const <Doc>[])
      d.toJson()
        ..remove('from')
        ..remove('splices'),
  ],
});

/// The revisions of each note that were edits made here, and those of
/// them a receipt has named, kept by the test from the commands it sent.
typedef LocalEdits = Map<(String, String), ({Set<int> made, Set<int> settled})>;

bool lone(String text) => wellFormed(text) != text;

/// What the contract says of shared notes, for one step.
void checkDocs(
  Snapshot before,
  Map<String, Object?> command,
  Snapshot after,
  LocalEdits local,
) {
  final why = '${jsonEncode(command)} -> ${jsonEncode(after.toJson())}';
  final was = before.docs, now = after.docs;
  if (was == null || now == null) fail('no docs: $why');
  // One note per chat, in the directory's order, for good.
  expect(
    [for (final d in now) (d.chat, d.id)],
    [for (final c in after.chats) (c.id, 'notes')],
    reason: why,
  );
  expect(
    after.errorKind,
    after.error == null
        ? isNull
        : isIn(const [
            null, 'unknown_document', 'base', 'permission', 'size',
            'edit_token', 'offset', //
          ]),
    reason: why,
  );
  final op = command['op'];
  final named = (command['chat'], command['id']);
  for (var i = 0; i < now.length; i++) {
    final a = was[i], b = now[i];
    final mine = local.putIfAbsent((
      b.chat,
      b.id,
    ), () => (made: {}, settled: {}));
    // Whether the command was accepted and was about this note.
    final did = after.error == null && named == (b.chat, b.id) ? op : null;
    expect(b.saved, isTrue, reason: why);
    expect(b.editors, [if (b.editable) localMember, 'mira'], reason: why);
    expect(
      b.editable,
      did == 'doc_access' ? command['editable'] : a.editable,
      reason: why,
    );
    expect(lone(b.text), isFalse, reason: 'half a pair: $why');
    // Nobody else's selection is ever shown by a simulation, and the
    // last token is that of the last edit made here that went in.
    expect(b.selections, isEmpty, reason: why);
    expect(
      b.lastEdit,
      did == 'edit' ? command['edit_token'] : a.lastEdit,
      reason: why,
    );
    if (b.text == a.text) expect(b.title, a.title, reason: why);

    // The splices lead from the last text to this one, a step at a time,
    // within the text and between characters.
    expect(b.from, a.revision, reason: why);
    var text = a.text;
    for (final s in b.since(a) ?? fail('splices from elsewhere: $why')) {
      expect(s.isEmpty, isFalse, reason: 'empty splice: $why');
      expect(lone(s.insert), isFalse, reason: why);
      text = s.apply(text);
      expect(lone(text), isFalse, reason: 'splits a pair: $why');
    }
    expect(text, b.text, reason: 'splices do not lead here: $why');

    // One revision for each change integrated, and none otherwise.  A
    // change may leave the text as it was.
    final integrated = b.revision > a.revision;
    expect(b.revision, a.revision + (integrated ? 1 : 0), reason: why);
    if (integrated) {
      expect(did, isIn(const ['edit', 'edited']), reason: why);
      if (did == 'edit') mine.made.add(b.revision);
    } else {
      expect(b.text, a.text, reason: why);
    }

    // A receipt settles the local edit it names, and raises what its
    // kind of receiver is known to have.  Nothing else does: somebody
    // else's edit, in particular, acknowledges nothing.
    final revision = command['revision'];
    final kind = did == 'doc_receipt' ? command['kind'] : null;
    if (kind != null && revision is int) {
      expect(mine.made, contains(revision), reason: 'not local: $why');
      mine.settled.add(revision);
    }
    expect(
      [b.shared, b.retained],
      [
        kind == 'peer' && revision is int && revision > a.shared
            ? revision
            : a.shared,
        kind == 'history' && revision is int && revision > a.retained
            ? revision
            : a.retained,
      ],
      reason: why,
    );
    expect(
      b.pending,
      mine.made.difference(mine.settled).isNotEmpty,
      reason: 'pending: $why',
    );

    final at = command['at'], delete = command['delete'];
    final insert = command['insert'];
    if (did == 'edit' && command['base'] == a.revision) {
      // Nothing happened in between: the text is what was submitted.
      expect(b.text, command['text'], reason: why);
      expect(integrated, b.text != a.text, reason: why);
    } else if (did == 'edited' &&
        at is int &&
        delete is int &&
        insert is String) {
      expect(command['author'], 'mira', reason: why);
      expect(b.text, a.text.replaceRange(at, at + delete, insert), reason: why);
      expect(integrated, delete > 0 || insert.isNotEmpty, reason: why);
    }
  }
}

void checkStep(Snapshot before, Map<String, Object?> command, Snapshot after) {
  final why = '${jsonEncode(command)} -> ${jsonEncode(after.toJson())}';
  expect(after.rev, before.rev + 1, reason: why);
  final seq = command['seq'];
  expect(after.seq, seq is int && seq >= 0 ? seq : null, reason: why);
  if (after.error != null) {
    expect(body(after), body(before), reason: 'error changed state: $why');
  }
  expect(after.chats.map((c) => c.id), before.chats.map((c) => c.id));

  // Rows are only ever appended, and a row's identity never changes.
  expect(after.rows.length, greaterThanOrEqualTo(before.rows.length));
  expect(
    {for (final r in after.rows) (r.chat, r.id)}.length,
    after.rows.length,
    reason: 'duplicate row: $why',
  );
  for (var i = 0; i < before.rows.length; i++) {
    final a = before.rows[i], b = after.rows[i];
    expect(
      [b.chat, b.id, b.author, b.text, b.reply, b.ts],
      [a.chat, a.id, a.author, a.text, a.reply, a.ts],
      reason: why,
    );
    // Delivery facts are permanent.
    expect(!a.peer || b.peer, isTrue, reason: 'peer regressed: $why');
    expect(!a.history || b.history, isTrue, reason: 'history: $why');
    expect(!a.device || b.device, isTrue, reason: 'device: $why');
    expect(b.attempt, greaterThanOrEqualTo(a.attempt), reason: why);
    if (a.preview != null) {
      expect(b.preview?.toJson(), a.preview!.toJson(), reason: why);
    }
    if (a.confirmed) {
      expect(b.status, isNot('unconfirmed'), reason: why);
      // A confirmed message is never sent again.
      expect(b.attempt, a.attempt, reason: 'confirmed, sent again: $why');
    }
  }

  // What the person's retry and the network's refusal do to a send.
  final op = command['op'];
  if (after.error == null && (op == 'retry' || op == 'reject')) {
    Row named(Snapshot s) => s.rows.singleWhere(
      (r) => r.chat == command['chat'] && r.id == command['id'],
    );
    final a = named(before), b = named(after);
    final untouched = jsonEncode(a.toJson());
    if (op == 'retry' && a.status == 'unconfirmed') {
      expect(
        [b.status, b.attempt],
        before.online ? ['sending', a.attempt + 1] : ['queued', a.attempt],
        reason: why,
      );
    } else if (op == 'reject' &&
        (a.status == 'sending' || a.status == 'unconfirmed') &&
        a.attempt == command['attempt']) {
      expect(
        [b.status, b.attempt, b.reason],
        ['rejected', a.attempt, command['reason']],
        reason: why,
      );
    } else {
      expect(jsonEncode(b.toJson()), untouched, reason: 'no-op: $why');
    }
  }

  final dms = {
    for (final c in after.chats)
      if (c.isDm) c.id,
  };
  for (final r in after.rows) {
    expect(r.text.trim(), isNotEmpty, reason: why);
    expect(after.chats.any((c) => c.id == r.chat), isTrue, reason: why);
    if (r.reply != null) {
      expect(
        after.rows.any((o) => o.chat == r.chat && o.id == r.reply),
        isTrue,
        reason: 'dangling reply: $why',
      );
    }
    if (r.device) expect(dms, contains(r.chat), reason: why);
    for (final e in r.reactions.entries) {
      final members = e.value.members;
      expect(members.toSet().length, members.length, reason: why);
      expect(members.isNotEmpty || e.value.pending, isTrue, reason: why);
      if (after.online) expect(e.value.pending, isFalse, reason: why);
    }
    if (!r.outgoing) {
      expect(
        [r.status, r.attempt, r.confirmed, r.reason],
        ['received', 0, false, null],
        reason: why,
      );
      continue;
    }
    // Status is the best fact, else the send state.
    final expected = r.device
        ? 'delivered'
        : r.history
        ? 'retained'
        : r.peer
        ? 'sent'
        : null;
    if (expected != null) {
      expect(r.status, expected, reason: why);
      expect(r.reason, isNull, reason: why);
    } else {
      expect(
        ['queued', 'sending', 'unconfirmed', 'rejected'],
        contains(r.status),
        reason: why,
      );
      expect(r.reason != null, r.status == 'rejected', reason: why);
    }
    if (r.status == 'sending') expect(r.attempt, greaterThan(0));
  }
  if (after.online && !before.online) {
    expect(after.rows.any((r) => r.status == 'queued'), isFalse, reason: why);
  }
}

void main() {
  property('every step keeps the delivery invariants', (tc) {
    final m = ReferenceMachine();
    var before = m.handle({'op': 'snapshot'});
    final n = tc.draw(integers(min: 0, max: 40));
    final LocalEdits local = {};
    for (var i = 0; i < n; i++) {
      final command = drawCommand(tc, aim: before.rows, notes: before.docs);
      final after = m.handle(command);
      checkStep(before, command, after);
      checkDocs(before, command, after, local);
      before = after;
    }
  }, testCases: 500);

  property('replaying a command changes nothing', (tc) {
    final m = ReferenceMachine();
    final n = tc.draw(integers(min: 0, max: 25));
    var docs = m.handle({'op': 'snapshot'}).docs;
    for (var i = 0; i < n; i++) {
      final command = drawCommand(tc, notes: docs);
      final first = m.handle(command);
      final second = m.handle(command);
      docs = second.docs;
      // An edit to a note is a change with no identity of its own: made
      // again, it is made twice.
      final again = const {'edit', 'edited'}.contains(command['op']);
      if (first.error == null && !again) {
        expect(second.error, isNull, reason: jsonEncode(command));
        expect(body(second), body(first), reason: jsonEncode(command));
      }
    }
  }, testCases: 300);

  property('malformed lines are refused without effect', (tc) {
    final m = ReferenceMachine();
    m.handle({'op': 'submit', 'chat': '#dev', 'id': 'm1', 'text': 'hi'});
    final before = m.handle({'op': 'snapshot'});
    final line = tc.draw(
      oneOf([
        // The prefix keeps random text from being a valid command.
        text(maxSize: 30).map((t) => '!\$t'),
        sampled(const ['', '[]', 'null', '7', '{"op":7}', '{"seq":1}', '{']),
      ]),
    );
    final after = m.handleLine(line);
    expect(after.error, isNotNull, reason: line);
    expect(body(after), body(before));
  });

  property('a windowed answer is the full answer cut to its windows', (tc) {
    // Two machines sent the same events.  One is asked for windows and
    // pages; the other always answers in full, which is the truth.
    final asked = ReferenceMachine(), full = ReferenceMachine();
    var truth = full.handle({'op': 'snapshot'});
    asked.handle({'op': 'snapshot'});
    // The subscription the commands so far leave, by the contract.
    int? limit;
    final sent = <String>[];
    final n = tc.draw(integers(min: 1, max: 40));
    for (var step = 0; step < n; step++) {
      final (:command, :kind) = drawHistoryCommand(tc, truth, 'o$step');
      final before = truth;
      final tracked = limit != null;
      final answer = asked.handle(command);
      truth = full.handle(kind == 'event' ? command : {'op': 'snapshot'});
      if (kind == 'full') limit = null;
      if (command['limit'] case final int n when kind == 'subscribe') limit = n;
      sent.add(jsonEncode(command));
      final why = '${sent.join('\n')}\n-> ${jsonEncode(answer.toJson())}';
      expect(truth.error, isNull, reason: why);
      expect(answer.error != null, kind == 'refused', reason: why);

      // A page is cut by its own limit, anything else by the
      // subscription, which a page or a refused request leaves alone.
      final size = kind == 'page' ? command['limit'] : limit;
      if (size is! int) {
        // Line for line the full answer, but for a refusal's reason.
        final j = answer.toJson();
        expect(j.keys, isNot(contains('windows')), reason: why);
        expect(j.keys, isNot(contains('extra')), reason: why);
        expect(
          jsonEncode(
            j
              ..remove('error')
              ..remove('error_kind'),
          ),
          jsonEncode(truth.toJson()..remove('error')),
          reason: why,
        );
        continue;
      }

      // Everything but the rows is as in the full answer.
      Map<String, Object?> rest(Snapshot s) => s.toJson()
        ..remove('rows')
        ..remove('windows')
        ..remove('extra')
        ..remove('error')
        ..remove('error_kind');
      expect(jsonEncode(rest(answer)), jsonEncode(rest(truth)), reason: why);

      // A window for every chat, empty ones too, or for the page's alone:
      // the rows before the end of the chat, or before the page's cursor.
      List<Row> of(Snapshot s, String chat) => [
        for (final r in s.rows)
          if (r.chat == chat) r,
      ];
      final ends = <String, int>{};
      final windows = <String, Object?>{};
      for (final chat in truth.chats.map((c) => c.id)) {
        if (kind == 'page' && command['chat'] != chat) continue;
        final all = of(truth, chat);
        final end = kind == 'page'
            ? all.indexWhere((r) => r.id == command['before'])
            : all.length;
        ends[chat] = end;
        windows[chat] = {
          'start': end > size ? end - size : 0,
          'total': all.length,
        };
      }
      expect(answer.toJson()['windows'], windows, reason: why);

      // Each row with its place in its chat and, on a reply, what it
      // answers: in `rows` if its window has it; otherwise in `extra` if
      // it is unfinished or the command changed it, and not if neither.
      final places = <String, int>{};
      final rows = <Object?>[];
      final extra = [...?answer.extra];
      for (final row in truth.rows) {
        final i = places.update(row.chat, (n) => n + 1, ifAbsent: () => 0);
        final parent = of(
          truth,
          row.chat,
        ).where((r) => r.id == row.reply).firstOrNull;
        final view = {
          ...row.toJson(),
          'index': i,
          if (parent != null)
            'quoted': {'author': parent.author, 'text': parent.text},
        };
        final end = ends[row.chat];
        if (end != null && i < end && i >= end - size) {
          rows.add(view);
          continue;
        }
        final was = of(before, row.chat);
        final changed =
            tracked &&
            (i >= was.length ||
                jsonEncode(was[i].toJson()) != jsonEncode(row.toJson()));
        // A reaction applied without effect is a change too.
        final named =
            tracked &&
            kind == 'event' &&
            command['chat'] == row.chat &&
            (command['id'] ?? command['msg']) == row.id;
        final next = extra.firstOrNull;
        if (next != null && next.chat == row.chat && next.index == i) {
          expect(extra.removeAt(0).toJson(), view, reason: why);
          expect(
            row.unfinished || changed || named,
            isTrue,
            reason: 'needless extra ${row.chat} $i: $why',
          );
        } else {
          expect(
            row.unfinished || changed,
            isFalse,
            reason: 'missing extra ${row.chat} $i: $why',
          );
        }
      }
      expect(extra, isEmpty, reason: 'unknown or misplaced extra: $why');
      expect(answer.toJson()['rows'], rows, reason: why);
    }
  }, testCases: 500);

  test('subscribing, paging and refused requests, line by line', () {
    final m = ReferenceMachine();
    String row(Row r) {
      final quoted = r.quoted;
      return '${r.id}@${r.index} ${r.status}'
          '${quoted == null ? '' : ' re ${quoted.author}: ${quoted.text}'}';
    }

    String brief(Snapshot s) {
      final windows = s.windows;
      if (windows == null) return 'full ${s.rows.map((r) => r.id)}';
      final dev = windows['#dev'];
      return '${s.error == null ? '' : 'refused '}'
          '${windows.length} #dev ${dev?.start}/${dev?.total} '
          '${s.rows.map(row)} ${s.extra?.map(row)}';
    }

    final all = m.chats.length;
    final one = '$all #dev 1/2 (b@1 queued re will: hi) (a@0 queued)';
    expect(windowScript.map(m.handleLine).map(brief).toList(), [
      'full (a)',
      'full (a, b)',
      one,
      // The page: one window, and the unsent row outside it all the same.
      '1 #dev 0/2 (a@0 queued) (b@1 queued re will: hi)',
      // Refused requests are answered as subscribed: also one that
      // says null where it means nothing, which is not leaving it out.
      for (var i = 0; i < 8; i++) 'refused $one',
      // A change outside the window is sent once,
      '$all #dev 1/2 (b@1 queued re will: hi) (a@0 sent)',
      '$all #dev 2/3 (c@2 received) (b@1 queued re will: hi)',
      '$all #dev 2/3 (c@2 received) (b@1 queued re will: hi)',
      // and so is this one.
      '$all #dev 2/3 (c@2 received) (b@1 retained re will: hi)',
      '$all #dev 2/3 (c@2 received) ()',
      'full (a, b, c)',
    ]);
    // A refused request keeps its seq, when that much of it was sound.
    expect(m.handleLine(windowScript[4]).seq, 5);
  });

  group('scenarios', () {
    late ReferenceMachine m;
    Snapshot run(Map<String, Object?> c) => m.handle(c);
    Row only(Snapshot s) => s.rows.single;
    setUp(() => m = ReferenceMachine());

    test('P04: receipts in any order leave one retained line', () {
      run({'op': 'online', 'value': true});
      run({'op': 'submit', 'chat': '#dev', 'id': 'm42', 'text': 'hi'});
      final receipts = [
        {'op': 'receipt', 'chat': '#dev', 'id': 'm42', 'kind': 'history'},
        {'op': 'receipt', 'chat': '#dev', 'id': 'm42', 'kind': 'peer'},
      ];
      for (final r in [...receipts, ...receipts]) {
        expect(run(r).error, isNull);
      }
      final s = run({
        'op': 'timeout',
        'chat': '#dev',
        'id': 'm42',
        'attempt': 1,
      });
      expect(only(s).status, 'retained');
      expect(
        [only(s).peer, only(s).history, only(s).device],
        [true, true, false],
      );
    });

    test('W06: a retry and a late original confirm one line', () {
      run({'op': 'online', 'value': true});
      run({'op': 'submit', 'chat': '@mira', 'id': 'a', 'text': 'Yes, please!'});
      var s = run({'op': 'timeout', 'chat': '@mira', 'id': 'a', 'attempt': 1});
      expect(only(s).status, 'unconfirmed');
      s = run({'op': 'retry', 'chat': '@mira', 'id': 'a'});
      expect([only(s).status, only(s).attempt], ['sending', 2]);
      run({'op': 'receipt', 'chat': '@mira', 'id': 'a', 'kind': 'device'});
      s = run({'op': 'receipt', 'chat': '@mira', 'id': 'a', 'kind': 'device'});
      expect(only(s).status, 'delivered');
      // The retry's own timer fires late.
      s = run({'op': 'timeout', 'chat': '@mira', 'id': 'a', 'attempt': 2});
      expect(only(s).status, 'delivered');
    });

    test('W11: queued work is sent once on reconnect', () {
      run({
        'op': 'incoming',
        'chat': '#dev',
        'id': 'x',
        'author': 'mira',
        'text': 'sure!',
      });
      var s = run({'op': 'submit', 'chat': '#dev', 'id': 'a', 'text': 'first'});
      expect(s.rows.last.status, 'queued');
      run({
        'op': 'react',
        'chat': '#dev',
        'msg': 'x',
        'emoji': '❤️',
        'want': true,
        'opid': 'r1',
      });
      s = run({
        'op': 'react',
        'chat': '#dev',
        'msg': 'x',
        'emoji': '👍',
        'want': true,
        'opid': 'r2',
      });
      expect(s.rows.first.reactions['👍']!.pending, isTrue);
      // Two opposite toggles offline: no net change.
      s = run({
        'op': 'react',
        'chat': '#dev',
        'msg': 'x',
        'emoji': '👍',
        'want': false,
        'opid': 'r3',
      });
      expect(s.rows.first.reactions.keys, ['❤️']);
      s = run({'op': 'online', 'value': true});
      expect(s.rows.last.status, 'sending');
      expect(s.rows.first.reactions['❤️']!.members, ['will']);
      expect(s.rows.first.reactions['❤️']!.pending, isFalse);
      expect(s.rows.where((r) => r.text == 'first'), hasLength(1));
    });

    test('a queued row confirmed while offline is not sent again', () {
      run({'op': 'submit', 'chat': '#dev', 'id': 'a', 'text': 'first'});
      run({'op': 'receipt', 'chat': '#dev', 'id': 'a', 'kind': 'peer'});
      final s = run({'op': 'online', 'value': true});
      expect([only(s).status, only(s).attempt], ['sent', 0]);
    });

    Row script(String name) =>
        only(deliveryScripts[name]!.map(m.handleLine).toList().last);

    test('a preview can only describe a link once', () {
      final answers = deliveryScripts['immutable preview metadata']!
          .map(m.handleLine)
          .toList();
      expect(answers.map((s) => s.error == null), [
        true,
        false,
        false,
        false,
        false,
        false,
        false,
        true,
        true,
        false,
      ]);
      expect(only(answers.last).preview?.title, 'First');
    });

    test('a retry after a late receipt sends nothing more', () {
      final row = script('a retry after a late receipt');
      expect([row.status, row.attempt], ['sent', 1]);
    });

    test('a timed-out attempt can still be rejected, with the reason', () {
      final row = script('a rejection after a timeout');
      expect([row.status, row.reason], ['rejected', 'banned']);
      // The rejection is final: a retry does not send it again.
      final s = run({'op': 'retry', 'chat': '#dev', 'id': 'm1'});
      expect([only(s).status, only(s).attempt], ['rejected', 1]);
    });

    test('a rejection for an earlier attempt is ignored', () {
      deliveryScripts['a rejection after a timeout']!
          .take(3)
          .forEach(m.handleLine);
      run({'op': 'retry', 'chat': '#dev', 'id': 'm1'});
      final s = run({
        'op': 'reject',
        'chat': '#dev',
        'id': 'm1',
        'attempt': 1,
        'reason': 'banned',
      });
      expect(
        [only(s).status, only(s).attempt, only(s).reason],
        ['sending', 2, null],
      );
    });

    test('a receipt after a rejection leaves no reason behind', () {
      final row = script('a receipt after a rejection');
      expect([row.status, row.reason], ['sent', null]);
    });

    test('removed reaction keys count, but a refusal consumes no opid', () {
      run({'op': 'submit', 'chat': '#dev', 'id': 'x', 'text': 'board'});
      Snapshot set(String emoji, String id, bool want, {bool local = false}) =>
          run({
            'op': local ? 'react' : 'reacted',
            'chat': '#dev',
            'msg': 'x',
            'emoji': emoji,
            'want': want,
            'opid': id,
            if (!local) 'member': 'mira',
          });

      // A local no-op removal has no generation to retain.
      expect(set('absent', 'skip', false, local: true).error, isNull);
      String key(int i) =>
          i.toString().padLeft(4, '0') + '👍' * ((64 * 1024 - 128 - 4) ~/ 4);
      for (var i = 0; i < 16; i++) {
        expect(set(key(i), 'add$i', true).error, isNull);
        expect(set(key(i), 'remove$i', false).error, isNull);
      }
      expect(set('new', 'add0', true).error, isNull);
      for (final local in [true, false]) {
        final refused = set('new', 'again', true, local: local);
        expect(refused.error, isNotNull);
        expect(only(refused).reactions.containsKey('new'), isFalse);
        final added = set(key(0), 'again', true, local: local);
        expect(added.error, isNull);
        expect(only(added).reactions[key(0)]!.members, [
          if (!local) 'mira',
          'will',
        ]);
      }
    });

    test('W05: members keep their first place across removal', () {
      run({
        'op': 'incoming',
        'chat': '#dev',
        'id': 'x',
        'author': 'mira',
        'text': 'board',
      });
      Snapshot heart(String who, bool want, String opid) => run({
        'op': who == 'will' ? 'react' : 'reacted',
        'chat': '#dev',
        'msg': 'x',
        'emoji': '❤️',
        'want': want,
        'opid': opid,
        if (who != 'will') 'member': who,
      });
      heart('noah', true, 'n1');
      heart('will', true, 'w1');
      heart('kai', true, 'k1');
      heart('will', false, 'w2');
      var s = heart('will', true, 'w3');
      expect(s.rows.single.reactions['❤️']!.members, ['noah', 'will', 'kai']);
      // A replayed add after the remove stays applied once.
      s = heart('will', true, 'w1');
      s = heart('will', false, 'w2');
      expect(s.rows.single.reactions['❤️']!.members, ['noah', 'will', 'kai']);
    });
  });
}
