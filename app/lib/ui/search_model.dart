part of 'model.dart';

/// The hits that are loaded beyond the place where the reader is.
const _hitsAhead = 50;

/// One question to the core and what it has found so far. The states are in
/// `doc/design/search.md`, section 5.
class MessageSearch {
  const MessageSearch._(
    this.question,
    this._number, {
    this.hits = const [],
    this.answer,
    this.asking = true,
    int wanted = _hitsAhead,
    bool again = false,
  }) : _wanted = wanted,
       _again = again;

  final SearchQuestion question;

  /// Tells its answers from those of an older question.
  final int _number;

  /// Newest first. Before the first [answer] those of the question before
  /// that fit this one too; newer ones can be missing among them.
  final List<FoundMessage> hits;
  final FoundPage? answer;
  final bool asking;
  final int _wanted;

  /// A chat became ready while it was asking.
  final bool _again;

  MessageSearch _with({
    List<FoundMessage>? hits,
    FoundPage? answer,
    bool? asking,
    int? wanted,
    bool? again,
  }) => MessageSearch._(
    question,
    _number,
    hits: hits ?? this.hits,
    answer: answer ?? this.answer,
    asking: asking ?? this.asking,
    wanted: wanted ?? _wanted,
    again: again ?? _again,
  );

  Map<String, Object?> toJson() => {
    'words': question.words,
    'chat': ?question.chat,
    'hits': [for (final hit in hits) hit.row.eventId],
    'asking': asking,
    'more': ?answer?.more,
    'failure': ?answer?.failure,
    'wanted': _wanted,
  };
}

/// Without a question the core stops looking.
class AskSearch extends Effect {
  const AskSearch(this.number, this.question, {required this.more});
  final int number;
  final SearchQuestion? question;
  final bool more;
}

class SearchAnswered extends UiEvent {
  const SearchAnswered(this.number, this.page);
  final int number;
  final FoundPage page;
}

/// The reader has come to the hit at [index].
class SearchFurther extends UiEvent {
  const SearchFurther(this.index);
  final int index;
}

/// Opens the chat of a hit at its message.
class OpenFound extends UiEvent {
  const OpenFound(this.row, {this.beside = false});
  final Row row;
  final bool beside;
}

/// The log has gone where [Conv.jump] wanted it.
class Jumped extends UiEvent {
  const Jumped(this.chat);
  final String chat;
}

extension on SearchPlace {
  SearchQuestion asked(String words, String? chat) =>
      (words: words, chat: chat, place: this);
}

extension _Searching on UiState {
  List<T> _matching<T>(
    String query,
    List<T> rows,
    List<String> Function(T) fields,
  ) {
    if (rows.isEmpty) return rows;
    final fits = matchWindow(query: query, rows: rows.map(fields).toList());
    return [
      for (final (i, row) in rows.indexed)
        if (fits[i]) row,
    ];
  }

  SearchQuestion? get _asked => switch (dialog) {
    PickerDialog(:final query, :final chat, :final filter)
        when coreStopped == null &&
            core.findsMessages &&
            query.trim().isNotEmpty =>
      switch (filter) {
        PickerFilter.all => SearchPlace.both,
        PickerFilter.messages => SearchPlace.texts,
        PickerFilter.files => SearchPlace.files,
        PickerFilter.people || PickerFilter.channels => null,
      }?.asked(query.trim(), chat),
    _ => null,
  };

  void _askAnew(
    List<Effect> effects,
    SearchQuestion question, {
    List<FoundMessage> hits = const [],
    int wanted = _hitsAhead,
  }) {
    search = MessageSearch._(question, ++_searches, hits: hits, wanted: wanted);
    effects.add(AskSearch(_searches, question, more: false));
  }

  void _found(SearchAnswered event) {
    final now = search;
    if (now == null || now._number != event.number) return;
    search = now._with(
      hits: [if (now.answer != null) ...now.hits, ...event.page.hits],
      answer: event.page,
      asking: false,
    );
  }

  void _further(int index) {
    if (search case final now? when index + _hitsAhead > now._wanted) {
      search = now._with(wanted: index + _hitsAhead);
    }
  }

