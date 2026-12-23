import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';

import 'package:crypto/crypto.dart';
import 'package:flutter/foundation.dart' show listEquals, mapEquals;

import '../core/core.dart' show DiskIoFailure, DraftStore, SavedDraft;
import '../core/links.dart';
import '../core/notes.dart';
import '../core/protocol.dart';
import 'model.dart';
import 'notes_sync.dart';

part 'draft_codec.dart';
part 'network_drafts.dart';
part 'node_drafts.dart';
part 'peer_drafts.dart';

typedef DraftProfile = HistoryIdentity;

/// One private checkpoint per history. Replace completes durably or throws.
abstract interface class DraftFile {
  (String, int) open(DraftProfile profile);
  Uint8List? read();
  void replace(Uint8List? contents);
  String setAside();
  void close();
}

// Only checkpoint fields cross the isolate boundary. In particular do not
// copy the core snapshot, undo stack or widget state on each keystroke.
class DraftCheckpoint {
  const DraftCheckpoint({
    this.notes = const [],
    this.chats = const [],
    this.edits = const {},
  });
  final List<Map<String, Object?>> notes;
  final List<Map<String, Object?>> chats;
  final Map<EditKey, EditDraft> edits;
}

class DraftBook {
  DraftBook._(
    this._notes, [
    this._chats = const {},
    this._damaged = const {},
    this._protected = const {},
    this._edits = const {},
  ]);
  final Set<_Target> _damaged;
  final Set<_Target> _protected;
  final Map<String, _Draft> _notes;
  final Map<String, _ChatDrafts> _chats;
  final Map<EditKey, EditDraft> _edits;
}

/// One operation at a time. The synchronous implementation also runs
/// directly in deterministic tests; desktop windows use a worker isolate.
abstract interface class DraftWriter {
  FutureOr<DraftBook> open(DraftProfile profile);
  FutureOr<void> replace(DraftCheckpoint notes);
  FutureOr<String> setAside();
  FutureOr<void> close();
}

enum DraftFailure implements Exception {
  locked(
    'Another window has the note drafts open. Close it and reopen this window.',
  ),
  stale('The note drafts changed on disk. Reopen this window.'),
  full('No room for note drafts. Free disk space.'),
  io(DiskIoFailure.message),
  permissions('Check permissions on the private note drafts folder.'),
  storage('Could not access note drafts. Check the disk.'),
  identity('Cannot identify the note history. Check the profile.'),
  foreign('The saved drafts belong to another pairing.'),
  corrupt('The saved drafts are damaged or unreadable.'),
  invalid('Could not verify the new draft. The previous checkpoint was kept.'),
  unexpected('An unexpected error stopped note draft recovery.');

  const DraftFailure(this.message);
  final String message;
  String get chatMessage => switch (this) {
    foreign => 'The saved drafts belong to another network or profile.',
    identity => 'Cannot identify this network history. Check the profile.',
    _ => message.replaceAll('note draft', 'chat draft'),
  };
  bool get canSetAside => this == corrupt || this == foreign;
}

class DraftStorage implements DraftWriter {
  DraftStorage(this.file);

  final DraftFile file;
  _Fields? _history;
  _Fields _extra = {};

  @override
  DraftBook open(DraftProfile core) {
    if (core.networkId != null) throw DraftFailure.identity;
    final (path, changed) = file.open(core);
    _history = {
      'path': path,
      'changed': changed,
      'simulated': core.simulated,
      'local': core.localEndpoint,
      'remote': core.remoteEndpoint,
    };
    final contents = file.read();
    if (contents == null) return DraftBook._({});
    try {
      final book = _decode(contents);
      if (book.history['simulated'] != core.simulated ||
          book.history['local'] != core.localEndpoint ||
          book.history['remote'] != core.remoteEndpoint) {
        throw DraftFailure.foreign;
      }
      // Moving a profile, chmod or restoring a backup changes the path
      // or lock stamp. The text is still private to the same audience,
      // but its base cannot be trusted. Convert *all* entries now, even
      // those for missing documents, before rebinding a later save.
      final moved =
          path != book.history['path'] || changed != book.history['changed'];
      _extra = book.extra;
      return DraftBook._(
        moved
            ? book.notes.map((k, v) => MapEntry(k, v.displaced()))
            : book.notes,
      );
    } on FormatException {
      throw DraftFailure.corrupt;
    }
  }

