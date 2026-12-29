// One device signs in, with every fault that the table in
// doc/design/membership.md names. The profiles are real, and the service has
// its real rules.
import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart' show MethodChannel;
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/core/open_io.dart';
import 'package:lalia/core/service.dart';
import 'package:lalia/core/service_io.dart' show timeOf;
import 'package:lalia/core/sign_in.dart';
import 'package:lalia/core/sign_in_io.dart';
import 'package:lalia/ui/sign_in_screen.dart';

import 'support/hegel.dart';
import 'support/profiles.dart' show testHome;
import 'support/sign_in_service.dart';

/// What can go wrong at one step to the outside.
enum _Fault {
  /// It fails and nothing has happened.
  before,

  /// It has happened, and the answer is lost.
  after,

  /// No answer comes at all.
  silent,

  /// It is done only when the person has already chosen something else.
  late,

  /// The app ends before it, or right after it.
  endBefore,
  endAfter;

  bool get ends => this == endBefore || this == endAfter;
}

/// The outside of the app, with one planned fault.
class _Outside implements SignInPort {
  _Outside(this.real, this.online);

  final SignInIo real;
  final SignInService online;

  /// The fault, and how many steps still go well before it.
  (_Fault, int)? plan;

  /// The app has ended. Whatever still runs belongs to nobody.
  bool ended = false;

  /// Completes when the app waits for something that may never come.
  Completer<void> waits = Completer();

  Completer<Never>? _silent;
  Completer<void>? _late;

  /// The app waits for another Lalia.
  bool other = false;
  Core? _core;
  Uri? page;
  Future<void> Function()? raise;
  _Browser? browser;

  /// Of the last request to join, and the folder that it came from.
  final Map<String, String> devices = {};
  String? _folder;
  String? refused;
  bool fresh = true;
  Map<String, Object?> asked = const {};
  String? joined;
  String? chosen;
  bool chosenJoined = true;

  /// A step of the app still waits for something that may never come.
  bool get waiting =>
      _silent?.isCompleted == false ||
      _late?.isCompleted == false ||
      other ||
      browser?.waited == true;

  void _wait() {
    if (!waits.isCompleted) waits.complete();
  }

  Future<T> _step<T>(
    Object error,
    FutureOr<T> Function() work, {
    Future<void> Function(T)? lose,
  }) async {
    if (ended) return Completer<T>().future;
    _Fault? fault;
    // Only the service can be silent, so such a fault waits for a question.
    if (plan case (
      final planned,
      final left,
    ) when planned != _Fault.silent || error is Unanswered) {
      plan = left == 0 ? null : (planned, left - 1);
      if (left == 0) fault = planned;
    }
    if (fault == _Fault.before) throw error;
    if (fault == _Fault.silent) {
      _wait();
      return (_silent = Completer()).future;
    }
    if (fault == _Fault.endBefore) return _end();
    final result = await work();
    if (fault == _Fault.late) {
      _wait();
      await (_late = Completer()).future;
      return result;
    }
    if (fault == _Fault.after || fault == _Fault.endAfter) {
      await lose?.call(result);
      if (fault == _Fault.endAfter) return _end();
      throw error;
    }
    return result;
  }

  /// A process that has ended keeps nothing open.
  Future<Never> _end() async {
    ended = true;
    await browser?.close();
    await _core?.close();
    _wait();
    return Completer<Never>().future;
  }

  static const _disk = FileSystemException('synthetic: the disk failed');

  @override
  String get service => real.service;

  @override
  Future<TimedReply> timedPost(String what, Map<String, String> body) async =>
      (reply: await post(what, body), time: DateTime.utc(2026, 12, 24));

  @override
  Future<BrowserAnswer> listen(String state) =>
      _step(const SocketException('synthetic: no port'), () async {
        return browser = _Browser(await real.listen(state), _wait);
      }, lose: (browser) => browser.close());

  @override
  Future<bool> launch(Uri page) async {
    this.page = page;
    _wait();
    return true;
  }

  @override
  Future<void> bringToFront() async {
    await raise?.call();
  }

  @override
  Future<Map<String, Object?>> post(String what, Map<String, String> body) =>
      _step(const Unanswered('synthetic: no answer.'), () {
        final reply = online.post(what, body);
        refused = reply['refused'] as String?;
        if (what == 'ask' && refused == null) asked = reply;
        return reply;
      }, lose: (_) async => refused = null);

  /// The other Lalia is noticed where it matters, as [waiting] says it.
  Future<T> _whenFree<T>(
    void Function(bool) waiting,
    Future<T> Function(void Function(bool)) work,
  ) async {
    try {
      return await work((now) {
        other = now;
        waiting(now);
        if (now) _wait();
      });
    } finally {
      other = false;
    }
  }

