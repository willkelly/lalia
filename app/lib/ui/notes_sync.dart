/// One shared note being edited, as a pure state machine.
///
/// [notesStep] takes a state and an event and returns the next state
/// plus the edit to send to the core, if any (doc/contract.md, Shared
/// notes; W04 and P05 in the interaction reference).  What the person
/// types is shown at once and sent as one edit at a time.
///
/// [NotesSync.facts] tracks the listed document independently of
/// the draft and its original [NotesSync.base]. Only a matching reply
/// resolves [NotesSync.sent]. Rebase subsequent typing on the merged
/// result, or keep a separate, unsent copy ([NotesSync.kept]).
library;

import 'dart:convert' show utf8;

import '../core/notes.dart';
import '../core/protocol.dart' show Doc, Selection, wellFormed;

/// The most UTF-8 the core takes as a draft, unless the draft shortens
/// a text that has merged into a longer one.
const maxDraft = 16 * 1024;

/// How many of the person's changes can be undone.
const maxUndo = 50;

/// An edit the core has not answered yet.
class InFlight {
  const InFlight(
    this.seq,
    this.text,
    this.token,
    this.from, {
    required this.base,
    required this.known,
  });

  /// The `seq` its answer will echo.
  final int seq;
  final int base;

  /// The text that was sent, and where it comes from in the text it
  /// was a change to.
  final String text;
  final Origin from;

  /// The `edit_token` it was sent with, which the core reports as the
  /// document's `last_edit` once it has taken the edit.
  final String token;

  /// Whether the core was known, when this was sent, to say which edit
  /// it took last ([NotesSync.tokens]).
  final bool known;
}

/// What is to be done about an edit whose answer never came, the core
/// having been lost and found again.
enum Lost {
  /// The core took it: its text is the note's.
  taken,

  /// The core did not take it: the same edit is sent again, with the
  /// same token, revision and text.
  again,

  /// Nothing says whether the core took it.  It is not sent again,
  /// which might put its text in twice: keep a separate copy to
  /// copy from or discard.
  unknown,
}

/// For the same document and history, a different token rules out
/// success only with one writer and support at both ends of the gap.
/// A retry uses [sent] verbatim, never the possibly newer draft.
Lost afterLost(InFlight sent, Doc fresh, {required bool singleWriter}) =>
    fresh.lastEdit == sent.token
    ? Lost.taken
    : singleWriter && sent.known && fresh.supportsEditTokens
    ? Lost.again
    : Lost.unknown;

/// The core's refusal of an edit whose text is still in the editor.
class Refusal {
  const Refusal(this.kind, this.reason);

  /// The answer's `error_kind`, or the empty string.
  final String kind;
  final String reason;
}

/// A change the person made, as what undoes it: the text it was made
/// to, where the text it made comes from in that, and where the text
/// comes from in the text it made that the person's next change was
/// made to, or for their latest change the editor's text as it is.
/// Changes are undone latest first, so undoing one is a change to the
/// editor's text as it is, whatever anybody else has done to it since.
class Change {
  const Change(
    this.before,
    this.made,
    this.now, {
    this.kind = 0,
    this.at = 0,
    this.fresh = true,
    this.sent,
    this.since,
  });
  final String before;
  final Origin made;
  final Origin now;

  /// Where [before] came from in the text of the edit [sent] that was
  /// in flight, if one was.  While that is still the edit in flight,
  /// text that taking the change back puts in again is the text it
  /// was, not new text like it: what somebody else did to it meanwhile
  /// is done to it.
  final int? sent;
  final Origin? since;

  /// 1 for text put in, which ends at [at], and 2 for text taken out,
  /// which began there: more of the same next to it is the same change
  /// while [fresh], which is until the text changes some other way.
  final int kind;
  final int at;
  final bool fresh;
}

enum NoteStatus { saving, waiting, saved, readOnly, notice }

class NotesSync {
  NotesSync({required this.chat, required this.id});

  /// The document is `(chat, id)`; the chat is also its audience.
  final String chat;
  final String id;

  /// Whether the document is on screen.  Nothing else depends on it:
  /// the text and its status are kept, and kept current, while closed.
  bool open = false;

  /// The core's latest word on the document, or null before any.  Its
  /// text can be ahead of [base] while an edit is in flight; [ahead] is
  /// then where it comes from in [base], when the core has said.
  Doc? facts;
  Origin? ahead;

  /// The last text of the core's that was merged into the editor, and
  /// its revision: what the next edit is a change to.
  String base = '';
  int revision = 0;

  /// The editor, and where its text comes from in [base].  The text is
  /// always well formed UTF-16.
  String text = '';
  Origin ours = same(0);
  int selBase = 0;
  int selExtent = 0;

  /// Counts the times [text] became something the field on screen did
  /// not make it.  The field is drawn with the text of one of them and
  /// says which with all that is typed into it.
  int version = 0;

  /// The version the field was last drawn with, what it has held since
  /// it was last drawn or typed into, and where [text] comes from in
  /// that; null when nothing says.
  int drawn = 0;
  String field = '';
  Origin? shown = same(0);

  /// At most one edit is in flight; typing meanwhile waits in [text],
  /// and [since] is where that comes from in the text sent.
  InFlight? sent;
  Origin? since;

  /// Whether the core is known to say which edit it took last: it has
  /// said that it does, or has named one.
  bool tokens = false;

  /// Why the text in the editor was refused.  It is not offered again
  /// until the person changes it or asks.
  Refusal? problem;

  /// Whether permission was refused or the cached base invalidated.
  /// Only a fresh document can allow sharing again.
  bool revoked = false;

  /// Permission to keep typing on a missing copy is historical. It
  /// confers no permission to change a listed read-only document.
  bool wasEditable = false;

  /// While absent or provisional, edit the separate copy in place. It
  /// has no usable base, even if the committed note has identical text.
  bool localCopy = false;

