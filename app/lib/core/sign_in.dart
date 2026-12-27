import 'dart:async';
import 'dart:convert';
import 'dart:math';

import 'package:crypto/crypto.dart';
import 'package:flutter/foundation.dart';

import 'core.dart';
import 'protocol.dart';
import 'service.dart';

/// What a person can do while signing in.
enum SignInAction {
  signIn('Sign in with Discord'),
  openAgain('Open again'),
  join('Join'),
  another('Use another account'),
  tryAgain('Try again'),
  cancel('Cancel');

  const SignInAction(this.label);
  final String label;
}

/// The states of a sign-in, with every way out. The table with the faults is
/// in `doc/design/membership.md`, "In the app".
enum SignInStep {
  idle([SignInAction.signIn]),
  browser([SignInAction.openAgain, SignInAction.cancel]),
  checking([SignInAction.cancel]),
  confirm([SignInAction.join, SignInAction.another, SignInAction.cancel]),
  joining([SignInAction.cancel]),

  /// Something failed, and nothing is lost.
  stopped([SignInAction.tryAgain, SignInAction.cancel]),

  /// The chats are open.
  joined([]);

  const SignInStep(this.actions);
  final List<SignInAction> actions;
}

class SignInState {
  const SignInState(this.step, this.text, {this.page});
  final SignInStep step;
  final String text;

  /// The address that the browser shows.
  final Uri? page;
}

/// Why the service said no. Every one of these ends at the start, with the
/// same keys for the next time.
String refusalText(String word) => switch (word) {
  'cancelled' => 'You cancelled at Discord. Nothing was changed.',
  'expired' => 'This sign-in has expired. Sign in again.',
  'needs_role' =>
    'You do not have access yet. Ask the person who invited you for the role '
        'on Discord, and check that your browser uses the right Discord '
        'account. Then sign in again.',
  'not_set_up' => 'This network is not set up yet. Try again later.',
  'person_removed' =>
    'You were removed from this network. If that was a mistake, ask to be '
        'let in again, then sign in.',
  'unavailable' => 'Discord did not answer. Sign in again in a moment.',
  'name' => 'This name cannot be used. Choose another one, then sign in again.',
  'full' =>
    'This network is full. Tell the person who invited you, then sign in '
        'again later.',
  'outdated' =>
    'This version of Lalia is too old for the network. Install the newest '
        'one, then sign in again.',
  _ =>
    'The network refused this sign-in ($word). Sign in again. If that does '
        'not help, tell the person who invited you.',
};

/// Who signed in, as the service says.
class Account {
  const Account({
    required this.network,
    required this.signer,
    required this.member,
    required this.discord,
    required this.known,
  });

  factory Account.of(Map<String, Object?> reply) {
    if (reply case {
      'network': final String network,
      'signer': final String signer,
      'member': final String member,
      'account': final String discord,
      'name': final String? known,
    } when [network, signer, member].every(_id.hasMatch)) {
      return Account(
        network: network,
        signer: signer,
        member: member,
        discord: discord,
        known: known,
      );
    }
    throw const Unanswered('The sign-in service gave an unexpected answer.');
  }

  static final _id = RegExp(r'^[0-9a-f]{64}$');

  final String network;
  final String signer;
  final String member;

  /// The name at Discord.
  final String discord;

  /// The name in the network, for a person who is in it already.
  final String? known;
}

/// Waits for the browser to come back to this computer.
abstract interface class BrowserAnswer {
  int get port;

  /// What the browser brought: `code` or `error`. Empty after [close].
  Future<Map<String, String>> get answer;
  Future<void> close();
}

/// Everything that a sign-in does outside of itself.
abstract interface class SignInPort implements ServicePort {
  /// The address of the service.
  String get service;

  /// Takes only an answer with this [state].
  Future<BrowserAnswer> listen(String state);

  Future<bool> launch(Uri page);

  /// Ask the desktop to show this window when the browser has answered.
  Future<void> bringToFront();

  /// Ends a [post], or a [prepare] or [join] that waits for another Lalia.
  @override
  void abort();

  /// Every folder that this person may have: the one that opens at the start,
  /// the others that exist, then new ones.
  Iterable<String> folders(Account account);

