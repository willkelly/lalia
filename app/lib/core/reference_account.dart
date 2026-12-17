/// The registration client of `lalia-peer` in pure Dart, as specified
/// under "Profile registration" in `doc/contract.md`: which command is
/// answered when, and what state each outcome leaves.
///
/// Like [ReferenceMachine] it is the model that tests compare the app
/// against and what the app runs on where there is no core process.  It
/// sends nothing: whoever drives it says what the registration service
/// answered.
library;

import 'protocol.dart';
import 'reference_core.dart';

/// The request a `register_begin`, `register_status` or
/// `register_finish` makes of the registration service.
enum RegisterOp { begin, status, finish }

/// What became of a request.
sealed class Outcome {
  const Outcome();
}

/// The service answered with [state]: `unregistered`, `pending`,
/// `code_required`, `retry` or `registered`, or one this client has not
/// heard of, which it reports as it is.
class Reached extends Outcome {
  const Reached(this.state, {this.browserUrl, this.accountId});
  final String state;

  /// With `pending` in answer to `begin`.
  final String? browserUrl;

  /// With `registered`.
  final String? accountId;
}

/// The request failed with [code], one of the contract's or not.
class Failed extends Outcome {
  const Failed(this.code, {this.retryAfter});
  final String code;
  final int? retryAfter;
}

/// The answer to the command sent with [seq]: what it alone adds to
/// the account, if anything.
class AccountReply {
  const AccountReply(
    this.seq, {
    this.error,
    this.retryAfter,
    this.browserUrl,
    this.completed,
  });
  final int? seq;
  final String? error;
  final int? retryAfter;
  final String? browserUrl;

  /// In a simulator, the answer to the request this command released
  /// or cancelled, which is said with this one.
  final AccountReply? completed;

  AccountAnswer? get answer {
    final answer = AccountAnswer(
      error: error,
      retryAfter: retryAfter,
      browserUrl: browserUrl,
      completion: switch (completed) {
        AccountReply(
          :final seq?,
          :final error,
          :final retryAfter,
          :final browserUrl,
        ) =>
          AccountCompletion(
            seq: seq,
            error: error,
            retryAfter: retryAfter,
            browserUrl: browserUrl,
          ),
        _ => null,
      },
    );
    return answer.toJson().isEmpty ? null : answer;
  }
}

/// What a registration command leads to.
sealed class ClientEffect {
  const ClientEffect();
}

/// Answered at once, without asking the service.
class Respond extends ClientEffect {
  const Respond(this.reply);
  final AccountReply reply;
}

/// [op] is on its way to the service; [ReferenceAccount.complete] says
/// how it ended.
class Request extends ClientEffect {
  const Request(this.op, {this.code});
  final RegisterOp op;
  final String? code;
}

/// The state after a failure with a given code, for those that change
/// it; every other failure leaves the state as it was.
const Map<String, String?> _after = {
  'account_disabled': 'unregistered',
  'account_storage_error': null,
  'invalid_code': 'code_required',
  'code_exhausted': 'retry',
  'code_unavailable': 'retry',
  'unknown_attempt': 'retry',
  'attempt_taken': 'retry',
  'attempt_in_progress': 'retry',
};

/// The failures that show the remembered account to be out of date.
const Set<String> _forgets = {
  'account_disabled',
  'unknown_attempt',
  'attempt_taken',
  'invalid_code',
  'code_exhausted',
  'code_unavailable',
  'attempt_in_progress',
};

final RegExp _eightDigits = RegExp(r'^[0-9]{8}$');

class ReferenceAccount {
  /// [origin] is the configured registration service, if there is one,
  /// and [cached] the account the last run was registered as.
  ReferenceAccount({this.origin, required this.endpoint, String? cached})
    : remembered = cached,
      _state = cached == null ? null : 'registered',
      _accountId = cached,
      _cached = cached != null;

  final String? origin;
  final String endpoint;

  /// The account the profile remembers for the next run, which starts
  /// as registered with it, `cached`.
  String? remembered;

  /// Null while nothing is known.
  String? _state;
  String? _accountId;
  bool _cached;
  ({int? seq, bool checking})? _outstanding;

  /// Whether a request awaits its outcome, and the `seq` it was sent
  /// with.
  bool get busy => _outstanding != null;
  int? get outstanding => _outstanding?.seq;

  /// What a registration command other than `register_cancel` leads
  /// to, or null if [command] is not one.
  ClientEffect? line(Map<String, Object?> command) {
    final op = switch (command['op']) {
      'register_begin' => RegisterOp.begin,
      'register_status' => RegisterOp.status,
      'register_finish' => RegisterOp.finish,
      _ => null,
    };
    if (op == null) return null;
    final seq = _seq(command);
    Respond reject(String error) => Respond(AccountReply(seq, error: error));
    if (command['seq'] != null && seq == null) return reject('invalid seq');
    if (origin == null) return reject('registration_unconfigured');
    if (busy) return reject('registration_busy');
    final code = command['code'];
    if (op == RegisterOp.finish &&
        !(code is String && _eightDigits.hasMatch(code))) {
      return reject('invalid_code_format');
    }
    _outstanding = (seq: seq, checking: op == RegisterOp.status);
    return Request(op, code: code is String ? code : null);
  }

