import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math';

import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show TestCase, integers, sampled;
import 'package:lalia/core/frb/api.dart';
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/core/note_desk.dart';
import 'package:lalia/core/note_model.dart';
import 'package:lalia/core/notes.dart';
import 'package:lalia/core/protocol.dart' show wellFormed;

import 'support/hegel.dart';

typedef _Next = ({
  NotePart part,
  String? note,
  int? base,
  List<String> entries,
});

/// A part on its way to the core, or its answer on the way back.
class _Sent {
  _Sent(this.next);
  final _Next next;
  AnswerDto? answer;
  final reply = Completer<AnswerDto>();
}

/// A character by its entry and its number there.
typedef _Name = (String, int);

const _chat = 'chat';

/// The disk and the wire of one run of the app. Nothing here ends by itself:
/// the history draws when a save, a load or an answer is there.
class _Io implements NoteIo {
  _Io(
    this.disk, {
    required this.saves,
    required this.sending,
    required this.deleting,
    required this.showing,
  });
  final void Function() deleting;
  final void Function() showing;
  final void Function() saves;
  final void Function(_Next next) sending;

  List<NoteDraft> disk;
  ({List<NoteDraft> drafts, Completer<void> done})? saving;
  Completer<List<NoteDraft>>? loading;
  final sends = <_Sent>[];
  ({bool deleted, Completer<AnswerDto> done})? deletion;

  @override
  Future<List<NoteDraft>> loadNoteDrafts() =>
      (loading = Completer<List<NoteDraft>>()).future;

  @override
  Future<void> saveNoteDrafts(String chat, List<NoteDraft> drafts) {
    expect(saving, isNull);
    final now = saving = (drafts: drafts, done: Completer<void>());
    saves();
    return now.done.future;
  }

  @override
  Future<AnswerDto> sendPart(String chat, _Next next) {
    sending(next);
    final sent = _Sent(next);
    sends.add(sent);
    return sent.reply.future;
  }

  /// The note whose window is open.
  String? shown;

  @override
  void showNotes(String chat, String? note, int limit) {
    if (note == null) return;
    shown = limit == 0 ? null : note;
    if (limit > 0) showing();
  }

  @override
  Future<AnswerDto> setDeleted(
    String chat,
    String note,
    String action, {
    required bool deleted,
  }) {
    deleting();
    final now = deletion = (deleted: deleted, done: Completer<AnswerDto>());
    return now.done.future;
  }
}

/// The core's side: one note of a real profile, read through its window.
class _Core {
  _Core(this.sid, this.chat);
  final BigInt sid;
  final String chat;
  var _show = BigInt.zero;
  var _last = BigInt.zero;
  var _rev = BigInt.from(-1);
  var _shown = BigInt.zero;
  ItemRowDto? _row;
  String? _open;

  Future<(BigInt, ItemRowDto)> read(String note, BigInt after) async {
    if (_open != note) {
      _open = note;
      _show += BigInt.one;
      await showWindows(
        sessionId: sid,
        showNumber: _show,
        lookingAt: const [],
        windows: [
          WindowRequestDto(
            chatIdHex: chat,
            feature: FeatureDto.notes,
            item: note,
            limit: 1,
          ),
        ],
      );
    }
    while (_rev < after || _shown < _show) {
      final frame = (await nextFrame(sessionId: sid, lastNumber: _last))!;
      _last = frame.number;
      _rev = frame.stateRev;
      _shown = frame.showNumber;
      final rows = frame.windows.where((w) => w.item == note).firstOrNull?.rows;
      if (rows != null) _row = rows.singleOrNull;
    }
    return (_rev, _row!);
  }

  Future<AnswerDto> send(_Next sent) => sent.note == null
      ? doNewNote(
          sessionId: sid,
          chatIdHex: chat,
          opId: sent.part.id,
          text: sent.part.text,
        )
      : doEditNote(
          sessionId: sid,
          chatIdHex: chat,
          opId: sent.part.id,
          noteHex: sent.note!,
          base: sent.base!,
          entries: sent.entries,
          at: sent.part.at,
          out: sent.part.out,
          text: sent.part.text,
        );
}

var _actions = 0;

/// Steps of undo and redo that took something out of the core's note, and
/// those among them with repeated letters.
var taking = 0, takingRepeats = 0;

/// How often [_Person.course] went all the way.
var courses = 0, losses = 0, bothOut = 0, unseen = 0;

/// How often a note was opened before its draft of the last run was read, and
/// how often while the draft still counted as a new note.
var early = 0, nameless = 0;

/// Deletions by the person, and those asked for while a save was on its way.
var deletions = 0, overtaken = 0;

/// Drafts that went to the disk again after it had refused them, and words
/// beside a note that came back to it although it was open before them.
var savedAgain = 0, gathered = 0;

/// How often a part grew and ended while its draft was being saved.
var grown = 0;

/// Refusals after which nothing could be twice, and those with an exception.
var strict = 0, loose = 0;

/// How often the text changed under the caret while the last letter typed
/// stood between two equal ones.
var carried = 0;

/// Times the keyboard left half a letter in the field.
var halves = 0;

/// Histories with repeated letters in which the end was known exactly.
var quiet = 0;

/// One person at the field, and the real [NoteDesk] between them and the
/// core. Every save, load, answer and frame has its own drawn delay. Every
/// letter is written only once, so that it can be followed.
class _Person {
  _Person(this.tc, this.core, {this.repeats = false})
    : diskFails = tc.draw(integers(min: 0, max: 4)) == 4;
  final TestCase tc;
  final _Core core;

  /// Some saves fail in this history. Then the app never ends in it: what the
  /// disk holds would be older than what the core has.
  final bool diskFails;

  /// Three letters over and over, so a comparison of texts cannot tell which
  /// of them stayed. Then they are followed by the names that the core gives
  /// them.
  final bool repeats;

  /// Nobody else wrote, nothing was refused for good and the note stayed
  /// open. Then the note ends as exactly what the field shows.
  bool alone = true;

  /// The core did not take a part, and it waits for the next event.
  bool blocked = false;

  late _Io io;
  late NoteDesk desk;
  NoteModel get model => desk.open!;

  int small(int most) => tc.draw(integers(min: 0, max: most));
  bool get maybe => small(1) == 1;

  var _next = 0;
  String letters(int count) => String.fromCharCodes([
    if (repeats)
      for (var i = 0; i < count; i++) const [0x61, 0x4e00, 0x20000][small(2)]
    else
      for (var i = 0; i < count; i++)
        // Every third letter needs two units in Dart.
        (_next++ % 3 == 2 ? 0x20000 : 0x4e00) + _next,
  ]);

  /// Letters that are there once, also between equal ones.
  final marks = <int>{};
  String mark() {
    final letter = 0x5e00 + marks.length;
    marks.add(letter);
    return String.fromCharCode(letter);
  }

  /// What ends a sentence or a line, or nothing. Other apps write both signs
  /// of a line end.
  String ending() => switch (small(5)) {
    0 => '。',
    1 => '\r\n',
    _ => '',
  };
  static Iterable<int> only(String text) =>
      text.runes.where((r) => !'。 \r\n\uFFFD'.runes.contains(r));

  /// Letters that must be somewhere, and those that must be nowhere.
  final here = <int>{}, gone = <int>{};

  /// Letters that may be there or not, but never twice: those of keys since
  /// the last save before a crash, and those that went more than once.
  final open = <int>{};

  /// Letters that somebody else took out of the note while no other copy of
  /// them was on its way. Only an undo of this person can write them again.
  final cut = <int>{};

  /// Those of [cut] that left the field for that reason, not because this
  /// person took them out as well. No undo and no redo writes them again.
  final lost = <int>{};

  /// A redo that still waits is no longer the exact opposite of its undo: one
  /// of them was cut for its size, or the app ended. If the core then refuses
  /// the undo, the words are in the note and also beside it.
  bool rough = false;
  final both = <int>{};

  /// Letters between two places that one event of the keyboard has changed.
  /// The app sees one change, so to it they are new: after a refusal the old
  /// ones are in the note, and these stand beside it.
  final retyped = <int>{};

  /// Somebody else took out the old ones of [letters], and the new ones still
  /// come.
  void _again(Set<int> letters) {
    for (final r in letters.intersection(retyped)) {
      if (gone.remove(r)) open.add(r);
    }
  }

  /// What an undo of this person may touch.
  final mine = <int>{};
  var _sinceSave = <int>{}, _duringSave = <int>{};

  void comes(int r) {
    if (repeats) return;
    if (gone.remove(r)) open.add(r);
    if (!open.contains(r)) here.add(r);
  }

  void goes(int r) {
    if (repeats) return;
    if (gone.remove(r)) open.add(r);
    if (here.remove(r)) gone.add(r);
  }

  final executed = <String>{};

  /// The parts that undo and redo made, and the entries of this person.
  final steps = <String>{}, own = <String>{};
  final requests = <String, String>{};

  /// The frames that the app has not taken, the oldest first. A slow app
  /// gets only the newest one.
  final frames = <({BigInt rev, ItemRowDto row})>[];
  ({BigInt rev, ItemRowDto row})? _newest;
  String? note;
  var _rev = BigInt.zero;
  bool closed = false;

