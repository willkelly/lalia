// The editor of a shared note against a simulated core and another
// author: whatever the order of typing, edits by the other person,
// answers, refusals and receipts, nothing typed is lost or doubled,
// nothing removed comes back, the selection stays on its text, and the
// status line claims nothing the core has not said.

import 'dart:collection';
import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/notes.dart' show Splice, diff;
import 'package:lalia/core/protocol.dart' show Doc;
import 'package:lalia/ui/notes_sync.dart';

import 'support/hegel.dart';
import 'support/notes.dart';

/// One character of the core's document.  A removed one stays, so that
/// what was put in after it keeps its place.
class Cell {
  Cell(this.rune, this.born);
  final int rune;

  /// The revision that put it in.
  final int born;
  bool removed = false;
}

/// The core's side of doc/contract.md "Shared notes", built on nothing
/// the editor is built on: a list of characters that are only ever put
/// in after another and marked as removed.  Every character in a run is
/// different, so a whole text says exactly what an edit did.
class SimCore {
  SimCore(this.tc);

  final TestCase tc;
  final List<Cell> cells = [];

  /// The characters there were at each revision.
  final List<List<Cell>> revisions = [[]];

  /// This device's edits that nobody has acknowledged.
  final Set<int> unsettled = {};
  int shared = 0;
  int retained = 0;
  bool editable = true;
  String? refused;

  /// The token of this device's latest edit that was taken.
  String? lastEdit;

  int get revision => revisions.length - 1;
  String get text => str(revisions.last.map((c) => c.rune));

  /// What the core last said the note was.
  List<Cell> _said = const [];
  int _saidAt = 0;

  /// The core's word on the note, with what has changed since its last:
  /// every character is its own, so there is one way to say it.
  Doc say() {
    final now = revisions.last;
    final was = _said.toSet();
    final here = now.toSet();
    final splices = <Splice>[];
    var at = 0;
    for (final c in cells) {
      final one = str([c.rune]);
      if (here.contains(c)) {
        if (!was.contains(c)) splices.add(Splice(at, 0, one));
        at += one.length;
      } else if (was.contains(c)) {
        splices.add(Splice(at, one.length, ''));
      }
    }
    final from = _saidAt;
    _said = now;
    _saidAt = revision;
    return _doc(from, splices);
  }

  Doc _doc(int from, List<Splice> splices) => Doc(
    chat: '#dev',
    id: 'notes',
    from: from,
    splices: splices,
    text: text,
    revision: revision,
    saved: true,
    pending: unsettled.isNotEmpty,
    shared: shared,
    retained: retained,
    editable: editable,
    editors: const ['will', 'mira'],
    title: 'Meetup notes',
    refused: refused,
    lastEdit: lastEdit,
  );

  void _commit() => revisions.add([
    for (final c in cells)
      if (!c.removed) c,
  ]);

  /// Puts [runes] in after [anchor], or at the start.  Whoever does so
  /// had seen revision [seen]; among characters put in at the same
  /// place since, the order is the core's own, which is to say anyone's
  /// guess.
  void _insert(Cell? anchor, List<int> runes, int seen) {
    var at = anchor == null ? 0 : cells.indexOf(anchor) + 1;
    var unseen = 0;
    while (at + unseen < cells.length && cells[at + unseen].born > seen) {
      unseen++;
    }
    at += tc.draw(integers(min: 0, max: unseen));
    cells.insertAll(at, [for (final r in runes) Cell(r, revision + 1)]);
  }

  /// This device's edit: [text] in place of the text at revision [base].
  /// What is missing from that text is removed, and what is new is put
  /// in after the character it follows.
  void edit(int base, String text, String token) {
    lastEdit = token;
    final known = {for (final c in revisions[base]) c.rune: c};
    final runes = text.runes.toList();
    var changed = false;
    for (final c in known.values) {
      if (!c.removed && !runes.contains(c.rune)) {
        c.removed = changed = true;
      }
    }
    Cell? anchor;
    var run = <int>[];
    for (final r in [...runes, null]) {
      final cell = known[r];
      if (r != null && cell == null) {
        expect(cells.where((c) => c.rune == r), isEmpty, reason: 'sent twice');
        run.add(r);
        continue;
      }
      if (run.isNotEmpty) {
        _insert(anchor, run, base);
        changed = true;
        run = [];
      }
      anchor = cell;
    }
    if (changed) {
      _commit();
      unsettled.add(revision);
    }
  }

  /// The other author replaces the characters from [at] to [end] of the
  /// present text with [runes].
  void remote(int at, int end, List<int> runes) {
    final now = revisions.last;
    for (final c in now.sublist(at, end)) {
      c.removed = true;
    }
    _insert(at == 0 ? null : now[at - 1], runes, revision);
    _commit();
  }

  void receipt(int revision, {required bool history}) {
    unsettled.remove(revision);
    if (history && revision > retained) retained = revision;
    if (!history && revision > shared) shared = revision;
  }
}

String str(Iterable<int> runes) => String.fromCharCodes(runes);

/// Characters the person typed are in two private ranges, one of them
/// two units to the character; the other author's are in two more.
bool isLocal(int rune) =>
    (rune >= 0xE000 && rune < 0xF000) || (rune >= 0xF0000 && rune < 0x100000);

