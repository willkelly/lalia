/// What must happen when a person chooses, pastes or drops something: the
/// tables "Choosing, pasting and dropping" of doc/design/files.md 7. It knows
/// nothing of the app.
library;

enum What {
  files,
  filesAndText,
  text,
  textAndPicture,
  picture,
  link,
  nothing,
  broken,
  tooMany,
  badName,
}

/// Something on the clipboard or under the pointer. [names] are full paths,
/// or the names of what is no file: one that begins with `huge` or `lost`
/// comes without bytes.
class Thing {
  const Thing(this.what, {this.names = const [], this.text});
  final What what;
  final List<String> names;
  final String? text;

  @override
  String toString() => '${what.name}$names';
}

/// What the core is asked for: a file by its path, or a picture by its name.
typedef Asked = ({String chat, String name, bool picture, bool original});

/// What the core did with a file, or with a wish to exchange it.
enum Took { plain, removed, kept, unknown, stays, refused, forgotten }

const folder = 'This is a folder.';
const changed = 'This file has changed. To send the original, choose it again.';
const tooLarge =
    'This is too large to take without a file. Save it first, then attach the '
    'file.';
const unreadable = 'This cannot be read.';

/// What stands above the message field when nothing was taken.
const none = {
  manyFiles,
  nothingAdded,
  notHere,
  nothingThere,
  notRead,
  noFileDropped,
  cannotBeSent,
  otherMessage,
};
const manyFiles = 'Choose up to 32 files at a time.';
const notHere = 'Files cannot be shared in this conversation.';
const nothingThere = 'There is nothing to paste.';
const notRead = 'The clipboard cannot be read.';
const otherMessage =
    'Nothing was taken, because the message changed meanwhile. Try again.';
const goneMeanwhile =
    'Nothing was taken: that conversation cannot take it any more.';
const noFileDropped = 'Only files and pictures can be dropped here.';
const cannotBeSent = 'There is no file here that can be sent.';

/// What stands there behind the name of one file.
const reasons = [folder, changed, tooLarge, unreadable];

/// A file that waits above the message field.
class Waits {
  Waits(this.chat, this.name, this.source, this.took, {required this.known});
  final String chat, name;

  /// The path or the name that was asked for.
  final String source;
  Took took;

  /// The core remembers the original.
  bool known;
  var going = false, leaves = false;

  /// What the core tells contents apart by.
  String get content => '${took == Took.kept} $source';

  /// What stands behind its size, and what its second button does.
  (String?, String?) shown({required bool busy}) => (
    switch (took) {
      Took.removed when known =>
        'Place and camera data removed. The original keeps them.',
      Took.removed => 'Place and camera data removed',
      Took.kept => 'With place and camera data',
      Took.unknown => 'May contain the place where it was taken',
      _ => null,
    },
    !known || busy
        ? null
        : took == Took.removed
        ? 'Send the original'
        : 'Remove place and camera data',
  );
}

/// A message that is on its way with these files, and with those that are
/// still being read.
class Sent {
  Sent(this.chat, this.text, this.files, this.reading);
  final String chat, text;
  final List<Waits> files;
  final List<Question> reading;

  /// What the core was told of them at the click.
  late final told = [
    for (final w in files) w.content,
    for (final q in reading) q.add!.name,
  ];
}

/// A paste that the desktop has not answered yet: where it began, and what was
/// marked there.
class Pasting {
  Pasting(this.chat, this.start, this.end);
  final String chat;
  int start, end;
  var sent = false;

  /// The text from [from] to [to] has made way for [length] characters.
  void moves(int from, int to, int length) {
    if (from >= end) return;
    if (to < start) {
      start += from + length - to;
      end += from + length - to;
    } else {
      // The marking is gone, and the place is in front of what was typed.
      start = end = from < start ? from : start;
    }
  }
}

/// A question to the core: for a file, to leave it out before it was read, to
/// remove the one that waits, to exchange it with its original, or to send a
/// message.
class Question {
  Question({this.add, this.leave, this.remove, this.exchange, this.send});
  final Asked? add;
  final Question? leave;
  final Waits? remove, exchange;
  final Sent? send;

  /// For a file that is left out: the core has done that, so it can only
  /// refuse the file.
  var left = false, settled = false;

  /// The message that waits for this file.
  Sent? goes;

  /// What came of [add] all the same.
  Waits? came;
}

const nothingAdded =
    'Nothing was added. The name or the place of a file has characters that '
    'cannot be sent.';

class ChooseModel {
  ChooseModel(this.active, {required this.at});

  /// The time in the name of what came without a valid one.
  final String at;
  String active;
  var readOnly = false;
  String? withdrawn;
  bool mayWriteIn(String chat) => !readOnly && chat != withdrawn;
  bool get mayWrite => mayWriteIn(active);
  final Map<String, String> draft = {};
  final Map<String, List<String>> putAside = {};
  final List<Waits> all = [];
  final List<Question> open = [];

