part of 'pane.dart';

/// The choices of a poll below its question. A press votes at once.
class _PollChoices extends StatelessWidget {
  const _PollChoices({
    required this.store,
    required this.row,
    required this.poll,
  });
  final Store store;
  final Row row;
  final Poll poll;

  @override
  Widget build(BuildContext context) {
    final s = store.state;
    final msg = s.messageId(row);
    final mine = s.myChoices(row);
    final open = msg != null && s.canVote(row);
    final tally = s.tally(row, poll);
    return Padding(
      padding: const EdgeInsets.only(top: 4, bottom: 4),
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 480),
        child: Semantics(
          container: true,
          explicitChildNodes: true,
          label:
              'Poll: \u2068${row.text.replaceAll(labelControls, '\uFFFD')}\u2069',
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            spacing: 4,
            children: [
              for (final (n, text) in poll.choices.indexed)
                _choice(
                  context,
                  n,
                  text,
                  // A version that knows only half of the poll counts nothing.
                  poll.newer ? null : tally,
                  mine: !poll.newer && mine.contains(n),
                  press: open
                      ? () => store.dispatch(PressChoice(row.chat, msg, n))
                      : null,
                ),
              if (!poll.newer)
                Text(
                  pollSummary(poll, tally),
                  strutStyle: logStrut,
                  style: TextStyle(fontSize: 13, color: Look.of(context).soft),
                ),
            ],
          ),
        ),
      ),
    );
  }

  Widget _choice(
    BuildContext context,
    int n,
    String text,
    Tally? tally, {
    required bool mine,
    required VoidCallback? press,
  }) {
    final look = Look.of(context);
    final several = poll.most > 1;
    final voters = tally?.names[n] ?? const [];
    final share = voters.isEmpty ? 0.0 : voters.length / tally!.voters;
    final before = tally == null ? null : pollAtClose(tally, n);
    return Pressable(
      identifier: ident('choice', row.chat, row.id, '$n'),
      label: [
        '\u2068${text.replaceAll(labelControls, '\uFFFD')}\u2069',
        if (tally != null) ...[
          '${voters.length} of ${tally.voters} people',
          mine ? 'your choice' : 'not your choice',
          ?before,
        ],
      ].join(', '),
      selected: mine,
      enabled: press != null,
      onTap: press,
      radius: Lalia.radius,
      child: DecoratedBox(
        decoration: BoxDecoration(
          border: Border.all(color: mine ? look.aqua : look.textFaint),
          borderRadius: BorderRadius.circular(Lalia.radius),
          gradient: LinearGradient(
            colors: [
              look.chipOn,
              look.chipOn,
              Colors.transparent,
              Colors.transparent,
            ],
            stops: [0, share, share, 1],
          ),
        ),
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 6),
          child: m.Row(
            spacing: 8,
            children: [
              // A sign to press stands only where a press does something.
              if (press != null || mine)
                Glyph(
                  switch ((several, mine)) {
                    (true, true) => Icons.check_box,
                    (true, false) => Icons.check_box_outline_blank,
                    (false, true) => Icons.radio_button_checked,
                    (false, false) => Icons.radio_button_unchecked,
                  },
                  size: 18,
                  color: mine ? look.aqua : look.soft,
                ),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(text, style: TextStyle(color: look.text)),
                    for (final line in [
                      if (voters.isNotEmpty) voters.join(', '),
                      ?before,
                    ])
                      Text(
                        line,
                        style: TextStyle(fontSize: 12, color: look.soft),
                      ),
                  ],
                ),
              ),
              if (tally != null)
                Text(
                  '${voters.length}',
                  style: Lalia.tabular.copyWith(
                    fontWeight: FontWeight.w600,
                    color: look.soft,
                  ),
                ),
            ],
          ),
        ),
      ),
    );
  }
}
