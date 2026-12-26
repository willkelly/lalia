/// One open note as a person writes in it (doc/design/notes.md, 4.2).
/// No I/O: the owner of a [NoteModel] saves [NoteModel.draft], sends what
/// [NoteModel.next] gives and reports rows and answers.
library;

import 'dart:convert';
import 'dart:math' show max, min;

import 'package:flutter/foundation.dart' show listEquals;

import 'frb/api.dart'
    show
        AnswerDto,
        ItemRowDto,
        NoteBodyDto,
        RefusalKindDto,
        RowStatusDto,
        StretchDto;
import 'frb_notes.dart' show originOf, scalars, withPart;
import 'notes.dart';
import 'protocol.dart' show newActionId, wellFormed;

/// The most characters of one entry that the app sends. A record holds
/// 256 KiB, so this fits in any script.
const partLimit = 50000;

/// A sentence or a line ends here, so others get it.
final _sentence = RegExp(r'([.!?…]\s|[。！？\n])$');
const _stretch = 200;

/// One finished or open stretch of typing: one entry of the note.
class NotePart {
  const NotePart(this.id, this.at, this.out, this.text, this.splice);

  factory NotePart.of(String id, String before, Splice splice) {
    final (:at, :out) = scalars(before, splice);
    return NotePart(id, at, out, splice.insert, splice);
  }

  /// The action ID. The same part is always sent with the same one.
  final String id;

  /// As the core counts, in Unicode scalar values.
  final int at;
  final int out;
  final String text;

  /// The same as the field counts. Null after a restart, because the text
  /// that it belongs to is not here.
  final Splice? splice;
}

/// What the app knows of the note's row after a frame.
typedef NoteFrame = ({
  /// The state number of the frame.
  BigInt rev,

  /// Absent if the window has no row, or cannot be shown now.
  ItemRowDto? row,

  /// Why the window cannot be shown now.
  String? problem,

  /// Writing makes no sense meanwhile: the chat is being prepared, or the
  /// person has no access.
  bool closed,
});

class NoteModel {
  /// A note of the list, or a new one that nobody else sees before its
  /// first sentence is finished.
  NoteModel(this.note)
    : _opening = note != null,
      draftId = 'draft ${newActionId()}';

  /// Words that were not saved when the app ended.
  NoteModel.restore(this.note, this.draftId, String draft) : _opening = true {
    var unsent = false;
    try {
      final json = jsonDecode(draft) as Map<String, Object?>;
      unsent = json['unsent'] == true;
      final base = json['base'] as int?;
      final entries = [...(json['entries']! as List<Object?>).cast<String>()];
      final words = [...(json['kept']! as List<Object?>).cast<String>()];
      final parts = [
        for (final p in json['parts']! as List<Object?>)
          if (p! case [
            final String id,
            final int at,
            final int out,
            final String text,
          ])
            NotePart(id, at, out, text, null)
          else
            throw const FormatException(),
      ];
      _base = base;
      _entries = entries;
      kept = words;
      _parts.addAll(parts);
    } on Object {
      // Nobody can send what it says. The person has it below the note, as it
      // is, and every other draft goes its way.
      kept = [draft];
    }
    nameless = note == null && _parts.isNotEmpty && !unsent;
    _follow();
  }

  /// The key of the note. A new one has none before its first answer.
  String? note;

  /// Names the row of the drafts table. Never the ID of an action.
  final String draftId;

  /// The newest row, also while the field does not follow it yet.
  ItemRowDto? row;
  String? _problem;
  bool _closed = false;
  var _rowRev = BigInt.from(-1);

  /// What the field holds, and how often it was changed by others than the
  /// person. The field is drawn again when that number moves.
  String text = '';
  int version = 0;
  int selBase = 0, selExtent = 0;

  /// The number of the row that the field follows, and the person's own
  /// entries since then. Together they are [_seen].
  int? _base;
  List<String> _entries = [];
  String _seen = '';

  /// Who the characters of [_seen] are, as the core names them.
  List<StretchDto> _names = const [];

