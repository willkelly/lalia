import 'dart:async';
import 'dart:io';
import 'dart:math';

import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show TestCase, integers, sampled;
import 'package:lalia/core/frb/api.dart';
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/calendar_time.dart' show dayAbove, utcOffset;
import 'package:lalia/ui/model.dart';

import 'support/hegel.dart';
import 'support/profiles.dart';
import 'support/timeline_fixture.dart';

int _day(num ms) => ms ~/ Duration.millisecondsPerDay;

const chat = '#general';
const epoch = 1700000000000;
final counts = <String, int>{};
final pairs = <String, int>{};
const actions = [
  'submit',
  'reply',
  'answered',
  'edit_post',
  'withdraw_post',
  'react on',
  'react off',
  'displayed',
  'resize',
  'older',
  'off screen',
  'retry submit',
  'retry reply',
  'retry edit_post',
  'retry withdraw_post',
  'retry react on',
  'retry react off',
];

// The domain is this step's successful operations on ONE message. A
// refused command isn't a transition on the message. Later steps can
// expand the generator (e.g. new commands on a withdrawn target).
String? impossible(String first, String next) {
  if (next == 'submit' || next == 'reply') return 'creation is first';
  if ((first == 'submit' || first == 'retry submit') && next == 'retry reply' ||
      (first == 'reply' || first == 'retry reply') && next == 'retry submit') {
    return 'one creation kind';
  }
  if (first == 'withdraw_post' || first == 'retry withdraw_post') {
    if (const {
      'answered',
      'edit_post',
      'withdraw_post',
      'react on',
      'react off',
      'displayed',
    }.contains(next)) {
      return 'generator selects live targets only';
    }
    if (first == 'retry withdraw_post' && next == 'off screen') {
      return 'off screen marks a fresh mutation, never a replay';
    }
  }
  return null;
}

String operation(Command command) => switch (command.op) {
  'snapshot' when command.args.containsKey('before') => 'older',
  'snapshot' when command.args.containsKey('limit') => 'subscribe',
  'submit' when command.args['reply'] != null => 'reply',
  'react' => command.args['want'] == true ? 'react on' : 'react off',
  _ => command.op,
};

extension on ItemRowDto {
  String get device => id.substring(0, 64);
  String get event => id.substring(64);
  bool get withdrawn => status == RowStatusDto.deleted;
  String get text => body.chat!.text;
  List<ReactionViewDto> get reactions => body.chat!.reactions;
}

int clockNow() => DateTime.now().millisecondsSinceEpoch;

class Message {
  Message(this.id, this.text, this.parent);
  final String id;
  final Message? parent;
  String text;

  /// The clock before the command and after its answer. The node signs its own
  /// time in between and ignores the time that a command brings.
  late int before, after;
  int? posted;
  late int place;
  String? gesture;
  String? event;
  bool withdrawn = false, reacted = false, edited = false;
  final seen = <String>{};

  void record(String op) {
    expect(actions, contains(op));
    for (final prior in seen) {
      pairs.update('$prior → $op', (n) => n + 1, ifAbsent: () => 1);
    }
    seen.add(op);
  }
}

class Session {
  Session(this.core, {this.path}) {
    listen();
  }

  void listen() {
    subscription = core.snapshots.listen(
      (answer) {
        ui = step(ui, CoreSnapshot(answer)).state;
        if (answer.seq case final number?) {
          answered = ui;
          final waiter = pending.remove(number);
          if (waiter == null) {
            unexpected.add(number);
          } else {
            waiter.complete(answer);
          }
        }
      },
      onDone: () {
        for (final entry in pending.entries) {
          entry.value.completeError(
            StateError('session ended before answer ${entry.key}'),
          );
        }
      },
    );
  }

  FrbCore core;
  final String? path;
  late StreamSubscription<Snapshot> subscription;
  final pending = <int, Completer<Snapshot>>{};
  final unexpected = <int>[];
  int seq = 0, size = 12;
  final model = <Message>[];
  final history = <({Message message, Command command})>[];
  UiState ui = UiState(clientId: 'test');
  late UiState answered;