  /// Files whose place data cannot be removed.
  final List<Asked> undecided = [];
  final List<Asked> asked = [];

  /// The line at the bottom, for what belongs to no chat.
  String? said;

  /// Why something was not taken or done, for each chat.
  final Map<String, List<String>> refused = {};

  List<Waits> get waiting => [
    for (final w in all)
      if (w.chat == active && !w.going && !w.leaves) w,
  ];

  bool exchanges(Waits w) => open.any((q) => q.exchange == w);

  bool get canExchange => waiting.any((w) => w.known && !exchanges(w));

  /// Another file with the content of [w] waits in its chat.
  bool hasTwin(Waits w) => waiting.any(
    (other) => other != w && other.chat == w.chat && other.content == w.content,
  );
  bool get twins => mayWrite && waiting.any(hasTwin);

  /// One of two files with the same content is being removed.
  bool get twinGoes =>
      mayWrite && open.any((q) => q.remove != null && hasTwin(q.remove!));

  bool get canSend =>
      mayWrite &&
      (waiting.isNotEmpty ||
          reading.isNotEmpty ||
          (draft[active] ?? '').trim().isNotEmpty) &&
      hold == null;

  /// Why the files hold the message back.
  String? get hold => undecided.any((a) => a.chat == active)
      ? 'Choose first: send the original or leave it out.'
      : exchangeLines.isNotEmpty
      ? 'A file is being prepared.'
      : open.any(
          (q) => q.remove?.chat == active || q.leave?.add!.chat == active,
        )
      ? 'A file is being removed.'
      : null;

  void _ask(Asked ask) {
    open.add(Question(add: ask));
    asked.add(ask);
    refused.remove(ask.chat);
  }

  void _refuse(String chat, String name, String reason) =>
      (refused[chat] ??= []).add('\u2068$name\u2069: $reason');

  void _none(String chat, String reason, {bool stay = false}) {
    if (!stay) active = chat;
    refused[chat] = [reason];
  }

  /// [stay]: the person may be elsewhere by now, and is not moved.
  void _add(String chat, Thing thing, {bool stay = false}) {
    final problem = switch (thing.what) {
      What.tooMany => manyFiles,
      What.badName => nothingAdded,
      _ when !mayWriteIn(chat) => notHere,
      _ => null,
    };
    if (problem != null) return _none(chat, problem, stay: stay);
    if (!stay) active = chat;
    refused.remove(chat);
    final lost = <(String, String)>[];
    if (thing.what == What.picture) {
      for (final given in thing.names) {
        final name = given.isEmpty
            ? 'Picture $at.png'
            : given.contains('/')
            ? 'File $at'
            : given;
        if (given.startsWith('huge')) {
          lost.add((name, tooLarge));
        } else if (given.startsWith('lost')) {
          lost.add((name, unreadable));
        } else {
          _ask((chat: chat, name: name, picture: true, original: false));
        }
      }
    } else {
      for (final name in {...thing.names}) {
        _ask((chat: chat, name: name, picture: false, original: false));
      }
    }
    for (final (name, reason) in lost) {
      _refuse(chat, name, reason);
    }
  }

  /// What the desktop was asked for, the oldest first. A chooser is the only
  /// one at its time.
  final List<Pasting> pastings = [];
  void ask(int start, int end) => pastings.add(Pasting(active, start, end));

  /// Somebody, or a paste, puts [text] in the place of what is there.
  void put(String chat, int from, int to, String text) {
    draft[chat] = (draft[chat] ?? '').replaceRange(from, to, text);
    for (final p in pastings) {
      if (p.chat == chat) p.moves(from, to, text.length);
    }
  }

  /// The desktop answers the oldest paste, whatever happened since it began.
  void paste(Thing thing) {
    final Pasting(:chat, :start, :end, :sent) = pastings.removeAt(0);
    // The history closes the pane and clears the field before withdrawing
    // a chat other than the active one. A draft put aside keeps it available.
    if (chat == withdrawn && chat != active && !putAside.containsKey(chat)) {
      said = goneMeanwhile;
      return;
    }
    if (sent) return _none(chat, otherMessage, stay: true);
    switch (thing.what) {
      case What.text || What.textAndPicture || What.link:
        put(chat, start, end, thing.text!);
      case What.nothing:
        _none(chat, nothingThere, stay: true);
      case What.broken:
        _none(chat, notRead, stay: true);
      default:
        _add(chat, thing, stay: true);
    }
  }

