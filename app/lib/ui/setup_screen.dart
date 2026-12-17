import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../core/setup.dart';
import 'licenses.dart';
import 'setup.dart';
import 'theme.dart';

/// Owns the private prefix of the process stream until the chat store
/// takes over. Only this widget ever sees an invitation link.
class SetupScreen extends StatefulWidget {
  const SetupScreen({
    super.key,
    required this.connection,
    required this.onReady,
    this.onRestart,
  });
  final SetupConnection connection;
  final VoidCallback onReady;
  final Future<void> Function()? onRestart;

  @override
  State<SetupScreen> createState() => _SetupScreenState();
}

class _SetupScreenState extends State<SetupScreen> {
  late final StreamSubscription<Fields> _subscription;
  final _fields = <String, TextEditingController>{};
  SetupUi _ui = const SetupUi();
  ShowLink? _created;
  String? _copyStatus;
  bool _leaving = false;
  bool _noRegistration = false;
  bool _released = false;
  bool _reopenFailed = false;

  @override
  void initState() {
    super.initState();
    _subscription = widget.connection.replies.listen(
      (fields) => _dispatch(Reply(fields)),
      onError: (Object error) => _dispatch(Stopped(error)),
      onDone: () => _dispatch(const Stopped()),
    );
    _dispatch(const Start());
  }

  @override
  void dispose() {
    unawaited(_subscription.cancel());
    for (final field in _fields.values) {
      field.dispose();
    }
    super.dispose();
  }

  void _dispatch(SetupEvent event) {
    if (_leaving || !mounted) return;
    final (next, effect) = setupStep(_ui, event);
    if (identical(next, _ui)) return;
    if (event is Inspect ||
        next.stage == Stage.stopped ||
        next.stage == Stage.accepted) {
      _noRegistration = false;
      for (final key in ['link', 'expected_sender', 'trusted_origin', 'bind']) {
        _fields[key]?.clear();
      }
    }
    setState(() {
      _ui = next;
      _created = effect is ShowLink ? effect : null;
      _copyStatus = null;
    });
    if (next.stage == Stage.stopped) {
      unawaited(_release());
    } else if (effect is Send) {
      try {
        widget.connection.send(effect.fields);
      } on Exception {
        _dispatch(const Stopped());
      }
    }
  }

  Future<void> _release() async {
    await widget.connection.stop();
    if (mounted) setState(() => _released = true);
  }

  Future<void> _restart(Future<void> Function() open) async {
    if (!_released) return;
    setState(() {
      _released = false;
      _reopenFailed = false;
    });
    try {
      await open();
    } on Exception {
      if (mounted) {
        setState(() {
          _released = true;
          _reopenFailed = true;
        });
      }
    }
  }

  void _enter() {
    if (_ui.busy || _ui.stage != Stage.paired || _leaving) return;
    _leaving = true;
    _created = null;
    widget.connection.enterChat();
    widget.onReady();
  }

  Future<void> _copy() async {
    final created = _created;
    if (created == null || _leaving) return;
    final before = _ui;
    setState(() => _created = null);
    String result;
    try {
      await Clipboard.setData(ClipboardData(text: created.link));
      result = 'Copied. Send it privately to the other device.';
    } on Exception {
      result =
          'Clipboard unavailable. Create a new invitation when it is available.';
    }
    if (mounted && !_leaving && identical(before, _ui)) {
      setState(() => _copyStatus = result);
    }
  }

  String _value(String key) => _fields[key]?.text.trim() ?? '';

  Widget _field(
    String name,
    String label, {
    String? hint,
    bool private = false,
    VoidCallback? submit,
  }) => Semantics(
    identifier: 'setup-field:$name',
    child: TextField(
      key: ValueKey(name),
      controller: _fields.putIfAbsent(name, TextEditingController.new),
      readOnly: _ui.busy,
      textInputAction: submit == null
          ? TextInputAction.next
          : TextInputAction.done,
      onSubmitted: submit == null
          ? null
          : (_) {
              if (!_ui.busy) submit();
            },
      autocorrect: false,
      enableSuggestions: false,
      enableIMEPersonalizedLearning: false,
      obscureText: private,
      decoration: InputDecoration(
        labelText: label,
        hintText: hint,
        border: const OutlineInputBorder(),
      ),
    ),
  );

