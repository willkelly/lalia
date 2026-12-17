import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../core/network_connection.dart';
import '../core/network_pairing.dart';
import '../core/network_signup.dart';
import '../core/setup.dart';
import 'account_fingerprint.dart';
import 'launch.dart';
import 'network_setup_panel.dart';
import 'theme.dart';

/// Provision a stopped profile. Return to the launcher only for a confirmed
/// empty profile ([onBack]) or an installed account ([onReady]).
class NetworkSignupScreen extends StatefulWidget {
  const NetworkSignupScreen({
    super.key,
    required this.signup,
    required this.onBack,
    required this.onReady,
  });

  final NetworkSignup signup;
  final VoidCallback onBack, onReady;

  @override
  State<NetworkSignupScreen> createState() => _NetworkSignupScreenState();
}

enum _Step {
  check,
  start,
  details,
  challenge,
  receipt,
  generate,
  write,
  retype,
  pending,
  reviewInvitation,
  joined,
  member,
  reviewRequest,
  invited,
}

class _NetworkSignupScreenState extends State<NetworkSignupScreen> {
  NetworkSignup get _peer => widget.signup;
  _Step _step = _Step.check;
  final _address = TextEditingController();
  final _name = TextEditingController();
  final _entry = TextEditingController();
  SignupPin? _pin;
  SignupContact? _request, _invitation;
  EnrollmentService? _service;
  String? _enrollmentRequest, _receipt;
  RecoveryCode? _code;
  String? _fingerprint;
  bool _created = false;
  bool _busy = false;
  String? _error, _notice;

  @override
  void initState() {
    super.initState();
    _resume();
  }

  @override
  void dispose() {
    _address.dispose();
    _name.dispose();
    _entry.dispose();
    super.dispose();
  }

  void _go(_Step next) {
    if (_step == _Step.retype) _entry.clear();
    if (next != _Step.write && next != _Step.retype) _code = null;
    _error = _notice = null;
    _step = next;
  }

  Future<void> _run<T>(
    Future<T> Function() operation,
    ValueChanged<T> success,
    String failure, {
    bool recheck = false,
  }) async {
    if (_busy) return;
    setState(() {
      _busy = true;
      _error = _notice = null;
    });
    final T result;
    try {
      result = await operation();
    } on Exception catch (error) {
      if (mounted) {
        setState(() {
          _busy = false;
          // The profile may have been committed before we lost stdout.
          if (recheck) _go(_Step.check);
          _error = error is EnrollmentConfigurationFailure
              ? error.reason
              : failure;
        });
      }
      return;
    }
    if (!mounted) return;
    setState(() {
      _busy = false;
      success(result);
    });
  }

  void _resume() => _run(
    () async {
      final status = await _peer.status();
      return (
        status,
        service: switch (status) {
          SignupProfile.empty || SignupProfile.enrolling => _peer.enrollment,
          _ => null,
        },
        enrollment: status == SignupProfile.enrolling
            ? await _peer.pendingEnrollment()
            : null,
        request: status == SignupProfile.requested
            ? await _peer.pending()
            : null,
      );
    },
    (result) {
      _pin = null;
      _service = result.service;
      _enrollmentRequest = result.enrollment;
      _receipt = null;
      _request = result.request;
      _go(switch (result.$1) {
        SignupProfile.empty => _Step.start,
        SignupProfile.enrolling => _Step.receipt,
        SignupProfile.requested => _Step.pending,
        SignupProfile.installed => _Step.member,
      });
    },
    'Could not read this profile. Close any other app using it and check '
    'the original recovery settings. Use an empty directory for a new account.',
  );

  void _copy(String label, String json) => _run(
    () => Clipboard.setData(ClipboardData(text: json)),
    (_) => _notice = '$label copied. Send it over a trusted channel.',
    'Clipboard unavailable. Try copying again.',
  );

  void _copyPin() => _run(
    () async {
      final pin = _pin ?? await _peer.pin();
      await Clipboard.setData(ClipboardData(text: pin.json));
      return pin;
    },
    (pin) {
      _pin = pin;
      _notice = 'Network pin copied. Compare all six groups with your guest.';
    },
    'Could not copy the network pin. Check the profile and clipboard.',
  );

