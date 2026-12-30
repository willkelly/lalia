/// What people did, and what each device must show after it. It knows the
/// deeds only and imports nothing of the product. See
/// `doc/design/screen-history.md`.
library;

import 'dart:math';
import 'package:lalia/ui/model.dart' show filmPane;

const samplePane =
    'extension:123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0:sample:home';

/// One thing that [by] did in [chat], on a line [on] or as a line of its own.
class Deed {
  Deed(this.by, this.chat, this.at, this.what, {this.on});
  final String by;

  /// The app gives a new channel its ID, so the model learns that later.
  String chat;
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

  /// What stands under the line, as [person] reads it.
  List<String> below(S state, String person) => const [];

  S? state(Deed first, Iterable<Deed> held) => switch (start(first)) {
    null => null,
    final state => held.where((d) => d.on == first).fold<S>(state, apply),
  };

  Line? line(Deed first, Iterable<Deed> held, String person) =>
      switch (state(first, held)) {
        null => null,
        final Message m when m.text == null => null,
        final s => (first: first, words: row(s), below: below(s, person)),
      };
}

/// A text of its own, or an answer [to] another line.
typedef Wrote = ({String text, Deed? to});
typedef Asked = ({String question, List<String> choices, bool several});

/// The whole vote of a person, by the numbers of the choices.
typedef Voted = ({Set<int> choices});

/// [seen] are the votes for each choice that the creator saw.
typedef Closed = ({bool closed, List<int> seen});
typedef Edited = ({String changed});
typedef Reacted = ({String emoji, bool on});

/// A piece of a note, right behind the piece [after] or at the start. The
/// first one is the note, and the others are done on it.
typedef Noted = ({String text, Deed? after});

/// A note is deleted, or restored.
typedef Binned = ({bool deleted});

enum Took { back }

typedef Message = ({
  String? text,
  bool edited,
  Set<(String, String)> reactions,
  Ballot? poll,
});

typedef Ballot = ({Asked asked, Map<String, Set<int>> votes, Closed? closed});

List<int> _counts(Ballot b) => [
  for (var n = 0; n < b.asked.choices.length; n++)
    b.votes.values.where((v) => v.contains(n)).length,
];

class ChatFeature extends Feature<Message> {
  const ChatFeature();

  @override
  Message? start(Deed deed) => switch (deed.what) {
    Wrote(:final text) => (
      text: text,
      edited: false,
      reactions: const {},
      poll: null,
    ),
    final Asked asked => (
      text: asked.question,
      edited: false,
      reactions: const {},
      poll: (asked: asked, votes: const {}, closed: null),
    ),
    _ => null,
  };