  /// [chat] is null beside every open chat.
  void drop(String? chat, Thing thing) {
    if (chat == null) {
      said = 'Files and pictures can be dropped on an open chat.';
    } else if (thing.what == What.link) {
      _none(chat, noFileDropped);
    } else if (thing.what == What.nothing) {
      _none(chat, cannotBeSent);
    } else {
      _add(chat, thing);
    }
  }

  /// [thing] is null after "Cancel".
  void chosen(Thing? thing) =>
      thing == null ? pastings.removeLast() : paste(thing);

  void type(String text) => draft[active] = text;

  /// The core answers [q], which is one of [open].
  void answer(Question q, Took took) {
    open.remove(q);
    final refuses = took == Took.refused;
    if (q.leave case final add?) {
      add.settled = true;
      all.remove(add.came);
    } else if (q.add case final add?) {
      // Nobody waits for an answer about it, only for it to go.
      if (q.left && (refuses || took == Took.stays)) return;
      switch (took) {
        case Took.refused:
          _refuse(add.chat, shownName(add.name), folder);
        case Took.stays:
          undecided.add(add);
        default:
          final w = q.came = Waits(
            add.chat,
            shownName(add.name),
            add.name,
            took,
            known: took == Took.removed && !add.picture,
          );
          all.add(w);
          if (q.goes case final sent?) {
            // This history gives no early hint. Only a second Send sees
            // the warning, also for a file pasted without a path.
            if (took == Took.unknown) {
              open.removeWhere((other) => other.send == sent);
              _back(sent);
              return;
            }
            w.leaves = true;
            sent.files.add(w);
            sent.reading.remove(q);
          }
          return;
      }
      if (q.goes case final sent?) {
        open.removeWhere((other) => other.send == sent);
        _back(sent);
      }
    } else if (q.remove case final w?) {
      if (!refuses) {
        all.remove(w);
      } else {
        w.going = false;
        _refuse(w.chat, w.name, folder);
      }
    } else if (q.exchange case final w?) {
      // Nothing is said of a file that is gone.
      if (!all.contains(w)) return;
      switch (took) {
        case Took.refused:
          _refuse(w.chat, w.name, folder);
        case Took.forgotten:
          w.known = false;
          _refuse(w.chat, w.name, changed);
        default:
          w.took = took;
      }
    } else if (q.send case final sent?) {
      refuses ? _back(sent) : sent.files.forEach(all.remove);
    }
  }

  /// Text that was typed meanwhile stays.
  void _back(Sent sent) {
    for (final w in sent.files) {
      w.leaves = false;
    }
    for (final q in sent.reading) {
      q.goes = null;
    }
    if ((draft[sent.chat] ?? '').isEmpty) {
      draft[sent.chat] = sent.text;
    } else if (sent.text.isNotEmpty) {
      (putAside[sent.chat] ??= []).add(sent.text);
    }
  }

  /// Whether the core can answer [q] now. A message waits for its files.
  bool canAnswer(Question q) => q.send?.reading.isEmpty ?? true;

  void send() {
    final message = Sent(active, draft[active] ?? '', waiting, reading);
    for (final w in message.files) {
      w.leaves = true;
    }
    for (final q in message.reading) {
      q.goes = message;
    }
    message.told;
    open.add(Question(send: message));
    for (final p in pastings) {
      if (p.chat == active) p.sent = true;
    }
    draft[active] = '';
    refused.remove(active);
  }

  void remove(Waits w) {
    w.going = true;
    open.add(Question(remove: w));
  }

  /// What is still read for the next message of this chat and may be left out.
  List<Question> get reading => [
    for (final q in open)
      if (q.add?.chat == active && !q.left && q.goes == null) q,
  ];

  void leaveOut(Question q) {
    q.left = true;
    open.add(Question(leave: q));
  }

  void exchange(Waits w) {
    refused.remove(w.chat);
    open.add(Question(exchange: w));
  }

  void decide(Asked file, {required bool send}) {
    undecided.remove(file);
    if (send) {
      _ask((chat: file.chat, name: file.name, picture: false, original: true));
    }
  }

  static String _reads(Question q) =>
      'Reading \u2068${shownName(q.add!.name)}\u2069';

  List<String> get preparingLines => [
    for (final q in open)
      if (q.send case Sent(
        :final text,
        reading: [final first, ...],
      ) when q.send!.chat == active)
        '${_reads(first)}${text.isEmpty ? '' : ': $text'}',
    for (final q in reading) _reads(q),
    ...exchangeLines,
  ];

  List<String> get exchangeLines => [
    // One that was removed is no longer waited for.
    for (final q in open)
      if (q.exchange case final w? when w.chat == active && all.contains(w))
        'Preparing \u2068${w.name}\u2069…',
  ];
}

/// The last part of a path of the system that the test plays.
String shownName(String path) =>
    path.split(path.startsWith('/') ? '/' : r'\').last;