  /// A checkpoint's sequence number belongs to a previous connection.
  /// Resolve it by token on the first listing, never by a live receipt.
  bool lostReply = false;

  /// Evidence that a displaced copy, if unchanged, is already committed.
  ({String token, int after})? displaced;

  /// Texts of the person's that held typing the core never took and
  /// that could not be made a change to the note without guessing:
  /// each whole, as it was.  They are never sent.  The person can copy
  /// from them, and gives them up with [Discard].
  List<String> kept = const [];
  bool get conflict => kept.isNotEmpty;

  /// Until redraw, the field can still be editing the last copy. Only
  /// a key from this exact version and text may replace it.
  (int?, String)? _pendingCopy;

  /// Whether the core has stopped, so that nothing more is sent.
  bool stopped = false;

  /// The editor can keep a local draft while sharing is paused.
  bool paused = false;

  /// The latest snapshot omitted this note. Neither edits nor presence
  /// may be sent on the strength of the old permission.
  bool unavailable = false;

  /// A missing or recovered draft. Only the core can report peer delivery.
  bool _localDraft = false;

  String? get sharingNotice {
    if (unavailable && canType) {
      if (localCopy || revoked) return 'New typing stays in a separate copy.';
      return 'New typing may be shared automatically when the note returns.';
    }
    if (_localDraft &&
        !unavailable &&
        !localCopy &&
        sent == null &&
        text == base &&
        facts?.saved == true) {
      return 'Local draft saved for sharing.';
    }
    return null;
  }

  /// The person's changes that can be undone, the latest last, and the
  /// ones undone that can be made again.
  List<Change> undo = const [];
  List<Change> redo = const [];

  String get title => facts?.title ?? '';
  List<String> get editors => facts?.editors ?? const [];

  bool get canType =>
      unavailable ? wasEditable : !revoked && facts?.editable == true;
  bool get editable => !unavailable && !localCopy && canType && facts!.saved;

  /// Changes not even offered to the core yet, or returned by a refusal.
  /// An outstanding submission may already have been accepted.
  bool get unsentDraft => localCopy || text != (sent?.text ?? base);
  bool get atRisk => sent != null || unsentDraft || conflict;

  /// Whether the core would refuse the editor's text for its size.
  bool get tooLong {
    final size = utf8.encode(text).length;
    return (localCopy || text != base) &&
        size > maxDraft &&
        size >= utf8.encode(facts?.text ?? base).length;
  }

  /// Whether there is text the core does not have and is not being
  /// offered, which [SendAgain] would offer.
  bool get stuck =>
      sent == null &&
      text != base &&
      editable &&
      !stopped &&
      !paused &&
      !tooLong &&
      problem != null;

  /// The status line, derived from the facts every time and never from
  /// anything this machine remembers of its own edits.
  String get label => status.$2;

  (NoteStatus, String) get status {
    final facts = this.facts;
    if (facts == null) return (NoteStatus.notice, 'Opening…');
    if (unavailable) {
      return (
        NoteStatus.notice,
        [
          if (tooLong) 'Too long to share (16 KiB UTF-8)',
          if (unsentDraft) canType ? 'Not shared' : 'Local copy',
          'Note unavailable',
          canType ? 'Editing locally' : 'Read only',
          if (localCopy) 'Separate copy',
        ].join(' · '),
      );
    }
    if (stopped && (sent != null || text != base)) {
      return (NoteStatus.notice, 'Not saved: Lalia\'s core has stopped');
    }
    if (paused && (sent != null || text != base)) {
      return (NoteStatus.notice, 'Draft · Sharing paused in safe mode');
    }
    if (sent != null) return (NoteStatus.saving, 'Saving…');
    if (tooLong || problem?.kind == 'size') {
      return (NoteStatus.notice, 'Too long to share: shorten it');
    }
    if (!canType && text != base) {
      return (
        NoteStatus.notice,
        'Not shared: you can no longer edit this note',
      );
    }
    if (problem case Refusal(:final reason)) {
      return (NoteStatus.notice, 'Not shared: $reason');
    }
    if (!canType) return (NoteStatus.readOnly, 'Read only');
    if (localCopy || !facts.saved) {
      return (NoteStatus.notice, 'Not shared · Editing a separate copy');
    }
    if (facts.refused case final reason?) {
      return (NoteStatus.notice, 'Not shared: $reason');
    }
    if (text != base) return (NoteStatus.saving, 'Saving…');
    if (facts.pending) {
      return (NoteStatus.waiting, 'Saved on this device · Waiting to sync');
    }
    return (
      NoteStatus.saved,
      [
        'Saved on this device',
        if (facts.shared > 0) 'Shared with a peer',
        if (facts.retained > 0 && facts.retained >= facts.shared) 'Retained',
      ].join(' · '),
    );
  }

  /// Where the other editors are in [text]: each of the core's
  /// selections, which are places in its own text, just after the unit
  /// of the editor's text it followed there, and never inside a
  /// character.  None while it is not known how the two texts come
  /// from one.
  List<Selection> get others {
    final facts = this.facts;
    final ahead = this.ahead;
    if (unavailable || facts == null || ahead == null) return const [];
    int place(int offset) {
      var from = -1;
      for (var k = 0; k < offset && k < ahead.length; k++) {
        if (ahead[k] >= 0) from = ahead[k];
      }
      final at = ours.lastIndexWhere((unit) => unit >= 0 && unit <= from) + 1;
      return splits(text, at) ? at + 1 : at;
    }

    return [
      for (final other in facts.selections)
        Selection(
          member: other.member,
          anchor: place(other.anchor),
          head: place(other.head),
        ),
    ];
  }

  /// Where the units from [start] to [end] of [field] are in [text], if
  /// they are all there with nothing between them.
  (int, int)? whole(int start, int end) {
    final shown = this.shown;
    if (shown == null) return null;
    final at = shown.indexOf(start);
    if (at < 0 || start >= end || at + end - start > shown.length) return null;
    for (var k = 0; k < end - start; k++) {
      if (shown[at + k] != start + k) return null;
    }
    return (at, at + end - start);
  }