  /// The app starts with what [disk] holds, and the person opens the note.
  Future<void> start(List<NoteDraft> disk) async {
    io = _Io(
      disk,
      saves: () => _duringSave = {},
      sending: _sending,
      deleting: () {
        // What was typed before is in the note, or cannot go now.
        deletions++;
        expect(io.saving, isNull);
        expect(io.sends, isEmpty);
        if (!blocked && !closed) expect(model.sending, isFalse);
      },
      showing: () {
        if (_newest case final now? when frames.isEmpty) frames.add(now);
      },
    );
    desk = NoteDesk(io)..openChat(_chat);
    // A note without a key can only be found in the list of drafts.
    if (disk.any((d) => d.note == null)) await loaded();
    reopen();
    await pumpEventQueue();
  }

  void reopen() {
    if (desk.unsavedNew.firstOrNull case final again?) {
      // The core has it, but the answer was lost. The list shows it twice.
      if (note != null && maybe) {
        nameless++;
        return desk.openNote(note!);
      }
      desk.newNote(again);
    } else if (note case final note?) {
      desk.openNote(note);
    } else {
      desk.newNote();
    }
  }

  Future<void> loaded() async {
    await pumpEventQueue();
    final now = io.loading;
    if (now == null) return;
    io.loading = null;
    final key = desk.open?.note;
    if (key != null && io.disk.any((d) => d.note == key)) early++;
    now.complete(io.disk);
    await pumpEventQueue();
    final open = desk.open;
    if (open == null || open.note == null) return;
    final beside = [
      for (final draft in io.disk)
        if (draft.note == open.note)
          ...((jsonDecode(draft.text) as Map<String, Object?>)['kept']!
                  as List<Object?>)
              .cast<String>(),
    ];
    expect(open.kept, containsAll(beside), reason: 'not beside the open note');
    if (beside.isNotEmpty) gathered++;
  }

  /// The disk refused the last save.
  bool _unsaved = false;

  /// The save on its way ends.
  Future<void> saved({bool fails = false}) async {
    await loaded();
    final now = io.saving;
    if (now == null) return;
    io.saving = null;
    _unsaved = fails;
    if (fails) {
      now.done.completeError('the disk is full');
    } else {
      io.disk = now.drafts;
      _sinceSave = _duringSave;
      now.done.complete();
    }
    await pumpEventQueue();
  }

  void _sending(_Next now) {
    final (:part, :note, :base, :entries) = now;
    // One action never means two things.
    final request = '$note $base $entries ${part.at} ${part.out} ${part.text}';
    expect(requests.putIfAbsent(part.id, () => request), request);
    // A crash can only repeat what the disk knows.
    if (diskFails) return;
    expect(
      _parts(io.disk).map((p) => (p.id, p.text)),
      contains((part.id, part.text)),
    );
  }

  static Iterable<({String id, String text})> _parts(
    Iterable<NoteDraft> drafts,
  ) => [
    for (final draft in drafts)
      for (final part
          in (jsonDecode(draft.text) as Map<String, Object?>)['parts']!
              as List<Object?>)
        if (part case [final String id, _, _, final String text])
          (id: id, text: text),
  ];

  /// Every part that the core may still get.
  Iterable<({String id, String text})> get waiting => _parts([
    ...io.disk,
    ...?io.saving?.drafts,
    if (desk.open?.draft case final text?)
      (chat: _chat, note: note, id: '', text: text),
    // The core may have it, and its row is open meanwhile.
    for (final again in desk.unsavedNew)
      (chat: _chat, note: null, id: '', text: again.draft!),
  ]).where((part) => !executed.contains(part.id));

  bool get sending =>
      io.loading != null ||
      io.saving != null ||
      io.sends.isNotEmpty ||
      io.deletion != null ||
      model.sending ||
      _parts(io.disk).isNotEmpty;

  Future<void> read([AnswerDto? after]) async {
    note ??= after?.item;
    if (note == null) return;
    if (after != null) _rev = after.stateRev;
    final (rev, row) = await core.read(note!, _rev);
    frames.add(_newest = (rev: rev, row: row));
    final text = only(row.body.note!.text).toSet();
    expect(
      cut.intersection(text),
      isEmpty,
      reason: 'a foreign deletion undone',
    );
  }

  void _moved(Iterable<int> before, Iterable<int> after) {
    final was = before.toSet(), now = after.toSet();
    now.difference(was).forEach(comes);
    was.difference(now).forEach(goes);
    final changed = {...now.difference(was), ...was.difference(now)};
    mine.addAll(changed);
    _sinceSave.addAll(changed);
    _duringSave.addAll(changed);
    if (io.loading != null && changed.isNotEmpty) {
      expect(model.note, isNull, reason: 'typed beside a draft');
    }
    desk.changed();
  }

  void type(Splice edit, {bool composing = false}) {
    if (!model.canType) return;
    final before = model.text;
    final field = edit.apply(before), after = wellFormed(field);
    final caret = edit.at + edit.insert.length, shown = model.version;
    model.typed(field, caret, caret, composing: composing);
    if (after != field) {
      halves++;
      expect(wellFormed(model.text), model.text, reason: 'half a letter');
      expect(model.version, isNot(shown), reason: 'the field still has it');
    }
    _moved(only(before), only(after));
  }

  int place(int from) {
    final at = from + small(model.text.length - from);
    return splits(model.text, at) ? at - 1 : at;
  }

  void stepBack(void Function() step) {
    final before = model.text;
    if (!model.canType) return;
    final parts = {for (final part in model.draftParts) part.id};
    step();
    steps.addAll(
      {for (final part in model.draftParts) part.id}..removeAll(parts),
    );
    // It takes back only what this person did, never the words of others.
    final was = only(before).toSet(), now = only(model.text).toSet();
    final changed = {...now.difference(was), ...was.difference(now)};
    if (!repeats) {
      expect(
        changed.difference(mine),
        isEmpty,
        reason: '$before: ${model.text}',
      );
    }
    final back = now.difference(was);
    if (lost.intersection(mine).isNotEmpty) losses++;
    expect(
      back.intersection(lost),
      isEmpty,
      reason: 'a step wrote what somebody else had deleted',
    );
    // Taken out by both, or stepped back before this person saw it.
    if (back.intersection(cut).isNotEmpty) {
      step == model.redo ? unseen++ : bothOut++;
    }
    cut.removeAll(back);
    _moved(was, now);
  }

  /// A change of the field by the core. The caret stays after the letter that
  /// it followed. Marked words stay marked, and nothing beside them.
  Future<void> moves(void Function() event) async {
    final before = model.text, shown = model.version;
    final base = model.selBase, extent = model.selExtent;
    final kept = model.kept.length;
    event();
    await pumpEventQueue();
    final went = only(before).toSet()..removeAll(only(model.text));
    lost.addAll(went.intersection(cut));
    for (final end in [model.selBase, model.selExtent]) {
      expect(splits(model.text, end), isFalse, reason: 'inside of a letter');
    }
    if (model.version == shown || rough && model.kept.length != kept) return;
    final beside = model.kept.length != kept;
    if (base != extent) {
      _follows(before, base, model.selBase, beside, first: base < extent);
      _follows(before, extent, model.selExtent, beside, first: extent < base);
      return;
    }
    final mark = _follows(before, extent, model.selExtent, beside);
    if (mark == null || !repeats || before == model.text) return;
    final left = before.substring(0, extent - mark.length).runes;
    final right = before.substring(extent).runes;
    if (left.isEmpty || right.isEmpty || left.last != right.first) return;
    if (!marks.contains(left.last)) carried++;
  }

  /// The place [at] of [before] is at [now]. It keeps to the letter before
  /// it, or to the one after it where marked words begin ([first]). The
  /// answer is that letter, or null if nobody can tell where it is.
  String? _follows(
    String before,
    int at,
    int now,
    bool beside, {
    bool first = false,
  }) {
    if (at > before.length || at == (first ? before.length : 0)) return null;
    final letter = first
        ? before.substring(at).runes.first
        : before.substring(0, at).runes.last;
    if (repeats && !marks.contains(letter)) return null;
    final mark = String.fromCharCode(letter);
    if (only(mark).isEmpty || both.contains(letter)) return null;
    if (beside && retyped.contains(letter)) return null;
    final there = model.text.indexOf(mark);
    if (there < 0) return null;
    expect(
      now,
      first ? there : there + mark.length,
      reason: '$before: ${model.text}',
    );
    return mark;
  }

  _Sent? get _some =>
      io.sends.isEmpty ? null : io.sends[small(io.sends.length - 1)];

  Future<void> execute(_Sent? sent) async {
    if (sent == null || sent.answer != null) return;
    final before = note == null ? const <_Name>{} : await names();
    final got = await core.send(sent.next);
    expect(got.refusal, isNull, reason: got.reason);
    executed.add(sent.next.part.id);
    own.add(got.entry!);
    await read(got);
    if (steps.contains(sent.next.part.id)) {
      // Whatever the letters are, a step takes out only this person's own.
      final taken = before.difference(await names());
      if (taken.isNotEmpty) taking++;
      if (taken.isNotEmpty && repeats) takingRepeats++;
      expect(
        taken.where((name) => !own.contains(name.$1)),
        isEmpty,
        reason: 'an undo took the words of others',
      );
    }
    sent.answer = got;
  }