  @override
  String setAside() {
    final path = file.setAside();
    _extra = {};
    return path;
  }

  @override
  void replace(DraftCheckpoint checkpoint) {
    // Even an empty checkpoint can delete a previous archive.
    final history = _history;
    if (history == null || checkpoint.chats.isNotEmpty) {
      throw DraftFailure.identity;
    }
    final notes = checkpoint.notes;
    Uint8List? contents;
    if (notes.isNotEmpty || _extra.isNotEmpty) {
      try {
        contents = _encode(history, _extra, notes);
        final check = _decode(contents);
        if (!listEquals(
          contents,
          _encode(check.history, check.extra, _entries(check.notes)),
        )) {
          throw const FormatException();
        }
      } on Object {
        throw DraftFailure.invalid;
      }
    }
    file.replace(contents);
  }

  @override
  void close() => file.close();
}

List<_Fields> _entries(
  Map<String, _Draft> notes, [
  Set<InFlight> guard = const {},
]) => [
  for (final draft in notes.values)
    // An explicit edit can proceed on the shared text during a dispute.
    // Across a restart, keep only a copy, never an automatic retry.
    if (draft.note.facts?.disputed == true && !draft.note.localCopy)
      draft.displaced().encode()
    else
      draft.encode(guarded: guard.contains(draft.note.sent)),
];

class NoteDrafts extends SessionDrafts {
  NoteDrafts(DraftFile file) : this.using(DraftStorage(file));
  NoteDrafts.using(super.writer);

  @override
  bool get network => false;
}

/// Only text still at risk belongs here. Closed notes and notes temporarily
/// absent from the directory must survive a save of another note.
abstract class SessionDrafts {
  SessionDrafts(this.writer);
  final DraftWriter writer;
  bool get network;
  int _generation = 0;
  int get generation => _generation;
  FutureOr<void> close() => writer.close();

  final _saved = <String, _Draft>{};
  final _pending = <String>{};
  DraftProfile? _opened;
  final _damaged = <_Target>{};
  Set<_Target> _protected = const {};
  bool get damaged => _damaged.isNotEmpty;
  bool get newer => _protected.isNotEmpty;
  bool protected(String chat, String document) =>
      _protected.contains((chat, document));
  bool _hasDraft(_Target target) =>
      _saved.containsKey(noteLink(target.$1, target.$2));
  Iterable<(String, String)> get unsaved => _protected.where(_hasDraft);

  Iterable<NotesSync> get pending => _pending.map((key) => _saved[key]!.note);

  void _install(DraftBook book) {
    _damaged.addAll(book._damaged);
    _protected = book._protected;
    _saved.addAll(book._notes);
    _edits = book._edits;
    _pending.addAll(_saved.keys);
  }

  FutureOr<void> open(Snapshot core) {
    if (_opened != null) throw DraftFailure.identity;
    final profile = _opened = core.identity;
    // A pairing's checkpoint never belongs to a network in the same path.
    if (network && profile.networkId == null) throw DraftFailure.identity;
    if (network || profile.networkId == null) {
      final result = writer.open(profile);
      if (result is Future<DraftBook>) return result.then(_install);
      _install(result);
    }
  }

  UiState restore(
    UiState state,
    List<Effect> effects,
    String Function() token,
  ) {
    if (state.coreStopped != null || state.noteProfileChanged) return state;
    final core = state.core;
    if (_opened != core.identity) throw DraftFailure.identity;
    if (core.notesPaused) return state;
    // Only a newly installed editor takes ownership. A partial snapshot
    // is enough to open a private editor, never to release a submission.
    for (final key in _pending.toList()) {
      final fresh = state.docAt(key);
      if (state.notes.containsKey(key)) continue;
      final saved = _saved[key]!;
      if (fresh == null) {
        if (saved.note.chat == safeChannel.id) continue;
        // No listed network note means no grant. Keep a copy to read
        // or discard, not a submission to release on a later listing.
        final local = network ? saved.displaced().local() : saved.local();
        if (network) {
          local.note.wasEditable = false;
          _generation++;
        }
        state = state.copy()..notes[key] = local.note;
        _saved[key] = local;
        _pending.remove(key);
        continue;
      }
      final restore = saved.restore(fresh);
      final next = step(state, restore, token: token);
      if (!next.state.notes.containsKey(key)) continue;
      _pending.remove(key);
      _generation++;
      state = next.state;
      effects.addAll(next.effects);
    }
    return state;
  }

