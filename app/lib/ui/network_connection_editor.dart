import 'package:flutter/material.dart';

import '../core/network_connection.dart';
import '../core/setup.dart';
import 'theme.dart';

class NetworkConnectionEditor extends StatefulWidget {
  const NetworkConnectionEditor({
    super.key,
    required this.settings,
    required this.peer,
    required this.onBack,
  });
  final ConnectionSettings settings;
  final NetworkConnections peer;
  final ValueChanged<bool> onBack;

  @override
  State<NetworkConnectionEditor> createState() =>
      _NetworkConnectionEditorState();
}

class _NetworkConnectionEditorState extends State<NetworkConnectionEditor> {
  late final _url = TextEditingController(text: widget.settings.url);
  late ConnectionMode _mode = widget.settings.mode;
  late bool _members = widget.settings.mode == ConnectionMode.direct
      ? !widget.settings.memberLinksFull
      : widget.settings.members;
  bool _saving = false;
  String? _error;

  @override
  void dispose() {
    _url.dispose();
    super.dispose();
  }

  Future<void> _save() async {
    if (_saving || widget.settings.managed) return;
    final url = _mode.needsUrl ? _url.text.trim() : null;
    if (url != null && !isRelayUrl(url)) {
      setState(
        () => _error =
            'Enter an HTTPS relay URL without a login, query or fragment.',
      );
      return;
    }
    setState(() {
      _error = null;
      _saving = true;
    });
    try {
      await widget.peer.setConnection(
        widget.settings,
        _mode,
        url,
        members: _mode != ConnectionMode.direct && _members,
      );
    } on Exception {
      if (mounted) {
        setState(() {
          _saving = false;
          _error =
              'Could not confirm the change. Reopen Connection settings '
              'to check the saved mode, relay address and member access.';
        });
      }
      return;
    }
    if (mounted) widget.onBack(true);
  }

  String get _memberDetail {
    if (!widget.settings.memberLinksFull) {
      return 'Sync with current and future members even when the '
          'computer that paired or invited you is offline. '
          'Both devices need this setting on.';
    }
    if (_members) {
      return 'Too many exchanged contacts. Additional links are paused.';
    }
    if (widget.settings.managed) return 'Member connections are off.';
    return 'Too many exchanged contacts. This choice will be saved with '
        'member connections off. You can turn them on here when there’s room.';
  }

  @override
  Widget build(BuildContext context) {
    final settings = widget.settings;
    final locked = settings.managed || _saving;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: Lalia.gap,
      children: [
        const Text(
          'Connection settings',
          style: TextStyle(fontSize: 21, fontWeight: FontWeight.bold),
        ),
        Text('Local address · ${routeScope(settings.bind)}'),
        SelectableText(
          settings.bind,
          textDirection: TextDirection.ltr,
          style: Lalia.mono,
        ),
        if (settings.managed)
          const Text(
            'Your launcher sets this connection. Unset LALIA_RELAY '
            'and LALIA_RELAY_ONLY to change it here.',
          ),
        if (settings.customCa)
          const Text(
            'Your launcher supplies a private relay certificate. '
            'Unset LALIA_RELAY_CA before switching to Lalia relays or direct only.',
          ),
        if (!settings.managed)
          const Text(
            'Older test profiles now use Lalia relays unless you explicitly '
            'saved another connection mode.',
          ),
        RadioGroup<ConnectionMode>(
          groupValue: _mode,
          onChanged: (value) {
            if (locked || value == null || value == _mode) return;
            setState(() {
              _mode = value;
              _error = null;
            });
          },
          child: Column(
            children: [
              for (final (mode, label, detail) in const [
                (
                  ConnectionMode.lalia,
                  'Lalia relays',
                  'Try direct UDP and relay1.wilk.dev or relay2.wilk.dev. '
                      'Publish your device ID and home relay in Iroh’s public directory. '
                      'Use public Iroh relays to reach members on fallback.',
                ),
                (
                  ConnectionMode.direct,
                  'Direct only',
                  'Skip all relays. Connect only to the addresses you exchanged.',
                ),
                (
                  ConnectionMode.automatic,
                  'Direct and relay',
                  'Use your own relay while looking for a direct UDP path.',
                ),
                (
                  ConnectionMode.relayOnly,
                  'Relay only',
                  'Use your own relay for every peer connection. Skip direct UDP.',
                ),
              ])
                RadioListTile<ConnectionMode>(
                  enabled: !locked && (mode.needsUrl || !settings.customCa),
                  contentPadding: EdgeInsets.zero,
                  value: mode,
                  title: Text(label),
                  subtitle: Text(detail),
                  selected: _mode == mode,
                ),
            ],
          ),
        ),
        if (_mode.needsUrl) ...[
          TextField(
            controller: _url,
            readOnly: locked,
            textDirection: TextDirection.ltr,
            autocorrect: false,
            enableSuggestions: false,
            enableIMEPersonalizedLearning: false,
            decoration: const InputDecoration(
              labelText: 'Iroh relay URL',
              hintText: 'https://relay.example.org/',
              border: OutlineInputBorder(),
            ),
          ),
          const Text(
            'Use the same relay on each device. Messages and file contents '
            'stay encrypted between devices.',
          ),
        ],
        if (_mode != ConnectionMode.direct)
          CheckboxListTile(
            contentPadding: EdgeInsets.zero,
            controlAffinity: ListTileControlAffinity.leading,
            value: _members,
            onChanged: locked || settings.memberLinksFull && !_members
                ? null
                : (value) => setState(() => _members = value == true),
            title: Text(
              _mode == ConnectionMode.lalia
                  ? 'Connect to other members'
                  : 'Connect to other members on this relay',
            ),
            subtitle: Text(_memberDetail),
          ),
        if (_error case final error?)
          Semantics(
            liveRegion: true,
            child: Text(error, style: const TextStyle(color: Lalia.danger)),
          ),
        Wrap(
          spacing: Lalia.gap,
          runSpacing: Lalia.gap,
          children: [
            if (!settings.managed)
              FilledButton(
                onPressed: _saving || settings.customCa && !_mode.needsUrl
                    ? null
                    : _save,
                child: const Text('Save connection'),
              ),
            OutlinedButton(
              onPressed: _saving ? null : () => widget.onBack(false),
              child: const Text('Back'),
            ),
          ],
        ),
      ],
    );
  }
}
