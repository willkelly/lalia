// Properties of the account screen's state machine against the
// reference registration client, and each of its flows by example.

import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_account.dart';
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/ui/account.dart';

import 'support/account.dart';
import 'support/hegel.dart';

T pick<T>(TestCase tc, List<T> xs) => tc.draw(sampled(xs));

/// Every failure the contract names.
const contractErrors = [
  'invalid seq',
  'registration_unconfigured',
  'registration_busy',
  'registration_cancelled',
  'invalid_code_format',
  'invalid_code',
  'code_exhausted',
  'code_unavailable',
  'unknown_attempt',
  'attempt_taken',
  'attempt_in_progress',
  'account_disabled',
  'rate_limited',
  'overloaded',
  'server_error',
  'transport_error',
  'clock_error',
  'clock_skew',
  'wrong_origin',
  'invalid_request',
  'invalid_proof',
  'invalid_response',
  'client_error',
  'attempt_storage_error',
  'account_storage_error',
];

/// Failures and states no version of the contract has yet.
const futureErrors = ['quota_exceeded', '', 'Invalid_Code', 'pending'];
const futureStates = ['suspended', '', 'Registered', 'invalid_code'];

const contractStates = [
  'unknown',
  'unregistered',
  'pending',
  'code_required',
  'retry',
  'registered',
];

const typed = [
  '',
  '0',
  '01234567',
  '00123456',
  '1234567',
  '123456789012',
  '12 34-56 78',
  'abcdefgh',
  '１２３４５６７８',
  '0123456x',
  '٣٤٥٦٧٨٩٠',
];

/// The failures that are known to leave an attempt as it was, and so
/// leave the digits kept for it: the request never reached the service
/// (cancelled, busy, no connection, a wrong clock), or the service said
/// only to come back later.  Stated apart from the machine's own list.
const passing = {
  'registration_cancelled',
  'registration_busy',
  'rate_limited',
  'overloaded',
  'server_error',
  'transport_error',
  'clock_error',
  'clock_skew',
};

final digits = RegExp(r'^[0-9]{0,8}$');
final eight = RegExp(r'^[0-9]{8}$');

String? opOf(AccountEffect effect) =>
    effect is AccountSend ? effect.command.op : null;

/// A random run of the screen against the reference client: a person
/// pressing and typing whatever is there, enabled or not, a service
/// that answers anything at any time or not at all, snapshots about
/// other things, cancels that cross answers, and restarts.
class Run {
  Run(this.tc, {bool? configured, bool restarts = true})
    : sim = AccountSim(
        configured: configured ?? tc.draw(booleans(p: 0.9)),
        cached: tc.draw(booleans(p: 0.2)) ? 'A-9_' : null,
      ),
      _restarts = restarts;

  final TestCase tc;
  final AccountSim sim;
  final bool _restarts;
  int _tickets = 0;

  /// Every ticket handed out, and the pages that may be opened.
  final List<String> tickets = [];
  final Set<String> good = {};

  /// The pages sent to the browser that have not said how it went.
  final List<int> _opening = [];
  int _seen = 0;

  String _ticket() {
    final t = ticket(_tickets += 1);
    tickets.add(t);
    return t;
  }

  /// What the service might say, sound or not.
  Outcome outcome() {
    // Mostly a page, of either kind, for a begin: that is where it counts.
    final begun = sim.working?.op == RegisterOp.begin;
    // And often a code that came too early, whose digits are kept:
    // what becomes of them next is where that counts.
    if (sim.working?.op == RegisterOp.finish && tc.draw(booleans(p: 0.3))) {
      return const Failed('code_unavailable');
    }
    switch (begun && tc.draw(booleans())
        ? 3
        : tc.draw(integers(min: 0, max: 9))) {
      case 0 || 1 || 2:
        final code = tc.draw(booleans(p: 0.85))
            ? pick(tc, contractErrors)
            : pick(tc, futureErrors);
        return Failed(
          code,
          retryAfter: tc.draw(booleans(p: 0.3))
              ? pick(tc, const [0, 1, 59, 60, 61, 3600, 4294967295])
              : null,
        );
      case 3 || 4 || 5:
        final t = _ticket();
        if (tc.draw(booleans(p: 0.4))) {
          return Reached('pending', browserUrl: pick(tc, hostilePages(t)));
        }
        final url = page(t, legacy: tc.draw(booleans(p: 0.3)));
        good.add(url);
        return Reached('pending', browserUrl: url);
      case 6:
        return const Reached('registered', accountId: 'A-9_');
      default:
        final state = tc.draw(booleans(p: 0.8))
            ? pick(tc, contractStates)
            : pick(tc, futureStates);
        // A sound page, which belongs only with the answer to a begin.
        final url = tc.draw(booleans(p: 0.1)) ? page(_ticket()) : null;
        if (url != null) good.add(url);
        return Reached(
          state,
          browserUrl: url,
          accountId: state == 'registered' ? 'A-9_' : null,
        );
    }
  }

  /// One thing happens.
  void step() {
    for (final page in sim.opened.skip(_seen)) {
      _opening.add(page.seq);
    }
    _seen = sim.opened.length;
    // More often than not, whatever moves things along: what is on its
    // way arrives, and a person with nothing to wait for presses
    // something that can be pressed.
    if (tc.draw(booleans(p: 0.6))) {
      final enabled = sim.view.enabled;
      final quiet =
          sim.toCore.isEmpty && sim.toUi.isEmpty && sim.working == null;
      final forward = <void Function()>[
        if (sim.toCore.isNotEmpty) sim.read,
        if (sim.toUi.isNotEmpty) sim.deliver,
        if (sim.working != null) () => sim.complete(outcome()),
        if (quiet)
          for (final MapEntry(key: action, value: press) in presses.entries)
            if (enabled.contains(action)) () => sim.fire(press),
        if (quiet && enabled.contains(AccountAction.code))
          () => sim.fire(const CodeChanged('01234567')),
      ];
      if (forward.isNotEmpty) return pick(tc, forward)();
    }
    final choices = <void Function()>[
      () => sim.fire(const BeginPressed()),
      () => sim.fire(const CheckPressed()),
      () => sim.fire(const CancelPressed()),
      () => sim.fire(const SubmitPressed()),
      () => sim.fire(const DismissPressed()),
      () => sim.fire(CodeChanged(pick(tc, typed))),
      () => sim.fire(CodeChanged(pick(tc, const ['01234567', '00123456']))),
      sim.unprompted,
      if (sim.toCore.isNotEmpty) ...[sim.read, sim.read, sim.read],
      if (sim.toUi.isNotEmpty) ...[sim.deliver, sim.deliver, sim.deliver],
      if (sim.working != null) ...[
        () => sim.complete(outcome()),
        () => sim.complete(outcome()),
        // A cancel that crosses the answer, often one that says to wait.
        () {
          sim.complete(
            tc.draw(booleans())
                ? Failed(
                    'rate_limited',
                    retryAfter: pick(tc, const [null, 0, 150]),
                  )
                : outcome(),
          );
          sim.fire(const CancelPressed());
        },
      ],
      if (_opening.isNotEmpty)
        () {
          final seq = _opening.removeAt(0);
          sim.fire(
            pick(tc, [
              BrowserOpened(seq),
              BrowserOpened(seq),
              BrowserSimulated(seq),
              BrowserFailed(seq),
            ]),
          );
        },
      // News of a page from before, or of none, or of the one that is
      // open, late or twice.
      () => sim.fire(
        BrowserFailed(
          tc.draw(booleans())
              ? tc.draw(integers(min: 0, max: 6))
              : sim.ui.link?.seq ?? 0,
        ),
      ),
      // A page nobody asked for.
      () => sim.toUi.add((
        account: sim.client.view,
        seq: null,
        answer: AccountAnswer(browserUrl: page(_ticket())),
      )),
      if (_restarts)
        () {
          sim.restart();
          _opening.clear();
          _seen = sim.opened.length;
        },
    ];
    pick(tc, choices)();
  }

