import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../core/core.dart';
import '../core/network_pairing.dart';
import '../core/network_signup.dart';
import '../core/setup.dart';
import 'account_fingerprint.dart';
import 'launch.dart';
import 'network_setup_panel.dart';
import 'recovery_code.dart';
import 'theme.dart';

/// Provision a stopped profile. Leave unfinished enrollment intact if
/// the user switches to a different folder.
class NetworkSignupScreen extends StatefulWidget {
  const NetworkSignupScreen({
    super.key,
    required this.signup,
    required this.onNewFolder,
    required this.onBack,
    required this.onReady,
  });

  final NetworkSignup signup;
  final Future<void> Function()? onNewFolder;
  final VoidCallback onBack, onReady;

  @override
  State<NetworkSignupScreen> createState() => _NetworkSignupScreenState();
}

enum _Step {
  check,
  register,
  write,
  resume,
  admit,
  joined,
  links,
  readmit,
  linkReady,
}

class _NetworkSignupScreenState extends State<NetworkSignupScreen> {
  late final _peer = widget.signup;
  _Step _step = _Step.check;
  final _name = TextEditingController();
  final _entry = TextEditingController();
  InvitationLink? _link;
  InviteReview? _review;
  Readmission? _return;
  RecoveryCode? _code;
  String? _fingerprint;
  bool _busy = false, _browser = false;
  String? _error, _notice;

  @override
  void initState() {
    super.initState();
    _resume();
  }

  @override
  void dispose() {
    if (_browser) _peer.cancelRegistration();
    _name.dispose();
    _entry.dispose();
    super.dispose();
  }

  void _go(_Step next) {
    if (_step == _Step.resume) _entry.clear();
    if (next != _Step.write) _code = null;
    if (next != _Step.readmit) _return = null;
    _error = _notice = null;
    _step = next;
  }

  Future<void> _run<T>(
    Future<T> Function() operation,
    ValueChanged<T> success,
    String failure, {
    bool browser = false,
    bool recheck = false,
  }) async {
    if (_busy) return;
    setState(() {
      _busy = true;
      _browser = browser;
      _error = _notice = null;
    });
    final T result;
    try {
      result = await operation();
    } on Exception catch (error) {
      if (!mounted) return;
      setState(() {
        _busy = _browser = false;
        // A failed registration can already have published the signup.
        if (recheck) _go(_Step.check);
        _error = switch (error) {
          EnrollmentConfigurationFailure(:final reason) ||
          MultipleNetworks(:final reason) ||
          ProfileBusy(:final reason) ||
          DiskFull(:final reason) ||
          DiskIoFailure(:final reason) ||
          EarlierTrial(:final reason) => reason,
          SignInCancelled() => 'Sign-in cancelled.',
          _ => failure,
        };
      });
      return;
    }
    if (!mounted) return;
    setState(() {
      _busy = _browser = false;
      success(result);
    });
  }

  Future<void> _resume() async {
    if (_busy) return;
    await _run(
      () async {
        if (!_peer.canRegister) throw const EnrollmentConfigurationFailure();
        return _peer.status();
      },
      (status) {
        _go(switch (status) {
          SignupProfile.empty => _Step.register,
          SignupProfile.enrolling => _Step.resume,
          SignupProfile.requested => _Step.admit,
          SignupProfile.installed => _Step.links,
        });
      },
      'Could not read this profile. Close any other app using it and check '
      'the original recovery settings. Use an empty directory for a new account.',
    );
    // Keep an exit to chat even if the installed account cannot invite.
    if (mounted && _step == _Step.links) _reviewLinks();
  }

  void _reviewLinks() => _run(
    _peer.reviewInvitations,
    (review) => _review = review,
    'Could not review invitations. Check the account and network settings.',
  );

  void _generate() {
    if (_name.text.isNotEmpty && !validAccountName(_name.text)) {
      setState(
        () => _error =
            'Use up to 128 UTF-8 bytes and single spaces between words.',
      );
      return;
    }
    _run(
      _peer.recoveryCode,
      (code) {
        _code = code;
        _go(_Step.write);
      },
      'Could not generate a recovery code. Check your peer program.',
    );
  }

  void _submit() {
    if (_busy || _step != _Step.resume) return;
    final code = RecoveryCode.parse(_entry.text);
    _entry.clear();
    if (code == null) {
      setState(() => _error = 'Check all 14 groups and try again.');
      return;
    }
    _register(code);
  }

