// The editor of a shared note (notesStep) against a core that keeps
// characters with identities and tombstones, compares a draft with its
// base as the reference does or by any shortest script, says what
// changed in splices as the real one does, and has another author.
// Texts repeat characters and lines, so the oracle is the identity of
// unique markers, convergence, and exact equality when nobody else
// edits.  The model is the first independent reviewer's, with the
// core's splices, skipped snapshots, undoing and a field that is drawn
// late added.
//
// A draft is the whole text, so the core has to work out what the
// person changed, and where a text repeats it can take a character
// that was kept for one removed and typed again.  If the other author
// removed that character meanwhile, it comes back.  That is the real
// core's behaviour too (notes_real_test.dart), and no editor can
// prevent it while an edit is a text: the model counts it
// ([Core.moved]) rather than hide it by having the core prefer the
// script that keeps the markers.

import 'dart:collection';
import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/note_text.dart' show draftSplices;
import 'package:lalia/core/notes.dart' show Splice, diff;
import 'package:lalia/core/protocol.dart' show Doc;
import 'package:lalia/ui/notes_sync.dart';

import 'support/hegel.dart';
import 'support/notes.dart';

class Cell {
  Cell(this.rune, this.born);
  final int rune;
  final int born;

  /// The revision that removed it.
  int? died;
  bool get removed => died != null;
  bool at(int revision) =>
      born <= revision && (died ?? revision + 1) > revision;
}

String str(Iterable<int> runes) => String.fromCharCodes(runes);

bool isMarker(int r) => (r >= 0xE000 && r < 0xF900) || r >= 0xF0000;
bool isLocalMarker(int r) =>
    (r >= 0xE000 && r < 0xF000) || (r >= 0xF0000 && r < 0x100000);
Set<int> markers(String s) => s.runes.where(isMarker).toSet();

String show(Object? value) => jsonEncode(value).runes.map((r) {
  if (!isMarker(r)) return str([r]);
  if (r >= 0x100000) return '<R${r - 0x100000}>';
  if (r >= 0xF0000) return '<L${r - 0xF0000}>';
  if (r >= 0xF000) return '<r${r - 0xF000}>';
  return '<l${r - 0xE000}>';
}).join();

bool parts(String s, int i) =>
    i > 0 &&
    i < s.length &&
    (s.codeUnitAt(i - 1) & 0xFC00) == 0xD800 &&
    (s.codeUnitAt(i) & 0xFC00) == 0xDC00;

class Core {
  Core(this.tc, {required this.reference});
  final TestCase tc;

  /// Whether a draft is compared as the reference core compares it, or
  /// by any shortest script.
  final bool reference;

  /// Characters that an edit removed and put in again, because that is
  /// how the core read a draft that had kept them.
  final Set<int> moved = {};
  final List<Cell> cells = [];
  final List<List<Cell>> revisions = [[]];
  String? lastEdit;
  bool editable = true;
  bool pending = false;
  int shared = 0;
  int lastLocal = 0;

  int get revision => revisions.length - 1;
  String get text => str(revisions.last.map((c) => c.rune));

  /// The revision the last snapshot showed, or null before any.
  int? told;

  /// A snapshot's word on the note: with what has changed since the
  /// snapshot before, character by character as the core knows it.
  Doc say() {
    final from = told ?? revision;
    final splices = <Splice>[];
    var at = 0;
    for (final c in cells) {
      final unit = str([c.rune]);
      final was = c.at(from);
      final now = c.at(revision);
      if (now && !was) splices.add(Splice(at, 0, unit));
      if (was && !now) splices.add(Splice(at, unit.length, ''));
      if (now) at += unit.length;
    }
    told = revision;
    return Doc(
      chat: '#dev',
      id: 'notes',
      title: 'Notes',
      text: text,
      revision: revision,
      saved: true,
      pending: pending,
      shared: shared,
      retained: 0,
      editable: editable,
      editors: const ['will', 'mira'],
      from: from,
      splices: splices,
      lastEdit: lastEdit,
    );
  }

  void commit() => revisions.add([
    for (final c in cells)
      if (!c.removed) c,
  ]);

  void remove(Cell c) => c.died ??= revision + 1;