  void steps() {
    final n = tc.draw(integers(min: 1, max: 80));
    for (var i = 0; i < n; i++) {
      step();
    }
  }

  /// Everything on its way arrives, and the service answers what it
  /// was asked, until nothing is under way.
  void quiesce() {
    sim.settle();
    for (var n = 0; sim.working != null; n++) {
      if (n > 1000) throw StateError('the screen keeps asking');
      sim.complete(const Failed('transport_error'));
      sim.settle();
    }
  }
}

/// Whether [fired] is the answer to the request that was outstanding.
bool answers(Fired fired) {
  final event = fired.event;
  final outstanding = fired.before.outstanding;
  return event is AccountArrived &&
      outstanding != null &&
      event.seq == outstanding.seq;
}

/// Whether [fired] is the answer to the latest cancel.
bool acknowledges(Fired fired) {
  final event = fired.event;
  return event is AccountArrived &&
      event.account != null &&
      event.seq != null &&
      event.seq == fired.before.cancel;
}

/// Whether the service has said to wait, as a run of [Fired] shows it:
/// from an answer of `rate_limited` until a request next succeeds, or
/// the app starts again.  However long it said, that is no sooner than
/// the wait is over.
class Limit {
  bool limited = false;

  void see(Fired fired) {
    final event = fired.event;
    if (event is AccountStarted) limited = false;
    if (event is! AccountArrived) return;
    if (event.account == null) {
      limited = false;
    } else if (answers(fired)) {
      final error = event.answer?.error;
      if (error == 'rate_limited') limited = true;
      if (error == null) limited = false;
    }
  }
}

String json(AccountUi ui) => jsonEncode(ui.toJson());

const presses = <AccountAction, AccountEvent>{
  AccountAction.begin: BeginPressed(),
  AccountAction.check: CheckPressed(),
  AccountAction.cancel: CancelPressed(),
  AccountAction.submit: SubmitPressed(),
  AccountAction.dismiss: DismissPressed(),
};

const requests = {'register_begin', 'register_status', 'register_finish'};

/// Runs are short and cheap, and the rare orders are the point.
const cases = 500;