  NotesSync copy() => NotesSync(chat: chat, id: id)
    ..open = open
    ..facts = facts
    ..ahead = ahead
    ..base = base
    ..revision = revision
    ..text = text
    ..ours = ours
    ..selBase = selBase
    ..selExtent = selExtent
    ..version = version
    ..drawn = drawn
    ..field = field
    ..shown = shown
    ..sent = sent
    ..tokens = tokens
    ..since = since
    ..problem = problem
    ..revoked = revoked
    ..wasEditable = wasEditable
    ..localCopy = localCopy
    ..lostReply = lostReply
    ..displaced = displaced
    ..kept = kept
    .._pendingCopy = _pendingCopy
    ..stopped = stopped
    ..paused = paused
    ..unavailable = unavailable
    .._localDraft = _localDraft
    ..undo = undo
    ..redo = redo;

  /// Start a new undo group: taking back local typing should not also
  /// delete the adjacent text that was already shared.
  NotesSync omitted() => copy()
    ..unavailable = true
    ..revoked = revoked || facts?.editable != true || facts?.saved != true
    ..undo = undo.isEmpty ? undo : _moved(undo, same(text.length));

  Map<String, Object?> toJson() => {
    'chat': chat,
    'id': id,
    'open': open,
    'base': base,
    'revision': revision,
    'ahead': ahead,
    'text': text,
    'ours': ours,
    'sel': [selBase, selExtent],
    'version': version,
    'drawn': drawn,
    'field': field,
    'shown': shown,
    'sent': [
      sent?.seq,
      sent?.text,
      sent?.token,
      sent?.from,
      sent?.known,
      sent?.base,
    ],
    'tokens': tokens,
    'since': since,
    'problem': [problem?.kind, problem?.reason],
    'revoked': revoked,
    'wasEditable': wasEditable,
    'localCopy': localCopy,
    'lostReply': lostReply,
    'kept': kept,
    'stopped': stopped,
    'unavailable': unavailable,
    'undo': [undo.length, redo.length],
    'label': label,
  };
}

// Events.

sealed class NotesEvent {
  const NotesEvent();
}

/// The field's text or selection changed under the person's hands.
class Typed extends NotesEvent {
  const Typed(this.text, this.selBase, this.selExtent, {this.drawn, this.from});
  final String text;
  final int selBase;
  final int selExtent;

  /// The [NotesSync.version] the field was last drawn with, which says
  /// what it held before this change: a field is redrawn some time
  /// after the state changes and can be typed into in between.  Null
  /// when it held the state's text.
  final int? drawn;

  /// What the field held before this change, if the one who says so
  /// knows; it is only ever compared with what the state has it held.
  final String? from;
}

/// The field has been drawn with the text of [version].
class Drawn extends NotesEvent {
  const Drawn(this.version);
  final int version;
}

/// The person takes back their latest change that has not been.
class Undo extends NotesEvent {
  const Undo();
}

/// The person makes again the change they last took back.
class Redo extends NotesEvent {
  const Redo();
}

/// A snapshot carried the document.  [answersSeq] is the snapshot's
/// `seq` when it has one.  The snapshot that answers this machine's
/// edit with an error is an [EditRefused] instead.
class CoreDoc extends NotesEvent {
  const CoreDoc(this.doc, {this.answersSeq});
  final Doc doc;
  final int? answersSeq;
}

/// The core answered the edit sent with [seq] with an error: [kind] is
/// its `error_kind`, or empty, and [doc] the newest committed document.
/// A late receipt can still prove which submission was already accepted.
class EditRefused extends NotesEvent {
  const EditRefused(
    this.seq,
    this.kind,
    this.reason,
    this.doc, {
    this.receiptToken,
  });

  const EditRefused.withheld(int seq)
    : this(seq, 'draft', 'note was unavailable', null);

  final int seq;
  final String kind;
  final String reason;
  final Doc? doc;
  final String? receiptToken;
}

/// The core has stopped: nothing sent to it will be answered.
class Stopped extends NotesEvent {
  const Stopped();
}

/// The person asks for text that was refused to be offered again.
class SendAgain extends NotesEvent {
  const SendAgain();
}

/// Discard the indicated copy, or all copies if none is specified.
class Discard extends NotesEvent {
  const Discard([this.text]);
  final String? text;
}

class Opened extends NotesEvent {
  const Opened();
}

/// The caller returns the keyboard to the chat.
class Closed extends NotesEvent {
  const Closed();
}

// Effects.

/// Send `{"op":"edit","chat":…,"id":…,"base":base,"text":text,
/// "edit_token":token,"seq":seq}`.
class SendEdit {
  const SendEdit(this.seq, this.base, this.text, this.token);
  final int seq;
  final int base;
  final String text;
  final String token;
}

class NotesStep {
  const NotesStep(this.state, this.effects);
  final NotesSync state;

  /// Empty, or the one edit to send; `seq` and `token` are then used
  /// up.
  final List<SendEdit> effects;
}

/// Across a gap, require the same committed frontier or an advance
/// anchored by the same preceding local token. A higher revision alone
/// cannot identify the history the person typed against.
bool continuesNote(Doc fresh, int revision, String text, String? last) =>
    fresh.saved &&
    fresh.lastEdit == last &&
    (fresh.revision == revision && fresh.text == text ||
        fresh.revision > revision && last != null && last.isNotEmpty);

bool _contradicts(Doc fresh, int revision, String text) =>
    fresh.revision < revision ||
    fresh.revision == revision && fresh.text != text;

