import 'markup.dart';
import 'outside.dart';
import 'protocol.dart' show calendarLimitMs, validSnowflake;

/// Keep the displayed spelling (including case) and the parsed destination
/// together. A preview may describe a link but never chooses its target.
typedef MessageLink = ({int start, String text, Uri uri});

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
Iterable<({int start, int end, RegExpMatch? sign, bool hidden})> _parts(
  String text,
  bool hideSpoilers, [
  bool Function(int start)? spoilerOpen,
]) sync* {
  for (final piece in markup(
    text,
    hideSpoilers: hideSpoilers,
    spoilerOpen: spoilerOpen,
  )) {
    final (:start, :end, :code, :hidden) = piece;
    if (hidden) {
      yield (start: start, end: end, sign: null, hidden: true);
    } else if (code != null) {
      if (start < code.from) {
        yield (start: start, end: code.from, sign: null, hidden: false);
      }
      yield (
        start: code.to.clamp(start, end),
        end: end,
        sign: null,
        hidden: false,
      );
    } else {
      for (final sign in _token.allMatches(text.substring(start, end))) {
        yield (
          start: start + sign.start,
          end: start + sign.end,
          sign: sign,
          hidden: false,
        );
      }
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

final _direction = RegExp(r'[\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]');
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

  Iterable<MarkdownMark> _marks(Iterable<SourceRange> links) => markdown(
    text,
    links: links,
    signs: _token.allMatches(text).map((s) => (start: s.start, end: s.end)),
    names: names,
  );

  Iterable<MessageLink> addresses({bool preview = false}) sync* {
    final links = _candidates(text, preview).toList();
    if (links.isEmpty) return;
    final closing = _marks(links).where((m) => m.close).iterator;
    var more = closing.moveNext();
    for (final (:start, :end) in links) {
      while (more && closing.current.start < start) {
        more = closing.moveNext();
      }
      // Punctuation may stand on either side of the closing mark.
      final stop = more && closing.current.start < end
          ? closing.current.start
          : end;
      final address = _address(text.substring(start, stop));
      final uri = webAddress(address);
      if (uri != null) yield (start: start, text: address, uri: uri);
    }
  }

  Iterable<MessageSign> signs({bool hideSpoilers = false}) sync* {
    final marks = _marks(_candidates(text, false)).iterator;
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

    for (final (:start, :end, :sign, :hidden) in _parts(text, hideSpoilers)) {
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
        link = (
          start: start,
          text: sign[0]!,
          uri: Uri(scheme: 'lalia', pathSegments: ['channel', chat]),
        );
        label = (channel?.call(chat) ?? chat).replaceAll(_direction, '');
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
        mark: null,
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
    if (copying && !hideSpoilers) {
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

Iterable<SourceRange> _candidates(String text, bool preview) sync* {
  if (!text.contains('://')) return;
  for (final piece in markup(
    text,
    spoilerOpen: preview ? (_) => false : null,
  )) {
    if (piece.hidden || piece.code != null) continue;
    for (final match in _url.allMatches(
      text.substring(piece.start, piece.end),
    )) {
      final start = piece.start + match.start;
      final address = _address(match.group(0)!);
      yield (start: start, end: start + address.length);
    }
  }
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
