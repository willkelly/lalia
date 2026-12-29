import 'dart:async';

import 'package:flutter/material.dart' hide Row;
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest/hegeltest.dart' show integers;
import 'package:lalia/core/frb/api.dart' show RowStatusDto;
import 'package:lalia/core/note_desk.dart';
import 'package:lalia/core/protocol.dart' show Row;
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/model.dart' show NotesDialog, ShowNotes;
import 'package:lalia/ui/notes_screen.dart' show NotesScreen;

import 'app.dart';
import 'channel_gestures.dart' show archive, live;
import 'profiles.dart';
import 'screen_devices.dart';
import 'screen_model.dart';
import 'screen_world.dart';

/// Something was written in a note while this device was in a call, and while
/// a changed message stood in the text box.
const noteInCall = 'write in a note during a call';
const noteBesideEdit = 'write in a note beside an edit';
const closeNotes = 'click beside the notes';

const _reading = {'write in a note', 'delete a note', 'die in a sentence'};

/// What people do with notes. The list or a page stays open while other things
/// happen. Whole pieces are written between others and none is taken out: the
/// history of the nodes does that letter by letter.
class NoteGestures extends ScreenFeature {
  const NoteGestures();

  @override
  List<String>? words(Device d, Row row) => null;

  @override
  List<String> get ends => const [noteInCall, noteBesideEdit];

  @override
  String? dialog(Device d) =>
      switch (d) {
        Windowed() =>
          byId('new-note').evaluate().isNotEmpty ||
              byId('note-text').evaluate().isNotEmpty,
        Headless(:final store) => store.state.dialog is NotesDialog,
      }
      ? 'notes'
      : null;

  @override
  String? asked(Held held) => held.noting == null ? null : 'notes';

  @override
  bool says(Headless d, String words) =>
      _desk(d).line?.contains(words) ?? false;

  /// An answer that is held back leaves its sentence among the unsaved ones,
  /// and [World.save] looks at that.
  @override
  String? awaits(Device d) {
    _settle(d.world);
    if (d.core.holds) return null;
    final have = '${_held(d)}';
    final lost = d.held.noting?.lost ?? false;
    final want = {
      for (final drafts in [0, if (lost) 1])
        for (final unsaved in [false, if (lost) true])
          '${_wanted(d, drafts: drafts, unsaved: unsaved)}',
    };
    if (want.contains(have)) return null;
    return 'notes to be ${want.join(' or ')}, they are $have';
  }

  @override
  Map<String, Object?> shown(Device d) => {
    'notes': _held(d),
    'line of the note': _desk(d).line,
    if (d is Windowed) 'notes on the screen': _onScreen(d),
  };

  @override
  Map<String, Object?> expected(Device d) => {
    'notes': _wanted(d),
    'line of the note': null,
    if (d is Windowed) 'notes on the screen': _painted(d),
  };

  /// Closing saves what was typed, and so does the next start of one that died.
  @override
  void restarted(Device d) {
    d.held.parting = _end(d);
    d.held.word?.aside = true;
  }

  /// The notes are closed as by a click beside them.
  @override
  void called(Device d) {
    if (d.held.noting == null) return;
    if (d is Headless) _desk(d).closeChat();
    _end(d);
    d.held.noting = null;
  }

  /// The keyboard has left the note.
  @override
  void away(Device d) => _end(d);

  @override
  List<Gesture<Object?>> get gestures => [
    _open,
    _new,
    _read,
    _write,
    _die,
    _back,
    _delete,
    _restore,
    _typeInDeleted,
    _typeInArchived,
    _early,
    _close,
  ];
}

NoteDesk _desk(Device d) => d.core.notes;

/// How many drafts of notes are on the disk.
int _drafts(Device d) =>
    storeSql(d.dir, 'SELECT count(*) FROM drafts WHERE feature=3');

// What must be there.