  @override
  void abort() {
    real.abort();
    other = false;
    if (_late case final late? when !late.isCompleted) late.complete();
    if (_silent case final silent? when !silent.isCompleted) {
      silent.completeError(const Unanswered('synthetic: stopped.'));
    }
  }

  @override
  Iterable<String> folders(Account account) => real.folders(account);

  @override
  Future<({bool fresh, Uint8List? request})> prepare(
    String folder,
    String name,
    Account account,
    void Function(bool) waiting,
  ) => _step(_disk, () async {
    final result = await _whenFree(
      waiting,
      (waiting) => real.prepare(folder, name, account, waiting),
    );
    if (result.request case final request?) {
      final device = SignInService.device(request);
      expect(
        devices.putIfAbsent(folder, () => device),
        device,
        reason: 'the keys of a folder never change',
      );
      _folder = folder;
      fresh = result.fresh;
    }
    return result;
  });

  @override
  Future<Core> join(
    String folder,
    Account account,
    Uint8List roster,
    DateTime? time,
    void Function(bool) waiting,
  ) => _step(_disk, () async {
    expect(folder, _folder);
    final core = await _whenFree(
      waiting,
      (waiting) => real.join(folder, account, roster, time, waiting),
    );
    joined = folder;
    return _core = core;
  }, lose: (core) => core.close());

  @override
  Future<void> choose(String folder) => _step(_disk, () async {
    await real.choose(folder);
    chosen = folder;
    chosenJoined = folder == joined;
  });
}

/// The real listener, and whether the app waits for it.
class _Browser implements BrowserAnswer {
  _Browser(this._real, this._waits);
  final BrowserAnswer _real;
  final void Function() _waits;
  bool waited = false;

  @override
  int get port => _real.port;

  @override
  Future<Map<String, String>> get answer {
    waited = true;
    _waits();
    return _real.answer;
  }

  @override
  Future<void> close() {
    waited = false;
    return _real.close();
  }
}

const _working = [SignInStep.browser, SignInStep.checking, SignInStep.joining];

Future<void> _get(Uri page) async {
  final client = HttpClient();
  final reply = await (await client.getUrl(page)).close();
  expect(reply.statusCode, 200);
  await reply.drain<void>();
  client.close();
}

/// Each reason in the words that a person reads.
const _refusals = {
  'cancelled': 'You cancelled at Discord. Nothing was changed.',
  'expired': 'This sign-in has expired. Sign in again.',
  'needs_role':
      'You do not have access yet. Ask the person who invited you for the role '
      'on Discord, and check that your browser uses the right Discord '
      'account. Then sign in again.',
  'not_set_up': 'This network is not set up yet. Try again later.',
  'person_removed':
      'You were removed from this network. If that was a mistake, ask to be '
      'let in again, then sign in.',
  'unavailable': 'Discord did not answer. Sign in again in a moment.',
  'name': 'This name cannot be used. Choose another one, then sign in again.',
  'full':
      'This network is full. Tell the person who invited you, then sign in '
      'again later.',
  'outdated':
      'This version of Lalia is too old for the network. Install the newest '
      'one, then sign in again.',
  'device_removed':
      'The network refused this sign-in (device_removed). Sign in again. If '
      'that does not help, tell the person who invited you.',
};

/// Folders that somebody has put beside the profiles, and whether each is a
/// copy with the keys of a device. A copy with a name that Lalia could have
/// given is not told apart.
const _strange = [
  ('Backup_1', true),
  ('a b', true),
  ('Backup_1', false),
  ('0-first', false),
];

/// The app on one device, from start to start.
class _Device {
  _Device(String home)
    : _home = testHome(home),
      online = SignInService(),
      joined = {},
      devices = {},
      lost = {},
      _aside = {},
      _foreign = {};

  /// A second window on the same computer.
  _Device._beside(_Device first)
    : _home = first._home,
      online = first.online,
      joined = first.joined,
      devices = first.devices,
      lost = first.lost,
      _aside = first._aside,
      _foreign = first._foreign {
    opens = first.opens;
  }

  final (String, Map<String, String>) _home;
  String get _profiles => '${_home.$1}/lalia-profiles';
  Map<String, String> get environment => _home.$2;
  final SignInService online;

  late _Outside outside;
  SignIn? signIn;
  Core? core;

  /// A second Lalia with the profile that opens at the start.
  Core? other;

  /// The person of each folder that has joined, and the folder that opens.
  final Map<String, String> joined;
  final Map<String, String> devices;
  late String opens = '$_profiles/default';