  void _register(RecoveryCode code) {
    if (_step == _Step.write) unawaited(clearRecoveryClipboard(code));
    _code = null;
    _run(
      () => _peer.register(
        launchExternal,
        code,
        name: _name.text.isEmpty ? null : _name.text,
        invitation: _link,
      ),
      (_) {
        unawaited(clearRecoveryClipboard(code));
        _go(_Step.admit);
      },
      'Could not finish registration. Keep your saved code. Check this profile '
      'and use the same Discord account to continue.',
      browser: true,
      recheck: true,
    );
  }

  void _admit({bool refresh = false}) => _run(
    () async {
      await _peer.joinWithDiscord(
        launchExternal,
        refresh: refresh,
        invitation: _link,
      );
      // Losing the fingerprint after publication must never prompt a
      // second signup.
      try {
        return await _peer.accountFingerprint();
      } on Exception {
        return null;
      }
    },
    (fingerprint) {
      _fingerprint = fingerprint;
      _link = null;
      _go(_Step.joined);
    },
    'Could not confirm membership. Try the saved request again. '
    'If the network changed before you joined, request a new offer.',
    browser: true,
  );

  void _useLink() => _run(
    () async => InvitationLink(
      (await Clipboard.getData(Clipboard.kTextPlain))?.text ?? '',
    ),
    (link) {
      _link = link;
      _notice =
          'Invitation ready. Check the network and Discord account in your browser.';
    },
    'Copy the full ${InvitationLink.prefix} link and try again.',
  );

  Widget _linkButton() => _button(
    _link == null ? 'Use invitation link' : 'Replace invitation link',
    _useLink,
  );

  void _copyRevision() => _run(
    () async =>
        Clipboard.setData(ClipboardData(text: await _peer.signupRevision())),
    (_) => _notice =
        'New account ID copied. Send it to the founder for a return invitation.',
    'Could not copy a new account ID. If you already requested membership, finish that request.',
  );

  void _readmit(String predecessor) => _run(
    () async {
      final guest = (await Clipboard.getData(
        Clipboard.kTextPlain,
      ))?.text?.trim();
      if (guest == null || !isEndpoint(guest) || guest == predecessor) {
        throw const FormatException();
      }
      return guest;
    },
    (guest) {
      _return = (predecessor: predecessor, guest: guest);
      _go(_Step.readmit);
    },
    'Copy the guest’s new account ID, then select their old account.',
  );

  void _createLink() => _run(
    () =>
        _peer.createInvitation(launchExternal, _review!.tip, readmit: _return),
    (link) {
      _link = link;
      _go(_Step.linkReady);
    },
    'Could not create an invitation. Check the account and refresh the network before trying again.',
    browser: true,
  );

