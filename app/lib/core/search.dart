// Search in all messages, see doc/design/search.md.

import 'core.dart';
import 'links.dart';
import 'protocol.dart';

/// Where the words may stand: in the text of a message, in the name of one of
/// its files, or in either.
enum SearchPlace { texts, files, both }

/// What is asked for. Without a [chat] all of them are searched.
typedef SearchQuestion = ({String words, String? chat, SearchPlace place});

/// A stretch of a text, in the units of Dart.
typedef Mark = ({int start, int end});

/// A name with the words, and where they stand in it.
typedef FoundName = ({String name, List<Mark> marks});

/// A message as a window shows it, and where the words stand in its text. If
/// it has no [marks] there, it was found by the names of its [files].
typedef FoundMessage = ({Row row, List<Mark> marks, List<FoundName> files});

/// Order across chats uses the stored place and the original chat ID.
/// The message's displayed time and the UI name of General can differ.
typedef MentionHit = ({Row row, int stamp, String chat, String tie});

/// Pages of Mentions are tied to the revision of an actual session frame.
typedef MentionPage = ({
  List<MentionHit> hits,
  bool replace,
  bool more,
  bool incomplete,
});

abstract interface class MentionsCore implements Core {
  Future<int?> unreadMentions(int revision);
  Future<void> markEditsSeen(List<Row> rows);

  /// [after] is the last page the screen accepted. A close also has a
  /// number so it cannot cancel a later opening.
  Future<MentionPage?> mentions(
    int revision,
    int number, {
    required bool open,
    int? after,
  });
}

extension FoundIn on FoundMessage {
  bool get isByFile => marks.isEmpty && files.isNotEmpty;
}

/// The next hits, newest first.
class FoundPage {
  const FoundPage({
    this.hits = const [],
    required this.more,
    this.failure,
    this.reachedMs,
    this.unreadable = 0,
    this.preparing = 0,
  });

  final List<FoundMessage> hits;

  /// Older messages were not looked at yet.
  final bool more;

  /// Why it could not go on. Asking for more tries that again.
  final String? failure;

  /// Everything from this time on was searched.
  final int? reachedMs;

  /// Messages that could not be read, and chats left out.
  final int unreadable, preparing;
}

/// One answer for each loaded row. The words must fit within one field.
typedef MatchWindow =
    List<bool> Function({
      required String query,
      required List<List<String>> rows,
    });

/// A core that finds messages.
abstract interface class SearchingCore implements Core {
  /// The same comparison as [findMessages], without accessing the store.
  MatchWindow get matchWindow;

  /// Null once a newer call has come. A question without words ends the one
  /// before.
  Future<FoundPage?> findMessages(
    SearchQuestion question, {
    required bool more,
  });
}

/// For the reference model, which has no native search.
List<bool> referenceMatches({
  required String query,
  required List<List<String>> rows,
}) {
  final words = wordsOf(query);
  return [for (final row in rows) row.any((text) => hasWords(text, words))];
}

/// The words of a question as they are compared here.
List<String> wordsOf(String text) => [
  for (final word in text.toLowerCase().split(RegExp(r'\s+')))
    if (word.isNotEmpty) word,
];

/// Every word has to be there, as a part of a longer one too.
bool hasWords(String text, List<String> words) {
  final folded = text.toLowerCase();
  return words.every(folded.contains);
}

/// How many characters before the first word stay in a [snippet].
const _before = 16;

typedef SnippetPiece = ({String text, bool marked, bool named, bool mine});
typedef NameMark = ({int start, int end, bool mine});

/// One line of [message] with its [marks]. It begins shortly before the first
/// of them, and what a spoiler hides is not in it.
List<SnippetPiece> snippet(
  MessageText message,
  List<Mark> marks, {
  List<NameMark> names = const [],
  String? discordMe,
}) => _marked(message.text, marks, message, names, discordMe);

/// Keep the whole file name, including anything resembling message markup.
List<SnippetPiece> markedName(String name, List<Mark> marks) =>
    _marked(name, marks, null, const [], null);

List<SnippetPiece> _marked(
  String text,
  List<Mark> marks,
  MessageText? message,
  List<NameMark> names,
  String? discordMe,
) {
  final pieces = <SnippetPiece>[];
  void add(
    String text, {
    required bool marked,
    bool named = false,
    bool mine = false,
  }) {
    final line = text.replaceAll(RegExp(r'\s+'), ' ');
    if (line.isNotEmpty) {
      pieces.add((text: line, marked: marked, named: named, mine: mine));
    }
  }

  var at = 0;
  var index = 0;
  var name = 0;
  void advance() {
    while (index < marks.length && marks[index].end <= at) {
      index++;
    }
    while (name < names.length && names[name].end <= at) {
      name++;
    }
  }

  // Up to [end], with the marks that lie before it.
  void plain(int end) {
    while (at < end) {
      var last = end;
      bool inside(int start, int stop) {
        final active = start <= at;
        final edge = active ? stop : start;
        if (edge < last) last = edge;
        return active;
      }

      final marked =
          index < marks.length && inside(marks[index].start, marks[index].end);
      final named =
          name < names.length && inside(names[name].start, names[name].end);
      add(
        text.substring(at, last),
        marked: marked,
        named: named,
        mine: named && names[name].mine,
      );
      at = last;
      advance();
    }
  }

  // A match in any part of a sign marks the entire displayed label.
  final signs = message?.signs(hideSpoilers: true) ?? const <MessageSign>[];
  for (final sign in signs) {
    plain(sign.start);
    add(
      sign.label,
      marked:
          !sign.hidden && index < marks.length && marks[index].start < sign.end,
      named: sign.writer != null && message?.writers?[sign.writer] != null,
      mine: sign.writer != null && sign.writer == discordMe,
    );
    at = sign.end;
    advance();
  }
  plain(text.length);

  final first = pieces.indexWhere((p) => p.marked);
  if (first < 0 || message == null) return pieces;
  final lead = [for (final p in pieces.take(first)) p.text].join().runes;
  if (lead.length <= _before) return pieces;
  final kept = String.fromCharCodes(lead.skip(lead.length - _before));
  // It begins with a whole word, if one begins there.
  final word = kept.indexOf(' ') + 1;
  var remaining = kept.length - word;
  final prefix = <SnippetPiece>[];
  for (var i = first - 1; remaining > 0; i--) {
    final p = pieces[i];
    final start = (p.text.length - remaining).clamp(0, p.text.length);
    prefix.add((
      text: p.text.substring(start),
      marked: false,
      named: p.named,
      mine: p.mine,
    ));
    remaining -= p.text.length;
  }
  return [
    (text: '…', marked: false, named: false, mine: false),
    ...prefix.reversed,
    ...pieces.skip(first),
  ];
}