/// [value] as JSON for a failure message, with a character drawn as
/// `l3` when the person typed it and `r3` when the other author did,
/// and in capitals when it is two units long.
String show(Object? value) => jsonEncode(value).runes.map((r) {
  if (r < 0xE000) return str([r]);
  final wide = r >= 0xF0000;
  final n = r & 0xFFF;
  return '${isLocal(r) ? (wide ? 'L' : 'l') : (wide ? 'R' : 'r')}$n';
}).join();

bool splits(String s, int i) =>
    i > 0 &&
    i < s.length &&
    (s.codeUnitAt(i - 1) & 0xFC00) == 0xD800 &&
    (s.codeUnitAt(i) & 0xFC00) == 0xDC00;

/// A place in [s] that parts no character.
int place(TestCase tc, String s, {int from = 0}) {
  var i = tc.draw(integers(min: from, max: s.length));
  while (splits(s, i)) {
    i++;
  }
  return i;
}

/// How much the status line says has been acknowledged.
int claim(String label) => label.contains('Retained')
    ? 3
    : label.contains('Shared with')
    ? 2
    : label.contains('Waiting')
    ? 1
    : 0;

/// One editor, one core and the wire between them, with the invariants
/// checked after every step.
class Run {
  Run(this.tc) : core = SimCore(tc) {
    tell();
    feed(const Opened(), 'open');
  }

  final TestCase tc;
  final SimCore core;
  NotesSync s = NotesSync(chat: '#dev', id: 'notes');

  /// What the text field on screen holds: the editor's text as it was
  /// when last drawn, and what has been typed into it since.
  String field = '';
  int drawn = 0;

  /// An edit on its way to the core.
  SendEdit? wire;

  /// What the core has said and the editor has not heard yet, in order,
  /// each with whether only the other author's edit lies behind it.
  final Queue<(NotesEvent, bool)> inbox = Queue();
  int seq = 1;

  /// The edit the editor has sent and heard no answer to.
  SendEdit? unanswered;

  /// The latest document the editor has heard, and the latest it had
  /// to take the text of: every one but those heard while waiting for
  /// an answer.
  Doc? told;
  Doc? taken;

  /// Whether an edit was refused for want of permission and no
  /// document has been heard since.
  bool barred = false;

  /// Whether a refusal has been heard and nothing sent since.
  bool standing = false;
  String? refusedDraft;

  /// Characters the person typed that nobody has removed; characters
  /// the person removed; and characters missing from a text the editor
  /// took after they had been in one, or in the edit it answered.
  final Set<int> kept = {};
  final Set<int> removed = {};
  final Set<int> gone = {};
  // Characters only present in unsent copies must never get on the
  // wire, even after the copies are dismissed.
  final Set<int> unsent = {};
  bool detached = false;
  int _next = 0;
  final List<String> trail = [];

  String get why => '${trail.join('\n')}\n${show(s.toJson())}';
  bool get mayType => (told?.editable ?? false) && !barred;

  /// Characters nobody has typed before, some two units long.
  List<int> fresh({required bool local, int min = 0}) => [
    for (var n = tc.draw(integers(min: min, max: 3)); n > 0; n--)
      (tc.draw(booleans(p: 0.2))
              ? (local ? 0xF0000 : 0x100000)
              : (local ? 0xE000 : 0xF000)) +
          _next++,
  ];

  List<SendEdit> feed(NotesEvent event, String what) {
    trail.add(what);
    final before = jsonEncode(s.toJson());
    final prior = s;
    final step = notesStep(s, event, seq: seq, token: 'edit-$seq');
    expect(jsonEncode(s.toJson()), before, reason: 'state changed: $why');
    s = step.state;
    if (event is Discard) {
      expect(s.kept, isEmpty, reason: why);
      expect([s.text, s.sent], [prior.text, prior.sent], reason: why);
      expect(step.effects, isEmpty, reason: why);
    } else if (s.kept.length != prior.kept.length ||
        (event is Typed && detached && mayType && event.text != event.from)) {
      final draft = event is Typed ? event.text : prior.text;
      if (event is Typed) {
        expect(detached, isTrue, reason: why);
        expectCopyKey(prior, s, event, why);
      } else {
        expect(s.kept, [...prior.kept, draft], reason: why);
      }
      expect(step.effects, isEmpty, reason: why);
      expect(s.sent, isNull, reason: why);
      expect(s.text, told!.text, reason: why);
      expect(
        draft.runes.toSet().containsAll(kept.difference(s.text.runes.toSet())),
        isTrue,
        reason: why,
      );
      unsent.addAll(
        draft.runes
            .where(isLocal)
            .where((r) => !core.cells.any((c) => c.rune == r)),
      );
      kept.retainAll(s.text.runes);
      removed.removeAll(s.text.runes);
      detached = true;
    } else {
      expect(s.kept, prior.kept, reason: why);
    }
    if (event is CoreDoc && prior.sent == null && prior.text != prior.base) {
      expect(
        [s.text, s.base, s.revision],
        [prior.text, prior.base, prior.revision],
        reason: why,
      );
    }
    for (final e in step.effects) {
      if (standing && event is! SendAgain) {
        expect(event, isA<Typed>(), reason: 'automatic retry: $why');
        expect(s.text, isNot(prior.text), reason: 'automatic retry: $why');
      }
      expect(unanswered, isNull, reason: 'a second edit in flight: $why');
      expect(told?.editable, isTrue, reason: 'sent without permission: $why');
      expect(barred, isFalse, reason: 'sent after being refused: $why');
      expect(e.seq, seq, reason: why);
      expect(e.token, 'edit-$seq', reason: why);
      // A matching success is the only way typing in flight changes
      // base. A new edit, including a retry, uses its original base.
      final expectedBase = event is CoreDoc
          ? event.doc.revision
          : prior.revision;
      expect(e.base, expectedBase, reason: why);
      expect(s.revision, expectedBase, reason: why);
      expect(e.base, lessThanOrEqualTo(core.revision), reason: why);
      final base = core.revisions[e.base].map((cell) => cell.rune).toSet();
      expect(str(base), s.base, reason: why);
      expect(
        e.text.runes.where(unsent.contains),
        isEmpty,
        reason: 'sent a kept copy: $why',
      );
      expect(
        e.text.runes.where((r) => !isLocal(r)),
        base.where((r) => !isLocal(r) && !removed.contains(r)),
        reason: 'changed a peer edit: $why',
      );
      expect(e.text, s.text, reason: why);
      for (final r in e.text.runes) {
        expect(removed.contains(r), isFalse, reason: 'sent again: $why');
        if (!base.contains(r)) {
          expect(gone.contains(r), isFalse, reason: 'sent again: $why');
        }
      }
      wire = unanswered = e;
      seq += 1;
      standing = false;
    }
    if (s.text != prior.text || !standing) refusedDraft = null;
    check();
    return step.effects;
  }

