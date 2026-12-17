// The account screen in the window, driven the way a person drives it.

import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter/semantics.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_account.dart';
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/ui/account.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/account.dart';
import 'support/app.dart';
import 'support/hegel.dart';

/// The app on [core], with every page it hands the browser in [launched].
Future<Store> pump(
  WidgetTester tester,
  Core core, {
  List<Uri>? launched,
  bool opens = true,
  Size size = const Size(1280, 800),
}) async {
  tester.view.devicePixelRatio = 1;
  tester.view.physicalSize = size;
  addTearDown(tester.view.reset);
  final store = Store(
    core,
    clientId: 't',
    launch: (uri) async {
      launched?.add(uri);
      return opens;
    },
  );
  addTearDown(store.dispose);
  await tester.pumpWidget(LaliaApp(store: store));
  await tester.pump();
  return store;
}

/// The app with the startup check answered by [outcome], and the
/// account screen open.
Future<(Store, HeldCore)> opened(
  WidgetTester tester,
  Outcome outcome, {
  List<Uri>? launched,
  bool opens = true,
  String? cached,
}) async {
  final core = HeldCore(cached: cached);
  final store = await pump(tester, core, launched: launched, opens: opens);
  expect(core.ops, ['register_status']);
  core.complete(outcome);
  await tester.pump();
  await tester.tap(byId('account'));
  await settle(tester);
  expect(store.state.dialog, isA<AccountDialog>());
  return (store, core);
}

/// A frame for what changed and one for where the keyboard then goes.
Future<void> settle(WidgetTester tester) async {
  await tester.pump();
  await tester.pump();
}

Future<void> press(WidgetTester tester, String identifier) async {
  await tester.tap(byId(identifier));
  await settle(tester);
}

/// Opens the menu of failures the simulator can be asked for.
Future<void> fail(WidgetTester tester) async {
  await tester.ensureVisible(byId('sim:account-error'));
  await tester.pumpAndSettle();
  await tester.tap(byId('sim:account-error'));
  await tester.pumpAndSettle();
}

Finder codeField() =>
    find.descendant(of: byId('account-code'), matching: find.byType(TextField));

/// The account screen's names in the semantics tree.
Set<String> names(WidgetTester tester) => {
  for (final id in exposedIds(tester))
    if (id.startsWith('account-')) id,
};

/// Whether the button named [identifier] can be pressed.
bool enabled(WidgetTester tester, String identifier) => tester
    .widget<ButtonStyleButton>(
      find.descendant(
        of: byId(identifier),
        matching: find.bySubtype<ButtonStyleButton>(),
      ),
    )
    .enabled;

/// The name of whatever on the account screen has the keyboard.
String? focused() =>
    FocusManager.instance.primaryFocus?.debugLabel ??
    FocusManager.instance.primaryFocus?.parent?.debugLabel;

/// Every word in the widget tree and in the semantics tree, and all
/// the window's state.
String everything(WidgetTester tester, Store store) {
  final words = <String>[
    for (final w in tester.allWidgets)
      ...switch (w) {
        Text() => [w.data ?? '', w.textSpan?.toPlainText() ?? ''],
        RichText() => [w.text.toPlainText()],
        EditableText() => [w.controller.text],
        Tooltip() => [w.message ?? ''],
        Semantics() => [
          w.properties.label ?? '',
          w.properties.value ?? '',
          w.properties.hint ?? '',
          w.properties.tooltip ?? '',
        ],
        _ => const <String>[],
      },
    ...kept(store),
  ];
  void visit(SemanticsNode node) {
    words.addAll([node.label, node.value, node.hint, node.tooltip]);
    node.visitChildren((child) {
      visit(child);
      return true;
    });
  }

  for (final view in tester.binding.renderViews) {
    final root = view.owner?.semanticsOwner?.rootSemanticsNode;
    if (root != null) visit(root);
  }
  return words.join('\n');
}

