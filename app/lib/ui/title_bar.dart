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
      color: Lalia.titleBar,
      child: LayoutBuilder(
        builder: (context, box) => _bar(context, box.maxWidth, target),
      ),
    );
  }

  Widget _bar(BuildContext context, double width, double target) {
    final state = store.state;
    final review =
        !friends &&
        (store.draftError != null ||
            store.unsavedDrafts != null ||
            store.draftBackup != null ||
            store.draftsUnchecked ||
            state.core.recoveredWork.isNotEmpty ||
            state.core.recoveryMissed ||
            store.unavailableDrafts.isNotEmpty);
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
            child: const SizedBox.square(
              key: ValueKey('brand'),
              dimension: 8,
              child: ColoredBox(color: Lalia.aqua),
            ),
          ),
        ),
        if (brand)
          const Text(
            'Lalia',
            style: TextStyle(
              color: Lalia.chrome,
              fontSize: 13,
              fontWeight: FontWeight.w600,
            ),
          ),
        if (tabs) ...[
          if (brand) const SizedBox(width: Lalia.gap),
          for (final people in [false, true]) _tab(people, words, target),
        ],
        if (review)
          Pressable(
            identifier: 'review-drafts',
            label: label,
            tooltip: true,
            radius: Lalia.radius,
            onTap: () => store.dispatch(const ReviewDrafts()),
            child: Container(
              height: double.infinity,
              constraints: BoxConstraints(minWidth: target),
              alignment: Alignment.center,
              padding: EdgeInsets.symmetric(horizontal: spelledOut ? 12 : 0),
              child: spelledOut
                  ? const Text(
                      label,
                      style: TextStyle(color: Lalia.aqua, fontSize: 14),
                    )
                  : const Glyph(
                      Icons.note_alt_outlined,
                      size: 20,
                      color: Lalia.aqua,
                    ),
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
                            style: const TextStyle(
                              fontSize: 13,
                              color: Lalia.soft,
                            ),
                          ),
                        ),
                      ),
                    ),
                  ],
                  RoomChip(store: store),
                  for (final id in state.activity) _activity(state, id, target),
                ],
              ),
            ),
          ),
        const SizedBox(width: 12),
        _status(statusWidth, target, em),
        if (overview)
          Pressable(
            identifier: 'overview',
            label: 'Overview',
            tooltip: true,
            radius: Lalia.radius,
            onTap: () => store.dispatch(const OpenOverview()),
            child: SizedBox.square(
              dimension: target,
              child: const Center(
                child: Glyph(Icons.grid_view, size: 18, color: Lalia.soft),
              ),
            ),
          ),
      ],
    );
  }

  Widget _tab(bool people, bool words, double target) {
    final selected = friends == people;
    final label = people ? 'Friends' : 'Chat';
    final color = selected ? Lalia.accent : Lalia.textDim;
    return Pressable(
      identifier: people ? 'show-friends' : 'show-chat',
      label: label,
      selected: selected,
      radius: Lalia.radius,
      tooltip: !words,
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
              color: selected ? Lalia.accent : Colors.transparent,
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

  Widget _status(double width, double target, double em) {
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
          style: const TextStyle(fontSize: 13, color: Lalia.soft),
        ),
      );
    }
    final error = state.coreStopped != null
        ? 'Stopped: ${state.coreStopped}'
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
            ? state.core.networkId == null
                  ? 'Saving note drafts…'
                  : 'Saving local drafts…'
            : state.core.simulated
            ? simulation
            : store.draftWarning);
    if (message == null) return const SizedBox.shrink();
    final compact =
        message == simulation && width < target + simulation.length * em;
    final color = error != null ? Lalia.problem : Lalia.soft;
    return Semantics(
      identifier: 'status',
      container: true,
      liveRegion: true,
      label: message,
      button: true,
      child: Tooltip(
        message: compact ? message : 'Show status',
        excludeFromSemantics: true,
        child: InkWell(
          onTap: () => store.dispatch(ShowStatus(message)),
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
  Widget _activity(UiState state, String id, double target) {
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
        tooltip: true,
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
                  style: Lalia.tabular.copyWith(fontSize: 13, color: Lalia.dim),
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