  void check() {
    final text = s.text;
    for (final offset in [s.selBase, s.selExtent]) {
      expect(offset, inInclusiveRange(0, text.length), reason: why);
      expect(splits(text, offset), isFalse, reason: 'inside a pair: $why');
    }
    final runes = text.runes.toList();
    expect(runes.toSet().length, runes.length, reason: 'doubled: $why');
    expect(runes.toSet().containsAll(kept), isTrue, reason: 'lost: $why');
    expect(runes.where(removed.contains), isEmpty, reason: 'came back: $why');
    // A refused draft still displays its original base. A deletion
    // since that base must take effect when its merge arrives.
    final base = s.base.runes.toSet();
    expect(
      runes.where((r) => gone.contains(r) && !base.contains(r)),
      isEmpty,
      reason: 'came back: $why',
    );
    expect(s.sent?.seq, unanswered?.seq, reason: why);

    final label = s.label;
    final doc = told;
    if (doc == null) return;
    // A peer may independently make the same deletion. Matching the
    // latest listing is not a receipt for a refused edit.
    final unconfirmed =
        text == refusedDraft || unanswered != null || text != taken?.text;
    if (unconfirmed || doc.pending || doc.refused != null) {
      expect(label, isNot(contains('Shared')), reason: why);
      expect(label, isNot(contains('Retained')), reason: why);
    }
    if (unconfirmed) {
      expect(label, isNot(contains('Saved')), reason: why);
      expect(label, isNot(contains('Waiting')), reason: why);
    }
    if (doc.shared == 0) expect(label, isNot(contains('Shared')), reason: why);
    if (doc.retained < doc.shared || doc.retained == 0) {
      expect(label, isNot(contains('Retained')), reason: why);
    }
    if (!doc.editable && !unconfirmed) expect(label, 'Read only', reason: why);

    // Convergence: with nothing on the wire either way and nothing
    // refused, the editor shows the core's text.
    if (wire == null && inbox.isEmpty) {
      expect(unanswered, isNull, reason: why);
      if (mayType && !standing) expect(text, core.text, reason: why);
    }
  }

  /// The screen catches up with the state.
  void draw() {
    detached = false;
    field = s.text;
    drawn = s.version;
    feed(Drawn(drawn), 'draw');
  }

  /// The person replaces part of what the field holds, or only moves
  /// the selection.  The field may be behind the state.
  /// With [min] above zero something is typed for certain.
  void type({required bool change, int min = 0}) {
    final before = field;
    final current = before == s.text;
    if (current) detached = false;
    final at = place(tc, before);
    final end = change ? place(tc, before, from: at) : at;
    final insert = change ? str(fresh(local: true, min: min)) : '';
    final typed = before.replaceRange(at, end, insert);
    // Often what was just typed is selected, or the caret follows it.
    final own = tc.draw(booleans(p: 0.4));
    final base = own ? at : place(tc, typed);
    final extent = own
        ? at + insert.length
        : tc.draw(booleans())
        ? base
        : place(tc, typed);
    final what = 'type ${show(typed)} [$base, $extent] on ${show(before)}';
    final event = Typed(typed, base, extent, drawn: drawn, from: before);
    if (mayType || typed == before) {
      if (detached) {
        final prior = s;
        field = typed;
        expect(feed(event, what), isEmpty, reason: why);
        expect(s.text, prior.text, reason: why);
        if (typed != before && typed != prior.text) {
          expect(s.kept, contains(typed), reason: why);
        }
        return;
      }
      final cut = before.substring(at, end).runes.toList();
      kept.addAll(insert.runes);
      kept.removeAll(cut);
      removed.addAll(cut);
      field = typed;
      final prior = s;
      feed(event, what);
      // A field that was up to date is taken at its word.
      if (current) {
        expectTyping(prior, s, typed, base, extent, why);
      }
      if (own) {
        expect(
          s.text.substring(s.selBase, s.selExtent),
          insert,
          reason: 'what was typed is not what is selected: $why',
        );
      }
    } else {
      final was = [s.text, s.selBase, s.selExtent];
      final copies = s.kept;
      final sent = feed(event, what);
      expect([s.text, s.selBase, s.selExtent], was, reason: 'read only: $why');
      expect(s.kept, copies, reason: 'read only: $why');
      expect(sent, isEmpty, reason: why);
    }
  }