  void _copyLink() => _run(
    () => Clipboard.setData(ClipboardData(text: _link!.address)),
    (_) => _notice = 'Invitation link copied. Send it over a trusted channel.',
    'Clipboard unavailable. Try copying again.',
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

  Widget _title(String text) => Semantics(
    header: true,
    child: Text(
      text,
      style: const TextStyle(fontSize: 21, fontWeight: FontWeight.bold),
    ),
  );

  Widget _nameField() => TextField(
    controller: _name,
    readOnly: _busy,
    autocorrect: false,
    enableSuggestions: false,
    enableIMEPersonalizedLearning: false,
    inputFormatters: [
      // A repeated paste must not publish the invitation as a name.
      TextInputFormatter.withFunction(
        (before, after) =>
            after.text.contains('{') || after.text.contains(InvitationLink.page)
            ? before
            : after,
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
      if (!_busy) _actions([_button('Check profile', _resume, primary: true)]),
    ],
    _Step.register => [
      _title('Register with Discord'),
      const Text(
        'You’ll sign in once to register and again to join the network. '
        'If you have an invitation, copy its address and use it here.',
      ),
      const Text('Your display name will be public in the network.'),
      _nameField(),
      _actions([
        _button('Generate recovery code', _generate, primary: true),
        _linkButton(),
        _button('Back', widget.onBack),
      ]),
    ],
    _Step.write => [
      _title('Save all 14 groups'),
      const Text(
        'This recovery code is shown only once. Keep it safe, separate '
        'from this device and your archives. Never share it, '
        'even with the person inviting you.',
      ),
      GeneratedRecoveryCode(_code!, busy: _busy),
      _actions([
        _button('I saved the code', () => _register(_code!), primary: true),
        _button('Discard code', () {
          unawaited(clearRecoveryClipboard(_code!));
          setState(() => _go(_Step.register));
        }),
      ]),
    ],
    _Step.resume => [
      _title('Enter the original recovery code'),
      const Text(
        'Paste or type all 56 characters from your saved copy. Spaces or hyphens between groups are optional.',
      ),
      RecoveryCodeField(
        _entry,
        'Recovery code',
        busy: _busy,
        onChanged: () => setState(() => _error = null),
        submit: _submit,
      ),
      _actions([
        _button('Continue registration', _submit, primary: true),
        _linkButton(),
      ]),
      if (widget.onNewFolder case final choose?) ...[
        const Text(
          'Lost the code? Start again in a different folder. This registration will be kept.',
        ),
        _button('Choose an empty folder…', () {
          _entry.clear();
          _run(choose, (_) {}, 'Choose an empty folder outside this profile.');
        }),
      ],
    ],
    _Step.admit => [
      _title('Join the network'),
      Text(
        _link == null
            ? 'Sign in again with the same Discord account. If you registered with an invitation, copy and use the same link here.'
            : 'Invitation selected. Sign in with the same Discord account and check the network in your browser.',
      ),
      const Text(
        'Returning after removal? Send the founder your new account ID before joining, then use their return invitation.',
      ),
      _actions([
        _button('Join with Discord', _admit, primary: true),
        _linkButton(),
        _button('Copy new account ID', _copyRevision),
        if (_error != null) ...[
          _button('Request a new offer', () => _admit(refresh: true)),
          _button('Check profile', _resume),
        ],
      ]),
    ],
    _Step.joined => [
      _title('You joined the network'),
      if (_fingerprint case final fingerprint?) ...[
        AccountFingerprint(fingerprint, busy: _busy),
        const Text(
          'Save this fingerprint to check your account and network on a replacement device.',
        ),
      ] else
        const Text('Account saved, but the fingerprint is unavailable.'),
      _actions([_button('Done', widget.onReady, primary: true)]),
    ],
    _Step.links => [
      _title('Invite a member'),
      const Text(
        'Anyone with the link can use it once within 24 hours. The new member can read retained network messages.',
      ),
      _actions([
        if (_review != null)
          _button('Create invitation link', _createLink, primary: true),
        if (_error != null) _button('Refresh network', _reviewLinks),
        _button('Done', widget.onReady),
      ]),
      if (_review case final review? when review.removed.isNotEmpty) ...[
        _title('Invite a former member back'),
        const Text(
          'Ask them to register in a new folder with the same Discord account, without a link. Copy their new account ID and select their previous account below.',
        ),
        for (final (i, entry) in review.removed.entries.indexed)
          _actions([
            _button(
              'Review return for ${entry.value ?? 'Former member'}'
              '${review.removed.length > 1 ? ' · #${i + 1}' : ''}',
              () => _readmit(entry.key),
            ),
          ]),
      ],
    ],
    _Step.readmit => [
      _title('Confirm new membership'),
      Text(
        'Removed account\n${_return!.predecessor}\n\nNew account\n${_return!.guest}',
        textDirection: TextDirection.ltr,
      ),
      const Text(
        'Check both IDs with the guest. Only the same Discord owner can join. The old account remains removed. Private history, devices and trust do not transfer.',
      ),
      _actions([
        _button('Create return invitation', _createLink, primary: true),
        _button('Cancel', () => setState(() => _go(_Step.links))),
      ]),
    ],
    _Step.linkReady => [
      _title('Invitation ready'),
      const Text(
        'Send the link privately. You can copy it again until you leave this screen.',
      ),
      _actions([
        _button('Copy invitation link', _copyLink, primary: true),
        _button('Done', widget.onReady),
      ]),
    ],
  };

  @override
  Widget build(BuildContext context) => NetworkSetupPanel(
    key: ValueKey(_step),
    paste: !_browser && (_step == _Step.register || _step == _Step.admit)
        ? _useLink
        : null,
    section: 'Network signup',
    profile: _peer.profile,
    busy: _busy,
    error: _error,
    notice: _notice,
    note:
        'Keep your recovery code somewhere safe, separate from this device. Never enter it in your browser.',
    children: _browser
        ? [
            _title('Continue in your browser'),
            OutlinedButton(
              onPressed: _peer.cancelRegistration,
              child: const Text('Cancel sign-in'),
            ),
          ]
        : _content(),
  );
}