// A live omission is not a lost reply. A push can show our token,
// but only the correlated answer can release further typing.
bool _lostBase(NotesSync state, Doc fresh) {
  if (state.localCopy) return true;
  final prior = state.facts;
  final sent = state.sent;
  if (prior == null) return false;
  if (fresh.recoveryOnly != prior.recoveryOnly) return true;
  // A newly discovered fork can remove the very edits the field was
  // based on. Keep that draft apart, including keys awaiting a receipt.
  // Further typing on the shared text can proceed under the same dispute.
  if (fresh.recoveryText != null && fresh.recoveryText != prior.recoveryText) {
    return true;
  }
  if (fresh.disputed) {
    if (!prior.disputed ||
        fresh.alternativesOmitted > prior.alternativesOmitted) {
      return true;
    }
    final known = {for (final edit in prior.alternatives) edit.eventId};
    if (fresh.alternatives.any((edit) => !known.contains(edit.eventId))) {
      return true;
    }
  }
  // Even a clean editor may have undo or redo from before an omission.
  if (!state.unavailable && sent == null && !state.unsentDraft) return false;
  if (!fresh.saved || _contradicts(fresh, prior.revision, prior.text)) {
    return true;
  }
  if (!state.unavailable) return false;
  if (sent != null &&
      fresh.revision > sent.base &&
      fresh.lastEdit == sent.token) {
    return false;
  }
  return !continuesNote(fresh, prior.revision, prior.text, prior.lastEdit);
}

/// A different history, or a success without its merged document, leaves
/// no base for another edit. Preserve at-risk text as a separate copy.
NotesSync detachedNote(NotesSync state, Doc? fresh) {
  final s = state.copy()
    ..problem = null
    ..lostReply = false
    ..tokens = false;
  if (fresh == null) {
    // Keep the field, selection and any keys in the same frame together.
    // The checkpoint encodes this as kept text, never as a submission.
    return s.omitted()
      ..localCopy = s.sent != null || s.unsentDraft
      ..sent = null
      ..since = null
      ..revoked = true;
  }
  _hear(s, fresh);
  if (s.sent != null || s.unsentDraft) {
    _apart(s, fresh);
  } else {
    _untaken(s, fresh);
  }
  s
    ..undo = const []
    ..redo = const []
    ..shown = null;
  return s;
}

/// Resume a draft on a fresh connection to the same document history.
/// Sequence numbers, splices, undo history and capabilities from the old
/// connection do not describe this one. The submission carries its own
/// evidence of token support.
NotesStep recoverNote(
  NotesSync state,
  Doc fresh, {
  required bool singleWriter,
  bool paused = false,
  ({int revision, String text})? observed,
  required int seq,
  required String token,
}) {
  if (state.chat != fresh.chat || state.id != fresh.id) {
    throw ArgumentError('Different note');
  }
  final s = state.copy()
    ..paused = paused
    .._localDraft = state.unsentDraft || state.sent != null
    ..stopped = false
    ..lostReply = false
    ..unavailable = false
    ..facts = null
    ..ahead = null
    ..tokens = false
    ..undo = const []
    ..redo = const [];
  final sent = s.sent;
  // A revision number alone is not a base. Check both the revision the
  // person typed against and any later committed copy seen before loss.
  final facts = state.facts;
  final prior =
      observed ??
      (facts == null ? null : (revision: facts.revision, text: facts.text));
  if ((sent != null || s.unsentDraft) &&
      (!fresh.saved ||
          fresh.successor != null ||
          fresh.disputed ||
          fresh.recoveryText != null ||
          s.localCopy ||
          sent != null &&
              fresh.lastEdit == sent.token &&
              fresh.revision <= sent.base ||
          _contradicts(fresh, s.revision, s.base) ||
          prior != null && _contradicts(fresh, prior.revision, prior.text) ||
          prior == null &&
              fresh.revision > s.revision &&
              (sent == null || fresh.lastEdit != sent.token))) {
    _hear(s, fresh);
    _apart(s, fresh);
    s.problem = null;
    return NotesStep(s, const []);
  }
  if (sent == null) {
    return notesStep(s, CoreDoc(fresh), seq: seq, token: token, paused: paused);
  }
  final effects = <SendEdit>[];
  _hear(s, fresh);
  s.problem = null;
  switch (afterLost(sent, fresh, singleWriter: singleWriter)) {
    case Lost.taken:
      _taken(s, sent, (null, null), fresh);
      _send(s, seq, token, effects);
    case Lost.again:
      if (!s.editable) {
        _apart(s, fresh);
        break;
      }
      // Only the envelope gets a new number. Keep [since] intact so
      // typing after submission rebases on the eventual answer.
      s.sent = InFlight(
        seq,
        sent.text,
        sent.token,
        sent.from,
        base: sent.base,
        known: sent.known,
      );
      effects.add(SendEdit(seq, sent.base, sent.text, sent.token));
    case Lost.unknown:
      _apart(s, fresh);
  }
  return NotesStep(s, effects);
}