  /// The app gets [got] for [sent], or nothing at all.
  Future<void> take(_Sent sent, AnswerDto? got) async {
    blocked = got == null || got.refusal != null;
    io.sends.remove(sent);
    await moves(
      () => got == null
          ? sent.reply.completeError('no answer')
          : sent.reply.complete(got),
    );
  }

  Set<int> get _beside => {for (final words in model.kept) ...only(words)};

  /// What the core of this test never says by itself.
  Future<void> refuse(_Sent? sent, RefusalKindDto kind) async {
    if (sent == null || executed.contains(sent.next.part.id)) return;
    if (kind == RefusalKindDto.noAccess) closed = true;
    // One character cannot be cut in two, so this refuses it for good.
    final part = sent.next.part;
    final cuts =
        kind == RefusalKindDto.tooLarge &&
        (part.text.runes.length > 1 || part.out > 1);
    if (kind == RefusalKindDto.baseChanged ||
        kind == RefusalKindDto.tooLarge && !cuts) {
      // What was taken out with these parts is there again.
      open.addAll(gone);
      gone.clear();
      alone = false;
      if (!repeats) rough ? loose++ : strict++;
    }
    final kept = _beside;
    await take(
      sent,
      AnswerDto(stateRev: BigInt.zero, refusal: kind, reason: 'refused'),
    );
    if (repeats) return;
    // The field can still be empty after a start, so the core says what the
    // note has.
    final inNote = note == null
        ? ''
        : (await core.read(note!, _rev)).$2.body.note!.text;
    final more = _beside
        .difference(kept)
        .intersection(only(model.text + inNote).toSet());
    if (!rough) {
      expect(more.difference(retyped), isEmpty, reason: 'kept, but not lost');
    }
    if (cuts) rough = true;
    both.addAll(more);
    open.addAll(more);
    here.removeAll(more);
  }

  /// Every character of the note as the core has it now.
  Future<Set<_Name>> names() async {
    final (_, row) = await core.read(note!, _rev);
    return {
      for (final s in row.body.note!.origins)
        for (var i = 0; i < s.len; i++) (s.entry, s.first + i),
    };
  }

  /// Every event of the core also saves what the disk does not have yet.
  Future<void> _frame(BigInt rev, ItemRowDto? row) async {
    final refused = _unsaved && io.saving == null;
    await moves(
      () => desk.frame(
        rev,
        (_, of) => of == null || of != io.shown
            ? null
            : (
                rows: [?row],
                more: false,
                problem: closed ? 'no access' : null,
                closed: closed,
              ),
        closed: (_) => closed,
      ),
    );
    if (io.loading != null || io.sends.isNotEmpty) return;
    if (io.saving != null) {
      if (refused) savedAgain++;
    } else if (model.draft case final draft?) {
      expect(io.disk.map((d) => d.text), contains(draft), reason: 'not saved');
    }
  }

  /// A letter that the disk refuses, and then an event of the core.
  Future<void> refusedSave() async {
    if (!diskFails) return;
    type(Splice(place(0), 0, letters(1)));
    await saved(fails: true);
    await _frame(_rev, null);
  }

  /// Words that the core cannot put into the note stand beside it when the
  /// app ends. The next one opens the note before it reads the drafts, and
  /// takes no letter until then.
  Future<void> besideAtTheEnd() async {
    if (diskFails || note == null) return;
    type(Splice(place(0), 0, letters(1 + small(2))));
    model.end();
    desk.changed();
    await saved();
    await refuse(_some, RefusalKindDto.baseChanged);
    await saved();
    await crash();
    if (maybe) await arrive(newest: true);
    if (maybe) type(Splice(place(0), 0, letters(1)));
    await loaded();
  }

  /// One more letter comes to a part while its draft is being saved, and ends
  /// it. Only the next save has the whole part.
  Future<void> grows() async {
    if (diskFails || !model.canType || io.saving != null) return;
    final at = place(0), first = letters(1);
    type(Splice(at, 0, first));
    desk.changed();
    await pumpEventQueue();
    final saving = io.saving;
    if (saving == null) return;
    type(Splice(at + first.length, 0, letters(1)));
    model.end();
    // Only the first part that waits can go now.
    final next = model.draftParts.firstOrNull;
    final other = _parts(
      saving.drafts,
    ).any((part) => part.id == next?.id && part.text != next?.text);
    if (other && !blocked && !closed) grown++;
    await saved();
  }

  Future<void> arrive({bool newest = false}) async {
    if (frames.isEmpty || closed) return;
    final now = newest || maybe ? frames.last : frames.first;
    frames.removeWhere((frame) => frame.rev <= now.rev);
    await _frame(now.rev, now.row);
  }

  /// The window cannot be shown, and then it can again.
  Future<void> window({required bool shut}) async {
    if (shut == closed) return;
    closed = shut;
    if (shut || note == null) return _frame(_rev, null);
    await read();
    await arrive(newest: true);
  }

  /// The person deletes the note, or restores it.
  Future<void> delete() async {
    if (note == null || model.note == null || model.row == null || closed) {
      return;
    }
    if (io.saving != null) overtaken++;
    unawaited(desk.setDeleted(note!, deleted: !model.deleted));
    await pumpEventQueue();
  }

  Future<void> deleted() async {
    final now = io.deletion;
    if (now == null) return;
    io.deletion = null;
    final got = await doSetNoteDeleted(
      sessionId: core.sid,
      chatIdHex: core.chat,
      opId: 'mine ${_actions++}',
      noteHex: note!,
      deleted: now.deleted,
    );
    expect(got.refusal, isNull, reason: got.reason);
    await read(got);
    now.done.complete(got);
    await pumpEventQueue();
  }

  /// Undo and redo while two deletions by somebody else are on their way, and
  /// then the answer and the rows come late and one after the other. The old
  /// notes, which compared whole texts, brought deleted words back here.
  Future<void> course() async {
    if (!model.canType || note == null) return;
    type(Splice(place(0), 0, letters(2 + small(2))));
    model.end();
    desk.changed();
    await saved();
    await saved();
    if (io.sends.isEmpty) return;
    final sent = io.sends.last;
    await execute(sent);
    final steps = [model.undo, model.redo];
    for (var cuts = 2; cuts > 0 || steps.isNotEmpty;) {
      if (cuts == 0 || steps.isNotEmpty && maybe) {
        final before = model.text;
        stepBack(steps.removeAt(0));
        expect(model.text, isNot(before));
      } else {
        cuts--;
        await other(3);
      }
    }
    courses++;
    for (var left = small(6); left > 0; left--) {
      switch (small(3)) {
        case 0:
          type(Splice(place(0), 0, letters(1)));
        case 1:
          if (io.sends.contains(sent)) await take(sent, sent.answer);
        case 2:
          await arrive();
        default:
          await saved();
          await execute(_some);
      }
    }
  }

  /// What was typed last is in the note.
  Future<void> _settled() async {
    model.end();
    desk.changed();
    for (var turn = 0; turn < 4; turn++) {
      await saved();
      for (final sent in [...io.sends]) {
        await execute(sent);
        await take(sent, sent.answer);
      }
    }
    await arrive(newest: true);
  }

  /// Somebody else deletes words of this person that the note has. By then
  /// they are still in the field, or this person has deleted them too, or has
  /// taken them back.
  Future<void> taken() async {
    if (repeats || !model.canType || note == null) return;
    final at = place(0), words = letters(2 + small(2));
    type(Splice(at, 0, words));
    await _settled();
    final way = small(2), from = model.text.indexOf(words);
    if (!model.canType || from < 0) return;
    if (way == 1) {
      type(Splice(from, words.length, ''));
      model.end();
      desk.changed();
    } else if (way == 2) {
      stepBack(model.undo);
    }
    await other(3, words);
    if (way == 0) await arrive(newest: true);
    for (final step in [if (way < 2) model.undo, model.redo]) {
      stepBack(step);
    }
  }

  /// The last letter typed stands between two equal ones and is in the note,
  /// and then somebody else changes the text.
  Future<void> between() async {
    if (!repeats || !model.canType || note == null) return;
    final twin = letters(1), at = place(0);
    type(Splice(at, 0, twin + twin));
    type(Splice(at + twin.length, 0, mark()));
    await _settled();
    for (var more = 1 + small(1); more > 0; more--) {
      await other(1 + small(2));
    }
    await arrive(newest: true);
  }

