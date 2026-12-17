import 'dart:async';

import 'package:lalia/core/core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_account.dart';
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/ui/account.dart';

const String origin = 'https://auth.example.org';
final String endpoint = 'ab' * 32;

/// The [n]th ticket: 64 hex digits found nowhere else.
String ticket(int n) => '${n.toRadixString(16).padLeft(6, '0')}fe' * 8;

/// The page that confirms a registration, as the contract has it, and
/// in its older form.
String page(String ticket, {bool legacy = false}) =>
    '$origin/register/open${legacy ? '?' : '#'}ticket=$ticket';

/// Addresses that carry [t] and are not that page.
List<String> hostilePages(String t) => [
  'http://auth.example.org/register/open#ticket=$t',
  'https://evil.example/register/open#ticket=$t',
  'https://auth.example.org.evil.example/register/open#ticket=$t',
  'https://auth.example.org@evil.example/register/open#ticket=$t',
  'https://user@auth.example.org/register/open#ticket=$t',
  'https://auth.example.org:444/register/open#ticket=$t',
  'https://AUTH.example.org/register/open#ticket=$t',
  '$origin/register/open#ticket=$t&next=1',
  '$origin/register/open?ticket=$t#more',
  '$origin/register/open?ticket=$t&next=1',
  '$origin/register/open?next=1#ticket=$t',
  '$origin/register/open/#ticket=$t',
  '$origin/register/../register/open#ticket=$t',
  '$origin/other#ticket=$t',
  '$origin/register/open#ticket=${t.toUpperCase()}',
  '$origin/register/open#ticket=${t.substring(1)}',
  '$origin/register/open#ticket=${t}0',
  '$origin/register/open#ticket=$t\n',
  // No host, a host that only looks the same, and a scheme that is
  // the same only to some.
  'https:///register/open#ticket=$t',
  'https://auth.example.org./register/open#ticket=$t',
  'https://xn--uth-5cd.example.org/register/open#ticket=$t',
  'https://аuth.example.org/register/open#ticket=$t',
  'HTTPS://auth.example.org/register/open#ticket=$t',
  'https://auth.example.org:443/register/open#ticket=$t',
  'https://:pw@auth.example.org/register/open#ticket=$t',
  // More than the one ticket, or one that is not written plainly.
  '$origin/register/open#ticket=$t#ticket=$t',
  '$origin/register/open?ticket=$t#ticket=$t',
  '$origin/register/open#ticket=${t.replaceFirst('fe', '%66e')}',
  '$origin/register/open#ticket=${t.substring(0, 62)}%66',
  '$origin/register/open#ticket=${t}fe',
  '$origin/register/open/extra#ticket=$t',
  '$origin/x/register/open#ticket=$t',
  '$origin//register/open#ticket=$t',
  '$origin/register/open;v=1#ticket=$t',
  '$origin/register/open#ticket=',
  '$origin/register/open',
  ' $origin/register/open#ticket=$t',
  'javascript:alert("$t")',
  t,
];

/// What one fire of the state machine did.
typedef Fired = ({
  AccountUi before,
  AccountEvent event,
  AccountUi after,
  List<AccountEffect> effects,
});

/// The account screen's state machine on the reference client, with
/// every command and answer held back until the test lets it through,
/// so that tests control their order.
class AccountSim {
  /// [configured] is whether there is a registration service, and
  /// [cached] the account the last run was registered as.
  AccountSim({this.configured = true, String? cached})
    : client = ReferenceAccount(
        origin: configured ? origin : null,
        endpoint: endpoint,
        cached: cached,
      ) {
    _start();
  }

  final bool configured;
  ReferenceAccount client;
  AccountUi ui = AccountUi();

  /// Commands the screen has sent and the core has not read.
  final List<Map<String, Object?>> toCore = [];

  /// The request at the registration service.
  Request? working;

  /// Answers and other snapshots on their way to the screen.
  final List<({Account? account, int? seq, AccountAnswer? answer})> toUi = [];

  /// The effects of the most recent [fire], and every command and page
  /// since the start.
  List<AccountEffect> effects = const [];
  final List<AccountSend> sent = [];
  final List<OpenBrowser> opened = [];

  /// Every failure the core has answered with, and those of them that
  /// were its own refusal of a command.
  final List<String> errors = [];
  final List<String> refused = [];

  /// Told of every [fire].
  void Function(Fired)? observer;

  void _start() {
    fire(const AccountStarted());
    unprompted();
  }

