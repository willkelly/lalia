import 'package:flutter/material.dart';

import '../core/protocol.dart' as chat show Row;
import '../core/search.dart' show snippet;
import 'calendar_time.dart' show shortDay;
import 'ident.dart';
import 'message_text.dart';
import 'model.dart';
import 'pane.dart' show LogScrollView, clock;
import 'store.dart';
import 'theme.dart';

class Mentions extends StatefulWidget {
  const Mentions({super.key, required this.store, required this.dialog});
  final Store store;
  final MentionsDialog dialog;

  @override
  State<Mentions> createState() => _MentionsState();
}

class _MentionsState extends State<Mentions> {
  var _scroll = ScrollController(keepScrollOffset: false);
  final _keys = <(String, String), (GlobalKey, chat.Row)>{};
  late MentionAnchor? _restore = widget.dialog.anchor;
  int _split = 0;

  Iterable<(chat.Row, double)> _onScreen() sync* {
    final view = context.findRenderObject();
    final bottom = _scroll.position.viewportDimension;
    for (final (key, row) in _keys.values) {
      final box = key.currentContext?.findRenderObject();
      if (box is! RenderBox || !box.attached || !box.hasSize) continue;
      final top = box.localToGlobal(Offset.zero, ancestor: view).dy;
      if (top < bottom && top + box.size.height > 0) yield (row, top);
    }
  }

  // One partially visible message gives the exact position, even with
  // wrapped excerpts. Do not estimate the heights of incoming messages.
  MentionAnchor? _visible() {
    if (!_scroll.hasClients ||
        _scroll.offset <= _scroll.position.minScrollExtent) {
      return null;
    }
    for (final (row, top) in _onScreen()) {
      if (top <= 0) {
        return (chat: row.chat, id: row.eventId ?? row.id, top: top);
      }
    }
    return null;
  }