/// The unfinished sentence becomes an entry, or stays a draft in an archived
/// channel.
Deed? _end(Device d, [int later = 0]) {
  final Held(:word, :noting) = d.held;
  if (word == null) return null;
  if (d.held.archived(word.chat)) {
    word.ended = true;
    d.world.ended(d, 'unsent words in an archived channel');
    return null;
  }
  final deed = Deed(d.held.person, word.chat, d.world.now + later, (
    text: word.text,
    after: word.after,
  ), on: word.note);
  d.held
    ..word = null
    ..add(deed);
  if (noting != null && noting.page) noting.note ??= deed;
  return deed;
}

/// What comes over the link, and what it does to an unfinished sentence.
void _settle(World w) {
  void share() => Held.shareNotes(w.window.held, w.other.held);
  if (w.linked) share();
  for (final d in [w.window, w.other]) {
    if (d.held.word case Word(
      :final chat,
      ended: true,
    ) when !d.held.archived(chat)) {
      _end(d, 1);
    }
  }
  if (!w.linked) {
    for (final d in [w.window, w.other]) {
      final there = w.across(d);
      if (d.held.parting case final deed?
          when there.saved(deed.chat) > there.held.saved(deed.chat)) {
        there.held.add(deed);
        d.held.parting = null;
      }
    }
    return;
  }
  for (final d in [w.window, w.other]) {
    d.held.parting = null;
  }
  share();
  for (final d in [w.window, w.other]) {
    final held = d.held;
    if (held.word case final word? when !word.aside && !word.finished) {
      final note = word.note;
      if (note == null) continue;
      final changed = held.pieces(note).map((p) => p.$2).join() != word.seen;
      if (!changed && held.binnedBy(note) == null) continue;
      word.aside = changed;
      // It is later than what has ended it.
      _end(d, 1);
      share();
    }
  }
}

/// A new note that is no entry yet stands in the list of its own channel.
bool _unnamed(Held held) => switch (held.word) {
  Word(:final chat, note: null) => chat == held.noting!.chat,
  _ => false,
};

String _title(String text) => text.split('\n').first;

/// The list, and what stands on the open page. After a lost answer there can
/// be one of [drafts] more, and the note of the page can still be [unsaved].
Map<String, Object?> _wanted(Device d, {int drafts = 0, bool unsaved = false}) {
  final held = d.held, noting = held.noting, word = held.word;
  return {
    'drafts': word == null ? drafts : 1,
    if (noting != null)
      'list': [
        if (_unnamed(held) && !noting.page) 'New note',
        for (final note in held.notes(noting.chat).reversed)
          (
            _title(held.pieces(note).map((p) => p.$2).join()),
            deleted: held.binnedBy(note) != null,
            unsaved: word?.note == note || unsaved && noting.note == note,
          ),
      ],
    if (noting != null && noting.page)
      'page': (
        held.noteText(noting.note),
        writes:
            held.binnedBy(noting.note) == null && !held.archived(noting.chat),
        below: _below(d).join('\n'),
      ),
  };
}

Map<String, Object?> _held(Device d) {
  final desk = _desk(d);
  return {
    'drafts': _drafts(d),
    if (desk.chat != null)
      'list': [
        for (final _ in desk.unsavedNew) 'New note',
        for (final row in [...?desk.list?.rows.reversed])
          (
            row.body.note?.title ?? row.status.name,
            deleted: row.status == RowStatusDto.deleted,
            unsaved: desk.unsaved(row.id),
          ),
      ],
    if (desk.open case final note?)
      'page': (note.text, writes: note.canType, below: note.waiting.join('\n')),
  };
}

/// The words below the open page.
List<String> _below(Device d) => [
  if (d.held.word case Word(
    :final note,
    :final text,
    aside: true,
  ) when note == d.held.noting!.note)
    text,
];

