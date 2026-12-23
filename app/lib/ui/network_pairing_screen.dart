import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../core/core.dart';
import '../core/network_connection.dart';
import '../core/network_pairing.dart';
import '../core/network_signup.dart';
import '../core/protocol.dart' show ReplacementAlert, ReplacementPhase;
import '../core/setup.dart' show deviceManagementPage, isEndpoint, routeScope;
import 'account_fingerprint.dart';
import 'launch.dart';
import 'network_connection_editor.dart';
import 'network_setup_panel.dart';
import 'network_signup_screen.dart';
import 'recovery_code.dart';
import 'theme.dart';

/// The clipboard is the only UI for the JSON. In particular, large private
/// messages don't go through an editable field, semantics or input history.
class NetworkPairingScreen extends StatefulWidget {
  const NetworkPairingScreen({
    super.key,
    required this.pairing,
    required this.onReady,
    this.onDemo,
    this.onNewFolder,
    this.showAlerts = false,
    this.openFailed = false,
  });

  final NetworkPairing pairing;
  final ValueChanged<Core> onReady;
  final Future<void> Function()? onDemo;
  final Future<void> Function()? onNewFolder;
  final bool showAlerts;
  final bool openFailed;

  @override
  State<NetworkPairingScreen> createState() => _NetworkPairingScreenState();
}

enum _Step {
  installed,
  start,
  signIn,
  signup,
  address,
  earlierTrial,
  recovery,
  unlock,
  unlocked,
  keyReview,
  keyInstalled,
  writeCode,
  enterCode,
  recoveryDone,
  alerts,
  catchUp,
  confirmDirectory,
  replacementPlan,
  beginCode,
  approveCode,
  installCode,
  beginPackage,
  approvalPackage,
  replacementInstalled,
  stopWithCode,
  requestCopied,
  deviceCancellation,
  help,
  chooseMember,
  sendRecoveryOffer,
  acceptRecovery,
  accepted,
  replace,
  reviewRecovery,
  devices,
  sendReply,
}

enum _Section {
  setup(
    'Network setup',
    'Keep your profile and recovery code private. Never enter the code in your browser.',
  ),
  connection(
    'This device',
    'Each device chooses its own connection. Sign-in and recovery never '
        'copy a relay setting.',
  ),
  check(
    'Recovery code',
    'Keep your code offline so you can replace a lost device. '
        'Never send it to anyone.',
  ),
  alerts(
    'Replacement alerts',
    'Lalia never sends your recovery code to the service. '
        'Never enter it in the browser. Clear clipboard history afterwards.',
  ),
  recovery(
    'Account recovery',
    'Share only the signed JSON privately with the other party. '
        'Never send a code. Clear clipboard history afterwards.',
  );

  const _Section(this.title, this.note);
  final String title, note;
}

class _NetworkPairingScreenState extends State<NetworkPairingScreen> {
  NetworkPairing get _peer => widget.pairing;
  late final NetworkSignup? _signup = switch (_peer) {
    SignupCapable peer => peer.signup,
    _ => null,
  };
  bool get _canRegister => _signup?.canRegister == true;
  late bool _installed = _peer.initial == PairProfile.installed;
  late _Step _step = switch (_peer.initial) {
    PairProfile.installed => _Step.installed,
    PairProfile.empty => _Step.start,
    PairProfile.signingIn => _Step.signIn,
    PairProfile.enrolling || PairProfile.requested => _Step.signup,
    PairProfile.pending => _Step.earlierTrial,
  };
  final _address = TextEditingController();
  final _entry = TextEditingController();
  final _endpoint = TextEditingController();
  final _previous = TextEditingController();
  RecoveryReply? _reply;
  ConnectionSettings? _connection;
  RecoveryReview? _review;
  ({NetworkDevices owner, DeviceReview review})? _keyChange;
  List<RecoveryAccount> _members = const [];
  ReplacementAlert? _alert;
  bool _alertsLoaded = false;
  ReplacementScope? _scope;
  PairMessage? _directory;
  ReplacementPlan? _plan;
  PairMessage? _verifiedStatus;
  ReplacementPackage? _package;
  final _survivors = <String>{};
  RecoveryCode? _newCode;
  bool _busy = false;
  SignInCapable? _signInBrowser;
  bool get _canSignIn => switch (_peer) {
    SignInCapable peer => peer.canSignIn,
    _ => false,
  };
  String? _error, _notice;

  bool get _replacing => !_installed && _review != null;

  @override
  void initState() {
    super.initState();
    if (widget.openFailed) _error = _openError;
    if (widget.showAlerts && _installed) _showAlerts();
  }

  @override
  void dispose() {
    _signInBrowser?.cancelSignIn();
    _address.dispose();
    _entry.dispose();
    _endpoint.dispose();
    _previous.dispose();
    super.dispose();
  }

  void _go(_Step step) {
    if (_step == _Step.enterCode ||
        _step == _Step.recovery ||
        _step == _Step.unlock ||
        _step == _Step.beginCode ||
        _step == _Step.approveCode ||
        _step == _Step.installCode ||
        _step == _Step.stopWithCode) {
      _entry.clear();
      _previous.clear();
    }
    if (step != _Step.writeCode &&
        step != _Step.enterCode &&
        step != _Step.beginCode) {
      _newCode = null;
    }
    if (step == _Step.alerts || step == _Step.installed) {
      _plan = null;
      _package = null;
      _scope = null;
    }
    if (step != _Step.confirmDirectory) _directory = null;
    if (step != _Step.chooseMember) _members = const [];
    if (step == _Step.installed) {
      _verifiedStatus = null;
      _keyChange = null;
    }
    if (step == _Step.start ||
        step == _Step.installed ||
        step == _Step.replace) {
      _review = null;
      _reply = null;
      _endpoint.clear();
      _address.clear();
      _survivors.clear();
    }
    _step = step;
    _notice = _error = null;
  }

  Future<void> _run<T>(
    Future<T> Function() operation,
    void Function(T) success,
    String failure,
  ) async {
    if (_busy) return;
    setState(() {
      _busy = true;
      _notice = _error = null;
    });
    final T result;
    try {
      result = await operation();
    } on Exception catch (error) {
      if (mounted) {
        setState(() {
          _busy = false;
          _error = switch (error) {
            SignInCancelled() => null,
            ProfileBusy(:final reason) ||
            DiskFull(:final reason) ||
            DiskIoFailure(:final reason) ||
            EarlierTrial(:final reason) ||
            MultipleNetworks(:final reason) => reason,
            _ => failure,
          };
        });
      }
      return;
    }
    if (!mounted) {
      if (result is Core) await result.close();
      return;
    }
    setState(() {
      _busy = false;
      success(result);
    });
  }

  void _copy(
    PairMessage message,
    String name, {
    String to = 'your other device',
  }) => _run(
    () => Clipboard.setData(ClipboardData(text: message.json)),
    (_) => _notice = '$name copied. Send it privately to $to.',
    'Clipboard unavailable. Try copying again.',
  );

  Future<String> _clipboardText() async {
    final text = (await Clipboard.getData(Clipboard.kTextPlain))?.text;
    if (text == null) throw const FormatException();
    return text;
  }