/// The transition function.  [state] is left untouched.  [seq] is the
/// number an edit sent by this step carries, unused by any other
/// command to the same core, and [token] the `edit_token` it carries,
/// unused by any other edit ever sent to this core.
NotesStep notesStep(
  NotesSync state,
  NotesEvent event, {
  required int seq,
  required String token,
  bool overtaken = false,
  bool paused = false,
}) {
  final s = state.copy()..paused = paused;
  // A newer push may already include the submission. Its mapping isn't
  // evidence of peer-only edits preceding the answer. Reconcile against
  // the latest committed text instead of applying those splices again.
  if (overtaken) s.ahead = null;
  final effects = <SendEdit>[];
  switch (event) {
    case Typed():
      // Half a surrogate pair cannot travel as JSON, so it is never kept.
      final typed = wellFormed(event.text);
      // What the field held, and where the text comes from in that:
      // the text itself, or what it was last drawn with or made.
      final current = event.drawn == null || event.drawn == s.version;
      final from = current ? s.text : s.field;
      // Several keys can arrive in one frame. Once the two texts
      // coincide, an old alignment between repeated letters must not
      // move the next key (or the caret) to a different occurrence.
      final shown = from == s.text && (current || s.shown != null)
          ? same(from.length)
          : s.shown;
      final said = event.from;
      if (shown == null ||
          (!current && event.drawn != s.drawn) ||
          (said != null && wellFormed(said) != from)) {
        // Nothing says how the text comes from what the field held, so
        // a change made there cannot be made to the text.
        // What the field holds is kept, and the field is drawn again
        // with the text.
        if (said == null || typed == said || !s.canType) break;
        _keep(s, typed, event.drawn, from: wellFormed(said));
        s
          ..version += 1
          ..shown = null;
        break;
      }
      // Reading and selecting need no permission; changing does.
      if (typed != from && !s.canType) break;
      int snap(int offset) {
        final at = offset.clamp(0, typed.length);
        return splits(typed, at) ? at - 1 : at;
      }

      // What was typed and what has arrived since the field was drawn
      // are two changes to what the field held.
      final merged = merge(
        from.length,
        typed,
        _change(from, typed, snap(event.selExtent)),
        s.text,
        shown,
        oursFirst: true,
      );
      final (base, extent) = merged.range(
        snap(event.selBase),
        snap(event.selExtent),
      );
      final was = s.text;
      _made(s, merged.text, merged.fromTheirs, track: true);
      s
        .._pendingCopy = null
        ..drawn = event.drawn ?? s.version
        ..field = typed
        ..shown = merged.fromOurs
        ..selBase = base
        ..selExtent = extent;
      // The field holds what was typed, which is not the text if more
      // had arrived than it had been drawn with.
      if (s.text != typed) s.version += 1;
      if (s.text != was) s.problem = null;
      _send(s, seq, token, effects);
    case Drawn(:final version):
      if (version != s.version) break;
      s
        .._pendingCopy = null
        ..drawn = version
        ..field = s.text
        ..shown = same(s.text.length);
    case Undo() || Redo():
      final back = event is Undo;
      final changes = back ? s.undo : s.redo;
      if (changes.isEmpty || !s.canType) break;
      final change = changes.last;
      // The text before the change and the text now are two changes to
      // the text it made.
      final merged = merge(
        change.made.length,
        change.before,
        _inverse(change.made, change.before.length),
        s.text,
        change.now,
        oursFirst: true,
      );
      final was = s.text;
      final step = merged.fromTheirs;
      final rest = changes.sublist(0, changes.length - 1);
      final others = back ? s.redo : s.undo;
      final since = s.since;
      final sent = s.sent?.seq;
      _made(s, merged.text, step, track: false);
      // What is put in again is the text it was, where that is known.
      final flown = s.sent;
      final sinceNow = s.since;
      final sinceThen = change.since;
      if (flown != null &&
          sinceNow != null &&
          sinceThen != null &&
          change.sent == flown.seq) {
        s.since = _again(
          sinceNow,
          merged.fromOurs,
          sinceThen,
          s.text,
          flown.text,
        );
      }
      // The change before it is the latest now, and the text is what
      // its own was with whatever has come since.
      if (rest.isNotEmpty) {
        final last = rest.removeLast();
        rest.add(_later(last, merged.fromOurs));
      }
      // Taking it back is a change that can be taken back.
      final to = [
        ...others,
        Change(
          was,
          step,
          same(s.text.length),
          fresh: false,
          sent: sent,
          since: since,
        ),
      ];
      s
        ..undo = back ? rest : to
        ..redo = back ? to : rest;
      if (s.text != was) {
        final at = _edge(step, was.length);
        final shown = s.shown;
        s
          ..shown = shown == null ? null : _through(step, shown)
          ..selBase = at
          ..selExtent = at
          ..version += 1
          ..problem = null;
      }
      _send(s, seq, token, effects);
    case CoreDoc(:final doc):
      if (doc.successor != null && (s.sent != null || s.unsentDraft)) {
        return NotesStep(detachedNote(s, doc), const []);
      }
      if (s.unavailable) s._localDraft = s.unsentDraft;
      // A provisional listing can update the directory and permissions,
      // but cannot replace typing or prove what happened to a submission.
      // Keep working on one private copy until a committed listing arrives.
      if (!doc.saved && (s.sent != null || s.unsentDraft)) {
        final local = s.localCopy ? s : detachedNote(s, null);
        _hear(local, doc);
        return NotesStep(local, const []);
      }
      if (s.displaced case final proof?) {
        s.displaced = null;
        if (doc.saved &&
            doc.revision > proof.after &&
            doc.lastEdit == proof.token &&
            doc.text == s.text) {
          s.localCopy = false;
          _hear(s, doc);
          _merged(s, mappedSelection(s.text, doc.text), doc);
          break;
        }
      }
      if (s.lostReply) {
        final prior = s.facts!;
        return recoverNote(
          s,
          doc,
          singleWriter: continuesNote(
            doc,
            prior.revision,
            prior.text,
            prior.lastEdit,
          ),
          paused: paused,
          seq: seq,
          token: token,
        );
      }
      final sent = s.sent;
      final answer = sent != null && event.answersSeq == sent.seq;
      // An unchanged frontier can justify sending an unsent draft but
      // cannot be the result of committing a different text.
      if (_lostBase(s, doc) ||
          s.unavailable &&
              answer &&
              (doc.revision <= sent.base ||
                  sent.known && doc.lastEdit != sent.token)) {
        return NotesStep(detachedNote(s, doc), const []);
      }
      final before = _hear(s, doc);
      // While an edit is on its way only its answer changes the text:
      // that is what the core has made of the edit and of everything
      // said before it.
      if (sent != null && !answer) break;
      if (answer) {
        s.problem = null;
        _taken(s, sent, before, doc);
      } else {
        _untaken(s, doc);
      }
      _send(s, seq, token, effects);
    case EditRefused(:final kind, :final reason, :final doc):
      final sent = s.sent;
      if (sent == null || sent.seq != event.seq) break;
      if (doc?.successor != null) {
        return NotesStep(detachedNote(s, doc), const []);
      }
      if (doc == null &&
          (kind == 'permission' || kind == 'base' || kind == 'edit_token')) {
        return NotesStep(detachedNote(s, null), const []);
      }
      if (doc != null && _lostBase(s, doc)) {
        final detached = detachedNote(s, doc)..revoked = kind == 'permission';
        return NotesStep(detached, const []);
      }
      final before = doc == null ? (null, null) : _hear(s, doc);
      if (kind == 'edit_token' &&
          doc != null &&
          (doc.lastEdit == sent.token || event.receiptToken == sent.token)) {
        // Refused as made already: so it has been.
        _taken(s, sent, before, doc);
        s.problem = null;
        _send(s, seq, token, effects);
        break;
      }
      if (kind == 'edit_token' && overtaken && event.receiptToken == null) {
        // The current document can name a later writer. Without evidence
        // from the refusal itself, retrying could insert the text twice.
        _apart(s, doc ?? s.facts!);
        break;
      }
      // The core has none of the edit.  A draft whose revision the
      // core no longer has is a change to nothing it will take.
      // Even a refusal missing its document ends this request. The
      // last snapshot is all we know of the committed text then.
      _untaken(s, doc ?? s.facts!, retired: kind == 'base');
      s
        ..problem = null
        ..revoked = kind == 'permission';
      if (s.text != s.base) s.problem = Refusal(kind, reason);
    case Stopped():
      s.stopped = true;
    case SendAgain():
      if (!s.stuck) break;
      s.problem = null;
      _send(s, seq, token, effects);
    case Discard():
      if (event.text == null || event.text == s._pendingCopy?.$2) {
        s._pendingCopy = null;
      }
      s.kept = [
        for (final copy in s.kept)
          if (event.text != null && copy != event.text) copy,
      ];
    case Opened():
      s.open = true;
    case Closed():
      s.open = false;
  }
  return NotesStep(s, effects);
}