  /// After every event: the search is the one that the palette wants, and it
  /// goes on by itself until enough is there.
  void _settleSearch(UiState before, List<Effect> effects) {
    final question = _asked, now = search;
    if (question == null) {
      search = null;
      if (now != null) effects.add(const AskSearch(0, null, more: false));
      return;
    }
    if (now?.question != question) {
      // Only bridge the first screenful while the new search starts. The
      // previous search may have paged through the entire history.
      final fit = _matching<FoundMessage>(
        question.words,
        [
          if (now != null && now.question.place == question.place)
            for (final hit in now.hits.take(_hitsAhead))
              if ((question.chat ?? hit.row.chat) == hit.row.chat) hit,
        ],
        (hit) => hit.isByFile
            ? [for (final file in hit.files) file.name]
            : [hit.row.text],
      );
      return _askAnew(effects, question, hits: fit);
    }
    var next = now!;
    // Only a deletion in a chat that is on the screen is known here. Any
    // other one shows when the hit is opened.
    if (before.core != core) {
      final present = {for (final r in core.rows) (r.chat, r.eventId)};
      final gone = {
        for (final r in before.core.rows)
          if (r.eventId != null && !present.contains((r.chat, r.eventId)))
            (r.chat, r.eventId),
      };
      final deleted = {
        for (final r in core.rows)
          if (r.gap == 'deleted') (r.chat, r.eventId),
      };
      final hits = [
        for (final hit in next.hits)
          if (listed(hit.row.chat) &&
              !gone.contains((hit.row.chat, hit.row.eventId)) &&
              !deleted.contains((hit.row.chat, hit.row.eventId)))
            hit,
      ];
      // A vanished line could have been erased or have scrolled beyond a
      // page boundary. Ask again, expiring any older answer in flight.
      if (gone.isNotEmpty && (next.asking || hits.length != next.hits.length)) {
        return _askAnew(effects, question, hits: hits, wanted: next._wanted);
      }
      final ready = before.core.preparingChats.any(
        (chat) => !core.preparingChats.contains(chat),
      );
      next = next._with(
        hits: hits.length == next.hits.length ? null : hits,
        again: next._again || ready,
      );
    }
    final answer = next.answer;
    if (!next.asking && answer != null) {
      final failed = answer.failure != null;
      // After a fault it tries again each time the reader goes further.
      final further = next._wanted != before.search?._wanted;
      if (next._again && (failed || answer.preparing > 0)) {
        // As many hits as the reader had.
        return _askAnew(
          effects,
          question,
          hits: next.hits,
          wanted: next._wanted,
        );
      }
      if (failed ? further : answer.more && next.hits.length < next._wanted) {
        next = next._with(asking: true);
        effects.add(AskSearch(next._number, question, more: true));
      }
      next = next._with(again: false);
    }
    search = next;
  }

  void _openFound(OpenFound event) {
    final d = dialog;
    if (d is! PickerDialog) return;
    if (!_openResult(event.row, beside: d.beside || event.beside)) return;
    finding = (
      chat: event.row.chat,
      query: d.query,
      target: positionOf(event.row),
    );
  }

  bool _openResult(Row row, {required bool beside}) {
    final chat = row.chat;
    if (!listed(chat)) {
      lastError = 'This chat can no longer be opened.';
      return false;
    }
    final target = positionOf(row);
    dialog = null;
    _select(this, chat, beside: beside);
    if (beside) _focus(this, chat);
    if (activeChat != chat) return false;
    final c = conv(chat);
    c
      ..atEnd = false
      ..restoreAnchor = null
      ..catchUp = null
      ..jumped = true;
    if (!rowsOf(chat).any((r) => positionOf(r) == target)) {
      c
        ..at = row.place
        ..jump = target;
    }
    title = null;
    return true;
  }

  /// There are no rows to jump to, mostly because they could not be read.
  void _settleJumps() {
    for (final MapEntry(key: chat, value: c) in convs.entries) {
      final part = core.loadedPart(chat);
      if (c.jump == null || part == null || part.at != c.at) continue;
      if (part.failure case final why?) {
        lastError = 'Could not open the message: $why';
      } else if (loading(chat) || rowsOf(chat).isNotEmpty) {
        continue;
      }
      c.jump = null;
    }
  }
}