/// The same as it is painted.
List<String> _painted(Device d) {
  final held = d.held, noting = held.noting, word = held.word;
  if (noting == null) return const [];
  final archived = held.archived(noting.chat);
  if (noting.page) {
    final by = held.binnedBy(noting.note);
    final own = word != null && word.note == noting.note;
    return [
      held.noteText(noting.note),
      if (archived)
        'This channel is archived.${own ? ' Your text stays here.' : ''}',
      ...[?by].map((by) => '$by deleted this note.'),
      if (noting.note != null && !archived) by == null ? 'Delete' : 'Restore',
      ..._below(d),
    ];
  }
  return [
    archived ? 'This channel is archived.' : 'can make a note',
    if (_unnamed(held)) 'New note',
    for (final note in held.notes(noting.chat).reversed)
      if (held.binnedBy(note) == null) _title(held.noteText(note)),
    if (held.notes(noting.chat).any((n) => held.binnedBy(n) != null))
      'Deleted notes',
  ];
}

final _field = find.descendant(
  of: byId('note-text'),
  matching: find.byType(TextField),
);
final _bin = find.text('Deleted notes');
final _entries = find.bySemanticsIdentifier(RegExp('^note-entry'));

List<String> _onScreen(Windowed d) {
  final tester = d.tester;
  List<String> texts(Finder of) => [
    for (final e in of.evaluate()) ?(e.widget as Text).data,
  ];
  final archived = texts(
    find.descendant(
      of: find.byType(NotesScreen),
      matching: find.textContaining('This channel is archived'),
    ),
  );
  if (_field.evaluate().isNotEmpty) {
    return [
      tester.widget<TextField>(_field).controller!.text,
      ...archived,
      ...texts(find.textContaining(' deleted this note.')),
      if (byHint('Delete note').evaluate().isNotEmpty) 'Delete',
      if (find.text('Restore').evaluate().isNotEmpty) 'Restore',
      for (final e in find.byType(SelectableText).evaluate())
        ?(e.widget as SelectableText).data,
    ];
  }
  final bin = _bin.evaluate().isEmpty ? null : tester.getTopLeft(_bin).dy;
  final make = find.descendant(
    of: byId('new-note'),
    matching: find.bySubtype<FilledButton>(),
  );
  return [
    ...archived,
    if (make.evaluate().any((e) => (e.widget as FilledButton).enabled))
      'can make a note',
    for (var n = 0; n < _entries.evaluate().length; n++)
      // The deleted ones can be folded.
      if (bin == null || tester.getTopLeft(_entries.at(n)).dy < bin)
        texts(
          find.descendant(of: _entries.at(n), matching: find.byType(Text)),
        ).first,
    if (bin != null) 'Deleted notes',
  ];
}

// How it is done.

bool _list(World w, Device d) => d.held.noting != null && !d.held.noting!.page;
bool _page(World w, Device d) => d.held.noting?.page ?? false;

/// Nobody writes in an archived channel.
bool _live(Device d) => !d.held.archived(d.chat);
bool _writes(World w, Device d) =>
    _page(w, d) && _live(d) && d.held.binnedBy(d.held.noting!.note) == null;
bool _isDeleted(World w, Device d) =>
    _page(w, d) && d.held.binnedBy(d.held.noting!.note) != null;

String _id(Device d, Deed note) =>
    _desk(d).list!.rows[d.held.notes(d.chat).indexOf(note)].id;

final _open = Gesture<void>(
  'open the notes',
  leadsTo: const {'new note', 'open a note', closeNotes, _earlyOf},
  window: (d, _) async => d.tap(await headerAction(d.tester, d.chat, 'notes')),
  headless: (d, _) {
    d.store.dispatch(ShowNotes(d.chat));
    if (d.store.state.dialog is NotesDialog) {
      _desk(d).openChat(d.core.noteChat(d.chat));
    }
  },
  deed: (w, d, press) async {
    await w.stage(d, {noteInCall}, 'join voice');
    await w.stage(d, {noteBesideEdit}, 'change');
    final channels = live(d);
    if (w.lacks(d, const {typeInArchived}) &&
        channels.isNotEmpty &&
        !channels.contains(d.chat)) {
      final chat = w.pick(channels);
      w.note('${d.name}: open $chat');
      await d.open(chat);
      await w.quiet();
    }
    // That can have opened something, or have ended the app.
    if (d.held.busy) return;
    w.note('${d.name}: open the notes of ${d.chat}');
    await press(null);
    d.held.noting = Noting(d.chat);
    await w.quiet();
  },
);