  /// Somebody else, who has seen everything that the core has. They can want
  /// to delete just these [words].
  Future<void> other(int what, [String? words]) async {
    if (note == null) return;
    final (_, row) = await core.read(note!, _rev);
    if (what == 0) {
      final got = await doSetNoteDeleted(
        sessionId: core.sid,
        chatIdHex: core.chat,
        opId: 'other ${_actions++}',
        noteHex: note!,
        deleted: row.status != RowStatusDto.deleted,
      );
      expect(got.refusal, isNull);
      return read(got);
    }
    final now = row.body.note!.text.runes.toList();
    // They write, they do both, or they only delete.
    final deletes = what == 3 && now.isNotEmpty;
    final aim = words == null ? -1 : row.body.note!.text.indexOf(words);
    if (words != null && aim < 0) return;
    final at = words == null
        ? small(deletes ? now.length - 1 : now.length)
        : row.body.note!.text.substring(0, aim).runes.length;
    final most = what == 1
        ? 0
        : words?.runes.length ?? (now.length - at).clamp(0, 3);
    final out = deletes ? 1 + small(most - 1) : small(most);
    final text = deletes ? '' : letters(small(3)) + ending();
    if (out == 0 && text.isEmpty) return;
    final got = await doEditNote(
      sessionId: core.sid,
      chatIdHex: core.chat,
      opId: 'other ${_actions++}',
      noteHex: note!,
      base: row.changed.toInt(),
      entries: const [],
      at: at,
      out: out,
      text: text,
    );
    expect(got.refusal, isNull, reason: got.reason);
    alone = false;
    only(text).forEach(comes);
    if (repeats) return read(got);
    final taken = only(String.fromCharCodes(now, at, at + out)).toSet();
    taken.forEach(goes);
    final second = {for (final part in waiting) ...only(part.text)};
    _again(taken.intersection(second));
    cut.addAll(taken.difference(second));
    await read(got);
  }

  Future<void> crash() async {
    if (diskFails) return;
    // A save on its way may have reached the disk.
    var disk = io.disk;
    if (io.saving case final now? when maybe) {
      disk = now.drafts;
      _sinceSave = _duringSave;
    }
    here.removeAll(_sinceSave);
    gone.removeAll(_sinceSave);
    open.addAll(_sinceSave);
    _sinceSave = {};
    _duringSave = {};
    closed = alone = false;
    rough = _parts(disk).isNotEmpty;
    await start(disk);
    await read();
  }

  /// Everything that waits comes to its end, and nobody types.
  Future<void> rest() async {
    final shown = model.text;
    model.end();
    desk.changed();
    await saved();
    for (var turn = 0; sending; turn++) {
      expect(turn, lessThan(300), reason: 'stuck: ${model.draft}');
      await window(shut: false);
      await _frame(_rev, null);
      await saved();
      await deleted();
      for (final sent in [...io.sends]) {
        await execute(sent);
        await take(sent, sent.answer);
      }
    }
    await window(shut: false);
    await read();
    await arrive(newest: true);
    if (alone) {
      if (repeats) quiet++;
      expect(model.text, shown);
    }
  }

  void check() {
    final seen = [
      ...only(model.text),
      for (final words in model.kept) ...only(words),
    ];
    final now = seen.toSet();
    final once = seen.where((r) => !both.contains(r)).toList();
    if (!repeats) {
      expect(once.length, once.toSet().length, reason: 'twice');
      expect(here.difference(now), isEmpty, reason: 'lost');
      expect(gone.intersection(now), isEmpty, reason: 'back again');
    }
    expect(io.disk.isEmpty, model.kept.isEmpty);
    if (model.row?.body.note case final body?) {
      expect(model.text, body.text);
      expect(body.pieces, isEmpty);
    }
  }

  Future<void> step() async {
    if (!sending) rough = false;
    final at = place(0);
    await deleted();
    switch (small(33)) {
      case <= 5:
        // Mostly where the last key was.
        final caret = maybe && model.selExtent <= model.text.length
            ? model.selExtent
            : at;
        final text = letters(1 + small(2)) + ending();
        // Between equal letters, one that can still be followed.
        type(Splice(caret, 0, repeats && maybe ? text + mark() : text));
      case 6 when maybe:
        // A faulty input method leaves half a letter: it takes out the other
        // half, or brings only one.
        type(
          at > 0 && splits(model.text, at - 1)
              ? Splice(at - 1, 1, '')
              : Splice(at, 0, maybe ? '\ud83d' : '\ude00'),
        );
      case 6:
        type(Splice(at, place(at) - at, letters(small(2))));
      case 7:
        type(Splice(at, 0, letters(150)));
      case 8:
        // An input method shows a word before it is finished.
        type(Splice(at, 0, letters(1)), composing: true);
      case 9:
        if (model.canType) {
          // A keyboard can give a line end back as one sign.
          final text = maybe ? model.text : model.text.replaceAll('\r\n', '\n');
          // That is shorter, and no caret stands inside of a letter.
          final edit = diff(model.text, text);
          final out = model.text.substring(edit.at, edit.end);
          final again = only(out).toSet();
          final typed = again.intersection(only(edit.insert).toSet());
          retyped.addAll(typed);
          _again(again);
          // The field did not know yet that somebody else took them out.
          cut.removeAll(typed);
          int within(int at) => splits(text, at) ? at - 1 : at;
          final base = within(min(at, text.length));
          model.typed(text, base, within(model.selExtent.clamp(0, base)));
          desk.changed();
        }
      case 10 when maybe:
        // A letter comes and goes before anything is saved.
        final letter = letters(1);
        type(Splice(at, 0, letter));
        if (model.canType) type(Splice(at, letter.length, ''));
      case 10:
        model.end();
        desk.changed();
      case 11 || 12:
        stepBack(small(2) == 0 ? model.redo : model.undo);
      case 13 || 14 || 15:
        await saved(fails: diskFails && maybe);
      case 16:
        await execute(_some);
      case 17 || 18:
        final sent = _some;
        await execute(sent);
        if (sent != null) await take(sent, sent.answer);
      case 19:
        // The core or the answer is lost.
        if (_some case final sent?) await take(sent, null);
      case 20 || 28:
        await refuse(
          _some,
          tc.draw(
            sampled(const [
              RefusalKindDto.baseChanged,
              RefusalKindDto.later,
              RefusalKindDto.tooLarge,
              RefusalKindDto.noAccess,
              RefusalKindDto.baseChanged,
            ]),
          ),
        );
      case 29:
        await delete();
      case 30:
        await refusedSave();
      case 31:
        await besideAtTheEnd();
      case 32:
        repeats ? await between() : await taken();
      case 33:
        await grows();
      case 21 || 22:
        await arrive();
      case 23:
        await other(small(3));
      case 24:
        await window(shut: !closed);
      case 25:
        await course();
      case 26:
        // Another note, or the list, and back.
        alone = false;
        desk.closeNote();
        if (maybe) await pumpEventQueue();
        reopen();
        await pumpEventQueue();
      default:
        if (small(1) == 0) {
          await crash();
          // The note is open before the drafts are read.
          if (maybe) await arrive(newest: true);
        } else if (model.kept.isNotEmpty && model.canType) {
          if (maybe) {
            model.putBack(0);
          } else {
            for (final r in only(model.kept.first)) {
              here.remove(r);
              open.add(r);
            }
            model.discard(0);
          }
          desk.changed();
        }
    }
  }
}

ItemRowDto _row(
  int rev,
  String text, [
  List<StretchDto>? origins,
  RowStatusDto status = RowStatusDto.shown,
]) => ItemRowDto(
  id: 'note',
  at: '',
  status: status,
  place: 0,
  changed: rev,
  unread: 0,
  author: 'Ana',
  authorDeviceHex: '',
  mine: true,
  body: BodyDto(
    note: NoteBodyDto(
      title: text,
      text: text,
      begun: const NoteActDto(author: 'Ana', sentMs: 0),
      newer: false,
      pieces: const [],
      origins:
          origins ??
          [StretchDto(entry: 'note', first: 0, len: text.runes.length)],
    ),
  ),
);

/// A disk that waits, and a core that answers at once.
class _Slow implements NoteIo {
  _Slow([this.disk = const []]);
  List<NoteDraft> disk;
  final order = <String>[];
  Completer<void>? save;

  AnswerDto _done(String what) {
    order.add(what);
    return AnswerDto(
      stateRev: BigInt.two,
      item: 'note',
      entry: 'entry',
      nr: 2,
      reason: '',
    );
  }

  @override
  Future<List<NoteDraft>> loadNoteDrafts() async => disk;
  @override
  Future<void> saveNoteDrafts(String chat, List<NoteDraft> drafts) async {
    if (full) throw const FormatException();
    if (save == null) await (save = Completer<void>()).future;
    disk = drafts;
  }

  /// The core gives no answer, and the disk takes nothing.
  bool silent = false, full = false;

  @override
  Future<AnswerDto> sendPart(String chat, _Next next) async =>
      silent ? throw const FormatException() : _done(next.part.text);
  @override
  Future<AnswerDto> setDeleted(
    String chat,
    String note,
    String action, {
    required bool deleted,
  }) async => silent ? throw const FormatException() : _done('deleted');
  @override
  void showNotes(String chat, String? note, int limit) {}
}

/// The disk of one device over several runs of the app, and the real core.
class _Restart implements NoteIo {
  _Restart(this.core);
  final _Core core;
  var disk = <NoteDraft>[];
  Completer<void>? hold;

