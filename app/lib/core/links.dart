import 'markup.dart';
import 'outside.dart';
import 'protocol.dart' show calendarLimitMs, validSnowflake;

/// [text] is the destination as typed. The whole source range includes
/// the marks around a named link. A preview never chooses the target.
typedef MessageLink = ({
  int start,
  int end,
  String text,
  String label,
  Uri uri,
  int? wordsEnd,
});

extension LinkLabel on MessageLink {
  bool get named => wordsEnd != null;
}

final _url = RegExp(
  // It ends before the mark that closes a spoiler.
  r'''https?://(?:(?!\|\|)[^\s<>"'])+''',
  caseSensitive: false,
);

// Check the original authority before Uri can normalize empty user info,
// malformed escapes or nondecimal ports. Uri validates the IPv6 literal.
final _authority = RegExp(
  r'^https?://(?:\[[0-9a-f:.]+\]|'
  r"(?:[a-z0-9._~!$&'()*+,;=-]|[^\x00-\x7f]|%[0-9a-f]{2})+)"
  r'(?::([0-9]+))?(?=[/?#]|$)',
  caseSensitive: false,
);

Uri? webAddress(String text) {
  if (text.contains(RegExp(r'[\s\\\x00-\x1f\x7f]'))) return null;
  final authority = _authority.firstMatch(text);
  if (authority == null) return null;
  // Reading Uri.port can throw on an integer overflow, even after tryParse.
  if (authority[1] case final String port) {
    final number = int.tryParse(port);
    if (number == null || number > 65535) return null;
  }
  return Uri.tryParse(text);
}

/// The chat that a sign for a channel names, or null for any other link.
String? channelAt(MessageLink link) =>
    link.text.startsWith('<#') ? link.uri.pathSegments.last : null;

final _token = RegExp(
  r'<(?:#(?<channel>[0-9]+)|@!?(?<writer>[0-9]+)|@&(?<role>[0-9]+)'
  r'|a?:(?<emoji>[a-zA-Z0-9_]+):(?<id>[0-9]+)'
  r'|t:(?<seconds>-?[0-9]+)(?::(?<style>[tTdDfFR]))?)>',
);

/// Substitutions in source order. Code marks disappear, but the contents
/// keep their original places for partial selections and search matches.
typedef _Part = ({
  int start,
  int end,
  RegExpMatch? sign,
  bool hidden,
  MarkdownMark? mark,
});

Iterable<_Part> _parts(
  String text,
  bool hideSpoilers, [
  bool Function(int start)? spoilerOpen,
  Iterable<MessageLink>? named,
]) sync* {
  final links = (named ?? _names(_candidates(text, false))).iterator;
  var more = links.moveNext();
  _Part part(
    int start,
    int end, {
    RegExpMatch? sign,
    bool hidden = false,
    MarkdownMark? mark,
  }) => (start: start, end: end, sign: sign, hidden: hidden, mark: mark);
  Iterable<_Part> tokens(int start, int end) sync* {
    for (final sign in _token.allMatches(text.substring(start, end))) {
      yield part(start + sign.start, start + sign.end, sign: sign);
    }
  }

  _Part hide(int start, int end, {bool direction = false}) => part(
    start,
    end,
    mark: MarkdownMark.link(start, end, direction: direction),
  );
  for (final piece in markup(
    text,
    hideSpoilers: hideSpoilers,
    spoilerOpen: spoilerOpen,
  )) {
    final (:start, :end, :code, :hidden) = piece;
    if (hidden) {
      yield part(start, end, hidden: true);
    } else if (code != null) {
      if (start < code.from) {
        yield part(start, code.from);
      }
      yield part(code.to.clamp(start, end), end);
    } else {
      var at = start;
      while (more && links.current.start < end) {
        final link = links.current;
        more = links.moveNext();
        if (link.start < start) continue;
        yield* tokens(at, link.start);
        final from = link.start + 1, to = link.wordsEnd!;
        yield hide(link.start, from);
        final words = text.substring(from, to);
        for (final m in _direction.allMatches(words)) {
          // A mark by itself has no word widget to hide it.
          final inside =
              m.start > 0 && words[m.start - 1].trim().isNotEmpty ||
              m.end < words.length && words[m.end].trim().isNotEmpty;
          yield hide(from + m.start, from + m.end, direction: inside);
        }
        yield hide(to, link.end);
        at = link.end;
      }
      yield* tokens(at, end);
    }
  }
}