  List<Cell> insert(Cell? anchor, List<int> runes, int seen) {
    var at = anchor == null ? 0 : cells.indexOf(anchor) + 1;
    var unseen = 0;
    while (at + unseen < cells.length && cells[at + unseen].born > seen) {
      unseen++;
    }
    at += tc.draw(integers(min: 0, max: unseen));
    final made = [for (final r in runes) Cell(r, revision + 1)];
    cells.insertAll(at, made);
    return made;
  }

  /// Null when taken, else the error kind.
  String? edit(int base, String draft, String token) {
    if (!editable) return 'permission';
    if (token == lastEdit) return 'edit_token';
    if (base < 0 || base > revision) return 'base';
    final a = revisions[base];
    final b = draft.runes.toList();
    final gone = <int>{};
    final put = <int>{};
    var changed = false;
    if (reference) {
      // The reference's script, made to the characters of the base.
      final now = [...a];
      for (final c in draftSplices(str(a.map((c) => c.rune)), draft)) {
        var i = 0;
        for (var units = 0; units < c.at; i++) {
          units += str([now[i].rune]).length;
        }
        var end = i;
        for (var units = 0; units < c.delete; end++) {
          units += str([now[end].rune]).length;
        }
        for (final cell in now.sublist(i, end)) {
          remove(cell);
          gone.add(cell.rune);
        }
        final anchor = end > 0 ? now[end - 1] : null;
        final made = insert(anchor, c.insert.runes.toList(), base);
        put.addAll(c.insert.runes);
        now.replaceRange(i, end, made);
        changed = changed || !c.isEmpty;
      }
    } else {
      // Any shortest script: every choice between equal ones is drawn.
      final n = a.length;
      final m = b.length;
      final l = List.generate(n + 1, (_) => List.filled(m + 1, 0));
      for (var i = n - 1; i >= 0; i--) {
        for (var j = m - 1; j >= 0; j--) {
          l[i][j] = a[i].rune == b[j]
              ? l[i + 1][j + 1] + 1
              : (l[i + 1][j] > l[i][j + 1] ? l[i + 1][j] : l[i][j + 1]);
        }
      }
      var i = 0;
      var j = 0;
      Cell? anchor;
      var run = <int>[];
      void flush() {
        if (run.isEmpty) return;
        insert(anchor, run, base);
        put.addAll(run);
        run = [];
        changed = true;
      }

      while (i < n || j < m) {
        final options = [
          if (i < n &&
              j < m &&
              a[i].rune == b[j] &&
              l[i][j] == l[i + 1][j + 1] + 1)
            0,
          if (i < n && l[i + 1][j] == l[i][j]) 1,
          if (j < m && l[i][j + 1] == l[i][j]) 2,
        ];
        switch (options[tc.draw(integers(min: 0, max: options.length - 1))]) {
          case 0:
            flush();
            anchor = a[i];
            i++;
            j++;
          case 1:
            flush();
            remove(a[i]);
            gone.add(a[i].rune);
            changed = true;
            anchor = a[i];
            i++;
          default:
            run.add(b[j]);
            j++;
        }
      }
      flush();
    }
    moved.addAll(gone.intersection(put).where(isMarker));
    lastEdit = token;
    if (changed) {
      commit();
      pending = true;
      lastLocal = revision;
    }
    return null;
  }

  /// Returns the runes it removed.
  List<int> remote(int at, int end, List<int> runes) {
    final now = revisions.last;
    final cut = [for (final c in now.sublist(at, end)) c.rune];
    now.sublist(at, end).forEach(remove);
    insert(at == 0 ? null : now[at - 1], runes, revision);
    commit();
    return cut;
  }
}

const commons = <List<int>>[
  [0x61],
  [0x61],
  [0x62],
  [0x20],
  [0x0A],
  [0x0A],
  [0x0D, 0x0A],
  [0x1F600],
  [0x65, 0x301],
  [0x2D, 0x20, 0x5B, 0x20, 0x5D, 0x20],
  [0x78],
];

class Run {
  Run(
    this.tc, {
    required this.others,
    required bool reference,
    this.minimal = true,
  }) : core = Core(tc, reference: reference) {
    // A note that already has repeated text in it.
    for (var n = tc.draw(integers(min: 0, max: 3)); n > 0; n--) {
      core.remote(core.revisions.last.length, core.revisions.last.length, [
        for (var k = tc.draw(integers(min: 1, max: 4)); k > 0; k--)
          ...commons[tc.draw(integers(min: 0, max: commons.length - 1))],
      ]);
    }
    tell();
    feed(const Opened(), 'open');
  }