final _new = Gesture<void>(
  'new note',
  inDialog: true,
  saves: true,
  leadsTo: const {..._reading, 'open a note', 'all notes', ..._ends},
  when: (w, d) => _list(w, d) && _live(d),
  window: (d, _) => d.tap(byId('new-note')),
  headless: (d, _) => _desk(d).newNote(),
  deed: (w, d, press) async {
    w.note('${d.name}: a new note');
    await press(null);
    d.held.noting!.open(null);
    if (w.goesOn()) {
      await _sentence(w, d, _write.press);
      // A saved page can also be archived without going back to the list.
      if (d.held.noting case Noting(
        page: true,
        note: final note?,
        lost: false,
      )) {
        await _shut(w, d, note);
      }
      return;
    }
    await w.quiet();
  },
);
const _ends = {noteInCall, noteBesideEdit};

final _read = Gesture<Deed>(
  'open a note',
  inDialog: true,
  leadsTo: const {
    ..._reading,
    'restore a note',
    _deadPage,
    typeInArchived,
    'all notes',
    ..._ends,
  },
  when: (w, d) => _list(w, d) && d.held.notes(d.chat).isNotEmpty,
  window: (d, note) async {
    final entry = byId(ident('note-entry', _id(d, note)));
    if (entry.evaluate().isEmpty) await d.tap(_bin);
    await d.tap(entry);
  },
  headless: (d, note) => _desk(d).openNote(_id(d, note)),
  deed: (w, d, press) async {
    final notes = d.held.notes(d.chat);
    final deleted = [
      for (final note in notes)
        if (d.held.binnedBy(note) != null) note,
    ];
    final note = w.pick(
      deleted.isNotEmpty && w.lacks(d, _ofDeleted) ? deleted : notes,
    );
    w.note('${d.name}: open the note "${_title(d.held.noteText(note))}"');
    await press(note);
    d.held.noting!.open(note);
    await w.quiet();
    await w.stage(d, _ofDeleted, 'delete a note');
    await _shut(w, d, note);
    if (!_live(d)) await w.stage(d, {typeInArchived}, typeInArchived);
  },
);

/// Mostly the channel of the open [note] is archived now, if a key there is
/// wanted: all that comes before it seldom happens by itself.
Future<void> _shut(World w, Device d, Deed note) async {
  final window = w.window, chat = d.chat;
  if (!w.lacks(d, const {typeInArchived}) ||
      !d.held.channels.contains(chat) ||
      w.tc.draw(integers(min: 0, max: 3)) == 0) {
    return;
  }
  if (d != window) {
    if (w.linked && live(window).contains(chat)) await archive(w, window, chat);
  } else {
    await _close.press(d, null);
    _end(d);
    d.held.noting = null;
    await w.quiet();
    if (live(window).contains(chat)) await archive(w, window, chat);
    await _open.press(d, null);
    d.held.noting = Noting(chat);
    await w.quiet();
    await _read.press(d, note);
    d.held.noting!.open(note);
    await w.quiet();
  }
  await w.stage(d, const {typeInArchived}, typeInArchived);
}

const _ofDeleted = {'restore a note', _deadPage};

/// The whole text of the field, and where the caret is.
typedef _Typed = (String text, int caret);

final _write = Gesture<_Typed>(
  'write in a note',
  inDialog: true,
  saves: true,
  leadsTo: _ends,
  when: _writes,
  window: (d, now) async {
    await d.tester.showKeyboard(_field);
    d.tester.testTextInput.updateEditingValue(
      TextEditingValue(
        text: now.$1,
        selection: TextSelection.collapsed(offset: now.$2),
      ),
    );
    await d.tester.pumpAndSettle();
  },
  headless: (d, now) {
    final desk = _desk(d);
    // The field of the window takes no key then.
    if (!desk.open!.canType) return;
    desk.open!.typed(now.$1, now.$2, now.$2);
    desk.changed();
  },
  deed: (w, d, press) => _sentence(w, d, (d, now) => press(now)),
);

