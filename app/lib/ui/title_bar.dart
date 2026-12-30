part of 'app.dart';

class TitleBar extends StatelessWidget {
  const TitleBar({super.key, required this.store, this.friends = false});

  final Store store;
  final bool friends;

  @override
  Widget build(BuildContext context) {
    final target = buttonSize(context, 32);
    final scale = lineScale(context);
    final compact = store.state.core.networkId != null && scale > 1.5;
    return Container(
      height: max((compact ? 24 : 38) * scale, target + 1),
      padding: const EdgeInsets.symmetric(horizontal: 14),
      color: Look.of(context).titleBar,
      child: LayoutBuilder(
        builder: (context, box) => _bar(context, box.maxWidth, target),
      ),
    );
  }

  Widget _bar(BuildContext context, double width, double target) {
    final look = Look.of(context);
    final state = store.state;
    final review =
        !friends &&
        (store.draftError != null ||
            store.unsavedDrafts != null ||
            store.draftBackup != null ||
            store.draftsUnchecked ||
            state.core.recoveredWork.isNotEmpty ||
            state.core.recoveryMissed);
    final scaler = MediaQuery.textScalerOf(context);
    final em = scaler.scale(13);
    // Reserve both actions and room for the space first. Allow one
    // em per letter for the labels, even with a wide font.
    const label = 'Review drafts';
    final tabs = friends || state.hasFriends;
    final overview = !friends && state.activeItem != null;
    final available = width - 17 - 2 * 12 - (overview ? target : 0);
    final words = available >= 15 * em + (review ? 2 : 1) * target + 40;
    final room = available - (tabs ? (words ? 11 * em + 40 : 2 * target) : 0);
    final brandWidth = 'Lalia'.length * em;
    final brand = room >= (review ? 2 : 1) * target + brandWidth + 4 * em;
    final remaining = room - (brand ? brandWidth : 0);
    final labelWidth = label.length * scaler.scale(14) + 24;
    final spelledOut = remaining >= labelWidth + target + 16 * em;
    final reviewWidth = review ? (spelledOut ? labelWidth : target) : 0;
    // Leave at least two fifths to the scrollable space and activity.
    final statusWidth = max(target, (remaining - reviewWidth) * 3 / 5);
    return m.Row(
      children: [
        // Drawn, not written: a font may have no such character.
        Padding(
          padding: const EdgeInsets.only(right: 9),
          child: Transform.rotate(
            angle: pi / 4,
            child: SizedBox.square(
              key: ValueKey('brand'),
              dimension: 8,
              child: ColoredBox(color: look.aqua),
            ),
          ),
        ),
        if (brand)
          Text(
            'Lalia',
            style: TextStyle(
              color: look.chrome,
              fontSize: 13,
              fontWeight: FontWeight.w600,
            ),
          ),
        if (tabs) ...[
          if (brand) const SizedBox(width: Lalia.gap),
          for (final people in [false, true])
            _tab(context, people, words, target),
        ],
        if (review)
          Pressable(
            identifier: 'review-drafts',
            label: label,
            showHint: true,
            radius: Lalia.radius,
            onTap: () => store.dispatch(const ReviewDrafts()),
            child: Container(
              height: double.infinity,
              constraints: BoxConstraints(minWidth: target),
              alignment: Alignment.center,
              padding: EdgeInsets.symmetric(horizontal: spelledOut ? 12 : 0),
              child: spelledOut
                  ? Text(
                      label,
                      style: TextStyle(color: look.aqua, fontSize: 14),
                    )
                  : Glyph(Icons.note_alt_outlined, size: 20, color: look.aqua),
            ),
          ),
        // Where the person is, and what waits elsewhere (N03).  It
        // scrolls, so no number of waiting conversations overflows.
        if (friends)
          const Spacer()
        else
          Expanded(
            child: SingleChildScrollView(
              scrollDirection: Axis.horizontal,
              child: m.Row(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  if (state.activeSpace.name case final name?) ...[
                    const Center(
                      child: SizedBox(
                        height: 16,
                        child: VerticalDivider(width: 12),
                      ),
                    ),
                    Center(
                      child: Semantics(
                        identifier: 'space',
                        container: true,
                        label: 'Space on screen',
                        child: ConstrainedBox(
                          constraints: const BoxConstraints(maxWidth: 180),
                          child: Text(
                            name,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: TextStyle(fontSize: 13, color: look.soft),
                          ),
                        ),
                      ),
                    ),
                  ],
                  RoomChip(store: store),
                  for (final id in state.activity)
                    _activity(context, state, id, target),
                ],
              ),
            ),
          ),
        const SizedBox(width: 12),
        _status(context, statusWidth, target, em),
        if (overview)
          Pressable(
            identifier: 'overview',
            label: 'Overview',
            showHint: true,
            radius: Lalia.radius,
            onTap: () => store.dispatch(const OpenOverview()),
            child: SizedBox.square(
              dimension: target,
              child: Center(
                child: Glyph(Icons.grid_view, size: 18, color: look.soft),
              ),
            ),
          ),
      ],
    );
  }

  Widget _tab(BuildContext context, bool people, bool words, double target) {
    final look = Look.of(context);
    final selected = friends == people;
    final label = people ? 'Friends' : 'Chat';
    final color = selected ? look.accent : look.textDim;
    return Pressable(
      identifier: people ? 'show-friends' : 'show-chat',
      label: label,
      selected: selected,
      radius: Lalia.radius,
      showHint: !words,
      onTap: () {
        if (selected) return;
        store.dispatch(
          people ? const OpenMembers(friends: true) : const Escape(),
        );
      },
      child: Container(
        alignment: Alignment.center,
        constraints: BoxConstraints(minWidth: target, minHeight: target),
        padding: EdgeInsets.symmetric(horizontal: words ? 8 : 0),
        decoration: BoxDecoration(
          border: Border(
            bottom: BorderSide(
              color: selected ? look.accent : Colors.transparent,
              width: 2,
            ),
          ),
        ),
        child: words
            ? Text(
                label,
                style: TextStyle(
                  color: color,
                  fontSize: 13,
                  fontWeight: FontWeight.w600,
                ),
              )
            : Glyph(
                people ? Icons.people_outline : Icons.chat_bubble_outline,
                size: 18,
                color: color,
              ),
      ),
    );
  }

  Widget _status(BuildContext context, double width, double target, double em) {
    final look = Look.of(context);
    final state = store.state;
    final jump = state.jump;
    if (jump != null) {
      final digits = '${jump}__'.substring(0, 2);
      final prompt = 'Jump to $digits · Esc cancels';
      return Semantics(
        identifier: 'status',
        container: true,
        liveRegion: true,
        child: Text(
          width >= prompt.length * em ? prompt : digits,
          semanticsLabel: prompt,
          style: TextStyle(fontSize: 13, color: look.soft),
        ),
      );
    }
    final error = state.coreStopped != null
        ? 'Stopped'
        : store.draftError ??
              store.unsavedDrafts ??
              (state.core.storageError != null
                  ? 'Problem: ${state.core.storageError}'
                  : state.lastError != null
                  ? '${state.errorUnprompted ? 'Problem' : 'Refused'}: ${state.lastError}'
                  : null);
    const simulation = 'Simulation · No chat peers';
    final message =
        error ??
        state.catalogNotice ??
        (store.savingDrafts
            ? 'Saving local drafts…'
            : state.core.simulated
            ? simulation
            : store.draftWarning);
    if (message == null) return const SizedBox.shrink();
    final compact =
        message == simulation && width < target + simulation.length * em;
    final color = error != null ? look.problem : look.soft;
    return Semantics(
      identifier: 'status',
      container: true,
      liveRegion: true,
      label: message,
      button: true,
      child: Hint(
        compact ? message : 'Show status',
        excludeFromSemantics: true,
        child: inkTarget(
          // Why it stopped stands in the line below the bar.
          onTap: () => store.dispatch(ShowStatus(state.coreStopped ?? message)),
          borderRadius: BorderRadius.circular(Lalia.radius),
          child: ExcludeSemantics(
            child: m.Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                if (width >= target + 4 * em)
                  ConstrainedBox(
                    constraints: BoxConstraints(maxWidth: width - target),
                    child: Text(
                      compact ? 'Simulation' : message,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(fontSize: 13, color: color),
                    ),
                  ),
                SizedBox(
                  width: target,
                  height: double.infinity,
                  child: Glyph(
                    error != null ? Icons.error_outline : Icons.info_outline,
                    size: 20,
                    color: color,
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }

  /// A conversation with unread messages in another space.
  /// Choosing it goes there; until then nothing moves.
  Widget _activity(
    BuildContext context,
    UiState state,
    String id,
    double target,
  ) {
    final label = [
      state.labelName(id),
      '${UiState.unreadLabel(state.badgeCount(id))} unread',
      if (state.spaces[state.place(id)!.space].name case final name?)
        'in $name',
    ].join(', ');
    void go() => store.dispatch(SelectChat(id));
    return Padding(
      padding: const EdgeInsets.only(left: 8),
      child: Pressable(
        identifier: ident('activity', id),
        label: label,
        showHint: true,
        onTap: go,
        radius: 5,
        child: ConstrainedBox(
          constraints: BoxConstraints(minWidth: target),
          child: m.Row(
            mainAxisAlignment: MainAxisAlignment.center,
            children: [
              ConstrainedBox(
                constraints: const BoxConstraints(maxWidth: 160),
                child: Text(
                  state.numbers[id] == null
                      ? state.name(id) ?? id
                      : two(state.numbers[id]),
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: Lalia.tabular.copyWith(
                    fontSize: 13,
                    color: Look.of(context).dim,
                  ),
                ),
              ),
              const SizedBox(width: 4),
              Badge(state.badgeCount(id), filled: true),
            ],
          ),
        ),
      ),
    );
  }
}