  /// The folders whose database is gone, with what was left of each.
  final Map<String, String?> lost;

  /// What each folder has set aside. Only a loss adds to it.
  final Map<String, List<String>> _aside;
  String? _first;

  final Map<String, List<String>> _foreign;

  /// The database of the profile that opens is gone. A crash leaves a WAL.
  void lose({required bool wal}) {
    File('$opens/lalia.sqlite3').deleteSync();
    final left = wal ? 'left ${lost.length}' : null;
    if (left != null) File('$opens/lalia.sqlite3-wal').writeAsStringSync(left);
    lost[opens] = left;
  }

  /// Whether the network lets this person in.
  bool may(int person) =>
      online.roster.isNotEmpty &&
      online.role.contains(person) &&
      online.active(person) != false;

  /// Who has the chats open.
  int get person {
    final member = (core! as FrbCore).opened.memberIdHex;
    return [1, 2].firstWhere((n) => SignInService.memberHex(n) == member);
  }

  /// Every byte that was left lies in the folder that the screen names, and
  /// nothing else does.
  void _kept(String folder) {
    final files = [
      for (final entry in Directory(folder).listSync())
        if (entry is Directory && entry.uri.path.contains('/backup-'))
          for (final file in entry.listSync()) file as File,
    ];
    if (lost[folder] case final left?) {
      expect(files.map((file) => file.readAsStringSync()), contains(left));
    }
    final paths = [for (final file in files) file.path]..sort();
    if (lost.containsKey(folder)) {
      _aside[folder] = paths;
    } else {
      expect(paths, _aside[folder] ?? isEmpty, reason: 'nothing was lost');
    }
  }

  void strange(String name, {required bool keys}) {
    final folder = Directory('$_profiles/$name')..createSync(recursive: true);
    final own = File('$opens/identity.cbor');
    if (keys && own.existsSync()) own.copySync('${folder.path}/identity.cbor');
    _foreign[folder.path] = _files(folder.path);
  }

  static List<String> _files(String folder) =>
      [for (final file in Directory(folder).listSync()) file.path]..sort();

  /// Another window opens what a start opens.
  Future<void> otherOpens() async {
    if (other != null || core != null || !joined.containsKey(opens)) return;
    // It opens nothing that this one is about to use.
    if (outside.waiting && !outside.other) return;
    other = await openCore(environment: environment);
    expect(other, lost.containsKey(opens) ? isA<LostCore>() : isA<FrbCore>());
    _kept(opens);
  }

  /// It signs in, while this one stands where it is.
  Future<void> otherSignsIn(int person) async {
    if (outside.waiting) return;
    final window = _Device._beside(this);
    await window.signInAs(person);
    other = window.core;
    opens = window.opens;
  }

  /// It closes, and a sign-in that waits for it goes on.
  Future<void> otherCloses() async {
    final old = other;
    other = null;
    if (old == null) return;
    if (signIn != null && outside.other) {
      await run(() => unawaited(old.close()), goesOn: true);
    } else {
      await old.close();
    }
  }

  /// Whoever stops a sign-in does not have to close the other Lalia first.
  Future<void> _stopped(Future<void> closed) async {
    final closes = other!.close();
    other = null;
    final first = await Future.any([
      closed.then((_) => true),
      closes.then((_) => false),
    ]);
    expect(first, isTrue, reason: 'it still waits for the other Lalia');
    await closes;
  }

  /// A start shows what was saved, and nothing else.
  Future<void> start() async {
    await otherCloses();
    final opened = await openCore(environment: environment);
    if (opened case FailedCore(:final reason)) fail(reason);
    final gone = opened is LostCore;
    core = gone ? null : opened;
    expect(startProfile(environment), opens);
    expect(gone, lost.containsKey(opens));
    if (opened case LostCore(:final reason)) {
      expect(reason, contains(opens));
      _kept(opens);
      return _screen(reason);
    }
    expect(opened != null, joined.containsKey(opens));
    if (opened case FrbCore(opened: final session)) {
      expect(session.memberIdHex, joined[opens]);
      expect(session.deviceIdHex, devices[opens]);
    }
    // Not in the network any more: never said at an ordinary start.
    if (opened != null) {
      _kept(opens);
      expect((await opened.snapshots.first).networkReadOnly, isNull);
    }
    if (opened == null) _screen();
  }

  void _screen([String? first]) {
    _first = first;
    outside = _Outside(SignInIo(environment: environment), online)
      ..devices.addAll(devices);
    signIn = SignIn(
      outside,
      onJoined: (joined) {
        core = joined;
      },
      first: first ?? 'Sign in with Discord to join your friends.',
    );
  }