  void _paste<T>(String label, T Function(String) parse, ValueChanged<T> use) =>
      _run(
        () async {
          final text = (await Clipboard.getData(Clipboard.kTextPlain))?.text;
          if (text == null) throw const FormatException();
          return parse(text);
        },
        use,
        'Copy the complete $label JSON and paste it again.',
      );

  void _pastePin() => _paste('network pin', SignupPin.new, (pin) {
    _pin = pin;
    _go(_Step.details);
  });

  void _pasteInvitation() =>
      _paste('invitation', SignupContact.invitation, (value) {
        _invitation = value;
        _go(_Step.reviewInvitation);
      });

  void _pasteRequest() => _paste('request', SignupContact.request, (value) {
    _request = value;
    _go(_Step.reviewRequest);
  });

  void _details() {
    if (_busy || _step != _Step.details) return;
    if (routeScope(_address.text.trim()) == null) {
      setState(
        () =>
            _error = 'Enter IPv4:port or [IPv6]:port with a nonzero UDP port.',
      );
      return;
    }
    if (_name.text.isNotEmpty && !validAccountName(_name.text)) {
      setState(
        () => _error =
            'Use up to 128 UTF-8 bytes and single spaces between words.',
      );
      return;
    }
    if (_service != null) {
      setState(() => _go(_Step.challenge));
    } else {
      _generate();
    }
  }

  void _openPage() => _run(() => launchExternal(_service!.page), (opened) {
    if (!opened) _error = _browserFailure;
  }, _browserFailure);

  static const _browserFailure =
      'Could not open your browser. Open the address above manually.';

  void _pasteChallenge() => _paste(
    'challenge',
    _service!.challenge,
    (challenge) => _run(
      () => _peer.prepareEnrollment(
        _address.text.trim(),
        challenge,
        pin: _pin,
        name: _name.text.isEmpty ? null : _name.text,
      ),
      (request) {
        _enrollmentRequest = request;
        _go(_Step.receipt);
      },
      'Could not confirm enrollment. Check the profile, service key and '
      'challenge from your own sign-in.',
      recheck: true,
    ),
  );

  void _copyEnrollment() => _run(
    () => Clipboard.setData(ClipboardData(text: _enrollmentRequest!)),
    (_) => _notice = 'Paste this request only on your recovery page.',
    'Clipboard unavailable. Try copying again.',
  );

  void _renewEnrollment() {
    final draft = _enrollmentRequest;
    if (draft == null) return;
    _paste(
      'new challenge',
      (text) => _service!.challenge(text, previousRequest: draft),
      (challenge) => _run(
        () => _peer.renewEnrollment(challenge),
        (request) {
          _receipt = null;
          _enrollmentRequest = request;
          _notice = 'Request refreshed. Copy it again for your new sign-in.';
        },
        'Could not confirm the new challenge. Check the profile to see '
        'which request was saved.',
        recheck: true,
      ),
    );
  }

  void _pasteReceipt() => _paste(
    'receipt for this signup',
    (text) => _service!.receipt(text, request: _enrollmentRequest),
    (receipt) {
      _receipt = receipt;
      _go(_enrollmentRequest == null ? _Step.retype : _Step.generate);
    },
  );

  void _generate() {
    _run(
      _peer.recoveryCode,
      (code) {
        _code = code;
        _go(_Step.write);
      },
      'Could not generate a recovery code. Check your peer program.',
    );
  }

  // This read follows a committed signup. Losing the answer must never
  // suggest creating another account or repeating a signed operation.
  Future<String?> _readFingerprint() async {
    try {
      return await _peer.accountFingerprint();
    } on Exception {
      return null;
    }
  }