  Future<PairMessage> _readClipboard() async =>
      PairMessage(await _clipboardText());

  void _submitAddress() {
    if (_busy || _step != _Step.address) return;
    final address = _address.text.trim();
    if (routeScope(address) == null) {
      setState(
        () =>
            _error = 'Enter IPv4:port or [IPv6]:port with a nonzero UDP port.',
      );
      return;
    }
    _generateCode();
  }

  static const _openError =
      'Could not open chat. Check the peer program and profile and try again.';
  void _open() => _run(_peer.openChat, widget.onReady, _openError);

  Future<void> _signIn(SignInCapable peer) async {
    if (_busy) return;
    _signInBrowser = peer;
    await _run(
      () async {
        try {
          await peer.signIn(launchExternal, () {
            if (!mounted) return;
            setState(() {
              _signInBrowser = null;
              _go(_Step.signIn);
            });
          });
        } finally {
          _signInBrowser = null;
        }
      },
      (_) {
        _installed = true;
        _go(_Step.installed);
      },
      'Could not add this device. Sign in again.',
    );
    if (mounted && _installed) _open();
  }

  Widget? _connections() => switch (_peer) {
    NetworkConnections peer => _button(
      'Connection settings',
      () => _run(
        peer.connection,
        (settings) => _connection = settings,
        'Could not read connection settings. Close chat and check the profile '
        'and any LALIA_RELAY settings in your launcher.',
      ),
    ),
    _ => null,
  };

  void _manageDevices() {
    final failure =
        'Could not open your browser. Open $deviceManagementPage manually.';
    _run(() => launchExternal(deviceManagementPage), (opened) {
      if (!opened) _error = failure;
    }, failure);
  }

  void _generateCode() => _run(
    _peer.recoveryCode,
    (code) {
      _newCode = code;
      _go(_Step.writeCode);
    },
    'Could not generate a code. Check that your peer supports recovery.',
  );

  void _reviewKey(NetworkDevices owner) => _run(
    owner.devices,
    (review) {
      if (!review.replaceKey && !review.finishKey) {
        _notice =
            'No account key change is pending here. If you just removed a device, open chat to sync first.';
        return;
      }
      _keyChange = (owner: owner, review: review);
      _go(_Step.keyReview);
    },
    'Could not verify active devices. Close chat and check this profile.',
  );

  void _installKey(Future<void> Function() operation) => _run(
    operation,
    (_) => _go(_Step.keyInstalled),
    'Account key change not confirmed. Keep both codes. Open chat to sync, '
    'then choose “Replace account key” again. If another device finished '
    'first, check the code saved on that device.',
  );

  void _chooseMember() => _run(
    _peer.recoveryAccounts,
    (members) {
      _members = members;
      _go(_Step.chooseMember);
    },
    'Could not load members. Close chat and check the profile, or use a known endpoint.',
  );

  void _help([RecoveryAccount? member]) {
    if (_busy || _step != (member == null ? _Step.help : _Step.chooseMember)) {
      return;
    }
    final target = member?.target ?? _endpoint.text.trim().toLowerCase();
    if (member == null && !isEndpoint(target)) {
      setState(() => _error = 'Enter the full 64-digit hexadecimal endpoint.');
      return;
    }
    _run(
      () async {
        final review = await _peer.reviewRecovery(
          await _peer.recoveryOffer(target),
        );
        if (member != null &&
            (review.account != member.account ||
                review.fingerprint != member.fingerprint)) {
          throw const FormatException();
        }
        return review;
      },
      (review) {
        _review = review;
        _go(_Step.sendRecoveryOffer);
      },
      'Could not verify an offer for this account. Sync this profile, close '
      'chat and check the member again. Recovery requires a code from sign-up.',
    );
  }

  void _pasteReply() => _run(
    () async {
      final reply = await _peer.reviewRecoveryReply(await _readClipboard());
      if (_review case final offer? when !reply.matches(offer)) {
        throw const FormatException();
      }
      return reply;
    },
    (reply) {
      _reply = reply;
      _go(_Step.acceptRecovery);
    },
    'Could not verify this reply. Check the account and use the same '
    'helper profile that sent the offer.',
  );

  void _sendReply(RecoveryReply reply) {
    _installed = true;
    _reply = reply;
    _review = null;
    _survivors.clear();
    _go(_Step.sendReply);
  }

  void _resumeReply() => _run(
    _peer.savedRecoveryReply,
    _sendReply,
    'No verified reply available. Check that this is the replacement profile, '
    'chat is closed and the original helper is still active.',
  );

  void _acceptRecovery() => _run(
    () => _peer.acceptRecovery(_reply!),
    (_) {
      _reply = null;
      _review = null;
      _go(_Step.accepted);
    },
    'Could not confirm acceptance. Use the same helper profile that made '
    'the offer. Close chat and paste the complete signed reply again.',
  );

  void _pasteRecoveryOffer() => _run(
    () async => _peer.reviewRecovery(await _readClipboard()),
    (review) {
      if (review.signInRequired) {
        _go(_Step.start);
        _notice =
            'This account uses browser sign-in. Sign in, then choose “Replace account key” on the installed device.';
        return;
      }
      _review = review;
      _go(_Step.reviewRecovery);
    },
    'Could not verify the recovery offer. Get a fresh offer from an '
    'up-to-date helper. The account needs a recovery code from sign-up.',
  );

  void _recover() {
    if (_busy ||
        _step != _Step.enterCode ||
        (!_replacing && _keyChange == null)) {
      return;
    }
    final previous = RecoveryCode.parse(_previous.text);
    final fresh = RecoveryCode.parse(_entry.text);
    _entry.clear();
    if (previous == null || previous.printed == _newCode!.printed) {
      _previous.clear();
      setState(
        () => _error = previous == null
            ? 'Enter the old code in 14 groups of four. Leave out I, L, O and U.'
            : 'The old and new codes must be different. Check your old copy.',
      );
      return;
    }
    if (fresh == null || fresh.printed != _newCode!.printed) {
      setState(() => _error = 'The new code does not match. Check your copy.');
      return;
    }
    _previous.clear();
    if (_keyChange case (:final owner, :final review)) {
      _installKey(() async {
        await owner.replaceAccountKey(review, previous, fresh);
        await clearRecoveryClipboard(previous, fresh);
      });
      return;
    }
    _run(
      () async {
        final offer = _review!;
        final message = await _peer.recover(
          review: offer,
          address: _address.text.trim(),
          survivors: Set.unmodifiable(_survivors),
          previous: previous,
          fresh: fresh,
        );
        await clearRecoveryClipboard(previous, fresh);
        final reply = await _peer.savedRecoveryReply();
        if (reply.message.json != message.json || !reply.matches(offer)) {
          throw const FormatException();
        }
        return reply;
      },
      _sendReply,
      'Recovery not confirmed. Keep both codes. Reopen setup for this profile. '
      'If it is installed, choose “Resume recovery reply”. Only try recovery '
      'again if the profile is empty.',
    );
  }

  void _discardCode() => setState(
    () => _go(
      _keyChange != null
          ? _Step.installed
          : _plan == null
          ? _Step.devices
          : _Step.replacementPlan,
    ),
  );