  Widget _action(
    String op,
    String text,
    VoidCallback invoke, {
    bool primary = false,
  }) {
    final run = _ui.busy ? null : invoke;
    return Semantics(
      identifier: 'setup-action:$op',
      child: primary
          ? FilledButton(key: ValueKey(op), onPressed: run, child: Text(text))
          : OutlinedButton(
              key: ValueKey(op),
              onPressed: run,
              child: Text(text),
            ),
    );
  }

  String _deadline(int seconds) => DateTime.fromMillisecondsSinceEpoch(
    seconds * 1000,
    isUtc: true,
  ).toIso8601String();

  Widget _detail(String id, String label, String value) => Semantics(
    identifier: 'setup-detail:$id',
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Text(label, style: const TextStyle(color: Lalia.soft, fontSize: 13)),
        SelectableText(
          value,
          style: Lalia.mono,
          textDirection: TextDirection.ltr,
        ),
      ],
    ),
  );

  void _approve(Proposal p) => _dispatch(
    Accept(
      p.hash,
      _value('expected_sender'),
      _noRegistration ? null : _value('trusted_origin'),
      _value('bind'),
    ),
  );

  List<Widget> _review(Proposal p) => [
    const Divider(),
    const Text('Review this invitation', style: TextStyle(fontSize: 19)),
    _detail('sender', 'Sender', p.sender),
    _detail('expires', 'Expires', _deadline(p.expires)),
    if (p.addresses.isEmpty) _detail('routes', 'Sender routes', 'Relay only'),
    for (final (i, route) in p.addresses.indexed)
      _detail('route:$i', 'Route ${i + 1} · ${route.scope}', route.address),
    _detail('relay', 'Relay', p.relay ?? 'None'),
    _detail('registrar', 'Registrar', p.origin ?? 'None'),
    for (final (i, chat) in p.chats.indexed) ...[
      _detail('name:$i', 'Conversation ${i + 1} · ${chat.kind}', chat.name),
      _detail('id:$i', 'Conversation ${i + 1} ID', chat.id),
    ],
    if (!p.expired) ...[
      const Text(
        'Verify the other device’s ID and registrar through a separate trusted channel. Do not copy them from this invitation.',
      ),
      _field('expected_sender', 'Verified sender ID', hint: '64 hex digits'),
      Semantics(
        identifier: 'setup-field:no_registration',
        child: CheckboxListTile(
          key: const ValueKey('no_registration'),
          title: const Text('Pair without registration'),
          value: _noRegistration,
          onChanged: _ui.busy
              ? null
              : (value) => setState(() {
                  _fields['trusted_origin']?.clear();
                  _noRegistration = value == true;
                }),
        ),
      ),
      if (!_noRegistration)
        _field(
          'trusted_origin',
          'Trusted registrar',
          hint: 'https://…',
          submit: p.addresses.isEmpty ? () => _approve(p) : null,
        ),
      if (p.addresses.isNotEmpty)
        _field(
          'bind',
          'Local UDP address',
          hint: '127.0.0.1:48101',
          submit: () => _approve(p),
        ),
      _action(
        'invite_accept',
        'Approve routes and pair',
        () => _approve(p),
        primary: true,
      ),
    ],
  ];

  List<Widget> _create() => [
    const Divider(),
    const Text('Invite the other device', style: TextStyle(fontSize: 19)),
    if (_ui.stage == Stage.unpaired) ...[
      const Text(
        'Share #dev using your local UDP address, an HTTPS relay, or both. When pairing, use the same local address.',
      ),
      _field('address', 'Your UDP address', hint: '127.0.0.1:48101'),
      _field('relay', 'HTTPS relay (optional)'),
      _field('registration_origin', 'Registrar (optional)'),
    ] else
      const Text(
        'If the other device has not paired yet, send a return invitation with this profile’s routes, registrar and conversations.',
      ),
    _action(
      'invite_create',
      'Create private invitation',
      () => _dispatch(
        Create(
          address: _value('address'),
          relay: _value('relay'),
          origin: _value('registration_origin'),
        ),
      ),
    ),
    if (_created case final created?) ...[
      Text(
        _ui.simulated
            ? 'Simulated invitation. Works only in the other simulator.'
            : 'Signed, not encrypted. Expires ${_deadline(created.expires)}. Copy only for the intended recipient.',
      ),
      _action('copy', 'Copy private link', _copy, primary: true),
    ],
    if (_copyStatus case final message?)
      Semantics(liveRegion: true, child: Text(message)),
  ];

  @override
  Widget build(BuildContext context) {
    final paired = _ui.stage == Stage.paired;
    final content = <Widget>[
      const Text(
        'Lalia',
        style: TextStyle(
          fontSize: 20,
          color: Lalia.aqua,
          fontWeight: FontWeight.bold,
        ),
      ),
      Text(
        paired ? 'Device paired' : 'Pair this device',
        style: const TextStyle(fontSize: 26),
      ),
      if (_ui.simulated)
        const Text(
          'Simulation · No real connection or invitation',
          style: TextStyle(color: Lalia.amber),
        ),
      if (_ui.endpoint case final id?)
        _detail('endpoint', 'This device · share this ID separately', id),
      if (paired) _action('chat', 'Open chat', _enter, primary: true),
      if (_ui.stage == Stage.unpaired) ...[
        const Text(
          'Each device accepts an invitation from the other. Inspect a link here or create one below.',
        ),
        if (_ui.simulated)
          Text(
            _ui.endpoint == 'cd' * 32
                ? 'Paste a link created in the first simulator.'
                : 'Try lalia:invite/demo with sender cd repeated 32 times. Choose “Pair without registration”.',
          ),
        _field(
          'link',
          'Private invitation',
          hint: 'lalia:invite/…',
          private: true,
          submit: () => _dispatch(Inspect(_value('link'))),
        ),
        _action(
          'invite_inspect',
          'Inspect invitation',
          () => _dispatch(Inspect(_value('link'))),
          primary: true,
        ),
        if (_ui.review case final review?) ..._review(review),
      ],
      if (_ui.problem case final problem?)
        Semantics(
          identifier: 'setup-problem',
          liveRegion: true,
          child: Text(
            recoveries[problem] ?? 'Check the invitation and try again.',
            style: const TextStyle(color: Lalia.problem),
          ),
        ),
      if (_ui.pending != null) ...[
        const LinearProgressIndicator(),
        Semantics(
          identifier: 'setup-action:stop',
          child: OutlinedButton(
            key: const ValueKey('stop'),
            onPressed: () => _dispatch(const Stopped()),
            child: const Text('Stop and close profile'),
          ),
        ),
      ],
      if (_reopenFailed)
        Semantics(
          identifier: 'setup-problem:restart',
          liveRegion: true,
          child: const Text(
            'Could not reopen the profile. Check the peer program and profile permissions, then try again.',
          ),
        ),
      if ((_ui.stage, widget.onRestart) case (Stage.stopped, final open?))
        Semantics(
          identifier: 'setup-action:restart',
          child: FilledButton(
            key: const ValueKey('restart'),
            onPressed: _released ? () => _restart(open) : null,
            child: const Text('Reopen profile'),
          ),
        ),
      if (paired || _ui.stage == Stage.unpaired) ..._create(),
      const LicensesButton(),
    ];
    return Scaffold(
      body: SafeArea(
        child: Semantics(
          identifier: 'setup',
          container: true,
          explicitChildNodes: true,
          child: SingleChildScrollView(
            padding: const EdgeInsets.all(20),
            child: Center(
              child: ConstrainedBox(
                constraints: const BoxConstraints(maxWidth: 620),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  spacing: 14,
                  children: content,
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }
}
