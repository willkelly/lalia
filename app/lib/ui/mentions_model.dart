part of 'model.dart';

/// Back keeps a place, never the contents of a message.
typedef MentionAnchor = ({String chat, String id, double top});

typedef MentionReturn = ({
  String chat,
  LogPosition target,
  String? at,
  MentionAnchor? anchor,
  int wanted,
});

class MentionsDialog extends Dialog {
  const MentionsDialog({
    this.hits = const [],
    this.revision,
    this.anchor,
    this.wanted = _hitsAhead,
    this.after,
    this.more = true,
    this.incomplete = false,
    this.failed = false,
    this.missing,
  });

  final List<MentionHit> hits;
  Iterable<Row> get rows => hits.map((h) => h.row);
  final int? revision;
  final MentionAnchor? anchor;
  final int wanted;
  final int? after;
  final bool more, incomplete, failed;
  final String? missing;

  bool get reading => !failed && more && hits.length < wanted;

  @override
  Map<String, Object?> toJson() => {
    'dialog': 'mentions',
    'items': [for (final r in rows) r.eventId],
    'more': more,
    'incomplete': incomplete,
    'failed': failed,
  };
}

int _newest(MentionHit a, MentionHit b) {
  final byTime = b.stamp.compareTo(a.stamp);
  if (byTime != 0) return byTime;
  final byChat = b.chat.compareTo(a.chat);
  return byChat != 0 ? byChat : b.tie.compareTo(a.tie);
}

sealed class MentionEvent extends UiEvent {
  const MentionEvent();
}

class OpenMentions extends MentionEvent {
  const OpenMentions();
}

class MoreMentions extends MentionEvent {
  const MoreMentions();
}

class OpenMention extends MentionEvent {
  const OpenMention(this.row, this.anchor);
  final Row row;
  final MentionAnchor? anchor;
}

class MentionsCounted extends MentionEvent {
  const MentionsCounted(this.revision, this.count);
  final int revision;
  final int? count;
}

class MentionsRead extends MentionEvent {
  const MentionsRead(this.number, this.page);
  final int number;
  final MentionPage? page;
}

class CountMentions extends Effect {
  const CountMentions(this.revision);
  final int revision;
}

class ReadMentions extends Effect {
  const ReadMentions(
    this.revision,
    this.number, {
    required this.open,
    this.after,
  });
  final int revision, number;
  final bool open;
  final int? after;
}

extension MentionState on UiState {
  // There is one paged read per window. Hand it to the dialog while it
  // covers the column, and back again without starting a second read.
  MentionsDialog? get mentionsView => switch (dialog) {
    MentionsDialog d => d,
    _ => _sideMentions,
  };

  void _showMentions(MentionsDialog next) {
    if (dialog is MentionsDialog) {
      dialog = next;
    } else {
      _sideMentions = next;
    }
  }

  int? get _revision => coreStopped == null ? core.mentionRevision : null;

  String? get missingMention {
    final back = mentionReturn;
    if (back == null) return null;
    if (!listed(back.chat)) return 'This chat can no longer be opened.';
    if (loading(back.chat) || conv(back.chat).jump != null) return null;
    final rows = rowsOf(back.chat);
    final row = rows.where((r) => positionOf(r) == back.target).firstOrNull;
    if (row?.gap == 'deleted') return 'This message was deleted.';
    // A later window can have moved past the message.
    if (row == null && conv(back.chat).at != back.at) return null;
    if (row == null || row.gap != null) return 'This message is unavailable.';
    return null;
  }