  Future<Snapshot> dispatch(Command command) {
    final number = ++seq;
    final response = pending[number] = Completer<Snapshot>();
    core.send(command, number);
    return response.future;
  }

  Future<void> close() async {
    try {
      expect(pending.keys, isEmpty, reason: 'unanswered at end of session');
      expect(unexpected, isEmpty, reason: 'duplicate or unsolicited answers');
    } finally {
      await core.close();
      await subscription.cancel();
    }
  }

  Future<void> restart() async {
    await close();
    ui = UiState(clientId: 'test');
    core = await FrbCore.openLocal(
      dataDir: path!,
      localOnly: true,
      limit: size,
    );
    listen();
    counts.update('restart', (n) => n + 1, ifAbsent: () => 1);
  }

  /// Reads a chat through a window of the test's own, whether the app has it
  /// open or not. Then the app's windows are shown again.
  Future<({List<ItemRowDto> rows, bool hasMore})> read(
    int limit, {
    String? scope,
  }) async {
    final id = scope ?? core.opened.defaultChatIdHex;
    final number = core.adapterState.showNumber + BigInt.one;
    final shown = core.snapshots.firstWhere(
      (_) => core.adapterState.lastDeliveredShowNumber == number,
    );
    await showWindows(
      sessionId: core.opened.sessionId,
      showNumber: number,
      windows: [
        WindowRequestDto(chatIdHex: id, feature: FeatureDto.chat, limit: limit),
      ],
    );
    await shown;
    final ChatWindowState(:window, :items) = core.adapterState.chatWindow(id)!;
    expect(window.status.state, StateDto.ready);
    await dispatch(Command('snapshot', {'chat': chat}));
    return (
      rows: [for (final item in items) item.head],
      hasMore: window.hasMore,
    );
  }

  Future<String?> send(
    Command command, {
    bool? reject = false,
    Message? target,
  }) async {
    final answer = await dispatch(command);
    final op = operation(command);
    counts.update(
      answer.error != null ? 'reject $op' : op,
      (v) => v + 1,
      ifAbsent: () => 1,
    );
    if (reject != false) await check();
    if (reject != null) {
      expect(
        answer.error,
        reject ? isNotNull : isNull,
        reason: '${command.op} $seq',
      );
    }
    if (target != null) {
      history.add((message: target, command: command));
      target.record(op);
    }
    return answer.error;
  }

  Future<void> retry(int index) async {
    final (:message, :command) = history[index];
    final op = 'retry ${operation(command)}';
    await send(
      Command(command.op, {...command.args, 'ts': epoch + 100000 + seq}),
    );
    counts.update(op, (n) => n + 1, ifAbsent: () => 1);
    message.record(op);
    await check();
  }

  Future<void> observe(bool Function(Row row) changed) async {
    if (ui.core.rows.any(changed)) return;
    await core.snapshots.firstWhere((s) => s.rows.any(changed));
  }

