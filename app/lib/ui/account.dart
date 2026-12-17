/// The account screen as a pure state machine: registering this device
/// with the registration service, as "Profile registration" in
/// `doc/contract.md` has it.  [accountStep] gives the next state and the
/// effects to carry out; [AccountView] is what the screen then shows.
library;

import '../core/protocol.dart';

/// The requests the core carries out one at a time.
enum RequestKind { begin, status, finish }

/// Why registration needs the person's attention.  [code] is one of
/// the contract's, one a later core made up, or one of this screen's
/// own: `link_refused`, `link_failed` and `simulation_refused`.
class Problem {
  const Problem(this.code, {this.retryAfter, this.kind});
  final String code;

  /// Seconds the service asked to be left alone for.
  final int? retryAfter;

  /// The request that failed, if it was one.
  final RequestKind? kind;

  Map<String, Object?> toJson() => {
    'code': code,
    'retryAfter': retryAfter,
    'kind': kind?.name,
  };
}

/// How far the page of a `register_begin` has got.
enum Browser { opening, opened, simulated }

class AccountUi {
  /// The account as the core last showed it.  What only one answer
  /// says, the private page among it, is no part of it.
  Account? account;

  /// The request whose answer has not come.  Requests are numbered
  /// from [nextSeq], apart from every other command.
  ({RequestKind kind, int seq})? outstanding;

  /// The latest `register_cancel` whose answer has not come.
  int? cancel;

  /// The latest command to a simulation whose answer has not come.
  int? simulating;

  /// The last failure, kept until a request succeeds or the person
  /// dismisses it: the core says it once.  Only the answer to a later
  /// request replaces it; late word of a page in the browser does not.
  Problem? error;

  /// The digits typed so far, eight at most.  They are the person's,
  /// and for one attempt: kept while a request is under way, through a
  /// status check and a reopened page, and through a code sent too
  /// early, and let go as soon as that attempt is lost or over, so
  /// that none is ever sent against another.
  String code = '';

  /// Whether the service has said to wait (`rate_limited`) and has
  /// answered no request since.  Until it does, nothing is sent that
  /// the person did not press: however long it said to wait, that is
  /// no sooner than the wait is over, and needs no clock.
  bool limited = false;

  /// Whether the status check owed at startup is still to be sent.
  bool due = false;

  /// The `register_begin` whose page went to the browser, and what
  /// became of it.  The page itself is not kept.
  ({int seq, Browser browser})? link;

  int nextSeq = 1;

  AccountUi copy() => AccountUi()
    ..account = account
    ..outstanding = outstanding
    ..cancel = cancel
    ..simulating = simulating
    ..error = error
    ..code = code
    ..limited = limited
    ..due = due
    ..link = link
    ..nextSeq = nextSeq;

  Map<String, Object?> toJson() => {
    'account': account?.toJson(),
    'outstanding': switch (outstanding) {
      (:final kind, :final seq) => {'kind': kind.name, 'seq': seq},
      null => null,
    },
    'cancel': cancel,
    'simulating': simulating,
    'error': error?.toJson(),
    'code': code,
    'limited': limited,
    'due': due,
    'link': switch (link) {
      (:final seq, :final browser) => {'seq': seq, 'browser': browser.name},
      null => null,
    },
    'nextSeq': nextSeq,
  };
}

// Events.

sealed class AccountEvent {
  const AccountEvent();
}

/// The app started.  What an earlier run was doing is gone.
class AccountStarted extends AccountEvent {
  const AccountStarted();
}

/// A snapshot arrived with [account], or without one.  [seq] is the
/// request of [AccountSend] it answers, if it answers one, and [answer]
/// what it alone says.
class AccountArrived extends AccountEvent {
  const AccountArrived(this.account, {this.seq, this.answer});
  final Account? account;
  final int? seq;
  final AccountAnswer? answer;
}

class BeginPressed extends AccountEvent {
  const BeginPressed();
}

class CheckPressed extends AccountEvent {
  const CheckPressed();
}

class CancelPressed extends AccountEvent {
  const CancelPressed();
}

class DismissPressed extends AccountEvent {
  const DismissPressed();
}

