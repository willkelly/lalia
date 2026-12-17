/// Keep the displayed spelling (including case) and the parsed destination
/// together. A preview may describe a link but never chooses its target.
typedef MessageLink = ({int start, String text, Uri uri});

final _url = RegExp(
  r'''(?:https?://|lalia:doc/)[^\s<>"']+''',
  caseSensitive: false,
);

/// A shared note: the chat it belongs to and its id there.
typedef NoteRef = ({String chat, String id});

final _note = RegExp(
  r'^lalia:doc/((?:[A-Za-z0-9._~-]|%[0-9A-Fa-f]{2})+)'
  r'/((?:[A-Za-z0-9._~-]|%[0-9A-Fa-f]{2})+)$',
);

/// The link that names the note [id] of [chat], as it is written in a
/// message: `lalia:doc/<chat>/<id>`, each percent-encoded.
String noteLink(String chat, String id) =>
    'lalia:doc/${_component(chat)}/${_component(id)}';

// Even punctuation that Uri leaves alone can end a link in prose.
String _component(String part) => Uri.encodeComponent(part).replaceAllMapped(
  RegExp(r"[!'()*.]"),
  (m) => '%${m[0]!.codeUnitAt(0).toRadixString(16).toUpperCase()}',
);

/// The note a link written by [noteLink] names, or null for any other
/// text.
NoteRef? noteAt(String link) {
  final match = _note.firstMatch(link);
  if (match == null) return null;
  try {
    return (
      chat: Uri.decodeComponent(match[1]!),
      id: Uri.decodeComponent(match[2]!),
    );
  } on ArgumentError {
    // Escapes that are no text.
    return null;
  }
}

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

Iterable<MessageLink> messageLinks(String text) sync* {
  for (final match in _url.allMatches(text)) {
    final address = _address(match.group(0)!);
    final uri = noteAt(address) == null
        ? webAddress(address)
        : Uri.tryParse(address);
    if (uri != null) yield (start: match.start, text: address, uri: uri);
  }
}

/// Only web links may have preview metadata in the local protocol.
Iterable<MessageLink> previewLinks(String text) =>
    messageLinks(text).where((link) => link.uri.scheme != 'lalia');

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