  /// Saves keys in [folder] if it has none, and says whether it was new. No
  /// request if the folder belongs to another person or network. Calls
  /// [waiting] with true if another Lalia has it open, and with false when
  /// that one has closed and this goes on.
  Future<({bool fresh, Uint8List? request})> prepare(
    String folder,
    String name,
    Account account,
    void Function(bool other) waiting,
  );

  /// A [post] with what the clock of the service said in this answer, if it
  /// can be read.
  Future<TimedReply> timedPost(String what, Map<String, String> body);

  /// Waits like [prepare]. [time] is that of the answer with the [roster].
  Future<Core> join(
    String folder,
    Account account,
    Uint8List roster,
    DateTime? time,
    void Function(bool other) waiting,
  );

  /// Makes [folder] the one that opens at the start.
  Future<void> choose(String folder);
}

/// A newer action has taken over.
class _Over implements Exception {
  const _Over();
}

/// A profile without its database. Signing in again brings it back, with the
/// same keys.
class LostCore implements Core {
  LostCore(this.profile);

  /// Its folder.
  final String profile;

  String get reason =>
      'The database of Lalia on this computer is missing or empty. Sign in '
      'again to go on.\n\n'
      'Messages come back by themselves when somebody who has them is online. '
      'Which channels you muted or dimmed and what you have read come back '
      'only from another device of yours. What was only on this computer does '
      'not come back: drafts, the other choices you made here, and messages '
      'that nobody else has received yet.\n\n'
      'Lalia deleted nothing. If anything is left of the old database, it is '
      'in a folder whose name begins with "backup-", in $profile.';

  @override
  Stream<Snapshot> get snapshots => Stream.error(reason);

  @override
  void send(Command command, int seq) {}

  @override
  Future<void> close() async {}
}

/// One sign-in after the other. There is no clock here: a wait ends by an
/// answer, an error, or a person.
class SignIn {
  SignIn(
    this._port, {
    required this.onJoined,
    this.first = 'Sign in with Discord to join your friends.',
  }) : state = ValueNotifier(SignInState(SignInStep.idle, first));

  final SignInPort _port;
  final void Function(Core) onJoined;

  /// What is said before anything has happened.
  final String first;
  final ValueNotifier<SignInState> state;

  /// As typed. Empty means the name at Discord.
  String name = '';

  int _run = 0;
  Future<void> _ended = Future.value();
  Future<void> Function(int)? _again;
  BrowserAnswer? _waiting;
  ({String code, String secret})? _login;
  Account? _account;

  static const _joining = SignInState(SignInStep.joining, 'Joining…');

  SignInState _start([String? problem]) =>
      SignInState(SignInStep.idle, problem ?? first);

  /// The name that others will see.
  String get _shown {
    final account = _account!;
    final typed = name.trim();
    return account.known ?? (typed.isEmpty ? account.discord : typed);
  }

  void act(SignInAction action) {
    // A second click can come after the state has changed.
    if (!state.value.step.actions.contains(action)) return;
    switch (action) {
      case SignInAction.signIn || SignInAction.another:
        _go(_browser);
      case SignInAction.openAgain:
        unawaited(_open(_run, state.value.page!));
      case SignInAction.join:
        _go(_join);
      case SignInAction.tryAgain:
        _go(_again!);
      case SignInAction.cancel:
        _stop();
        state.value = _start();
    }
  }

  /// When nothing of the last action runs any more.
  @visibleForTesting
  Future<void> get ended => _ended;

  /// Ends whatever waits. Completes when nothing of this runs any more.
  Future<void> close() {
    _stop();
    return _ended;
  }

  void _stop() {
    _run++;
    _port.abort();
    if (_waiting case final waiting?) unawaited(waiting.close());
    _waiting = null;
  }

  /// Each action waits for the end of the one before, so that two never have
  /// the same folder open.
  void _go(Future<void> Function(int run) work) {
    _stop();
    final run = _run;
    final before = _ended;
    _again = work;
    state.value = work == _join
        ? _joining
        : const SignInState(SignInStep.checking, 'One moment…');
    _ended = () async {
      await before;
      try {
        _check(run);
        await work(run);
      } on _Over {
        return;
      } on Unanswered catch (e) {
        _fail(run, e.reason);
      } on Object catch (e) {
        _fail(run, 'Lalia could not finish this on your computer: $e');
      }
    }();
  }

