import 'package:flutter/material.dart';

import '../core/locked.dart';
import 'model.dart';
import 'theme.dart';

/// Asks before Lalia goes on without a database that it cannot trust.
class LockedScreen extends StatefulWidget {
  const LockedScreen({
    super.key,
    required this.core,
    required this.unsent,
    this.problem,
    required this.onContinue,
    required this.onSignIn,
  });

  final LockedCore core;

  /// What was in the text boxes, to be copied.
  final List<Unsent> unsent;

  /// Why no choice is possible before the next start.
  final String? problem;
  final VoidCallback onContinue;

  /// In a new profile, which leaves this one as it is.
  final VoidCallback onSignIn;

  @override
  State<LockedScreen> createState() => _LockedScreenState();
}

class _LockedScreenState extends State<LockedScreen> {
  bool _kept = false;

  @override
  Widget build(BuildContext context) => Scaffold(
    body: SafeArea(
      child: Center(
        child: SingleChildScrollView(
          padding: const EdgeInsets.all(24),
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 480),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              mainAxisSize: MainAxisSize.min,
              children: [
                Text(
                  widget.core.title,
                  style: Theme.of(context).textTheme.headlineSmall,
                ),
                const SizedBox(height: Lalia.pad),
                Semantics(
                  liveRegion: true,
                  child: Text(
                    widget.problem ??
                        (_kept ? LockedCore.kept : widget.core.reason),
                  ),
                ),
                if (!_kept && widget.problem == null) ...[
                  const SizedBox(height: 24),
                  Wrap(
                    spacing: 12,
                    runSpacing: 8,
                    children: [
                      OutlinedButton(
                        autofocus: true,
                        onPressed: () => setState(() => _kept = true),
                        child: const Text('Keep locked'),
                      ),
                      if (widget.core.wayBack)
                        FilledButton(
                          onPressed: widget.onContinue,
                          child: const Text('Continue'),
                        )
                      else
                        FilledButton(
                          onPressed: widget.onSignIn,
                          child: const Text('Sign in to a new profile'),
                        ),
                    ],
                  ),
                ],
                if (widget.unsent.isNotEmpty) ...[
                  const SizedBox(height: 24),
                  const Text('Copy what you want to keep of your texts:'),
                  for (final (:title, :text) in widget.unsent) ...[
                    const Divider(),
                    Text(title),
                    SelectableText(text),
                  ],
                ],
              ],
            ),
          ),
        ),
      ),
    ),
  );
}
