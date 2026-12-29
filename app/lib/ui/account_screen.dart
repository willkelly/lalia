import 'dart:async';

import 'package:flutter/material.dart' hide Row;
import 'package:flutter/material.dart' as m show Row;
import 'package:flutter/scheduler.dart';
import 'package:flutter/services.dart';

import '../core/protocol.dart';
import '../core/reference_account.dart' show simulatedCode;
import 'account.dart';
import 'hint.dart';
import 'model.dart';
import 'pane.dart' show Glyph, iconScale;
import 'sidebar.dart' show OffButton, Pressable;
import 'store.dart';
import 'theme.dart';

/// The way to the account screen from the sidebar's foot, marked while
/// there is something to do there.  Absent without a registration
/// service.
class AccountEntry extends StatelessWidget {
  const AccountEntry({super.key, required this.store});

  final Store store;

  @override
  Widget build(BuildContext context) {
    if (store.account.account == null) return const SizedBox.shrink();
    final badge = AccountView(store.account).badge;
    final scale = iconScale(context);
    return Padding(
      padding: const EdgeInsets.only(left: Lalia.gap),
      child: Pressable(
        identifier: 'account',
        label: badge ? 'Account, not registered' : 'Account',
        showHint: true,
        onTap: () => store.dispatch(const OpenAccount()),
        radius: Lalia.radius,
        child: Padding(
          padding: EdgeInsets.all(4 * scale),
          child: m.Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              const Glyph(Icons.person_outline, size: 16),
              if (badge)
                Container(
                  width: 6 * scale,
                  height: 6 * scale,
                  margin: EdgeInsets.only(left: 2 * scale, bottom: 8 * scale),
                  decoration: const BoxDecoration(
                    color: Lalia.warning,
                    shape: BoxShape.circle,
                  ),
                ),
            ],
          ),
        ),
      ),
    );
  }
}

/// The names of what can be pressed, for tests and assistive tools.
const Map<AccountAction, String> _identifiers = {
  AccountAction.begin: 'account-begin',
  AccountAction.check: 'account-check',
  AccountAction.cancel: 'account-cancel',
  AccountAction.code: 'account-code',
  AccountAction.submit: 'account-submit',
  AccountAction.dismiss: 'account-dismiss',
};

/// The states in which the simulated browser has something to confirm.
const Set<String> _confirmable = {'pending', 'code_required', 'retry'};

/// The failures the simulator can be told to answer the next
/// registration command with.
final Map<String, Command> _faults = {
  'Offline': Command.accountError('transport_error'),
  'Rate limited, 150 s': Command.accountError('rate_limited', retryAfter: 150),
  'Rate limited': Command.accountError('rate_limited'),
  'Account disabled': Command.accountError('account_disabled'),
  // Not a failed request: the service forgets the attempt, and the
  // next request finds out.
  'Attempt expires': const Command.accountExpire(),
};

/// Draws [AccountView] and reports what is pressed and typed.  It
/// decides nothing.
class AccountScreen extends StatefulWidget {
  const AccountScreen({super.key, required this.store});

  final Store store;

  @override
  State<AccountScreen> createState() => _AccountScreenState();
}

class _AccountScreenState extends State<AccountScreen> {
  final TextEditingController _code = TextEditingController();
  final Map<AccountAction, FocusNode> _focus = {
    for (final action in AccountAction.values)
      action: FocusNode(debugLabel: _identifiers[action]),
  };

  /// What the keyboard was last sent to, and in which state.
  (String?, AccountAction?)? _focused;

  Store get store => widget.store;

  @override
  void initState() {
    super.initState();
    FocusManager.instance.addListener(_onFocus);
  }

  /// The keys that move the keyboard to a button or press it there.
  static final _focusKeys = {
    LogicalKeyboardKey.tab,
    LogicalKeyboardKey.arrowUp,
    LogicalKeyboardKey.arrowDown,
    LogicalKeyboardKey.arrowLeft,
    LogicalKeyboardKey.arrowRight,
    LogicalKeyboardKey.enter,
    LogicalKeyboardKey.numpadEnter,
    LogicalKeyboardKey.space,
    LogicalKeyboardKey.escape,
  };