class CodeChanged extends AccountEvent {
  const CodeChanged(this.text);
  final String text;
}

class SubmitPressed extends AccountEvent {
  const SubmitPressed();
}

/// One of the simulation's own controls was used: [command] tells a
/// simulated core what its registration service does next.  It is no
/// request of the service, and its answer is the account's all the
/// same, never the chat's.
class SimulatePressed extends AccountEvent {
  const SimulatePressed(this.command);
  final Command command;
}

/// The system accepted [OpenBrowser] for this [seq]. It cannot tell
/// us whether the browser actually displayed the page.
class BrowserOpened extends AccountEvent {
  const BrowserOpened(this.seq);
  final int seq;
}

/// The core is a simulator, whose page leads nowhere: nothing was
/// opened, and the person confirms with the simulation's own control.
class BrowserSimulated extends AccountEvent {
  const BrowserSimulated(this.seq);
  final int seq;
}

/// Nothing would open it.
class BrowserFailed extends AccountEvent {
  const BrowserFailed(this.seq);
  final int seq;
}

// Effects.

sealed class AccountEffect {
  const AccountEffect();
}

/// Send [command]; [AccountArrived] names its answer by [seq].
class AccountSend extends AccountEffect {
  const AccountSend(this.command, this.seq);
  final Command command;
  final int seq;
}

/// Hand [page] to the system browser, and say with [seq] how that
/// went.  It is private: not to be shown, logged or kept.
class OpenBrowser extends AccountEffect {
  const OpenBrowser(this.page, this.seq);
  final Uri page;
  final int seq;
}

final RegExp _ticket = RegExp(r'^/register/open[#?]ticket=[0-9a-f]{64}$');
final RegExp _notDigit = RegExp('[^0-9]');

/// [url] as an address, if it is the page on [origin] that confirms a
/// registration and nothing else: [origin] a plain HTTPS origin, then
/// that path and one ticket of 64 hex digits, all written as the
/// browser will read them.  Never throws, whatever the two hold.
Uri? registrationPage(String origin, String url) {
  final site = Uri.tryParse(origin);
  if (site == null ||
      !site.isScheme('https') ||
      site.host.isEmpty ||
      site.userInfo.isNotEmpty ||
      site.path.isNotEmpty ||
      site.hasQuery ||
      site.hasFragment) {
    return null;
  }
  if (!url.startsWith(origin)) return null;
  if (!_ticket.hasMatch(url.substring(origin.length))) return null;
  final page = Uri.tryParse(url);
  // What is opened is exactly what was checked.
  return page != null && '$page' == url ? page : null;
}

/// [text] as a code being typed: its digits, eight at most.
String codeDigits(String text) {
  final digits = text.replaceAll(_notDigit, '');
  return digits.length > 8 ? digits.substring(0, 8) : digits;
}

const Set<String> _offersBegin = {
  'unregistered',
  'pending',
  'code_required',
  'retry',
};
const Set<String> _takesCode = {'pending', 'code_required'};

/// The failures that say nothing has become of the attempt: the request
/// did not reach the service, or the service only said to come back
/// later.  The contract has each leave the state unchanged, to be tried
/// again as it is.  A failure not listed, one from a later core among
/// them, may mean the attempt is lost.
const Set<String> _leavesAttempt = {
  'registration_cancelled',
  'registration_busy',
  'rate_limited',
  'overloaded',
  'server_error',
  'transport_error',
  'clock_error',
  'clock_skew',
};