  /// The person is there no more, or the machine stops.
  Future<void> end() async {
    final old = signIn;
    signIn = null;
    // A process that has ended keeps nothing open.
    if (old != null) {
      final waited = outside.other;
      final closed = old.close();
      _nothingWaits();
      if (waited) await _stopped(closed);
      await closed;
      _note();
    }
    await core?.close();
    core = null;
  }

  void _note() {
    devices.addAll(outside.devices);
    if (outside.joined case final folder?) {
      joined[folder] = _owner(folder);
      _kept(folder);
      lost.remove(folder);
      outside.joined = null;
    }
    if (outside.chosen case final folder?) opens = folder;
    expect(outside.chosenJoined, isTrue, reason: 'the pointer comes last');
  }

  String _owner(String folder) => online.devices[devices[folder]] ?? '';

  /// Does [act] and waits until the app has done all it can.
  Future<void> run(void Function() act, {bool goesOn = false}) async {
    outside
      ..waits = Completer()
      ..refused = null;
    act();
    if (!goesOn) _nothingWaits();
    final over = await Future.any([
      signIn!.ended.then((_) => true),
      outside.waits.future.then((_) => false),
    ]);
    if (outside.ended) {
      signIn = null;
      _note();
      await start();
      return;
    }
    _note();
    _rules();
    expect(signIn!.state.value.text == waitsForOther, outside.other);
    if (over) {
      _overRules();
      await _closed();
    }
    if (signIn!.state.value.step == SignInStep.joined) signIn = null;
  }

  /// Otherwise the next action would wait for ever for the one before.
  void _nothingWaits() => expect(
    outside.waiting,
    isFalse,
    reason: 'what a person does ends what the app waited for',
  );

  /// A sign-in that did not end in the chats has no profile open.
  Future<void> _closed() async {
    if (signIn!.state.value.step == SignInStep.joined) return;
    if (outside._core case FrbCore(:final dataDir)) {
      final again = await openCore(
        environment: {...environment, 'LALIA_V2_PROFILE': dataDir},
      );
      expect(again, isA<FrbCore>());
      await again!.close();
      outside._core = null;
    }
  }

  /// Each state has a sentence and a way out, and no refusal is silent.
  void _rules() {
    final state = signIn!.state.value;
    expect(state.text.trim(), isNotEmpty);
    expect(state.step.actions.isEmpty, state.step == SignInStep.joined);
    if (state.text.contains('could not finish this')) {
      expect('Nothing is lost.'.allMatches(state.text), hasLength(1));
    }
    expect(core != null, state.step == SignInStep.joined);
    for (final MapEntry(key: folder, value: files) in _foreign.entries) {
      expect(_files(folder), files, reason: 'it is not ours');
    }
    // One device for a person on one computer: whoever signs in again gets
    // the folder that they had, with its history.
    for (final person in [1, 2]) {
      final hex = SignInService.memberHex(person);
      final own = online.devices.values.where((owner) => owner == hex);
      expect(own.length, lessThan(2), reason: 'person $person');
    }
    // Whoever sees the chats sees the same ones after the next start.
    if (core case FrbCore(:final dataDir)) {
      expect(startProfile(environment), dataDir);
    }
    if (state.step == SignInStep.confirm) {
      expect(outside.refused, isNull);
      // A person who is in the network already keeps that name.
      final typed = signIn!.name.trim();
      final name =
          outside.asked['name'] ??
          (typed.isEmpty ? outside.asked['account'] : typed);
      expect(
        state.text,
        anyOf(startsWith('Join as $name?'), startsWith('Welcome back, $name.')),
      );
      expect(
        state.text,
        endsWith('At Discord you are ${outside.asked['account']}.'),
      );
    }
  }

  /// Nothing runs any more, so the window must not say that something does,
  /// and a refusal has reached the person.
  void _overRules() {
    final state = signIn!.state.value;
    expect(state.step, isNot(isIn(_working)));
    final word = outside.refused;
    if (word == null) return;
    // Used-up keys lead to another folder, which may fail for its own reason.
    final usedUp = const ['device_removed', 'device_taken'].contains(word);
    if (state.step == SignInStep.stopped) {
      expect(usedUp, isTrue);
    } else {
      expect(!usedUp || outside.fresh, isTrue, reason: 'new keys help');
      expect(state.step, SignInStep.idle);
      expect(state.text, _refusals[word]);
    }
  }