  /// What the core has not answered yet, in the order it was typed. Each
  /// part changes the text that the one before left.
  final List<NotePart> _parts = [];

  /// The last of [_parts] still grows.
  bool _open = false;
  bool _composing = false;

  /// The text before the open part.
  String _before = '';
  bool _sent = false;

  /// The core did not answer or said "later": the next event sends again.
  String? _wait;

  /// The core may have this new note already, under a key that is not known
  /// here before the answer.
  bool nameless = false;

  /// The core said that the person may not write. Holds until the next frame
  /// in which the chat is open.
  bool _denied = false;

  /// The last answer to parts of an earlier run was that the person may not
  /// write.
  bool _barred = false;

  /// The field has no text yet: it waits for the first row, and that for the
  /// parts of an earlier run of the app.
  bool _opening;

  /// A row below this state number lacks something that the person wrote.
  var _need = BigInt.zero;

  /// Words of the person that the core could not put into the note.
  List<String> kept = [];

  /// Why the last part was not saved, for people.
  String? refusal;

  /// Each takes the text that the one after it left back to the one before.
  final List<Change> _undo = [], _redo = [];

  /// The parts whose exact content is on the disk.
  Set<NotePart> _onDisk = const {};

  /// The draft on the disk says that the core cannot have this new note.
  bool _unsentOnDisk = false;

  bool get deleted => row?.status == RowStatusDto.deleted;
  bool get unsaved => _parts.isNotEmpty || kept.isNotEmpty;
  bool get sending => _parts.isNotEmpty;

  /// The words of [draft], for the person.
  String get words => [
    for (final p in _parts) p.text,
    ...kept,
  ].where((w) => w != '').join('\n');

  /// Words of an earlier run that the person may not write now. The field
  /// has the note without them, and takes no letter.
  List<String> get waiting => _waits ? _left(_parts) : const [];
  bool get _waits =>
      _opening && !nameless && _parts.isNotEmpty && (_barred || _closed);

  /// Nobody here may write in the chat now.
  bool get closed => _closed;
  bool get canUndo => canType && _undo.isNotEmpty;
  bool get canRedo => canType && _redo.isNotEmpty;

  /// What an input method composes is finished before the field closes.
  bool get canType =>
      _composing ||
      !_opening &&
          !_denied &&
          !_closed &&
          !deleted &&
          (row == null || row!.body.note?.begun != null);

  /// One line for the person, or null if all is well.
  String? get line {
    if (_problem != null) return _problem;
    if (refusal != null) return refusal;
    if (_wait != null) return _wait;
    if (row?.body.note case final body? when !deleted) {
      if (body.begun == null) {
        return 'Part of a note. Its beginning has not arrived yet.';
      }
      if (body.newer) return 'This note has changes that need a newer Lalia.';
    } else if (note != null && row == null && _rowRev >= _need) {
      return 'This note is not on this device.';
    }
    return null;
  }

  // The person.

  /// The field holds [now], with the caret at [extent].
  void typed(String now, int base, int extent, {bool composing = false}) {
    if (!canType) return;
    _wait = null;
    final composed = _composing;
    final typed = diff(text, now, caret: extent);
    // The core cannot hold half a letter, which a faulty input method can
    // leave. The field shows at once what the note will hold.
    final edit = Splice(typed.at, typed.delete, wellFormed(typed.insert));
    if (edit.insert != typed.insert) version++;
    selBase = base;
    selExtent = extent;
    _composing = composing;
    if (!edit.isEmpty) {
      _redo.clear();
      _type(edit);
    }
    if (!composing && _open) {
      final words = _parts.last.text;
      if ((composed || edit.insert.isNotEmpty) && _sentence.hasMatch(words) ||
          words.runes.length >= _stretch) {
        end();
      }
    }
    _settle();
  }

  /// The stretch is finished: the keyboard went elsewhere, or the note is
  /// closed.
  void end() {
    _composing = false;
    if (!_open) return;
    _open = false;
    while (_parts.last.text.runes.length > partLimit) {
      _cut(_parts.length - 1, partLimit);
    }
  }

  void undo() => _back(_undo, _redo, inTurn);