/// All that [store] holds, as text: the window's state, the snapshot it
/// keeps, the account's state, and what each says of itself.
List<String> kept(Store store) => [
  jsonEncode(store.state.toJson()),
  jsonEncode(store.state.core.toJson()),
  jsonEncode(store.account.toJson()),
  '${store.state}',
  '${store.state.core}',
  '${store.state.core.account}',
  '${store.state.core.answer}',
  '${store.state.dialog}',
  '${store.state.lastError}',
  '${store.account}',
  '${store.account.account}',
  '${store.account.error?.toJson()}',
];

void main() {
  const none = Failed('unknown_attempt');

  property('nothing the store keeps holds the private page', (tc) async {
    final core = HeldCore();
    final launched = <String>[];
    var opens = true;
    final store = Store(
      core,
      clientId: 't',
      launch: (uri) async {
        launched.add('$uri');
        return opens;
      },
    );
    final tickets = <String>[];
    final good = <String>{};
    Outcome outcome() {
      final t = ticket(tickets.length + 1);
      tickets.add(t);
      switch (tc.draw(integers(min: 0, max: 5))) {
        case 0:
          return Reached(
            'pending',
            browserUrl: tc.draw(sampled(hostilePages(t))),
          );
        case 1:
          return Failed(
            tc.draw(sampled(const ['rate_limited', 'invalid_code'])),
          );
        case 2:
          return Reached(
            tc.draw(sampled(const ['code_required', 'retry', 'unregistered'])),
          );
        default:
          final url = page(t, legacy: tc.draw(booleans(p: 0.3)));
          good.add(url);
          return Reached('pending', browserUrl: url);
      }
    }

    final n = tc.draw(integers(min: 1, max: 40));
    for (var i = 0; i < n; i++) {
      opens = tc.draw(booleans(p: 0.8));
      if (core.working != null && tc.draw(booleans(p: 0.7))) {
        core.complete(outcome());
      } else {
        tc.draw(
          sampled(<void Function()>[
            () => store.register(const BeginPressed()),
            () => store.register(const BeginPressed()),
            () => store.register(const CheckPressed()),
            () => store.register(const CancelPressed()),
            () => store.register(const DismissPressed()),
            () => store.register(const CodeChanged('01234567')),
            () => store.register(const SubmitPressed()),
            () => store.dispatch(const OpenAccount()),
            () => store.dispatch(const Escape()),
            () => store.dispatch(const Inject(Command.snapshot())),
            () => store.dispatch(Inject(Command.online(true))),
          ]),
        )();
      }
      // The browser says how it went.
      await pumpEventQueue();
      final all = kept(store).join('\n').toLowerCase();
      for (final t in tickets) {
        expect(all, isNot(contains(t)));
      }
      expect(store.state.core.answer, isNull);
      expect(good.containsAll(launched), isTrue, reason: '$launched');
    }
    store.dispose();
    await core.close();
  }, testCases: 300);

  property('nothing done on the account screen is the chat\'s error', (
    tc,
  ) async {
    final store = Store(
      ReferenceCore(),
      clientId: 't',
      launch: (uri) async => throw StateError('nothing here opens a page'),
    );
    // What the chat says went wrong.
    List<Object?> chat() => [
      store.state.lastError,
      store.state.errorUnprompted,
    ];
    final account = <AccountEvent>[
      const BeginPressed(),
      const BeginPressed(),
      const CheckPressed(),
      const CancelPressed(),
      const DismissPressed(),
      const CodeChanged(simulatedCode),
      const CodeChanged('11111111'),
      const CodeChanged('11111111'),
      const SubmitPressed(),
      const SubmitPressed(),
      // The simulation's controls, where they have something to act on
      // and where they do not, and with what no simulator accepts.
      for (final command in [
        const Command.accountConfirm(),
        const Command.accountConfirm(),
        const Command.accountExpire(),
        const Command.accountRelease(),
        Command.accountError('transport_error'),
        Command.accountError('rate_limited', retryAfter: 150),
        Command.accountError('account_disabled'),
        Command.accountError('transport_error', retryAfter: 1),
        Command.accountError('no such failure'),
      ])
        SimulatePressed(command),
    ];
    final n = tc.draw(integers(min: 1, max: 60));
    for (var i = 0; i < n; i++) {
      if (tc.draw(booleans(p: 0.15))) {
        // The chat has failures of its own, which stay its own.
        tc.draw(
          sampled(<void Function()>[
            () => store.dispatch(
              Inject(Command.retry(chat: '#nowhere', id: 'x')),
            ),
            () => store.dispatch(const Inject(Command.snapshot())),
          ]),
        )();
        continue;
      }
      final before = chat();
      final kept = store.state.core.error;
      final event = tc.draw(sampled(account));
      store.register(event);
      expect(chat(), before, reason: '$event');
      // Nor does the snapshot the window keeps say that anything did.
      expect(store.state.core.error, anyOf(isNull, kept), reason: '$event');
      expect(store.state.core.errorKind, isNull, reason: '$event');
      await pumpEventQueue();
    }
    store.dispose();
  }, testCases: 300);

  test(
    'a page nobody asked for is opened by nobody and kept nowhere',
    () async {
      final core = HeldCore();
      final launched = <Uri>[];
      final store = Store(
        core,
        clientId: 't',
        launch: (uri) async {
          launched.add(uri);
          return true;
        },
      );
      core.complete(const Failed('unknown_attempt'));
      // Unasked, and as the answer to a command that was no begin.
      for (final seq in [null, 999, store.state.nextSeq]) {
        if (seq == store.state.nextSeq) {
          store.dispatch(const Inject(Command.snapshot()));
        }
        core.stray(AccountReply(seq, browserUrl: page(ticket(seq ?? 0))));
        await pumpEventQueue();
        expect(launched, isEmpty);
        expect(store.state.core.answer, isNull);
        expect(kept(store).join(), isNot(contains(ticket(seq ?? 0))));
        expect(store.account.error?.code, 'link_refused');
      }
      store.dispose();
      await core.close();
    },
  );

  testWidgets('a simulator\'s page is not sent to the browser', (tester) async {
    final launched = <Uri>[];
    final store = await pump(tester, ReferenceCore(), launched: launched);
    expect(store.state.core.simulated, isTrue);
    await press(tester, 'account');
    await press(tester, 'account-begin');
    expect(store.account.account?.state, 'pending');
    expect(launched, isEmpty);
    expect(find.textContaining('no browser was opened'), findsOneWidget);
    expect(byId('sim:account-confirm'), findsOneWidget);
    expect(byId('account-error'), findsNothing);
    expect(everything(tester, store), isNot(contains(simulatedTicket)));
    // Reopening opens nothing either.
    await press(tester, 'account-begin');
    expect(launched, isEmpty);
    expect(everything(tester, store), isNot(contains(simulatedTicket)));
  });

  testWidgets('without a registration service there is no way in', (
    tester,
  ) async {
    final store = await pump(tester, HeldCore(configured: false));
    expect(byId('account'), findsNothing);
    expect(store.account.account, isNull);
    store.dispatch(const OpenAccount());
    await tester.pump();
    expect(find.text('Registration is not available'), findsOneWidget);
    expect(names(tester), isEmpty);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pump();
    expect(store.state.dialog, isNull);
  });

  testWidgets('the sidebar marks an account that is not registered', (
    tester,
  ) async {
    final core = HeldCore();
    await pump(tester, core);
    expect(
      tester.getSemantics(byId('account')).label,
      'Account, not registered',
    );
    core.complete(const Reached('registered', accountId: 'A-9_'));
    await tester.pump();
    expect(tester.getSemantics(byId('account')).label, 'Account');
  });

  group('each state draws what can be done in it:', () {
    const all = {
      'account-code',
      'account-submit',
      'account-begin',
      'account-check',
    };
    final expected = <String, (String, Set<String>, String)>{
      'unknown': (
        'Registration not checked yet',
        {'account-check'},
        'account-check',
      ),
      'unregistered': (
        'This device is not registered',
        {'account-begin', 'account-check'},
        'account-begin',
      ),
      'pending': ('Confirm in your browser', all, 'account-code'),
      'code_required': ('Enter the code', all, 'account-code'),
      'retry': (
        'Registration needs another go',
        {'account-begin', 'account-check'},
        'account-begin',
      ),
      'registered': (
        'This device is registered',
        {'account-check'},
        'account-check',
      ),
      'suspended': (
        'Update Lalia to continue',
        {'account-check'},
        'account-check',
      ),
    };
    for (final MapEntry(key: state, value: (title, ids, focus))
        in expected.entries) {
      testWidgets(state, (tester) async {
        final (store, core) = await opened(
          tester,
          Reached(state, accountId: state == 'registered' ? 'A-9_' : null),
        );
        expect(textIn('dialog', title), findsOneWidget);
        expect(names(tester), ids);
        expect(focused(), focus);
        for (final id in ids.difference({'account-code'})) {
          // Submit waits for a whole code.
          expect(enabled(tester, id), id != 'account-submit', reason: id);
        }
        expect(textIn('dialog', 'This device: $endpoint'), findsOneWidget);
        expect(tester.takeException(), isNull);

        // While a request is under way it can be cancelled, and nothing
        // else can be asked.
        await press(tester, 'account-check');
        expect(core.working?.op, RegisterOp.status);
        expect(names(tester), {...ids, 'account-cancel'});
        for (final id in ids.difference({'account-code'})) {
          expect(enabled(tester, id), isFalse, reason: id);
        }
        expect(enabled(tester, 'account-cancel'), isTrue);
        expect(focused(), 'account-cancel');
        // And stays there: only a click is answered by giving the
        // keyboard back to the code, and not this.
        await tester.pump(Duration.zero);
        await tester.pump();
        expect(focused(), 'account-cancel');
        expect(textIn('dialog', 'Checking…'), findsOneWidget);
        expect(store.account.outstanding, isNotNull);
      });
    }
  });

  testWidgets('a browser request leaves a private, reachable fallback at 3×', (
    tester,
  ) async {
    tester.platformDispatcher.textScaleFactorTestValue = 3;
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    final core = HeldCore();
    final store = await pump(tester, core, size: const Size(320, 480));
    core.complete(none);
    await tester.pumpAndSettle();
    await tester.tap(find.byTooltip('Conversations'));
    await tester.pumpAndSettle();
    await tester.ensureVisible(byId('account'));
    await press(tester, 'account');
    expect(find.textContaining('confirmation page'), findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await settle(tester);
    core.complete(Reached('pending', browserUrl: page(ticket(1))));
    await tester.pumpAndSettle();
    expect(find.textContaining('If the page didn’t open'), findsOneWidget);
    expect(everything(tester, store), isNot(contains(ticket(1))));
    final reopen = byId('account-begin');
    await tester.ensureVisible(reopen);
    await tester.pumpAndSettle();
    expect(reopen.hitTestable(), findsOneWidget);
    expect(enabled(tester, 'account-begin'), isTrue);
    expect(tester.takeException(), isNull);
  });

  testWidgets('registering: begin, the browser, the code', (tester) async {
    final launched = <Uri>[];
    final (store, core) = await opened(tester, none, launched: launched);
    final url = page(ticket(1));
    // Enter presses what has the keyboard.
    expect(focused(), 'account-begin');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await settle(tester);
    expect(core.working?.op, RegisterOp.begin);
    core.complete(Reached('pending', browserUrl: url));
    await settle(tester);
    expect(launched.map((u) => '$u'), [url]);
    expect(find.textContaining('Check your browser.'), findsOneWidget);
    expect(find.textContaining('If the page didn’t open'), findsOneWidget);
    expect(everything(tester, store), isNot(contains(ticket(1))));
    expect(focused(), 'account-code');

    // What is not a digit does not go in, nor a ninth.
    await tester.enterText(codeField(), '00-12 34x5678');
    await tester.pump();
    expect(store.account.code, '00123456');
    expect(tester.widget<TextField>(codeField()).controller?.text, '00123456');
    expect(enabled(tester, 'account-submit'), isTrue);
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await settle(tester);
    expect(core.working?.code, '00123456');
    expect(textIn('dialog', 'Sending the code…'), findsOneWidget);
    core.complete(const Reached('registered', accountId: 'A-9_'));
    await settle(tester);
    expect(textIn('dialog', 'This device is registered'), findsOneWidget);
    expect(textIn('dialog', 'Account: A-9_'), findsOneWidget);
    expect(names(tester), {'account-check'});
    expect(core.ops, ['register_status', 'register_begin', 'register_finish']);
    // None of it was the chat's business.
    expect(store.state.lastError, isNull);
    expect(everything(tester, store), isNot(contains(ticket(1))));
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pump();
    expect(store.state.dialog, isNull);
    expect(tester.getSemantics(byId('account')).label, 'Account');
  });

  testWidgets('a lost page: start again opens a new one', (tester) async {
    final launched = <Uri>[];
    final (store, core) = await opened(
      tester,
      const Reached('pending'),
      launched: launched,
    );
    expect(find.textContaining('or reopen the page'), findsOneWidget);
    expect(textIn('account-begin', 'Reopen in browser'), findsOneWidget);
    await press(tester, 'account-begin');
    core.complete(
      Reached('pending', browserUrl: page(ticket(2), legacy: true)),
    );
    await settle(tester);
    expect(launched.map((u) => '$u'), [page(ticket(2), legacy: true)]);
    expect(everything(tester, store), isNot(contains(ticket(2))));
  });

  testWidgets('a browser that does not open, and a page that is not ours', (
    tester,
  ) async {
    final launched = <Uri>[];
    final (store, core) = await opened(
      tester,
      none,
      launched: launched,
      opens: false,
    );
    await press(tester, 'account-begin');
    core.complete(Reached('pending', browserUrl: page(ticket(1))));
    await settle(tester);
    expect(launched, hasLength(1));
    expect(
      textIn(
        'account-error',
        'Lalia could not open your browser. Try once more.',
      ),
      findsOneWidget,
    );
    // Not the dialog a link in a message gets, which shows the address.
    expect(store.state.dialog, isA<AccountDialog>());
    expect(everything(tester, store), isNot(contains(ticket(1))));
    expect(focused(), 'account-begin');

    await press(tester, 'account-begin');
    final hostile = 'https://evil.example/register/open#ticket=${ticket(2)}';
    core.complete(Reached('pending', browserUrl: hostile));
    await settle(tester);
    expect(launched, hasLength(1));
    expect(find.textContaining('will not open'), findsOneWidget);
    expect(everything(tester, store), isNot(contains(ticket(2))));
    expect(everything(tester, store), isNot(contains('evil.example')));
  });

  testWidgets('a wrong code: told, kept, dismissed, entered again', (
    tester,
  ) async {
    final (store, core) = await opened(tester, const Reached('code_required'));
    await tester.enterText(codeField(), '11111111');
    await tester.pump();
    await press(tester, 'account-submit');
    core.complete(const Failed('invalid_code'));
    await settle(tester);
    expect(find.textContaining('That code was not right'), findsOneWidget);
    expect(names(tester), containsAll(['account-error', 'account-dismiss']));
    expect(tester.widget<TextField>(codeField()).controller?.text, '11111111');
    expect(focused(), 'account-code');
    expect(store.state.lastError, isNull);
    // It stays through a look at where things stand that fails too.
    await press(tester, 'account-check');
    expect(find.textContaining('That code was not right'), findsOneWidget);
    core.complete(const Failed('registration_cancelled'));
    await settle(tester);
    expect(find.textContaining('The request was cancelled'), findsOneWidget);
    await press(tester, 'account-dismiss');
    expect(byId('account-error'), findsNothing);
    await tester.enterText(codeField(), '01234567');
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await settle(tester);
    core.complete(const Reached('registered', accountId: 'A-9_'));
    await settle(tester);
    expect(textIn('dialog', 'This device is registered'), findsOneWidget);
  });

  testWidgets('rate limited: how long, and the button at once', (tester) async {
    final (_, core) = await opened(tester, none);
    await press(tester, 'account-begin');
    core.complete(const Failed('rate_limited', retryAfter: 150));
    await settle(tester);
    expect(
      textIn(
        'account-error',
        'Too many requests. Try again in about 3 minutes.',
      ),
      findsOneWidget,
    );
    expect(enabled(tester, 'account-begin'), isTrue);
    expect(focused(), 'account-begin');
    await tester.pump(const Duration(minutes: 5));
    expect(core.ops, ['register_status', 'register_begin']);
    expect(find.textContaining('about 3 minutes'), findsOneWidget);
  });

  testWidgets('a disabled account: ask the operator', (tester) async {
    final (_, _) = await opened(
      tester,
      const Failed('account_disabled'),
      cached: 'A-9_',
    );
    expect(textIn('dialog', 'This device is not registered'), findsOneWidget);
    expect(find.textContaining('Contact the operator'), findsOneWidget);
    // Registering again is not what is put forward.
    expect(focused(), 'account-check');
    expect(enabled(tester, 'account-begin'), isTrue);
    expect(
      tester.getSemantics(byId('account')).label,
      'Account, not registered',
    );
  });

  testWidgets('a cached start offline: last known, then confirmed', (
    tester,
  ) async {
    final core = HeldCore(cached: 'A-9_');
    await pump(tester, core);
    // Known at once, and checked all the same.
    expect(tester.getSemantics(byId('account')).label, 'Account');
    expect(core.ops, ['register_status']);
    await press(tester, 'account');
    expect(find.textContaining('when Lalia last ran'), findsOneWidget);
    expect(textIn('dialog', 'Account (last known): A-9_'), findsOneWidget);
    core.complete(const Failed('transport_error'));
    await settle(tester);
    expect(find.textContaining('could not reach'), findsOneWidget);
    expect(find.textContaining('when Lalia last ran'), findsOneWidget);
    expect(core.ops, ['register_status']);
    await press(tester, 'account-check');
    core.complete(const Reached('registered', accountId: 'A-9_'));
    await settle(tester);
    expect(byId('account-error'), findsNothing);
    expect(find.textContaining('knows this device'), findsOneWidget);
    expect(textIn('dialog', 'Account: A-9_'), findsOneWidget);
  });

  testWidgets('cancel during finish checks what became of it', (tester) async {
    final (store, core) = await opened(tester, const Reached('code_required'));
    await tester.enterText(codeField(), '01234567');
    await tester.pump();
    await press(tester, 'account-submit');
    expect(focused(), 'account-cancel');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await settle(tester);
    expect(core.ops, [
      'register_status',
      'register_finish',
      'register_cancel',
      'register_status',
    ]);
    expect(byId('account-error'), findsNothing);
    expect(textIn('dialog', 'Checking…'), findsOneWidget);
    core.complete(const Reached('registered', accountId: 'A-9_'));
    await settle(tester);
    expect(textIn('dialog', 'This device is registered'), findsOneWidget);
    expect(store.state.lastError, isNull);
  });

  testWidgets('from the drawer of a narrow window, and in a small one', (
    tester,
  ) async {
    final core = HeldCore();
    final store = await pump(tester, core, size: const Size(320, 640));
    core.complete(const Reached('code_required'));
    await tester.pump();
    await tester.tap(find.byTooltip('Conversations'));
    await tester.pump();
    await press(tester, 'account');
    expect(store.state.drawerOpen, isFalse);
    expect(store.state.dialog, isA<AccountDialog>());
    await tester.enterText(codeField(), '11111111');
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await settle(tester);
    core.complete(const Failed('attempt_in_progress'));
    await settle(tester);
    expect(find.textContaining('wait up to ten minutes'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('what the simulation refuses is told on the account screen', (
    tester,
  ) async {
    final store = await pump(tester, ReferenceCore());
    await press(tester, 'account');
    await press(tester, 'account-begin');
    await press(tester, 'sim:account-confirm');
    for (var guess = 0; guess < 5; guess++) {
      await tester.enterText(codeField(), '11111111');
      await tester.testTextInput.receiveAction(TextInputAction.done);
      await settle(tester);
    }
    expect(store.account.account?.state, 'retry');
    expect(find.textContaining('Too many wrong codes'), findsOneWidget);
    // The guesses are spent, and there is nothing left to confirm.
    await press(tester, 'sim:account-confirm');
    expect(store.state.lastError, isNull);
    expect(find.textContaining('Refused'), findsNothing);
    expect(find.textContaining('invalid_request'), findsNothing);
    expect(
      textIn(
        'account-error',
        'The simulation could not do that as things stand. Check again.',
      ),
      findsOneWidget,
    );
    expect(focused(), 'account-check');
    await press(tester, 'account-check');
    expect(byId('account-error'), findsNothing);

    // A refusal of the chat's own is still there after a control that
    // the simulation accepts, and after one it does not.
    store.dispatch(Inject(Command.retry(chat: '#nowhere', id: 'x')));
    final refusal = store.state.lastError;
    expect(refusal, isNotNull);
    await fail(tester);
    await tester.tap(find.text('Offline'));
    await tester.pumpAndSettle();
    expect(byId('account-error'), findsNothing);
    expect(store.state.lastError, refusal);
    await press(tester, 'sim:account-confirm');
    expect(byId('account-error'), findsOneWidget);
    expect(store.state.lastError, refusal);
    expect(store.state.errorUnprompted, isFalse);
    expect(tester.takeException(), isNull);
  });

  testWidgets('the simulator registers with its code after confirmation', (
    tester,
  ) async {
    final launched = <Uri>[];
    final store = await pump(
      tester,
      ReferenceCore(),
      launched: launched,
      size: const Size(800, 600),
    );
    await press(tester, 'account');
    expect(textIn('dialog', 'This device is not registered'), findsOneWidget);
    expect(enabled(tester, 'sim:account-confirm'), isFalse);
    await press(tester, 'account-begin');
    await tester.enterText(codeField(), '1111');
    await press(tester, 'sim:account-confirm');
    expect(textIn('dialog', 'Enter the code'), findsOneWidget);
    expect(store.account.code, '1111');
    await tester.enterText(codeField(), '11111111');
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await settle(tester);
    expect(find.textContaining('That code was not right'), findsOneWidget);

    // A failure asked for meets the next request, once.
    await fail(tester);
    await tester.tap(find.text('Rate limited, 150 s'));
    await tester.pumpAndSettle();
    await press(tester, 'account-check');
    expect(find.textContaining('about 3 minutes'), findsOneWidget);
    expect(tester.widget<TextField>(codeField()).controller?.text, '11111111');
    await press(tester, 'account-check');
    expect(byId('account-error'), findsNothing);

    await fail(tester);
    await tester.tap(find.text('Account disabled'));
    await tester.pumpAndSettle();
    await press(tester, 'account-check');
    expect(textIn('dialog', 'This device is not registered'), findsOneWidget);
    expect(find.textContaining('Contact the operator'), findsOneWidget);
    expect(focused(), 'account-check');

    // The attempt runs out and nobody is told: the next check finds out.
    await press(tester, 'account-begin');
    await fail(tester);
    await tester.tap(find.text('Attempt expires'));
    await tester.pumpAndSettle();
    expect(byId('account-error'), findsNothing);
    expect(store.state.core.account?.state, 'pending');
    await press(tester, 'account-check');
    expect(find.textContaining('attempt has expired'), findsOneWidget);
    expect(store.state.core.account?.state, 'retry');

    await press(tester, 'account-begin');
    await press(tester, 'sim:account-confirm');
    await tester.enterText(codeField(), simulatedCode);
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await settle(tester);
    expect(textIn('dialog', 'This device is registered'), findsOneWidget);
    expect(textIn('dialog', 'Account: sim-account'), findsOneWidget);
    expect(byId('account-error'), findsNothing);
    expect(launched, isEmpty);
    expect(store.state.lastError, isNull);
    expect(tester.takeException(), isNull);
  });
}
