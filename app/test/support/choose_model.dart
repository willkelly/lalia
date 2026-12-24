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

/// Something on the clipboard or under the pointer. [names] are full paths.
class Thing {
  const Thing(this.what, {this.names = const [], this.text});
  final What what;
  final List<String> names;
  final String? text;

  @override
  String toString() => '${what.name}$names';
}

/// The file that the core is asked for, by its path.
typedef Asked = ({String chat, String name});

const folder = 'This is a folder.';
const noFile =
    'Only files can be attached so far. Save this as a file first, then '
    'attach that.';

/// A file that waits above the message field.
class Waits {
  Waits(this.chat, this.name, this.source);
  final String chat, name;

  /// The path that was asked for. It stands for the content too.
  final String source;
  var going = false, leaves = false;
}

/// A message that is on its way with these files.
class Sent {
  Sent(this.chat, this.text, this.files);
  final String chat, text;
  final List<Waits> files;
}

/// A question to the core: for a file, to remove the one that waits, or to
/// send a message.
class Question {
  Question({this.add, this.remove, this.send});
  final Asked? add;
  final Waits? remove;
  final Sent? send;
}

const manyFiles = 'Choose up to 32 files at a time.';
const notHere = 'Files cannot be shared in this conversation.';
const nothingThere = 'There is nothing to paste.';
const unreadable = 'The clipboard cannot be read.';
const noFileDropped = 'Only files can be dropped here.';
const cannotBeSent = 'There is no file here that can be sent.';

/// What stands above the message field when nothing was taken.
const reasons = {
  manyFiles,
  nothingAdded,
  notHere,
  noFile,
  nothingThere,
  unreadable,
  noFileDropped,
  cannotBeSent,
};

const nothingAdded =
    'Nothing was added. The name or the place of a file has characters that '
    'cannot be sent.';

class ChooseModel {
  ChooseModel(this.active);

  String active;
  var mayWrite = true;
  final Map<String, String> draft = {};
  final List<Waits> all = [];
  final List<Question> open = [];

  final List<Asked> asked = [];

  /// The line at the bottom, for what belongs to no chat.
  String? said;

  /// Why something was not taken or done, for each chat.
  final Map<String, List<String>> refused = {};

  List<Waits> get waiting => [
    for (final w in all)
      if (w.chat == active && !w.going && !w.leaves) w,
  ];

  bool get canSend =>
      mayWrite &&
      (waiting.isNotEmpty || (draft[active] ?? '').trim().isNotEmpty) &&
      open.every((q) => q.add?.chat != active);

  void _refuse(String chat, String name, String reason) =>
      (refused[chat] ??= []).add('$name: $reason');

  void _none(String chat, String reason) {
    active = chat;
    refused[chat] = [reason];
  }

  void _add(String chat, Thing thing) {
    final problem = switch (thing.what) {
      What.tooMany => manyFiles,
      What.badName => nothingAdded,
      _ when !mayWrite => notHere,
      What.picture => noFile,
      _ => null,
    };
    if (problem != null) return _none(chat, problem);
    active = chat;
    refused.remove(chat);
    for (final name in {...thing.names}) {
      final ask = (chat: chat, name: name);
      open.add(Question(add: ask));
      asked.add(ask);
    }
  }

  /// [stale]: the person typed or went elsewhere while it was read.
  void paste(Thing thing, {required bool menu, bool stale = false}) {
    if (stale) return;
    switch (thing.what) {
      case What.text || What.textAndPicture || What.link:
        draft[active] = '${draft[active] ?? ''}${thing.text}';
      case What.nothing:
        if (menu) _none(active, nothingThere);
      case What.broken:
        _none(active, unreadable);
      default:
        _add(active, thing);
    }
  }

  /// [chat] is null beside every open chat.
  void drop(String? chat, Thing thing) {
    if (chat == null) {
      said = 'Files can be dropped on an open chat.';
    } else if (thing.what == What.link) {
      _none(chat, noFileDropped);
    } else if (thing.what == What.nothing) {
      _none(chat, cannotBeSent);
    } else {
      _add(chat, thing);
    }
  }

  /// [thing] is null after "Cancel".
  void chosen(String chat, Thing? thing, {required bool stale}) {
    if (thing != null && !stale) _add(chat, thing);
  }

  void type(String text) => draft[active] = text;

  /// The core answers [q], which is one of [open].
  void answer(Question q, {required bool refuses}) {
    open.remove(q);
    if (q.add case final add?) {
      refuses
          ? _refuse(add.chat, shownName(add.name), folder)
          : all.add(Waits(add.chat, shownName(add.name), add.name));
    } else if (q.remove case final w?) {
      if (!refuses) {
        all.remove(w);
      } else if (all.contains(w)) {
        w.going = false;
        _refuse(w.chat, w.name, folder);
      }
    } else if (q.send case final sent?) {
      if (refuses) {
        for (final w in sent.files) {
          w.leaves = false;
        }
        draft[sent.chat] = sent.text;
        return;
      }
      // By content, as the core does.
      for (final content in [for (final w in sent.files) w.source]) {
        all.remove(
          all.firstWhere((w) => w.chat == sent.chat && w.source == content),
        );
      }
    }
  }

  void send() {
    final message = Sent(active, draft[active] ?? '', waiting);
    for (final w in message.files) {
      w.leaves = true;
    }
    open.add(Question(send: message));
    draft[active] = '';
    refused.remove(active);
  }

  void remove(Waits w) {
    w.going = true;
    open.add(Question(remove: w));
  }

  List<String> get preparingLines => [
    for (final q in open)
      if (q.add case final add? when add.chat == active)
        'Preparing ${shownName(add.name)}…',
  ];
}

/// The last part of a path of the system that the test plays.
String shownName(String path) =>
    path.split(path.startsWith('/') ? '/' : r'\').last;