/// Sends the editor's text if the core does not have it, nothing is in
/// flight and nothing says the core would refuse it.
void _send(NotesSync s, int seq, String token, List<SendEdit> effects) {
  if (s.sent != null || s.unavailable || s.localCopy) return;
  if (s.text == s.base) {
    s.problem = null;
    // An editor that holds nothing of its own again follows the core,
    // which may have moved on while it did.
    final facts = s.facts;
    if (facts != null && facts.revision != s.revision) _untaken(s, facts);
  }
  if (s.text == s.base ||
      !s.editable ||
      s.stopped ||
      s.paused ||
      s.problem != null ||
      s.tooLong) {
    return;
  }
  s
    ..sent = InFlight(
      seq,
      s.text,
      token,
      s.ours,
      base: s.revision,
      known: s.tokens,
    )
    ..since = same(s.text.length);
  effects.add(SendEdit(seq, s.revision, s.text, token));
}

/// Makes the editor's text [text], a change of the person's to what it
/// was, which [step] says exactly: where [text] comes from in that.
/// With [track] the change is one that can be undone.
void _made(NotesSync s, String text, Origin step, {required bool track}) {
  final was = s.text;
  final since = s.since;
  final sent = s.sent?.seq;
  s
    ..text = text
    ..ours = _through(step, s.ours)
    ..since = since == null ? null : _through(step, since);
  if (text == was) return;
  if (!s.unavailable) s._localDraft = false;
  s.displaced = null;
  if (s.facts?.saved != true || s.unavailable && s.revoked) {
    s
      ..localCopy = true
      ..lostReply = false
      ..sent = null
      ..since = null;
  }
  if (!track) return;
  // What was put in or taken out, if the change is one of the two.
  var first = 0;
  while (first < step.length && step[first] == first) {
    first++;
  }
  var end = step.length;
  var wasEnd = was.length;
  while (end > first && wasEnd > first && step[end - 1] == wasEnd - 1) {
    end--;
    wasEnd--;
  }
  final put = wasEnd == first && !text.substring(first, end).contains('\n');
  final taken = end == first;
  final kind = put
      ? 1
      : taken
      ? 2
      : 0;
  final at = put ? end : first;
  final last = s.undo.lastOrNull;
  final now = same(text.length);
  if (last != null &&
      last.fresh &&
      kind != 0 &&
      last.kind == kind &&
      last.at == (put ? first : wasEnd)) {
    // More of what the person was doing: one change to undo.
    s.undo = [
      ...s.undo.take(s.undo.length - 1),
      Change(
        last.before,
        _through(step, last.made),
        now,
        kind: kind,
        at: at,
        sent: last.sent,
        since: last.since,
      ),
    ];
  } else {
    s.undo = [
      ...s.undo.skip(s.undo.length < maxUndo ? 0 : 1),
      Change(was, step, now, kind: kind, at: at, sent: sent, since: since),
    ];
  }
  s.redo = const [];
}

/// The changes [changes] once the editor's text has become one that
/// comes from what it was as [step] says, by somebody else's doing.
List<Change> _moved(List<Change> changes, Origin step) => [
  for (final (i, change) in changes.indexed)
    i + 1 < changes.length ? change : _later(change, step),
];

/// [change], the latest of its kind, once the editor's text has become
/// one that comes from what it was as [step] says.
Change _later(Change change, Origin step) => Change(
  change.before,
  change.made,
  _through(step, change.now),
  fresh: false,
  sent: change.sent,
  since: change.since,
);

/// [now] with the units it says are new said to be those that [then]
/// says they were, where [text] comes from an earlier text as [from]
/// says and [then] says where that came from in [origin].  Unless that
/// would have a unit in two places, out of its order or other than it
/// is, which no text comes from another by: then [now] as it is.
Origin _again(
  Origin now,
  Origin from,
  Origin then,
  String text,
  String origin,
) {
  final again = Origin.fromList(now);
  var last = -1;
  for (var i = 0; i < again.length; i++) {
    final was = from[i];
    if (again[i] < 0 && was >= 0 && was < then.length) again[i] = then[was];
    final at = again[i];
    if (at < 0) continue;
    if (at <= last || at >= origin.length) return now;
    if (origin.codeUnitAt(at) != text.codeUnitAt(i)) return now;
    last = at;
  }
  return again;
}

