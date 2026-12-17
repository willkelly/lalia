part of 'app.dart';

class _NetworkNotices extends StatelessWidget {
  const _NetworkNotices({
    required this.store,
    required this.demo,
    required this.reconnectVoice,
    required this.fit,
    required this.height,
  });

  final Store store;
  final bool demo, reconnectVoice;
  final int fit;
  final double height;
  UiState get state => store.state;
  bool get _covered => state.dialog != null || state.drawerOpen;

  String _routeNotice(String endpoint, PeerRoute route) {
    final update = switch (route.updateNeeded) {
      'local' => 'Update Lalia on this device.',
      'remote' => 'This peer needs to update Lalia.',
      _ => 'One of the peers needs an update.',
    };
    return [
      state.memberName(endpoint),
      if (route.status == 'offline') 'offline',
      if (route.safeMode != null) 'text only',
      if (route.updateNeeded != null) update,
    ].join(' · ');
  }

  // Independent of transient errors, jump digits and modal content.
  // Wrap at the user's text size; even at very large scales leave room
  // to type and expose the whole notice to assistive technology.
  @override
  Widget build(BuildContext context) {
    // Include folded stacks: the notice itself can change how many fit.
    final columns = state.columnsFor(fit);
    bool showing(String id) => fit == 1
        ? state.activeChat == id
        : columns.any((column) => column.items.any((item) => item.chat == id));
    // Avoid applying Safe's own audience label to encrypted panes.
    final showingSafe =
        state.activeItem == null &&
            state.hasSafeChannel &&
            state.initialNetworkChat == null ||
        showing(safeChannel.id) && !safeAudienceInPane(state);
    final replacement = replacementWarning(state.core.networkReplacement);
    final update = switch (state.core.updateNeeded) {
      'local' => 'Update Lalia on this device.',
      'remote' =>
        state.dms.length == 1
            ? 'The other peer (${state.dms.single.name}) needs to update Lalia.'
            : 'The other peer needs to update Lalia.',
      _ => 'One of the peers needs an update.',
    };
    final direct =
        state.core.networkId == null &&
        state.core.textOnly &&
        state.activeChat != null &&
        state.activeChat != safeChannel.id;
    const upgrade = 'Update Lalia to keep sending.';
    final receiveOnly = state.core.networkReceiveOnly;
    final safeSend = state.core.networkSafeSend && state.hasSafeChannel;
    final messages = [
      if (demo)
        'Offline demo · No network. Changes disappear when you close Lalia.',
      ?replacement,
      if (safeSend)
        'Update Lalia to keep sending in other chats. Safe mode is available.'
      else if (receiveOnly)
        upgrade
      else if (state.core.networkReadOnly case final reason?)
        'Read-only: $reason',
      if (state.core.networkWarning case final warning?
          when !receiveOnly || warning != upgrade)
        'Warning: $warning',
      if (state.lastError == networkTextTooLong) networkTextTooLong,
      if (state.core.textOnly) 'Safe mode — text only. $update',
      if (state.core.safePending)
        'Update Lalia on this device to read pending Safe mode messages.',
      if (state.core.safePendingError)
        'Could not open pending Safe mode messages. The saved copy is untouched.',
      if (direct)
        'Sending is paused here. Select Safe mode to send. Drafts stay in their own chats.',
      if (showingSafe)
        state.core.networkId == null
            ? 'Safe mode channel: text only. Everyone on the network can read these messages. No conversation encryption.'
            : safeAudience,
      if (showingSafe && !state.hasSafeChannel)
        'Channel unavailable. Your draft is kept.',
      if (state.voiceLink == VoiceLink.unavailable && reconnectVoice)
        'Voice unavailable. Reconnect from Devices & recovery.',
      if (state.core.networkId != null &&
          showing(generalChannel.id) &&
          !state.listed(generalChannel.id))
        'General is unavailable. Your draft is kept.',
      for (final MapEntry(:key, value: route) in state.core.routes.entries)
        if (route.safeMode != null || route.updateNeeded != null)
          _routeNotice(key, route),
    ];
    final signIn = signInWarning(state.core);
    if (messages.isEmpty && signIn == null) return const SizedBox.shrink();
    final signInBusy =
        _covered ||
        state.jump != null ||
        state.coreStopped != null ||
        state.removingSignIn;
    final label = [?signIn, ...messages].join('\n');
    const review = 'Review replacement alert';
    final reviewAction = _covered || state.jump != null
        ? null
        : () => store.dispatch(const OpenNetworkSetup(alerts: true));
    return DecoratedBox(
      decoration: const BoxDecoration(
        color: Lalia.panelRaised,
        border: Border(left: BorderSide(color: Lalia.amber, width: 3)),
      ),
      child: m.Row(
        children: [
          Expanded(
            child: Semantics(
              identifier: 'safe-mode',
              container: true,
              liveRegion: true,
              label: label,
              child: ConstrainedBox(
                constraints: BoxConstraints(maxHeight: height / 4),
                child: SingleChildScrollView(
                  key: ValueKey(label),
                  primary: false,
                  padding: const EdgeInsets.fromLTRB(14, 6, 14, 4),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      if (signIn != null)
                        ExcludeSemantics(
                          child: Tooltip(
                            message: state.core.signInNotice?.endpoint ?? '',
                            child: Text(
                              signIn,
                              style: const TextStyle(
                                color: Lalia.amber,
                                fontSize: 13,
                                fontWeight: FontWeight.bold,
                              ),
                            ),
                          ),
                        ),
                      if (state.core.signInNotice case final notice?)
                        Wrap(
                          key: ValueKey(notice.grant),
                          children: [
                            TextButton(
                              onPressed: signInBusy
                                  ? null
                                  : () => store.dispatch(
                                      RecognizeSignIn(notice.grant),
                                    ),
                              child: const Text(
                                'Recognize',
                                semanticsLabel: 'I recognize this device',
                              ),
                            ),
                            if (notice.removeAt case final tip?)
                              TextButton(
                                key: ValueKey(tip),
                                onPressed: signInBusy
                                    ? null
                                    : () => store.dispatch(
                                        RemoveSignIn(notice.grant, tip),
                                      ),
                                child: state.removingSignIn
                                    ? const Text('Removing…')
                                    : const Text(
                                        'Remove',
                                        semanticsLabel:
                                            'Remove this device from my account',
                                      ),
                              ),
                          ],
                        ),
                      for (final text in messages)
                        ExcludeSemantics(
                          child: Text(
                            text,
                            style: TextStyle(
                              color: Lalia.amber,
                              fontSize: 13,
                              fontWeight: text == replacement
                                  ? FontWeight.bold
                                  : null,
                            ),
                          ),
                        ),
                    ],
                  ),
                ),
              ),
            ),
          ),
          if (replacement != null)
            if (MediaQuery.sizeOf(context).width <
                24 * MediaQuery.textScalerOf(context).scale(14))
              IconButton(
                tooltip: review,
                onPressed: reviewAction,
                icon: const Glyph(Icons.policy_outlined, size: 20),
              )
            else
              TextButton(
                onPressed: reviewAction,
                child: const Text('Review', semanticsLabel: review),
              ),
          if ((direct || safeSend && state.activeChat != safeChannel.id) &&
              state.hasSafeChannel)
            IconButton(
              tooltip: 'Open Safe mode',
              onPressed: _covered || state.jump != null
                  ? null
                  : () {
                      if (!_covered &&
                          state.jump == null &&
                          state.hasSafeChannel) {
                        store.dispatch(SelectChat(safeChannel.id));
                      }
                    },
              icon: const Glyph(Icons.arrow_forward, size: 20),
            ),
        ],
      ),
    );
  }
}
