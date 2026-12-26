/// The notes of one open chat, and all words of notes that are not saved yet
/// (doc/design/notes.md, 4.2). It moves drafts, parts and rows between the
/// core and each [NoteModel], in the order that the design asks for.
library;

import 'dart:async';

import 'package:flutter/foundation.dart';

import 'core.dart';
import 'frb/api.dart' show AnswerDto, ItemRowDto, RowStatusDto;
import 'note_model.dart';
import 'protocol.dart' show newActionId;

/// A core with notes.
abstract interface class NotesCore implements Core {
  NoteDesk get notes;

  /// The core's ID of a chat of the app.
  String noteChat(String chat);

  /// What the person wrote that is in no note yet, with the app's chats.
  Iterable<UnsavedNote> get unsavedNotes;
}

/// One window of notes in a frame.
typedef NoteWindow = ({
  List<ItemRowDto> rows,
  bool more,
  String? problem,
  bool closed,
});

typedef UnsavedNote = ({String chat, String words});

typedef NoteDraft = ({String chat, String? note, String id, String text});

/// What the desk needs of the core.
abstract interface class NoteIo {
  /// Open the window of the list, or of one [note], with a new [limit], or
  /// close it if that is 0.
  void showNotes(String chat, String? note, int limit);
  Future<AnswerDto> sendPart(
    String chat,
    ({NotePart part, String? note, int? base, List<String> entries}) next,
  );
  Future<AnswerDto> setDeleted(
    String chat,
    String note,
    String action, {
    required bool deleted,
  });
  Future<List<NoteDraft>> loadNoteDrafts();

  /// [drafts] replace those of [chat].
  Future<void> saveNoteDrafts(String chat, List<NoteDraft> drafts);
}

class NoteDesk extends ChangeNotifier {
  NoteDesk(this.io) {
    _busyWith(_ready());
  }

  /// A test puts one in between, to keep an answer back.
  @visibleForTesting
  NoteIo io;
  static const _page = 50;

  /// The open chat, its list and its open note.
  String? chat;
  NoteWindow? list;
  NoteModel? open;
  int _limit = _page;

  /// Why the drafts were not saved or read.
  String? _fault;

  /// The last deletion, or its opposite, that nobody knows to be done.
  ({String note, bool deleted, String why})? _undone;

  /// Why the last draft or deletion was not saved. Of a deletion only its own
  /// note and the list say it: nobody would know which note is meant.
  String? get notice {
    if (_fault != null) return _fault;
    final asked = _undone;
    return open == null || open!.note == asked?.note ? asked?.why : null;
  }

  /// The open note and every other with words that are not saved.
  final _models = <NoteModel, String>{};

  /// What the drafts table holds of each chat, and the chats being saved.
  final _disk = <String, List<NoteDraft>>{};
  final _saving = <String, Future<void>>{};
  final _busy = <Future<void>>{};

  Future<bool>? _loading;

  /// Whether a chat is closed to the person, by the last frame.
  bool Function(String chat)? _closedIn;

  /// The drafts of the last run are here.
  bool _read = false;

  /// The window of the open note is asked for.
  bool _shown = false;

  /// The drafts of the last run are read before the first save, which would
  /// replace them. If the disk refuses, the next event reads again.
  Future<bool> _ready() => _loading ??= () async {
    try {
      await _load();
      return true;
    } on Object {
      _loading = null;
      _fault = _unread;
      notifyListeners();
      return false;
    }
  }();

  Future<void> _load() async {
    for (final d in await io.loadNoteDrafts()) {
      (_disk[d.chat] ??= []).add(d);
      final model = NoteModel.restore(d.note, d.id, d.text);
      // Before the first frame nobody knows whether one may write there.
      model.reach(closed: _closedIn?.call(d.chat) ?? true);
      model.onDisk(model.draftParts, unsent: model.unsent);
      _models[model] = d.chat;
    }
    _read = true;
    if (_fault == _unread) _fault = null;
    _show();
    _all();
  }

  /// A note has one model here. Its text comes once it is certain that no
  /// other holds parts of it: until then nobody can type into this one.
  void _show() {
    final now = open;
    if (now == null || _shown || !_read) return;
    final note = now.note;
    if (note == null || _in(chat).any((m) => m.nameless)) return;
    final own = _in(chat).where((m) => m.note == note && m.unsaved).firstOrNull;
    if (own != null && !now.unsaved) {
      _models.remove(now);
      open = own;
    }
    _shown = true;
    io.showNotes(chat!, note, 1);
  }