/// Where each unit of a text of [length] units is in a text that comes
/// from it as [origin] says, or -1.
Origin _inverse(Origin origin, int length) {
  final inverse = Origin(length)..fillRange(0, length, -1);
  for (var i = 0; i < origin.length; i++) {
    if (origin[i] >= 0) inverse[origin[i]] = i;
  }
  return inverse;
}

/// Where a change ends in the text it made, which comes from a text of
/// [length] units as [step] says: after the last unit it put in, or
/// where it took units out.
int _edge(Origin step, int length) {
  final put = step.lastIndexOf(-1);
  if (put >= 0) return put + 1;
  var at = 0;
  while (at < step.length && step[at] == at) {
    at++;
  }
  return at;
}

/// Takes [doc] as the core's latest word: the committed text, which is
/// kept apart from the editor's.  Returns what its word was before
/// with where that text comes from in the base, if known.  Where the
/// new text comes from is known when the core's splices lead to it
/// from a text whose own origin is known.
(Doc?, Origin?) _hear(NotesSync s, Doc doc) {
  final was = s.facts;
  final before = s.ahead;
  final splices = was == null ? null : doc.since(was);
  Origin? ahead;
  if (was != null && before != null && splices != null) {
    // Splices that do not make the text are no account of it.
    final made = splicedAll(was.text, before, splices);
    if (made != null && made.$1 == doc.text) ahead = made.$2;
  }
  // The base itself is where it is, whoever says it.
  if (doc.text == s.base && (ahead == null || doc.revision == s.revision)) {
    ahead = same(s.base.length);
  }
  s
    ..facts = doc
    ..wasEditable = s.wasEditable || doc.editable
    ..unavailable = false
    ..tokens = s.tokens || doc.supportsEditTokens
    ..ahead = ahead
    ..revoked = false;
  return (was, before);
}

/// Takes [doc] as the core's answer to the edit [sent], which it took:
/// its text is the note's, whatever it made of the edit, and what was
/// typed since the edit was sent is carried over to it.
///
/// Use the alignment with intervening snapshots when it accounts for
/// the whole reply. Otherwise compare submitted and merged text.
void _taken(NotesSync s, InFlight sent, (Doc?, Origin?) before, Doc doc) {
  final merged = _reconcile(s, sent, before, doc);
  if (merged != null) return _merged(s, merged, doc);
  _apart(s, doc);
}

/// Remove the peer's insertions from the reply and the peer's cuts
/// from the submission. Usually the remainders are identical.
Merged? _reconcile(
  NotesSync s,
  InFlight sent,
  (Doc?, Origin?) before,
  Doc doc,
) {
  final since = s.since!;
  Merged? carry([Origin? from]) =>
      rebased(sent.text, s.text, since, doc.text, observed: from);
  final (was, ahead) = before;
  final splices = was == null ? null : doc.since(was);
  if (doc.text == sent.text) return carry(same(doc.text.length));
  if (was == null || ahead == null || splices == null || s.ahead == null) {
    return carry();
  }
  final kept = ahead.where((from) => from >= 0).toSet();
  // Units of the text sent the others left.
  final mine = [
    for (var i = 0; i < sent.from.length; i++)
      if (sent.from[i] < 0 || kept.contains(sent.from[i])) i,
  ];
  // Units of the core's text the others did not put in.
  final inWas = splicedAll(was.text, same(was.text.length), splices)?.$2;
  if (inWas == null || inWas.length != doc.text.length) return carry();
  final theirs = [
    for (var j = 0; j < inWas.length; j++)
      if (inWas[j] < 0 || ahead[inWas[j]] >= 0) j,
  ];
  final made = String.fromCharCodes(theirs.map(doc.text.codeUnitAt));
  final from = Origin(doc.text.length)..fillRange(0, doc.text.length, -1);
  if (String.fromCharCodes(mine.map(sent.text.codeUnitAt)) == made) {
    for (var j = 0; j < theirs.length; j++) {
      from[theirs[j]] = mine[j];
    }
    return carry(from);
  }

  // The core can keep a different occurrence of a repeated letter
  // than we did. That changes which peer cuts apply, but it cannot
  // turn a known peer insertion into a letter of the submission.
  // What remains must be a subsequence of the submission. Otherwise
  // the reply itself contains more news than the snapshots account for.
  if (made.length == doc.text.length) return carry();
  var i = 0, j = 0;
  for (final rune in made.runes) {
    final letter = String.fromCharCode(rune);
    i = sent.text.indexOf(letter, i);
    if (i < 0) return carry();
    for (var k = 0; k < letter.length; k++) {
      from[theirs[j++]] = i++;
    }
  }
  if (sent.text == s.text) return carry(from);

  // Every surviving scalar lies between its leftmost and rightmost
  // possible matches. They must be in one uninterrupted run of the
  // draft, or in one cut. Otherwise later typing could land on either
  // side of a survivor or delete a different letter.
  final draft = _inverse(since, sent.text.length);
  final run = Origin(draft.length);
  for (var k = 1; k < draft.length; k++) {
    final prev = draft[k - 1], next = draft[k];
    final sameRun = prev < 0 ? next < 0 : next == prev + 1;
    run[k] = sameRun ? run[k - 1] : k;
  }
  i = sent.text.length;
  while (j > 0) {
    final end = j;
    j -= splits(made, j - 1) ? 2 : 1;
    final letter = made.substring(j, end);
    i = sent.text.lastIndexOf(letter, i - letter.length);
    final first = from[theirs[j]];
    if (first == i) continue;
    if (first < run[i]) return null;
    // A peer insertion immediately after this scalar might tie with
    // ours in only one alignment. Ours goes first only at a tie.
    final after = theirs[end - 1] + 1;
    final at = draft[i] + letter.length;
    if (after < from.length &&
        from[after] < 0 &&
        draft[i] >= 0 &&
        at < since.length &&
        since[at] < 0) {
      return null;
    }
  }
  return carry(from);
}

