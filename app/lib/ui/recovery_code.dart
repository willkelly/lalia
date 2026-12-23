import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../core/network_pairing.dart';
import 'theme.dart';

/// Clipboard history belongs to the system. Clear only a current copy of
/// the code being saved or submitted, never a newer unrelated selection.
Future<void> clearRecoveryClipboard(
  RecoveryCode code, [
  RecoveryCode? other,
]) async {
  try {
    final text = (await Clipboard.getData(Clipboard.kTextPlain))?.text;
    if (text == null || text.length > 69) return;
    final printed = RecoveryCode.parse(text)?.printed;
    if (printed != null &&
        (printed == code.printed || printed == other?.printed)) {
      await Clipboard.setData(const ClipboardData(text: ''));
    }
  } on Exception {
    // A clipboard failure cannot undo a successful account operation.
  }
}

class GeneratedRecoveryCode extends StatelessWidget {
  const GeneratedRecoveryCode(this.code, {super.key, required this.busy});

  final RecoveryCode code;
  final bool busy;

  Future<void> _copy(BuildContext context) async {
    String notice;
    try {
      await Clipboard.setData(ClipboardData(text: code.printed));
      if (!context.mounted) {
        await clearRecoveryClipboard(code);
        return;
      }
      notice = 'Recovery code copied.';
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
        code.printed.replaceAll('-', ' '),
        textDirection: TextDirection.ltr,
        style: Lalia.mono.copyWith(fontSize: 20, color: Lalia.accent),
      ),
      TextButton.icon(
        onPressed: busy ? null : () => _copy(context),
        icon: const Icon(Icons.copy, size: 16),
        label: const Text('Copy recovery code'),
      ),
      const Text(
        'Other apps may see copied codes. Clear your clipboard history after saving.',
      ),
    ],
  );
}

/// Use the platform paste action in the focused field. Obscured fields
/// allow paste but do not offer copy or cut.
class RecoveryCodeField extends StatelessWidget {
  const RecoveryCodeField(
    this.controller,
    this.label, {
    super.key,
    required this.busy,
    required this.onChanged,
    this.autofocus = true,
    this.submit,
  });

  final TextEditingController controller;
  final String label;
  final bool busy, autofocus;
  final VoidCallback onChanged;
  final VoidCallback? submit;

  @override
  Widget build(BuildContext context) => TextField(
    controller: controller,
    readOnly: busy,
    autofocus: autofocus,
    obscureText: true,
    autofillHints: null,
    autocorrect: false,
    enableSuggestions: false,
    enableIMEPersonalizedLearning: false,
    textDirection: TextDirection.ltr,
    style: Lalia.mono,
    onChanged: (_) => onChanged(),
    onSubmitted: submit == null ? null : (_) => submit!(),
    decoration: InputDecoration(
      labelText: label,
      counterText:
          '${controller.text.replaceAll(RegExp('[ -]'), '').length}/56',
      border: const OutlineInputBorder(),
    ),
  );
}