  @override
  Message apply(Message m, Deed deed) => switch (deed.what) {
    _ when m.text == null => m,
    Edited(:final changed) => (
      text: changed,
      edited: true,
      reactions: m.reactions,
      poll: m.poll,
    ),
    Took.back => (text: null, edited: false, reactions: const {}, poll: null),
    // A vote counts whenever it comes, also after the close.
    Voted(:final choices) => (
      text: m.text,
      edited: m.edited,
      reactions: m.reactions,
      poll: (
        asked: m.poll!.asked,
        votes: {...m.poll!.votes, deed.by: choices},
        closed: m.poll!.closed,
      ),
    ),
    final Closed closed => (
      text: m.text,
      edited: m.edited,
      reactions: m.reactions,
      poll: (
        asked: m.poll!.asked,
        votes: m.poll!.votes,
        closed: closed.closed ? closed : null,
      ),
    ),
    Reacted(:final emoji, :final on) => (
      text: m.text,
      edited: m.edited,
      reactions: on
          ? {...m.reactions, (emoji, deed.by)}
          : m.reactions.difference({(emoji, deed.by)}),
      poll: m.poll,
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

  @override
  List<String> below(Message m, String person) {
    final poll = m.poll;
    if (poll == null) return const [];
    final counts = _counts(poll);
    final voters = poll.votes.values.where((v) => v.isNotEmpty).length;
    final moved = poll.closed != null && '${poll.closed!.seen}' != '$counts';
    return [
      for (final (n, choice) in poll.asked.choices.indexed) ...[
        choice,
        if (counts[n] > 0)
          [
            for (final MapEntry(key: who, value: vote) in poll.votes.entries)
              if (vote.contains(n) && who == person) 'You',
            ...[
              for (final MapEntry(key: who, value: vote) in poll.votes.entries)
                if (vote.contains(n) && who != person) who,
            ].sorted,
          ].join(', '),
        if (moved) '${poll.closed!.seen[n]} at closing',
        '${counts[n]}',
      ],
      switch (poll.closed) {
        Closed() when moved => 'Closed. Votes that arrived later are counted.',
        Closed() => 'Closed',
        null => [
          voters == 0
              ? 'Nobody has voted yet'
              : voters == 1
              ? '1 person voted'
              : '$voters people voted',
          if (poll.asked.several) 'Several answers',
        ].join(' · '),
      },
    ];
  }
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

/// A channel is made with a name, and gets another one.
typedef Named = ({String name});
typedef Archived = ({bool archived});

/// A channel whose ID the model does not know yet.
const newChannel = 'the new channel';

/// A dialog that asks for [text], the name of a new channel, or that asks
/// whether to do what its [button] says with [chat].
class Ask {
  Ask(this.button, this.chat, this.text);
  final String button;
  final String? chat;
  String? text;
}

/// The title of [chat] is a field with [text]. The person has [seen] the name
/// that the channel had.
class Title {
  Title(this.chat, this.seen) : text = seen;
  final String chat;
  String seen, text;

  /// An attempt did not say whether it was done.
  var tried = false;
}

typedef Line = ({Deed first, List<String> words, List<String> below});

extension on List<String> {
  List<String> get sorted => [...this]..sort();
}

/// A new [text] for [line], in the message box. The person has [seen] the line
/// with that text.
class Edit {
  Edit(this.line, this.text, this.seen);
  final Deed line;
  String text, seen;
  bool get changed => text != seen;
}

/// An answer repeats the beginning of what it answers, on one line.
String short(String text) =>
    (text.length > 80 ? '${text.substring(0, 80)}…' : text).replaceAll(
      '\n',
      ' ',
    );

/// The notes of [chat] stand over it: the list, or a [page] to write on, which
/// has no [note] before something of it is saved.
class Noting {
  Noting(this.chat);
  final String chat;
  bool page = false;
  Deed? note;

  /// The answer about the last sentence was lost. Nobody can say when it is
  /// asked for again: any event does that, and the next deed at the latest.
  /// Until then it may count as unsaved or as saved. All else is certain.
  bool lost = false;

  void open(Deed? one) {
    page = true;
    note = one;
  }

  void close() {
    page = false;
    note = null;
  }
}

/// What was typed in a note and is not an entry yet: the sentence is not
/// [finished], or could not be saved.
class Word {
  Word(this.chat, this.note, this.text, this.after, this.seen);
  final String chat;
  final Deed? note, after;
  String text;
  bool finished = false;

  /// The channel was archived before it could become an entry. It becomes one
  /// when the channel is back, if it has [ended] until then. It stands [aside],
  /// below the note, after a restart or once others have changed the note.
  bool ended = false, aside = false;

  /// The note without it. Another text there ends the sentence.
  final String seen;
}

/// An open menu, of a line or a chat. It says what was so when it was opened,
/// and closes when its line is deleted.
class Menu {
  const Menu(this.of, {this.level, this.closed});
  final Object of;

  /// The choice of the chat, see [Chose].
  final String? level;

  /// Whether the poll was closed, if it is the menu of one.
  final bool? closed;
}

/// What one device of [person] holds.
class Held {
  Held(this.person);
  final String person;
  final _deeds = <Deed>[];

  /// The open chats from left to right, and the one of them that is in use.
  final panes = <String>[];
  String chat = '';

  /// The channels that were made, and what is said of them.
  Set<String> get channels => {
    for (final d in _deeds)
      if (d.what is Named && d.chat != _general) d.chat,
  };
  String name(String chat) => _said<Named>(chat)?.name ?? 'General';
  bool archived(String chat) => _said<Archived>(chat)?.archived ?? false;
  T? _said<T>(String chat) =>
      _in(chat).map((d) => d.what).whereType<T>().lastOrNull;

  /// The app has given the new channel its [id].
  void learn(String id) {
    for (final d in _in(newChannel).toList()) {
      d.chat = id;
    }
    if (chat == newChannel) chat = id;
    if (_opened.remove(newChannel)) _opened.add(id);
    final at = panes.indexOf(newChannel);
    if (at >= 0) panes[at] = id;
  }

  /// A chat that is open already is only gone to. Another one takes the place
  /// of the one in use, or stands [beside] it on the right, which stays in use.
  void open(String next, {bool beside = false}) {
    final at = panes.indexOf(chat), there = panes.contains(next);
    if (!there) {
      if (beside) {
        panes.insert(at + 1, next);
        _first = max(_first, at + 2 - _fit);
      } else if (at < 0) {
        panes.add(next);
      } else {
        // A notification can replace this chat and the same gesture bring
        // it back before the next look.
        opened.removeWhere((line, _) => line.chat == chat);
        panes[at] = next;
      }
    }
    _opened.add(next);
    if (there || !beside) chat = next;
  }

  /// The chats that were on the screen since the app started. It goes on to
  /// hear what happens in them.
  final _opened = <String>{};

  /// The window has room for one pane, not for two.
  bool narrow = false;

  /// How many panes stand side by side. The others are a scroll away.
  int get _fit => narrow ? 1 : 2;
  var _first = 0;

  /// What is on the screen: it moves only as far as the one in use needs.
  List<String> get onScreen {
    final at = panes.indexOf(chat);
    _first = min(_first, at).clamp(max(0, at - _fit + 1), at);
    _first = min(_first, max(0, panes.length - _fit));
    return panes.skip(_first).take(_fit).toList();
  }

  /// The film stands in a space of its own, away from the chats.
  bool filmAway = false;
  bool get showsFilm => onScreen.contains(filmPane);

  /// Texts that were typed here and not sent, by chat.
  final drafts = <String, String>{};

  /// The chats where that text is a message that was not sent. It stays one
  /// until it is sent, however it is changed.
  final failed = <String>{};

  /// More of them, which are not in the message box.
  final aside = <String, List<({String text, bool failed})>>{};

  List<String> others(String chat) => [...?aside[chat]?.map((a) => a.text)];

  void sent(String chat) {
    drafts.remove(chat);
    failed.remove(chat);
  }

  /// The mark of a chat in the list. Only one of the two stands there.
  String? mark(String chat) {
    if (failed.contains(chat) || (aside[chat]?.any((a) => a.failed) ?? false)) {
      return 'send needs attention';
    }
    final waits =
        drafts.containsKey(chat) ||
        editing.containsKey(chat) ||
        others(chat).isNotEmpty;
    return waits && chat != this.chat ? 'unsent text' : null;
  }

  /// The lines that are being edited, by chat. The message box shows that and
  /// not the draft.
  final editing = <String, Edit>{};
  Edit? get edit => editing[chat];
  String get box => edit?.text ?? drafts[chat] ?? '';

  /// What was typed is never lost, and never gets into the draft.
  void endEdit(String chat) {
    if (editing.remove(chat) case final e? when e.changed) {
      (aside[chat] ??= []).add((text: e.text, failed: false));
    }
  }

  void nextDraft() {
    final next = aside[chat]!.removeAt(0);
    if (drafts[chat] case final text? when text.isNotEmpty) {
      aside[chat]!.add((text: text, failed: failed.contains(chat)));
    }
    _take(chat, next);
  }

  void _take(String chat, ({String text, bool failed}) next) {
    drafts[chat] = next.text;
    next.failed ? failed.add(chat) : failed.remove(chat);
  }

  /// The chat that was in use when the app was opened.
  String firstChat = '';
  bool get elsewhere => chat != firstChat;

  /// The dialog that asks whether to delete this line is open.
  Deed? deleting;

  /// What the message said when the person was asked.
  String? deletingSeen;

  /// The poll in an open dialog. It does not come back after a restart.
  Asked? asking;

  Ask? ask;

  /// The name in the dialog for a new channel, also while it is closed.
  String newName = '';

  Title? title;

  Noting? noting;
  Word? word;

  /// The sentence that the closing app has made an entry. It goes to the other
  /// device if there is still time.
  Deed? parting;

  /// The notes of [chat] by age.
  List<Deed> notes(String chat) => [
    for (final d in _in(chat))
      if (d.what is Noted && d.on == null) d,
  ];

  /// The pieces of [note] from its start, with [word] as the last one written.
  /// Nobody takes a piece out.
  List<(Deed?, String)> pieces(Deed? note, [Word? word]) {
    final all = <(Deed?, String)>[];
    void put(Deed? piece, String text, Deed? after) => all.insert(
      after == null ? 0 : all.indexWhere((p) => p.$1 == after) + 1,
      (piece, text),
    );
    for (final d in _deeds) {
      if (d.what case Noted(
        :final text,
        :final after,
      ) when note != null && (d == note || d.on == note)) {
        put(d, text, after);
      }
    }
    if (word != null) put(null, word.text, word.after);
    return all;
  }

  String noteText(Deed? note) => pieces(
    note,
    word?.note == note && word?.chat == noting?.chat && !word!.aside
        ? word
        : null,
  ).map((p) => p.$2).join();

  /// Who deleted [note], unless it was restored since.
  String? binnedBy(Deed? note) => switch (_deeds
      .where((d) => d.on == note && d.what is Binned)
      .lastOrNull) {
    Deed(:final by, what: Binned(deleted: true)) when note != null => by,
    _ => null,
  };

  /// Both devices hold the notes that either of them held, and know which
  /// channels are archived.
  static void shareNotes(Held a, Held b) {
    for (final (to, from) in [(a, b), (b, a)]) {
      to._deeds
        ..addAll(
          {
            for (final d in from._deeds)
              if (d.what is Noted || d.what is Binned || d.what is Archived) d,
          }.difference({...to._deeds}),
        )
        ..sort(_order);
    }
  }

  Menu? menu;

  /// The spoilers that are open in the window, by their order in the text that
  /// they were opened in.
  final opened = <Deed, ({String text, Set<int> which})>{};

  static final _closed = RegExp(r'\|\|(?!\s*\|\|)(.+?)\|\|', dotAll: true);
  static final _atAll = RegExp(
    r'\|\|(?!\s*(?:\|\||$)).+?(?:\|\||$)',
    dotAll: true,
  );

  /// Where the spoilers of [line] begin.
  List<int> spoilers(Deed line) => [
    for (final m in _closed.allMatches(text(line)!)) m.start,
  ];

  /// The words of [line] as they are painted.
  String _covered(Deed line, String text) {
    var n = 0;
    // The two complete code examples in the edit history. The third,
    // unfinished mark must be read as typed.
    final visible = text
        .replaceAll(
          '> **look**\n- ~~once~~\n2. __again__',
          'look • once 2. again',
        )
        .replaceAll(r'\*literal\* and ***both***', '*literal* and both')
        .replaceAll('`x + y`', 'x + y')
        .replaceAll('```dart\nx\ty\n```', 'Code x y');
    return visible.replaceAllMapped(_closed, (m) {
      final open = opened[line]?.which.contains(n++) ?? false;
      return open ? ' Hide ${m[1]}' : ' Spoiler ';
    });
  }

  /// An open menu is only for one of [all].
  Iterable<T> choices<T>(Iterable<T> all) =>
      menu == null ? all : all.where((one) => one == menu!.of);

  /// A dialog is open.
  bool get asks =>
      ask != null || deleting != null || asking != null || noting != null;

  /// Something is open that the person finishes or leaves first.
  bool get busy => asks || title != null;

  void restarted() {
    deleting = null;
    editing.removeWhere((_, e) => !e.changed);
    _opened.clear();
    filmAway = false;
    asking = null;
    ask = null;
    title = null;
    menu = null;
    newName = '';
    opened.clear();
    noting = null;
  }

  /// What this device has heard since ends or changes what is open.
  void resume() {
    if (title case final open?) {
      final now = name(open.chat);
      if (now != open.seen) {
        if (open.tried && open.text.trim() == now) title = null; // It was done.
        if (open.text == open.seen && !open.tried) open.text = now;
        // The service renames only from the name that was seen, so an attempt
        // from the old one comes to nothing.
        open
          ..seen = now
          ..tried = false;
      }
    }
    // A line that is deleted cannot be changed any more.
    for (final Edit(:line) in editing.values.toList()) {
      if (_opened.contains(line.chat) && text(line) == null) {
        endEdit(line.chat);
      }
    }
  }

  /// Whether this device has heard of [line], even after its deletion.
  bool knows(Deed line) => _deeds.contains(line);

  /// What [line] says now, or null if it is deleted.
  String? text(Deed line) => const ChatFeature().state(line, _deeds)?.text;

  /// The lines that have every one of [words], newest first. What a spoiler
  /// hides counts too, and the names in [files], but not for a deleted line.
  List<Deed> found(
    Iterable<String> words, {
    bool inText = true,
    Map<Deed, String> files = const {},
  }) => [
    for (final d in _deeds.reversed)
      if (!damaged.contains(d))
        if (const ChatFeature().state(d, _deeds)?.text?.toLowerCase()
            case final text?
            when inText && words.every(text.contains) ||
                files.containsKey(d) && words.every(files[d]!.contains))
          d,
  ];

  /// The text of [line] on one line, with its spoilers left out.
  String excerpt(Deed line) => text(
    line,
  )!.replaceAll(_atAll, '(spoiler)').replaceAll(RegExp(r'\s+'), ' ');

  /// An erase keeps the withdrawal and removes the post and its edits.
  /// Votes and reactions remain signed entries even without their parent.
  int saved(String chat) {
    final erased = {
      for (final d in _in(chat))
        if (d.what == Took.back) d.on!,
    };
    return _in(chat).where((d) {
      if (erased.contains(d) || d.what is Edited && erased.contains(d.on)) {
        return false;
      }
      return d.on != null ||
          d.what is Wrote ||
          d.what is Asked ||
          d.what is Noted;
    }).length;
  }

  /// Lines whose first entry the disk of this device has spoiled, until the
  /// other device gives them back. They keep their place.
  final damaged = <Deed>{};

  bool canDamage(Deed line) =>
      editing[line.chat]?.line != line &&
      deleting != line &&
      !damaged.contains(line);

  /// How many deeds it holds, without what was only looked at.
  int get count => _deeds.where((d) => d.what is! Looked).length;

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

  /// Every answer of the service brings the newest channels, also what only
  /// [other] knew.
  void renew(Held other) => _deeds
    ..addAll(
      {
        for (final d in other._deeds)
          if (d.what is Named || d.what is Archived) d,
      }.difference({..._deeds}),
    )
    ..sort(_order);

  Iterable<Deed> _in(String chat) => _deeds.where((d) => d.chat == chat);
  Iterable<Object> _own(String chat) =>
      _in(chat).where((d) => d.by == person).map((d) => d.what);

  List<Line> lines(String chat) => [
    for (final d in _in(chat))
      for (final feature in features) ?feature.line(d, _deeds, person),
  ];

  String? level(String chat) => _own(chat).whereType<Chose>().lastOrNull?.level;

  Ballot? ballot(Deed line) => const ChatFeature().state(line, _deeds)?.poll;

  /// What the person has chosen in the poll [line].
  Set<int> vote(Deed line) => ballot(line)?.votes[person] ?? const {};

  /// The votes for each choice that the person sees.
  List<int> counts(Deed line) => _counts(ballot(line)!);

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
  /// its end, no dialog or menu is open, and the window is the active one. So
  /// does a damaged one, although nobody can read it.
  void look(int at, {required bool active}) {
    if (menu?.of case final Deed line when text(line) == null) menu = null;
    opened.removeWhere(
      (line, open) => !panes.contains(line.chat) || text(line) != open.text,
    );
    if (!active || asks || menu != null) return;
    final seen = unread(chat);
    if (seen.isNotEmpty) add(Deed(person, chat, at, Looked(seen)));
  }

  /// The lines of other people that this person has not looked at. A deleted
  /// one does not count. A damaged one does: nobody can say that it was read.
  Set<Deed> unread(String chat) => {
    for (final line in lines(chat))
      if (line.first.by != person && line.words.isNotEmpty) line.first,
  }.difference({for (final l in _own(chat).whereType<Looked>()) ...l.lines});

  /// What an answer repeats of the line that it answers.
  String _quote(Deed to, {required bool painted}) {
    final line = lines(to.chat).where((l) => l.first == to).firstOrNull;
    return line == null || damaged.contains(to)
        ? '↳ Original message unavailable'
        : '↳ ${to.by == person ? 'You' : to.by}: '
              '${short(painted ? line.words.first.replaceAll(_atAll, '(spoiler)') : line.words.first)}';
  }

  /// [chat] from top to bottom, with a line above each new day. What is
  /// [painted] has its spoilers covered.
  List<String> page(String chat, {required int now, bool painted = false}) {
    final page = <String>[];
    int? above;
    for (final (:first, :words, :below) in lines(chat)) {
      final day = first.at ~/ _day;
      if (day != above) page.add(_dayLine(day, now ~/ _day));
      above = day;
      page.add(
        damaged.contains(first)
            ? 'Damaged message'
            : [
                '<${first.by}>',
                if (first.what case Wrote(:final to?))
                  _quote(to, painted: painted),
                painted ? _covered(first, words.first) : words.first,
                ...words.skip(1),
                if (first.by == person && !first.shared) 'Sending…',
                ...below,
              ].join(' '),
      );
    }
    return page;
  }
}

const _general = '#general';
const _day = Duration.millisecondsPerDay;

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