  void fire(AccountEvent event) {
    final before = ui;
    final (after, effects) = accountStep(ui, event);
    ui = after;
    this.effects = effects;
    for (final effect in effects) {
      switch (effect) {
        case AccountSend(:final command, :final seq):
          sent.add(effect);
          toCore.add(command.toJson(seq));
        case OpenBrowser():
          opened.add(effect);
      }
    }
    observer?.call((
      before: before,
      event: event,
      after: after,
      effects: effects,
    ));
  }

  void _answer(AccountReply reply) {
    if (reply.error case final error?) errors.add(error);
    toUi.add((account: client.view, seq: reply.seq, answer: reply.answer));
  }

  /// The core reads the next command.
  void read() {
    final line = toCore.removeAt(0);
    if (line['op'] == 'register_cancel') {
      working = null;
      client.cancel(line).forEach(_answer);
      return;
    }
    switch (client.line(line)) {
      case Respond(:final reply):
        if (reply.error case final error?) refused.add(error);
        _answer(reply);
      case final Request request:
        working = request;
      case null:
        throw StateError('not a registration command: $line');
    }
  }

  /// The registration service answers the request under way.
  void complete(Outcome outcome) {
    working = null;
    _answer(client.complete(outcome));
  }

  /// A snapshot about something else.
  void unprompted() =>
      toUi.add((account: client.view, seq: null, answer: null));

  /// The screen sees the next snapshot.
  void deliver() {
    final next = toUi.removeAt(0);
    fire(AccountArrived(next.account, seq: next.seq, answer: next.answer));
  }

  /// Lets everything through that is on its way, and what that causes.
  void settle() {
    // A screen that answers every snapshot with a command never rests.
    for (var n = 0; toCore.isNotEmpty || toUi.isNotEmpty; n++) {
      if (n > 1000) throw StateError('the screen keeps sending');
      if (toCore.isNotEmpty) {
        read();
      } else {
        deliver();
      }
    }
  }

  /// Fires [event] and lets through what it causes.
  void press(AccountEvent event) {
    fire(event);
    settle();
  }

  /// The service answers, and the screen hears of it.
  void answer(Outcome outcome) {
    settle();
    complete(outcome);
    settle();
  }

  /// The app and its core stop and start again.  What was on its way
  /// is lost; the profile remembers what it remembers.
  void restart() {
    client = ReferenceAccount(
      origin: client.origin,
      endpoint: endpoint,
      cached: client.remembered,
    );
    toCore.clear();
    toUi.clear();
    working = null;
    ui = AccountUi();
    _start();
  }

  AccountView get view => AccountView(ui);
  String? get state => ui.account?.state;
}

/// The reference machine as a [Core] that is no simulator and whose
/// account is the peer's: its registration requests wait for the test
/// to say how they ended.
class HeldCore implements Core {
  /// [configured] is whether the peer has a registration service.
  HeldCore({String? cached, bool configured = true})
    : client = ReferenceAccount(
        origin: configured ? origin : null,
        endpoint: endpoint,
        cached: cached,
      );

  final ReferenceMachine machine = ReferenceMachine();
  final ReferenceAccount client;
  final StreamController<Snapshot> _out = StreamController.broadcast(
    sync: true,
  );

  /// The request at the registration service.
  Request? working;

  /// Every registration command received.
  final List<String> ops = [];

  @override
  Stream<Snapshot> get snapshots => _out.stream;

  void _emit(Snapshot chat, [AccountReply? reply]) => _out.add(
    Snapshot(
      rev: chat.rev,
      seq: reply == null ? chat.seq : reply.seq,
      error: reply == null ? chat.error : reply.error,
      errorKind: reply == null ? chat.errorKind : reply.error,
      online: chat.online,
      chats: chat.chats,
      rows: chat.rows,
      docs: chat.docs,
      account: client.view,
      answer: reply?.answer,
    ),
  );

  void _answer(AccountReply reply) =>
      _emit(machine.handle(const <String, Object?>{'op': 'snapshot'}), reply);

  @override
  void send(Command command, int seq) {
    final line = command.toJson(seq);
    if (!command.op.startsWith('register_')) {
      _emit(machine.handle(line));
      return;
    }
    ops.add(command.op);
    if (command.op == 'register_cancel') {
      working = null;
      client.cancel(line).forEach(_answer);
      return;
    }
    switch (client.line(line)) {
      case Respond(:final reply):
        _answer(reply);
      case final Request request:
        working = request;
      case null:
        throw StateError('not a registration command: $line');
    }
  }

  /// A snapshot that says [reply] of the account, asked for or not.
  void stray(AccountReply reply) => _answer(reply);

  /// The registration service answers the request under way.
  void complete(Outcome outcome) {
    working = null;
    _answer(client.complete(outcome));
  }

  @override
  Future<void> close() => _out.close();
}