  void discardPending(NotesSync note) {
    final key = noteLink(note.chat, note.id);
    if (_saved[key]?.note != note || !_pending.contains(key)) return;
    _saved.remove(key);
    _pending.remove(key);
    _generation++;
  }

  List<_Fields> get _chatDrafts => const [];
  Map<EditKey, EditDraft> _edits = const {};

  /// While a peer is outrunning the writer, the checkpoint can prove
  /// acceptance by token but not non-acceptance from an older frontier.
  /// Withhold the retry proof even for readers predating the queue.
  FutureOr<void> write({Set<InFlight> guard = const {}}) {
    if (_opened == null || network != (_opened!.networkId != null)) {
      throw DraftFailure.identity;
    }
    final replacing = _damaged.where(_hasDraft).toList();
    final result = writer.replace(
      DraftCheckpoint(
        notes: _entries(_saved, guard),
        chats: _chatDrafts,
        edits: _edits,
      ),
    );
    if (result is Future<void>) {
      return result.then((_) => _damaged.removeAll(replacing));
    }
    _damaged.removeAll(replacing);
  }

  void capture(UiState state) {
    if (!network &&
        (_opened?.networkId != null || state.core.networkId != null)) {
      return;
    }
    // The model can drop a closed unavailable editor once its last
    // unsent copy has been discarded. Do not resurrect that copy.
    final before = _saved.length;
    _saved.removeWhere(
      (key, _) => !_pending.contains(key) && !state.notes.containsKey(key),
    );
    if (_saved.length != before) _generation++;
    for (final MapEntry(:key, value: note) in state.notes.entries) {
      if (_pending.contains(key)) throw DraftFailure.stale;
      if (!note.atRisk) {
        if (_saved.remove(key) != null) _generation++;
        continue;
      }
      if (_opened == null) throw DraftFailure.identity;
      final saved = _saved[key];
      final old = saved?.note;
      final facts = note.facts;
      if (facts == null) throw DraftFailure.invalid;
      if (saved != null &&
          old != null &&
          note.localCopy == old.localCopy &&
          note.displaced == old.displaced &&
          note.kept == old.kept &&
          note.sent == old.sent &&
          note.problem == old.problem &&
          note.revision == old.revision &&
          note.text == old.text &&
          facts.revision == saved.seen &&
          facts.text == saved.committed &&
          facts.lastEdit == saved.last) {
        continue;
      }
      _saved[key] = _Draft(
        note,
        facts.revision,
        facts.text,
        facts.lastEdit,
        saved?.extra ?? {},
        proof: note.displaced == null ? null : saved?.proof,
      );
      _generation++;
    }
  }
}

// A displaced entry is always a kept copy on disk, even to readers that
// do not understand this optional proof. Nothing can retry it.
typedef _Displaced = ({String token, String digest, int after});

// Bind the proof to the last kept copy without hiding a second copy of
// the text in metadata an older reader would retain even after discard.
String _digest(String text) => sha256.convert(utf8.encode(text)).toString();

/// Never infer a sole writer from a lock acquired *after* a gap. A
/// submission changes its base text, so committing it advances the
/// revision even if another edit later undoes it. Only the same committed
/// frontier or the same non-null preceding token rules that out.
class _Draft {
  _Draft(
    this.note,
    this.seen,
    this.committed,
    this.last,
    this.extra, {
    this.proof,
  });

  final NotesSync note;
  final int seen;
  final String committed;
  final String? last;
  final _Fields extra;
  final _Displaced? proof;

  // No new-format capability is needed: the existence of a private
  // draft proves past typing. The cached frontier is not a live grant.
  _Draft local() {
    final separate = note.sent == null && note.text == note.base;
    final n = note.copy()
      ..unavailable = true
      ..revoked = separate || note.problem?.kind == 'permission'
      ..lostReply = note.sent != null
      ..facts = Doc(
        chat: note.chat,
        id: note.id,
        title: note.id,
        text: committed,
        revision: seen,
        saved: !separate,
        pending: false,
        shared: 0,
        retained: 0,
        editable: false,
        editors: const [],
        lastEdit: last,
        from: seen,
      );
    if (separate) {
      // Kept-only entries have no base at all. Resume the latest copy
      // as such; earlier independent copies remain accessible below it.
      final text = n.kept.last;
      n
        ..kept = n.kept.sublist(0, n.kept.length - 1)
        ..localCopy = true
        ..text = text
        ..field = text
        ..ours = (Origin(text.length)..fillRange(0, text.length, -1))
        ..shown = same(text.length)
        ..selBase = text.length
        ..selExtent = text.length;
      if (proof case final p?) n.displaced = (token: p.token, after: p.after);
    }
    return _Draft(n, seen, committed, last, extra, proof: proof);
  }

