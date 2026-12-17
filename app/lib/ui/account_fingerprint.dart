import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import 'theme.dart';

/// Display with non-breaking hyphens; copy the canonical ASCII identifier.
class AccountFingerprint extends StatelessWidget {
  const AccountFingerprint(this.value, {super.key, required this.busy});

  final String value;
  final bool busy;

  Future<void> _copy(BuildContext context) async {
    String notice;
    try {
      await Clipboard.setData(ClipboardData(text: value));
      notice = 'Public fingerprint copied.';
    } on Exception {
      notice = 'Clipboard unavailable. Try copying again.';
    }
    if (context.mounted) {
      ScaffoldMessenger.of(
        context,
      ).showSnackBar(SnackBar(content: Text(notice)));
    }
  }

  @override
  Widget build(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.start,
    children: [
      Text(
        'Public account fingerprint',
        style: Theme.of(context).textTheme.titleMedium,
      ),
      Wrap(
        crossAxisAlignment: WrapCrossAlignment.center,
        spacing: 12,
        children: [
          Text(
            value.replaceAll('-', '\u2011'),
            semanticsLabel: value
                .split('-')
                .map((g) => g.split('').join(' '))
                .join(', '),
            textDirection: TextDirection.ltr,
            style: Lalia.mono,
          ),
          TextButton.icon(
            onPressed: busy ? null : () => _copy(context),
            icon: const Icon(Icons.copy, size: 16),
            label: const Text('Copy fingerprint'),
          ),
        ],
      ),
      const Text(
        'This is public and safe to share. Never share your recovery code.',
      ),
    ],
  );
}