  final TestCase tc;
  final bool others;
  final bool minimal;
  final Core core;
  NotesSync s = NotesSync(chat: '#dev', id: 'notes');
  String field = '';
  int drawn = 0;
  SendEdit? wire;
  final Queue<NotesEvent> inbox = Queue();
  int seq = 1;
  final Set<String> tokens = {};
  SendEdit? unanswered;
  Doc? told;
  bool barred = false;
  bool standing = false;
  bool remoteEver = false;

  /// Markers that must be in the editor; that the person cut; that the
  /// other author must still have in the core; that the other author
  /// removed from the core.
  final Set<int> mine = {};
  final Set<int> cut = {};
  final Set<int> theirs = {};
  final Set<int> dead = {};

  /// Markers that are no longer followed.
  final Set<int> loose = {};
  int? caretMark;
  int _next = 0;
  final List<String> trail = [];

  String get why =>
      '${trail.join('\n')}\n${show(s.toJson())}\ncore r${core.revision} ${show(core.text)}';

  List<int> chars({required bool local, int min = 0, int max = 3}) => [
    for (var n = tc.draw(integers(min: min, max: max)); n > 0; n--)
      if (tc.draw(booleans(p: 0.4)))
        (tc.draw(booleans(p: 0.25))
                ? (local ? 0xF0000 : 0x100000)
                : (local ? 0xE000 : 0xF000)) +
            _next++
      else
        ...commons[tc.draw(integers(min: 0, max: commons.length - 1))],
  ];

  int place(String t, {int from = 0}) {
    var i = tc.draw(integers(min: from, max: t.length));
    while (parts(t, i)) {
      i++;
    }
    return i;
  }

  // Undo changes the widget's generation before the editor hears Drawn.
  // Subsequent keys on that widget belong to its own detached draft.
  (int?, String)? copyField;

  List<SendEdit> feed(NotesEvent event, String what) {
    trail.add(what);
    for (final set in [mine, cut, theirs, dead]) {
      set.removeAll(loose);
    }
    final before = jsonEncode(s.toJson());
    final was = s;
    final step = notesStep(s, event, seq: seq, token: 'tok-$seq');
    expect(step.effects.every((e) => e.token == 'tok-$seq'), isTrue);
    expect(jsonEncode(s.toJson()), before, reason: 'input mutated: $why');
    s = step.state;
    expect(step.effects.length, lessThanOrEqualTo(1), reason: why);
    // A reply that separates a draft adopts the committed text. A key
    // from a stale field changes only its copy: the current field may
    // already have another edit (for example, an undo) on its way.
    final heard = event is CoreDoc || event is EditRefused;
    final detachedKey =
        event is Typed &&
        event.drawn != was.version &&
        (was.shown == null || event.drawn != was.drawn) &&
        event.text != event.from &&
        was.editable;
    if (detachedKey ||
        s.kept.length > was.kept.length ||
        (event is Typed && s.kept.lastOrNull != was.kept.lastOrNull) ||
        (heard &&
            was.text != s.text &&
            s.text == s.base &&
            was.kept.contains(was.text))) {
      final held = event is Typed ? event.text : was.text;
      trail.add('  kept ${show(held)}');
      apart++;
      if (event is Typed) {
        expectCopyKey(
          was,
          s,
          event,
          why,
          continuesCopy: copyField == (event.drawn, event.from),
        );
        expect([s.base, s.revision], [was.base, was.revision], reason: why);
      } else {
        expect(s.kept.toSet(), {...was.kept, held}, reason: why);
        final committed = told!;
        expect(
          [s.text, s.base, s.revision, s.sent],
          [committed.text, committed.text, committed.revision, null],
          reason: why,
        );
      }
      copyField = was.kept.contains(held)
          ? null
          : (event is Typed ? event.drawn : was.drawn, held);
      expect(step.effects, isEmpty, reason: why);
      final has = markers(s.text);
      final copy = markers(held);
      expect(copy.containsAll(mine.difference(has)), isTrue, reason: why);
      expect(copy.intersection(cut.intersection(has)), isEmpty, reason: why);
      // The active editor can still send its own markers.
      neverSend.addAll(copy.difference(has).where(isLocalMarker));
      mine.removeWhere((r) => !has.contains(r));
      cut.removeWhere(has.contains);
      plain = s.text;
    } else if (event is! Discard) {
      expect(s.kept, was.kept, reason: 'a kept text changed: $why');
    }
    if (event is Drawn ||
        event is Discard ||
        event is Typed && s.shown != null) {
      copyField = null;
    }
    for (final e in step.effects) {
      expect(unanswered, isNull, reason: 'two in flight: $why');
      expect(tokens.add(e.token), isTrue, reason: 'token reused: $why');
      expect(e.seq, seq, reason: why);
      expect(e.text, s.text, reason: why);
      expect(e.base, inInclusiveRange(0, core.revision), reason: why);
      expect(
        str(core.revisions[e.base].map((c) => c.rune)),
        s.base,
        reason: 'base revision is not the base text: $why',
      );
      expect(told?.editable, isTrue, reason: 'sent read-only: $why');
      expect(markers(e.text).intersection(neverSend), isEmpty, reason: why);
      for (final r in undoing ? const <int>{} : markers(e.text)) {
        expect(cut.contains(r), isFalse, reason: 'sent what was cut: $why');
      }
      wire = unanswered = e;
      standing = false;
    }
    seq += 1;
    check();
    return step.effects;
  }