  _Draft displaced() {
    final sent = note.sent;
    if (sent == null ||
        sent.text != note.text ||
        note.kept.contains(note.text)) {
      return apart(proof: proof);
    }
    // The audience matches, but the branch is uncertain. Retain only
    // enough evidence to recognize an exact, already committed copy.
    final heard =
        last == sent.token && committed == sent.text && seen > sent.base;
    return apart(
      proof: (
        token: sent.token,
        digest: _digest(sent.text),
        after: heard ? seen - 1 : seen,
      ),
    );
  }

  _Draft apart({_Displaced? proof}) => _Draft(
    NotesSync(chat: note.chat, id: note.id)
      ..wasEditable = true
      ..kept = {
        ...note.kept,
        if (note.sent != null || note.text != note.base) note.text,
      }.toList(),
    0,
    '',
    null,
    extra,
    proof: proof,
  );

  RestoreNote restore(Doc fresh) {
    if (proof case final p?
        when fresh.saved &&
            fresh.revision > p.after &&
            fresh.lastEdit == p.token &&
            fresh.text == note.kept.last) {
      final verified = note.copy()
        ..kept = note.kept.sublist(0, note.kept.length - 1);
      return RestoreNote(verified, singleWriter: false);
    }
    final continued = continuesNote(fresh, seen, committed, last);
    if (!fresh.saved || note.sent == null && !continued) {
      // A rollback or replacement cannot supply this draft's base.
      // Without an outstanding submission there is no afterLost check:
      // require positive continuity before allowing an automatic send.
      return RestoreNote(apart().note, singleWriter: false);
    }
    return RestoreNote(
      note,
      singleWriter: continued,
      observed: (revision: seen, text: committed),
    );
  }

  _Fields encode({bool guarded = false}) => {
    ...extra,
    'chat': note.chat,
    'id': note.id,
    // A detached field is kept-only even to older readers. No base,
    // token or retry proof may turn it into a publishable draft.
    'kept': note.localCopy ? [...note.kept, note.text] : note.kept,
    if (proof case final p?) ...{
      'displaced_token': p.token,
      'displaced_digest': p.digest,
      'displaced_after': p.after,
    },
    if (!note.localCopy && (note.sent != null || note.text != note.base)) ...{
      'seen': seen,
      'committed': committed,
      'last_edit': last,
      'revision': note.revision,
      'base': note.base,
      'draft': note.text,
      'ours': note.ours,
      'anchor': note.selBase,
      'head': note.selExtent,
      if (note.problem case final problem?) ...{
        'refusal': problem.kind,
        'reason': problem.reason,
      },
      if (note.sent case final sent?) ...{
        'seq': sent.seq,
        'sent': sent.text,
        'token': sent.token,
        'known': sent.known && !guarded,
        'from': sent.from,
        'since': note.since,
      },
    },
  };
}

final _token = RegExp(r'^[A-Za-z0-9_-]{1,128}$');

String _text(Object? value) => value is String && wellFormed(value) == value
    ? value
    : throw const FormatException();

bool _offset(String text, int i) =>
    i >= 0 && i <= text.length && !splits(text, i);

Origin _origin(Object? value, String before, String text) {
  if (value is! List<Object?> || value.length != text.length) {
    throw const FormatException();
  }
  final result = Origin(text.length);
  var previous = -1;
  for (var i = 0; i < text.length; i++) {
    final at = value[i];
    if (at is! int ||
        at != -1 &&
            (at <= previous ||
                at >= before.length ||
                before.codeUnitAt(at) != text.codeUnitAt(i)) ||
        splits(text, i) && at != (result[i - 1] < 0 ? -1 : result[i - 1] + 1)) {
      throw const FormatException();
    }
    result[i] = at;
    if (at >= 0) previous = at;
  }
  return result;
}