  // A later watch notification must never make an early answer pass.
  Future<void> check() async {
    final screen = answered;
    // Check the whole store, including potential wrong targets off screen.
    final query = await read(model.length + 1);
    expect(query.hasMore, isFalse);
    expect(query.rows.length, model.length);
    expect(query.rows.map((r) => r.event).toSet().length, model.length);
    // Learn a new event's identity by client ID, independently of placement.
    // Each new post stands above all before it, whatever the clocks say.
    var top = 0;
    for (final msg in model) {
      final row = query.rows.singleWhere((r) => r.clientId == msg.id);
      msg.event ??= row.event;
      if (msg.posted == null) {
        final posted = msg.posted = row.body.chat!.postedMs;
        expect(posted, inInclusiveRange(msg.before, msg.after));
        msg.place = max(posted, top + 1);
      }
      top = msg.place;
    }
    for (var i = 0; i < model.length; i++) {
      final msg = model[i], actual = query.rows[i];
      expect(actual.device, core.opened.deviceIdHex);
      expect(actual.authorDeviceHex, core.opened.deviceIdHex);
      msg.gesture ??= '${core.opened.deviceIdHex}${msg.event}';
      expect(actual.id, msg.gesture);
      expect(actual.body.chat!.replyTo, msg.parent?.gesture);
      expect(
        actual.body.chat!.postedMs,
        msg.posted,
        reason: 'signed time of ${msg.id}',
      );
      expect(actual.place, msg.place, reason: 'place of ${msg.id}');
      expect(
        (
          actual.clientId,
          actual.event,
          actual.text,
          actual.withdrawn,
          actual.body.chat!.edited,
          actual.reactions.map((r) => r.emoji).join(),
        ),
        (
          msg.id,
          msg.event,
          msg.text,
          msg.withdrawn,
          msg.edited,
          msg.reacted ? '🙂' : '',
        ),
        reason: 'committed row $i after command $seq',
      );
    }
    final wanted = model.skip(max(0, model.length - size)).toList();
    final rows = screen.rowsOf(chat);
    expect(rows.length, wanted.length, reason: 'screen after command $seq');
    for (var i = 0; i < wanted.length; i++) {
      final msg = wanted[i], row = rows[i];
      expect(
        (
          row.id,
          screen.messageId(row),
          row.text,
          row.replyEvent,
          row.reactions.keys.join(),
        ),
        (
          msg.id,
          msg.gesture,
          msg.text,
          msg.parent?.gesture,
          msg.reacted ? '🙂' : '',
        ),
        reason: 'screen row $i after command $seq',
      );
      expect(
        screen.replyTarget(chat, msg.gesture),
        msg.withdrawn ? isNull : same(row),
      );
      expect(
        screen.reacted(chat, msg.gesture!, '🙂'),
        msg.reacted,
        reason: 'reaction lookup for $chat row $i after command $seq',
      );
      if (msg.withdrawn) expect(row.preview, isNull);
      // One day line above the first message of each day, also when some
      // of the messages are deleted.
      expect(
        dayAbove(rows, i, utcOffset) != null,
        i == 0 || _day(msg.place) != _day(wanted[i - 1].place),
        reason: 'day line above row $i after command $seq',
      );
    }
  }

  Future<Message> post({Message? parent, String? alias, int? clock}) async {
    final n = model.length + 1;
    final m = Message(alias ?? 'client-$n', 'post $n', parent);
    m.before = clockNow();
    await send(
      Command.submit(
        chat: chat,
        id: m.id,
        text: m.text,
        reply: parent?.gesture,
        ts: clock ?? epoch + seq,
      ),
      target: m,
    );
    m.after = clockNow();
    parent?.record('answered');
    model.add(m);
    await check();
    return m;
  }

  Command mutation(String op, String ref) => Command(op, {
    'chat': chat,
    'msg': ref,
    'opid': 'op-$seq',
    'ts': epoch + seq,
    if (op == 'edit_post') 'text': 'edit $seq',
  });

  Future<void> edit(Message m) async {
    final text = 'edit $seq';
    await send(mutation('edit_post', m.gesture!), target: m);
    m.text = text;
    m.edited = true;
    await checkVisible(m);
  }

  Future<void> withdraw(Message m) async {
    await send(mutation('withdraw_post', m.gesture!), target: m);
    m.withdrawn = true;
    m.reacted = false;
    m.text = '';
    await checkVisible(m);
  }

  Future<void> react(Message m) async {
    final want = !m.reacted;
    await send(
      Command.react(
        chat: chat,
        msg: m.gesture!,
        emoji: '🙂',
        want: want,
        opid: 'op-$seq',
      ),
      target: m,
    );
    m.reacted = want;
    await checkVisible(m);
  }

  Future<void> checkVisible(Message m) {
    final visible = model.indexOf(m) >= model.length - size;
    if (!visible) m.record('off screen');
    return check();
  }

  Future<void> resize(int limit) async {
    final before = size;
    size = limit;
    await send(Command.subscribe(limit: limit));
    // subscribe promises this size in the answer, even in a quiet chat.
    await check();
    for (final m in model.skip(max(0, model.length - max(before, size)))) {
      m.record('resize');
    }
  }

  Future<void> older(int count) async {
    final first = ui.rowsOf(chat).first;
    size += count;
    await send(
      Command.page(chat: chat, limit: count, before: ui.messageId(first)!),
    );
    await check();
    for (final m in model.skip(max(0, model.length - size))) {
      m.record('older');
    }
  }