  /// The core says how the note stands, as it does with every snapshot.
  void tell({bool remote = false}) => inbox.add((CoreDoc(core.say()), remote));

  /// The other author changes the core's text.
  void remote() {
    final now = core.revisions.last;
    final at = tc.draw(integers(min: 0, max: now.length));
    final end = tc.draw(integers(min: at, max: now.length));
    final runes = fresh(local: false);
    trail.add('remote $at $end ${show(str(runes))}');
    core.remote(at, end, runes);
    tell(remote: true);
  }

  /// The core takes the edit on the wire, or refuses it: for want of
  /// permission when there is none, and for [kind] when that is given.
  void integrate({String? kind}) {
    final edit = wire;
    if (edit == null) return;
    wire = null;
    final refusal = core.editable ? kind : 'permission';
    if (refusal != null) {
      trail.add('core refuses ${edit.seq}: $refusal');
      inbox.add((
        EditRefused(edit.seq, refusal, 'no ($refusal)', core.say()),
        false,
      ));
    } else {
      trail.add('core takes ${edit.seq}');
      core.edit(edit.base, edit.text, edit.token);
      inbox.add((CoreDoc(core.say(), answersSeq: edit.seq), false));
    }
  }

  /// The editor hears the next thing the core said.
  void deliver() {
    if (inbox.isEmpty) return;
    final (event, remote) = inbox.removeFirst();
    final before = s;
    final low = before.selBase < before.selExtent
        ? before.selBase
        : before.selExtent;
    final selected = before.text.substring(
      low,
      before.selBase + before.selExtent - low,
    );
    // What the editor must take the text of, and what it had that the
    // text no longer has.
    void take(Doc doc, String had) {
      gone.addAll(had.runes.toSet().difference(doc.text.runes.toSet()));
      kept.removeAll(gone);
      taken = doc;
    }

    final awaited = unanswered;
    switch (event) {
      case CoreDoc(:final doc, :final answersSeq):
        told = doc;
        barred = false;
        if (awaited == null) {
          take(doc, taken?.text ?? '');
        } else if (answersSeq == awaited.seq) {
          take(doc, '${taken?.text}${awaited.text}');
          unanswered = null;
        }
        final sent = feed(
          event,
          'hear r${doc.revision} ${show(doc.text)} answering $answersSeq',
        );
        if (awaited != null && unanswered == awaited) {
          // Not the answer: only the facts are news.
          expect(sent, isEmpty, reason: why);
          expect(
            [s.text, s.selBase, s.selExtent],
            [before.text, before.selBase, before.selExtent],
            reason: 'changed while waiting for an answer: $why',
          );
        }
        // The other person's edit is no receipt for this device's: a
        // note that was saved is not said to be more than it was.  (A
        // label that said something else, that the note could not be
        // edited or that its text was not shared, said nothing of what
        // had been acknowledged, and what is said after it is held to
        // the core's facts by [check].)
        if (remote && before.label.startsWith('Saved')) {
          expect(
            claim(s.label),
            lessThanOrEqualTo(claim(before.label)),
            reason: 'was "${before.label}": $why',
          );
        }
      case EditRefused(seq: final n, :final kind, :final doc):
        if (doc == null) fail('the core always says how the note stands');
        expect(n, awaited?.seq, reason: why);
        told = doc;
        take(doc, taken?.text ?? '');
        unanswered = null;
        barred = kind == 'permission';
        standing = true;
        final base = core.revisions[awaited!.base].map((cell) => cell.rune);
        refusedDraft = kind != 'base' && before.text != str(base)
            ? before.text
            : null;
        final sent = feed(event, 'hear refusal of $n: $kind');
        expect(sent, isEmpty, reason: why);
        // The text is kept, and the status says why it is not shared.
        if (sent.isEmpty && s.text != doc.text) {
          expect(
            s.label,
            kind == 'size'
                ? 'Too long to share: shorten it'
                : kind == 'permission'
                ? 'Not shared: you can no longer edit this note'
                : 'Not shared: no ($kind)',
            reason: why,
          );
        }
      case Typed() ||
          Drawn() ||
          Undo() ||
          Redo() ||
          Stopped() ||
          SendAgain() ||
          Discard() ||
          Opened() ||
          Closed():
        fail('the core says no such thing');
    }
    // A run of the person's own letters that was selected and is still
    // together is still exactly what is selected, the same way round.
    if (selected.isNotEmpty &&
        selected.runes.every(isLocal) &&
        s.text.contains(selected)) {
      final at = s.text.indexOf(selected);
      final other = at + selected.length;
      expect(
        [s.selBase, s.selExtent],
        before.selBase < before.selExtent ? [at, other] : [other, at],
        reason: 'selection of ${show(selected)} moved: $why',
      );
    }
  }

  void receipt() {
    if (core.revision == 0) return;
    // For any revision: one of this device's, the other author's or one
    // that was acknowledged before.
    final revision = tc.draw(integers(min: 1, max: core.revision));
    final history = tc.draw(booleans(p: 0.3));
    trail.add('receipt r$revision history=$history');
    core.receipt(revision, history: history);
    tell();
  }