  void _check(int run) {
    if (run != _run) throw const _Over();
  }

  void _fail(int run, String reason) {
    if (run == _run) {
      state.value = SignInState(
        SignInStep.stopped,
        '$reason\nNothing is lost.',
      );
    }
  }

  void _refuse(String word) => state.value = _start(refusalText(word));

  Future<void> _browser(int run) async {
    final word = _random();
    final secret = _random();
    final waiting = await _port.listen(word);
    if (run != _run) {
      await waiting.close();
      throw const _Over();
    }
    _waiting = waiting;
    final page = Uri.parse('${_port.service}/join').replace(
      queryParameters: {
        'port': '${waiting.port}',
        'state': word,
        'challenge': _encode(sha256.convert(ascii.encode(secret)).bytes),
      },
    );
    state.value = SignInState(
      SignInStep.browser,
      'Continue in your browser.',
      page: page,
    );
    unawaited(_open(run, page));
    final answer = await waiting.answer;
    _check(run);
    _waiting = null;
    await waiting.close();
    _check(run);
    // The desktop can refuse focus. Sign-in never waits for it.
    if (answer.isNotEmpty) _port.bringToFront().ignore();
    final code = answer['code'];
    if (code == null) return _refuse(answer['error'] ?? 'unavailable');
    _login = (code: code, secret: secret);
    _again = _ask;
    await _ask(run);
  }

  Future<void> _open(int run, Uri page) async {
    var opened = false;
    try {
      opened = await _port.launch(page);
    } on Object {
      // The same to the person as a browser that did not open.
    }
    if (!opened && run == _run && state.value.step == SignInStep.browser) {
      state.value = SignInState(
        SignInStep.browser,
        'Your browser did not open. Open this address in it:',
        page: page,
      );
    }
  }

  Map<String, String> get _proof => {
    'code': _login!.code,
    'secret': _login!.secret,
  };

  Future<void> _ask(int run) async {
    state.value = const SignInState(
      SignInStep.checking,
      'Checking your access…',
    );
    final reply = await _port.post('ask', _proof);
    _check(run);
    if (reply['refused'] case final String word) return _refuse(word);
    final account = _account = Account.of(reply);
    // Always with the account: another program on this computer can bring the
    // code of its own, and only the person sees that it is not theirs.
    final question = account.known == null
        ? 'Join as $_shown?'
        : 'Welcome back, $_shown. Join with this computer?';
    state.value = SignInState(
      SignInStep.confirm,
      '$question At Discord you are ${account.discord}.',
    );
  }

  Future<void> _join(int run) async {
    final account = _account!;
    void waiting(bool other) {
      if (run != _run) return;
      state.value = other
          ? const SignInState(SignInStep.joining, waitsForOther)
          : _joining;
    }

    for (final folder in _port.folders(account)) {
      final (:fresh, :request) = await _port.prepare(
        folder,
        _shown,
        account,
        waiting,
      );
      _check(run);
      if (request == null) continue;
      final (:reply, :time) = await _port.timedPost('join', {
        ..._proof,
        'request': base64Encode(request),
      });
      _check(run);
      final refused = reply['refused'];
      // These keys are used up, but another folder can have new ones.
      if (!fresh &&
          (refused == 'device_removed' || refused == 'device_taken')) {
        continue;
      }
      if (refused is String) return _refuse(refused);
      final roster = reply['roster'];
      if (roster is! String) {
        throw const Unanswered(
          'The sign-in service gave an unexpected answer.',
        );
      }
      final core = await _port.join(
        folder,
        account,
        base64Decode(roster),
        time,
        waiting,
      );
      try {
        _check(run);
        await _port.choose(folder);
        _check(run);
      } on Object {
        await core.close();
        rethrow;
      }
      state.value = const SignInState(SignInStep.joined, 'You are in.');
      onJoined(core);
      return;
    }
    throw const CoreFailure(
      'The folder that was chosen for this start belongs to another sign-in.',
    );
  }
}

String _encode(List<int> bytes) => base64UrlEncode(bytes).replaceAll('=', '');

String _random() {
  final random = Random.secure();
  return _encode([for (var i = 0; i < 32; i++) random.nextInt(256)]);
}