  /// From the end of the text to its start, so its parts are the exact
  /// opposite of those of the undo, one by one.
  void redo() => _back(_redo, _undo, (step) => step.reversed);

  void _back(
    List<Change> from,
    List<Change> to,
    Iterable<Splice> Function(Change) order,
  ) {
    if (!canType || from.isEmpty) return;
    end();
    final step = from.removeLast();
    to.add(inverse(step, text));
    for (final splice in order(step)) {
      _part(splice);
      _open = true;
      end();
    }
    final last = inTurn(step).last;
    selBase = selExtent = last.at + last.insert.length;
    version++;
  }

  /// Words that could not be put into the note go in at the caret.
  void putBack(int index) {
    if (!canType) return;
    end();
    final words = kept.removeAt(index);
    _redo.clear();
    _type(Splice(selExtent, 0, words));
    end();
    selBase = selExtent = selExtent + words.length;
    refusal = null;
    version++;
  }

  void discard(int index) {
    kept.removeAt(index);
    refusal = null;
  }

  void _type(Splice edit) {
    final open = _open ? _joined(_parts.last.splice!, edit) : null;
    if (open == null) {
      end();
      final before = text;
      _part(edit);
      _before = before;
      _open = true;
      _undo.add(inverse([edit], before));
      if (_undo.length > 50) _undo.removeAt(0);
      return;
    }
    text = edit.apply(text);
    final id = _parts.removeLast().id;
    _undo.removeLast();
    final joined = _trimmed(open, _before);
    if (joined.isEmpty) {
      _open = false;
    } else {
      _parts.add(NotePart.of(id, _before, joined));
      _undo.add(inverse([joined], _before));
    }
  }

  void _part(Splice splice) {
    _parts.add(NotePart.of(newActionId(), text, splice));
    text = splice.apply(text);
  }

  // The core.

  void arrived(NoteFrame frame) {
    if (frame.rev < _rowRev) return;
    reach(closed: frame.closed);
    _problem = frame.problem;
    // What the field shows stays while the window cannot be read.
    if (_problem != null) return;
    _rowRev = frame.rev;
    row = frame.row;
    _settle();
  }

  /// Something was saved, or the access to the chat has changed. What waits
  /// may go again.
  void reach({required bool closed}) {
    _wait = null;
    if (!closed) _denied = false;
    _closed = closed;
  }

  /// Others have changed the note since the text in the field. That ends the
  /// stretch, and once all parts have their answer the field follows.
  void _settle() {
    final now = row?.body.note?.text ?? _seen;
    final newer = _rowRev >= _need && (deleted || now != _seen);
    if (newer && !_sent && !_composing) end();
    if (newer &&
        now != _seen &&
        _closed &&
        !_sent &&
        !_opening &&
        _parts.isNotEmpty) {
      _setAside();
    }
    _follow();
  }

  /// The words of the person cannot go into the note now, and others have
  /// changed it. From here on it is as after a restart: the field shows the
  /// newest text, and [waiting] has the words.
  void _setAside() {
    final back = <Splice>[];
    var now = _seen;
    for (final part in _parts) {
      back.addAll(inverse([part.splice!], now));
      now = part.splice!.apply(now);
    }
    _undo.clear();
    _redo.clear();
    _takeBack(back);
    _parts.setAll(0, [
      for (final p in _parts) NotePart(p.id, p.at, p.out, p.text, null),
    ]);
    _opening = true;
  }

  /// The field holds [_seen] again, without what the parts did to it.
  void _takeBack(List<Splice> back) {
    final now = same(text.length);
    final (seen, from) = splicedAll(text, now, back.reversed.toList())!;
    assert(seen == _seen);
    _become(seen, changeOf(text.length, seen, from));
  }

  /// The part to send now, or null. The caller sends it at once and reports
  /// with [answered]. What the core may have already is asked about also in a
  /// closed chat, because the other notes wait for that answer.
  ({NotePart part, String? note, int? base, List<String> entries})? next() {
    if (_sent || _wait != null || _denied || _closed && !nameless) return null;
    if (_unsentOnDisk) return null;
    if (_parts.isEmpty || _open && _parts.length == 1) return null;
    final part = _parts.first;
    if (!_onDisk.contains(part)) return null;
    _sent = true;
    nameless = note == null;
    return (part: part, note: note, base: _base, entries: [..._entries]);
  }