  Future<void> press(SignInAction action, {String? name}) async {
    if (name != null) signIn!.name = name;
    final waited = outside.other;
    await run(() {
      signIn!.act(action);
      if (waited) unawaited(_stopped(signIn!.ended));
    }, goesOn: action == SignInAction.openAgain);
    if (action == SignInAction.cancel) {
      final state = signIn!.state.value;
      expect(state.step, SignInStep.idle);
      expect(state.text, _first ?? startsWith('Sign in with Discord'));
    }
  }

  /// The ordinary way in, from the chats or from any state of a sign-in.
  Future<void> signInAs(
    int person, {
    bool inUse = false,
    bool silent = false,
    bool beside = false,
  }) async {
    if (!beside) await otherCloses();
    if (signIn == null) {
      await end();
      _screen();
    }
    outside.plan = null;
    if (signIn!.state.value.step != SignInStep.idle) {
      await press(SignInAction.cancel);
    }
    await press(SignInAction.signIn, name: 'Åsa');
    expect(signIn!.state.value.step, SignInStep.browser);
    await browser(person);
    expect(signIn!.state.value.step, SignInStep.confirm);
    if (inUse) await otherOpens();
    await press(SignInAction.join);
    // One that stands on a lost profile has nothing open.
    if (other is FrbCore) {
      expect(signIn?.state.value.text, waitsForOther);
      if (silent) outside.plan = (_Fault.silent, 0);
      await otherCloses();
      // It goes on, and must not say any more that it waits for the other.
      if (silent) {
        final now = signIn?.state.value;
        expect(now?.step, SignInStep.joining, reason: 'no answer yet');
        expect(now?.text, isNot(waitsForOther));
        return signInAs(person);
      }
    }
    final opened = (core! as FrbCore).opened;
    expect(
      online.devices[opened.deviceIdHex],
      opened.memberIdHex,
      reason: 'the network lists this device for this person',
    );
    expect(opened.memberIdHex, SignInService.memberHex(person));
  }

  /// The person signs in at Discord, as [person].
  Future<void> browser(int person) {
    final challenge = outside.page!.queryParameters['challenge']!;
    final answer = online.login(person, challenge);
    outside.refused = answer['error'];
    // As the service sends the browser back: all from the page itself.
    final asked = outside.page!.queryParameters;
    final back = Uri(
      scheme: 'http',
      host: '127.0.0.1',
      port: int.parse(asked['port']!),
      path: '/lalia',
      queryParameters: {'state': asked['state'], ...answer},
    );
    return run(goesOn: true, () {
      outside.refused = answer['error'];
      unawaited(_get(back));
    });
  }
}