  /// The drafts cannot be read, or the answers of the core are lost.
  bool broken = false, silent = false;

  /// What the core says to every part.
  RefusalKindDto? refusal;
  String? note, shown;
  var rev = BigInt.zero;
  final _sends = <Future<void>>{};

  /// Until the core has answered everything.
  Future<void> quiet() async {
    await pumpEventQueue();
    while (_sends.isNotEmpty) {
      await Future.wait([..._sends]);
      await pumpEventQueue();
    }
  }

  @override
  Future<List<NoteDraft>> loadNoteDrafts() async {
    await hold?.future;
    if (broken) throw const FormatException();
    return [...disk];
  }

  @override
  Future<void> saveNoteDrafts(String chat, List<NoteDraft> drafts) async =>
      disk = drafts;

  @override
  Future<AnswerDto> sendPart(String chat, _Next next) async {
    if (refusal case final kind?) {
      return AnswerDto(stateRev: rev, refusal: kind, reason: 'refused');
    }
    final answer = core.send(next);
    _sends.add(answer);
    final got = await answer.whenComplete(() => _sends.remove(answer));
    expect(got.refusal, isNull, reason: got.reason);
    note ??= got.item;
    rev = got.stateRev;
    return silent ? throw const FormatException() : got;
  }

  @override
  void showNotes(String chat, String? note, int limit) {
    if (note != null) shown = limit == 0 ? null : note;
  }

  @override
  Future<AnswerDto> setDeleted(
    String chat,
    String note,
    String action, {
    required bool deleted,
  }) => throw UnimplementedError();
}