  /// The button of this screen that has the keyboard while the state
  /// is for typing a code, if one has.  While a request is under way
  /// the state is for cancelling it, and the keyboard is sent there.
  FocusNode? get _onButton {
    final code = _focus[AccountAction.code]!;
    final now = FocusManager.instance.primaryFocus;
    final at = now?.context;
    return mounted &&
            code.context != null &&
            AccountView(store.account).primary == AccountAction.code &&
            now != code &&
            at != null &&
            at.widget is! FocusScope &&
            at.findAncestorWidgetOfExactType<EditableText>() == null &&
            at.findAncestorStateOfType<_AccountScreenState>() == this &&
            (ModalRoute.of(context)?.isCurrent ?? true)
        ? now
        : null;
  }

  /// The code can always be typed while it is asked for, as a message
  /// can in the window: a click on a button here, which in a browser
  /// takes the page's focus, gives the keyboard back to the code once
  /// the button has been pressed.  Focus that a key moved stays.
  void _onFocus() {
    final clicked = _onButton;
    if (clicked == null ||
        HardwareKeyboard.instance.logicalKeysPressed.any(_focusKeys.contains)) {
      return;
    }
    // After a frame and from a timer, as the window does it and for its
    // reasons (`_onFocus` in `app.dart`).
    SchedulerBinding.instance.addPostFrameCallback((_) {
      Timer.run(() {
        if (_onButton == clicked) _focus[AccountAction.code]!.requestFocus();
      });
    });
    SchedulerBinding.instance.ensureVisualUpdate();
  }

  @override
  void dispose() {
    FocusManager.instance.removeListener(_onFocus);
    _code.dispose();
    for (final node in _focus.values) {
      node.dispose();
    }
    super.dispose();
  }

  void _press(AccountAction action) => store.register(switch (action) {
    AccountAction.begin => const BeginPressed(),
    AccountAction.check => const CheckPressed(),
    AccountAction.cancel => const CancelPressed(),
    AccountAction.dismiss => const DismissPressed(),
    AccountAction.code || AccountAction.submit => const SubmitPressed(),
  });

  void _simulate(Command command) => store.register(SimulatePressed(command));