/// The transition function.  [ui] is left untouched.
(AccountUi, List<AccountEffect>) accountStep(AccountUi ui, AccountEvent event) {
  final s = ui.copy();
  final effects = <AccountEffect>[];
  final enabled = AccountView(ui).enabled;
  void request(RequestKind kind, Command command) {
    effects.add(AccountSend(command, s.nextSeq));
    s.outstanding = (kind: kind, seq: s.nextSeq);
    s.nextSeq += 1;
  }

  switch (event) {
    case AccountStarted():
      return (AccountUi()..due = true, effects);
    case BeginPressed():
      if (enabled.contains(AccountAction.begin)) {
        // Where no code is being entered a begin starts another attempt,
        // which digits kept from the last one are not for.
        if (!_takesCode.contains(s.account?.state)) s.code = '';
        request(RequestKind.begin, const Command.registerBegin());
      }
    case CheckPressed():
      if (enabled.contains(AccountAction.check)) {
        request(RequestKind.status, const Command.registerStatus());
      }
    case SubmitPressed():
      if (enabled.contains(AccountAction.submit)) {
        request(RequestKind.finish, Command.registerFinish(s.code));
      }
    case CancelPressed():
      if (enabled.contains(AccountAction.cancel)) {
        effects.add(AccountSend(const Command.registerCancel(), s.nextSeq));
        s.cancel = s.nextSeq;
        s.nextSeq += 1;
      }
    case DismissPressed():
      s.error = null;
    case SimulatePressed(:final command):
      if (s.account != null) {
        effects.add(AccountSend(command, s.nextSeq));
        s.simulating = s.nextSeq;
        s.nextSeq += 1;
      }
    case CodeChanged(:final text):
      // Typing needs no leave from a request under way.
      if (enabled.contains(AccountAction.code)) s.code = codeDigits(text);
    case BrowserOpened(:final seq):
      if (s.link?.seq == seq) s.link = (seq: seq, browser: Browser.opened);
    case BrowserSimulated(:final seq):
      if (s.link?.seq == seq) {
        s.link = (seq: seq, browser: Browser.simulated);
      }
    case BrowserFailed(:final seq):
      if (s.link?.seq == seq) {
        s.link = null;
        // The begin that gave the page left no failure, so one that is
        // here is the answer to a later request, and newer than this.
        s.error ??= const Problem('link_failed', kind: RequestKind.begin);
      }
    case AccountArrived(:final account, :final seq, :final answer):
      if (account == null) {
        // No registration service, or no core: nothing can be under way.
        return (
          AccountUi()
            ..due = s.due
            ..nextSeq = s.nextSeq,
          effects,
        );
      }
      final outstanding = s.outstanding;
      final answered = outstanding != null && seq == outstanding.seq
          ? outstanding
          : null;
      final acknowledged = seq != null && seq == s.cancel;
      final error = answer?.error;
      final was = s.account?.state;
      // Another device or service has attempts of its own.
      if (s.account case final old?
          when old.origin != account.origin ||
              old.endpoint != account.endpoint) {
        s.code = '';
      }
      s.account = account;
      if (answered != null) {
        s.outstanding = null;
        if (error == 'rate_limited') s.limited = true;
        if (error == null) {
          s.error = null;
          s.limited = false;
          if (answered.kind == RequestKind.begin) s.link = null;
        } else if (error != 'registration_cancelled' || s.cancel == null) {
          // A request the person cancelled is no news to them.
          s.error = Problem(
            error,
            retryAfter: answer?.retryAfter,
            kind: answered.kind,
          );
        }
      } else if (acknowledged && error != null) {
        s.error = Problem(error);
      } else if (seq != null && seq == s.simulating) {
        s.simulating = null;
        // The simulation's refusal, in whatever code, is not the
        // service's failure of that name.
        if (error != null) s.error = const Problem('simulation_refused');
      }
      final url = answer?.browserUrl;
      if (url != null) {
        // Only the answer to a successful begin may bring a page.
        final page =
            answered?.kind == RequestKind.begin &&
                error == null &&
                account.state == 'pending'
            ? registrationPage(account.origin, url)
            : null;
        if (answered != null && page != null) {
          effects.add(OpenBrowser(page, answered.seq));
          s.link = (seq: answered.seq, browser: Browser.opening);
        } else {
          s.link = null;
          // A page that answers no request of this screen's is newer
          // than nothing it shows.
          const refused = Problem('link_refused', kind: RequestKind.begin);
          s.error = answered == null ? s.error ?? refused : refused;
        }
      }
      if (account.state != 'pending') s.link = null;
      // A code sent before the browser confirmed is refused and may yet
      // be right, and stays through whatever leaves its attempt as it
      // was.  Any other answer at `retry`, and any other end of code
      // entry, is the end of the code.
      final early =
          account.state == 'retry' &&
          (answered == null
              ? was == 'retry'
              : error == 'code_unavailable' ||
                    was == 'retry' && _leavesAttempt.contains(error));
      if (!_takesCode.contains(account.state) && !early) s.code = '';
      if (acknowledged) {
        // Cancelling undoes nothing the service did, so ask where
        // things stand, unless the service has said to wait: then the
        // check is the person's to press.  The answer says nothing is
        // under way.
        s.cancel = null;
        s.due = false;
        if (!s.limited) {
          request(RequestKind.status, const Command.registerStatus());
        }
      } else if (s.due && s.outstanding == null && s.cancel == null) {
        s.due = false;
        request(RequestKind.status, const Command.registerStatus());
      }
  }
  return (s, effects);
}