  void _showAlerts({bool merged = false}) {
    if (_busy) return;
    _go(_Step.alerts);
    _alert = null;
    _alertsLoaded = false;
    _verifiedStatus = null;
    _run(
      _peer.replacementAlert,
      (alert) {
        _alert = alert;
        _alertsLoaded = true;
        if (merged) {
          _notice =
              'Directory verified and merged. Check the latest service status. '
              'If retrying, prepare a fresh package with the same saved code.';
        }
      },
      merged
          ? 'Directory verified and merged, but the saved alert is unavailable. '
                'This device may have been revoked. Open chat to check access.'
          : 'Saved alert unavailable. Close chat and check this profile.',
    );
  }

  void _catchUp() => _run(
    _peer.replacementScope,
    (scope) {
      _scope = scope;
      _go(_Step.catchUp);
    },
    'Could not read the account scope. Check the service settings and use '
    'an active device linked at signup.',
  );

  void _pasteDirectory() => _run(
    () async => PairMessage.replacementView(await _clipboardText()),
    (directory) {
      _directory = directory;
      _go(_Step.confirmDirectory);
    },
    'Copy the complete directory from the recovery page and paste it again.',
  );

  void _mergeDirectory() => _run(
    () => _peer.mergeReplacementView(_directory!),
    // A valid merge can change the recovery authority or revoke this device.
    (_) => _showAlerts(merged: true),
    'Directory merge not confirmed. Check the profile, then copy the '
    'directory for this network again.',
  );

  void _pasteStatus() => _checkStatus(_readClipboard);

  void _checkStatus(Future<PairMessage> Function() read) => _run(
    () async {
      // The saved row alone isn't the signed evidence needed for approval
      // or installation. Keep exactly the JSON the peer checked, never a
      // later clipboard value. A failed update may have committed on disk.
      _verifiedStatus = null;
      final status = await read();
      return (await _peer.recordReplacementNotice(status), status);
    },
    (result) {
      _go(_Step.alerts);
      final (alert, status) = result;
      _alert = alert;
      _alertsLoaded = true;
      if (alert.thisDevice &&
          (alert.phase == ReplacementPhase.pending ||
              alert.phase == ReplacementPhase.finalized)) {
        _verifiedStatus = status;
      }
      _notice = 'Verified and saved the service status.';
    },
    'Could not verify and save this status. Copy the latest signed status '
    'for this account from the service and try again.',
  );

  void _openRecoveryPage() =>
      _run(() => launchExternal(_peer.recoveryPage!), (opened) {
        if (!opened) _error = _browserFailure;
      }, _browserFailure);

  static const _browserFailure =
      'Could not open your browser. Open the displayed address manually.';

  void _planReplacement() => _run(
    () async {
      final plan = await _peer.replacementPlan();
      if (_alert case final alert?) {
        final canResume =
            (alert.phase == ReplacementPhase.pending ||
                alert.phase == ReplacementPhase.finalized) &&
            alert.thisDevice &&
            plan.prepared &&
            plan.attempt == alert.attempt;
        final canStart =
            alert.phase == ReplacementPhase.cancelled &&
            plan.attempt == alert.attempt + 1;
        if (!canResume && !canStart) throw const FormatException();
      }
      return plan;
    },
    (plan) {
      _plan = plan;
      _go(_Step.replacementPlan);
    },
    'Could not plan a replacement. Use an active, synced device linked at '
    'signup. Check the service settings and latest signed status.',
  );

  void _preparePackage() {
    if (_busy || (_step != _Step.beginCode && _step != _Step.approveCode)) {
      return;
    }
    final begin = _step == _Step.beginCode;
    final code = _takeCode();
    if (code == null) return;
    if (begin && !_plan!.prepared && code.printed != _newCode?.printed) {
      setState(() => _error = 'The new code does not match. Check your copy.');
      return;
    }
    _run(
      () => begin
          ? _peer.replacementPackage(_plan!.attempt, code)
          : _peer.approvalPackage(_alert!.attempt, _verifiedStatus!, code),
      (message) {
        unawaited(clearRecoveryClipboard(code));
        _verifiedStatus = null;
        _package = message;
        _go(begin ? _Step.beginPackage : _Step.approvalPackage);
      },
      'Could not prepare the signed package. Keep the same saved code and '
      'retry on this device. Check the latest signed status and profile.',
    );
  }

  void _installReplacement() {
    if (_busy || _step != _Step.installCode) return;
    final code = _takeCode();
    if (code == null) return;
    _run(
      () => _peer.installReplacement(_verifiedStatus!, code),
      (_) {
        unawaited(clearRecoveryClipboard(code));
        _verifiedStatus = null;
        _alert = null;
        _go(_Step.replacementInstalled);
      },
      'Installation not confirmed. Keep both copies. Retry with the same '
      'replacement code and finalized status, or check the code in setup.',
    );
  }

  RecoveryCode? _takeCode() {
    final code = RecoveryCode.parse(_entry.text);
    _entry.clear();
    if (code == null) {
      setState(
        () => _error = 'Enter 14 groups of four. Leave out I, L, O and U.',
      );
    }
    return code;
  }

  void _sendCancellation() {
    if (_busy || _step != _Step.stopWithCode || !_peer.canSendStop) return;
    final code = _takeCode();
    if (code == null) return;
    _run(
      () => _peer.sendStopReplacement(_alert!, code),
      (alert) {
        unawaited(clearRecoveryClipboard(code));
        _go(_Step.alerts);
        _alert = alert;
        _verifiedStatus = null;
        _notice =
            'The service confirmed cancellation of attempt ${alert.attempt}.';
      },
      'Cancellation not confirmed. The service may have received the request. '
      'Open chat to refresh the status or enter your code again.',
    );
  }

  void _copyCancellation() {
    final alert = _alert;
    if (_busy || alert == null || alert.phase != ReplacementPhase.pending) {
      return;
    }
    final withCode = _step == _Step.stopWithCode;
    final code = withCode ? _takeCode() : null;
    if (withCode && code == null) return;
    _run(
      () async {
        final request = await _peer.stopReplacement(alert, code: code);
        if (!mounted) return;
        await Clipboard.setData(ClipboardData(text: request.json));
      },
      (_) {
        _verifiedStatus = null;
        _go(withCode ? _Step.requestCopied : _Step.deviceCancellation);
      },
      'Could not copy a signed request. Check the latest status, '
      'your clipboard and any code you entered.',
    );
  }

  void _checkCode() {
    final unlock = _step == _Step.unlock;
    if (_busy || (!unlock && _step != _Step.recovery)) return;
    final code = _takeCode();
    if (code == null) return;
    _run(
      () => unlock ? _peer.unlockHistory(code) : _peer.checkRecovery(code),
      (_) {
        unawaited(clearRecoveryClipboard(code));
        _go(unlock ? _Step.unlocked : _Step.recoveryDone);
        _notice = unlock
            ? 'This device can read earlier messages as they become available.'
            : 'The code opened every history key backup in this profile.';
      },
      unlock
          ? 'Could not unlock all history keys. Check your code and make sure '
                'this profile is up to date, then try again.'
          : 'Could not verify the backups. Check your code and make sure this '
                'profile has the latest account information.',
    );
  }