/// The place of a new piece. The model does not say in which order two pieces
/// stand that two people have written at one place without knowing of each
/// other. So while that can happen, each has an end of the note for themselves.
Deed? _place(World w, Device d, {required bool finished}) {
  final pieces = d.held.pieces(d.held.noting!.note);
  if (w.linked && finished && w.across(d).held.word == null) {
    final n = w.tc.draw(integers(min: 0, max: pieces.length));
    return n == 0 ? null : pieces[n - 1].$1;
  }
  return d == w.window ? pieces.lastOrNull?.$1 : null;
}

/// A sentence is typed, or its beginning, or the rest of what was begun.
Future<void> _sentence(
  World w,
  Device d,
  Future<void> Function(Device d, _Typed now) press, {
  bool? finished,
}) async {
  final held = d.held, noting = held.noting!;
  // Others get it with its end.
  finished ??=
      held.word != null ||
      w.across(d).held.word != null ||
      w.tc.draw(integers(min: 0, max: 3)) != 0;
  final text = '${w.newText()}${finished ? '\n' : ''}';
  final word = held.word ??= Word(
    noting.chat,
    noting.note,
    '',
    _place(w, d, finished: finished),
    held.pieces(noting.note).map((p) => p.$2).join(),
  );
  word
    ..text += text
    ..finished = finished;
  final pieces = held.pieces(noting.note, word);
  final now = pieces.map((p) => p.$2).join();
  final at = pieces.indexWhere((p) => p.$1 == null);
  final caret = pieces.take(at + 1).map((p) => p.$2).join().length;
  w.note(
    '${d.name}: write "$text" in the note at ${caret - word.text.length}'
    '${finished ? '' : ', without an end'}',
  );
  if (!finished) {
    await press(d, (now, caret));
    return w.quiet();
  }
  if (d.store.state.voice?.mine != null) w.ended(d, noteInCall);
  if (held.edit?.changed ?? false) w.ended(d, noteBesideEdit);
  await w.save(
    d,
    () => press(d, (now, caret)),
    () => _end(d),
    // To move the caret is enough: it goes again with whatever the person does.
    repeat: () {
      noting.lost = false;
      return press(d, (now, 0));
    },
    loss: 'Not saved yet',
    lost: () => noting.lost = true,
    meanwhile: {'all notes': () => _goBack(d, _back.press)},
  );
}

/// The unfinished sentence is only on the disk when the app dies.
final _die = Gesture<_Typed>(
  'die in a sentence',
  inDialog: true,
  when: (w, d) => _writes(w, d) && w.across(d).held.word == null,
  window: (d, now) => _write.window(d, now),
  headless: (d, now) => _write.headless!(d, now),
  deed: (w, d, press) async {
    if (d.held.word == null) {
      await _sentence(w, d, (d, now) => press(now), finished: false);
    }
    await w.restart(d, dies: true);
  },
);

Future<void> _goBack(
  Device d,
  Future<void> Function(Device d, void) press,
) async {
  await press(d, null);
  _end(d);
  d.held.noting!.close();
}

final _back = Gesture<void>(
  'all notes',
  inDialog: true,
  leadsTo: const {'new note', 'open a note', _earlyOf},
  when: _page,
  window: (d, _) => d.tap(byHint('All notes')),
  headless: (d, _) => _desk(d).closeNote(),
  deed: (w, d, press) async {
    w.note('${d.name}: back to all notes');
    await _goBack(d, (_, _) => press(null));
    await w.quiet();
  },
);