  void check() {
    // An undo is checked once what it took back is known.
    if (undoing) return;
    final text = s.text;
    for (final o in [s.selBase, s.selExtent]) {
      expect(o, inInclusiveRange(0, text.length), reason: why);
      expect(parts(text, o), isFalse, reason: 'caret inside a pair: $why');
    }
    final runes = text.runes.where(isMarker).toList();
    expect(runes.toSet().length, runes.length, reason: 'doubled: $why');
    expect(
      mine.difference(runes.toSet()).map((r) => show(str([r]))),
      isEmpty,
      reason: 'typing lost: $why',
    );
    expect(runes.where(cut.contains), isEmpty, reason: 'cut came back: $why');
    expect(s.sent?.seq, unanswered?.seq, reason: why);
    if (started && !remoteEver) {
      // Nobody else: the editor is a plain text field, with its history.
      expect(text, plain, reason: 'changed with nobody else editing: $why');
    }

    final doc = told;
    if (doc == null) return;
    final label = s.label;
    final same = text == doc.text;
    if (label.contains('Saved') || label.contains('Shared')) {
      expect(unanswered, isNull, reason: 'label "$label": $why');
      expect(same, isTrue, reason: 'label "$label": $why');
    }
    if (label.contains('Shared')) {
      expect(doc.shared > 0 && !doc.pending, isTrue, reason: why);
    }
    if (label == 'Read only') {
      expect(doc.editable && !barred, isFalse, reason: why);
      if (unanswered == null) {
        expect(same, isTrue, reason: 'read only hides unsent text: $why');
      }
    }
    if (unanswered != null) expect(label, 'Saving…', reason: why);
    final quiet = wire == null && inbox.isEmpty;
    if (quiet) {
      expect(unanswered, isNull, reason: 'stuck in flight: $why');
      if (!same) {
        expect(
          label.startsWith('Not shared') || label.startsWith('Too long'),
          isTrue,
          reason: 'unsent text with label "$label": $why',
        );
        expect(
          standing || barred || !doc.editable,
          isTrue,
          reason: 'not converged and nothing refused: $why',
        );
      }
    }
  }

  String plain = '';

  /// Whether the step being checked takes back or remakes a change.
  bool undoing = false;
  bool started = false;

  /// Every text the person has made the note.
  final Set<String> texts = {};
  final Set<int> neverSend = {};

  /// What of the other author's text the person has taken out.
  final Set<int> took = {};

  /// How often the core brought back what the other author had cut.
  int undone = 0;

  void coreCheck() {
    for (final set in [mine, cut, theirs, dead]) {
      set.removeAll(loose);
    }
    final runes = core.text.runes.where(isMarker).toList();
    expect(runes.toSet().length, runes.length, reason: 'core doubled: $why');
    expect(
      theirs.difference(runes.toSet()).map((r) => show(str([r]))),
      isEmpty,
      reason: 'the other author\'s insertion was removed: $why',
    );
    // But for what the core took for typed again (see the top).
    undone += runes.where(dead.contains).where(core.moved.contains).length;
    expect(
      runes
          .where(dead.contains)
          .where((r) => !core.moved.contains(r))
          .map((r) => show(str([r]))),
      isEmpty,
      reason: 'the other author\'s deletion was undone: $why',
    );
  }