/// Only the writer IDs to look up, in order, from a mirrored message.
/// A row supplies [spoilerOpen]. Quotes, alerts and search use [hideSpoilers]
/// to cover even an unfinished spoiler.
Iterable<String> mentionedWriters(
  String text, {
  bool hideSpoilers = false,
  bool Function(int start)? spoilerOpen,
}) sync* {
  for (final part in _parts(text, hideSpoilers, spoilerOpen)) {
    if (part.sign?.namedGroup('writer') case final id?
        when validSnowflake(id)) {
      yield id;
    }
  }
}

typedef SignTime = String Function(int ms, String style);

int? _instant(RegExpMatch sign) {
  final seconds = int.tryParse(sign.namedGroup('seconds')!);
  const limit = calendarLimitMs ~/ 1000;
  if (seconds == null || seconds < -limit || seconds > limit) return null;
  return seconds * 1000;
}

/// The relative times that can change while the reader is doing nothing.
Iterable<int> relativeTimes(
  String text, {
  bool Function(int)? spoilerOpen,
}) sync* {
  if (!text.contains(':R>')) return;
  for (final part in _parts(text, spoilerOpen == null, spoilerOpen)) {
    final sign = part.sign;
    if (sign != null && sign.namedGroup('style') == 'R') {
      if (_instant(sign) case final ms?) yield ms;
    }
  }
}

typedef MessageSign = ({
  int start,
  int end,
  String label,
  MessageLink? link,
  bool hidden,
  String? writer,
  MarkdownMark? mark,
});

final _direction = RegExp(r'[\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]+');
final _breaks = RegExp(r'\r\n|[\r\n\u0085\u2028\u2029]');

/// The same reading for a row, selection, quote, search hit or announcement.
/// Only mirrored text has [writers]. Channel links also work in native text.
class MessageText {
  const MessageText(
    this.text, {
    this.channels = const {},
    this.channel,
    this.writers,
    this.time,
    this.names = const [],
  });
  final String text;
  final Map<String, String> channels;
  final String Function(String chat)? channel;
  final Map<String, String?>? writers;
  final SignTime? time;
  final Iterable<SourceRange> names;

  String? _label(RegExpMatch sign, Map<String, String?> names) {
    if (sign.namedGroup('writer') case final id?) {
      if (!validSnowflake(id)) return null;
      if (!names.containsKey(id)) return '@…';
      final name = names[id]?.replaceAll(_direction, '');
      return '@${outsideName(name, fallback: 'someone')}';
    }
    if (sign.namedGroup('role') case final id?) {
      return validSnowflake(id) ? '@role' : null;
    }
    if (sign.namedGroup('emoji') case final name?) {
      return validSnowflake(sign.namedGroup('id')!) ? ':$name:' : null;
    }
    final ms = _instant(sign);
    return ms == null ? null : time?.call(ms, sign.namedGroup('style') ?? 'f');
  }

  Iterable<MarkdownMark> _marks(Iterable<_Candidate> links) => markdown(
    text,
    links: links.map((link) => link.span),
    signs: _token.allMatches(text).map((s) => (start: s.start, end: s.end)),
    names: names,
  );

  Iterable<MessageLink> addresses({bool preview = false}) sync* {
    final links = _candidates(text, preview).toList();
    if (links.isEmpty) return;
    final closing = _marks(links).where((m) => m.close).iterator;
    var more = closing.moveNext();
    for (final (:span, :named) in links) {
      if (named != null) {
        yield named;
        continue;
      }
      final (:start, :end) = span;
      while (more && closing.current.start < start) {
        more = closing.moveNext();
      }
      // Punctuation may stand on either side of the closing mark.
      final stop = more && closing.current.start < end
          ? closing.current.start
          : end;
      final address = _address(text.substring(start, stop));
      final uri = webAddress(address);
      if (uri != null) {
        yield (
          start: start,
          end: start + address.length,
          text: address,
          label: address,
          uri: uri,
          wordsEnd: null,
        );
      }
    }
  }

  /// Each inline box has its own source range. Keep the spaces in the
  /// paragraph so the line setter can break and justify between words.
  Iterable<({int start, int end, String label, MessageLink link, bool first})>
  linkWords() sync* {
    for (final link in addresses()) {
      final end = link.wordsEnd;
      if (end == null) {
        yield (
          start: link.start,
          end: link.end,
          label: link.label,
          link: link,
          first: true,
        );
        continue;
      }
      final from = link.start + 1;
      var first = true;
      for (final word in _word.allMatches(text.substring(from, end))) {
        final label = word[0]!.replaceAll(_direction, '');
        if (label.isEmpty) continue;
        yield (
          start: from + word.start,
          end: from + word.end,
          label: label,
          link: link,
          first: first,
        );
        first = false;
      }
    }
  }

