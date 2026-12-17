/// What the app knows of each chat's history when the core sends windows
/// of it rather than all of it.  See "History scaling" in
/// `doc/contract.md`.
library;

import 'dart:collection';

import 'protocol.dart';

/// One chat's history as far as it is known.
class _Chat {
  _Chat(this.rows, this.total) : run = _run(rows, total);

  /// The known rows by their index in the chat.
  final Map<int, Row> rows;

  /// How many rows the chat has, known or not; null until the core says.
  final int? total;

  /// The known rows that end at the newest with none missing between.
  final List<Row> run;

  /// Whether the newest row is known, so that [run] is the chat's end.
  bool get ended => total == 0 || run.isNotEmpty;

  static List<Row> _run(Map<int, Row> rows, int? total) {
    final run = <Row>[];
    for (var i = (total ?? 0) - 1; i >= 0; i--) {
      final row = rows[i];
      if (row == null) break;
      run.add(row);
    }
    return List.unmodifiable(run.reversed);
  }
}

/// The rows the core has sent, merged by chat and index.
///
/// Give [apply] every snapshot of one core process in the order it
/// arrived, whatever it is: full or windowed, a page, an error,
/// unsolicited.  When the process is replaced, go on from [restart].
/// Tell [subscribing] the `seq` of every request for a subscription
/// or for full snapshots.  A value never changes; these return the
/// next one.
///
/// A row once known stays known, and current, since the core sends every
/// row that changes, until a full snapshot replaces everything or a
/// snapshot does not follow the one before, when all that was known is
/// dropped for what that snapshot says and [resubscribe] is set.
class History {
  const History._(this.latest, this._unsure, this._asked, this._chats);

  /// Before any snapshot.
  static const History empty = History._(Snapshot.empty, false, null, {});

  /// The newest snapshot.  All it says apart from rows is how things
  /// stand: `online`, `storageError`, `reactions`, the directory and the
  /// notes, and in `error` the outcome of the command it answers.
  final Snapshot latest;

  /// The `rev` of the newest snapshot, or zero.
  int get rev => latest.rev;

  /// Whether the newest snapshot was windowed.  If not, every row is
  /// known.
  bool get windowed => latest.windows != null;

  /// Whether a snapshot has failed to follow the one before, or the
  /// core has been replaced, and no request made since has been
  /// answered without an error.
  final bool _unsure;

  /// The `seq` of the request for a subscription that is on its way.
  final int? _asked;

  /// Whether to ask now for the snapshots wanted, windowed or full, and
  /// tell [subscribing]: an answer went missing or the core started
  /// again, and no such request is on its way.  Rows that come in the
  /// meantime, in pages too, do not settle it, however complete they
  /// look; only the answer to the request does.
  bool get resubscribe => _unsure && _asked == null;

  /// Nothing is known of a core that has just been started in place of
  /// the one before, and it has no subscription.  Its `rev` counts from
  /// one again, which alone would not tell: were its first snapshots
  /// lost, a later one could seem to follow the old core's last.
  History restart() => const History._(Snapshot.empty, true, null, {});

  /// A request for a subscription, or for full snapshots, has been sent
  /// with this [seq].  Its answer, if it is not an error, is the whole
  /// of what was asked for, and ends the need to [resubscribe].
  History subscribing(int seq) => History._(latest, _unsure, seq, _chats);

  /// By chat id, with an entry for every chat of the directory.
  final Map<String, _Chat> _chats;

  /// How many rows [chat] has, known or not; null if the core has not
  /// said.
  int? total(String chat) => _chats[chat]?.total;

  /// Every known row of [chat] by its index, which includes rows that
  /// [rowsOf] leaves out because rows between them and the newest are
  /// missing: unfinished deliveries and rows that changed.
  Map<int, Row> known(String chat) =>
      UnmodifiableMapView(_chats[chat]?.rows ?? const {});

  /// The latest rows of [chat], oldest first, with none missing between
  /// the first and the newest.  The first one's index is [start].
  List<Row> rowsOf(String chat) => _chats[chat]?.run ?? const [];

  /// The index in [chat] of the first of [rowsOf]; with none, the
  /// chat's length.
  int start(String chat) => (total(chat) ?? 0) - rowsOf(chat).length;

  /// Whether [chat] has, or may have, rows before those of [rowsOf].
  bool hasEarlier(String chat) =>
      start(chat) > 0 || !(_chats[chat]?.ended ?? true);

  /// The command that asks for up to [limit] rows of [chat] before those
  /// of [rowsOf], or null if there are none.
  Command? earlier(String chat, {required int limit}) {
    if (!hasEarlier(chat)) return null;
    final first = rowsOf(chat).firstOrNull;
    // Without the newest row there is nothing to page back from.
    return first == null
        ? Command.subscribe(limit: limit)
        : Command.page(chat: chat, limit: limit, before: first.id);
  }

  /// What is known once [s] has arrived.
  History apply(Snapshot s) {
    // One that has been taken in already, or that came before one that
    // has, says nothing new.
    if (s.rev <= rev) return this;
    final windows = s.windows;
    final follows = rev == 0 || s.rev == rev + 1;
    final answered = _asked != null && s.seq == _asked;
    final chats = windows != null && follows ? {..._chats} : <String, _Chat>{};
    final updates = {for (final c in s.chats) c.id: <int, Row>{}};
    for (final row in [...s.rows, ...?s.extra]) {
      final rows = updates.putIfAbsent(row.chat, () => {});
      // A full snapshot has every row, so a row's place is its index.
      final index = windows == null ? rows.length : row.index;
      if (index != null) rows[index] = row;
    }
    for (final MapEntry(key: chat, value: rows) in updates.entries) {
      final old = chats[chat];
      final stated = windows == null
          ? rows.length
          : windows[chat]?.total ?? old?.total;
      // A row beyond the total last stated is news of a longer chat.
      final total = stated == null
          ? null
          : rows.keys.fold(stated, (most, i) => i < most ? most : i + 1);
      // Nothing new about this chat: what was known of it stands.
      if (old != null && rows.isEmpty && total == old.total) continue;
      chats[chat] = _Chat({...?old?.rows, ...rows}, total);
    }
    return History._(
      s,
      (_unsure || !follows) && !(answered && s.error == null),
      // The answer to a request made before a gap may be what was lost.
      answered || !follows ? null : _asked,
      chats,
    );
  }
}