  void draw() {
    field = s.text;
    drawn = s.version;
    feed(Drawn(drawn), 'draw');
  }

  /// The person takes back their latest change, or makes it again.
  /// Whatever that does to their own text, it does nothing to what the
  /// other author wrote and the person left alone.
  void undo({required bool back}) {
    if (field != s.text) return;
    final was = markers(s.text);
    final text = s.text;
    final prior = s;
    undoing = true;
    feed(back ? const Undo() : const Redo(), back ? 'undo' : 'redo');
    // Cancelling the last change to the old base also uncovers
    // committed news. Check the two changes separately.
    final adopted = s.revision != prior.revision;
    if (adopted) {
      expect(prior.sent, isNull, reason: why);
      expect(
        [s.text, s.revision, s.sent],
        [told!.text, told!.revision, null],
        reason: why,
      );
    }
    final now = markers(adopted ? prior.base : s.text);
    final gone = was.difference(now);
    final back_ = now.difference(was);
    // Of the other author's text it touches only what the person took
    // out themselves, which from then on is followed no further.
    final hers = {
      ...gone,
      ...back_,
    }.where((r) => !isLocalMarker(r) && !loose.contains(r)).toSet();
    expect(
      took.containsAll(hers),
      isTrue,
      reason: 'undoing changed the other author\'s text: $why',
    );
    loose.addAll(hers);
    // What it puts back is the text that was taken out, if the core
    // had not heard of that, and then what the other author did to it
    // is done; or else new text like it.
    loose.addAll(back_.where(dead.contains));
    for (final set in [mine, cut, theirs, dead]) {
      set.removeAll(loose);
    }
    // What it took out or put back of the person's is as if typed.
    mine
      ..removeAll(gone)
      ..addAll(back_.where((r) => !loose.contains(r)));
    cut
      ..removeAll(back_)
      ..addAll(gone.where((r) => !loose.contains(r)));
    if (!s.editable) expect(s.text, text, reason: why);
    if (started && !remoteEver) {
      expect(texts.contains(s.text), isTrue, reason: 'never was: $why');
    }
    // The field has the new text at once; the state hears that it was
    // drawn later, or with the next key.
    field = plain = s.text;
    drawn = s.version;
    caretMark = null;
    undoing = false;
    check();
  }

  /// The person lets go of the texts kept beside the note, which
  /// changes nothing else.
  void discard() {
    final was = s;
    feed(const Discard(), 'discard');
    expect(s.kept, isEmpty, reason: why);
    expect([s.text, s.base, s.sent], [was.text, was.base, was.sent]);
  }