void main() {
  late Directory dir;
  late _Core core;

  setUpAll(() async {
    await ensureFrbInitialized();
    dir = Directory.systemTemp.createTempSync('lalia-note');
    final session = await createProfile(
      dataDir: dir.path,
      memberName: 'one',
      localOnly: true,
    );
    core = _Core(session.sessionId, session.defaultChatIdHex);
  });
  tearDownAll(() async {
    await closeSession(sessionId: core.sid);
    dir.deleteSync(recursive: true);
  });

  Future<void> history(_Person person) async {
    await person.start([]);
    for (var left = person.small(60); left > 0; left--) {
      await person.step();
    }
    await person.rest();
    // Nothing waits now, so the caret surely has a letter to follow, and the
    // words of this person are in the note for somebody else to delete.
    person.repeats ? await person.between() : await person.taken();
    await person.rest();
    if (person.maybe) {
      // Between the steps above this is too seldom to be sure of it.
      person.type(Splice(person.place(0), 0, person.letters(1)));
      await pumpEventQueue();
      await person.delete();
      await person.rest();
    }
    person.check();
  }

  property(
    'every word is in the field, in the draft or in the note',
    (TestCase tc) => history(_Person(tc, core)),
    testCases: 300,
  );

  property(
    'a text of equal letters ends as the note, whole and without a word lost',
    (TestCase tc) => history(_Person(tc, core, repeats: true)),
  );

  test('the histories reached what they are for', () {
    // ignore: avoid_print
    print(
      '$courses undo and redo before two foreign deletions; '
      '$losses steps after somebody had deleted words of this person; '
      '$bothOut undos of a deletion that somebody else had made too, '
      '$unseen redos of words whose deletion was not seen; '
      '$early notes opened before their draft was read, '
      '$nameless while it was still a new note; '
      'refusals: $strict strict, $loose with an exception; '
      '$deletions deletions, $overtaken during a save; '
      '$savedAgain refused drafts saved again; '
      '$gathered times words came to a note that was open before them; '
      '$halves halves of a letter; '
      '$grown parts grew while they were saved; '
      '$carried times a caret between equal letters followed its own; '
      '$quiet texts of equal letters that nobody else changed; '
      '$taking steps took something out, $takingRepeats with equal letters',
    );
    expect(courses, greaterThan(0));
    expect(losses, greaterThan(0));
    expect(bothOut, greaterThan(0));
    expect(unseen, greaterThan(0));
    expect(early, greaterThan(0));
    expect(nameless, greaterThan(0));
    expect(strict, greaterThan(0));
    expect(quiet, greaterThan(0));
    expect(overtaken, greaterThan(0));
    expect(taking, greaterThan(takingRepeats));
    expect(takingRepeats, greaterThan(0));
    expect(savedAgain, greaterThan(0));
    expect(gathered, greaterThan(0));
    expect(carried, greaterThan(0));
    expect(halves, greaterThan(0));
    expect(grown, greaterThan(0));
  });

  // notes.md 4.3: to Lalia the letters between are newly typed.
  test('a keyboard that rewrites the line ends brings back what somebody else '
      'has deleted between them, and nothing beside them', () async {
    final note = NoteModel(null);
    var newest = BigInt.zero;
    Future<void> send() async {
      note.end();
      note.onDisk(note.draftParts);
      final got = await core.send(note.next()!);
      expect(got.refusal, isNull, reason: got.reason);
      note.answered(got);
      final (rev, row) = await core.read(note.note!, got.stateRev);
      note.arrived((rev: rev, row: row, problem: null, closed: false));
      newest = got.stateRev;
    }

    note.typed('Wa\r\nX\r\nbY', 9, 9);
    await send();
    final base = note.row!.changed.toInt();
    for (final at in [8, 4, 0]) {
      final cut = await doEditNote(
        sessionId: core.sid,
        chatIdHex: core.chat,
        opId: 'other ${_actions++}',
        noteHex: note.note!,
        base: base,
        entries: const [],
        at: at,
        out: 1,
        text: '',
      );
      expect(cut.refusal, isNull, reason: cut.reason);
      newest = cut.stateRev;
    }
    final (_, row) = await core.read(note.note!, newest);
    expect(row.body.note!.text, 'a\r\n\r\nb');
    // The field does not know that yet.
    note.typed('Wa\nX\nbY', 7, 7);
    await send();
    expect(note.text, 'a\nX\nb');
  });

  // One person replaces a line and undoes that. Before they hear of it,
  // somebody else deletes its middle. The old notes were caught with this.
  for (final too in [true, false]) {
    test(
      'undo ${too ? 'brings back' : 'leaves alone'} what somebody else '
      'deleted, because this person ${too ? 'did so too' : 'did not'}',
      () async {
        final note = NoteModel(null);
        var newest = BigInt.zero;
        Future<AnswerDto?> send() async {
          note.onDisk(note.draftParts);
          final next = note.next();
          if (next == null) return null;
          final got = await core.send(next);
          expect(got.refusal, isNull, reason: got.reason);
          newest = got.stateRev;
          return got;
        }

        Future<ItemRowDto> hear(AnswerDto got) async {
          note.answered(got);
          final (rev, row) = await core.read(note.note!, newest);
          note.arrived((rev: rev, row: row, problem: null, closed: false));
          return row;
        }

        note.typed('- [ ] X', 7, 7);
        note.end();
        final first = await send();
        note.typed('- [ ] Xaa', 9, 9);
        note.end();
        note.typed(
          too ? '-aaaaaa' : '- [ ] Xaaaaaa',
          too ? 5 : 11,
          too ? 5 : 11,
        );
        final row = await hear(first!);
        note.undo();
        expect(note.text, '- [ ] Xaa');
        note.typed('-[ ] Xaa', 1, 1);
        note.typed('[ ] Xaa', 0, 0);
        note.end();

        final cut = await doEditNote(
          sessionId: core.sid,
          chatIdHex: core.chat,
          opId: 'other ${_actions++}',
          noteHex: note.note!,
          base: row.changed.toInt(),
          entries: const [],
          at: 4,
          out: 3,
          text: '',
        );
        expect(cut.refusal, isNull, reason: cut.reason);
        newest = cut.stateRev;
        late ItemRowDto last;
        for (var got = await send(); got != null; got = await send()) {
          last = await hear(got);
        }
        expect(note.sending, isFalse);
        expect(note.text, too ? '[ ] Xaa' : '[ aa');
        expect(last.body.note!.text, note.text);
      },
    );
  }

  test('what was typed before a deletion goes first', () async {
    final io = _Slow();
    final desk = NoteDesk(io)..openChat(_chat);
    await pumpEventQueue();
    desk
      ..openNote('note')
      ..frame(
        BigInt.one,
        (_, of) => of == null
            ? null
            : (
                rows: [_row(1, 'ab')],
                more: false,
                problem: null,
                closed: false,
              ),
        closed: (_) => false,
      );
    desk.open!.typed('abc', 3, 3);
    desk.changed();
    await pumpEventQueue();
    // The save of the draft is still on its way.
    final deleted = desk.setDeleted('note', deleted: true);
    await pumpEventQueue();
    io.save!.complete();
    await deleted;
    expect(io.order, ['c', 'deleted']);
  });

  test('a deletion without an answer is told until it is seen done', () async {
    for (final wanted in [true, false]) {
      final io = _Slow()..silent = true;
      final desk = NoteDesk(io)..openChat(_chat);
      await pumpEventQueue();
      desk.openNote('note');
      var rev = 0;
      void news({required bool deleted}) {
        final row = _row(
          ++rev,
          'ab',
          null,
          deleted ? RowStatusDto.deleted : RowStatusDto.shown,
        );
        desk.frame(
          BigInt.from(rev),
          (_, _) => (rows: [row], more: false, problem: null, closed: false),
          closed: (_) => false,
        );
      }

      news(deleted: !wanted);
      await desk.setDeleted('note', deleted: wanted);
      const why = 'Not saved. Try again.';
      expect(desk.line, why);
      // The keyboard goes elsewhere, and others do something.
      desk.changed();
      expect(desk.line, why);
      news(deleted: !wanted);
      expect(desk.line, why);
      news(deleted: wanted);
      expect(desk.line, isNull);

      // The news can also be first.
      await desk.setDeleted('note', deleted: wanted);
      expect(desk.line, isNull);

      // The list says it too, until it shows the note as it was wanted.
      await desk.setDeleted('note', deleted: !wanted);
      desk.closeNote();
      news(deleted: wanted);
      expect(desk.notice, why);
      news(deleted: !wanted);
      expect(desk.notice, isNull);

      // Who opens a note begins anew.
      desk.openNote('note');
      news(deleted: !wanted);
      await desk.setDeleted('note', deleted: wanted);
      expect(desk.line, why);
      desk.openNote('note');
      expect(desk.line, isNull);

      // The answer can be lost while another note or chat is open.
      var late = desk.setDeleted('note', deleted: wanted);
      desk.openNote('other');
      await late;
      expect(desk.line, isNull);
      desk.closeNote();
      expect(desk.notice, why);
      desk.openNote('note');
      news(deleted: !wanted);
      late = desk.setDeleted('note', deleted: wanted);
      desk.openChat('other');
      await late;
      expect(desk.notice, isNull);
      desk
        ..openChat(_chat)
        ..openNote('note');
      news(deleted: !wanted);

      if (!wanted) continue;
      news(deleted: false);
      await desk.setDeleted('note', deleted: true);
      expect(desk.line, why);
      desk.open!.typed('abc', 3, 3);
      desk.changed();
      expect(desk.line, isNull);
      await pumpEventQueue();
      io.save!.complete();
      await pumpEventQueue();
    }
  });

  test('a letter typed and taken back does not hold the rest', () async {
    final io = _Slow();
    final desk = NoteDesk(io)..openChat(_chat);
    await pumpEventQueue();
    desk.newNote();
    void type(String text) {
      desk.open!.typed(text, text.length, text.length);
      desk.changed();
    }

    type('ab');
    await pumpEventQueue();
    // While the draft is being saved, a letter comes and goes.
    type('abc');
    type('ab');
    io.save!.complete();
    await pumpEventQueue();
    desk.closeNote();
    await pumpEventQueue();
    expect(io.order, ['ab']);
  });

  test(
    'a draft that the disk refused goes again without a new letter',
    () async {
      final io = _Slow();
      final desk = NoteDesk(io)..openChat(_chat);
      await pumpEventQueue();
      desk.newNote();
      desk.open!.typed('ab', 2, 2);
      desk.changed();
      await pumpEventQueue();
      // Nobody can write in the chat any more, so only the draft has the words.
      void frame() =>
          desk.frame(BigInt.one, (_, _) => null, closed: (_) => true);
      frame();
      io.full = true;
      io.save!.completeError('the disk is full');
      await pumpEventQueue();
      expect(io.disk, isEmpty);
      expect(io.order, isEmpty);
      io.full = false;
      frame();
      await pumpEventQueue();
      expect(io.disk.single.text, contains('"ab"'));
      expect(desk.notice, isNull);
    },
  );
  test('closing names the words that nobody has', () async {
    final io = _Slow()
      ..silent = true
      ..full = true;
    final desk = NoteDesk(io)..openChat(_chat);
    await pumpEventQueue();
    desk.newNote();
    desk.open!.typed('ab', 2, 2);
    desk.changed();
    await pumpEventQueue();
    desk.closeChat();
    expect((await desk.settled()).single.words, 'ab');
    io.full = false;
    final settled = desk.settled();
    await pumpEventQueue();
    io.save!.complete();
    expect(await settled, isEmpty);
    expect(io.disk.single.text, contains('"ab"'));
  });
  test('kept words come to a note that was opened before them', () async {
    final draft = jsonEncode({
      'base': 1,
      'entries': <String>[],
      'parts': <Object>[],
      'kept': ['words'],
    });
    final io = _Slow([(chat: _chat, note: 'note', id: 'draft', text: draft)]);
    final desk = NoteDesk(io)
      ..openChat(_chat)
      ..openNote('note');
    expect(desk.open!.kept, isEmpty);
    await pumpEventQueue();
    expect(desk.open!.kept, ['words']);
    expect(desk.open!.draftId, 'draft');
  });

  // notes.md 4.2, "One note, one model".
  group('a note opened beside its draft of the last run', () {
    late _Restart io;
    late NoteDesk desk;
    Future<void> event({bool closed = false}) async {
      final (rev, row) = await core.read(io.note!, io.rev);
      desk.frame(
        rev,
        (_, of) => of == null || of != io.shown
            ? null
            : (rows: [row], more: false, problem: null, closed: closed),
        closed: (_) => closed,
      );
      await io.quiet();
    }

    Future<void> field(String text) async {
      desk.open!.typed(text, 0, 0);
      desk.changed();
      await io.quiet();
    }

    /// A new note, with its first words in the core.
    setUp(() async {
      io = _Restart(core);
      desk = NoteDesk(io)..openChat(_chat);
      await io.quiet();
      desk.newNote();
      await field('X\r\n');
      await event();
    });

    /// The app ends with what the disk has, and the person opens the note.
    void again() {
      desk = NoteDesk(io)
        ..openChat(_chat)
        ..openNote(io.note!);
    }

    test('has the words of a waiting redo once', () async {
      await field('Word\r\nX\r\n');
      await event();
      io.refusal = RefusalKindDto.later;
      desk.open!
        ..undo()
        ..redo();
      desk.changed();
      await io.quiet();
      expect(desk.line, 'refused', reason: 'the core says why');

      io.hold = Completer();
      again();
      await event();
      // A keyboard that gives line ends back as one sign.
      Future<void> keyboard() => field('Word\nX\n');
      await keyboard();
      expect(desk.open!.text, '', reason: 'the drafts are not read yet');
      io.hold!.complete();
      await io.quiet();
      await event();
      await keyboard();
      expect(desk.open!.text, '', reason: 'the draft still waits');
      io.refusal = null;
      await event();
      await event();
      expect(desk.open!.text, 'Word\r\nX\r\n');
      await keyboard();
      desk.open!.end();
      desk.changed();
      await io.quiet();
      await event();
      expect(desk.open!.text, 'Word\nX\n');
      final (_, row) = await core.read(io.note!, io.rev);
      expect(row.body.note!.text, 'Word\nX\n');
      expect(io.disk, isEmpty);
    });

    test('is that draft also when only its answer gives it a name', () async {
      io.note = null;
      desk.newNote();
      io.silent = true;
      await field('Word\n');
      await field('Word\nmore\n');

      again();
      await io.quiet();
      expect(desk.unsavedNew, hasLength(1));
      await event();
      await field('Wo\n');
      expect(desk.open!.text, '');
      expect(desk.line, contains('still saving a new note'));
      io.silent = false;
      await event();
      await event();
      expect(desk.open!.text, 'Word\nmore\n');
      expect(desk.line, isNull);
      expect(desk.unsavedNew, isEmpty);
      expect(io.disk, isEmpty);
    });

    test('opens as soon as the drafts can be read again', () async {
      io.refusal = RefusalKindDto.later;
      await field('Word\nX\r\n');
      final before = io.disk;
      expect(before, hasLength(1));
      io.broken = true;
      again();
      await event();
      await field('Wo\n');
      expect(desk.open!.text, '');
      expect(desk.notice, contains('could not be read'));
      // A new note can be written, and closing the app says that it is lost.
      desk.newNote();
      await field('new\n');
      expect(desk.notice, contains('nothing new is saved'));
      expect((await desk.settled()).single.words, 'new\n');
      expect(io.disk, before, reason: 'written without being read');
      desk.openNote(io.note!);
      io
        ..broken = false
        ..refusal = null;
      await event();
      await event();
      expect(desk.open!.text, 'Word\nX\r\n');
      expect(desk.notice, isNull);
      expect(io.disk, isEmpty);
    });

    test('gets its lost answer also in a closed chat', () async {
      io
        ..note = null
        ..silent = true;
      desk.newNote();
      await field('Word\n');
      expect(desk.open!.note, isNull);
      io.silent = false;
      await event(closed: true);
      expect(desk.open!.note, io.note);
      expect(desk.open!.canType, isFalse);
    });

    test('a new one that is refused for good can be written in', () async {
      io.refusal = RefusalKindDto.later;
      desk.newNote();
      await field('Word\n');
      io.refusal = RefusalKindDto.baseChanged;
      desk = NoteDesk(io)..openChat(_chat);
      await io.quiet();
      desk.newNote(desk.unsavedNew.single);
      await event();
      expect(desk.open!.kept, ['Word\n']);
      expect(desk.open!.canType, isTrue);
    });

    test('is read again also while only the list is open', () async {
      io.refusal = RefusalKindDto.later;
      desk.newNote();
      await field('new\n');
      io.broken = true;
      desk = NoteDesk(io)..openChat(_chat);
      await io.quiet();
      expect(desk.notice, contains('could not be read'));
      expect(desk.unsavedNew, isEmpty);
      io.broken = false;
      await event();
      expect(desk.notice, isNull);
      expect(desk.unsavedNew.single.words, 'new\n');
    });

    test('opens also when the disk has one that nobody can read', () async {
      io.refusal = RefusalKindDto.later;
      await field('Word\nX\r\n');
      const odd = '{"base":1,"entries":[],"kept":[],"parts":[["a",0]]}';
      io.disk = [
        ...io.disk,
        (chat: _chat, note: null, id: 'draft odd', text: odd),
      ];
      io.refusal = null;
      again();
      await io.quiet();
      await event();
      await event();
      expect(desk.notice, isNull);
      expect(desk.open!.text, 'Word\nX\r\n');
      expect(desk.open!.canType, isTrue);
      expect(desk.unsavedNew.single.words, odd);
      expect(io.disk, hasLength(1), reason: 'its words are still saved');
    });

    test('shows the note above the words that may not be written', () async {
      io.refusal = RefusalKindDto.later;
      await field('Word\nX\r\n');
      final before = io.disk;
      io.refusal = RefusalKindDto.noAccess;
      again();
      await io.quiet();
      for (var frame = 0; frame < 2; frame++) {
        await event();
        expect(desk.open!.text, 'X\r\n');
        expect(desk.open!.waiting, ['Word\n']);
      }
      await field('no');
      expect(desk.open!.text, 'X\r\n');
      expect(io.disk, before);
      io.refusal = null;
      await event();
      await event();
      expect(desk.open!.text, 'Word\nX\r\n');
      expect(desk.open!.waiting, isEmpty);
      expect(desk.open!.canType, isTrue);
      expect(io.disk, isEmpty);
    });
  });
  // Only the app keeps people from writing in an archived channel. The core
  // would take everything that it gets.
  group('in a chat that is closed to the person', () {
    late _Restart io;
    late NoteDesk desk;
    Future<void> event({required bool closed}) async {
      final now = io.note == null ? null : await core.read(io.note!, io.rev);
      desk.frame(
        now?.$1 ?? BigInt.zero,
        (_, of) => of == null || of != io.shown || now == null
            ? null
            : (rows: [now.$2], more: false, problem: null, closed: closed),
        closed: (_) => closed,
      );
      await io.quiet();
    }

    Future<void> field(String text) async {
      desk.open!.typed(text, 0, 0);
      desk.changed();
      await io.quiet();
    }

    setUp(() async {
      io = _Restart(core);
      desk = NoteDesk(io)..openChat(_chat);
      await io.quiet();
    });

    test(
      'a new note stays a draft over a restart, until one may write',
      () async {
        desk.newNote();
        await field('milk');
        await event(closed: true);
        expect(desk.open!.text, 'milk');
        expect(desk.open!.canType, isFalse);
        desk.closeNote();
        expect((await desk.settled()), isEmpty, reason: 'it is on the disk');
        for (var start = 0; start < 2; start++) {
          desk = NoteDesk(io)..openChat(_chat);
          await io.quiet();
          await event(closed: true);
          expect(io.note, isNull, reason: 'nobody has written it');
          desk.newNote(desk.unsavedNew.single);
          await event(closed: true);
          expect(desk.open!.waiting, ['milk']);
          expect(desk.open!.canType, isFalse);
        }
        await event(closed: false);
        await event(closed: false);
        expect(io.note, isNotNull);
        expect(desk.open!.text, 'milk');
        expect(desk.open!.canType, isTrue);
        expect(io.disk, isEmpty);
      },
    );

    test('words of the last run stand below the note', () async {
      desk.newNote();
      await field('X\n');
      await event(closed: false);
      await field('Word\nX\n');
      await event(closed: false);
      await field('more Word\nX\n');
      await event(closed: true);
      desk = NoteDesk(io)
        ..openChat(_chat)
        ..openNote(io.note!);
      await io.quiet();
      await event(closed: true);
      expect(desk.open!.text, 'Word\nX\n');
      expect(desk.open!.waiting, ['more ']);
      await event(closed: false);
      await event(closed: false);
      expect(desk.open!.text, 'more Word\nX\n');
      expect(desk.open!.waiting, isEmpty);
      expect(io.disk, isEmpty);
    });

    test('a late change of others is shown, above the own words', () async {
      desk.newNote();
      await field('X\n');
      await event(closed: false);
      desk.open!.typed('own X\n', 6, 6);
      desk.changed();
      await event(closed: true);
      expect(desk.open!.text, 'own X\n');
      final there = NoteModel(io.note);
      final (rev, row) = await core.read(io.note!, io.rev);
      there
        ..arrived((rev: rev, row: row, problem: null, closed: false))
        ..typed('X\nlate\n', 7, 7)
        ..onDisk(there.draftParts);
      final answer = await core.send(there.next()!);
      expect(answer.refusal, isNull);
      io.rev = answer.stateRev;
      await event(closed: true);
      expect(desk.open!.text, 'X\nlate\n');
      expect(desk.open!.selExtent, 2, reason: 'the caret goes with its letter');
      expect(desk.open!.waiting, ['own ']);
      expect(desk.open!.canUndo, isFalse);
      await event(closed: false);
      await event(closed: false);
      expect(desk.open!.text, 'own X\nlate\n');
      expect(desk.open!.selExtent, 6);
      expect(desk.open!.waiting, isEmpty);
      expect(desk.open!.canType, isTrue);
      expect(io.disk, isEmpty);
    });
  });
  test('words refused after a restart are kept once, without those taken out '
      'again', () {
    // As the disk gives them back: the text of the note is not known.
    final note = NoteModel.restore(
      'note',
      'draft',
      jsonEncode({
        'base': 1,
        'entries': <String>[],
        'kept': <String>[],
        'parts': [
          ['a', 5, 0, 'one 𠮷 two'],
          // The keyboard changed both ends of what is between them.
          ['b', 5, 9, 'One 𠮷 twO'],
          ['c', 9, 2, ''],
          ['d', 0, 1, 'before'],
          ['e', 40, 3, ''],
        ],
      }),
    );
    note.onDisk(note.draftParts);
    expect(note.next()!.part.id, 'a');
    note.answered(
      AnswerDto(
        stateRev: BigInt.one,
        refusal: RefusalKindDto.baseChanged,
        reason: 'refused',
      ),
    );
    expect(note.kept, ['before', 'One twO']);
  });

  test('what a redo has put back is not kept beside the note', () {
    final note = NoteModel(null)..typed('abcd', 4, 4);
    note.end();
    note.onDisk(note.draftParts);
    note.next();
    note.undo();
    note.redo();
    note.typed('XYabcd', 2, 2);
    note.end();
    note.answered(
      AnswerDto(
        stateRev: BigInt.one,
        item: 'note',
        entry: 'entry',
        nr: 1,
        reason: '',
      ),
    );
    note.onDisk(note.draftParts);
    expect(note.next()!.part.out, 4);
    note.answered(
      AnswerDto(
        stateRev: BigInt.zero,
        refusal: RefusalKindDto.baseChanged,
        reason: 'refused',
      ),
    );
    expect(note.text, 'abcd');
    expect(note.kept, ['XY']);
  });

  test('an undo of a letter that others have taken out leaves theirs', () {
    // The letters are the same, so only their names can tell.
    final note = NoteModel(null)..typed('a', 1, 1);
    note.end();
    note.onDisk(note.draftParts);
    note.next();
    note.answered(
      AnswerDto(
        stateRev: BigInt.one,
        item: 'note',
        entry: 'mine',
        nr: 1,
        reason: '',
      ),
    );
    void row(int rev, String text, String entry) => note.arrived((
      rev: BigInt.from(rev),
      problem: null,
      closed: false,
      row: _row(rev, text, [
        StretchDto(entry: entry, first: 0, len: text.length),
      ]),
    ));
    row(1, 'a', 'mine');
    expect(note.canUndo, isTrue);
    row(2, 'a', 'theirs');
    expect(note.canUndo, isFalse);
    note.undo();
    expect(note.text, 'a');
  });

  test(
    'an undo puts back my word alone, not what others deleted around it',
    () {
      AnswerDto answer(int rev) => AnswerDto(
        stateRev: BigInt.from(rev),
        item: 'note',
        entry: 'entry $rev',
        nr: rev,
        reason: '',
      );
      final note = NoteModel('note');
      void row(int rev, String text, List<StretchDto> names) => note.arrived((
        rev: BigInt.from(rev),
        problem: null,
        closed: false,
        row: _row(rev, text, names),
      ));
      const from = StretchDto(entry: 'first', first: 0, len: 4);
      const to = StretchDto(entry: 'first', first: 5, len: 4);
      row(1, 'one X two', [const StretchDto(entry: 'first', first: 0, len: 9)]);
      note.typed('one  two', 4, 4);
      note.end();
      note.onDisk(note.draftParts);
      note.next();
      note.answered(answer(2));
      row(2, 'one  two', [from, to]);
      row(3, '', const []);
      expect(note.text, '');
      note.undo();
      expect(note.text, 'X');
    },
  );

  test('the caret stays after the last letter past a refusal for size', () {
    final note = NoteModel('note');
    AnswerDto answer(int rev, [RefusalKindDto? refusal]) => AnswerDto(
      stateRev: BigInt.from(rev),
      item: 'note',
      entry: 'entry $rev',
      nr: rev,
      refusal: refusal,
      reason: '',
    );
    void row(int rev, String text, List<StretchDto> origins) => note.arrived((
      rev: BigInt.from(rev),
      problem: null,
      closed: false,
      row: _row(rev, text, origins),
    ));
    void saved() => note.onDisk(note.draftParts);

    row(1, '\r\naaaa', const [StretchDto(entry: 'old', first: 0, len: 6)]);
    note.typed('bc\r\naaaa', 2, 2);
    note.end();
    saved();
    expect(note.next()!.part.text, 'bc');
    // The note is closed and opened again before the refusal is here, and
    // others take out the line end.
    note.answered(answer(1, RefusalKindDto.tooLarge));
    row(2, 'aaaa', const [StretchDto(entry: 'old', first: 2, len: 4)]);
    note.typed('bcd\r\naaaa', 3, 3);
    note.end();
    saved();
    final sent = <String>[];
    for (var next = note.next(); next != null; next = note.next()) {
      sent.add(next.part.text);
      note.answered(answer(2 + sent.length));
    }
    expect(sent, ['b', 'c', 'd']);
    row(5, 'bcdaa', const [
      StretchDto(entry: 'entry 3', first: 0, len: 1),
      StretchDto(entry: 'entry 4', first: 0, len: 1),
      StretchDto(entry: 'entry 5', first: 0, len: 1),
      StretchDto(entry: 'old', first: 2, len: 2),
    ]);
    expect((note.text, note.selBase, note.selExtent), ('bcdaa', 3, 3));
    expect(note.kept, isEmpty);
  });

  // The next key replaces what is marked, so nothing else may get in there.
  for (final back in [false, true]) {
    test('letters of others beside marked words are not marked, '
        '${back ? 'backwards' : 'forwards'}', () {
      final note = NoteModel('note');
      void row(int rev, String text, List<StretchDto> names) => note.arrived((
        rev: BigInt.from(rev),
        row: _row(rev, text, names),
        problem: null,
        closed: false,
      ));
      row(1, 'abcd', const [StretchDto(entry: 'note', first: 0, len: 4)]);
      note.typed('abcd', back ? 3 : 1, back ? 1 : 3);
      row(2, 'aXbcYd', const [
        StretchDto(entry: 'note', first: 0, len: 1),
        StretchDto(entry: 'x', first: 0, len: 1),
        StretchDto(entry: 'note', first: 1, len: 2),
        StretchDto(entry: 'y', first: 0, len: 1),
        StretchDto(entry: 'note', first: 3, len: 1),
      ]);
      expect(note.text, 'aXbcYd');
      expect((note.selBase, note.selExtent), back ? (4, 2) : (2, 4));
      // Beside a mere caret they come after it.
      note.typed('aXbcYd', 1, 1);
      row(3, 'aZXbcYd', const [
        StretchDto(entry: 'note', first: 0, len: 1),
        StretchDto(entry: 'z', first: 0, len: 1),
        StretchDto(entry: 'x', first: 0, len: 1),
        StretchDto(entry: 'note', first: 1, len: 2),
        StretchDto(entry: 'y', first: 0, len: 1),
        StretchDto(entry: 'note', first: 3, len: 1),
      ]);
      expect((note.selBase, note.selExtent), (1, 1));
    });
  }

  test('the caret stays with its letter when the core refuses the words', () {
    final note = NoteModel('note')
      ..arrived((
        rev: BigInt.one,
        problem: null,
        closed: false,
        row: _row(1, 'a𠮷bcd'),
      ));
    void refused() {
      note
        ..end()
        ..onDisk(note.draftParts);
      expect(note.next(), isNotNull);
      note.answered(
        AnswerDto(
          stateRev: BigInt.zero,
          refusal: RefusalKindDto.baseChanged,
          reason: '',
        ),
      );
      expect(note.text, 'a𠮷bcd');
    }

    // The third place is inside of a letter once "xy" is gone.
    note.typed('xya𠮷bcd', 2, 2);
    refused();
    expect(note.kept, ['xy']);
    expect((note.selBase, note.selExtent), (0, 0));
    // The caret goes on after "b" while the refusal is on its way.
    note
      ..typed('xya𠮷bcd', 2, 2)
      ..typed('xya𠮷bcd', 6, 6);
    refused();
    expect((note.selBase, note.selExtent), (4, 4));
  });

  // All of them were red in the old editor.
  for (final (before, after, origins) in const [
    (
      'a一\r\naaaa',
      'aaa一aa',
      [
        StretchDto(entry: 'other', first: 0, len: 2),
        StretchDto(entry: 'old', first: 0, len: 1),
        StretchDto(entry: 'entry', first: 0, len: 1),
        StretchDto(entry: 'old', first: 5, len: 2),
      ],
    ),
    (
      'aaaa一aaaa',
      'aaaa\r\na- [ ]一 a',
      [
        StretchDto(entry: 'old', first: 0, len: 4),
        StretchDto(entry: 'other', first: 0, len: 8),
        StretchDto(entry: 'entry', first: 0, len: 1),
        StretchDto(entry: 'other', first: 8, len: 1),
        StretchDto(entry: 'old', first: 7, len: 1),
      ],
    ),
    (
      'a\n\né\naaaa六a一\n😀aa',
      'a\na\naaaa六aa一- [ 三四x二',
      [
        StretchDto(entry: 'old', first: 0, len: 2),
        StretchDto(entry: 'other', first: 0, len: 1),
        StretchDto(entry: 'old', first: 4, len: 6),
        StretchDto(entry: 'other', first: 1, len: 1),
        StretchDto(entry: 'old', first: 10, len: 1),
        StretchDto(entry: 'entry', first: 0, len: 1),
        StretchDto(entry: 'other', first: 2, len: 8),
      ],
    ),
  ]) {
    test('others change the text around the last letter: ${before.length}', () {
      final note = NoteModel('note');
      void row(int rev, String text, List<StretchDto> names) => note.arrived((
        rev: BigInt.from(rev),
        problem: null,
        closed: false,
        row: _row(rev, text, names),
      ));
      row(1, before.replaceAll('一', ''), [
        StretchDto(entry: 'old', first: 0, len: before.runes.length - 1),
      ]);
      final caret = before.indexOf('一') + 1;
      note.typed(before, caret, caret);
      note.end();
      note.onDisk(note.draftParts);
      expect(note.next()!.part.text, '一');
      note.answered(
        AnswerDto(
          stateRev: BigInt.two,
          item: 'note',
          entry: 'entry',
          nr: 2,
          reason: '',
        ),
      );
      row(2, after, origins);
      expect(note.text, after);
      expect(note.selExtent, after.indexOf('一') + 1);
    });
  }

  test('an undo leaves what others wrote inside of my words', () {
    final note = NoteModel(null)..typed('abcd', 4, 4);
    note.end();
    note.onDisk(note.draftParts);
    expect(note.next()!.part.text, 'abcd');
    AnswerDto answer(int rev) => AnswerDto(
      stateRev: BigInt.from(rev),
      item: 'note',
      entry: 'entry $rev',
      nr: rev,
      reason: '',
    );
    void row(int rev, String text) => note.arrived((
      rev: BigInt.from(rev),
      problem: null,
      closed: false,
      row: _row(rev, text, [
        const StretchDto(entry: 'entry 1', first: 0, len: 2),
        const StretchDto(entry: 'other', first: 0, len: 2),
        const StretchDto(entry: 'entry 1', first: 2, len: 2),
        if (text.length > 6) const StretchDto(entry: 'more', first: 0, len: 1),
      ]),
    ));

    note.answered(answer(1));
    row(2, 'abXYcd');
    expect((note.text, note.selExtent), ('abXYcd', 6));
    note.undo();
    expect(note.text, 'XY');
    note.redo();
    expect(note.text, 'abXYcd');
    // An old frame changes nothing, and nobody's row is taken while words
    // of the person are on their way.
    row(3, 'abXYcdZ');
    expect(note.text, 'abXYcd');
    // The core refuses the first part. The two steps leave nothing, so no
    // words stand beside the note that are in it.
    note.onDisk(note.draftParts);
    expect(note.next(), isNotNull);
    note.answered(
      AnswerDto(
        stateRev: BigInt.zero,
        refusal: RefusalKindDto.baseChanged,
        reason: 'gone',
      ),
    );
    expect(note.kept, isEmpty);
    expect(note.text, 'abXYcdZ');
  });
}