  Iterable<MessageSign> signs({bool hideSpoilers = false}) sync* {
    final links = _candidates(text, false).toList();
    final marks = _marks(links).iterator;
    var more = marks.moveNext();
    Iterable<MessageSign> until(int stop) sync* {
      while (more && marks.current.start < stop) {
        final mark = marks.current;
        yield (
          start: mark.start,
          end: mark.end,
          label: mark.label(text),
          link: null,
          hidden: false,
          writer: null,
          mark: mark,
        );
        more = marks.moveNext();
      }
    }

    for (final (:start, :end, :sign, :hidden, :mark) in _parts(
      text,
      hideSpoilers,
      null,
      _names(links),
    )) {
      yield* until(start);
      while (more && marks.current.start < end) {
        more = marks.moveNext();
      }
      MessageLink? link;
      final String label;
      if (sign == null) {
        label = hidden ? '(spoiler)' : '';
      } else if (sign.namedGroup('channel') != null) {
        final chat = channels[sign[0]];
        if (chat == null) continue;
        label = (channel?.call(chat) ?? chat).replaceAll(_direction, '');
        link = (
          start: start,
          end: end,
          text: sign[0]!,
          label: label,
          wordsEnd: null,
          uri: Uri(scheme: 'lalia', pathSegments: ['channel', chat]),
        );
      } else {
        final names = writers;
        if (names == null) continue;
        final value = _label(sign, names);
        if (value == null) continue;
        label = value;
      }
      yield (
        start: start,
        end: end,
        label: label,
        link: link,
        hidden: hidden,
        writer: sign?.namedGroup('writer'),
        mark: mark,
      );
    }
    yield* until(text.length);
  }

  /// The range is in the original text. A selection touching a closed
  /// spoiler takes both marks with it. A quote shows only the placeholder,
  /// even if just one character of the spoiler was in the range.
  String read({
    int start = 0,
    int? end,
    bool hideSpoilers = false,
    bool copying = false,
    bool transcript = false,
    bool Function(int start)? spoilerOpen,
  }) {
    final result = StringBuffer();
    var at = start;
    var last = end ?? text.length;
    if (at == last) return '';
    var keepLinks = false;
    if (copying && !hideSpoilers) {
      for (final link in _names(_candidates(text, false))) {
        if (link.start >= last) break;
        if (link.end <= at) continue;
        if (at > link.start && last <= link.wordsEnd!) break;
        keepLinks = true;
        if (at > link.start) at = link.start;
        if (last < link.end) last = link.end;
      }
      final typed = spoilerCopy(text, at, last, spoilerOpen);
      if (typed != null) return typed;
    } else if (!hideSpoilers && (at != 0 || last != text.length)) {
      for (final s in spoilers(text)) {
        if (s.start >= last) break;
        if (s.end <= at || spoilerOpen?.call(s.start) == true) continue;
        if (at > s.start) at = s.start;
        if (last < s.end) last = s.end;
      }
    }
    // A transcript folds ordinary prose onto one line. A line break
    // inside code, like a tab, is part of the program being copied.
    final codes = codeRanges(text).iterator;
    var more = transcript && codes.moveNext();
    void write(int stop) {
      if (at >= stop) return;
      while (more && codes.current.end <= at) {
        more = codes.moveNext();
      }
      final words = text.substring(at, stop);
      // The substitutions below already split at both ends of each code.
      final code = more && codes.current.from <= at;
      result.write(
        transcript && !code ? words.replaceAll(_breaks, ' ') : words,
      );
    }

    for (final sign in signs(hideSpoilers: hideSpoilers)) {
      if (sign.start >= last) break;
      if (sign.end <= at) continue;
      if (keepLinks && sign.mark?.link == true) continue;
      if (sign.mark?.list == true &&
          sign.end - sign.start == sign.label.length) {
        continue;
      }
      write(sign.start);
      result.write(copying ? copiedLabel(sign.label) : sign.label);
      at = sign.end;
    }
    write(last);
    return result.toString();
  }
}