  /// The answer to the part of the last [next], or null if there was none.
  void answered(AnswerDto? answer) {
    assert(_sent);
    _sent = false;
    if (answer == null) {
      _wait = 'Not saved yet';
      return;
    }
    if (answer.refusal != RefusalKindDto.later) {
      nameless = false;
      _barred = _opening && answer.refusal == RefusalKindDto.noAccess;
    }
    switch (answer.refusal) {
      case null:
        final part = _parts.removeAt(0);
        refusal = null;
        if (note == null) {
          note = answer.item;
          _base = answer.nr!.toInt();
        } else {
          _entries.add(answer.entry!);
        }
        if (part.splice case final splice?) {
          _seen = splice.apply(_seen);
          _names = withPart(
            _names,
            answer.entry!,
            at: part.at,
            out: part.out,
            text: part.text,
          );
        }
        _need = answer.stateRev;
      case RefusalKindDto.later:
        _wait = answer.reason;
      case RefusalKindDto.noAccess:
        _denied = true;
        refusal = answer.reason;
      case RefusalKindDto.tooLarge when _cut(0, null):
        break;
      default:
        refusal = answer.reason;
        _keep();
    }
    _settle();
  }

  /// Part [index] becomes two, the first with [most] characters. False if it
  /// is a single character.
  bool _cut(int index, int? most) {
    final part = _parts[index];
    final runes = part.text.runes.toList();
    final splice = part.splice;
    final NotePart a, b;
    if (runes.length > 1) {
      final n = most ?? runes.length ~/ 2;
      final head = String.fromCharCodes(runes, 0, n);
      final tail = String.fromCharCodes(runes, n);
      a = NotePart(
        newActionId(),
        part.at,
        part.out,
        head,
        splice == null ? null : Splice(splice.at, splice.delete, head),
      );
      b = NotePart(
        newActionId(),
        part.at + n,
        0,
        tail,
        splice == null ? null : Splice(splice.at + head.length, 0, tail),
      );
    } else if (part.out > 1) {
      final n = part.out ~/ 2;
      // Only the first part is cut for its size, and that changes [_seen].
      final units = splice == null
          ? 0
          : String.fromCharCodes(
              _seen.substring(splice.at, splice.end).runes.take(n),
            ).length;
      a = NotePart(
        newActionId(),
        part.at,
        n,
        '',
        splice == null ? null : Splice(splice.at, units, ''),
      );
      b = NotePart(
        newActionId(),
        part.at,
        part.out - n,
        part.text,
        splice == null
            ? null
            : Splice(splice.at, splice.delete - units, splice.insert),
      );
    } else {
      return false;
    }
    _parts.replaceRange(index, index + 1, [a, b]);
    return true;
  }

  /// The text that the parts change is gone. Their words stay beside the
  /// note, and the field follows it again.
  void _keep() {
    final back = <Splice>[];
    if (_opening) {
      kept.addAll(_left(_parts));
    } else {
      // A step and the one that took it back leave nothing: what a redo has
      // put back is in the note anyway.
      final steps = <Splice>[];
      var now = _seen;
      for (final part in _parts) {
        final splice = part.splice!;
        if (back.isNotEmpty && back.last == splice) {
          back.removeLast();
          steps.removeLast();
        } else {
          back.addAll(inverse([splice], now));
          steps.add(splice);
        }
        now = splice.apply(now);
      }
      final (_, from) = splicedAll(_seen, same(_seen.length), steps)!;
      for (final splice in changeOf(_seen.length, now, from)) {
        if (splice.insert.isNotEmpty) kept.add(splice.insert);
      }
    }
    _parts.clear();
    _open = _composing = false;
    _undo.clear();
    _redo.clear();
    _takeBack(back);
  }