  // The person.

  // [words] completes when an input method has finished its last word. Until
  // then the note stays as the field has it, so the word finds its place.

  void openChat(String id, {Future<void>? words}) {
    if (chat == id) return;
    closeChat(words: words);
    chat = id;
    _limit = _page;
    io.showNotes(id, null, _limit);
    notifyListeners();
  }

  void closeChat({Future<void>? words}) {
    final id = chat;
    if (id == null) return;
    closeNote(words: words);
    chat = null;
    list = null;
    _forget();
    io.showNotes(id, null, 0);
  }

  void more() => io.showNotes(chat!, null, _limit += _page);

  /// Notes that others do not have yet, because their beginning could not be
  /// saved.
  Iterable<NoteModel> get unsavedNew =>
      _in(chat).where((m) => m.note == null && m.unsaved && m != open);

  /// One line for the person about the open note, or null if all is well.
  String? get line {
    if (notice ?? open?.line case final line?) return line;
    final late = _in(chat).any((m) => m.nameless && m.line != null);
    return open?.note != null && !_shown && late
        ? 'Lalia is still saving a new note. This one opens after that.'
        : null;
  }

  bool unsaved(String note) =>
      _in(chat).any((m) => m.note == note && m.unsaved);

  /// The words of [_models] that are in no note yet, with the core's chats.
  Iterable<UnsavedNote> get unsavedWords => [
    for (final MapEntry(key: model, value: chat) in _models.entries)
      if (model.words case final words when words != '')
        (chat: chat, words: words),
  ];

  Iterable<NoteModel> _in(String? id) =>
      _models.keys.where((m) => _models[m] == id);

  void openNote(String note) => _open(
    _in(chat).where((m) => m.note == note).firstOrNull ?? NoteModel(note),
  );

  void newNote([NoteModel? again]) => _open(again ?? NoteModel(null));

  void _open(NoteModel model) {
    closeNote();
    _models[model] = chat!;
    open = model;
    _forget();
    _shown = false;
    _show();
    _pump(chat!);
    notifyListeners();
  }

  /// Something else is open now.
  void _forget() {
    _undone = null;
    if (_fault != _unread) _fault = null;
  }

  void closeNote({Future<void>? words}) {
    final model = open;
    if (model == null) return;
    if (words == null) {
      model.end();
    } else {
      final id = chat!;
      _busyWith(() async {
        await words;
        model.end();
        await _pump(id);
      }());
    }
    open = null;
    if (_shown) io.showNotes(chat!, model.note, 0);
    _pump(chat!);
    notifyListeners();
  }

  /// The person did something with the open note.
  void changed() => wrote(chat!, open!);

  /// There are new words in [note] of [chat]. It may be closed by now: an
  /// input method can finish its last word late.
  void wrote(String chat, NoteModel note) {
    // A refused deletion is history once the person writes on. Without new
    // words only the keyboard went elsewhere.
    if (note.sending && note.note == _undone?.note) _undone = null;
    _models[note] = chat;
    if (note != open) note.end();
    _pump(chat);
    notifyListeners();
  }

  Future<void> setDeleted(
    String note, {
    required bool deleted,
    Future<void>? words,
  }) {
    final id = chat!;
    _undone = null;
    return _busyWith(() async {
      // What was typed before goes first.
      if (words != null) await words;
      if (open case final model? when model.note == note) {
        model.end();
        await _pump(id);
      }
      String? why;
      try {
        final answer = await io.setDeleted(
          id,
          note,
          newActionId(),
          deleted: deleted,
        );
        if (answer.refusal != null) why = answer.reason;
      } on Object {
        why = 'Not saved. Try again.';
      }
      if (why != null && chat == id) {
        _undone = (note: note, deleted: deleted, why: why);
        _seen();
      }
      notifyListeners();
    }());
  }

  /// The news can say that it was done all the same.
  void _seen() {
    final asked = _undone;
    if (asked == null) return;
    // The note can be closed by now, and stands in the list.
    final row = [
      ?open?.row,
      ...?list?.rows,
    ].where((row) => row.id == asked.note).firstOrNull;
    if (row != null && (row.status == RowStatusDto.deleted) == asked.deleted) {
      _undone = null;
    }
  }