// What the screen shows.

/// What the person can do on the screen.  [code] is the field.
enum AccountAction { begin, check, cancel, code, submit, dismiss }

/// What gets the person out of a problem: one of the screen's actions,
/// the request that failed once more, or someone else, when all that
/// is left to press is another look.
enum _Recovery { begin, check, cancel, code, again, operator }

const String _operator = 'Contact the operator of the registration service.';

/// Each failure in plain words, and the one way out the screen offers.
/// A code not listed here gets [_unknownProblem].
const Map<String, (String, _Recovery)> _problems = {
  'invalid seq': (
    'Lalia sent a request its core did not understand. Check again.',
    _Recovery.check,
  ),
  'registration_unconfigured': (
    'No registration service is set up for this device. $_operator',
    _Recovery.operator,
  ),
  'registration_busy': (
    'An earlier request from this device is still under way. Wait for '
        'it, or cancel it.',
    _Recovery.cancel,
  ),
  'registration_cancelled': (
    'The request was cancelled. Check again to see where things stand.',
    _Recovery.check,
  ),
  'invalid_code_format': (
    'The code is eight digits. Enter it again.',
    _Recovery.code,
  ),
  'invalid_code': (
    'That code was not right. Check it against the browser and enter it '
        'again.',
    _Recovery.code,
  ),
  'code_exhausted': (
    'Too many wrong codes were entered, and that code is no longer '
        'good. Start again for a new one.',
    _Recovery.begin,
  ),
  // Sent before the browser confirmed, or after the code ran out or a
  // change of session or account made it no good.  The words are the
  // backend owner's.
  'code_unavailable': (
    'No code is available yet, or the previous one is no longer valid. '
        'Check registration again.',
    _Recovery.check,
  ),
  'unknown_attempt': (
    'This registration attempt has expired. Start again.',
    _Recovery.begin,
  ),
  'attempt_taken': (
    'Another device took over this registration attempt. Start again.',
    _Recovery.begin,
  ),
  'attempt_in_progress': (
    'Another registration for this device is already under way. Finish '
        'it on the device or profile it was started from, or wait up to '
        'ten minutes for it to expire, and then start again.',
    _Recovery.begin,
  ),
  // Nothing pressed here gets past a disabled account.
  'account_disabled': (
    'This account is unavailable. $_operator',
    _Recovery.operator,
  ),
  'rate_limited': ('Too many requests.', _Recovery.again),
  'overloaded': (
    'The registration service is busy. Check again later.',
    _Recovery.check,
  ),
  'server_error': (
    'The registration service is not working. Check again later.',
    _Recovery.check,
  ),
  'transport_error': (
    'Lalia could not reach the registration service securely. Check '
        'your internet connection and this device’s trusted certificates.',
    _Recovery.check,
  ),
  'clock_error': (
    'This device’s clock is wrong. Set it, then check again.',
    _Recovery.check,
  ),
  'clock_skew': (
    'This device’s clock is wrong. Set it, then check again.',
    _Recovery.check,
  ),
  'wrong_origin': (
    'The registration service is not the one this device was set up '
        'for. $_operator',
    _Recovery.operator,
  ),
  'invalid_request': (
    'The registration service did not accept what Lalia sent. $_operator',
    _Recovery.operator,
  ),
  'invalid_proof': (
    'The registration service did not accept this device’s proof of '
        'identity. $_operator',
    _Recovery.operator,
  ),
  'invalid_response': (
    'Lalia did not understand the registration service. $_operator',
    _Recovery.operator,
  ),
  'client_error': (
    'Lalia could not set up a secure connection. Make sure Lalia can '
        'read this device’s trusted certificates, then check again.',
    _Recovery.check,
  ),
  'attempt_storage_error': (
    'Lalia could not save the registration attempt. See that its '
        'profile folder can be written and the disk is not full, then '
        'check again.',
    _Recovery.check,
  ),
  'account_storage_error': (
    'Lalia could not save the registration. See that its profile folder '
        'can be written and the disk is not full, then check again.',
    _Recovery.check,
  ),
  'link_refused': (
    'The registration service gave a page that Lalia will not open. '
        'Try once more.',
    _Recovery.begin,
  ),
  'link_failed': (
    'Lalia could not open your browser. Try once more.',
    _Recovery.begin,
  ),
  'simulation_refused': (
    'The simulation could not do that as things stand. Check again.',
    _Recovery.check,
  ),
};