  Widget _button(AccountView view, AccountAction action) {
    final onPressed = view.enabled.contains(action)
        ? () => _press(action)
        : null;
    final label = Text(view.label(action));
    final primary =
        view.primary == action ||
        view.primary == AccountAction.code && action == AccountAction.submit;
    return Semantics(
      identifier: _identifiers[action],
      container: true,
      child: OffButton(
        off: onPressed == null,
        label: view.label(action),
        child: primary
            ? FilledButton(
                focusNode: _focus[action],
                onPressed: onPressed,
                child: label,
              )
            : OutlinedButton(
                focusNode: _focus[action],
                onPressed: onPressed,
                child: label,
              ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final account = store.account.account;
    final view = AccountView(store.account);
    if (_code.text != view.code) _code.text = view.code;
    // The keyboard goes to what this state is for when the state or
    // that changes, and stays where the person put it otherwise.
    final focused = (account?.state, view.primary);
    if (focused != _focused) {
      _focused = focused;
      SchedulerBinding.instance.addPostFrameCallback((_) {
        if (mounted) _focus[view.primary]?.requestFocus();
      });
    }
    final offered = view.offered;
    final error = view.error;
    final busy = view.busy;
    const soft = TextStyle(fontSize: 13, color: Lalia.soft);
    return SingleChildScrollView(
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Semantics(
            header: true,
            child: Text(
              view.title,
              style: const TextStyle(fontSize: 15, color: Lalia.chrome),
            ),
          ),
          const SizedBox(height: 6),
          Text(view.body, style: soft),
          const SizedBox(height: 10),
          for (final fact in view.facts)
            Text(
              fact,
              style: Lalia.mono.copyWith(fontSize: 12, color: Lalia.dim),
            ),
          if (error != null) ...[
            const SizedBox(height: 12),
            Semantics(
              identifier: 'account-error',
              container: true,
              liveRegion: true,
              explicitChildNodes: true,
              child: Container(
                padding: const EdgeInsets.fromLTRB(10, 4, 4, 4),
                decoration: BoxDecoration(
                  border: Border.all(color: Lalia.problem),
                  borderRadius: BorderRadius.circular(Lalia.radius),
                ),
                // The button beside the words where both fit, and under
                // them where they do not.
                child: Wrap(
                  alignment: WrapAlignment.spaceBetween,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: [
                    Text(
                      error,
                      style: const TextStyle(
                        fontSize: 13,
                        color: Lalia.problem,
                      ),
                    ),
                    Semantics(
                      identifier: _identifiers[AccountAction.dismiss],
                      container: true,
                      child: TextButton(
                        focusNode: _focus[AccountAction.dismiss],
                        onPressed: () => _press(AccountAction.dismiss),
                        child: Text(view.label(AccountAction.dismiss)),
                      ),
                    ),
                  ],
                ),
              ),
            ),
          ],
          if (offered.contains(AccountAction.code)) ...[
            const SizedBox(height: 12),
            Semantics(
              identifier: _identifiers[AccountAction.code],
              container: true,
              child: TextField(
                controller: _code,
                focusNode: _focus[AccountAction.code],
                keyboardType: TextInputType.number,
                autocorrect: false,
                enableSuggestions: false,
                style: Lalia.mono.copyWith(fontSize: 18, letterSpacing: 4),
                inputFormatters: [
                  FilteringTextInputFormatter.digitsOnly,
                  LengthLimitingTextInputFormatter(8),
                ],
                decoration: InputDecoration(
                  labelText: view.label(AccountAction.code),
                  hintText: '8 digits',
                  isDense: true,
                ),
                onChanged: (text) => store.register(CodeChanged(text)),
                // Enter submits, and the field keeps the keyboard.
                onEditingComplete: () => _press(AccountAction.submit),
              ),
            ),
          ],
          if (busy != null) ...[
            const SizedBox(height: 12),
            Semantics(liveRegion: true, child: Text(busy, style: soft)),
          ],
          const SizedBox(height: 14),
          Wrap(
            spacing: Lalia.gap,
            runSpacing: Lalia.gap,
            children: [
              for (final action in const [
                AccountAction.submit,
                AccountAction.begin,
                AccountAction.check,
                AccountAction.cancel,
              ])
                if (offered.contains(action)) _button(view, action),
            ],
          ),
          if (store.state.core.simulated && account != null) ...[
            const SizedBox(height: 14),
            Wrap(
              spacing: Lalia.gap,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: [
                Text(
                  'SIMULATE',
                  style: TextStyle(
                    fontFeatures: Lalia.privateFonts ? Lalia.capitals : null,
                    fontSize: 11,
                    letterSpacing: 1.1,
                    color: Lalia.soft,
                  ),
                ),
                Semantics(
                  identifier: 'sim:account-confirm',
                  container: true,
                  child: OffButton(
                    off: !_confirmable.contains(account.state),
                    label: 'Simulate browser confirmation',
                    child: TextButton(
                      onPressed: _confirmable.contains(account.state)
                          ? () => _simulate(const Command.accountConfirm())
                          : null,
                      child: const Text('Simulate browser confirmation'),
                    ),
                  ),
                ),
                const Text('Code $simulatedCode', style: soft),
                Semantics(
                  identifier: 'sim:account-error',
                  container: true,
                  child: Hint(
                    'Fail the next request',
                    child: PopupMenuButton<Command>(
                      tooltip: '',
                      onSelected: _simulate,
                      itemBuilder: (context) => [
                        for (final MapEntry(key: label, value: command)
                            in _faults.entries)
                          PopupMenuItem(value: command, child: Text(label)),
                      ],
                      child: const Padding(
                        padding: EdgeInsets.all(8),
                        child: Text('Fail next request…', style: soft),
                      ),
                    ),
                  ),
                ),
              ],
            ),
          ],
        ],
      ),
    );
  }
}