  // All commands are sent before awaiting any answer. Superseding a
  // request may complete it with a newer window, never with an older one.
  Future<void> resizeTogether(List<int> limits) async {
    final answers = <Future<Snapshot>>[];
    for (final limit in limits) {
      answers.add(dispatch(Command.subscribe(limit: limit)));
    }
    final replies = await Future.wait(answers);
    for (final (i, answer) in replies.indexed) {
      expect(answer.error, isNull);
      final rows = answer.rows.where((r) => r.chat == chat);
      expect(limits.skip(i), contains(rows.length));
      expect(
        rows.map((r) => r.id),
        model.skip(model.length - rows.length).map((m) => m.id),
      );
    }
    counts.update(
      'overlapping subscribe',
      (n) => n + replies.length,
      ifAbsent: () => replies.length,
    );
    size = limits.last;
    await check();
  }
}

Future<void> run(Future<void> Function(Session s) play) async {
  final dir = await Directory.systemTemp.createTemp('timeline-');
  final core = await foundCore(dir.path, memberName: 'first', limit: 12);
  final session = Session(core, path: dir.path);
  try {
    await play(session);
  } finally {
    await session.close();
    await dir.delete(recursive: true);
  }
}

Future<void> peers(Future<void> Function(Session a, Session b) play) async {
  final dir = await Directory.systemTemp.createTemp('p');
  final sessions = <Session>[];
  try {
    final first = Session(
      await foundCore('${dir.path}/a', memberName: 'first', limit: 12),
    );
    sessions.add(first);
    final second = Session(
      await joinCore(
        first.core,
        '${dir.path}/b',
        memberName: 'second',
        limit: 12,
      ),
    );
    sessions.add(second);
    await play(first, second);
  } finally {
    for (final s in sessions.reversed) {
      await s.close();
    }
    await dir.delete(recursive: true);
  }
}

Future<void> rejectReferences(Session s, String missing) async {
  for (final command in [
    s.mutation('edit_post', missing),
    s.mutation('withdraw_post', missing),
    Command.submit(
      chat: chat,
      id: 'orphan',
      text: 'reply',
      reply: missing,
      ts: epoch + s.seq,
    ),
    for (final want in [true, false])
      Command.react(
        chat: chat,
        msg: missing,
        emoji: '🙂',
        want: want,
        opid: 'missing-$want',
      ),
    Command.displayed(chat, missing),
  ]) {
    expect(
      await s.send(command, reject: true),
      isMessageId(missing)
          ? 'This message is not on this device.'
          : 'invalid message id: $missing',
    );
  }
}

