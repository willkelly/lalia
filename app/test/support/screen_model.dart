/// What people did, and what each device must show after it. It knows the
/// deeds only and imports nothing of the product. See
/// `doc/design/screen-history.md`.
library;

/// One thing that [by] did in [chat], on a line [on] or as a line of its own.
class Deed {
  Deed(this.by, this.chat, this.at, this.what, {this.on});
  final String by, chat;
  final int at;
  final Object what;
  final Deed? on;

  /// Another device has it too.
  var shared = false;
}

/// What a kind of item means, and the words on its line.
abstract class Feature<S extends Object> {
  const Feature();
  S? start(Deed deed);
  S apply(S state, Deed deed);

  /// The words of the item after its author, or none once it is deleted.
  List<String> row(S state);

  List<String>? words(Deed first, Iterable<Deed> held) {
    final state = start(first);
    return state == null
        ? null
        : row(held.where((d) => d.on == first).fold(state, apply));
  }
}

/// A text of its own, or an answer [to] another line.
typedef Wrote = ({String text, Deed? to});
typedef Edited = ({String changed});
typedef Reacted = ({String emoji, bool on});

enum Took { back }

typedef Message = ({
  String? text,
  bool edited,
  Set<(String, String)> reactions,
});

class ChatFeature extends Feature<Message> {
  const ChatFeature();

  @override
  Message? start(Deed deed) => switch (deed.what) {
    Wrote(:final text) => (text: text, edited: false, reactions: const {}),
    _ => null,
  };

  @override
  Message apply(Message m, Deed deed) => switch (deed.what) {
    _ when m.text == null => m,
    Edited(:final changed) => (
      text: changed,
      edited: true,
      reactions: m.reactions,
    ),
    Took.back => (text: null, edited: false, reactions: const {}),
    Reacted(:final emoji, :final on) => (
      text: m.text,
      edited: m.edited,
      reactions: on
          ? {...m.reactions, (emoji, deed.by)}
          : m.reactions.difference({(emoji, deed.by)}),
    ),
    _ => m,
  };

  @override
  List<String> row(Message m) => [
    if (m.text case final text?) ...[
      text,
      if (m.edited) '(edited)',
      for (final e in {for (final (e, _) in m.reactions) e}.toList()..sort())
        '$e ${m.reactions.where((r) => r.$1 == e).length}',
    ],
  ];
}

/// Every kind of item. A new one is written here and is in every history.
const features = <Feature>[ChatFeature()];

/// What the person chose to be told of in a chat, or none any more.
typedef Chose = ({String? level});

/// The person has had these lines on the screen.
class Looked {
  const Looked(this.lines);
  final Set<Deed> lines;
}

typedef Line = ({Deed first, List<String> words});

/// A dialog that is open to change the text of [line], or to delete it if
/// there is no [text]. The person has [seen] the line with that text.
class Edit {
  Edit(this.line, this.text, this.seen);
  final Deed line;
  String? text;
  String seen;
}

/// An answer repeats the beginning of what it answers, on one line.
String short(String text) =>
    (text.length > 80 ? '${text.substring(0, 80)}…' : text).replaceAll(
      '\n',
      ' ',
    );

/// What one device of [person] holds.
class Held {
  Held(this.person);
  final String person;
  final _deeds = <Deed>[];

  /// The chats on the screen, and the one of them that is in use.
  final panes = <String>[];
  String chat = '';

  /// A chat that is on the screen already is only gone to. Another one takes
  /// the place of the one in use, or stands [beside] it, which stays in use.
  void open(String next, {bool beside = false}) {
    final there = panes.contains(next);
    if (!there && !beside) panes.remove(chat);
    if (!there) panes.add(next);
    if (there || !beside) chat = next;
  }

  /// Texts that were typed here and not sent, by chat.
  final drafts = <String, String>{};

  /// The chat that was in use when the app was opened.
  String firstChat = '';
  bool get elsewhere => chat != firstChat;

  Edit? edit;

  /// The app has started again since. The dialog comes back with its chat.
  bool waits = false;
  Edit? get dialog => waits ? null : edit;

  void restarted() {
    waits = edit?.text != null && edit!.text != edit!.seen;
    if (!waits) edit = null;
  }

  /// What was typed is of no use once the line is deleted or says the same.
  void resume() {
    if (!waits || !panes.contains(edit!.line.chat)) return;
    waits = false;
    final now = text(edit!.line);
    if (now == null || now == edit!.text) edit = null;
  }

  /// What [line] says now, or null if it is deleted.
  String? text(Deed line) =>
      lines(line.chat).firstWhere((l) => l.first == line).words.firstOrNull;