  void permit(bool value) {
    trail.add('editable=$value');
    core.editable = value;
    tell();
  }

  /// A peer refuses what the core offers it, or stops refusing.
  void peer(String? reason) {
    trail.add('peer says $reason');
    core.refused = reason;
    tell();
  }

  void reopen() {
    final before = s;
    feed(const Closed(), 'close');
    expect(s.open, isFalse, reason: why);
    feed(const Opened(), 'open');
    draw();
    expect(s.open, isTrue, reason: why);
    expect(
      [s.text, s.selBase, s.selExtent, s.label],
      [before.text, before.selBase, before.selExtent, before.label],
      reason: why,
    );
  }

  /// Lets everything on the wire arrive, with no more refusals.
  void settle() {
    while (wire != null || inbox.isNotEmpty) {
      integrate();
      deliver();
    }
    draw();
  }
}

Doc doc(
  String text,
  int revision, {
  bool saved = true,
  bool pending = false,
  int shared = 0,
  int retained = 0,
  bool editable = true,
  String? refused,
  String? lastEdit,
}) => Doc(
  chat: '#dev',
  id: 'notes',
  from: 0,
  title: 'Meetup notes',
  editors: const ['will', 'mira'],
  text: text,
  revision: revision,
  saved: saved,
  pending: pending,
  shared: shared,
  retained: retained,
  editable: editable,
  refused: refused,
  lastEdit: lastEdit,
);

/// Feeds [events] one after another; every step may send with the next
/// unused number.  Returns the last state and everything sent.
(NotesSync, List<(int, int, String)>) run(
  List<NotesEvent> events, {
  NotesSync? from,
  int seq = 1,
}) {
  var s = from ?? NotesSync(chat: '#dev', id: 'notes');
  final sent = <(int, int, String)>[];
  // The core says what has changed since its last word, as one change.
  var last = s.facts;
  Doc? said(Doc? doc) {
    final was = last;
    if (doc == null || was == null) return last = doc ?? last;
    return last = Doc(
      chat: doc.chat,
      id: doc.id,
      title: doc.title,
      editors: doc.editors,
      text: doc.text,
      revision: doc.revision,
      saved: doc.saved,
      pending: doc.pending,
      shared: doc.shared,
      retained: doc.retained,
      editable: doc.editable,
      refused: doc.refused,
      lastEdit: doc.lastEdit,
      from: was.revision,
      splices: [if (was.text != doc.text) diff(was.text, doc.text)],
    );
  }

  for (final given in events) {
    final e = switch (given) {
      CoreDoc(:final doc, :final answersSeq) => CoreDoc(
        said(doc) ?? doc,
        answersSeq: answersSeq,
      ),
      EditRefused(:final seq, :final kind, :final reason, :final doc) =>
        EditRefused(seq, kind, reason, said(doc)),
      _ => given,
    };
    final n = seq + sent.length;
    final step = notesStep(s, e, seq: n, token: 't$n');
    s = step.state;
    sent.addAll([for (final e in step.effects) (e.seq, e.base, e.text)]);
  }
  return (s, sent);
}