  void _submit() {
    if (_busy || _step != _Step.retype) return;
    final code = RecoveryCode.parse(_entry.text);
    _entry.clear();
    if (code == null || (!_retrySigned && code.printed != _code?.printed)) {
      setState(
        () =>
            _error = 'That does not match. Check all 14 groups and try again.',
      );
      return;
    }
    _code = null;
    final address = _address.text.trim();
    final name = _name.text.isEmpty ? null : _name.text;
    const failure =
        'Could not confirm signup. Keep your offline copy and '
        'check the profile before starting again.';
    _run(
      () async {
        final result = await switch ((_service, _pin)) {
          (EnrollmentService(), _) => _peer.finishEnrollment(_receipt!, code),
          (_, final pin?) => _peer.request(address, pin, code, name: name),
          _ => _peer.create(address, code, name: name),
        };
        return (result, result is SignupPin ? await _readFingerprint() : null);
      },
      (reply) {
        final (result, fingerprint) = reply;
        _receipt = _enrollmentRequest = null;
        switch (result) {
          case SignupContact():
            _request = result;
            _go(_Step.pending);
          case SignupPin():
            _created = true;
            _fingerprint = fingerprint;
            _pin = result;
            _go(_Step.member);
            _notice = 'Network created. Keep your recovery code offline.';
        }
      },
      _service == null
          ? failure
          : 'Signup not confirmed. Keep the original receipt and paper code. '
                'Check the profile before retrying.',
      recheck: true,
    );
  }

  bool get _retrySigned => _service != null && _enrollmentRequest == null;

  Widget _discard() =>
      _back(_service == null ? _Step.details : _Step.generate, 'Discard code');

  void _invite() => _run(
    () => _peer.invite(_request!),
    (invitation) {
      _invitation = invitation;
      _go(_Step.invited);
    },
    'Could not confirm the invitation. Check the request and profile. '
    'The account may already have been admitted.',
  );

  void _join() => _run(
    () async {
      await _peer.join(_invitation!);
      return _readFingerprint();
    },
    (fingerprint) {
      _fingerprint = fingerprint;
      _go(_Step.joined);
    },
    'Could not confirm membership. Check the profile, then paste the '
    'invitation for your saved request again if needed.',
    recheck: true,
  );

  Widget _button(String label, VoidCallback action, {bool primary = false}) {
    const style = ButtonStyle(
      shape: WidgetStatePropertyAll(
        RoundedRectangleBorder(
          borderRadius: BorderRadius.all(Radius.circular(Lalia.radius)),
        ),
      ),
    );
    final run = _busy ? null : action;
    return primary
        ? FilledButton(style: style, onPressed: run, child: Text(label))
        : OutlinedButton(style: style, onPressed: run, child: Text(label));
  }

  Widget _actions(List<Widget> children) =>
      Wrap(spacing: Lalia.gap, runSpacing: Lalia.gap, children: children);

  Widget _back(_Step step, [String label = 'Back']) =>
      _button(label, () => setState(() => _go(step)));

  Widget _title(String text) => Semantics(
    header: true,
    child: Text(
      text,
      style: const TextStyle(fontSize: 21, fontWeight: FontWeight.bold),
    ),
  );

  Widget _id(String label, String comparison, String value) => Text(
    '$label\n$comparison\n\nFull ID:\n$value',
    textDirection: TextDirection.ltr,
    style: Lalia.mono.copyWith(fontSize: 14),
  );

  Widget _contact(SignupContact contact) =>
      _id('Contact: ${contact.address}', contact.comparison, contact.endpoint);

  List<Widget> _paperRecord() => [
    if (_fingerprint case final fingerprint?) ...[
      AccountFingerprint(fingerprint, busy: _busy),
      const Text(
        'Save this fingerprint to check your account and network on a '
        'replacement device.',
      ),
    ] else
      const Text(
        'Account saved, but the fingerprint is unavailable. Open Devices '
        'in setup later to record it.',
      ),
  ];

  Widget _nameField() => TextField(
    controller: _name,
    readOnly: _busy,
    autocorrect: false,
    enableSuggestions: false,
    enableIMEPersonalizedLearning: false,
    inputFormatters: [
      // A repeated paste of the pin must not end up in a public display name.
      TextInputFormatter.withFunction(
        (before, after) => after.text.contains('{') ? before : after,
      ),
    ],
    decoration: const InputDecoration(
      labelText: 'Display name (optional)',
      border: OutlineInputBorder(),
      filled: true,
      isDense: true,
    ),
  );

