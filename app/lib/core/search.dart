// Search in all messages, see doc/design/search.md.

import 'core.dart';
import 'links.dart';
import 'protocol.dart';

/// What is asked for. Without a [chat] all of them are searched.
typedef SearchQuestion = ({String words, String? chat});

/// A stretch of a text, in the units of Dart.
typedef Mark = ({int start, int end});

/// A message as a window shows it, and where the words stand in its text.
typedef FoundMessage = ({Row row, List<Mark> marks});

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

/// A core that finds messages.
abstract interface class SearchingCore implements Core {
  /// Null once a newer call has come. A question without words ends the one
  /// before.
  Future<FoundPage?> findMessages(
    SearchQuestion question, {
    required bool more,
  });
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

/// One line of [message] with its [marks]. It begins shortly before the first
/// of them, and what a spoiler hides is not in it.
List<({String text, bool marked})> snippet(
  MessageText message,
  List<Mark> marks,
) {
  final text = message.text;
  final pieces = <({String text, bool marked})>[];
  void add(String text, {required bool marked}) {
    final line = text.replaceAll(RegExp(r'\s+'), ' ');
    if (line.isNotEmpty) pieces.add((text: line, marked: marked));
  }

  var at = 0;
  var index = 0;
  void advance() {
    while (index < marks.length && marks[index].end <= at) {
      index++;
    }
  }

  // Up to [end], with the marks that lie before it.
  void plain(int end) {
    while (index < marks.length && marks[index].start < end) {
      final mark = marks[index];
      final start = mark.start.clamp(at, end);
      final last = mark.end.clamp(start, end);
      add(text.substring(at, start), marked: false);
      add(text.substring(start, last), marked: true);
      at = last;
      advance();
      if (at == end) break;
    }
    if (at < end) add(text.substring(at, end), marked: false);
  }

  // A match in any part of a sign marks the entire displayed label.
  for (final sign in message.signs(hideSpoilers: true)) {
    plain(sign.start);
    add(
      sign.label,
      marked:
          !sign.hidden && index < marks.length && marks[index].start < sign.end,
    );
    at = sign.end;
    advance();
  }
  plain(text.length);

  final first = pieces.indexWhere((p) => p.marked);
  if (first < 0) return pieces;
  final lead = [for (final p in pieces.take(first)) p.text].join().runes;
  if (lead.length <= _before) return pieces;
  final kept = String.fromCharCodes(lead.skip(lead.length - _before));
  // It begins with a whole word, if one begins there.
  final word = kept.indexOf(' ') + 1;
  return [
    (text: '…${kept.substring(word)}', marked: false),
    ...pieces.skip(first),
  ];
}