  /// Each deed in a chat is saved exactly once.
  int saved(String chat) =>
      _in(chat).where((d) => d.what is! Looked && d.what is! Chose).length;

  /// Lines whose first entry the disk of this device has spoiled. Their time
  /// is lost with them, only the hour is known: they stand at its beginning.
  final damaged = <Deed>{};

  int _place(Deed d) => damaged.contains(d) ? d.at - d.at % _hour : d.at;

  /// One in each hour, as nothing says in which order two of them stand.
  bool canDamage(Deed line) =>
      edit?.line != line &&
      !damaged.any((d) => d.chat == line.chat && _hourOf(d) == _hourOf(line));

  void add(Deed deed) {
    _deeds
      ..add(deed)
      ..sort(_order);
  }

  static int _order(Deed a, Deed b) => a.at != b.at || identical(a, b)
      ? a.at.compareTo(b.at)
      : throw StateError('The model has no rule for two deeds at one time.');

  /// Both devices hold what either of them held.
  static void share(Held a, Held b) {
    final all = {...a._deeds, ...b._deeds}.toList()..sort(_order);
    for (final deed in all) {
      deed.shared = true;
    }
    for (final side in [a, b]) {
      side._deeds
        ..clear()
        ..addAll(all);
    }
  }

  Iterable<Deed> _in(String chat) => _deeds.where((d) => d.chat == chat);
  Iterable<Object> _own(String chat) =>
      _in(chat).where((d) => d.by == person).map((d) => d.what);

  List<Line> lines(String chat) => [
    for (final d in _in(chat).toList()..sort((a, b) => _place(a) - _place(b)))
      for (final feature in features)
        if (feature.words(d, _deeds) case final words?)
          (first: d, words: words),
  ];

  String? level(String chat) => _own(chat).whereType<Chose>().lastOrNull?.level;

  bool reacted(Deed line, String emoji) =>
      _deeds
          .where((d) => d.on == line && d.by == person)
          .map((d) => d.what)
          .whereType<Reacted>()
          .where((r) => r.emoji == emoji)
          .lastOrNull
          ?.on ??
      false;

  /// A line counts as read if it is in view: its chat is the one in use, at
  /// its end, no dialog is open, and the window is the active one.
  void look(int at, {required bool active}) {
    final lines = active && dialog == null ? unread(chat) : const <Deed>{};
    if (lines.isNotEmpty) add(Deed(person, chat, at, Looked(lines)));
  }

  /// The lines of other people that this person has not looked at. A deleted
  /// one does not count.
  Set<Deed> unread(String chat) => {
    for (final line in lines(chat))
      if (line.first.by != person && line.words.isNotEmpty) line.first,
  }.difference({for (final l in _own(chat).whereType<Looked>()) ...l.lines});

  /// What an answer repeats of the line that it answers.
  String _quote(Deed to) {
    final line = lines(to.chat).firstWhere((l) => l.first == to);
    return line.words.isEmpty || damaged.contains(to)
        ? '↳ Original message unavailable'
        : '↳ ${to.by == person ? 'You' : to.by}: ${short(line.words.first)}';
  }

  /// [chat] from top to bottom, with a line above each new day.
  List<String> page(String chat, {required int now}) {
    final page = <String>[];
    int? above;
    for (final (:first, :words) in lines(chat)) {
      final day = first.at ~/ _day;
      if (day != above) page.add(_dayLine(day, now ~/ _day));
      above = day;
      page.add(
        damaged.contains(first)
            ? 'Damaged message'
            : words.isEmpty
            ? 'Message deleted'
            : [
                '<${first.by}>',
                if (first.what case Wrote(:final to?)) _quote(to),
                ...words,
                if (first.by == person && !first.shared) 'Sending…',
              ].join(' '),
      );
    }
    return page;
  }
}

const _day = Duration.millisecondsPerDay;
const _hour = Duration.millisecondsPerHour;
int _hourOf(Deed d) => d.at ~/ _hour;

/// A Wednesday at noon. A history stays within its month.
final firstTime = DateTime.utc(2023, 11, 1, 12).millisecondsSinceEpoch;

String _dayLine(int day, int today) {
  final date = DateTime.fromMillisecondsSinceEpoch(day * _day, isUtc: true);
  if (date.month != 11) throw StateError('The history is too long.');
  const names = ['Mon', 'Tues', 'Wednes', 'Thurs', 'Fri', 'Satur', 'Sun'];
  return switch (today - day) {
    0 => 'Today, ${date.day} Nov',
    1 => 'Yesterday, ${date.day} Nov',
    _ => '${names[date.weekday - 1]}day, ${date.day} November ${date.year}',
  };
}