void main() {
  group('for any order of presses, answers, cancels and restarts,', () {
    property('one request is outstanding at a time', (tc) {
      final run = Run(tc);
      run.sim.observer = (fired) {
        final sends = [
          for (final effect in fired.effects)
            if (effect is AccountSend && requests.contains(effect.command.op))
              effect,
        ];
        expect(sends.length, lessThanOrEqualTo(1));
        if (sends.isEmpty) return;
        // Nothing was outstanding, or this event was its answer or the
        // core's word that it is gone.
        expect(
          fired.before.outstanding == null ||
              answers(fired) ||
              acknowledges(fired),
          isTrue,
          reason: '${fired.event} sent ${opOf(sends.single)}',
        );
        expect(
          fired.before.cancel == null || acknowledges(fired),
          isTrue,
          reason: 'sent while a cancel was under way',
        );
        expect(fired.after.outstanding?.seq, sends.single.seq);
      };
      run.steps();
      run.quiesce();
      // The core, which refuses a second request, never had to.
      expect(run.sim.refused, isEmpty);
    }, testCases: cases);

    property(
      'no state is a dead end, and what is busy can be cancelled',
      (tc) {
        final run = Run(tc, configured: true);
        run.sim.observer = (fired) {
          final ui = fired.after;
          if (ui.account == null) return;
          final view = AccountView(ui);
          final busy = ui.outstanding != null || ui.cancel != null;
          expect(view.busy != null, busy);
          expect(view.enabled, isNotEmpty);
          expect(view.offered.containsAll(view.enabled), isTrue);
          if (busy) expect(view.enabled, contains(AccountAction.cancel));
          expect(view.enabled, contains(view.primary));
          // Nothing pressed here gets past a disabled account, so the
          // button that would try is never the one put forward.
          if (ui.error?.code == 'account_disabled') {
            expect(view.primary, isNot(AccountAction.begin));
            expect(view.error, contains('Contact the operator'));
          }
          var progress = false;
          for (final MapEntry(key: action, value: press) in presses.entries) {
            final (next, effects) = accountStep(ui, press);
            if (view.enabled.contains(action)) {
              // What can be pressed does something.
              expect(
                effects.isNotEmpty || json(next) != json(ui),
                isTrue,
                reason: '$action does nothing in ${json(ui)}',
              );
              progress |= effects.any((e) => e is AccountSend);
            } else {
              expect(effects, isEmpty, reason: '$action is not enabled');
              expect(json(next), json(ui), reason: '$action is not enabled');
            }
          }
          // Something on screen always reaches the core.
          expect(progress, isTrue, reason: 'nothing to press in ${json(ui)}');
        };
        run.steps();
      },
      testCases: cases,
    );

    property('the private page is never shown or kept', (tc) {
      final run = Run(tc);
      run.sim.observer = (fired) {
        final view = AccountView(fired.after);
        final words = [...view.texts, json(fired.after)].join('\n');
        for (final t in run.tickets) {
          expect(words, isNot(contains(t)));
          expect(words.toLowerCase(), isNot(contains(t)));
        }

        // Nothing about a page outlives the wait for the browser.
        if (fired.after.account?.state != 'pending') {
          expect(fired.after.link, isNull);
        }
      };
      run.steps();
    }, testCases: cases);

    property('only the page of a begin is opened, and only once', (tc) {
      final run = Run(tc);
      run.sim.observer = (fired) {
        final event = fired.event;
        final pages = fired.effects.whereType<OpenBrowser>().toList();
        final url = event is AccountArrived ? event.answer?.browserUrl : null;
        final due =
            event is AccountArrived &&
            answers(fired) &&
            fired.before.outstanding?.kind == RequestKind.begin &&
            event.answer?.error == null &&
            event.account?.state == 'pending' &&
            run.good.contains(url);
        expect(pages.length, due ? 1 : 0, reason: '$url');
        if (due) {
          expect('${pages.single.page}', url);
          expect(pages.single.page.isScheme('https'), isTrue);
          expect(pages.single.page.origin, origin);
        } else if (url != null && fired.after.account != null) {
          // A page that is not opened is a problem the person is told
          // of, unless it is nobody's and there is newer word to keep.
          expect(
            fired.after.error?.code,
            answers(fired) || fired.before.error == null
                ? 'link_refused'
                : fired.before.error?.code,
          );
          expect(AccountView(fired.after).error, isNotNull);
        }
      };
      run.steps();
    }, testCases: cases);

    property('a failure stays until dismissed or superseded', (tc) {
      final run = Run(tc);
      run.sim.observer = (fired) {
        final event = fired.event;
        final was = fired.before.error;
        final now = fired.after.error;
        expect(AccountView(fired.after).error != null, now != null);
        if (answers(fired) && event is AccountArrived) {
          final error = event.answer?.error;
          final cancelled =
              error == 'registration_cancelled' && fired.before.cancel != null;
          if (error != null && !cancelled && event.answer?.browserUrl == null) {
            // Every failure is told, with what the service said of it.
            expect(now?.code, error);
            expect(now?.retryAfter, event.answer?.retryAfter);
            expect(now?.kind, fired.before.outstanding?.kind);
          }
          // A request the person cancelled is no news to them.
          if (cancelled) expect(now, same(was));
          if (error == null && event.answer?.browserUrl == null) {
            expect(now, isNull, reason: 'a success leaves no failure');
          }
        }
        if (identical(was, now) || was == null) return;
        // Only the answer to the request under way, or to the cancel,
        // is newer than what is shown.  Word of how an earlier page
        // fared in the browser is not, nor is a page nobody asked for.
        expect(
          event is DismissPressed ||
              event is AccountStarted ||
              event is AccountArrived &&
                  (event.account == null ||
                      answers(fired) ||
                      acknowledges(fired)),
          isTrue,
          reason: '$event replaced ${was.code} with ${now?.code}',
        );
      };
      run.steps();
    }, testCases: cases);

    property('the code is digits, eight at most, and sent only whole', (tc) {
      final run = Run(tc);
      run.sim.observer = (fired) {
        final ui = fired.after;
        expect(digits.hasMatch(ui.code), isTrue, reason: ui.code);
        final view = AccountView(ui);
        expect(view.code, ui.code);
        final state = ui.account?.state;
        final entry = state == 'pending' || state == 'code_required';
        // Outside code entry nothing is kept but a code sent too early,
        // while the registration may still be picked up.
        if (!entry && state != 'retry') expect(ui.code, isEmpty);
        expect(view.offered.contains(AccountAction.code), entry);
        expect(
          view.enabled.contains(AccountAction.submit),
          entry &&
              eight.hasMatch(ui.code) &&
              ui.outstanding == null &&
              ui.cancel == null,
        );
        for (final effect in fired.effects) {
          if (effect is AccountSend && effect.command.op == 'register_finish') {
            expect(fired.event, isA<SubmitPressed>());
            expect(effect.command.args['code'], fired.before.code);
            expect(eight.hasMatch(fired.before.code), isTrue);
          }
        }
        final event = fired.event;
        final was = fired.before.account?.state;
        final wasEntry = was == 'pending' || was == 'code_required';
        if (event is CodeChanged) {
          // What is typed is taken whenever there is a field, a request
          // under way or not, and there is a field or there is not:
          // nothing typed is dropped unseen.
          expect(
            ui.code,
            wasEntry
                ? event.text
                      .split('')
                      .where('0123456789'.contains)
                      .take(8)
                      .join()
                : fired.before.code,
          );
          expect(
            AccountView(fired.before).enabled.contains(AccountAction.code),
            wasEntry,
          );
        } else if (event is AccountArrived) {
          // A status check, a reopened page, a failure and a snapshot
          // about something else leave what was typed, as long as there
          // is a code to enter; so does a code sent too early.
          final error = event.answer?.error;
          final early =
              answers(fired) &&
              state == 'retry' &&
              (error == 'code_unavailable' ||
                  was == 'retry' && passing.contains(error));
          final unanswered =
              !answers(fired) && state == 'retry' && was == 'retry';
          if (entry && wasEntry || early || unanswered) {
            expect(ui.code, fired.before.code, reason: '$was to $state');
          }
          // Any other answer that leaves things at `retry`, a code no
          // contract has yet among them, may mean that the attempt the
          // digits were typed for is lost, and they go with it: none is
          // left to be sent against the next one.
          if (answers(fired) && state == 'retry' && !early) {
            expect(ui.code, isEmpty, reason: '${event.answer?.error}');
          }
        } else if (event is BeginPressed) {
          // Starting again is a new attempt; reopening the page of one
          // under way is not.
          final again = fired.effects.isNotEmpty && !wasEntry;
          expect(ui.code, again ? isEmpty : fired.before.code);
        } else if (event is! AccountStarted) {
          expect(ui.code, fired.before.code, reason: '$event');
        }
      };
      run.steps();
      run.quiesce();
      expect(run.sim.refused, isEmpty);
    }, testCases: cases);

    property('a status check follows every cancel, unless told to wait', (tc) {
      final run = Run(tc, restarts: false);
      final limit = Limit();
      // Whether the latest cancel was followed by a check.
      var checked = true;
      run.sim.observer = (fired) {
        final limited = limit.limited;
        limit.see(fired);
        if (!acknowledges(fired)) return;
        checked = !limited;
        expect(
          fired.effects.map(opOf),
          limited ? isEmpty : ['register_status'],
        );
        expect(fired.after.cancel, isNull);
        expect(
          fired.after.outstanding?.kind,
          limited ? isNull : RequestKind.status,
        );
      };
      run.steps();
      run.quiesce();
      expect(run.sim.ui.cancel, isNull);
      expect(run.sim.ui.outstanding, isNull);
      final ops = [for (final s in run.sim.sent) s.command.op];
      final cancel = ops.lastIndexOf('register_cancel');
      if (cancel >= 0 && checked) {
        expect(ops.sublist(cancel), contains('register_status'));
      }
    }, testCases: cases);

    property('once told to wait, nothing is sent that was not pressed', (tc) {
      final run = Run(tc);
      final limit = Limit();
      run.sim.observer = (fired) {
        final event = fired.event;
        final limited = limit.limited;
        limit.see(fired);
        final sends = fired.effects.map(opOf).where(requests.contains);
        // The answer that says to wait is answered with nothing at all.
        if (answers(fired) &&
            event is AccountArrived &&
            event.answer?.error == 'rate_limited') {
          expect(fired.effects, isEmpty);
        }
        // Nor does anything go of its own accord, after a cancel or
        // otherwise, until the service has answered a request.
        if (limited || limit.limited) {
          expect(
            sends.isEmpty ||
                event is BeginPressed ||
                event is CheckPressed ||
                event is SubmitPressed,
            isTrue,
            reason: '$event sent $sends',
          );
        }
      };
      run.steps();
      run.quiesce();
    }, testCases: cases);

    property('startup checks once with an account and never without', (tc) {
      final run = Run(tc, restarts: false);
      // What the screen sends of its own accord: at startup, and after
      // a cancel.
      final unasked = <String>[];
      run.sim.observer = (fired) {
        if (fired.event is AccountArrived && !acknowledges(fired)) {
          unasked.addAll(fired.effects.map(opOf).nonNulls);
        }
      };
      // The first snapshot may be late, and the person early.
      run.steps();
      run.quiesce();
      expect(unasked, run.sim.configured ? ['register_status'] : isEmpty);
      if (!run.sim.configured) {
        expect(run.sim.sent, isEmpty);
        expect(AccountView(run.sim.ui).enabled, isEmpty);
      }
    }, testCases: cases);

    property('the screen ends up showing what the core knows', (tc) {
      final run = Run(tc);
      run.steps();
      run.quiesce();
      final core = run.sim.client.view;
      final shown = run.sim.ui.account;
      expect(shown?.toJson(), core?.toJson());
      if (core == null) return;
      final view = AccountView(run.sim.ui);
      expect(view.badge, core.state != 'registered');
      if (!contractStates.contains(core.state)) {
        // A state from the future: say so, and offer another look and
        // nothing that supposes what the state means.
        expect(view.title, 'Update Lalia to continue');
        expect(view.offered, contains(AccountAction.check));
        expect(
          view.offered.intersection({
            AccountAction.begin,
            AccountAction.code,
            AccountAction.submit,
          }),
          isEmpty,
        );
      }
    }, testCases: cases);

    property('every failure is told in words, with a way out', (tc) {
      final code = tc.draw(booleans(p: 0.8))
          ? pick(tc, contractErrors)
          : tc.draw(booleans())
          ? pick(tc, futureErrors)
          : page(ticket(1));
      final state = tc.draw(booleans(p: 0.8))
          ? pick(tc, contractStates)
          : pick(tc, futureStates);
      final ui = AccountUi()
        ..account = Account(origin: origin, endpoint: endpoint, state: state)
        ..error = Problem(
          code,
          kind: pick(tc, [null, ...RequestKind.values]),
          retryAfter: pick(tc, const [null, 0, 90]),
        );
      final view = AccountView(ui);
      final words = view.error!;
      if (code.isNotEmpty) expect(words, isNot(contains(code)));
      expect(words, isNot(contains('_')));
      expect(words.trim(), endsWith('.'));
      // The way out is on screen and enabled, or is someone to ask.
      final (_, effects) = accountStep(
        ui,
        presses[view.primary] ?? const CheckPressed(),
      );
      expect(
        view.primary == AccountAction.code ||
            effects.any((e) => e is AccountSend) ||
            words.contains('operator'),
        isTrue,
      );
      if (!contractErrors.contains(code)) {
        expect(words, 'Registration did not work. Check again.');
        expect(view.primary, AccountAction.check);
      }
      if (words.contains('operator')) {
        expect(view.primary, AccountAction.check);
      }
    }, testCases: cases);
  });

  group('the way out of', () {
    AccountUi at(String state) =>
        AccountUi()
          ..account = Account(origin: origin, endpoint: endpoint, state: state);

    AccountView after(String state, String code, [RequestKind? kind]) =>
        AccountView(at(state)..error = Problem(code, kind: kind));

    test('each failure is the one the contract names', () {
      // The state is the one the contract says the failure leaves.
      const begin = AccountAction.begin;
      const check = AccountAction.check;
      const code = AccountAction.code;
      final expected = {
        'invalid seq': ('unknown', check),
        'registration_busy': ('unknown', AccountAction.cancel),
        'registration_cancelled': ('pending', check),
        'invalid_code_format': ('code_required', code),
        'invalid_code': ('code_required', code),
        'code_exhausted': ('retry', begin),
        'code_unavailable': ('retry', check),
        'unknown_attempt': ('retry', begin),
        'attempt_taken': ('retry', begin),
        'attempt_in_progress': ('retry', begin),
        'overloaded': ('unregistered', check),
        'server_error': ('pending', check),
        'transport_error': ('registered', check),
        'clock_error': ('unregistered', check),
        'clock_skew': ('unregistered', check),
        'client_error': ('unknown', check),
        'attempt_storage_error': ('unknown', check),
        'account_storage_error': ('unknown', check),
        'link_refused': ('pending', begin),
        'link_failed': ('pending', begin),
        'simulation_refused': ('retry', check),
      };
      for (final MapEntry(key: error, value: (state, action))
          in expected.entries) {
        final view = after(state, error);
        expect(view.primary, action, reason: error);
        expect(view.enabled, contains(action), reason: error);
      }
      // These are for the operator; the state's own actions remain.
      for (final (error, state) in [
        ('account_disabled', 'unregistered'),
        ('wrong_origin', 'unregistered'),
        ('invalid_request', 'pending'),
        ('invalid_proof', 'code_required'),
        ('invalid_response', 'unknown'),
        ('registration_unconfigured', 'unknown'),
      ]) {
        final view = after(state, error);
        expect(view.error, contains('Contact the operator'), reason: error);
        expect(view.primary, check, reason: error);
        expect(view.enabled, contains(view.primary), reason: error);
      }
      expect({
        ...expected.keys,
        'account_disabled',
        'wrong_origin',
        'invalid_request',
        'invalid_proof',
        'invalid_response',
        'registration_unconfigured',
        'rate_limited',
      }, containsAll(contractErrors));
    });

    test('a rate limit is the request that was limited, once more', () {
      expect(
        after('unregistered', 'rate_limited', RequestKind.begin).primary,
        AccountAction.begin,
      );
      expect(
        after('pending', 'rate_limited', RequestKind.status).primary,
        AccountAction.check,
      );
      expect(
        after('code_required', 'rate_limited', RequestKind.finish).primary,
        AccountAction.code,
      );
      // Not one the state no longer offers.
      expect(
        after('registered', 'rate_limited', RequestKind.begin).primary,
        AccountAction.check,
      );
    });
  });

  group('the page to open', () {
    final t = ticket(7);

    test('is the contract\'s, in either form', () {
      expect('${registrationPage(origin, page(t))}', page(t));
      expect(
        '${registrationPage(origin, page(t, legacy: true))}',
        page(t, legacy: true),
      );
    });

    test('is nothing else', () {
      for (final url in hostilePages(t)) {
        expect(registrationPage(origin, url), isNull, reason: url);
      }
      // Nor anything at an origin that is not a plain HTTPS one.
      for (final bad in [
        'http://auth.example.org',
        'https://auth.example.org/',
        'https://user@auth.example.org',
        'https://auth.example.org/path',
        'https://auth.example.org?x',
        'https://auth.example.org#x',
        'https://AUTH.example.org',
        'HTTPS://auth.example.org',
        'https://auth.example.org:443',
        'https://',
        'https://:444',
        'https://[',
        'https',
        '',
      ]) {
        expect(
          registrationPage(bad, '$bad/register/open#ticket=$t'),
          isNull,
          reason: bad,
        );
      }
      // One with a port of its own is an origin like any other.
      const ported = 'https://auth.example.org:8443';
      expect(
        '${registrationPage(ported, '$ported/register/open#ticket=$t')}',
        '$ported/register/open#ticket=$t',
      );
      expect(registrationPage(ported, page(t)), isNull);
      expect(
        registrationPage(origin, '$ported/register/open#ticket=$t'),
        isNull,
      );
    });

    property('is told apart without a throw, whatever the two hold', (tc) {
      const parts = [
        'https://',
        'http://',
        'HTTPS://',
        '//',
        '/',
        ':',
        '@',
        '?',
        '#',
        '%',
        '[',
        ']',
        ' ',
        '\n',
        '\\',
        '.',
        'auth.example.org',
        'xn--',
        'é',
        '\ud800',
        ':443',
        ':8443',
        '/register/open',
        '#ticket=',
        '?ticket=',
        'ticket=',
        '%66',
        'FE',
        '',
      ];
      String text() => tc.draw(booleans(p: 0.3))
          ? origin
          : tc.draw(lists(sampled(parts), maxSize: 6)).join();
      final site = text();
      final t = tc.draw(booleans(p: 0.8)) ? ticket(3) : text();
      final url = tc.draw(booleans())
          ? '$site/register/open${pick(tc, const ['#', '?'])}ticket=$t'
          : '${text()}${text()}$t${text()}';
      final opened = registrationPage(site, url);
      final exact = RegExp(
        '^https://[^/?#@\\\\\\s]+/register/open[#?]ticket=[0-9a-f]{64}\$',
      );
      if (opened != null) {
        expect('$opened', url);
        expect(exact.hasMatch(url), isTrue, reason: url);
        expect(url.startsWith('$site/register/open'), isTrue);
        expect(opened.host, isNotEmpty);
        expect(opened.userInfo, isEmpty);
        expect(opened.pathSegments, ['register', 'open']);
        expect(opened.hasQuery != opened.hasFragment, isTrue);
      }
    }, testCases: cases);
  });

  group('registering:', () {
    AccountSim started() => AccountSim()
      ..settle()
      ..answer(const Failed('unknown_attempt'));

    test('begin, confirm in the browser, enter the code', () {
      final sim = AccountSim()..settle();
      // Startup asks where things stand, once.
      expect(sim.sent.map((s) => s.command.op), ['register_status']);
      expect(sim.view.busy, 'Checking…');
      sim.answer(const Failed('unknown_attempt'));
      expect(sim.state, 'unregistered');
      expect(sim.view.error, isNull);
      expect(sim.view.primary, AccountAction.begin);
      expect(sim.view.badge, isTrue);

      sim.press(const BeginPressed());
      expect(sim.view.enabled, {AccountAction.cancel});
      final url = page(ticket(1));
      sim.answer(Reached('pending', browserUrl: url));
      expect(sim.opened.map((o) => '${o.page}'), [url]);
      expect(sim.view.body, 'Opening your browser…');
      sim.fire(BrowserOpened(sim.opened.single.seq));
      expect(sim.view.body, contains('before you confirm'));
      expect(sim.view.facts, contains('This device: $endpoint'));
      expect(sim.view.primary, AccountAction.code);

      // The code may go in while the app still says pending.
      sim.fire(const CodeChanged('00123456'));
      sim.press(const SubmitPressed());
      expect(sim.working?.code, '00123456');
      sim.answer(const Reached('registered', accountId: 'A-9_'));
      expect(sim.state, 'registered');
      expect(sim.view.facts, contains('Account: A-9_'));
      expect(sim.view.badge, isFalse);
      expect(sim.ui.code, isEmpty);
      expect(sim.view.offered, {AccountAction.check});
      expect(sim.opened, hasLength(1));
    });

    test('a lost page: reopen it', () {
      final sim = started()..press(const BeginPressed());
      sim.answer(Reached('pending', browserUrl: page(ticket(1))));
      sim.fire(BrowserOpened(sim.opened.single.seq));
      // After a restart the page is gone, and the attempt is not.
      sim.restart();
      sim.settle();
      sim.answer(const Reached('pending'));
      expect(sim.view.body, contains('reopen the page'));
      expect(sim.view.enabled, contains(AccountAction.begin));
      expect(sim.view.label(AccountAction.begin), 'Reopen in browser');
      sim.press(const BeginPressed());
      sim.answer(Reached('pending', browserUrl: page(ticket(2))));
      expect(sim.opened.map((o) => '${o.page}').last, page(ticket(2)));
    });

    test('a browser that will not open: say so, begin again', () {
      final sim = started()..press(const BeginPressed());
      sim.answer(Reached('pending', browserUrl: page(ticket(1))));
      sim.fire(BrowserFailed(sim.opened.single.seq));
      expect(sim.view.error, contains('could not open your browser'));
      expect(sim.view.error, isNot(contains(ticket(1))));
      expect(sim.view.primary, AccountAction.begin);
      expect(sim.ui.link, isNull);
    });

    test('a browser that fails late leaves newer guidance alone', () {
      final sim = started()..press(const BeginPressed());
      sim.answer(Reached('pending', browserUrl: page(ticket(1))));
      final opening = sim.opened.single.seq;
      // The browser has not said how it went when a check is refused.
      sim.press(const CheckPressed());
      sim.answer(const Failed('rate_limited', retryAfter: 150));
      const limited = 'Too many requests. Try again in about 3 minutes.';
      expect(sim.view.error, limited);
      sim.fire(BrowserFailed(opening));
      expect(sim.view.error, limited);
      expect(sim.view.primary, AccountAction.check);
      // That no page is open is still known, and reopening offered.
      expect(sim.ui.link, isNull);
      expect(sim.view.body, contains('reopen the page'));
      expect(sim.view.enabled, contains(AccountAction.begin));

      // Nor does a page nobody asked for replace it.
      sim.toUi.add((
        account: sim.client.view,
        seq: null,
        answer: AccountAnswer(browserUrl: page(ticket(2))),
      ));
      sim.settle();
      expect(sim.view.error, limited);
      expect(sim.opened, hasLength(1));

      // With nothing newer to say, each is told.
      sim.fire(const DismissPressed());
      sim.press(const BeginPressed());
      sim.answer(Reached('pending', browserUrl: page(ticket(1))));
      sim.fire(BrowserFailed(opening));
      expect(sim.view.error, isNull);
      sim.fire(BrowserFailed(sim.opened.last.seq));
      expect(sim.view.error, contains('could not open your browser'));
    });

    property('late word from the browser leaves a newer failure alone', (tc) {
      final sim = started()..press(const BeginPressed());
      sim.answer(Reached('pending', browserUrl: page(ticket(1))));
      final opening = sim.opened.single.seq;
      if (tc.draw(booleans())) {
        sim.fire(pick(tc, [BrowserOpened(opening), BrowserSimulated(opening)]));
      }
      // A later request fails, whichever it is and however.
      sim.fire(const CodeChanged('01234567'));
      sim.press(
        pick(tc, const [BeginPressed(), CheckPressed(), SubmitPressed()]),
      );
      final error = pick(tc, [...contractErrors, ...futureErrors]);
      sim.answer(Failed(error, retryAfter: pick(tc, const [null, 0, 150])));
      final told = sim.ui.error;
      final words = sim.view.error;
      expect(told?.code, error);
      final dismissed = tc.draw(booleans(p: 0.2));
      if (dismissed) sim.fire(const DismissPressed());
      final linked = sim.ui.link != null;
      final news = pick(tc, [
        BrowserFailed(opening),
        BrowserFailed(opening),
        BrowserFailed(tc.draw(integers(min: 0, max: 6))),
        BrowserOpened(opening),
        BrowserSimulated(opening),
      ]);
      sim.fire(news);
      if (!dismissed) {
        expect(sim.ui.error, same(told), reason: '$news after $error');
        expect(sim.view.error, words);
      } else if (news is BrowserFailed && news.seq == opening && linked) {
        // With nothing newer showing, the person is told.
        expect(sim.ui.error?.code, 'link_failed');
      } else {
        expect(sim.ui.error, isNull);
      }
    }, testCases: cases);

    test('a page that is not the service\'s is refused', () {
      final sim = started()..press(const BeginPressed());
      sim.answer(
        Reached(
          'pending',
          browserUrl: 'https://evil.example/register/open#ticket=${ticket(1)}',
        ),
      );
      expect(sim.opened, isEmpty);
      expect(sim.view.error, contains('will not open'));
      expect(sim.view.primary, AccountAction.begin);
    });

    test('a wrong code: say so, keep it, try again', () {
      final sim = started()..press(const BeginPressed());
      sim.answer(Reached('pending', browserUrl: page(ticket(1))));
      sim.press(const CheckPressed());
      sim.answer(const Reached('code_required'));
      expect(sim.view.title, 'Enter the code');
      sim.fire(const CodeChanged('1111'));
      expect(sim.view.enabled, isNot(contains(AccountAction.submit)));
      sim.fire(const CodeChanged('11111111'));
      sim.press(const SubmitPressed());
      sim.answer(const Failed('invalid_code'));
      expect(sim.state, 'code_required');
      expect(sim.view.error, contains('not right'));
      expect(sim.view.primary, AccountAction.code);
      expect(sim.ui.code, '11111111');
      // The failure stays while they look again, and goes on success.
      sim.unprompted();
      sim.settle();
      sim.fire(const CodeChanged('01234567'));
      expect(sim.view.error, contains('not right'));
      sim.press(const SubmitPressed());
      expect(sim.view.error, contains('not right'));
      sim.answer(const Reached('registered', accountId: 'A-9_'));
      expect(sim.view.error, isNull);
      expect(sim.state, 'registered');
    });

    test('reopening the page keeps the code being typed', () {
      final sim = started()..press(const BeginPressed());
      sim.answer(Reached('pending', browserUrl: page(ticket(1))));
      sim.press(const CheckPressed());
      sim.answer(const Reached('code_required'));
      expect(sim.view.label(AccountAction.begin), 'Reopen in browser');
      sim.fire(const CodeChanged('0123'));
      sim.press(const BeginPressed());
      // Typing goes on while the request is under way.
      sim.fire(const CodeChanged('012345'));
      expect(sim.ui.code, '012345');
      // The service gives the same page, and the code is still good.
      sim.answer(Reached('pending', browserUrl: page(ticket(1))));
      expect(sim.state, 'pending');
      expect(sim.ui.code, '012345');
      expect(sim.opened.map((o) => '${o.page}'), [
        page(ticket(1)),
        page(ticket(1)),
      ]);
      sim.fire(const CodeChanged('01234567'));
      sim.press(const SubmitPressed());
      sim.answer(const Reached('registered', accountId: 'A-9_'));
      expect(sim.state, 'registered');
    });

    test('a code sent too early is kept, and a check picks it up', () {
      final sim = started()..press(const BeginPressed());
      sim.answer(Reached('pending', browserUrl: page(ticket(1))));
      sim.fire(const CodeChanged('01234567'));
      sim.press(const SubmitPressed());
      sim.answer(const Failed('code_unavailable'));
      expect(sim.state, 'retry');
      expect(
        sim.view.error,
        'No code is available yet, or the previous one is no longer valid. '
        'Check registration again.',
      );
      expect(sim.view.primary, AccountAction.check);
      expect(sim.view.enabled, contains(AccountAction.begin));
      expect(sim.view.label(AccountAction.begin), 'Start again');
      expect(sim.view.offered, isNot(contains(AccountAction.code)));
      expect(sim.ui.code, '01234567');
      // The attempt was only waiting for the browser.
      sim.press(const CheckPressed());
      sim.answer(const Reached('code_required'));
      expect(sim.view.error, isNull);
      expect(sim.view.code, '01234567');
      expect(sim.view.enabled, contains(AccountAction.submit));
    });

    test('digits typed for an attempt that is lost go with it', () {
      AccountSim early() {
        final sim = started()..press(const BeginPressed());
        sim.answer(Reached('pending', browserUrl: page(ticket(1))));
        sim.fire(const CodeChanged('01234567'));
        sim.press(const SubmitPressed());
        sim.answer(const Failed('code_unavailable'));
        expect(sim.state, 'retry');
        expect(sim.ui.code, '01234567');
        return sim;
      }

      // The attempt runs out, and a check finds out.
      var sim = early()..press(const CheckPressed());
      sim.answer(const Failed('unknown_attempt'));
      expect(sim.state, 'retry');
      expect(sim.ui.code, isEmpty);
      sim.press(const BeginPressed());
      sim.answer(Reached('pending', browserUrl: page(ticket(2))));
      expect(sim.state, 'pending');
      expect(sim.view.code, isEmpty);
      expect(sim.view.enabled, isNot(contains(AccountAction.submit)));
      sim.press(const SubmitPressed());
      expect(sim.sent.last.command.op, 'register_begin');

      // Starting again without a check is a new attempt as well.
      sim = early()..press(const BeginPressed());
      expect(sim.ui.code, isEmpty);
      sim.answer(Reached('pending', browserUrl: page(ticket(2))));
      expect(sim.view.code, isEmpty);

      // A check that did not get through loses nothing, whether the
      // network blinked or the service said to wait.
      for (final blink in passing.difference({'registration_busy'})) {
        sim = early()..press(const CheckPressed());
        sim.answer(Failed(blink));
        expect(sim.state, 'retry');
        expect(sim.ui.code, '01234567', reason: blink);
      }
      sim.press(const CheckPressed());
      sim.answer(const Reached('code_required'));
      expect(sim.view.enabled, contains(AccountAction.submit));
      // One that failed in a way that says nothing of the attempt, or
      // in a way this version has not heard of, does.
      for (final other in [
        'attempt_storage_error',
        'invalid_response',
        'client_error',
        ...futureErrors,
      ]) {
        sim = early()..press(const CheckPressed());
        sim.answer(Failed(other));
        expect(sim.state, 'retry');
        expect(sim.ui.code, isEmpty, reason: other);
      }

      // So is a check that the service answers with `retry`.
      sim = early()..press(const CheckPressed());
      sim.answer(const Reached('retry'));
      expect(sim.ui.code, isEmpty);

      // A snapshot about something else loses nothing.
      sim = early()
        ..unprompted()
        ..settle();
      expect(sim.ui.code, '01234567');
    });

    test('digits typed for one device are not kept for another', () {
      Account as(String endpoint, [String service = origin]) =>
          Account(origin: service, endpoint: endpoint, state: 'code_required');
      var (ui, _) = accountStep(AccountUi(), AccountArrived(as(endpoint)));
      (ui, _) = accountStep(ui, const CodeChanged('01234567'));
      // The same device, said again.
      (ui, _) = accountStep(ui, AccountArrived(as(endpoint)));
      expect(ui.code, '01234567');
      final (other, _) = accountStep(ui, AccountArrived(as('cd' * 32)));
      expect(other.code, isEmpty);
      final (moved, _) = accountStep(
        ui,
        AccountArrived(as(endpoint, 'https://other.example.org')),
      );
      expect(moved.code, isEmpty);
    });

    test('a simulated browser is said to be one', () {
      final sim = started()..press(const BeginPressed());
      sim.answer(Reached('pending', browserUrl: page(ticket(1))));
      sim.fire(BrowserSimulated(sim.opened.single.seq));
      expect(sim.view.simulated, isTrue);
      expect(sim.view.body, contains('no browser was opened'));
      expect(sim.view.error, isNull);
    });

    test('too many wrong codes: start again', () {
      final sim = started()..press(const BeginPressed());
      sim.answer(Reached('pending', browserUrl: page(ticket(1))));
      sim.fire(const CodeChanged('11111111'));
      sim.press(const SubmitPressed());
      sim.answer(const Failed('code_exhausted'));
      expect(sim.state, 'retry');
      expect(sim.ui.code, isEmpty);
      expect(sim.view.primary, AccountAction.begin);
      expect(sim.view.offered, isNot(contains(AccountAction.code)));
    });

    test('rate limited: say for how long, start no clock', () {
      final sim = started()..press(const BeginPressed());
      sim.answer(const Failed('rate_limited', retryAfter: 150));
      expect(sim.state, 'unregistered');
      expect(
        sim.view.error,
        'Too many requests. Try again in about 3 minutes.',
      );
      // The service decides; the button is there at once.
      expect(sim.effects, isEmpty);
      expect(sim.view.enabled, contains(AccountAction.begin));
      expect(sim.view.primary, AccountAction.begin);
      sim.fire(const DismissPressed());
      expect(sim.view.error, isNull);

      sim.press(const BeginPressed());
      sim.answer(const Failed('rate_limited'));
      expect(sim.view.error, 'Too many requests. Try again later.');
      sim.press(const BeginPressed());
      sim.answer(const Failed('rate_limited', retryAfter: 45));
      expect(sim.view.error, contains('about a minute'));
    });

    test('rate limited as a cancel crosses: no check until pressed', () {
      final sim = started()..press(const CheckPressed());
      // The answer is on its way when the person cancels.
      sim.complete(const Failed('rate_limited', retryAfter: 150));
      sim.fire(const CancelPressed());
      sim.settle();
      expect(sim.sent.last.command.op, 'register_cancel');
      expect(sim.working, isNull);
      expect(sim.ui.outstanding, isNull);
      expect(sim.ui.cancel, isNull);
      expect(sim.view.busy, isNull);
      expect(
        sim.view.error,
        'Too many requests. Try again in about 3 minutes.',
      );
      expect(sim.view.primary, AccountAction.check);
      expect(sim.view.enabled, contains(AccountAction.check));
      // Nor after a later cancel, dismissed or not, while the service
      // has answered nothing else.
      sim.fire(const DismissPressed());
      sim.press(const BeginPressed());
      sim.press(const CancelPressed());
      expect(sim.sent.last.command.op, 'register_cancel');
      expect(sim.ui.outstanding, isNull);
      // The person checks, the service answers, and a cancel is once
      // more followed by a look at where things stand.
      sim.press(const CheckPressed());
      expect(sim.working?.op, RegisterOp.status);
      sim.answer(const Reached('unregistered'));
      sim.press(const BeginPressed());
      sim.press(const CancelPressed());
      expect(sim.sent.last.command.op, 'register_status');
    });

    test('a disabled account: not registered, ask the operator', () {
      final sim = AccountSim(cached: 'A-9_')..settle();
      sim.answer(const Failed('account_disabled'));
      expect(sim.state, 'unregistered');
      expect(sim.view.error, contains('Contact the operator'));
      // Registering again is there, and is not what is put forward.
      expect(sim.view.primary, AccountAction.check);
      expect(sim.view.badge, isTrue);
      expect(sim.client.remembered, isNull);
      // Nothing is hidden: they may still try.
      expect(sim.view.enabled, contains(AccountAction.begin));
    });

    test('a cached start offline: shown as last known, and checked', () {
      final sim = AccountSim(cached: 'A-9_');
      sim.deliver();
      expect(sim.state, 'registered');
      expect(sim.view.body, contains('when Lalia last ran'));
      expect(sim.view.facts, contains('Account (last known): A-9_'));
      expect(sim.view.badge, isFalse);
      expect(sim.sent.map((s) => s.command.op), ['register_status']);
      sim.answer(const Failed('transport_error'));
      expect(sim.state, 'registered');
      expect(sim.ui.account?.cached, isTrue);
      expect(sim.view.error, contains('could not reach'));
      expect(sim.view.primary, AccountAction.check);
      // No retry of its own.
      expect(sim.sent, hasLength(1));
      sim.press(const CheckPressed());
      sim.answer(const Reached('registered', accountId: 'A-9_'));
      expect(sim.ui.account?.cached, isFalse);
      expect(sim.view.error, isNull);
      expect(sim.view.body, contains('knows this device'));
    });

    test('a registration removed elsewhere: found at startup', () {
      final sim = AccountSim(cached: 'A-9_')..settle();
      sim.answer(const Failed('unknown_attempt'));
      expect(sim.state, 'unregistered');
      expect(sim.view.error, isNull);
    });

    test('cancel during finish: check what became of it', () {
      final sim = started()..press(const BeginPressed());
      sim.answer(Reached('pending', browserUrl: page(ticket(1))));
      sim.fire(const CodeChanged('01234567'));
      sim.press(const SubmitPressed());
      expect(sim.view.busy, 'Sending the code…');
      sim.fire(const CancelPressed());
      expect(sim.view.busy, 'Cancelling…');
      sim.settle();
      // The finish answered that it was cancelled, the cancel that it
      // was done, and a status check went out; no failure is shown.
      expect(sim.errors.last, 'registration_cancelled');
      expect(sim.sent.map((s) => s.command.op).toList().sublist(2), [
        'register_finish',
        'register_cancel',
        'register_status',
      ]);
      expect(sim.view.error, isNull);
      expect(sim.view.busy, 'Checking…');
      // The service had finished all the same.
      sim.answer(const Reached('registered', accountId: 'A-9_'));
      expect(sim.state, 'registered');
    });

    test('a cancel that crosses the answer still checks', () {
      final sim = started()..press(const BeginPressed());
      sim.complete(Reached('pending', browserUrl: page(ticket(1))));
      sim.fire(const CancelPressed());
      sim.settle();
      expect(sim.opened, hasLength(1));
      expect(sim.errors, isNot(contains('registration_cancelled')));
      expect(sim.sent.last.command.op, 'register_status');
      expect(sim.ui.outstanding?.kind, RequestKind.status);
    });

    test('what a simulation refuses is told as the simulation\'s', () {
      final retry = AccountUi()
        ..account = Account(origin: origin, endpoint: endpoint, state: 'retry');
      final (asked, effects) = accountStep(
        retry,
        const SimulatePressed(Command.accountConfirm()),
      );
      final send = effects.whereType<AccountSend>().single;
      expect(effects, hasLength(1));
      expect(send.command.op, 'account_confirm');
      // It is no request: nothing is under way, and all can be pressed.
      expect(asked.outstanding, isNull);
      expect(AccountView(asked).busy, isNull);
      AccountUi answered(int? seq, String? error) => accountStep(
        asked,
        AccountArrived(
          retry.account,
          seq: seq,
          answer: error == null ? null : AccountAnswer(error: error),
        ),
      ).$1;

      final refused = AccountView(answered(send.seq, 'invalid_request'));
      expect(
        refused.error,
        'The simulation could not do that as things stand. Check again.',
      );
      expect(refused.primary, AccountAction.check);
      // Done, it says nothing; nor does a refusal that is not its own.
      expect(answered(send.seq, null).error, isNull);
      expect(answered(send.seq, null).simulating, isNull);
      expect(answered(send.seq + 1, 'invalid_request').error, isNull);
      expect(answered(null, 'invalid_request').error, isNull);
      // Without an account there is nothing to simulate.
      final (none, nothing) = accountStep(
        AccountUi(),
        const SimulatePressed(Command.accountConfirm()),
      );
      expect(nothing, isEmpty);
      expect(json(none), json(AccountUi()));
    });

    test('a state from a later core: update, and only check again', () {
      final sim = started()..press(const CheckPressed());
      sim.answer(const Reached('suspended'));
      expect(sim.view.title, 'Update Lalia to continue');
      expect(sim.view.offered, {AccountAction.check});
      sim.press(const CheckPressed());
      sim.answer(const Failed('quota_exceeded'));
      expect(sim.view.error, 'Registration did not work. Check again.');
      expect(sim.view.primary, AccountAction.check);
    });

    test('without a registration service there is nothing to do', () {
      final sim = AccountSim(configured: false)..settle();
      expect(sim.sent, isEmpty);
      expect(sim.view.title, 'Registration is not available');
      expect(sim.view.offered, isEmpty);
      sim.press(const BeginPressed());
      expect(sim.sent, isEmpty);
    });
  });

  group('the simulator', () {
    Snapshot send(ReferenceMachine machine, Command command, [int seq = 1]) =>
        machine.handleLine(command.encode(seq));
    final url = '$simulatedOrigin/register/open#ticket=$simulatedTicket';

    test('registers as doc/sim-account.md has it', () {
      final machine = ReferenceMachine();
      expect(send(machine, const Command.snapshot()).toJson()['account'], {
        'origin': 'https://registry.invalid',
        'endpoint': 'ab' * 32,
        'state': 'unknown',
      });
      expect(
        send(machine, const Command.registerStatus()).account?.state,
        'unregistered',
      );
      final begun = send(machine, const Command.registerBegin(), 7);
      expect(begun.seq, 7);
      expect(begun.account?.state, 'pending');
      expect(begun.answer?.browserUrl, url);
      expect(url, endsWith('cd' * 32));
      expect(registrationPage(simulatedOrigin, url), isNotNull);
      // Only that answer has the page.
      expect(send(machine, const Command.snapshot()).answer, isNull);
      final confirmed = send(machine, const Command.accountConfirm());
      expect(confirmed.error, isNull);
      expect(confirmed.account?.state, 'code_required');
      expect(
        send(machine, const Command.registerStatus()).account?.state,
        'code_required',
      );

      final wrong = send(machine, Command.registerFinish('11111111'));
      expect(wrong.error, 'invalid_code');
      expect(wrong.errorKind, 'invalid_code');
      expect(wrong.answer?.error, 'invalid_code');
      expect(wrong.account?.state, 'code_required');
      expect(send(machine, const Command.snapshot()).answer, isNull);
      expect(
        send(machine, Command.registerFinish('1234')).error,
        'invalid_code_format',
      );
      final done = send(machine, Command.registerFinish(simulatedCode));
      expect(done.error, isNull);
      expect(done.account?.state, 'registered');
      expect(done.account?.accountId, 'sim-account');
      expect(done.account?.cached, isFalse);
      for (final again in [
        const Command.registerBegin(),
        const Command.registerStatus(),
        Command.registerFinish('11111111'),
        const Command.registerCancel(),
      ]) {
        final answer = send(machine, again);
        expect(answer.error, isNull);
        expect(answer.answer, isNull);
        expect(answer.account?.accountId, 'sim-account');
      }
      expect(
        send(machine, const Command.accountConfirm()).error,
        'invalid_request',
      );
    });

    test('a code before confirmation is refused and the attempt stays', () {
      final machine = ReferenceMachine();
      expect(
        send(machine, Command.registerFinish(simulatedCode)).error,
        'unknown_attempt',
      );
      expect(
        send(machine, const Command.accountConfirm()).answer?.error,
        'invalid_request',
      );
      send(machine, const Command.registerBegin());
      final early = send(machine, Command.registerFinish(simulatedCode));
      expect(early.error, 'code_unavailable');
      expect(early.account?.state, 'retry');
      expect(
        send(machine, const Command.registerStatus()).account?.state,
        'pending',
      );
      send(machine, const Command.accountConfirm());
      expect(
        send(machine, Command.registerFinish(simulatedCode)).account?.state,
        'registered',
      );
    });

    test('a failure asked for meets the next well-formed command, once', () {
      final machine = ReferenceMachine();
      expect(
        send(
          machine,
          Command.accountError('rate_limited', retryAfter: 30),
        ).error,
        isNull,
      );
      // Neither a malformed command nor a refused fault uses it up.
      expect(
        send(machine, Command.registerFinish('x')).error,
        'invalid_code_format',
      );
      expect(
        send(machine, Command.accountError('private data')).error,
        'invalid_request',
      );
      expect(
        send(
          machine,
          Command.accountError('transport_error', retryAfter: 1),
        ).answer?.error,
        'invalid_request',
      );
      expect(
        machine.handle({
          'op': 'account_error',
          'error_kind': 'rate_limited',
          'retry_after': null,
        }).error,
        'invalid_request',
      );
      expect(
        machine.handle({
          'op': 'account_error',
          'error_kind': 'rate_limited',
          'retry_after': 4294967296,
        }).error,
        'invalid_request',
      );
      final bad = machine.handle({'op': 'register_begin', 'seq': -1});
      expect(bad.seq, isNull);
      expect(bad.error, 'invalid seq');
      expect(bad.errorKind, 'invalid seq');
      expect(bad.answer?.error, 'invalid seq');
      // Nor does a cancel, which never reaches the service.
      final cancelled = send(machine, const Command.registerCancel(), 8);
      expect(cancelled.seq, 8);
      expect(cancelled.error, isNull);
      expect(cancelled.answer, isNull);
      final limited = send(machine, const Command.registerStatus(), 9);
      expect(limited.seq, 9);
      expect(limited.error, 'rate_limited');
      expect(limited.errorKind, 'rate_limited');
      expect(limited.answer?.error, 'rate_limited');
      expect(limited.answer?.retryAfter, 30);
      expect(limited.account?.state, 'unknown');
      expect(send(machine, const Command.registerStatus()).error, isNull);

      // A disabled account is no longer registered.
      send(machine, const Command.registerBegin());
      send(machine, const Command.accountConfirm());
      send(machine, Command.registerFinish(simulatedCode));
      send(machine, Command.accountError('account_disabled'));
      final disabled = send(machine, const Command.registerStatus());
      expect(disabled.error, 'account_disabled');
      expect(disabled.account?.state, 'unregistered');
      expect(disabled.account?.accountId, isNull);
      final after = send(machine, const Command.registerStatus());
      expect(after.error, isNull);
      expect(after.account?.state, 'unregistered');
    });

    // The service's own rules, stated apart from the code that keeps
    // them: one ticket for good, five guesses for each code, and a begin
    // or a confirmation that disturbs neither; with the guesses spent,
    // nothing but a new begin makes a confirmation count again.
    property('begin gives the same page and leaves a code its guesses', (tc) {
      final machine = ReferenceMachine();
      int? guesses;
      var registered = false, attempt = false, spent = false;
      final n = tc.draw(integers(min: 1, max: 60));
      for (var i = 0; i < n; i++) {
        switch (tc.draw(integers(min: 0, max: 6))) {
          case 0 || 1:
            final begun = send(machine, const Command.registerBegin());
            expect(begun.error, isNull);
            expect(begun.answer?.browserUrl, registered ? null : url);
            expect(begun.account?.state, registered ? 'registered' : 'pending');
            attempt = true;
            spent = false;
          case 2:
            final confirmed = send(machine, const Command.accountConfirm());
            expect(
              confirmed.error,
              attempt && !registered && !spent ? null : 'invalid_request',
            );
            if (confirmed.error == null) guesses ??= 5;
          case 3:
            final status = send(machine, const Command.registerStatus());
            expect(status.answer?.browserUrl, isNull);
            if (guesses != null) expect(status.account?.state, 'code_required');
          case 4:
            expect(send(machine, const Command.registerCancel()).error, isNull);
          case 5:
            final right = send(machine, Command.registerFinish(simulatedCode));
            if (registered || guesses != null) {
              expect(right.account?.state, 'registered');
              registered = true;
              guesses = null;
            } else {
              expect(
                right.error,
                attempt ? 'code_unavailable' : 'unknown_attempt',
              );
            }
          default:
            final wrong = send(machine, Command.registerFinish('76543210'));
            final left = guesses;
            if (registered) {
              expect(wrong.error, isNull);
            } else if (left == null) {
              expect(
                wrong.error,
                attempt ? 'code_unavailable' : 'unknown_attempt',
              );
            } else if (left > 1) {
              expect(wrong.error, 'invalid_code');
              expect(wrong.account?.state, 'code_required');
              guesses = left - 1;
            } else {
              expect(wrong.error, 'code_exhausted');
              expect(wrong.account?.state, 'retry');
              guesses = null;
              spent = true;
            }
        }
      }
    }, testCases: cases);
  });
}