  static const _style = ButtonStyle(
    shape: WidgetStatePropertyAll(
      RoundedRectangleBorder(
        borderRadius: BorderRadius.all(Radius.circular(Lalia.radius)),
      ),
    ),
  );

  Widget _button(
    String label,
    VoidCallback? action, {
    bool primary = false,
    bool focus = false,
  }) {
    final run = _busy ? null : action;
    return primary
        ? FilledButton(
            style: _style,
            autofocus: focus,
            onPressed: run,
            child: Text(label),
          )
        : OutlinedButton(
            style: _style,
            autofocus: focus,
            onPressed: run,
            child: Text(label),
          );
  }

  Widget _actions(List<Widget> children) =>
      Wrap(spacing: Lalia.gap, runSpacing: Lalia.gap, children: children);

  Widget _title(String text) => Semantics(
    header: true,
    child: Text(
      text,
      style: const TextStyle(fontSize: 21, fontWeight: FontWeight.bold),
    ),
  );

  Widget _group(IconData icon, String title) => Row(
    children: [
      Icon(icon, color: Lalia.accent, size: 22),
      const SizedBox(width: 12),
      Expanded(child: _title(title)),
    ],
  );

  Widget _choice(
    IconData icon,
    String title,
    String detail,
    VoidCallback action, {
    bool focus = false,
  }) => TextButton(
    autofocus: focus,
    onPressed: _busy ? null : action,
    style: _style.copyWith(
      backgroundColor: const WidgetStatePropertyAll(Lalia.panelRaised),
      padding: const WidgetStatePropertyAll(EdgeInsets.all(Lalia.pad)),
    ),
    child: Row(
      children: [
        Icon(icon),
        const SizedBox(width: 12),
        Expanded(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            spacing: 4,
            children: [
              Text(
                title,
                style: const TextStyle(
                  fontSize: 17,
                  fontWeight: FontWeight.bold,
                ),
              ),
              Text(
                detail,
                style: const TextStyle(
                  color: Lalia.textDim,
                  fontWeight: FontWeight.normal,
                ),
              ),
            ],
          ),
        ),
        const Icon(Icons.chevron_right),
      ],
    ),
  );

  Widget _secretField(
    TextEditingController controller,
    String label, {
    bool autofocus = true,
    VoidCallback? submit,
  }) => RecoveryCodeField(
    controller,
    label,
    busy: _busy,
    autofocus: autofocus,
    onChanged: () => setState(() => _error = null),
    submit: submit,
  );

  List<Widget> _replyDetails(RecoveryReply reply) => [
    _title('Reply comparison'),
    Text(reply.comparison, style: Lalia.mono, textDirection: TextDirection.ltr),
    const Text(
      'Compare all six groups on a separate trusted call before '
      'accepting. This number is different from the offer comparison.',
    ),
    AccountFingerprint(reply.fingerprint, busy: _busy),
    _title('Replacement device'),
    _id(reply.endpoint),
    _id(reply.address),
    _title('Helper'),
    _id(reply.helper),
  ];

  List<Widget> _details(RecoveryReview review) => [
    if (review.fingerprint case final fingerprint?)
      AccountFingerprint(fingerprint, busy: _busy),
    _title('Offer comparison'),
    const Text(
      'Compare this number in person or on a separate trusted call. '
      'It must match on both screens. Never read out a recovery code.',
    ),
    Text(
      review.comparison,
      style: Lalia.mono,
      textDirection: TextDirection.ltr,
    ),
    for (final (label, value) in [
      ('Network', review.network),
      ('Genesis', review.genesis),
      ('Safe conversation', review.safeConversation),
      ('Initial key', review.initialKey),
      ('Account', review.account),
      ('Helper', '${review.helper} at ${review.address}'),
      ('Roster tip', review.tip),
    ])
      Text(
        '$label:\n$value',
        style: Lalia.mono,
        textDirection: TextDirection.ltr,
      ),
  ];

  List<Widget> _devices(RecoveryReview review) => [
    _title('Which devices do you still control?'),
    const Text(
      'All old devices retire unless you select them. Check each full '
      'endpoint on the device itself. Never keep a lost or unknown device. '
      'Nothing changes until you confirm recovery.',
    ),
    if (review.eligible.contains(review.helper))
      const Text(
        'Your helper is on this account. You must keep it or use a '
        'different helper.',
      ),
    for (final endpoint in review.eligible)
      CheckboxListTile(
        contentPadding: EdgeInsets.zero,
        controlAffinity: ListTileControlAffinity.leading,
        title: Text(endpoint == review.helper ? 'Keep helper' : 'Keep device'),
        subtitle: Text(
          endpoint,
          style: Lalia.mono,
          textDirection: TextDirection.ltr,
        ),
        value: _survivors.contains(endpoint),
        onChanged: (keep) => setState(() {
          if (keep == true) {
            _survivors.add(endpoint);
          } else {
            _survivors.remove(endpoint);
          }
        }),
      ),
    for (final endpoint in review.ineligible)
      Text('Revoked or ineligible:\n$endpoint', style: Lalia.mono),
    _actions([
      _button(
        _survivors.isEmpty ? 'Retire all old devices' : 'Keep selected devices',
        review.canKeep(_survivors)
            ? () => setState(() => _go(_Step.address))
            : null,
        primary: true,
      ),
      _button('Back', () => setState(() => _go(_Step.reviewRecovery))),
    ]),
  ];

  Widget _id(String value) => SelectableText(
    value,
    style: Lalia.mono,
    textDirection: TextDirection.ltr,
  );

  bool get _copiedCancellation =>
      _step == _Step.requestCopied || _step == _Step.deviceCancellation;

  List<Widget> _browser() => [
    if (_peer.recoveryPage case final page?) ...[
      Text(page.toString(), textDirection: TextDirection.ltr),
      _actions([_button('Open in browser', _openRecoveryPage)]),
    ] else
      const Text(
        'For browser recovery, reopen with the trusted LALIA_RECOVERY_ORIGIN '
        'and LALIA_RECOVERY_SERVICE from signup.',
      ),
  ];

  List<Widget> _alerts() => [
    _title('Recovery code replacement'),
    if (_alert case final alert?) ...[
      Text(
        'Last verified status: ${alert.phase.name} · Attempt ${alert.attempt}',
        style: TextStyle(
          color:
              alert.phase == ReplacementPhase.cancelled ||
                  alert.thisDevice && alert.phase == ReplacementPhase.pending
              ? Lalia.accent
              : Lalia.amber,
          fontWeight: FontWeight.bold,
        ),
      ),
      Text(
        !alert.knownInitiator
            ? 'An unknown device started this attempt. Do you recognize it?'
            : alert.thisDevice
            ? 'This device started the attempt.'
            : 'Another known device started the attempt.',
      ),
      Text(
        'Device:\n${alert.device}',
        style: Lalia.mono,
        textDirection: TextDirection.ltr,
      ),
      Text('Started: ${alert.started.toIso8601String()} (UTC).'),
      if (alert.phase == ReplacementPhase.pending)
        Text('Earliest completion: ${alert.eligible.toIso8601String()} (UTC).'),
      if (_copiedCancellation) ...[
        _title('Cancellation request copied'),
        if (_step == _Step.deviceCancellation) ...[
          const Text(
            'Sign in again with the linked Discord account. Under “Stop a '
            'pending code replacement”, paste the device-signed cancellation. '
            'Review the attempt and compare the binding before confirming.',
          ),
          Text('Attempt binding:\n${alert.binding}', style: Lalia.mono),
          ..._browser(),
        ] else
          const Text(
            'Submit the signed request to the service without Discord. '
            'Your recovery code was not copied.',
          ),
        const Text(
          'Copying does not stop the attempt. After submitting the request, '
          'paste the signed service status here to confirm cancellation.',
        ),
        _actions([
          _button('Paste status', _pasteStatus),
          _button('Back', () => setState(() => _go(_Step.alerts))),
        ]),
      ] else if (alert.phase == ReplacementPhase.pending) ...[
        if (alert.thisDevice) ...[
          const Text(
            'If you started this, keep the new code. After the wait, '
            'approve on this device with the latest signed status. The code '
            'does not change automatically.',
          ),
          if (_peer.recoveryPage != null && _verifiedStatus != null)
            _actions([
              _button(
                'Prepare final approval',
                () => setState(() => _go(_Step.approveCode)),
                primary: true,
              ),
            ]),
          const Divider(),
          const Text('To stop this attempt, choose a cancellation method.'),
        ] else
          const Text('If you didn’t start this, request cancellation now.'),
        const Text(
          'Cancel in your browser with a fresh Discord sign-in, or use '
          'your old recovery code here to skip Discord.',
        ),
        _actions([
          _button(
            'Copy device cancellation',
            _copyCancellation,
            primary: !alert.thisDevice,
          ),
          _button(
            'Use old recovery code',
            () => setState(() => _go(_Step.stopWithCode)),
          ),
        ]),
      ] else if (alert.phase == ReplacementPhase.finalized) ...[
        Text(
          alert.thisDevice
              ? 'The service finalized this attempt. Install the new code on '
                    'this device using the complete finalized status.'
              : 'The service finalized this attempt. Install the new code on '
                    'the initiating device, then sync. Cancellation is closed.',
        ),
        if (alert.thisDevice && _verifiedStatus != null)
          _actions([
            _button(
              'Install replacement',
              () => setState(() => _go(_Step.installCode)),
              primary: true,
            ),
          ]),
      ] else if (alert.phase == ReplacementPhase.superseded)
        const Text('This attempt was superseded. Check for a newer attempt.'),
    ] else if (_alertsLoaded)
      const Text('No verified alert saved on this device.'),
    if (!_copiedCancellation) ...[
      if (_alertsLoaded &&
          _peer.recoveryPage != null &&
          (_alert == null || _alert!.phase == ReplacementPhase.cancelled))
        _actions([
          _button('Replace a lost code', _planReplacement, primary: true),
        ]),
      const Divider(),
      if (_alert case final ReplacementAlert alert
          when alert.thisDevice &&
              _verifiedStatus == null &&
              (alert.phase == ReplacementPhase.finalized ||
                  alert.phase == ReplacementPhase.pending &&
                      _peer.recoveryPage != null))
        _actions([
          _button(
            'Use saved status',
            () => _checkStatus(() => _peer.savedReplacementStatus(alert)),
            primary: true,
          ),
        ]),
      if (_alert case ReplacementAlert(
        thisDevice: true,
        phase: ReplacementPhase.pending || ReplacementPhase.finalized,
      ) when _verifiedStatus == null && _peer.recoveryPage != null) ...[
        const Text(
          'Use the signed status saved on this device to continue. To check '
          'for changes first, review the saved request in the browser with '
          'the same saved code.',
        ),
        _actions([_button('Prepare request again', _planReplacement)]),
      ] else
        const Text(
          'Copy the complete signed status from the recovery page to check for '
          'changes. A saved alert alone cannot approve or install a replacement.',
        ),
      ..._browser(),
      _actions([
        _button('Paste status', _pasteStatus),
        if (_peer.recoveryPage != null) _button('Catch up directory', _catchUp),
        if (!_alertsLoaded) _button('Check profile', _showAlerts),
        _button('Back to setup', () => setState(() => _go(_Step.installed))),
      ]),
    ],
  ];

  Widget _backToAlerts() =>
      _button('Back to alerts', () => setState(() => _go(_Step.alerts)));

  List<Widget> _directoryExchange(ReplacementScope scope) => [
    _title('Catch up the network directory'),
    const Text(
      'If this device’s directory is out of date, sign in again with the '
      'linked Discord account. Paste the scope under “Catch up an enrolled '
      'device” on this recovery page. Compare both IDs before sending them. '
      'The scope contains no directory or chats.',
    ),
    Text(
      'Network (genesis):\n${scope.network}\nAccount:\n${scope.account}',
      textDirection: TextDirection.ltr,
      style: Lalia.mono,
    ),
    ..._browser(),
    _actions([
      _button(
        'Copy scope',
        () => _copy(scope, 'Scope', to: 'this recovery page only'),
        primary: true,
      ),
    ]),
    const Text(
      'Copy the returned directory and paste it here. Keep it private: it '
      'can include member names, device changes and message headers. '
      'You’ll confirm before anything changes.',
    ),
    _actions([_button('Paste directory', _pasteDirectory), _backToAlerts()]),
  ];

  List<Widget> _replacementPlan(ReplacementPlan plan) => [
    _title(plan.prepared ? 'Resume code replacement' : 'Replace a lost code'),
    Text(
      'Attempt ${plan.attempt} · ${plan.days} days on this '
      '${plan.days == 7 ? 'root' : 'paired'} device. The wait starts when '
      'the service accepts the request. Your current code stays active '
      'until the replacement is installed.',
    ),
    const Text(
      'The browser exchange shares signed network membership and account '
      'information with the recovery service. You’ll need a fresh sign-in '
      'with the linked Discord account now and again for final approval. '
      'This does not remove a lost device.',
    ),
    if (plan.prepared)
      const Text(
        'This device saved a request. Use the same new code you saved '
        'for this attempt. If you already have a signed status, paste it '
        'instead of sending the request again.',
      )
    else
      const Text(
        'If you already started on another device, check the latest signed '
        'status first. Otherwise generate a code in private and keep the '
        'saved copy for every step.',
      ),
    _actions([
      if (plan.prepared)
        _button(
          'Use saved code',
          () => setState(() => _go(_Step.beginCode)),
          primary: true,
        )
      else
        _button('Generate replacement code', _generateCode, primary: true),
      _button('Paste status', _pasteStatus),
      _backToAlerts(),
    ]),
  ];

  List<Widget> _replacementCode() {
    final begin = _step == _Step.beginCode;
    final install = _step == _Step.installCode;
    final attempt = begin ? _plan!.attempt : _alert!.attempt;
    return [
      _title('Enter the replacement code'),
      Text(
        'Attempt $attempt · Paste or type the new 14-group code. '
        'Keep it for every retry.',
      ),
      if (install)
        const Text(
          'Installing publishes the replacement to the network. The new code '
          'will protect your history keys. This does not revoke any devices.',
        )
      else if (!begin)
        Text(
          'Approve only a replacement you started. The service checks the '
          'wait until ${_alert!.eligible.toIso8601String()} (UTC). The '
          'package includes signed network membership information. Once '
          'finalized, this attempt cannot be cancelled.',
        ),
      _secretField(_entry, 'Replacement code'),
      _actions([
        _button(
          begin
              ? 'Prepare request'
              : install
              ? 'Confirm installation'
              : 'Sign final approval',
          install ? _installReplacement : _preparePackage,
          primary: true,
        ),
        _backToAlerts(),
      ]),
    ];
  }

  List<Widget> _sendPackage() {
    final begin = _step == _Step.beginPackage;
    final name = begin ? 'replacement request' : 'final approval';
    final package = _package!;
    return [
      _title(
        begin ? 'Submit the replacement request' : 'Submit final approval',
      ),
      if (!begin)
        Text(
          'Attempt ${_alert!.attempt} · Submit after '
          '${_alert!.eligible.toIso8601String()} (UTC). Final approval '
          'requires another fresh Discord sign-in.',
        )
      else
        Text(
          'Attempt ${_plan!.attempt} · ${_plan!.days}-day wait. If already '
          'submitted, review the same request to retrieve the latest status.',
        ),
      Text(
        'Sign in with the linked Discord account. Paste the $name only under '
        '“Replace a lost code”. Compare these IDs before sharing the network '
        'directory, including member names, device changes and message headers.',
      ),
      Text(
        'Network:\n${package.network}\nAccount:\n${package.account}\n'
        'Initiating device:\n${package.device}',
        textDirection: TextDirection.ltr,
        style: Lalia.mono,
      ),
      Text(_peer.recoveryPage.toString(), textDirection: TextDirection.ltr),
      _actions([
        _button('Open in browser', _openRecoveryPage),
        _button(
          'Copy $name',
          () => _copy(package, 'Package', to: 'this recovery page only'),
          primary: true,
        ),
      ]),
      const Text(
        'Paste the complete signed status back here. Keep it and the same '
        'code until installation succeeds.',
      ),
      _actions([
        _button('Paste status', _pasteStatus),
        _button('Catch up directory', _catchUp),
        _backToAlerts(),
      ]),
    ];
  }

  List<Widget> _content() => switch (_step) {
    _Step.installed => [
      _actions([
        _button('Open chat', _open, primary: true, focus: true),
        if (_canRegister)
          _button('Invite a member', () => setState(() => _go(_Step.signup))),
        _button('Manage devices', _manageDevices),
        ?_connections(),
      ]),
      const Divider(),
      _group(Icons.key, 'Account recovery'),
      _actions([
        if (_peer case NetworkDevices owner)
          _button('Replace account key', () => _reviewKey(owner)),
        _button('Replacement alerts', _showAlerts),
        _button(
          'Unlock earlier messages',
          () => setState(() => _go(_Step.unlock)),
        ),
        _button(
          'Check recovery code',
          () => setState(() => _go(_Step.recovery)),
        ),
        _button(
          'Help recover an account',
          () => setState(() => _go(_Step.help)),
        ),
        _button('Resume recovery reply', _resumeReply),
        if (widget.onNewFolder case final choose?)
          _button(
            'Choose an empty folder…',
            () => _run(
              choose,
              (_) {},
              'Choose an empty folder outside this profile.',
            ),
          ),
      ]),
    ],
    _Step.start => [
      _title('Set up this device'),
      if (_peer case SignInCapable peer when peer.canSignIn)
        _choice(
          Icons.login,
          'Sign in',
          'Add this device to your linked account using Discord in your browser.',
          () => _signIn(peer),
          focus: true,
        ),
      if (_canRegister)
        _choice(
          Icons.group_add_outlined,
          'Register',
          'Join with an invitation link or your Discord server role.',
          () => setState(() => _go(_Step.signup)),
          focus: !_canSignIn,
        )
      else if (_peer is SignupCapable)
        const Text(
          'Registration needs the configured auth.wilk.dev service and public key.',
        ),
      _choice(
        Icons.key,
        'Replace a lost device',
        'Use your offline recovery code with help from a trusted network member.',
        () => setState(() => _go(_Step.replace)),
      ),
      if (widget.onDemo case final demo?) ...[
        const Divider(),
        _choice(
          Icons.preview_outlined,
          'Try the offline demo',
          'Explore a simulated chat. No account or peers. Nothing is saved when you close the demo.',
          () => _run(demo, (_) {}, 'Could not start the offline demo.'),
        ),
      ],
    ],
    _Step.signIn => [
      if (_busy)
        _title('Adding this device…')
      else if (_peer case SignInCapable peer when peer.canSignIn) ...[
        _title('Finish adding this device'),
        const Text('Sign in to the same account to continue.'),
        _button(
          'Continue sign-in',
          () => _signIn(peer),
          primary: true,
          focus: true,
        ),
      ] else
        const Text(
          'Reopen with the original sign-in service and key to finish adding this device.',
        ),
    ],
    _Step.signup => [
      _title('Membership request pending'),
      const Text(
        'Reopen this profile with the original auth.wilk.dev service and public key.',
      ),
    ],
    _Step.address => [
      _title('Set up the replacement device'),
      const Text('Your helper will receive this address.'),
      DeviceAddressField(
        controller: _address,
        busy: _busy,
        submit: _submitAddress,
        pick: switch (_peer) {
          LocalAddressPicker picker => () => _run(
            picker.localAddress,
            (value) => _address.text = value,
            'Could not choose a local port. Enter an address manually.',
          ),
          _ => null,
        },
      ),
      _actions([
        _button('Generate new code', _submitAddress, primary: true),
        _button('Back', () => setState(() => _go(_Step.devices))),
      ]),
    ],
    _Step.earlierTrial => [
      _title('Unfinished trial pairing'),
      const Text(
        'Keep this folder. To add this device, choose a new folder and sign in with Discord in your browser.',
      ),
    ],
    _Step.recovery || _Step.unlock => [
      if (_step == _Step.unlock) ...[
        _title('Unlock earlier messages'),
        const Text(
          'Paste or type your recovery code to save the history keys on '
          'this device. Lalia won’t save or send your code. Your other '
          'devices stay signed in.',
        ),
      ] else ...[
        _title('Check your backup keys'),
        const Text(
          'Close chat first. Use any active device with up-to-date account '
          'information. Paste or type all 56 characters from your saved copy. '
          'Spaces or hyphens between groups are optional.',
        ),
      ],
      _secretField(_entry, 'Recovery code', submit: _checkCode),
      _actions([
        _button(
          _step == _Step.unlock ? 'Unlock' : 'Check code',
          _checkCode,
          primary: true,
        ),
        _button('Back to setup', () => setState(() => _go(_Step.installed))),
      ]),
    ],
    _Step.keyReview => [
      _title('Check your active devices'),
      if (_keyChange!.review.fingerprint case final fingerprint?)
        Text(fingerprint, style: Lalia.mono),
      for (final endpoint in _keyChange!.review.devices.keys)
        Text(
          '${endpoint == _keyChange!.review.local ? "This device" : "Other device"}:\n$endpoint',
          style: Lalia.mono,
        ),
      if (_keyChange!.review.finishKey) ...[
        const Text(
          'The signed change is saved on this device. Finish the same change. '
          'You may need to be online to confirm it.',
        ),
        _button(
          'Finish saving key',
          () => _installKey(
            () => _keyChange!.owner.finishAccountKey(_keyChange!.review),
          ),
          primary: true,
        ),
      ] else ...[
        const Text(
          'All listed devices will keep access to earlier and future messages. If you lost another device, remove it in Manage devices and sync chat first. '
          'Go online to confirm the change. Both codes stay on this device.',
        ),
        _button('Generate replacement code', _generateCode, primary: true),
      ],
      _button('Back to setup', () => setState(() => _go(_Step.installed))),
    ],
    _Step.keyInstalled => [
      _title('Account key saved'),
      const Text(
        'Check your new recovery code, then open chat to share the change. Removed devices stay removed.',
      ),
      _button('Back to setup', () => setState(() => _go(_Step.installed))),
    ],
    _Step.writeCode => [
      _title('Save all 14 groups'),
      const Text(
        'This new code is shown only once. Keep it safe, separate from '
        'this device and your archives. It is not enrolled yet.',
      ),
      GeneratedRecoveryCode(_newCode!, busy: _busy),
      _actions([
        _button('I saved the code', () {
          unawaited(clearRecoveryClipboard(_newCode!));
          setState(
            () => _go(_plan == null ? _Step.enterCode : _Step.beginCode),
          );
        }, primary: true),
        _button('Discard code', () {
          unawaited(clearRecoveryClipboard(_newCode!));
          _discardCode();
        }),
      ]),
    ],
    _Step.enterCode => [
      _title('Enter your old and new codes'),
      const Text(
        'Paste or type all 56 characters of each code. Spaces or hyphens '
        'between groups are optional.',
      ),
      _secretField(_previous, 'Old code'),
      _secretField(_entry, 'New code', autofocus: false),
      const Text(
        'This replaces the account root and recovery code. Retired devices '
        'lose future access but may keep earlier messages and keys.',
      ),
      if (_keyChange != null)
        const Text(
          'All reviewed devices will keep access. No device will be added.',
        )
      else if (_survivors.isEmpty)
        const Text('All old devices will retire.')
      else
        for (final endpoint in _survivors)
          Text('Keep:\n$endpoint', style: Lalia.mono),
      _actions([
        _button(
          _keyChange == null ? 'Recover account' : 'Replace account key',
          _recover,
          primary: true,
        ),
        _button('Cancel', _discardCode),
      ]),
    ],
    _Step.recoveryDone || _Step.unlocked => [
      _title(
        _step == _Step.unlocked ? 'History keys saved' : 'Backup keys verified',
      ),
      _actions([
        _button(
          'Back to setup',
          () => setState(() => _go(_Step.installed)),
          focus: true,
        ),
        _button('Open chat', _open),
      ]),
    ],
    _Step.alerts ||
    _Step.requestCopied ||
    _Step.deviceCancellation => _alerts(),
    _Step.catchUp => _directoryExchange(_scope!),
    _Step.confirmDirectory => [
      _title('Merge this directory?'),
      const Text(
        'Lalia will check the network pin and signatures before adding '
        'changes to this profile. Your local directory history and chats '
        'are kept. A signed change can revoke this device and stop syncing.',
      ),
      const Text(
        'Even a signed directory can be out of date. It does not confirm '
        'the latest replacement status.',
      ),
      _actions([
        _button('Merge directory', _mergeDirectory, primary: true),
        _button('Back to alerts', _showAlerts),
      ]),
    ],
    _Step.replacementPlan => _replacementPlan(_plan!),
    _Step.beginCode ||
    _Step.approveCode ||
    _Step.installCode => _replacementCode(),
    _Step.beginPackage || _Step.approvalPackage => _sendPackage(),
    _Step.replacementInstalled => [
      _title('Replacement installed on this device'),
      const Text(
        'Open chat to sync. Keep the new code offline. Check it on '
        'another synced device before destroying any old copy.',
      ),
      _actions([
        _button('Open chat', _open, primary: true),
        _button(
          'Check recovery code',
          () => setState(() => _go(_Step.recovery)),
        ),
        _button('Back to setup', () => setState(() => _go(_Step.installed))),
      ]),
    ],
    _Step.stopWithCode => [
      _title('Request cancellation without Discord'),
      Text(
        'Type your old recovery code here to sign a request to stop '
        'attempt ${_alert!.attempt}.',
      ),
      Text(
        _peer.canSendStop
            ? 'Send the signed request directly to the configured service '
                  'or copy it to submit yourself.'
            : 'Copy the signed request and submit it to the service.',
      ),
      _secretField(
        _entry,
        'Old recovery code',
        submit: _peer.canSendStop ? null : _copyCancellation,
      ),
      _actions([
        if (_peer.canSendStop)
          _button(
            'Send cancellation request',
            _sendCancellation,
            primary: true,
          ),
        _button(
          'Copy cancellation request',
          _copyCancellation,
          primary: !_peer.canSendStop,
        ),
        _button('Back', () => setState(() => _go(_Step.alerts))),
      ]),
    ],
    _Step.help => [
      _title('Help recover an account'),
      const Text(
        'Use an up-to-date device that will stay active. Close chat first. '
        'Never ask for a recovery code.',
      ),
      _actions([_button('Choose a member', _chooseMember, primary: true)]),
      const Text('Or enter a full device endpoint for the lost account.'),
      TextField(
        controller: _endpoint,
        readOnly: _busy,
        autocorrect: false,
        enableSuggestions: false,
        enableIMEPersonalizedLearning: false,
        textDirection: TextDirection.ltr,
        inputFormatters: [
          TextInputFormatter.withFunction(
            (before, after) =>
                RegExp(r'^[0-9a-fA-F]{0,64}$').hasMatch(after.text)
                ? after
                : before,
          ),
        ],
        onSubmitted: (_) => _help(),
        decoration: const InputDecoration(
          labelText: 'Endpoint',
          border: OutlineInputBorder(),
        ),
      ),
      _actions([
        _button('Create recovery offer', _help),
        _button('Back to setup', () => setState(() => _go(_Step.installed))),
      ]),
      const Text('Already sent an offer? Continue with the signed reply.'),
      _actions([_button('Paste recovery reply', _pasteReply)]),
    ],
    _Step.chooseMember => [
      _title('Choose a member'),
      const Text(
        'Names can be copied. Check the public fingerprint starting with L- '
        'with the owner before sharing an offer. Never ask for their secret code.',
      ),
      _actions([_button('Back', () => setState(() => _go(_Step.help)))]),
      if (_members.isEmpty)
        const Text('No accounts with recovery available in this directory.')
      else
        SizedBox(
          height: MediaQuery.sizeOf(context).height * 0.55,
          child: ListView.builder(
            primary: false,
            itemCount: _members.length,
            itemBuilder: (context, i) {
              final member = _members[i];
              final name = member.name;
              return OutlinedButton(
                style: _style,
                onPressed: _busy ? null : () => _help(member),
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    if (name.localLabel case final label?)
                      Text('Your label: \u2068$label\u2069')
                    else if (name.selfName case final claim?)
                      Text('Self-set name: \u2068$claim\u2069')
                    else
                      const Text('Unnamed member'),
                    Text(
                      member.fingerprint,
                      textDirection: TextDirection.ltr,
                      style: Lalia.mono,
                    ),
                  ],
                ),
              );
            },
          ),
        ),
    ],
    _Step.sendRecoveryOffer => [
      _title('Send the recovery offer'),
      const Text(
        'Verify the account owner in person or on a trusted call. Compare '
        'these details with the replacement device over that same channel.',
      ),
      ..._details(_review!),
      _actions([
        _button(
          'Copy recovery offer',
          () => _copy(_review!.offer, 'Offer', to: 'the account owner'),
          primary: true,
        ),
        _button('Paste recovery reply', _pasteReply),
        _button('Back to setup', () => setState(() => _go(_Step.installed))),
      ]),
    ],
    _Step.acceptRecovery => [
      _title('Accept the replacement device?'),
      const Text(
        'Confirm the reply came from the account owner. Accepting updates '
        'this profile. Opening chat shares the '
        'change with the network. Unselected devices retire.',
      ),
      ..._replyDetails(_reply!),
      _actions([
        _button('Accept recovery', _acceptRecovery, primary: true),
        _button(
          'Back',
          () => setState(() {
            _reply = null;
            _go(_review == null ? _Step.help : _Step.sendRecoveryOffer);
          }),
        ),
      ]),
    ],
    _Step.accepted => [
      _title('Recovery accepted'),
      const Text('Tell the account owner. Open chat on both devices to sync.'),
      _actions([
        _button('Open chat', _open, primary: true, focus: true),
        ?_connections(),
      ]),
    ],
    _Step.replace => [
      _title('Replace a lost device'),
      const Text(
        'Use the offline code you saved at sign-up, or the latest replacement '
        'if you have recovered this account before.',
      ),
      const Text(
        'Ask a trusted, up-to-date network member to choose “Help recover '
        'an account” and send you a recovery offer. Use an empty profile '
        'here. Only enter codes on this device.',
      ),
      _actions([
        _button(
          'Paste recovery offer',
          _pasteRecoveryOffer,
          primary: true,
          focus: true,
        ),
        _button('Back', () => setState(() => _go(_Step.start))),
      ]),
    ],
    _Step.reviewRecovery => [
      _title('Verify the network and account'),
      if (_review!.fingerprint != null)
        const Text(
          'Match all six groups of the account fingerprint with your offline '
          'copy. If you didn’t record it, verify the full network pin and '
          'account against independent records.',
        )
      else
        const Text(
          'Compare the full network pin and account with trusted records.',
        ),
      const Text(
        'Check the helper and latest roster tip in person or on a separate '
        'trusted call. Stop if anything differs or may be out of date.',
      ),
      ..._details(_review!),
      _actions([
        _button(
          'I verified these details',
          () => setState(() => _go(_Step.devices)),
          primary: true,
        ),
        _button('Back', () => setState(() => _go(_Step.replace))),
      ]),
    ],
    _Step.devices => _devices(_review!),
    _Step.sendReply => [
      _title('Send the signed recovery reply'),
      const Text(
        'This is the saved reply from this replacement device. Keep the new code '
        'offline. Ask the same helper to accept your reply before opening '
        'chat on both devices. Messages can sync from peers that kept them.',
      ),
      const Text(
        'After the replacement syncs and you verify the new code, destroy '
        'all copies of the old code. Using it again can freeze your account.',
      ),
      const Text(
        'If interrupted, choose “Resume recovery reply” in setup. '
        'Do not repeat recovery.',
      ),
      ..._replyDetails(_reply!),
      _actions([
        _button(
          'Copy recovery reply',
          () => _copy(_reply!.message, 'Reply', to: 'your helper'),
          primary: true,
          focus: true,
        ),
        _button('Open chat', _open),
        ?_connections(),
        _button('Back to setup', () => setState(() => _go(_Step.installed))),
      ]),
    ],
  };

  @override
  Widget build(BuildContext context) {
    if (_signup case final signup?
        when _step == _Step.signup && signup.canRegister) {
      return NetworkSignupScreen(
        signup: signup,
        onNewFolder: widget.onNewFolder,
        onBack: () => setState(() {
          _installed = false;
          _go(_Step.start);
        }),
        onReady: () => setState(() {
          _installed = true;
          _go(_Step.installed);
        }),
      );
    }
    final paste = switch (_step) {
      _Step.catchUp => _pasteDirectory,
      _Step.alerts ||
      _Step.requestCopied ||
      _Step.deviceCancellation ||
      _Step.replacementPlan ||
      _Step.beginPackage ||
      _Step.approvalPackage => _pasteStatus,
      _Step.replace => _pasteRecoveryOffer,
      _Step.sendRecoveryOffer => _pasteReply,
      _ => null,
    };
    return NetworkSetupPanel(
      key: ValueKey((_step, _connection != null)),
      paste: _connection == null ? paste : null,
      section: _section.title,
      note: _section.note,
      profile: _peer.profile,
      busy: _busy,
      error: _error,
      notice: _notice,
      children: [
        if (_signInBrowser case final browser?) ...[
          _title('Continue in your browser'),
          OutlinedButton(
            onPressed: browser.cancelSignIn,
            child: const Text('Cancel sign-in'),
          ),
        ] else if ((_connection, _peer) case (
          final settings?,
          NetworkConnections peer,
        ))
          NetworkConnectionEditor(
            settings: settings,
            peer: peer,
            onBack: (saved) => setState(() {
              _connection = null;
              if (saved) {
                _notice =
                    'Connection saved for this device. Open chat to connect.';
              }
            }),
          )
        else
          ..._content(),
      ],
    );
  }

  _Section get _section =>
      _connection == null ? _currentSection : _Section.connection;

  _Section get _currentSection => switch (_step) {
    _Step.start || _Step.signIn || _Step.signup => _Section.setup,
    _Step.installed || _Step.earlierTrial => _Section.setup,
    _Step.writeCode ||
    _Step.enterCode when _keyChange != null => _Section.check,
    _Step.keyReview ||
    _Step.keyInstalled ||
    _Step.recovery ||
    _Step.recoveryDone ||
    _Step.unlock ||
    _Step.unlocked => _Section.check,
    _Step.writeCode when _plan != null => _Section.alerts,
    _Step.alerts ||
    _Step.catchUp ||
    _Step.confirmDirectory ||
    _Step.replacementPlan ||
    _Step.beginCode ||
    _Step.approveCode ||
    _Step.installCode ||
    _Step.beginPackage ||
    _Step.approvalPackage ||
    _Step.replacementInstalled ||
    _Step.deviceCancellation ||
    _Step.stopWithCode ||
    _Step.requestCopied => _Section.alerts,
    _Step.address ||
    _Step.writeCode ||
    _Step.enterCode ||
    _Step.reviewRecovery ||
    _Step.devices ||
    _Step.help ||
    _Step.chooseMember ||
    _Step.sendRecoveryOffer ||
    _Step.acceptRecovery ||
    _Step.accepted ||
    _Step.replace ||
    _Step.sendReply => _Section.recovery,
  };
}