  /// The answers to `register_cancel`, in order: to the request it
  /// interrupts, if there is one, and then to itself.
  List<AccountReply> cancel(Map<String, Object?> command) {
    final seq = _seq(command);
    if (command['seq'] != null && seq == null) {
      return const [AccountReply(null, error: 'invalid seq')];
    }
    if (origin == null) {
      return [AccountReply(seq, error: 'registration_unconfigured')];
    }
    return [
      if (busy) complete(const Failed('registration_cancelled')),
      AccountReply(seq),
    ];
  }

  static int? _seq(Map<String, Object?> command) => switch (command['seq']) {
    final int seq when seq >= 0 => seq,
    _ => null,
  };

  /// The answer to the outstanding request, given how it ended.
  AccountReply complete(Outcome outcome) {
    final (:seq, :checking) = _outstanding!;
    _outstanding = null;
    switch (outcome) {
      case Reached(:final state, :final accountId):
        remembered = state == 'registered' ? accountId : null;
      case Failed(:final code):
        if (_forgets.contains(code)) remembered = null;
    }
    switch (outcome) {
      case Reached(:final state, :final browserUrl, :final accountId):
        _state = state;
        _accountId = accountId;
        _cached = false;
        return AccountReply(
          seq,
          browserUrl: state == 'pending' ? browserUrl : null,
        );
      case Failed(:final code, :final retryAfter):
        // A status check that finds no attempt where none was expected
        // has found out that the device is not registered.
        if (code == 'unknown_attempt' &&
            checking &&
            const {null, 'unregistered', 'registered'}.contains(_state)) {
          _state = 'unregistered';
          return AccountReply(seq);
        }
        if (_after.containsKey(code)) _state = _after[code];
        return AccountReply(seq, error: code, retryAfter: retryAfter);
    }
  }

  /// The simulator's person has confirmed in the browser, and the
  /// simulator says so at once.
  void confirmed() => _state = 'code_required';

  /// The `account` of every snapshot.  Null when no registration
  /// service is configured.
  Account? get view {
    final origin = this.origin;
    if (origin == null) return null;
    final registered = _state == 'registered';
    return Account(
      origin: origin,
      endpoint: endpoint,
      state: _state ?? 'unknown',
      accountId: registered ? _accountId : null,
      cached: registered && _cached,
    );
  }
}

/// What the simulated registration service is and knows, the same in
/// every simulator so that they can be compared.
const String simulatedOrigin = 'https://registry.invalid';
final String simulatedEndpoint = 'ab' * 32;
final String simulatedTicket = 'cd' * 32;
const String simulatedAccount = 'sim-account';
const String simulatedCode = '01234567';

/// The failures a simulator can be told to answer with.
const Set<String> simulatedErrors = {
  'transport_error',
  'account_disabled',
  'rate_limited',
};

/// A registration service for the simulator.  It answers at once and
/// as the real one does: one attempt with one ticket, which a begin
/// neither replaces nor renews; a code once the person has confirmed,
/// good for five guesses, after which only a new begin helps;
/// [simulatedCode] registers.  Nothing expires unless it is told to.
class SimulatedRegistry {
  /// Null without an attempt; otherwise `pending`, `code`, `retry` or
  /// `registered`.
  String? _phase;

  /// The wrong guesses the active code still allows.
  int _guesses = 0;

  /// What the next valid registration command fails with, once.
  Failed? _fault;

  Outcome answer(String origin, Request request) {
    final phase = _phase;
    if (phase == 'registered') {
      return const Reached('registered', accountId: simulatedAccount);
    }
    switch (request.op) {
      case RegisterOp.begin:
        // An attempt under way stays as it is, code and guesses too;
        // one whose guesses are spent is replaced.
        if (phase == null || phase == 'retry') _phase = 'pending';
        return Reached(
          'pending',
          browserUrl: '$origin/register/open#ticket=$simulatedTicket',
        );
      case RegisterOp.status:
        return switch (phase) {
          null => const Failed('unknown_attempt'),
          'code' => const Reached('code_required'),
          'retry' => const Reached('retry'),
          _ => const Reached('pending'),
        };
      case RegisterOp.finish:
        if (phase == null) return const Failed('unknown_attempt');
        if (phase != 'code') return const Failed('code_unavailable');
        if (request.code == simulatedCode) {
          _phase = 'registered';
          return const Reached('registered', accountId: simulatedAccount);
        }
        _guesses -= 1;
        if (_guesses > 0) return const Failed('invalid_code');
        _phase = 'retry';
        return const Failed('code_exhausted');
    }
  }

  /// The person confirms in the browser.  False without an attempt to
  /// confirm, which one whose guesses are spent no longer is.  A code
  /// already active stays, with the guesses it has.
  bool confirm() {
    if (_phase != 'pending' && _phase != 'code') return false;
    if (_phase != 'code') {
      _phase = 'code';
      _guesses = 5;
    }
    return true;
  }

  /// The unfinished attempt runs out, which nobody is told: the next
  /// request finds out.  False if there is none.
  bool expire() {
    if (_phase == null || _phase == 'registered') return false;
    _phase = null;
    return true;
  }

  /// Has the next valid registration command fail with [fault].
  void failNext(Failed fault) => _fault = fault;

  /// The failure the command now being answered meets, if one was
  /// asked for.  A disabled account is no longer registered, nor
  /// registering.
  Failed? takeFault() {
    final fault = _fault;
    _fault = null;
    if (fault?.code == 'account_disabled') _phase = null;
    return fault;
  }
}
