import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import 'licenses.dart';
import 'theme.dart';

/// Keep the same form and focus nodes when the window changes shape.
class NetworkSetupPanel extends StatelessWidget {
  const NetworkSetupPanel({
    super.key,
    required this.section,
    required this.profile,
    required this.note,
    required this.busy,
    required this.error,
    required this.notice,
    required this.children,
    this.paste,
  });

  final String section, profile, note;
  final String? error, notice;
  final bool busy;
  final List<Widget> children;
  final VoidCallback? paste;

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      body: SafeArea(
        child: CallbackShortcuts(
          bindings: {
            if (!busy)
              const SingleActivator(LogicalKeyboardKey.keyV, control: true):
                  ?paste,
          },
          child: FocusScope(
            autofocus: true,
            child: Center(
              child: SingleChildScrollView(
                padding: const EdgeInsets.all(Lalia.pad),
                child: LayoutBuilder(builder: _layout),
              ),
            ),
          ),
        ),
      ),
    );
  }

  Widget _layout(BuildContext context, BoxConstraints box) {
    final scale = MediaQuery.textScalerOf(context).scale(16) / 16;
    final wide = box.maxWidth >= 736 * scale.clamp(1, 2);
    final width = box.maxWidth.clamp(0.0, wide ? 896.0 : 556.0);
    final rail = wide ? width * .27 : width;
    return Center(
      child: SizedBox(
        width: width,
        child: Flex(
          direction: wide ? Axis.horizontal : Axis.vertical,
          crossAxisAlignment: CrossAxisAlignment.start,
          spacing: wide ? 32 : Lalia.pad,
          children: [
            SizedBox(width: rail, child: _heading()),
            SizedBox(width: wide ? width - rail - 32 : width, child: _form()),
          ],
        ),
      ),
    );
  }

  Widget _heading() => Column(
    crossAxisAlignment: CrossAxisAlignment.start,
    spacing: Lalia.gap,
    children: [
      const Text(
        'Lalia',
        style: TextStyle(
          color: Lalia.accent,
          fontWeight: FontWeight.bold,
          fontSize: 18,
        ),
      ),
      Semantics(
        header: true,
        child: Text(
          section,
          style: const TextStyle(fontSize: 24, fontWeight: FontWeight.bold),
        ),
      ),
      Text(
        profile,
        textDirection: TextDirection.ltr,
        style: Lalia.mono.copyWith(color: Lalia.textDim, fontSize: 13),
      ),
    ],
  );

  Widget _form() => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      Container(
        padding: const EdgeInsets.all(Lalia.pad),
        decoration: BoxDecoration(
          color: Lalia.panel,
          border: Border.all(color: Lalia.divider),
          borderRadius: BorderRadius.circular(12),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          spacing: 12,
          children: [
            ...children,
            if (busy) const LinearProgressIndicator(),
            if (error ?? notice case final message?)
              Semantics(
                liveRegion: true,
                child: Text(
                  message,
                  style: TextStyle(
                    color: error == null ? Lalia.accent : Lalia.danger,
                  ),
                ),
              ),
          ],
        ),
      ),
      Padding(
        padding: const EdgeInsets.fromLTRB(4, Lalia.pad, 4, 0),
        child: Text(
          note,
          style: const TextStyle(color: Lalia.textDim, fontSize: 14),
        ),
      ),
      const Align(alignment: Alignment.centerLeft, child: LicensesButton()),
    ],
  );
}

class DeviceAddressField extends StatelessWidget {
  const DeviceAddressField({
    super.key,
    required this.controller,
    required this.busy,
    this.pick,
    this.submit,
  });

  final TextEditingController controller;
  final bool busy;
  final VoidCallback? pick, submit;

  @override
  Widget build(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    spacing: 12,
    children: [
      if (pick case final action?) ...[
        const Text(
          'On this computer or using a shared relay? Choose a local port. '
          'For a relay, set the same URL in Connection settings on each device after setup.',
        ),
        Align(
          alignment: Alignment.centerLeft,
          child: OutlinedButton(
            onPressed: busy ? null : action,
            child: const Text('Choose a local port'),
          ),
        ),
        const Text(
          'For a direct connection to another computer, enter this device’s IP address and UDP port instead.',
        ),
      ] else
        const Text(
          'Enter this device’s IP address and UDP port. For this computer or a shared relay, use 127.0.0.1 with a different port for each profile.',
        ),
      TextField(
        controller: controller,
        readOnly: busy,
        autofocus: true,
        autocorrect: false,
        enableSuggestions: false,
        enableIMEPersonalizedLearning: false,
        textDirection: TextDirection.ltr,
        inputFormatters: [
          // Repeating Ctrl+V after pasting a pin or offer must not expose it.
          TextInputFormatter.withFunction(
            (before, after) => after.text.contains('{') ? before : after,
          ),
        ],
        onSubmitted: submit == null ? null : (_) => submit!(),
        decoration: const InputDecoration(
          labelText: 'IP:port',
          hintText: '192.168.1.5:48102',
          border: OutlineInputBorder(),
          filled: true,
          isDense: true,
        ),
      ),
    ],
  );
}