  void _report() {
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted || !_scroll.hasClients) return;
      _keys.removeWhere((_, entry) => entry.$1.currentContext == null);
      final state = widget.store.state;
      if (!state.windowFocused ||
          state.dialog != widget.dialog ||
          _restore != null ||
          _scroll.position.isScrollingNotifier.value ||
          ModalRoute.of(context)?.isCurrent == false) {
        return;
      }
      widget.store.reportEdits(_onScreen().map((entry) => entry.$1));
    });
  }

  @override
  void dispose() {
    _scroll.dispose();
    super.dispose();
  }

  @override
  void didUpdateWidget(Mentions oldWidget) {
    super.didUpdateWidget(oldWidget);
    final before = oldWidget.dialog.hits;
    final d = widget.dialog;
    if (identical(d.hits, before)) return;
    if (before.isNotEmpty &&
        (d.hits.length < before.length ||
            d.hits[before.length - 1] != before.last)) {
      _restore ??= _visible();
    }
    // A replacement may arrive before the empty list is painted. Neither
    // half of the old list is valid while we look for the anchor again.
    if (d.hits.length < before.length) {
      _keys.clear();
      _split = 0;
    }
    final anchor = _restore;
    if (anchor != null && d.hits.isNotEmpty) {
      // On Back the anchor can be in the preceding page. Until the page
      // below it returns, the bottom edge would clamp its position.
      if (d.reading && d.anchor == anchor) return;
      final i = d.hits.indexWhere(
        (h) =>
            h.row.chat == anchor.chat &&
            (h.row.eventId ?? h.row.id) == anchor.id,
      );
      if (i < 0 && d.reading) return;
      _restore = null;
      if (i < 0) return;
      _split = i + 1;
      _keys.clear();
      final old = _scroll;
      _scroll = ScrollController(
        initialScrollOffset: -anchor.top,
        keepScrollOffset: false,
      );
      WidgetsBinding.instance.addPostFrameCallback((_) => old.dispose());
    }
  }

  @override
  Widget build(BuildContext context) {
    _report();
    final d = widget.dialog;
    final status = switch (d) {
      _ when d.failed => 'Could not read mentions.',
      _ when d.incomplete => 'Some messages are unavailable.',
      _ when d.reading => 'Looking through older messages…',
      _ when d.more => null,
      _ when d.hits.isEmpty => 'No mentions or replies yet.',
      _ => 'That is all.',
    };
    return Column(
      children: [
        Expanded(child: _list(d)),
        SizedBox(
          height: 56,
          child: Row(
            mainAxisAlignment: MainAxisAlignment.center,
            children: [
              if (status != null)
                Flexible(
                  child: Semantics(
                    liveRegion: true,
                    child: Text(status, textAlign: TextAlign.center),
                  ),
                ),
              if (d.more && !d.reading)
                TextButton(
                  onPressed: () => widget.store.dispatch(const MoreMentions()),
                  child: Text(d.failed ? 'Try again' : 'More'),
                ),
            ],
          ),
        ),
      ],
    );
  }

  Widget _list(MentionsDialog d) {
    Widget item(int i) {
      if (i == 0) {
        final reason = d.missing;
        return reason == null ? const SizedBox.shrink() : _note(reason);
      }
      final row = d.hits[i - 1].row;
      final id = (row.chat, row.eventId ?? row.id);
      final key = _keys[id]?.$1 ?? GlobalKey();
      _keys[id] = (key, row);
      return _message(
        row,
        key,
        first: i == 1 && _split == 0 && _restore == null,
      );
    }

    const center = ValueKey('anchor');
    return NotificationListener<ScrollNotification>(
      onNotification: (event) {
        if (event is UserScrollNotification) _restore = null;
        if (event is ScrollEndNotification) _report();
        return false;
      },
      child: LogScrollView(
        key: ObjectKey(_scroll),
        controller: _scroll,
        center: center,
        slivers: [
          if (_split > 0)
            SliverList.builder(
              itemCount: _split,
              itemBuilder: (_, i) => item(_split - 1 - i),
            ),
          SliverList.builder(
            key: center,
            itemCount: d.hits.length + 1 - _split,
            itemBuilder: (_, i) => item(_split + i),
          ),
        ],
      ),
    );
  }

  Widget _note(String text) => Padding(
    padding: const EdgeInsets.symmetric(vertical: 12),
    child: Semantics(liveRegion: true, child: Text(text)),
  );

  Widget _message(chat.Row row, GlobalKey key, {required bool first}) {
    final store = widget.store;
    final state = store.state;
    final pieces = snippet(store.messageText(row), [
      if (row.namesMe)
        for (final r in store.mentionNames.matches(row.text, onlyMe: true))
          (start: r.start, end: r.end),
    ]);
    final reason = row.namesMe ? 'Mentioned you' : 'Replied to you';
    final who = '${state.writerName(row)} · ${state.labelName(row.chat)}';
    final when = [
      if (row.ts case final ms?)
        shortDay(ms, store.calendarOffset, now: store.wallClock()),
      clock(row.ts, store.calendarOffset),
    ].where((s) => s.isNotEmpty).join(' ');
    final excerpt = pieces.map((p) => p.text).join();
    return Padding(
      padding: const EdgeInsets.only(bottom: 6),
      child: Material(
        key: key,
        color: Lalia.accentTint,
        borderRadius: BorderRadius.circular(Lalia.radius),
        child: Semantics(
          identifier: ident('mention-message', row.chat, row.eventId ?? row.id),
          button: true,
          label: '$reason. $who. $when. $excerpt',
          child: InkWell(
            autofocus: first,
            borderRadius: BorderRadius.circular(Lalia.radius),
            onTap: () => store.dispatch(OpenMention(row, _visible())),
            child: ExcludeSemantics(
              child: Padding(
                padding: const EdgeInsets.symmetric(
                  horizontal: 12,
                  vertical: 10,
                ),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Wrap(
                      spacing: 12,
                      children: [
                        Text(
                          reason,
                          style: const TextStyle(
                            color: Lalia.accent,
                            fontWeight: FontWeight.w600,
                          ),
                        ),
                        Text(
                          when,
                          style: const TextStyle(color: Lalia.textDim),
                        ),
                      ],
                    ),
                    Text(who, maxLines: 2, overflow: TextOverflow.ellipsis),
                    if (excerpt.isNotEmpty)
                      Text.rich(
                        TextSpan(
                          children: [
                            for (final p in pieces)
                              TextSpan(
                                text: p.text,
                                style: p.marked
                                    ? const TextStyle(
                                        fontWeight: FontWeight.bold,
                                      )
                                    : null,
                              ),
                          ],
                        ),
                        maxLines: 2,
                        overflow: TextOverflow.ellipsis,
                      ),
                  ],
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }
}
