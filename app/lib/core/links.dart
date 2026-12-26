import 'spoilers.dart';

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

/// [text] as people read it, with what [label] says of each chat in place of
/// its sign.
String withChannels(
  String text,
  Map<String, String> channels,
  String Function(String chat) label,
) {
  final read = StringBuffer();
  var at = 0;
  for (final link in messageLinks(text, channels: channels)) {
    final chat = channelAt(link);
    if (chat == null) continue;
    read
      ..write(text.substring(at, link.start))
      ..write(label(chat));
    at = link.start + link.text.length;
  }
  return (read..write(text.substring(at))).toString();
}

final _sign = RegExp('<#[0-9]+>');

/// The links in [text], in order. [channels] has the chat for each sign that
/// Discord writes in place of a channel's name, such as `<#123>`.
Iterable<MessageLink> messageLinks(
  String text, {
  Map<String, String> channels = const {},
}) => [
  ..._addresses(text),
  if (channels.isNotEmpty)
    for (final match in _sign.allMatches(text))
      if (channels[match[0]] case final chat?)
        (
          start: match.start,
          text: match[0]!,
          uri: Uri(scheme: 'lalia', pathSegments: ['channel', chat]),
        ),
]..sort((a, b) => a.start.compareTo(b.start));

Iterable<MessageLink> _addresses(String text) sync* {
  for (final match in _url.allMatches(text)) {
    final address = _address(match.group(0)!);
    final uri = webAddress(address);
    if (uri != null) yield (start: match.start, text: address, uri: uri);
  }
}

/// Only web links may have preview metadata in the local protocol. A card
/// or a picture would show what a spoiler hides.
Iterable<MessageLink> previewLinks(String text) {
  final hidden = spoilers(text).toList();
  return messageLinks(text).where(
    (link) =>
        link.uri.scheme != 'lalia' &&
        !hidden.any((s) => link.start >= s.start && link.start < s.end),
  );
}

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