void main() {
  property(
    'typing and remote edits in any order lose and double nothing',
    (tc) {
      final r = Run(tc);
      final steps = tc.draw(integers(min: 1, max: 40));
      for (var i = 0; i < steps; i++) {
        // Mostly the screen keeps up; sometimes it is typed into first.
        if (tc.draw(booleans(p: 0.7))) r.draw();
        switch (tc.draw(integers(min: 0, max: 18))) {
          case 0 || 1 || 2:
            r.type(change: true);
          case 3:
            r.type(change: false);
          case 4 || 5:
            r.remote();
          case 6 || 7:
            r.integrate();
          case 8:
            const kinds = [
              'base',
              'permission',
              'size',
              'unknown_document',
              '',
            ];
            r.integrate(kind: kinds[tc.draw(integers(min: 0, max: 4))]);
          case 9 || 10 || 11:
            r.deliver();
          case 12:
            r.receipt();
          case 13:
            r.permit(tc.draw(booleans(p: 0.6)));
          case 14:
            r.peer(tc.draw(booleans()) ? 'peer is full' : null);
          case 15:
            r.tell();
          case 16:
            r.feed(const SendAgain(), 'retry');
          case 17:
            r.feed(const Discard(), 'discard');
          default:
            r.reopen();
        }
      }
      // In the end, with permission and one more keystroke to offer again
      // what was refused, both sides hold the same text.
      r.permit(true);
      r.peer(null);
      r.settle();
      r.type(change: true, min: 1);
      r.settle();
      expect(r.s.text, r.core.text, reason: r.why);
      final runes = r.core.text.runes.toList();
      expect(runes.toSet().length, runes.length, reason: r.why);
      expect(runes.toSet().containsAll(r.kept), isTrue, reason: r.why);
      expect(runes.where(r.removed.contains), isEmpty, reason: r.why);
      expect(r.s.label, startsWith('Saved on this device'), reason: r.why);
    },
    testCases: const int.fromEnvironment('CASES_SYNC', defaultValue: 5000),
  );

  test('a refused edit stays the change it was to the text it was typed on, '
      'whatever the note does meanwhile', () {
    // "X" is in flight when the other person adds "R"; the edit is
    // refused, and then they remove "R" again.
    final (refused, first) = run([
      CoreDoc(doc('ab', 1)),
      const Typed('aXb', 2, 2),
      CoreDoc(doc('aRb', 2)),
      EditRefused(1, '', 'the disk is full', doc('aRb', 2)),
    ]);
    expect(first, [(1, 1, 'aXb')]);
    expect([refused.text, refused.base, refused.revision], ['aXb', 'ab', 1]);
    final (s, again) = run([CoreDoc(doc('ab', 3))], from: refused, seq: 2);
    expect(s.text, 'aXb');
    // Refused text waits for the person to ask, and is then sent as
    // the change it was: the core merges it with what happened since.
    expect(again, isEmpty);
    expect(run([const SendAgain()], from: s, seq: 2).$2, [(2, 1, 'aXb')]);
  });

  test('text the person deleted does not come back when the core orders a tie '
      'differently', () {
    // "LM" goes where the other person puts "R"; the core puts "R"
    // first.  Meanwhile "M" has been deleted and not yet sent.
    final (s, sent) = run([
      CoreDoc(doc('ab', 1)),
      const Typed('aLMb', 3, 3),
      const Typed('aLb', 2, 2),
      CoreDoc(doc('aRb', 2)),
      CoreDoc(doc('aRLMb', 3, pending: true), answersSeq: 1),
    ]);
    expect(s.text, 'aRLb');
    expect([s.selBase, s.selExtent], [3, 3]);
    expect(sent, [(1, 1, 'aLMb'), (2, 3, 'aRLb')]);
  });

  test('a selection survives the other person adding a line (W04)', () {
    const mine = 'Bring extension cord';
    final (s, sent) = run([
      const Opened(),
      CoreDoc(doc('', 0)),
      const Typed(mine, 6, 15),
      CoreDoc(doc(mine, 1, pending: true), answersSeq: 1),
      CoreDoc(doc('$mine\nMeet at six', 2, pending: true)),
    ]);
    expect(sent, [(1, 0, mine)]);
    expect(s.text, 'Bring extension cord\nMeet at six');
    expect(s.text.substring(s.selBase, s.selExtent), 'extension');
    expect(s.label, 'Saved on this device · Waiting to sync');
  });

  test('text arriving where the caret is goes after what was just typed', () {
    // Both add to the end of the same text before either hears.
    final (s, sent) = run([
      CoreDoc(doc('a', 0)),
      const Typed('a mine', 6, 6),
      CoreDoc(doc('a theirs mine', 2), answersSeq: 1),
    ]);
    // The core's order is the core's to choose.
    expect(s.text, 'a theirs mine');
    expect([s.selBase, s.selExtent], [13, 13]);
    expect(sent.length, 1);
    // With nothing in flight the person's text goes first.
    final (t, _) = run([
      CoreDoc(doc('a', 0, editable: false)),
      CoreDoc(doc('a', 0)),
      const Typed('a', 1, 1),
      CoreDoc(doc('a theirs', 1)),
    ]);
    expect(t.text, 'a theirs');
    expect([t.selBase, t.selExtent], [1, 1]);
  });

  test('typing into a field that has not caught up removes nothing', () {
    // Two changes arrive and, before the screen shows either, the
    // person deletes a letter between them.
    final (behind, _) = run([
      const Opened(),
      CoreDoc(doc('abc', 1)),
      const Drawn(1),
      CoreDoc(doc('Xabc', 2)),
      CoreDoc(doc('XabcY', 3)),
    ]);
    final (s, sent) = run([
      const Typed('ac', 1, 1, drawn: 1, from: 'abc'),
    ], from: behind);
    expect(s.text, 'XacY');
    expect([s.selBase, s.selExtent], [2, 2]);
    expect(sent, [(1, 3, 'XacY')]);
    // And again before it is drawn: the field now holds "ac".
    final (again, _) = run([
      const Typed('ac!', 3, 3, drawn: 1, from: 'ac'),
    ], from: s);
    expect(again.text, 'Xac!Y');
    expect([again.selBase, again.selExtent], [4, 4]);
    // Drawn part of the way: it showed the first change and not the
    // second.
    final (part, _) = run([
      const Opened(),
      CoreDoc(doc('abc', 1)),
      CoreDoc(doc('Xabc', 2)),
      const Drawn(2),
      CoreDoc(doc('XabcY', 3)),
      const Typed('Xbc', 1, 1, drawn: 2, from: 'Xabc'),
    ]);
    expect(part.text, 'XbcY');
  });

  test('what is typed while an edit is in flight goes out as one edit', () {
    final (waiting, first) = run([
      CoreDoc(doc('', 0)),
      const Typed('a', 1, 1),
      const Typed('ab', 2, 2),
      const Typed('abc', 3, 3),
    ]);
    expect(first, [(1, 0, 'a')]);
    expect(waiting.label, 'Saving…');
    final (s, second) = run(
      [CoreDoc(doc('a', 1), answersSeq: 1)],
      from: waiting,
      seq: 2,
    );
    expect(second, [(2, 1, 'abc')]);
    expect(s.text, 'abc');
    expect(s.label, 'Saving…');
  });

  test('a snapshot that is not the answer changes the facts only', () {
    final (s, sent) = run([
      CoreDoc(doc('one', 1)),
      const Typed('one!', 4, 4),
      CoreDoc(doc('one two', 2, editable: false), answersSeq: 7),
    ]);
    expect(s.text, 'one!');
    expect([s.base, s.revision, s.sent?.seq], ['one', 1, 1]);
    expect(s.editable, isFalse);
    expect(sent, [(1, 1, 'one!')]);
    // The answer has the other person's text and this device's.
    final (done, more) = run(
      [CoreDoc(doc('one! two', 3), answersSeq: 1)],
      from: s,
      seq: 2,
    );
    expect(done.text, 'one! two');
    expect(done.label, 'Saved on this device');
    expect(more, isEmpty);
  });

  test('a refused edit keeps its text and is offered again when it changes '
      'or the person asks', () {
    final (refused, first) = run([
      CoreDoc(doc('', 0)),
      const Typed('keep me', 7, 7),
      EditRefused(1, 'unknown_document', 'unknown document', doc('', 0)),
    ]);
    expect(first.length, 1);
    expect(refused.text, 'keep me');
    expect(refused.label, 'Not shared: unknown document');
    // What the core says of the note next is no reason to ask again,
    // new revision or not; another keystroke is, and the person's word.
    final (same, none) = run([CoreDoc(doc('', 0))], from: refused, seq: 2);
    expect(none, isEmpty);
    expect(same.label, 'Not shared: unknown document');
    final (_, byTyping) = run(
      [const Typed('keep me!', 8, 8)],
      from: same,
      seq: 2,
    );
    expect(byTyping, [(2, 0, 'keep me!')]);
    final (merged, byRevision) = run(
      [CoreDoc(doc('X', 1))],
      from: same,
      seq: 2,
    );
    expect(merged.text, 'keep me');
    expect(byRevision, isEmpty);
    expect(merged.label, 'Not shared: unknown document');
    final (asked, byAsking) = run([const SendAgain()], from: merged, seq: 2);
    expect(byAsking, [(2, 0, 'keep me')]);
    expect(asked.label, 'Saving…');
    // A refusal of anything else changes nothing.
    final (other, _) = run([EditRefused(7, '', 'no', doc('', 9))], from: asked);
    expect(other.label, 'Saving…');
    expect([other.sent?.seq, other.revision], [2, 0]);
    // Taking the text back leaves nothing refused.
    final (undone, _) = run([const Typed('', 0, 0)], from: same, seq: 2);
    expect(undone.label, 'Saved on this device');
  });

  test('a draft whose base is gone is kept beside the note and never sent', () {
    final (once, first) = run([
      CoreDoc(doc('a', 1)),
      const Typed('ab', 2, 2),
      EditRefused(1, 'base', 'base unavailable', doc('ac', 5)),
    ]);
    expect(
      [once.text, once.kept],
      [
        'ac',
        ['ab'],
      ],
    );
    expect(first, [(1, 1, 'ab')]);
    expect(once.label, 'Saved on this device');
    for (final event in [
      CoreDoc(doc('ac', 5)),
      CoreDoc(doc('ac', 6)),
      const SendAgain(),
    ]) {
      expect(run([event], from: once, seq: 2).$2, isEmpty);
    }
    // What is typed next is a change to the note.
    final (more, typed) = run([const Typed('acd', 3, 3)], from: once, seq: 2);
    expect(typed, [(2, 5, 'acd')]);
    expect(more.kept, ['ab']);
  });

  test('without permission the text is kept and nothing is published', () {
    final (s, sent) = run([
      CoreDoc(doc('a', 1)),
      const Typed('ab', 2, 2),
      // The core still says the note may be edited, and refuses.
      EditRefused(1, 'permission', 'no permission', doc('a', 1)),
      const Typed('abc', 3, 3),
    ]);
    expect(sent, [(1, 1, 'ab')]);
    expect(s.text, 'ab');
    expect(s.editable, isFalse);
    expect(s.label, 'Not shared: you can no longer edit this note');
    // It stays so while the core says the note is read only, whatever
    // else changes.
    final (still, none) = run(
      [CoreDoc(doc('Xa', 2, editable: false))],
      from: s,
      seq: 2,
    );
    expect(none, isEmpty);
    expect(still.text, 'ab');
    expect(still.label, 'Not shared: you can no longer edit this note');
    // Permission given back, the person can ask again.
    final (back, late) = run([CoreDoc(doc('Xa', 2))], from: still, seq: 2);
    expect(late, isEmpty);
    expect(back.stuck, isTrue);
    expect(run([const SendAgain()], from: back, seq: 2).$2, [(2, 1, 'ab')]);
  });

  test('a matching peer deletion does not settle a refused cut', () {
    final (refused, sent) = run([
      CoreDoc(doc('r', 1)),
      const Typed('', 0, 0),
      EditRefused(
        1,
        'permission',
        'permission denied',
        doc('r', 1, editable: false),
      ),
      CoreDoc(doc('', 2, editable: false)),
    ]);
    expect(sent, [(1, 1, '')]);
    expect(refused.label, 'Not shared: you can no longer edit this note');
    expect(refused.unsentDraft, isTrue);
    final (back, more) = run([CoreDoc(doc('', 2))], from: refused, seq: 2);
    expect(more, isEmpty);
    expect(run([const SendAgain()], from: back, seq: 2).$2, [(2, 1, '')]);
  });

  test('a text too long to share is not sent until it is shorter', () {
    final most = 'é' * (maxDraft ~/ 2);
    final (fits, sent) = run([CoreDoc(doc('', 0)), Typed(most, 0, 0)]);
    expect(sent, [(1, 0, most)]);
    expect(fits.label, 'Saving…');
    final (long, none) = run([CoreDoc(doc('', 0)), Typed('${most}a', 0, 0)]);
    expect(none, isEmpty);
    expect(long.text, '${most}a');
    expect(long.label, 'Too long to share: shorten it');
    expect(run([Typed(most, 0, 0)], from: long).$2, [(1, 0, most)]);
    // A text that merged into a longer one can be shortened, though
    // what is left is still too long, and not lengthened.
    final (merged, _) = run([CoreDoc(doc('${most}abc', 1))]);
    expect(run([Typed('${most}ab', 0, 0)], from: merged).$2.length, 1);
    final (grown, more) = run([Typed('${most}abcd', 0, 0)], from: merged);
    expect(more, isEmpty);
    expect(grown.label, 'Too long to share: shorten it');
    // When it is the core that finds it too long, it is not asked again
    // about the same text.
    final (refused, first) = run([
      CoreDoc(doc('', 0)),
      const Typed('abc', 3, 3),
      EditRefused(1, 'size', 'note edit too large', doc('', 0)),
      CoreDoc(doc('', 0, pending: true)),
    ]);
    expect(first.length, 1);
    expect(refused.label, 'Too long to share: shorten it');
    expect(run([const Typed('ab', 2, 2)], from: refused, seq: 2).$2, [
      (2, 0, 'ab'),
    ]);
  });

  test('a read-only note takes a selection and no typing', () {
    final (s, sent) = run([
      CoreDoc(doc('fixed', 3, editable: false)),
      const Typed('fixed and more', 14, 14),
      const Typed('fixed', 1, 4),
    ]);
    expect(sent, isEmpty);
    expect(s.text, 'fixed');
    expect([s.selBase, s.selExtent], [1, 4]);
    expect(s.label, 'Read only');
    // Before the core has shown the note there is nothing to type into.
    final (unknown, none) = run([const Typed('early', 5, 5)]);
    expect(none, isEmpty);
    expect(unknown.text, '');
    expect(unknown.label, 'Opening…');
  });

  test('losing permission keeps what was typed and publishes nothing', () {
    final (s, sent) = run([
      CoreDoc(doc('', 0)),
      const Typed('a', 1, 1),
      const Typed('ab', 2, 2),
      CoreDoc(doc('a', 1, editable: false), answersSeq: 1),
    ]);
    expect(sent.length, 1);
    expect(s.text, 'ab');
    expect(s.label, 'Not shared: you can no longer edit this note');
    final (again, late) = run([CoreDoc(doc('a', 1))], from: s, seq: 2);
    expect(late, [(2, 1, 'ab')]);
    expect(again.label, 'Saving…');
  });

  test('the label says what the facts say and no more', () {
    String label(Doc d, {NotesSync? from}) =>
        run([CoreDoc(d)], from: from).$1.label;
    expect(label(doc('', 0)), 'Saved on this device');
    expect(
      label(doc('', 0, saved: false)),
      'Not shared · Editing a separate copy',
    );
    expect(
      label(doc('x', 4, pending: true)),
      'Saved on this device · Waiting to sync',
    );
    expect(
      label(doc('x', 4, pending: true, shared: 3, retained: 3)),
      'Saved on this device · Waiting to sync',
    );
    expect(
      label(doc('x', 4, shared: 4)),
      'Saved on this device · Shared with a peer',
    );
    expect(label(doc('x', 4, retained: 4)), 'Saved on this device · Retained');
    expect(
      label(doc('x', 4, shared: 4, retained: 3)),
      'Saved on this device · Shared with a peer',
    );
    expect(
      label(doc('x', 4, shared: 3, retained: 4)),
      'Saved on this device · Shared with a peer · Retained',
    );
    expect(label(doc('x', 4, shared: 4, editable: false)), 'Read only');
    expect(
      label(doc('x', 4, pending: true, shared: 2, refused: 'peer is full')),
      'Not shared: peer is full',
    );
    expect(
      label(doc('x', 4, shared: 4, retained: 4, refused: 'peer is full')),
      'Not shared: peer is full',
    );
  });

  test('the label needs no memory of this device\'s edits', () {
    // A machine that has just started, as after a restart, says what
    // one that saw every edit says.
    final facts = doc('ab', 2, pending: true, shared: 1, retained: 1);
    final (old, _) = run([
      CoreDoc(doc('', 0)),
      const Typed('a', 1, 1),
      CoreDoc(doc('a', 1, pending: true), answersSeq: 1),
      const Typed('ab', 2, 2),
      CoreDoc(facts, answersSeq: 2),
    ]);
    final (started, _) = run([CoreDoc(facts)]);
    expect(old.label, 'Saved on this device · Waiting to sync');
    expect(started.label, old.label);
  });

  test('the other person editing is not a receipt for this device', () {
    final (s, _) = run([
      CoreDoc(doc('', 0)),
      const Typed('a', 1, 1),
      CoreDoc(doc('a', 1, pending: true), answersSeq: 1),
      CoreDoc(doc('ab', 2, pending: true)),
    ]);
    expect(s.text, 'ab');
    expect(s.label, 'Saved on this device · Waiting to sync');
  });

  test('half a character is never kept or sent', () {
    final half = String.fromCharCode(0xD83D);
    final (s, sent) = run([CoreDoc(doc('', 0)), Typed('a$half', 2, 2)]);
    expect(s.text, 'a�');
    expect(sent, [(1, 0, 'a�')]);
  });
}