const (String, _Recovery) _unknownProblem = (
  'Registration did not work. Check again.',
  _Recovery.check,
);

/// "Try again in about N minutes", as far as the service said.
String _wait(int? seconds) {
  if (seconds == null) return 'Try again later.';
  final minutes = (seconds + 59) ~/ 60;
  return minutes <= 1
      ? 'Try again in about a minute.'
      : 'Try again in about $minutes minutes.';
}

/// What the account screen shows for a state: every word of it, and
/// what can be pressed.  Nothing here comes from a private page.
class AccountView {
  factory AccountView(AccountUi ui) {
    final account = ui.account;
    if (account == null) {
      return const AccountView._(
        title: 'Registration is not available',
        body:
            'This device has no registration service set up, or Lalia’s '
            'core is not running.',
      );
    }
    final state = account.state;
    final busy = switch ((ui.cancel, ui.outstanding?.kind)) {
      (_?, _) => 'Cancelling…',
      (null, RequestKind.begin) => 'Asking the registration service…',
      (null, RequestKind.status) => 'Checking…',
      (null, RequestKind.finish) => 'Sending the code…',
      (null, null) => null,
    };
    final takesCode = _takesCode.contains(state);
    final begins = _offersBegin.contains(state);
    final problem = ui.error;
    final (message, wanted) = problem == null
        ? (null, null)
        : _problems[problem.code] ?? _unknownProblem;
    // The way out is always something this state offers.
    final recovery = switch (wanted) {
      null => null,
      _Recovery.cancel => AccountAction.cancel,
      _Recovery.begin when begins => AccountAction.begin,
      _Recovery.code when takesCode => AccountAction.code,
      _Recovery.again => switch (problem?.kind) {
        RequestKind.begin when begins => AccountAction.begin,
        RequestKind.finish when takesCode => AccountAction.code,
        _ => AccountAction.check,
      },
      _ => AccountAction.check,
    };
    // While a registration is under way a begin starts nothing new: it
    // gives the same page, and leaves a code and its guesses alone.
    const reopen = 'Reopen in browser';
    const oneCode =
        'While a code is good the page gives no other: enter that one, '
        'or cancel it on the account page, or wait for it to run out.';
    final (title, body, beginLabel, usual) = switch (state) {
      'unknown' => (
        'Registration not checked yet',
        'Lalia has not yet asked the registration service about this '
            'device.',
        '',
        AccountAction.check,
      ),
      'unregistered' => (
        'This device is not registered',
        'To link this device to your account, Lalia will ask your '
            'browser to open a confirmation page.',
        'Register this device',
        AccountAction.begin,
      ),
      'pending' => (
        'Confirm in your browser',
        switch (ui.link?.browser) {
          Browser.opening => 'Opening your browser…',
          Browser.opened =>
            'Check your browser. If the page didn’t open, choose '
                '“$reopen”. Check that the entire device key '
                'matches the one below before you confirm. Then enter '
                'the code from the page. $oneCode',
          Browser.simulated =>
            'This is a simulation, so no browser was opened. Confirm '
                'with the control below, then enter the code.',
          null =>
            'A registration is waiting for you to confirm it in your '
                'browser. Enter the code if you have it, or reopen the '
                'page. $oneCode',
        },
        reopen,
        AccountAction.code,
      ),
      'code_required' => (
        'Enter the code',
        'Type the eight-digit code your browser shows. $oneCode',
        reopen,
        AccountAction.code,
      ),
      'retry' => (
        'Registration needs another go',
        'The last step did not go through. Start again in your '
            'browser, or check again: a registration that is still '
            'waiting, or a code that is still good, can be picked up.',
        'Start again',
        AccountAction.begin,
      ),
      'registered' => (
        'This device is registered',
        account.cached
            ? 'It was registered when Lalia last ran. The registration '
                  'service has not confirmed that since.'
            : 'The registration service knows this device.',
        '',
        AccountAction.check,
      ),
      // A state from a later core: say so, and guess nothing.
      _ => (
        'Update Lalia to continue',
        'This version of Lalia does not understand what the '
            'registration service says about this device.',
        '',
        AccountAction.check,
      ),
    };
    final idle = busy == null;
    final cancels = !idle || recovery == AccountAction.cancel;
    return AccountView._(
      title: title,
      body: body,
      facts: [
        if (account.accountId case final id? when state == 'registered')
          account.cached ? 'Account (last known): $id' : 'Account: $id',
        'Service: ${account.origin}',
        'This device: ${account.endpoint}',
      ],
      busy: busy,
      error: message == null
          ? null
          : problem?.code == 'rate_limited'
          ? '$message ${_wait(problem?.retryAfter)}'
          : message,
      beginLabel: beginLabel,
      code: ui.code,
      simulated: ui.link?.browser == Browser.simulated,
      offered: {
        if (takesCode) ...{AccountAction.code, AccountAction.submit},
        if (begins) AccountAction.begin,
        AccountAction.check,
        if (cancels) AccountAction.cancel,
        if (problem != null) AccountAction.dismiss,
      },
      enabled: {
        if (idle && begins) AccountAction.begin,
        if (idle) AccountAction.check,
        if (cancels) AccountAction.cancel,
        if (takesCode) AccountAction.code,
        if (takesCode && idle && ui.code.length == 8) AccountAction.submit,
        if (problem != null) AccountAction.dismiss,
      },
      primary: !idle ? AccountAction.cancel : recovery ?? usual,
      badge: state != 'registered',
    );
  }

