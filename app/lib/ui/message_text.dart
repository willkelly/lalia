import '../core/links.dart';
import '../core/protocol.dart' show Row;
import '../core/search.dart' show Mark, NameMark, SnippetPiece, snippet;
import 'calendar_time.dart';
import 'model.dart';
import 'store.dart';

extension Reading on Store {
  Iterable<int> get changingTimes sync* {
    for (final row in state.core.rows) {
      if (row.outside != null &&
          row.text.contains(':R>') &&
          state.visible(row.chat)) {
        yield* relativeTimes(
          row.text,
          spoilerOpen: (at) => state.spoilerOpen(row, at),
        );
      }
    }
    if (state.search case final search?) {
      for (final hit in search.hits) {
        if (hit.row.outside != null) yield* relativeTimes(hit.row.text);
      }
    }
    if (state.dialog case MentionsDialog(:final rows)) {
      for (final row in rows) {
        if (row.outside != null) yield* relativeTimes(row.text);
      }
    }
    if (state.core.alerts case final alerts?
        when state.channelPrefs.messageText) {
      for (final alert in alerts.chats) {
        if (alert.outside != null) yield* relativeTimes(alert.text);
      }
    }
  }

  String signTime(int ms, String style) =>
      messageTime(ms, style, calendarOffset, wallClock());

  /// Keep the search words (or the call to me) as the excerpt's anchor.
  List<SnippetPiece> excerpt(Row row, {List<Mark>? marks}) {
    final message = messageText(row);
    final names = <NameMark>[];
    if (row.outside == null && row.text.contains('@')) {
      final links = message.addresses().iterator;
      var more = links.moveNext();
      for (final (:range, :mine) in mentionNames.signed(row)) {
        while (more &&
            links.current.start + links.current.text.length <= range.start) {
          more = links.moveNext();
        }
        if (!more || range.end <= links.current.start) {
          names.add((start: range.start, end: range.end, mine: mine));
        }
      }
    }
    return snippet(
      message,
      marks ??
          [
            for (final n in names)
              if (n.mine) (start: n.start, end: n.end),
          ],
      names: names,
      discordMe: row.namesMe ? state.core.discordMe : null,
    );
  }

  /// A selection can be comparing an old view with the current one.
  MessageText messageText(Row row, {UiState? view}) {
    final s = view ?? state;
    return MessageText(
      row.text,
      channels: row.channels,
      channel: s.channelLabel,
      writers: row.outside == null ? null : s.core.writerNames,
      time: signTime,
      names: mentionNames
          .signed(row)
          .map((n) => (start: n.range.start, end: n.range.end)),
    );
  }
}