/// Takes the core's text when it has none of what is in the editor but
/// [NotesSync.base].  An editor that holds nothing else follows it.
/// One that holds text of the person's keeps that as it is, a change
/// to the revision it was typed on: the core merges, not the editor.
void _untaken(NotesSync s, Doc doc, {bool retired = false}) {
  s
    ..sent = null
    ..since = null;
  switch (afterGap(unsent: s.text != s.base, stranded: retired)) {
    case Unsaid.resubmit:
      return;
    case Unsaid.apart:
      _apart(s, doc);
    case Unsaid.adopt:
      final ahead = s.ahead;
      if (ahead == null) {
        // A diff can map offsets, but cannot prove whose change an
        // undo would take back across a gap.
        s
          ..undo = const []
          ..redo = const [];
      }
      _merged(s, mappedSelection(s.text, doc.text, observed: ahead), doc);
  }
}

/// What becomes of the editor's text when the core's arrives and
/// nothing says how it comes from the one before.
enum Unsaid {
  /// The core's text is the editor's.
  adopt,

  /// The editor's text stays a change to the revision it was typed
  /// on, and is sent as that: the core keeps every revision and merges.
  resubmit,

  /// The editor's text is kept whole beside the core's, never sent.
  apart,
}

/// What to do with the editor's text when the core's has changed and
/// the core has taken none of what the editor holds besides its base.
/// This is the one place that decides.  Nothing typed is ever
/// discarded:
///
/// - with nothing [unsent], the core's text is the editor's;
/// - a draft the core has seen nothing of is still a change to the
///   revision it was typed on, even if a peer typed identical text;
/// - when the revision the draft changes is gone ([stranded]), keep
///   the draft to copy from or discard.
Unsaid afterGap({required bool unsent, required bool stranded}) => !unsent
    ? Unsaid.adopt
    : stranded
    ? Unsaid.apart
    : Unsaid.resubmit;

/// Keeps [text] as it is beside the note: text of the person's that
/// is no change to the note anybody can make without guessing.
void _keep(NotesSync s, String text, int? drawn, {String? from}) {
  final continuing =
      from != null &&
      s.kept.lastOrNull == from &&
      s._pendingCopy == (drawn, from);
  final prior = continuing ? s.kept.sublist(0, s.kept.length - 1) : s.kept;
  // A duplicate may belong to an independent draft. Leave it alone
  // even if the field changes again before the next frame.
  if (prior.contains(text)) {
    s
      ..kept = prior
      .._pendingCopy = null;
  } else {
    s
      ..kept = [...prior, text]
      .._pendingCopy = (drawn, text);
  }
}

/// Keeps the editor's text beside the note, and makes the note's text
/// the editor's.
void _apart(NotesSync s, Doc doc) {
  final draft = s.text;
  // Even identical text is a new field. A key from the detached field
  // must update the copy, never the newly listed note.
  s.version++;
  s.localCopy = false;
  s._localDraft = false;
  // Only the selection survives. A caret at the start stays there,
  // even when the texts have nothing in common. Avoid aligning whole
  // documents just to discard the result.
  if (draft != doc.text && (s.selBase != 0 || s.selExtent != 0)) {
    final mapped = mappedSelection(draft, doc.text);
    final (base, extent) = mapped.range(s.selBase, s.selExtent);
    s.selBase = base;
    s.selExtent = extent;
  }
  _commit(s, doc);
  _keep(s, draft, s.drawn);
  // No stale field, undo or redo may put this draft back on the wire.
  s
    ..text = doc.text
    ..ours = s.ahead!
    ..shown = null
    ..undo = const []
    ..redo = const [];
}

/// Makes the editor's text [merged], which is [doc]'s with what the
/// editor held besides.
void _merged(NotesSync s, Merged merged, Doc doc) {
  final (base, extent) = merged.range(s.selBase, s.selExtent);
  final shown = s.shown;
  final step = merged.fromOurs;
  if (merged.text != s.text) {
    s
      ..version += 1
      ..undo = _moved(s.undo, step)
      ..redo = _moved(s.redo, step);
  }
  _commit(s, doc);
  s
    ..text = merged.text
    ..ours = merged.fromTheirs
    ..shown = shown == null ? null : _through(step, shown)
    ..selBase = base
    ..selExtent = extent;
}

void _commit(NotesSync s, Doc doc) {
  s
    ..base = doc.text
    ..revision = doc.revision
    ..ahead = same(doc.text.length)
    ..sent = null
    ..since = null;
}

/// Where a text comes from in a third, given where it comes from in a
/// second ([first]) and that in the third ([then]).
Origin _through(Origin first, Origin then) =>
    Origin.fromList([for (final i in first) i < 0 ? -1 : then[i]]);

/// Where [typed] comes from in [from], the text it was typed into.
/// Typing changes one place: what the two begin and end with alike is
/// the same text, and what is between was replaced.
Origin _change(String from, String typed, int head) {
  final change = diff(from, typed);
  final put = change.insert.length;
  // A key next to identical letters may give the same text at several
  // positions. Prefer the one ending at the reported caret when it
  // explains the entire change, without ever splitting a scalar.
  final start = head - put;
  final at =
      !change.isEmpty &&
          start >= 0 &&
          start < change.at &&
          !splits(typed, start) &&
          !splits(from, start + change.delete) &&
          typed.substring(head) == from.substring(start + change.delete)
      ? start
      : change.at;
  return spliced(same(from.length), at, change.delete, put);
}