  void type(int kind) {
    final before = field;
    final current =
        before == s.text &&
        (drawn == s.version || drawn == s.drawn && s.shown != null);
    var caret = current ? s.selExtent : place(before);
    if (caret > before.length || parts(before, caret)) caret = place(before);
    String typed;
    int a;
    int b;
    switch (kind) {
      case 0: // Keys at the caret.
        final ins = str(chars(local: true, min: 1, max: 2));
        typed = before.replaceRange(caret, caret, ins);
        a = b = caret + ins.length;
      case 1: // Backspace.
        if (caret == 0) return;
        final from = parts(before, caret - 1) ? caret - 2 : caret - 1;
        typed = before.replaceRange(from, caret, '');
        a = b = from;
      case 2: // Select and replace, or paste.
        final from = place(before);
        final to = place(before, from: from);
        final ins = str(chars(local: true, max: 5));
        typed = before.replaceRange(from, to, ins);
        a = b = from + ins.length;
      case 3: // The whole text at once, as an input method may.
        typed = [
          before.replaceAll('\r\n', '\n'),
          before.replaceAll('a', 'ab'),
          before.replaceAll('- [ ] ', '- [x] '),
          before.replaceAll('\n', ''),
        ][tc.draw(integers(min: 0, max: 3))];
        a = b = place(typed);
      case 4: // Selection only.
        typed = before;
        a = place(typed);
        b = tc.draw(booleans()) ? a : place(typed);
      default: // Undo everything back to what the core last said.
        if (!current) return;
        typed = s.base;
        a = b = place(typed);
    }
    final what =
        'type#$kind ${show(typed)} [$a,$b] on ${show(before)}${current ? '' : ' (stale)'}';
    final event = Typed(typed, a, b, drawn: drawn, from: before);
    if (!s.editable && typed != before) {
      final was = [s.text, s.selBase, s.selExtent];
      expect(feed(event, what), isEmpty, reason: why);
      expect([s.text, s.selBase, s.selExtent], was, reason: why);
      return;
    }
    final had = markers(before);
    final has = markers(typed);
    final gone = had.difference(has);
    final back = has.difference(had);
    // A field says what it holds, not what was done to it: all that is
    // between what the two texts begin and end with alike was replaced.
    // A character there that is in the new text too was typed again,
    // as far as anybody can tell: another character that looks the
    // same, which this model cannot tell from the first.
    final change = diff(before, typed);
    loose.addAll(
      markers(
        before.substring(change.at, change.end),
      ).intersection(markers(change.insert)),
    );
    if (kind == 5) {
      // Put back or taken out by undoing: no longer followed.
      loose
        ..addAll(gone)
        ..addAll(back);
    } else {
      mine.addAll(back);
      mine.removeAll(gone);
      took.addAll(gone.where((r) => !isLocalMarker(r)));
      theirs.removeAll(gone);
      cut.addAll(gone);
    }
    final prior = s;
    field = typed;
    // Moving on a field that still shows a retired draft cannot put
    // that draft back in the active note.
    if (typed != before) plain = typed;
    texts.add(typed);
    caretMark = null;
    feed(event, what);
    if (typed == before) {
      expect(s.text, prior.text, reason: why);
      expect(s.kept, prior.kept, reason: why);
    }
    if (current) {
      expectTyping(prior, s, typed, a, b, why);
    }
    if (kind == 0 && current) {
      final last = typed.substring(0, a).runes.last;
      if (isMarker(last)) caretMark = last;
    }
  }

  void tell({int? answersSeq}) =>
      inbox.add(CoreDoc(core.say(), answersSeq: answersSeq));

  /// A snapshot is not heard: the next one's splices start from a text
  /// the editor never had.
  void skip() {
    final next = inbox.firstOrNull;
    if (next is! CoreDoc || next.answersSeq == unanswered?.seq) return;
    if (inbox.length < 2) return;
    trail.add('skip r${next.doc.revision}');
    inbox.removeFirst();
  }

  void remote() {
    if (!others) return;
    remoteEver = true;
    final now = core.revisions.last;
    var at = tc.draw(integers(min: 0, max: now.length));
    var end = tc.draw(
      integers(min: at, max: at + 3 < now.length ? at + 3 : now.length),
    );
    var runes = chars(local: false);
    // The other author's app sends a shortest change, so it never
    // replaces text with the same text.
    if (minimal) {
      while (at < end && runes.isNotEmpty && now[at].rune == runes.first) {
        at++;
        runes = runes.sublist(1);
      }
      while (at < end && runes.isNotEmpty && now[end - 1].rune == runes.last) {
        end--;
        runes = runes.sublist(0, runes.length - 1);
      }
    }
    trail.add('remote $at..$end ${show(str(runes))}');
    final removed = core.remote(at, end, runes).where(isMarker).toSet();
    mine.removeAll(removed);
    theirs.removeAll(removed);
    dead.addAll(removed);
    theirs.addAll(runes.where(isMarker));
    coreCheck();
    tell();
  }

  void integrate({String? kind}) {
    final edit = wire;
    if (edit == null) return;
    wire = null;
    final refusal = kind ?? core.edit(edit.base, edit.text, edit.token);
    if (refusal != null) {
      trail.add('core refuses ${edit.seq}: $refusal');
      inbox.add(EditRefused(edit.seq, refusal, 'no ($refusal)', core.say()));
    } else {
      trail.add(
        'core takes ${edit.seq} -> r${core.revision} ${show(core.text)}',
      );
      coreCheck();
      tell(answersSeq: edit.seq);
    }
  }