void main() {
  tearDownAll(() {
    stdout.writeln('native commands including replays: $counts');
    stdout.writeln('same-message pairs including replays: $pairs');
    final skipped = <String, List<String>>{};
    final missing = <String>[];
    for (final first in actions) {
      for (final next in actions) {
        final pair = '$first → $next';
        final reason = impossible(first, next);
        if (reason != null) {
          expect(pairs, isNot(contains(pair)));
          (skipped[reason] ??= []).add(pair);
        } else if (!pairs.containsKey(pair)) {
          missing.add(pair);
        }
      }
    }
    stdout.writeln('inapplicable pairs by reason: $skipped');
    stdout.writeln('uncovered attainable pairs: $missing');
  });

  property('timeline commands affect exactly the selected message', (
    TestCase tc,
  ) async {
    final steps = tc.draw(integers(min: 0, max: 20));
    await run((s) async {
      await s.send(const Command.snapshot());
      await s.check();
      for (var i = 0; i < steps; i++) {
        final live = s.model.where((m) => !m.withdrawn).toList();
        final action = tc.draw(
          sampled([
            'post',
            'resize',
            if (s.history.isNotEmpty) ...['retry', 'restart'],
            if (live.isNotEmpty) ...[
              'reply',
              'edit',
              'react',
              'withdraw',
              'displayed',
            ],
            if (s.model.length > s.size) 'older',
          ]),
        );
        switch (action) {
          case 'post':
            await s.post();
          case 'resize':
            await s.resize(tc.draw(integers(min: 1, max: 5)));
          case 'older':
            await s.older(tc.draw(integers(min: 1, max: 4)));
          case 'retry':
            await s.retry(tc.draw(integers(min: 0, max: s.history.length - 1)));
          case 'restart':
            await s.restart();
            for (var j = 0; j < s.history.length; j++) {
              await s.retry(j);
            }
          default:
            final m = live[tc.draw(integers(min: 0, max: live.length - 1))];
            switch (action) {
              case 'reply':
                await s.post(parent: m);
              case 'edit':
                await s.edit(m);
              case 'withdraw':
                await s.withdraw(m);
              case 'react':
                await s.react(m);
              case 'displayed':
                await s.send(Command.displayed(chat, m.gesture!));
                m.record('displayed');
                await s.check();
              default:
                fail('unhandled $action');
            }
        }
      }
    });
  }, testCases: 32);

  test(
    'every saved write can be the first command after restart',
    () => run((s) async {
      final post = await s.post();
      await s.post(parent: post);
      await s.edit(post);
      await s.react(post);
      await s.react(post);
      await s.withdraw(post);
      for (var i = 0; i < s.history.length; i++) {
        await s.restart();
        // No snapshot request, new post, or other wake before the answer.
        await s.retry(i);
      }
    }),
  );

  test(
    'commands and retries are answered in a hidden chat',
    () => run((a) async {
      final general = await a.post();
      // Create through the node so the adapter never selects this chat.
      final id = await createOfflineDm(a.core.opened);
      Future<List<ItemRowDto>> send(Command command) async {
        await a.send(command);
        expect(a.answered.rowsOf(id), isEmpty);
        expect(a.answered.rowsOf(chat).single.id, general.id);
        expect(a.core.visibleChatCount, 1);
        counts.update(
          'hidden ${operation(command)}',
          (n) => n + 1,
          ifAbsent: () => 1,
        );
        return (await a.read(3, scope: id)).rows;
      }

      final post = Command.submit(
        chat: id,
        id: 'hidden',
        text: 'first',
        ts: epoch,
      );
      var before = clockNow();
      final first = (await send(post)).single;
      expect(first.text, 'first');
      final posted = first.body.chat!.postedMs;
      expect(posted, inInclusiveRange(before, clockNow()));
      expect(first.place, posted);
      final target = first.id;
      final reply = Command.submit(
        chat: id,
        id: 'answer',
        text: 'next',
        reply: target,
        ts: epoch,
      );
      final edit = Command('edit_post', {
        'chat': id,
        'msg': target,
        'opid': 'edit',
        'text': 'changed',
        'ts': epoch + 1,
      });
      Command react(bool want) => Command.react(
        chat: id,
        msg: target,
        emoji: '🙂',
        want: want,
        opid: 'toggle-$want',
      );
      final withdraw = Command('withdraw_post', {
        'chat': id,
        'msg': target,
        'opid': 'withdraw',
        'ts': epoch + 2,
      });
      final displayed = Command.displayed(id, target);
      String? replyEvent;
      int? replied;
      Future<ItemRowDto> update(Command command) async {
        before = clockNow();
        final rows = await send(command);
        final after = clockNow();
        expect(rows, hasLength(2));
        final root = rows.singleWhere((r) => r.id == target);
        final answer = rows.singleWhere((r) => r.clientId == 'answer');
        replyEvent ??= answer.event;
        expect(answer.event, isNot(first.event));
        expect(answer.body.chat!.replyTo, target);
        expect(answer.text, 'next');
        if (replied == null) {
          replied = answer.body.chat!.postedMs;
          expect(replied, inInclusiveRange(before, after));
        }
        expect(rows.map((r) => r.body.chat!.postedMs), [posted, replied]);
        expect(rows.map((r) => r.place), [posted, max(replied!, posted + 1)]);
        expect(rows.map((r) => r.event), [first.event, replyEvent]);
        return root;
      }

      await update(reply);
      expect((await update(edit)).text, 'changed');
      expect((await update(react(true))).reactions.single.emoji, '🙂');
      expect((await update(react(false))).reactions, isEmpty);
      await update(displayed);
      expect((await update(withdraw)).withdrawn, isTrue);
      for (final command in [
        post,
        reply,
        edit,
        react(true),
        react(false),
        withdraw,
        displayed,
      ]) {
        final root = await update(command);
        expect(root.withdrawn, isTrue);
        expect(root.text, isEmpty);
        expect(root.reactions, isEmpty);
      }
    }),
  );

  // Visit all live states twice around paging and a replay in each
  // direction. A uniform draw rarely gets back to the same hidden row
  // before it is withdrawn. Check coverage here so a filtered run of
  // another test doesn't need to run this property.
  test('every attainable ordered pair on a post and a reply', () async {
    for (final reply in [false, true]) {
      await run((s) async {
        final root = await s.post();
        final target = reply ? await s.post(parent: root) : root;
        await s.post();
        Future<void> replayAll() async {
          final last = <String, int>{};
          for (final (i, entry) in s.history.indexed) {
            if (entry.message == target) last[operation(entry.command)] = i;
          }
          for (final i in last.values) {
            await s.retry(i);
          }
        }

        for (var round = 0; round < 2; round++) {
          await s.resize(1);
          await s.edit(target);
          await s.react(target);
          await s.react(target);
          await s.send(Command.displayed(chat, target.gesture!));
          target.record('displayed');
          await s.check();
          await s.post(parent: target);
          await s.older(s.model.length);
          await replayAll();
        }
        await s.resize(1);
        await s.withdraw(target);
        await replayAll();
        await s.older(s.model.length);
        await s.resize(1);
        await replayAll();
      });
    }
    expect(
      [
        for (final first in actions)
          for (final next in actions)
            if (impossible(first, next) == null &&
                !pairs.containsKey('$first → $next'))
              '$first → $next',
      ],
      isEmpty,
      reason: 'uncovered attainable ordered pairs',
    );
  });

  property(
    'retries after withdrawal never restore text or reactions',
    (TestCase tc) => run((s) async {
      final first = await s.post();
      final reply = await s.post(parent: first);
      final target = [first, reply][tc.draw(integers(min: 0, max: 1))];
      await s.edit(target);
      await s.react(target);
      await s.react(target);
      await s.withdraw(target);
      final pending = List.generate(s.history.length, (i) => i);
      while (pending.isNotEmpty) {
        await s.retry(
          pending.removeAt(tc.draw(integers(min: 0, max: pending.length - 1))),
        );
      }
      for (final (:message, :command) in s.history) {
        if (command.op == 'submit') continue;
        final other = message == first ? reply : first;
        await s.send(
          Command(command.op, {...command.args, 'msg': other.gesture}),
          reject: true,
        );
      }
    }),
    testCases: 8,
  );

  property(
    'the time that the app gives moves no reply from above its parent',
    (TestCase tc) => run((s) async {
      final root = await s.post();
      final skew = tc.draw(integers(min: 0, max: 86400000));
      final reply = await s.post(parent: root, clock: epoch - skew);
      await s.post(
        parent: reply,
        clock: epoch + tc.draw(integers(min: 0, max: 3)),
      );
    }),
    testCases: 8,
  );

  property(
    'replaying a submission preserves its original identity and stamp',
    (TestCase tc) => run((s) async {
      final offset = tc.draw(integers(min: 1, max: 86400000));
      final first = await s.post();
      final second = await s.post();
      final parent = [first, second][tc.draw(integers(min: 0, max: 1))];
      final reply = await s.post(parent: parent);
      Command repeat(Message m, {Message? parent, String? text}) =>
          Command.submit(
            chat: chat,
            id: m.id,
            reply: (parent ?? m.parent)?.gesture,
            text: text ?? m.text,
            ts: epoch + s.seq + offset,
          );
      for (final m in [first, reply]) {
        await s.send(repeat(m));
        await s.check();
        await s.send(repeat(m, text: 'different'), reject: true);
      }
      await s.send(
        repeat(reply, parent: parent == first ? second : first),
        reject: true,
      );
    }),
    testCases: 8,
  );

  for (final kind in ['malformed', 'unknown device', 'unknown event']) {
    test(
      'every command refuses $kind',
      () => run((s) async {
        final first = await s.post();
        await s.post();
        final missing = switch (kind) {
          'unknown device' => '${'f' * 64}${first.event}',
          'unknown event' =>
            '${s.core.opened.deviceIdHex}${'f' * 32}',
          _ => 'missing',
        };
        await rejectReferences(s, missing);
      }),
    );
  }

  // Expected red until step 2 (WINDOW). Rust supplies lowercase IDs to
  // the app today. Two spellings supplied directly to show() share one
  // wake token but have separate cached rows on dbca5cd4.
  test(
    'step 2 WINDOW: a second spelling cannot hide a post in the original chat',
    () => run((s) async {
      final first = await s.post();
      final other = s.core.opened.defaultChatIdHex.toUpperCase();
      // Accepting an alias or giving it a window error are both fine.
      // Neither can acknowledge a post while #general lacks that post.
      await s.send(
        Command('snapshot', {'chat': other, 'limit': 1}),
        reject: null,
      );
      await s.post();
      await s.edit(first);
    }),
  );

  for (final bad in ['#old-channel', 'ff' * 32]) {
    property(
      'a bad window cannot interrupt a good window: $bad',
      (TestCase tc) => run((s) async {
        await s.post();
        final unknown = '00' * 32;
        final unreadable = 'x' * tc.draw(integers(min: 1, max: 65));
        final broken = [bad, unknown, unreadable];
        for (final id in broken) {
          final limit = tc.draw(integers(min: 1, max: 4));
          final valid = RegExp(r'^[0-9a-f]{64}$').hasMatch(id);
          await s.send(
            Command('snapshot', {'chat': id, 'limit': limit}),
            // Until visibility policy lands, an unknown, well-formed
            // chat may answer with an empty window or a window error.
            reject: valid ? null : true,
          );
          // An invalid selection used to poison the full show map. Check
          // the next successful command before issuing a write that waits
          // for its frame: refusal must not leave the stream stuck.
          await s.resize(limit);
          final bounds = s.answered.core.toJson()['timeline_bounds'];
          expect(bounds, containsPair(id, containsPair('loaded', 0)));
          if (!valid) {
            expect(bounds, containsPair(id, containsPair('error', isNotEmpty)));
          }
          await s.post();
          await s.edit(s.model.first);
          await s.resize(5);
        }
      }),
      testCases: 8,
    );
  }

  test(
    'a real message from another chat is not a valid target',
    () => run((a) async {
      await a.post();
      final dm = await createOfflineDm(a.core.opened);
      await a.send(Command('snapshot', {'chat': dm, 'limit': 12}));
      await a.send(
        Command.submit(chat: dm, id: 'only-in-dm', text: 'other', ts: epoch),
      );
      final target = a.answered.messageId(a.answered.rowsOf(dm).single)!;
      await rejectReferences(a, target);
      final rows = (await a.read(2, scope: dm)).rows;
      expect(rows.single.text, 'other');
      expect(rows.single.reactions, isEmpty);
      expect(rows.single.withdrawn, isFalse);
    }),
  );

  // Expected red for reuse on dbca5cd4. The app generates a fresh action ID
  // per post. Step 2 also scopes the derived event ID by chat. The screens
  // must cope with equal IDs from earlier versions when the UI freeze ends.
  for (final reuse in [false, true]) {
    test(
      'chat screens: two visible chats keep gestures scoped: reuse action ID = $reuse',
      () => run((s) async {
        final first = await s.post(alias: 'shared');
        await s.react(first);
        final dm = await createOfflineDm(s.core.opened);
        await s.send(Command('snapshot', {'chat': dm, 'limit': 1}));
        await s.check();
        await s.send(
          Command.submit(
            chat: dm,
            id: reuse ? first.id : 'distinct',
            text: 'elsewhere',
            ts: first.posted!,
          ),
        );
        final other = (await s.read(2, scope: dm)).rows.single;
        final row = s.answered.rowsOf(dm).single;
        expect(row.text, 'elsewhere');
        expect(row.eventId, other.id);
        expect(row.reactions, isEmpty);
        await s.check();
      }),
    );
  }

  test(
    'two devices reuse one action id and receive distinct reactions and replies',
    () => peers((a, b) async {
      for (final s in [a, b]) {
        await s.send(
          Command.submit(
            chat: chat,
            id: 'shared',
            text: s == a ? 'one' : 'two',
            ts: epoch,
          ),
        );
      }
      for (final s in [a, b]) {
        await s.observe((r) => r.text == (s == a ? 'two' : 'one'));
        final posts = (await s.read(3)).rows;
        // The key of the device goes into the event ID.
        expect(posts.map((r) => r.event).toSet(), hasLength(2));
        expect(posts.map((r) => r.device).toSet(), {
          a.core.opened.deviceIdHex,
          b.core.opened.deviceIdHex,
        });
        final ids = <String>{};
        for (final post in posts) {
          final row = s.ui.rowsOf(chat).singleWhere((r) => r.text == post.text);
          final gesture = s.ui.messageId(row)!;
          expect(gesture, '${post.device}${post.event}');
          expect(ids.add(gesture), isTrue);
          expect(s.ui.replyTarget(chat, gesture), same(row));
        }
      }
      final originals = (await a.read(3)).rows;
      final reacted = <String>{};
      for (final post in originals) {
        final row = a.ui.rowsOf(chat).singleWhere((r) => r.text == post.text);
        final gesture = a.ui.messageId(row)!;
        await a.send(
          Command.react(
            chat: chat,
            msg: gesture,
            emoji: '🙂',
            want: true,
            opid: 'react-${post.text}',
          ),
        );
        reacted.add(post.device);
        final stored = (await a.read(5)).rows;
        for (final original in originals) {
          final actual = stored.singleWhere(
            (r) => r.device == original.device && r.event == original.event,
          );
          expect(actual.reactions.map((r) => r.emoji), [
            if (reacted.contains(original.device)) '🙂',
          ]);
        }
        for (final s in [a, b]) {
          await s.observe(
            (r) => r.text == post.text && r.reactions.containsKey('🙂'),
          );
          for (final original in originals) {
            final visible = s.ui
                .rowsOf(chat)
                .singleWhere((r) => r.text == original.text);
            expect(
              visible.reactions.containsKey('🙂'),
              reacted.contains(original.device),
            );
          }
        }
        final text = 'reply to ${post.text}';
        await a.send(
          Command.submit(
            chat: chat,
            id: 'answer-${post.text}',
            reply: gesture,
            text: text,
            ts: epoch,
          ),
        );
        final answer = (await a.read(
          5,
        )).rows.singleWhere((r) => r.text == text);
        expect(answer.body.chat!.replyTo, post.id);
        await b.observe((r) => r.text == text);
        for (final s in [a, b]) {
          final reply = s.ui.rowsOf(chat).singleWhere((r) => r.text == text);
          expect(reply.replyEvent, gesture);
          expect(s.ui.replyTarget(chat, reply.replyEvent)?.text, post.text);
        }
      }
    }),
  );

  test(
    'a 32-hex client alias cannot address another post',
    () => run((s) async {
      final first = await s.post();
      final alias = first.event!.substring(first.event!.length - 32);
      final second = await s.post(alias: alias);
      await s.edit(second);
      await s.send(s.mutation('edit_post', alias), reject: true);
    }),
  );

  test(
    'old edit, withdrawal and reaction survive a window update',
    () => run((s) async {
      for (var n = 0; n < 6; n++) {
        await s.post();
      }
      await s.edit(s.model[3]);
      await s.withdraw(s.model[1]);
      await s.react(s.model[2]);
      await s.resize(2);
      await s.older(4);
    }),
  );

  test(
    'quiet resizes and the next post use only the current size',
    () => run((s) async {
      for (var n = 0; n < 4; n++) {
        await s.post();
      }
      for (final limit in [4, 1, 3, 2]) {
        await s.resize(limit);
      }
      await s.resizeTogether([3, 4, 1]);
      await s.post();
    }),
  );
}