/// The links in [text], in order. [channels] has the chat for each sign that
/// Discord writes in place of a channel's name, such as `<#123>`.
Iterable<MessageLink> messageLinks(
  String text, {
  Map<String, String> channels = const {},
}) => [
  ...MessageText(text).addresses(),
  if (channels.isNotEmpty)
    for (final sign in MessageText(text, channels: channels).signs())
      ?sign.link,
]..sort((a, b) => a.start.compareTo(b.start));

typedef _Candidate = ({SourceRange span, MessageLink? named});

Iterable<MessageLink> _names(Iterable<_Candidate> links) =>
    links.map((link) => link.named).nonNulls;

final _word = RegExp(r'\S+');
final _bracket = RegExp(r'\[|\]|\(|\)|\|\|');

/// Pair each bracket once, even with many unmatched openers. Only read
/// the contents of disjoint pairs. Code and spoiler edges end a label.
Iterable<_Candidate> _prose(String text, int from, int to) sync* {
  Iterable<_Candidate> plain(int start, int end) sync* {
    for (final match in _url.allMatches(text.substring(start, end))) {
      final at = start + match.start;
      final stop = at + _address(match[0]!).length;
      yield (span: (start: at, end: stop), named: null);
    }
  }

  final piece = text.substring(from, to);
  if (!piece.contains('](')) {
    yield* plain(from, to);
    return;
  }
  final square = <int>[], round = <int>[];
  final pairs = <int, int>{};
  for (final mark in _bracket.allMatches(piece)) {
    final at = from + mark.start;
    switch (mark[0]) {
      case '[':
        square.add(at);
      case '(':
        round.add(at);
      case ']':
        if (square.isNotEmpty) pairs[square.removeLast()] = at;
      case ')':
        if (round.isNotEmpty) pairs[round.removeLast()] = at;
      case '||':
        square.clear();
        round.clear();
    }
  }
  var next = from;
  for (var start = from; start < to; start++) {
    if (text[start] != '[') continue;
    final close = pairs[start];
    if (close == null || !text.startsWith('](', close)) continue;
    final stop = pairs[close + 1];
    if (stop == null) continue;
    final label = text.substring(start + 1, close).replaceAll(_direction, '');
    var address = text.substring(close + 2, stop);
    if (address.startsWith('<') && address.endsWith('>')) {
      address = address.substring(1, address.length - 1);
    }
    final uri = webAddress(address);
    if (uri != null &&
        (start == 0 || text[start - 1] != '!') &&
        label.trim().isNotEmpty &&
        !_breaks.hasMatch(label) &&
        !address.contains('<') &&
        !address.contains('>')) {
      yield* plain(next, start);
      next = stop + 1;
      yield (
        span: (start: start, end: next),
        named: (
          start: start,
          end: next,
          text: address,
          label: label,
          uri: uri,
          wordsEnd: close,
        ),
      );
    }
    start = stop;
  }
  yield* plain(next, to);
}

Iterable<_Candidate> _candidates(String text, bool preview) sync* {
  if (!text.contains('://')) return;
  for (final piece in markup(
    text,
    spoilerOpen: preview ? (_) => false : null,
  )) {
    if (piece.hidden || piece.code != null) continue;
    yield* _prose(text, piece.start, piece.end);
  }
}

/// The same UTF-16 positions for the composer, signed names and recipients.
String outsideLinksAndCode(String text) {
  final prose = outsideCode(text);
  if (!text.contains('@')) return prose;
  var at = 0;
  final result = StringBuffer();
  for (final link in MessageText(text).addresses()) {
    result
      ..write(prose.substring(at, link.start))
      ..write(' ' * (link.end - link.start));
    at = link.end;
  }
  return at == 0 ? prose : (result..write(prose.substring(at))).toString();
}

/// Only web links may have preview metadata in the local protocol. A card
/// or a picture would show what a spoiler hides.
Iterable<MessageLink> previewLinks(String text) =>
    MessageText(text).addresses(preview: true);

/// A closing bracket stays when the address opened it, as in
/// `https://example.org/wiki/Test_(foo)`.
String _address(String match) {
  var round = 0;
  var square = 0;
  for (final u in match.codeUnits) {
    if (u == 0x28) round--;
    if (u == 0x29) round++;
    if (u == 0x5B) square--;
    if (u == 0x5D) square++;
  }
  var end = match.length;
  for (; end > 0; end--) {
    final last = match[end - 1];
    if (last == ')' && round > 0) {
      round--;
    } else if (last == ']' && square > 0) {
      square--;
    } else if (!'.,;:!?'.contains(last)) {
      break;
    }
  }
  return match.substring(0, end);
}