  void deliver() {
    if (inbox.isEmpty) return;
    final event = inbox.removeFirst();
    final before = s;
    final awaited = unanswered;
    switch (event) {
      case CoreDoc(:final doc, :final answersSeq):
        told = doc;
        barred = false;
        final answer = awaited != null && answersSeq == awaited.seq;
        if (answer) unanswered = null;
        final sent = feed(
          event,
          'hear r${doc.revision} ${show(doc.text)} answering $answersSeq last=${doc.lastEdit}',
        );
        if (awaited != null && !answer) {
          expect(sent, isEmpty, reason: why);
          expect(s.text, before.text, reason: why);
        }
      case EditRefused(seq: final n, :final kind, :final doc):
        expect(n, awaited?.seq, reason: why);
        told = doc;
        unanswered = null;
        barred = kind == 'permission';
        standing = true;
        final sent = feed(event, 'hear refusal of $n: $kind');
        expect(sent, isEmpty, reason: why);
      case Typed() ||
          Drawn() ||
          Undo() ||
          Redo() ||
          Stopped() ||
          SendAgain() ||
          Discard() ||
          Opened() ||
          Closed():
        fail('not from the core');
    }
    final mark = caretMark;
    if (mark != null) {
      final at = s.text.indexOf(str([mark]));
      if (at >= 0) {
        final after = at + str([mark]).length;
        expect(
          [s.selBase, s.selExtent],
          [after, after],
          reason: 'caret left what was typed: $why',
        );
      }
    }
  }

  void settle() {
    var turns = 0;
    while (wire != null || inbox.isNotEmpty) {
      expect(turns++, lessThan(200), reason: 'never settles: $why');
      integrate();
      deliver();
    }
    draw();
  }
}

int runs = 0, undone = 0, apart = 0;

void body(TestCase tc, {required bool others, required bool reference}) {
  final r = Run(tc, others: others, reference: reference);
  r.settle();
  r.plain = r.s.text;
  r.texts.add(r.plain);
  r.started = true;
  final steps = tc.draw(integers(min: 1, max: 40));
  for (var i = 0; i < steps; i++) {
    if (tc.draw(booleans(p: 0.85))) r.draw();
    switch (tc.draw(integers(min: 0, max: 25))) {
      case 0 || 1 || 2 || 3:
        r.type(0);
      case 4:
        r.type(1);
      case 5 || 6:
        r.type(2);
      case 7:
        r.type(3);
      case 8:
        r.type(4);
      case 9:
        r.type(5);
      case 10 || 11 || 12:
        r.remote();
      case 13 || 14:
        r.integrate();
      case 15:
        const kinds = ['base', 'size', ''];
        r.integrate(kind: kinds[tc.draw(integers(min: 0, max: 2))]);
      case 16 || 17 || 18:
        r.deliver();
      case 19:
        r.trail.add('editable flips');
        r.core.editable = tc.draw(booleans(p: 0.6));
        r.tell();
      case 20:
        // A snapshot answering some other command.
        r.tell(answersSeq: r.seq++);
      case 21:
        r.skip();
      case 22 || 23:
        r.undo(back: true);
      case 24:
        r.undo(back: false);
      default:
        r.discard();
    }
  }
  r.trail.add('--- end');
  r.core.editable = true;
  r.tell();
  r.settle();
  r.type(0);
  r.settle();
  runs++;
  undone += r.undone;
  expect(r.s.text, r.core.text, reason: r.why);
  expect(r.s.sent, isNull, reason: r.why);
  expect(r.s.base, r.core.text, reason: r.why);
  expect(r.s.revision, r.core.revision, reason: r.why);
  final end = markers(r.core.text);
  expect(end.containsAll(r.mine), isTrue, reason: 'lost: ${r.why}');
  expect(end.intersection(r.cut), isEmpty, reason: 'cut is back: ${r.why}');
  expect(r.s.label, startsWith('Saved on this device'), reason: r.why);
  if (!r.remoteEver) expect(r.core.text, r.plain, reason: r.why);
}

void main() {
  const cases = int.fromEnvironment('CASES', defaultValue: 3000);
  for (final reference in [true, false]) {
    final core = reference
        ? 'a core that compares as the reference does'
        : 'a core that compares any way';
    property(
      'alone, $core: the note is exactly what was typed',
      (tc) => body(tc, others: false, reference: reference),
      testCases: cases,
    );
    property(
      'with another author, $core: nothing lost, doubled or undone',
      (tc) => body(tc, others: true, reference: reference),
      testCases: cases,
    );
  }
  test('what the stories came to', () {
    // ignore: avoid_print
    print(
      '$runs stories; texts kept apart at $apart steps; the core brought '
      'back what the other author had cut $undone times',
    );
    expect(apart, greaterThan(0));
  });
}
