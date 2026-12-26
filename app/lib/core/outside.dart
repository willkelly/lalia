/// What a message that a bridge brought here keeps of the place it comes from
/// (doc/design/bridge-origin.md). Nothing of it is a Lalia account.
class Outside {
  const Outside({
    this.writerId,
    this.name,
    this.program = false,
    this.event,
    this.words,
    this.stickers = const [],
    this.files = 0,
    this.title,
  });

  factory Outside.fromJson(Map<String, Object?> j) => Outside(
    writerId: j['writerId'] as String?,
    name: j['name'] as String?,
    program: j['program']! as bool,
    event: j['event'] as int?,
    words: j['words'] as String?,
    stickers: [...(j['stickers']! as List<Object?>).cast<String>()],
    files: j['files']! as int,
    title: j['title'] as String?,
  );

  Map<String, Object?> toJson() => {
    'writerId': ?writerId,
    'name': ?name,
    'program': program,
    'event': ?event,
    'words': ?words,
    'stickers': stickers,
    'files': files,
    'title': ?title,
  };

  /// The writer's number there. Null if the message could not be read.
  final String? writerId;

  /// Two writers can have the same one.
  final String? name;

  /// The writer is no person.
  final bool program;

  /// Discord's number for something that happened. Null for a message.
  final int? event;

  /// The bridge's own words, never the writer's.
  final String? words;
  final List<String> stickers;

  /// How many files are still only there.
  final int files;

  /// Of the thread that this message began.
  final String? title;

  /// The name, and beside it the sign that stays when the name is cut.
  String get writer => '${outsideName(name)}$sign';
  String get sign => program ? ' · bot' : '';

  /// The same for one writer, also under a new name. Each message of a webhook
  /// can have a name of its own, so for a program the name belongs to it.
  String get key =>
      program || writerId == null ? '$writerId $writer' : writerId!;

  /// What stands below the text, each in a line of its own.
  List<String> get lines => [
    if (title case final title?) 'Thread: ${_line(title)}',
    ?_events[event],
    for (final name in stickers) 'Sticker: ${_line(name)}',
    if (files > 0) files == 1 ? '1 file on Discord' : '$files files on Discord',
    ?words,
  ];
}

/// Of the others there is a text, or words of the bridge.
const _events = {
  4: 'renamed the channel',
  5: 'changed the picture of the channel',
  6: 'pinned a message',
  7: 'joined the server',
  8: 'boosted the server',
  9: 'boosted the server to level 1',
  10: 'boosted the server to level 2',
  11: 'boosted the server to level 3',
  12: 'follows another channel here',
  18: 'began a thread',
  46: 'The poll has ended',
};

// An external label must not look like a <member> or a URL. Ignore names
// made entirely of spacing, formatting and combining characters.
final _markup = RegExp(r'[<>:\\]|//|www\.', caseSensitive: false);
final _visible = RegExp(
  r'[^\p{C}\p{M}\p{Z}\p{Default_Ignorable_Code_Point}\u2800]',
  unicode: true,
);

/// Peer text can be arbitrary. Keep it inside the label's isolate
/// even if it contains a paragraph break or a pop directional isolate.
final labelControls = RegExp(
  r'[\u0000-\u001f\u007f-\u009f\u061c\u200e\u200f\u2028-\u202e\u2066-\u2069]',
);

/// A name of somebody else's between our own words, or in a list of names. One
/// that is written from right to left does not move what stands around it. The
/// core has already taken out what turns the line inside a file's name
/// (`clean_name` in backend/proto/src/files/names.rs).
String isolated(String name) => '\u2068$name\u2069';

String _line(String text) => text.replaceAll(labelControls, '\uFFFD');

/// A person's name as it is, also "Bob :)". It stands in square brackets and is
/// never a link, so only what could look like a `<member>` is replaced.
String outsideName(String? name, {String fallback = 'Unknown'}) =>
    name == null || !_visible.hasMatch(name)
    ? fallback
    : _line(name).replaceAll('<', '‹').replaceAll('>', '›').trim();

String outsideLabel(String? value, String fallback) {
  if (value == null || _markup.hasMatch(value) || !_visible.hasMatch(value)) {
    return fallback;
  }
  return _line(value).trim();
}
