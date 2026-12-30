import 'package:flutter/material.dart';

import '../core/sign_in.dart';
import 'theme.dart';

/// Shows [signIn] as it is: its sentence, and a button for every way out.
class SignInScreen extends StatelessWidget {
  const SignInScreen({super.key, required this.signIn, this.onBack});

  final SignIn signIn;

  /// Back to the chats that this device has already.
  final VoidCallback? onBack;

  @override
  Widget build(BuildContext context) => Scaffold(
    body: SafeArea(
      child: Center(
        child: SingleChildScrollView(
          padding: const EdgeInsets.all(24),
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 420),
            child: ValueListenableBuilder(
              valueListenable: signIn.state,
              builder: (context, state, _) => _content(context, state),
            ),
          ),
        ),
      ),
    ),
  );

  Widget _content(BuildContext context, SignInState state) {
    final idle = state.step == SignInStep.idle;
    final actions = [
      for (final action in state.step.actions)
        (action.label, () => signIn.act(action)),
      if (idle && onBack != null) ('Back to your chats', onBack!),
    ];
    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        const Text(
          'Lalia',
          textAlign: TextAlign.center,
          style: TextStyle(fontSize: 28),
        ),
        const SizedBox(height: Lalia.pad),
        Semantics(
          liveRegion: true,
          child: Text(state.text, textAlign: TextAlign.center),
        ),
        const SizedBox(height: Lalia.pad),
        if (idle) ...[
          TextFormField(
            initialValue: signIn.name,
            onChanged: (text) => signIn.name = text,
            onFieldSubmitted: (_) => signIn.act(SignInAction.signIn),
            decoration: const InputDecoration(
              labelText: 'Your name',
              helperText: 'Left empty, it is your name at Discord.',
            ),
          ),
          const SizedBox(height: Lalia.pad),
        ],
        if (state.page case final page?) ...[
          SelectableText(
            '$page',
            style: TextStyle(fontSize: 12, color: Look.of(context).textDim),
          ),
          const SizedBox(height: Lalia.pad),
        ],
        for (final (i, (label, press)) in actions.indexed) ...[
          if (i > 0) const SizedBox(height: Lalia.gap),
          i == 0
              ? FilledButton(onPressed: press, child: Text(label))
              : TextButton(onPressed: press, child: Text(label)),
        ],
      ],
    );
  }
}