  /// Waits until every word is in its note or on the disk, and returns the
  /// notes whose words could not be saved in either. Needs no network.
  Future<List<NoteModel>> settled() async {
    open?.end();
    for (final id in _models.values.toSet()) {
      unawaited(_pump(id));
    }
    while (_busy.isNotEmpty) {
      await Future.wait([..._busy]);
    }
    return [
      for (final MapEntry(key: model, value: id) in _models.entries)
        if (_draft(id, model) case final draft?
            when !(_disk[id] ?? const []).contains(draft))
          model,
    ];
  }

  // The core.

  /// A frame came. [window] finds a window in it, and [closed] says whether
  /// a chat can be written to now.
  void frame(
    BigInt rev,
    NoteWindow? Function(String chat, String? note) window, {
    required bool Function(String chat) closed,
  }) {
    _closedIn = closed;
    if (chat case final id?) list = window(id, null) ?? list;
    for (final MapEntry(key: model, value: id) in _models.entries) {
      final now = model == open && _shown ? window(id, model.note) : null;
      if (now == null) {
        model.reach(closed: closed(id));
      } else {
        model.arrived((
          rev: rev,
          row: now.rows.where((row) => row.body.note != null).firstOrNull,
          problem: now.problem,
          closed: now.closed,
        ));
      }
    }
    _seen();
    _all();
  }

  void _all() {
    if (!_read) _busyWith(_ready());
    final saved = _disk.keys.where((id) => _disk[id]!.isNotEmpty);
    for (final id in {..._models.values, ...saved}) {
      _pump(id);
    }
    notifyListeners();
  }

  Future<void> _busyWith(Future<void> work) {
    _busy.add(work);
    return work.whenComplete(() => _busy.remove(work));
  }

  /// Save what changed in [id], then send what is saved. Ends when nothing
  /// more can go now, also what changed since it began.
  Future<void> _pump(String id) => _saving[id] ??= _busyWith(_run(id));

  Future<void> _run(String id) async {
    try {
      var again = await _ready();
      while (again) {
        final drafts = _drafts(id);
        await _save(id, drafts);
        final sent = [
          for (final model in _in(id))
            if (model.next() case final next?) _send(id, model, next),
        ];
        await Future.wait(sent);
        // Drafts that the disk refused go again with the next event.
        again = sent.isNotEmpty || !listEquals(drafts, _drafts(id));
      }
      _models.removeWhere((m, of) => of == id && m != open && !m.unsaved);
    } finally {
      _saving.remove(id);
    }
  }

  List<NoteDraft> _drafts(String id) => [
    for (final m in _in(id)) ?_draft(id, m),
  ];

  NoteDraft? _draft(String id, NoteModel m) => switch (m.draft) {
    final text? => (chat: id, note: m.note, id: m.draftId, text: text),
    null => null,
  };

  Future<void> _save(String id, List<NoteDraft> drafts) async {
    final models = [
      for (final m in _in(id))
        if (m.unsaved) (m, m.draftParts, m.unsent),
    ];
    // Who types a letter and takes it back has the text of the last save
    // again. Then the disk has these parts already.
    if (!listEquals(_disk[id] ?? const [], drafts)) {
      try {
        await io.saveNoteDrafts(id, drafts);
        _disk[id] = drafts;
        if (_fault == _diskError) _fault = null;
      } on Object {
        // Typing and sending go on, as for a message.
        _fault = _diskError;
      }
    }
    for (final (model, parts, unsent) in models) {
      model.onDisk(parts, unsent: unsent);
    }
  }

  static const _diskError =
      'Your words could not be saved on this device. Copy them before you '
      'close Lalia.';

  static const _unread =
      'Your unsaved words could not be read from this device, so nothing new '
      'is saved. Lalia tries again by itself.';

  Future<void> _send(
    String id,
    NoteModel model,
    ({NotePart part, String? note, int? base, List<String> entries}) next,
  ) async {
    AnswerDto? answer;
    try {
      answer = await io.sendPart(id, next);
    } on Object {
      // The core gave no answer. The same part goes again with the next event.
    }
    model.answered(answer);
    _show();
    notifyListeners();
  }
}