  List<Widget> _content() => switch (_step) {
    _Step.check => [
      _title('Check this profile'),
      // A failed command may have saved a request or installed an account.
      // Don't return to the launcher's previous state until we know which.
      if (!_busy) _actions([_button('Check profile', _resume, primary: true)]),
    ],
    _Step.start => [
      _title('Create your account'),
      const Text(
        'Start a new network or ask a member for the network pin over a '
        'trusted channel. You’ll get your own recovery code in either case.',
      ),
      _actions([
        _button(
          'Start a network',
          () => setState(() {
            _pin = null;
            _go(_Step.details);
          }),
          primary: true,
        ),
        _button('Paste network pin', _pastePin),
        _button('Back', widget.onBack),
      ]),
    ],
    _Step.details => [
      _title(_pin == null ? 'Start a network' : 'Request membership'),
      if (_pin case final pin?)
        _id(
          'Compare all six groups with your inviter on a separate call:',
          pin.comparison,
          pin.genesis,
        ),
      DeviceAddressField(
        controller: _address,
        busy: _busy,
        pick: switch (_peer) {
          LocalAddressPicker picker => () => _run(
            picker.localAddress,
            (value) => _address.text = value,
            'Could not choose a local port. Enter an address manually.',
          ),
          _ => null,
        },
      ),
      const Text('Your display name will be public in the network.'),
      _nameField(),
      _actions([
        _button(
          _service == null ? 'Generate recovery code' : 'Link recovery',
          _details,
          primary: true,
        ),
        _back(_Step.start),
      ]),
    ],
    _Step.challenge => [
      _title('Link recovery with Discord'),
      const Text(
        'The recovery service will know which Discord account belongs to '
        'this network account. Sign in with your own account in the browser, '
        'then copy the challenge JSON from that page. Keep the page open.',
      ),
      Text(_service!.page.toString(), textDirection: TextDirection.ltr),
      _actions([
        _button('Open in browser', _openPage, primary: true),
        _button('Paste challenge', _pasteChallenge),
        _back(_Step.details),
      ]),
    ],
    _Step.receipt => [
      _title('Finish recovery enrollment'),
      Text(_service!.page.toString(), textDirection: TextDirection.ltr),
      if (_enrollmentRequest != null) ...[
        const Text(
          'Paste the enrollment request only into the recovery page for '
          'the same sign-in. Copy the receipt JSON back here. Save the '
          'receipt until signup finishes. Never enter a recovery code online.',
        ),
        _actions([
          _button('Copy enrollment request', _copyEnrollment, primary: true),
          _button('Paste receipt', _pasteReceipt),
        ]),
        const Text(
          'Lost the receipt? First sign in with the original Discord account '
          'and resubmit the original request unchanged.',
        ),
        const Text(
          'If the 10-minute challenge expired before linking, sign in again '
          'with that account and copy a new challenge. Pasting it here '
          'replaces the saved request.',
        ),
        _actions([
          _button('Open in browser', _openPage),
          _button('Paste new challenge', _renewEnrollment),
        ]),
      ] else ...[
        const Text(
          'This signup is already signed. Paste the original receipt, then '
          'enter the same recovery code from your paper copy.',
        ),
        _actions([
          _button('Paste receipt', _pasteReceipt, primary: true),
          _button('Check profile', _resume),
        ]),
      ],
    ],
    _Step.generate => [
      _title('Save an offline recovery code'),
      const Text(
        'Generate a fresh code in private. The peer will verify the receipt '
        'when you finish signup. Keep the receipt and code until then.',
      ),
      _actions([
        _button('Generate recovery code', _generate, primary: true),
        _back(_Step.receipt),
      ]),
    ],
    _Step.write => [
      _title('Write down all 14 groups'),
      const Text(
        'This recovery code is shown only once. Write it on paper and keep '
        'it offline, separate from your profile and archives. Never share it, '
        'even with the person inviting you.',
      ),
      Text(
        _code!.printed.replaceAll('-', ' '),
        textDirection: TextDirection.ltr,
        style: Lalia.mono.copyWith(fontSize: 20, color: Lalia.accent),
      ),
      _actions([
        _button(
          'Hide and retype',
          () => setState(() => _go(_Step.retype)),
          primary: true,
        ),
        _discard(),
      ]),
    ],
    _Step.retype => [
      _title(
        _retrySigned
            ? 'Enter the original recovery code'
            : 'Retype your recovery code',
      ),
      const Text(
        'Type all 56 characters from your offline copy. Spaces or hyphens '
        'between groups are optional.',
      ),
      TextField(
        controller: _entry,
        readOnly: _busy,
        autofocus: true,
        obscureText: true,
        enableInteractiveSelection: false,
        autofillHints: null,
        autocorrect: false,
        enableSuggestions: false,
        enableIMEPersonalizedLearning: false,
        textDirection: TextDirection.ltr,
        style: Lalia.mono,
        onChanged: (_) => setState(() => _error = null),
        onSubmitted: (_) => _submit(),
        decoration: InputDecoration(
          labelText: 'Recovery code',
          counterText:
              '${_entry.text.replaceAll(RegExp('[ -]'), '').length}/56',
          border: const OutlineInputBorder(),
        ),
      ),
      _actions([
        _button(
          _service != null
              ? 'Finish signup'
              : _pin == null
              ? 'Create network'
              : 'Create request',
          _submit,
          primary: true,
        ),
        if (_retrySigned) _back(_Step.receipt) else _discard(),
      ]),
    ],
    _Step.pending => [
      _title('Send your membership request'),
      const Text(
        'Send the request to your inviter and confirm your address and '
        'endpoint with them. Keep your recovery code offline. You can '
        'reopen this profile later to paste their invitation.',
      ),
      _contact(_request!),
      _actions([
        _button(
          'Copy request',
          () => _copy('Request', _request!.json),
          primary: true,
        ),
        _button('Paste invitation', _pasteInvitation),
      ]),
    ],
    _Step.reviewInvitation => [
      _title('Check your inviter'),
      const Text(
        'Compare the address and all six groups with your inviter on a '
        'separate call before joining.',
      ),
      _contact(_invitation!),
      _actions([
        _button('Join network', _join, primary: true),
        _back(_Step.pending),
      ]),
    ],
    _Step.joined => [
      _title('You joined the network'),
      const Text(
        'Keep your recovery code offline and your profile directory private.',
      ),
      ..._paperRecord(),
      _actions([_button('Done', widget.onReady, primary: true)]),
    ],
    _Step.member => [
      if (_created) ...[..._paperRecord(), const Divider()],
      _title('Invite a member'),
      const Text(
        'Send the network pin over a trusted channel. Ask the guest to '
        'make their own account and send you their membership request.',
      ),
      if (_pin case final pin?) _id('Network pin', pin.comparison, pin.genesis),
      _actions([
        _button('Copy network pin', _copyPin, primary: true),
        _button('Paste request', _pasteRequest),
        _button('Done', widget.onReady),
      ]),
    ],
    _Step.reviewRequest => [
      _title('Check the guest’s request'),
      const Text(
        'Compare the address and all six groups with your guest on a separate call. '
        'Inviting admits the account immediately. The new member can read '
        'both channels, including retained posts.',
      ),
      _contact(_request!),
      _actions([
        _button('Invite member', _invite, primary: true),
        _back(_Step.member),
      ]),
    ],
    _Step.invited => [
      _title('Member admitted'),
      const Text(
        'Send the invitation and confirm your address and endpoint with your '
        'guest. Keep this window open until they join so you can copy it again.',
      ),
      _contact(_invitation!),
      _actions([
        _button(
          'Copy invitation',
          () => _copy('Invitation', _invitation!.json),
          primary: true,
        ),
        _button('Done', widget.onReady),
      ]),
    ],
  };

  @override
  Widget build(BuildContext context) {
    final paste = switch (_step) {
      _Step.start => _pastePin,
      _Step.challenge => _pasteChallenge,
      _Step.receipt => _pasteReceipt,
      _Step.pending => _pasteInvitation,
      _Step.member => _pasteRequest,
      _ => null,
    };
    return NetworkSetupPanel(
      key: ValueKey(_step),
      paste: paste,
      section: 'Network signup',
      profile: _peer.profile,
      busy: _busy,
      error: _error,
      notice: _notice,
      note:
          'Close any other app using this profile. Share only the '
          'exchange JSON, never your profile or recovery code. '
          'Clear clipboard history afterwards.',
      children: _content(),
    );
  }
}