  /// At rest the field holds the newest row, and never an older one than
  /// what the person wrote.
  void _follow() {
    if (_waits) return _look();
    if (_parts.isNotEmpty || _composing) return;
    if (note == null) _opening = false;
    if (_rowRev < _need) return;
    final body = row?.body.note;
    if (body == null) return;
    _base = row!.changed.toInt();
    _entries = [];
    _opening = false;
    _read(body);
  }

  /// Shows the newest text beside [waiting]. Those parts keep the row that
  /// they were written for.
  void _look() {
    if (row?.body.note case final body?) _read(body);
  }

  void _read(NoteBodyDto body) {
    assert(text == _seen);
    final names = _names;
    _seen = body.text;
    _names = body.origins;
    if (text == body.text && listEquals(names, _names)) return;
    final from = originOf(text, names, body.text, _names);
    _become(body.text, changeOf(text.length, body.text, from));
  }

  /// The field holds [next] now, which others made by [change]. The caret
  /// stays after the letter that it followed, and the steps go on to mean the
  /// same words.
  void _become(String next, Change change) {
    final (base, extent) = selectionAfter(change, selBase, selExtent);
    selBase = base;
    selExtent = extent;
    _carry(_undo, change);
    _carry(_redo, change);
    text = next;
    version++;
  }

  /// The steps of [stack] after others have made [change] to the text: they
  /// take back the same words of the person, and none of the others.
  void _carry(List<Change> stack, Change change) {
    for (var i = stack.length - 1; i >= 0 && change.isNotEmpty; i--) {
      final (step, rest) = carried(stack[i], change);
      stack[i] = step;
      change = rest;
    }
    stack.removeWhere((step) => step.isEmpty);
  }

  // The disk.

  /// Everything that would be lost with the app, or null.
  String? get draft => unsaved
      ? jsonEncode({
          'base': _base,
          'entries': _entries,
          'parts': [
            for (final p in _parts) [p.id, p.at, p.out, p.text],
          ],
          'kept': kept,
          if (unsent) 'unsent': true,
        })
      : null;

  /// A new note that was not finished before the chat was closed to the
  /// person. The next run must not ask the core about it: that would write it.
  bool get unsent => note == null && _closed && !nameless;

  /// The parts that the draft of now holds, for [onDisk] once it is saved.
  Set<NotePart> get draftParts => {..._parts};

  /// A draft with these parts is saved, and with [unsent] as it was then. A
  /// part that has grown since is another object, so it waits for the next
  /// save.
  void onDisk(Set<NotePart> parts, {bool unsent = false}) {
    _onDisk = parts;
    _unsentOnDisk = unsent;
  }
}

/// [first] and then [second] as one change of the text before both, if they
/// touch.
Splice? _joined(Splice first, Splice second) {
  final end = first.at + first.insert.length;
  if (second.at > end || second.end < first.at) return null;
  final left = max(0, first.at - second.at);
  final right = max(0, second.end - end);
  return Splice(
    first.at - left,
    first.delete + left + right,
    first.insert.substring(0, max(0, second.at - first.at)) +
        second.insert +
        first.insert.substring(min(end, second.end) - first.at),
  );
}

/// [splice] of [before] without the letters that it takes out and puts back.
Splice _trimmed(Splice splice, String before) {
  final d = diff(before.substring(splice.at, splice.end), splice.insert);
  return Splice(splice.at + d.at, d.delete, d.insert);
}

/// The words that [parts] leave, one after another, in a text that is not
/// here. What a later part takes out again is not among them.
List<String> _left(List<NotePart> parts) {
  // Null is a character of that text.
  final now = <int?>[];
  for (final p in parts) {
    while (now.length < p.at + p.out) {
      now.add(null);
    }
    now.replaceRange(p.at, p.at + p.out, p.text.runes);
  }
  final out = <String>[];
  for (var i = 0; i < now.length; i++) {
    final from = i;
    while (i < now.length && now[i] != null) {
      i++;
    }
    if (i > from) {
      out.add(String.fromCharCodes(now.getRange(from, i).nonNulls));
    }
  }
  return out;
}