  const AccountView._({
    required this.title,
    required this.body,
    this.facts = const [],
    this.busy,
    this.error,
    this.beginLabel = '',
    this.code = '',
    this.simulated = false,
    this.offered = const {},
    this.enabled = const {},
    this.primary,
    this.badge = false,
  });

  final String title;
  final String body;

  /// What the person may want to compare: the account, the service
  /// and this device's key.
  final List<String> facts;

  /// What is under way, while something is.
  final String? busy;

  /// The remembered failure and the way out of it.
  final String? error;

  final String beginLabel;
  final String code;

  /// Whether the browser's part is played by the simulation's control.
  final bool simulated;

  /// The buttons and the field the screen draws, and those of them
  /// that can be pressed or typed in.  Pressing another does nothing.
  /// The field takes typing whenever it is there.
  final Set<AccountAction> offered;
  final Set<AccountAction> enabled;

  /// Where the keyboard goes: the way out of a problem if there is one,
  /// or else what this state is for.
  final AccountAction? primary;

  /// Whether the way to the screen is marked: there is something to do.
  final bool badge;

  static const Map<AccountAction, String> _labels = {
    AccountAction.check: 'Check again',
    AccountAction.cancel: 'Cancel',
    AccountAction.code: 'Code',
    AccountAction.submit: 'Submit code',
    AccountAction.dismiss: 'Dismiss',
  };

  /// What [action] is called on screen and to assistive technology.
  String label(AccountAction action) => _labels[action] ?? beginLabel;

  /// Every word the screen shows or says.
  List<String> get texts => [
    title,
    body,
    ...facts,
    ?busy,
    ?error,
    code,
    for (final action in offered) label(action),
  ];
}
