import 'dart:async';
import 'dart:math';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../core/frb/api/updates.dart';
import 'hint.dart';
import 'theme.dart';

/// In fours, so that one person can read it aloud and the other one follow.
String inFours(String line) {
  final at = line.indexOf(':') + 1;
  return [
    line.substring(0, at),
    for (var i = at; i < line.length; i += 4)
      line.substring(i, min(i + 4, line.length)),
  ].join(' ');
}

/// Whose releases this copy of Lalia believes, and the form that changes it.
/// Nothing else calls [Updates.chooseKey]: see doc/design/release-key.md.
class ReleaseKeySetting extends StatefulWidget {
  const ReleaseKeySetting({
    super.key,
    required this.updates,
    required this.keys,
  });

  final Updates updates;
  final ReleaseKeys keys;

  @override
  State<ReleaseKeySetting> createState() => _ReleaseKeySettingState();
}

class _ReleaseKeySettingState extends State<ReleaseKeySetting> {
  /// The form is open.
  ({TextEditingController key, TextEditingController address})? _form;
  bool _saving = false;
  String? _error;

  @override
  void dispose() {
    _form?.key.dispose();
    _form?.address.dispose();
    super.dispose();
  }

  void _open() => setState(() {
    _error = null;
    _form = (
      key: TextEditingController(text: widget.keys.ownLine ?? ''),
      address: TextEditingController(text: widget.keys.address ?? ''),
    );
  });

  void _close() {
    final form = _form;
    setState(() => _form = null);
    form?.key.dispose();
    form?.address.dispose();
  }

  Future<void> _choose({String? key, String? address}) async {
    setState(() {
      _saving = true;
      _error = null;
    });
    String? error;
    try {
      if (await widget.updates.chooseKey(line: key, address: address)) {
        unawaited(widget.updates.look());
      }
    } on String catch (reason) {
      error = reason;
    }
    if (!mounted) return;
    setState(() {
      _saving = false;
      _error = error;
    });
    if (error == null) _close();
  }

  @override
  Widget build(BuildContext context) {
    final keys = widget.keys;
    final own = keys.own;
    final address = keys.address;
    final form = _form;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: Lalia.gap / 2,
      children: [
        if (keys.damaged)
          Text(
            'The saved release key cannot be read. Lalia loads no new version '
            'until you choose again.',
            style: TextStyle(color: Look.of(context).amber),
          )
        else ...[
          Text(
            own != null
                ? 'Release key: your own'
                : switch (keys.built.length) {
                    1 => 'Release key: the one that came with Lalia',
                    2 => 'Release keys: the two that came with Lalia',
                    final n => 'Release keys: the $n that came with Lalia',
                  },
          ),
          for (final line in own == null ? keys.built : [own])
            _Fingerprint(line),
          if (own != null || address != null)
            Text('Loads from: ${address ?? 'the sign-in service'}'),
        ],
        if (form == null)
          Wrap(
            spacing: Lalia.gap,
            children: [
              TextButton(
                onPressed: _saving ? null : _open,
                child: Text(
                  own == null && address == null
                      ? 'Use another key…'
                      : 'Change…',
                ),
              ),
              if (own != null || address != null || keys.damaged)
                TextButton(
                  onPressed: _saving ? null : _choose,
                  child: Text(
                    own == null && address != null
                        ? 'Back to the sign-in service'
                        : 'Back to the keys that came with Lalia',
                  ),
                ),
            ],
          )
        else
          ListenableBuilder(
            listenable: Listenable.merge([form.key, form.address]),
            builder: (context, _) => _fields(context, form.key, form.address),
          ),
        if (_error case final error?)
          Semantics(
            liveRegion: true,
            child: Text(error, style: TextStyle(color: Look.of(context).amber)),
          ),
      ],
    );
  }

  /// What a field says to the backend, or what is wrong with it. An empty one
  /// says nothing.
  static (String?, String?) _read(String text, String Function() read) {
    if (text.trim().isEmpty) return (null, null);
    try {
      return (read(), null);
    } on String catch (reason) {
      return (null, reason);
    }
  }

  Widget _fields(
    BuildContext context,
    TextEditingController key,
    TextEditingController address,
  ) {
    final updates = widget.updates;
    final (shown, wrong) = _read(
      key.text,
      () => updates.readKey(line: key.text),
    );
    final (folder, badFolder) = _read(
      address.text,
      () => updates.readAddress(line: address.text),
    );
    final good =
        (shown != null || folder != null) && wrong == null && badFolder == null;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: Lalia.gap,
      children: [
        TextField(
          controller: key,
          autofocus: true,
          autocorrect: false,
          enableSuggestions: false,
          enabled: !_saving,
          minLines: 1,
          maxLines: 5,
          decoration: InputDecoration(
            labelText: 'Release key',
            helperText:
                'One line that begins with ssh-ed25519 or sk-ssh-ed25519.',
            helperMaxLines: 3,
            errorText: wrong,
            errorMaxLines: 3,
          ),
        ),
        if (shown != null) _Fingerprint(shown),
        TextField(
          controller: address,
          autocorrect: false,
          enableSuggestions: false,
          enabled: !_saving,
          minLines: 1,
          maxLines: 5,
          decoration: InputDecoration(
            labelText: 'Address of its releases',
            helperText: 'Empty for the sign-in service.',
            helperMaxLines: 3,
            errorText: badFolder,
            errorMaxLines: 3,
          ),
        ),
        const Text(
          'Whoever holds this key can put any program in Lalia’s place on this '
          'computer with the next update. It could read all your chats and '
          'listen to your microphone. A chat message is not enough, also from '
          'a friend: accounts get stolen. Ask the person in a call, and '
          'compare the line SHA256:… with what they read to you.',
        ),
        if (folder != null)
          const Text(
            'This address sees when and from where this computer asks, and '
            'your DNS service learns its name. Lalia sends it nothing else.',
          ),
        Wrap(
          spacing: Lalia.gap,
          runSpacing: Lalia.gap,
          children: [
            FilledButton.tonal(
              onPressed: good && !_saving
                  ? () => _choose(
                      key: shown == null ? null : key.text,
                      address: folder,
                    )
                  : null,
              child: Text(
                shown == null && folder != null
                    ? 'Use this address'
                    : 'Use this key',
              ),
            ),
            TextButton(
              onPressed: _saving ? null : _close,
              child: const Text('Cancel'),
            ),
          ],
        ),
      ],
    );
  }
}

class _Fingerprint extends StatefulWidget {
  const _Fingerprint(this.line);

  final String line;

  @override
  State<_Fingerprint> createState() => _FingerprintState();
}

class _FingerprintState extends State<_Fingerprint> {
  bool _copied = false;

  @override
  void didUpdateWidget(_Fingerprint old) {
    super.didUpdateWidget(old);
    if (old.line != widget.line) _copied = false;
  }

  /// The line of `ssh-keygen -l`, without our gaps.
  void _copy() {
    Clipboard.setData(ClipboardData(text: widget.line));
    setState(() => _copied = true);
  }

  @override
  Widget build(BuildContext context) => Row(
    crossAxisAlignment: CrossAxisAlignment.start,
    children: [
      Expanded(
        child: Text(
          inFours(widget.line),
          textDirection: TextDirection.ltr,
          style: Lalia.mono.copyWith(fontSize: 13),
        ),
      ),
      Hint.button(
        _copied ? 'Copied' : 'Copy this line',
        Icon(_copied ? Icons.check : Icons.copy),
        _copy,
        iconSize: 16,
      ),
    ],
  );
}