  void _mentions(MentionEvent event) {
    final d = mentionsView;
    final covered = drawerOpen || dialog != null && dialog is! MentionsDialog;
    switch (event) {
      case OpenMentions():
        if (_revision == null || dialog != null) return;
        drawerOpen = false;
        final back = mentionReturn;
        dialog =
            d ??
            MentionsDialog(
              anchor: back?.anchor,
              wanted: back?.wanted ?? _hitsAhead,
              missing: missingMention,
            );
        mentionReturn = null;
      case OpenMention(:final row, :final anchor):
        if (covered ||
            d == null ||
            !d.rows.contains(row) ||
            !layoutChat(row.chat)) {
          return;
        }
        if (!_openResult(row, beside: false)) return;
        mentionReturn = (
          chat: row.chat,
          target: positionOf(row),
          at: conv(row.chat).at,
          anchor: anchor,
          wanted: d.wanted,
        );
      case MoreMentions():
        if (covered || d == null || d.reading || !d.more) return;
        _showMentions(
          MentionsDialog(
            hits: d.hits,
            anchor: d.anchor,
            revision: d.revision,
            after: d.after,
            wanted: d.rows.length + _hitsAhead,
            incomplete: d.incomplete,
            missing: d.missing,
          ),
        );
      case MentionsCounted(:final revision, :final count):
        if (revision != _counting) return;
        _counting = null;
        _counted = (revision: revision, capped: count == 100);
        if (count != null) unreadMentions = count;
      case MentionsRead(:final number, :final page):
        final read = _readingMentions;
        if (d == null || number != _mentionCalls || read == null) {
          return;
        }
        _readingMentions = null;
        final hits = [
          if (page?.replace != true) ...d.hits,
          if (page != null)
            for (final hit in page.hits)
              if (listed(hit.row.chat) && !core.denied(hit.row.chat)) hit,
        ];
        if (page != null &&
            !page.replace &&
            d.hits.isNotEmpty &&
            page.hits.isNotEmpty &&
            _newest(d.hits.last, page.hits.first) > 0) {
          hits.sort(_newest);
        }
        _showMentions(
          MentionsDialog(
            hits: hits,
            revision: read,
            anchor: d.anchor,
            wanted: d.wanted,
            after: page == null ? d.after : number,
            more: page?.more ?? true,
            failed: page == null && read == _revision,
            incomplete: page?.incomplete ?? d.incomplete,
            missing: d.missing,
          ),
        );
    }
  }

  void _settleMentions(UiState before, List<Effect> effects) {
    final revision = _revision;
    final changed = before.channelScope != channelScope;
    final lost =
        changed ||
        core.discordMe != before.core.discordMe ||
        revision == null ||
        core != before.core &&
            before.core.chats.any(
              (c) =>
                  !before.core.denied(c.id) &&
                  (!listed(c.id) || core.denied(c.id)),
            );
    final reset = lost || core.mentionHistory != before.core.mentionHistory;
    if (lost) unreadMentions = null;
    if (reset || core.mentionMarks != before.core.mentionMarks) {
      _counting = null;
      _counted = null;
    }
    // Arrivals can only add to a known 99+. The number on screen can
    // also be left from before a failed read; only trust a fresh cap.
    if (revision != null &&
        _counting == null &&
        _counted?.revision != revision &&
        _counted?.capped != true) {
      _counting = revision;
      effects.add(CountMentions(revision));
    }
    // An edit or reaction supersedes the read. Keep the visible rows
    // until their replacement arrives, unless we lost access to them.
    if (reset) _readingMentions = null;
    if (dialog case MentionsDialog d when lost) {
      dialog = revision == null || changed
          ? null
          : MentionsDialog(wanted: d.wanted, missing: d.missing);
    }
    final side =
        mentionsColumn &&
        dialog is! MentionsDialog &&
        !windowHidden &&
        revision != null &&
        activeSpace.layout?.fixed.any(
              (c) => c.items.single.key == 'mentions',
            ) ==
            true;
    if (!side) {
      _sideMentions = null;
    } else if (lost) {
      _sideMentions = const MentionsDialog();
    } else {
      _sideMentions ??= before.mentionsView ?? const MentionsDialog();
    }
    if (changed ||
        core.discordMe != before.core.discordMe ||
        revision == null ||
        mentionReturn?.chat != activeChat ||
        typesInHeader) {
      mentionReturn = null;
    }
    if (mentionsView case final d?) {
      if (revision != null &&
          _readingMentions == null &&
          (d.reading || d.revision != revision)) {
        _readingMentions = revision;
        effects.add(
          ReadMentions(
            revision,
            ++_mentionCalls,
            open: true,
            after: reset ? null : d.after,
          ),
        );
      }
    } else if (before.mentionsView != null) {
      _readingMentions = null;
      effects.add(
        ReadMentions(before._revision!, ++_mentionCalls, open: false),
      );
    }
  }
}