void main() {
  test('each refusal has its sentence', () {
    for (final MapEntry(:key, :value) in _refusals.entries) {
      expect(refusalText(key), value);
    }
  });

  test('the logins of the tests are those of the service', () {
    // The same cases run against cloudflare/network.mjs.
    final cases =
        jsonDecode(File('../cloudflare/tests/logins.json').readAsStringSync())
            as Map<String, dynamic>;
    for (final MapEntry(key: name, value: steps) in cases.entries) {
      final online = SignInService()..role.addAll([1, 2]);
      final codes = <String, String>{};
      for (final [what as String, ...rest] in (steps as List).cast<List>()) {
        String secret(String login) => 'secret-$login'.padRight(43, 'x');
        switch ((what, rest)) {
          case ('login', [final String login, final int person]):
            final challenge = SignInService.challenge(secret(login));
            codes[login] = online.login(person, challenge)['code']!;
          case ('expire', []):
            online.expire();
          case ('ask' || 'join', [final String login, ...final more]):
            final wrong = more.contains('wrong secret');
            final person = more.whereType<int>().firstOrNull;
            final reply = online.post(what, {
              'code': codes[login]!,
              'secret': wrong ? 'x' * 43 : secret(login),
              if (what == 'join')
                'request': online.request(
                  more.whereType<int>().elementAt(1),
                  person!,
                  more.contains('no name') ? '' : 'name',
                ),
            });
            expect(
              reply['refused'] ?? 'yes',
              more.last,
              reason: '$name: $what $rest',
            );
          default:
            fail('$name: $what $rest');
        }
      }
    }
  });

  property('a sign-in ends in the chats, whatever fails on the way', (
    tc,
  ) async {
    // The binding of the widget tests answers 400 to everything.
    HttpOverrides.global = null;
    final tmp = await Directory.systemTemp.createTemp('lalia_sign_in_');
    final device = _Device(tmp.path);
    final online = device.online;
    try {
      if (tc.draw(booleans())) online.found();
      online.role.addAll([1, 2]);
      await device.start();
      final steps = tc.draw(integers(min: 1, max: 24));
      for (var i = 0; i < steps; i++) {
        final what = tc.draw(
          sampled(const [
            'press', 'press', 'press', 'press', 'browser', 'browser', //
            'fault', 'fault', 'role', 'person', 'expire', 'restart', 'again',
            'whole', 'whole', 'whole', 'strange', 'strange', 'other', 'other',
          ]),
        );
        final signIn = device.signIn;
        final state = signIn?.state.value;
        // Half of the time what a person would do next. Random steps alone
        // seldom get as far as a second sign-in.
        final next = switch (state?.step) {
          SignInStep.idle => SignInAction.signIn,
          SignInStep.confirm => SignInAction.join,
          SignInStep.stopped => SignInAction.tryAgain,
          _ => null,
        };
        if (tc.draw(booleans())) {
          if (next != null) {
            // People leave the last question open for a while.
            if (next == SignInAction.join &&
                tc.draw(integers(min: 0, max: 5)) == 0) {
              online.expire();
            }
            if (tc.draw(booleans())) {
              device.outside.plan = (
                tc.draw(sampled(_Fault.values)),
                tc.draw(integers(min: 0, max: 3)),
              );
            }
            await device.press(next);
          } else if (state?.step == SignInStep.browser) {
            await device.browser(tc.draw(integers(min: 1, max: 2)));
          } else if (device.core is FrbCore && tc.draw(booleans())) {
            final person = device.person;
            await device.end();
            device.lose(wal: tc.draw(booleans()));
            await device.start();
            // Often the owner comes back at once. Random steps seldom do.
            if (tc.draw(booleans()) && device.may(person)) {
              // Also in two windows, of which the other one may come first.
              final beside = tc.draw(booleans());
              if (beside) await device.otherOpens();
              if (beside && tc.draw(booleans())) {
                await device.otherSignsIn(person);
              }
              await device.signInAs(
                person,
                beside: beside,
                silent: tc.draw(booleans()),
              );
            }
          } else {
            // The usual reason to sign in again.
            final opened = switch (device.core) {
              FrbCore(:final opened) => opened.memberIdHex,
              _ => null,
            };
            for (final person in [1, 2]) {
              if (opened == SignInService.memberHex(person) &&
                  online.active(person) == true &&
                  tc.draw(booleans())) {
                online.change(person, letIn: false);
                if (tc.draw(booleans())) online.change(person, letIn: true);
              }
            }
            await device.end();
            device._screen();
          }
          continue;
        }
        switch (what) {
          case 'press' when state != null:
            final action = tc.draw(sampled(SignInAction.values));
            // What the state does not offer changes nothing.
            if (!state.step.actions.contains(action)) {
              signIn!.act(action);
              expect(signIn.state.value, same(state));
            } else {
              final name = tc.draw(sampled(const [null, '', 'Åsa', '   ']));
              await device.press(action, name: name);
            }
          case 'browser' when state?.step == SignInStep.browser:
            await device.browser(tc.draw(integers(min: 1, max: 2)));
          case 'fault' when signIn != null:
            device.outside.plan = (
              tc.draw(sampled(_Fault.values)),
              tc.draw(integers(min: 0, max: 4)),
            );
          case 'role':
            final person = tc.draw(integers(min: 1, max: 2));
            if (!online.role.remove(person)) online.role.add(person);
          case 'person':
            final person = tc.draw(integers(min: 1, max: 2));
            if (online.active(person) case final active?) {
              online.change(person, letIn: !active);
            }
          case 'expire':
            online.expire();
          case 'restart':
            await device.end();
            await device.start();
          // Nothing goes wrong. So accounts often change, and back.
          case 'whole':
            final person = tc.draw(integers(min: 1, max: 2));
            if (device.may(person)) {
              await device.signInAs(
                person,
                inUse: tc.draw(booleans()),
                silent: tc.draw(booleans()),
              );
            }
          case 'other' when signIn != null:
            final person = tc.draw(integers(min: 1, max: 2));
            await switch (device.other) {
              null => device.otherOpens(),
              LostCore() when device.may(person) => device.otherSignsIn(person),
              _ => device.otherCloses(),
            };
          case 'strange':
            final (name, keys) = tc.draw(sampled(_strange));
            device.strange(name, keys: keys);
          // As the button in the chats does it: they close first.
          case 'again' when signIn == null:
            await device.end();
            device._screen();
        }
      }

      // Never stuck: with everybody willing, the ordinary way leads in.
      if (online.roster.isEmpty) online.found();
      final person = tc.draw(integers(min: 1, max: 2));
      online.role.add(person);
      if (online.active(person) == false) online.change(person, letIn: true);
      await device.signInAs(person);
      final core = device.core! as FrbCore;
      final view = await core.snapshots.first;
      expect(view.chats.map((c) => c.id), contains('#general'));
      expect(view.networkReadOnly, isNull);
      await device.end();
      await device.start();
      expect(device.core, isA<FrbCore>());
    } finally {
      await device.end();
      await device.other?.close();
      await tmp.delete(recursive: true);
    }
  }, testCases: 100);

  for (final (name, :beside, :silent) in const [
    ('a lost profile opens again', beside: false, silent: false),
    (
      'a lost profile that a second window brought back opens here too',
      beside: true,
      silent: false,
    ),
    (
      'a lost profile that a second window brought back, after no answer',
      beside: true,
      silent: true,
    ),
  ]) {
    test(name, () async {
      HttpOverrides.global = null;
      final tmp = await Directory.systemTemp.createTemp('lalia_sign_in_');
      final device = _Device(tmp.path);
      try {
        device.online
          ..found()
          ..role.addAll([1, 2]);
        await device.start();
        await device.signInAs(1);
        final own = (device.core! as FrbCore).opened.deviceIdHex;
        await device.end();
        device.lose(wal: true);
        await device.start();
        expect(device.core, isNull);
        if (beside) {
          // Both windows stand on the lost profile. The other one is faster.
          await device.otherOpens();
          expect(device.other, isA<LostCore>());
          await device.otherSignsIn(1);
          expect(device.other, isA<FrbCore>());
        }
        await device.signInAs(1, beside: beside, silent: silent);
        expect((device.core! as FrbCore).opened.deviceIdHex, own);
        expect(device.other, isNull);
        await device.end();
        await device.start();
        expect((device.core! as FrbCore).opened.deviceIdHex, own);
      } finally {
        await device.end();
        await device.other?.close();
        await tmp.delete(recursive: true);
      }
    });
  }

  testWidgets('every state shows its sentence and a button for each way out', (
    t,
  ) async {
    final signIn = SignIn(_Nothing(), onJoined: (_) {});
    await t.pumpWidget(MaterialApp(home: SignInScreen(signIn: signIn)));
    for (final step in SignInStep.values) {
      final page = Uri.parse('https://example.org/join?state=${step.name}');
      final waits = step == SignInStep.browser;
      signIn.state.value = SignInState(
        step,
        'Now: ${step.name}.',
        page: waits ? page : null,
      );
      await t.pump();
      expect(find.text('Now: ${step.name}.'), findsOneWidget);
      expect(find.text('$page'), waits ? findsOneWidget : findsNothing);
      for (final action in SignInAction.values) {
        expect(
          find.text(action.label),
          step.actions.contains(action) ? findsOneWidget : findsNothing,
          reason: '${step.name}: ${action.name}',
        );
      }
    }
  });

  test('only a current browser answer brings Lalia back, once', () async {
    HttpOverrides.global = null;
    const window = MethodChannel('lalia/window');
    final messenger =
        TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    final calls = <String>[];
    messenger.setMockMethodCallHandler(window, (call) async {
      calls.add(call.method);
      return null;
    });
    addTearDown(() => messenger.setMockMethodCallHandler(window, null));
    for (final end in ['code', 'error', 'close', 'cancel']) {
      calls.clear();
      final real = SignInIo(
        environment: const {},
        service: 'https://example.org',
      );
      final port = _Outside(real, SignInService())..raise = real.bringToFront;
      final signIn = SignIn(port, onJoined: (_) => fail('unexpected join'));
      final client = HttpClient();
      try {
        signIn.act(SignInAction.signIn);
        await port.waits.future;
        final asked = port.page!.queryParameters;
        Future<int> send(String state) async {
          final back = Uri.http('127.0.0.1:${asked['port']}', '/lalia', {
            'state': state,
            if (end == 'code') 'code': 'c' * 43 else 'error': 'needs_role',
          });
          final response = await (await client.getUrl(back)).close();
          final body = await utf8.decoder.bind(response).join();
          expect(
            body.contains('You can go back to Lalia now.'),
            state == asked['state'],
          );
          return response.statusCode;
        }

        expect(await send('wrong'), 400);
        expect(calls, isEmpty);
        if (end == 'close') {
          await signIn.close();
        } else if (end == 'cancel') {
          signIn.act(SignInAction.cancel);
        } else {
          expect(await send(asked['state']!), 200);
        }
        await signIn.ended;
        final answered = end == 'code' || end == 'error';
        expect(calls, [if (answered) 'raise'], reason: end);
        if (end == 'code') expect(port.refused, 'expired');
        if (end == 'error') {
          expect(signIn.state.value.text, _refusals['needs_role']);
        }
      } finally {
        client.close(force: true);
        await signIn.close();
      }
    }
  });

  test('only the browser with the right words is heard', () async {
    // The binding of the widget tests answers 400 to everything.
    HttpOverrides.global = null;
    final waiting =
        await SignInIo(environment: const {}).listen('the-state') as Loopback;
    final client = HttpClient();
    final code = 'c' * 43;
    Future<int> get(String path, {String method = 'GET', String? host}) async {
      final request = await client.openUrl(
        method,
        Uri.parse('http://127.0.0.1:${waiting.port}$path'),
      );
      if (host != null) request.headers.set('host', host);
      final reply = await request.close();
      await reply.drain<void>();
      return reply.statusCode;
    }

    final good = '/lalia?state=the-state&code=$code';
    for (final bad in [
      '/',
      '/lalia',
      '/other?state=the-state&code=$code',
      '/lalia?state=another&code=$code',
      '/lalia?state=the-state&code=short',
      '/lalia?state=the-state',
      '$good&code=$code',
      '$good&more=1',
    ]) {
      expect(await get(bad), 400, reason: bad);
    }
    expect(await get(good, method: 'POST'), 400);
    expect(await get(good, host: 'example.org'), 400);
    expect(await get(good), 200);
    expect(await waiting.answer, {'code': code});
    await waiting.close();
    client.close();
  });

  test('every answer of the service is one that the app understands', () async {
    // The binding of the widget tests answers 400 to everything.
    HttpOverrides.global = null;
    final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    final address = 'http://127.0.0.1:${server.port}';
    (int, String)? answer;
    var dates = <String>[];
    final asked = Completer<void>();
    server.listen((request) async {
      expect(request.method, 'POST');
      expect(request.uri.path, '/network/ask');
      expect(request.headers.value('content-type'), 'application/json');
      expect(request.headers.value('origin'), isNull);
      expect(jsonDecode(await utf8.decodeStream(request)), {'code': 'x'});
      if (answer case (final status, final body)) {
        request.response
          ..statusCode = status
          ..headers.removeAll('date');
        for (final line in dates) {
          request.response.headers.add('date', line);
        }
        request.response.write(body);
        await request.response.close();
      } else {
        asked.complete();
      }
    });
    final port = SignInIo(environment: const {}, service: address);
    Future<TimedReply> ask() => port.timedPost('ask', {'code': 'x'});
    Matcher says(String text) => throwsA(
      isA<Unanswered>().having((e) => e.reason, 'reason', contains(text)),
    );

    answer = (200, '{"refused":"needs_role"}');
    final untimed = await ask();
    expect(untimed.reply, {'refused': 'needs_role'});
    expect(untimed.time, isNull, reason: 'it said none');
    const said = 'Thu, 24 Dec 2026 10:20:30 GMT';
    for (final (lines, time) in [
      (const [said], DateTime.utc(2026, 12, 24, 10, 20, 30)),
      (const ['Fri, 24 Dec 2026 10:20:30 GMT'], null),
      (const ['Thu, 24 Dec 2026 10:20:30'], null),
      (const ['Thursday, 24-Dec-26 10:20:30 GMT'], null),
      (const ['Wed, 24 Dec 1969 10:20:30 GMT'], null),
      (const ['1798107630'], null),
    ]) {
      dates = lines;
      expect((await ask()).time, time, reason: '$lines');
    }
    expect(timeOf(const [said, said]), isNull);
    dates = const [said];
    for (final (status, body, text) in [
      (429, '{}', 'busy'),
      (503, '{}', 'cannot answer now'),
      (400, '{}', 'unexpected answer (400)'),
      (200, '[]', 'unexpected answer'),
      (200, '<html>', 'unexpected answer'),
      (200, '"${'x' * (1 << 20)}"', 'unexpected answer'),
    ]) {
      answer = (status, body);
      await expectLater(ask(), says(text), reason: '$status');
    }
    dates = const [];
    // It waits as long as nobody answers, until the person has enough.
    answer = null;
    final waiting = expectLater(
      ask(),
      throwsA(
        allOf(
          isA<Unanswered>().having(
            (e) => e.reason,
            'reason',
            contains('Cannot reach'),
          ),
          isNot(_unreached),
        ),
      ),
    );
    await asked.future;
    port.abort();
    await waiting;
    await server.close(force: true);
    await expectLater(ask(), says('Cannot reach 127.0.0.1'));
    await expectLater(ask(), throwsA(_unreached), reason: 'nobody heard it');
  });
}

final _unreached = isA<Unreached>();

class _Nothing implements SignInPort {
  @override
  Object? noSuchMethod(Invocation invocation) => null;
}