Gesture<void> _setDeleted(
  String name,
  bool Function(World w, Device d) when, {
  required bool deleted,
  required Finder button,
  Set<String> leadsTo = const {},
}) => Gesture<void>(
  name,
  inDialog: true,
  saves: true,
  leadsTo: leadsTo,
  when: when,
  window: (d, _) => d.tap(button),
  headless: (d, _) {
    unawaited(_desk(d).setDeleted(_desk(d).open!.note!, deleted: deleted));
  },
  deed: (w, d, press) async {
    final noting = d.held.noting!, note = noting.note!;
    w.note('${d.name}: $name "${_title(d.held.noteText(note))}"');
    final whole = d.held.word == null;
    var done = false;
    await w.save(
      d,
      () async {
        // What was typed before goes first.
        _end(d);
        await press(null);
      },
      () {
        done = true;
        w.pass(const Duration(milliseconds: 1));
        w.did(d, (deleted: deleted), on: note);
      },
      // Once it is done the button is gone.
      repeat: () async {
        if (!done) await press(null);
      },
      // The news are here before the answer is lost.
      loss: null,
      // Its own faults are drawn where it is written.
      faults: whole,
    );
  },
);

final _delete = _setDeleted(
  'delete a note',
  (w, d) => _writes(w, d) && d.held.noting!.note != null,
  deleted: true,
  button: byHint('Delete note'),
  leadsTo: const {'restore a note', _deadPage},
);
final _restore = _setDeleted(
  'restore a note',
  (w, d) => _isDeleted(w, d) && _live(d),
  deleted: false,
  button: find.text('Restore'),
  leadsTo: _reading,
);

/// Nothing may come of it, so a dead button is not noticed here.
const _deadPage = 'type in a deleted note';
const typeInArchived = 'type in an archived note';
final _typeInDeleted = _typeInShut(_deadPage, _isDeleted);
final _typeInArchived = _typeInShut(
  typeInArchived,
  (w, d) => _page(w, d) && !_live(d),
);
Gesture<_Typed> _typeInShut(
  String name,
  bool Function(World w, Device d) when,
) => Gesture<_Typed>(
  name,
  inDialog: true,
  when: when,
  window: (d, now) => _write.window(d, now),
  headless: (d, now) => _write.headless!(d, now),
  deed: (w, d, press) async {
    w.note('${d.name}: $name');
    final text = '${w.newText()}\n';
    await press(('$text${d.held.noteText(d.held.noting!.note)}', text.length));
    await w.quiet();
  },
);

/// Others have a new note before this device has the answer about it. Its row
/// is opened then: that page is empty and takes no key until it is certain
/// which note it is.
const _earlyOf = 'open a new note before its answer';
final _early = Gesture<void>(
  _earlyOf,
  inDialog: true,
  when: (w, d) => _list(w, d) && _live(d) && d.held.word == null,
  window: (d, _) => d.tap(_entries.at(1)),
  headless: (d, _) => _desk(d).openNote(_desk(d).list!.rows.last.id),
  deed: (w, d, press) async {
    final noting = d.held.noting!, text = '${w.newText()}\n';
    w.note('${d.name}: write the new note "$text" and open its row');
    d.core.hold();
    await _new.press(d, null);
    noting.open(null);
    await _write.press(d, (text, text.length));
    final note = w.did(d, (text: text, after: null));
    await w.quiet();
    await _back.press(d, null);
    noting.close();
    await w.quiet();
    await press(null);
    noting.open(note);
    await _write.press(d, ('lost', 4));
    await w.quiet();
    expect(_held(d)['page'], (
      '',
      writes: false,
      below: '',
    ), reason: 'not certain yet');
    d.core.release();
    await w.quiet();
  },
);

final _close = Gesture<void>(
  closeNotes,
  inDialog: true,
  leadsTo: const {'open the notes', 'create a channel'},
  when: (w, d) => d.held.noting != null,
  window: (d, _) => d.leave(),
  headless: (d, _) async {
    await d.leave();
    _desk(d).closeChat();
  },
  deed: (w, d, press) async {
    w.note('${d.name}: click beside the notes');
    await press(null);
    _end(d);
    d.held.noting = null;
    await w.quiet();
  },
);
