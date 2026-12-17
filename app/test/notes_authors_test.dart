// The editor of a shared note (notesStep) against the reference note
// text (NoteText) and another author, with oracles that use nothing
// the editor is built on.  The model is the second independent
// reviewer's.
//
// Apart: the person only ever types and cuts characters of one
// alphabet P, the other author only of another, Q.  Then, whatever the
// timing, the editor's text read without Q is exactly what a plain text
// field would hold, at every moment, and the caret keeps its place
// among the person's own characters; and the core's text read without
// P is exactly what the other author made.  Characters repeat freely.
//
// Across: one alphabet, anybody cuts anything.  Then the count of each
// character at the end lies between (typed - cut by the person - cut
// by the other) and (typed - cut by the person).
//
// Where a snapshot is never heard, nothing says how the note's text
// came from the one before.  The editor then takes the note's text if
// it holds none of its own, and where the caret goes in it is not
// promised.  If it does hold text of its own, that goes to the core as
// the change it was to the text it was typed on; and where it cannot,
// or cannot be carried over what the core made of it, it is kept whole
// beside the note, which the editor then shows, and is never sent.
// No edit, whatever it follows, takes away any of the other author's
// text that the revision it changes has.

import 'dart:collection';
import 'dart:convert';
import 'dart:math';

import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/note_text.dart';
import 'package:lalia/core/notes.dart' show Splice;
import 'package:lalia/core/protocol.dart' show Doc;
import 'package:lalia/ui/notes_sync.dart';

import 'support/hegel.dart';
import 'support/notes.dart';

String vis(String s) => jsonEncode(s);

bool parts(String s, int i) =>
    i > 0 &&
    i < s.length &&
    (s.codeUnitAt(i - 1) & 0xFC00) == 0xD800 &&
    (s.codeUnitAt(i) & 0xFC00) == 0xDC00;

String proj(String s, Set<int> keep) =>
    String.fromCharCodes(s.runes.where(keep.contains));

/// One splice by what two texts share at the ends, in whole runes.
List<Splice> oneSplice(String from, String to, {required bool prefixFirst}) {
  final a = from.runes.toList(), b = to.runes.toList();
  final most = min(a.length, b.length);
  var p = 0, t = 0;
  if (prefixFirst) {
    while (p < most && a[p] == b[p]) {
      p++;
    }
    while (t < most - p && a[a.length - 1 - t] == b[b.length - 1 - t]) {
      t++;
    }
  } else {
    while (t < most && a[a.length - 1 - t] == b[b.length - 1 - t]) {
      t++;
    }
    while (p < most - t && a[p] == b[p]) {
      p++;
    }
  }
  int units(List<int> r) => String.fromCharCodes(r).length;
  final s = Splice(
    units(a.sublist(0, p)),
    units(a.sublist(p, a.length - t)),
    String.fromCharCodes(b.sublist(p, b.length - t)),
  );
  return s.isEmpty ? const [] : [s];
}

/// Where a story's choices come from: Hegel, or a seed.
abstract class Src {
  int i(int min, int max);
  bool b([double p = 0.5]);
}

class Searched implements Src {
  Searched(this.tc);
  final TestCase tc;
  @override
  int i(int min, int max) => tc.draw(integers(min: min, max: max));
  @override
  bool b([double p = 0.5]) => tc.draw(booleans(p: p));
}

class Seeded implements Src {
  Seeded(int seed) : random = Random(seed);
  final Random random;
  @override
  int i(int min, int max) => min + random.nextInt(max - min + 1);
  @override
  bool b([double p = 0.5]) => random.nextDouble() < p;
}

/// Some shortest script from one text to the other, with every choice
/// between equal ones made by [src]: which of several like characters
/// is kept, and whether text goes in before or after what comes out.
List<Splice> anyScript(String from, String to, Src src) {
  final a = from.runes.toList(), b = to.runes.toList();
  final n = a.length, m = b.length;
  final l = List.generate(n + 1, (_) => List.filled(m + 1, 0));
  for (var i = n - 1; i >= 0; i--) {
    for (var j = m - 1; j >= 0; j--) {
      l[i][j] = a[i] == b[j]
          ? l[i + 1][j + 1] + 1
          : max(l[i + 1][j], l[i][j + 1]);
    }
  }
  final out = <Splice>[];
  var i = 0, j = 0, at = 0;
  int width(int rune) => rune > 0xFFFF ? 2 : 1;
  while (i < n || j < m) {
    final options = [
      if (i < n && j < m && a[i] == b[j] && l[i][j] == l[i + 1][j + 1] + 1) 0,
      if (i < n && l[i + 1][j] == l[i][j]) 1,
      if (j < m && l[i][j + 1] == l[i][j]) 2,
    ];
    switch (options[src.i(0, options.length - 1)]) {
      case 0:
        at += width(a[i]);
        i++;
        j++;
      case 1:
        out.add(Splice(at, width(a[i]), ''));
        i++;
      default:
        out.add(Splice(at, 0, String.fromCharCode(b[j])));
        at += width(b[j]);
        j++;
    }
  }
  return out;
}

class Core {
  final NoteText note = NoteText();
  int? shown;
  String? lastEdit;
  bool editable = true;
  String get text => note.at(note.revision);

  Doc say() {
    final from = shown ?? note.revision;
    shown = note.revision;
    return Doc(
      chat: '#dev',
      id: 'notes',
      title: 'Notes',
      text: text,
      revision: note.revision,
      saved: true,
      pending: false,
      shared: 0,
      retained: 0,
      editable: editable,
      editors: const ['will', 'mira'],
      from: from,
      splices: from == note.revision ? const [] : note.since(from),
      lastEdit: lastEdit,
    );
  }

  String? edit(int base, String draft, String token, int diffKind, Src src) {
    if (!editable) return 'permission';
    if (base > note.revision) return 'base';
    final from = note.at(base);
    note.change(base, switch (diffKind) {
      0 => draftSplices(from, draft),
      1 => oneSplice(from, draft, prefixFirst: true),
      2 => oneSplice(from, draft, prefixFirst: false),
      _ => anyScript(from, draft, src),
    });
    lastEdit = token;
    return null;
  }
}

class Cfg {
  const Cfg({
    required this.p,
    required this.q,
    required this.cross,
    this.diffKinds = 1,
    this.chaos = true,
    this.gaps = false,
    this.busy = false,
    this.redraw = 0.8,
    this.steps = 40,
    this.stale = true,
  });
  final List<int> p;
  final List<int> q;

  /// Whether each author may cut the other's characters (mode B).
  final bool cross;

  /// How many ways the core may compare a draft: 1 is the reference's.
  final int diffKinds;

  /// Refusals, access flips, answers to other commands.
  final bool chaos;

  /// Whether answers are slow to come: more is typed and more arrives
  /// while an edit is in flight.
  final bool busy;

  /// How likely the field is to have been redrawn before each step.
  final double redraw;

  /// Snapshots that are never heard.
  final bool gaps;

  final int steps;

  /// Whether the field may be typed into before it is redrawn.
  final bool stale;
}

class Run {
  Run(this.tc, this.cfg) {
    diffKind = tc.i(0, cfg.diffKinds - 1);
    final all = [...cfg.p, ...cfg.q];
    final start = String.fromCharCodes([
      for (var n = tc.i(0, 8); n > 0; n--) all[tc.i(0, all.length - 1)],
    ]);
    if (start.isNotEmpty) core.note.change(0, [Splice(0, 0, start)]);
    for (final r in start.runes) {
      total[r] = (total[r] ?? 0) + 1;
    }
    shadowP = proj(start, P);
    shadowQ = proj(start, Q);
    trail.add('start ${vis(start)} diff#$diffKind');
    tell();
    feed(const Opened(), 'open');
  }

  final Src tc;
  final Cfg cfg;
  late final int diffKind;
  late final Set<int> P = cfg.p.toSet();
  late final Set<int> Q = cfg.q.toSet();
  final Core core = Core();
  NotesSync s = NotesSync(chat: '#dev', id: 'notes');
  String field = '';
  int drawn = 0;
  bool detached = false;
  SendEdit? wire;
  final Queue<NotesEvent> inbox = Queue();
  int seq = 1;
  SendEdit? unanswered;

  Doc? told;
  String shadowP = '';
  String shadowQ = '';
  int? caretP;
  int? anchorP;
  final Map<int, int> total = {};
  final Map<int, int> cutP = {};
  final Map<int, int> cutQ = {};
  // Net typing put aside instead of integrated, per character.
  final Map<int, int> aside = {};
  final List<String> trail = [];
  int aligned = 0;
  int coreUndid = 0;

  String get why =>
      '${trail.join('\n')}\n${jsonEncode(s.toJson())}\ncore r${core.note.revision} ${vis(core.text)}';

  String runes(List<int> from, {int min = 0, int max = 3}) =>
      String.fromCharCodes([
        for (var n = tc.i(min, max); n > 0; n--) from[tc.i(0, from.length - 1)],
      ]);

  int place(String t, {int from = 0, int? max}) {
    var i = tc.i(from, max ?? t.length);
    while (parts(t, i)) {
      i++;
    }
    return i;
  }

  List<SendEdit> feed(NotesEvent event, String what) {
    trail.add(what);
    final was = s;
    final step = notesStep(s, event, seq: seq, token: 'tok-$seq');
    s = step.state;
    expect(step.effects.length, lessThanOrEqualTo(1), reason: why);
    // A text kept already is not kept twice.
    final kept =
        (event is Typed && detached && event.text != event.from) ||
        s.kept.length > was.kept.length ||
        (was.sent != null &&
            (event is CoreDoc && event.answersSeq == was.sent!.seq ||
                event is EditRefused && event.kind == 'base') &&
            was.text != (event is CoreDoc ? was.sent!.text : was.base) &&
            s.text == s.base &&
            was.kept.contains(was.text));
    if (kept) {
      // Text that could not be made a change to the note is kept whole
      // as it was, and the note's text is the editor's: nothing of the
      // kept text is on its way or waiting to be sent.
      final held = event is Typed ? event.text : was.text;
      trail.add('  kept ${vis(held)}');
      if (event is Typed) {
        expect(detached, isTrue, reason: why);
        expectCopyKey(was, s, event, why);
      } else {
        expect(s.kept.toSet(), {...was.kept, held}, reason: why);
        final accepted = event is CoreDoc ? was.sent!.text : was.base;
        expect(held, isNot(accepted), reason: why);
        if (!cfg.cross) {
          expect(proj(held, P), shadowP, reason: why);
          expect(proj(s.text, P), proj(accepted, P), reason: why);
        }
        for (final c in held.runes) {
          aside[c] = (aside[c] ?? 0) + 1;
        }
        for (final c in accepted.runes) {
          aside[c] = (aside[c] ?? 0) - 1;
        }
        detached = true;
        expect([s.text, s.sent], [s.base, null], reason: why);
      }
      expect(step.effects, isEmpty, reason: why);
      shadowP = proj(s.text, P);
      caretP = anchorP = null;
    } else if (event is! Discard) {
      expect(s.kept, was.kept, reason: 'a kept text changed: $why');
    }
    for (final e in step.effects) {
      expect(unanswered, isNull, reason: 'two in flight: $why');
      expect(e.text, s.text, reason: why);
      if (!cfg.cross) {
        // Whatever is sent has all of the other author's text that the
        // revision it changes has: no edit takes any of hers away.
        expect(
          vis(proj(e.text, Q)),
          vis(proj(core.note.at(e.base), Q)),
          reason: 'an edit removes the other author\'s text: $why',
        );
      }
      expect(e.base, lessThanOrEqualTo(core.note.revision), reason: why);
      expect(
        core.note.at(e.base),
        s.base,
        reason: 'base revision is not the base text: $why',
      );
      trail.add('  -> send ${e.seq} base r${e.base} ${vis(e.text)}');
      wire = unanswered = e;
    }
    seq += 1;
    check();
    return step.effects;
  }

  void check() {
    final text = s.text;
    for (final o in [s.selBase, s.selExtent]) {
      expect(o, inInclusiveRange(0, text.length), reason: why);
      expect(parts(text, o), isFalse, reason: 'caret inside a pair: $why');
    }
    expect(s.sent?.seq, unanswered?.seq, reason: why);
    if (!cfg.cross && told != null) {
      // The editor's text is the base with the person's changes, and
      // the person never touches the other author's characters.
      expect(
        vis(proj(text, Q)),
        vis(proj(s.base, Q)),
        reason: 'the editor changed the other author\'s text: $why',
      );
    }
    if (!cfg.cross && told != null) {
      expect(
        vis(proj(text, P)),
        vis(shadowP),
        reason: 'the person\'s own text is not what they typed: $why',
      );
      final from = anchorP;
      if (from != null) {
        expect(
          proj(text.substring(0, s.selBase), P).length,
          from,
          reason:
              'the selection\'s other end moved across the person\'s '
              'own text: $why',
        );
      }
      final at = caretP;
      if (at != null) {
        expect(
          proj(text.substring(0, s.selExtent), P).length,
          at,
          reason: 'the caret moved across the person\'s own text: $why',
        );
      }
    }
    final doc = told;
    if (doc == null) return;
    final label = s.label;
    if (label.contains('Saved') || label.contains('Shared')) {
      expect(unanswered, isNull, reason: 'label "$label": $why');
      expect(text, doc.text, reason: 'label "$label": $why');
    }
    if (unanswered != null) expect(label, 'Saving…', reason: why);
    if (wire == null && inbox.isEmpty) {
      expect(unanswered, isNull, reason: 'stuck in flight: $why');
      if (text != doc.text) {
        expect(
          label.startsWith('Not shared') || label.startsWith('Too long'),
          isTrue,
          reason: 'unsent text, nothing on its way, and "$label": $why',
        );
      }
    }
  }

  void draw() {
    detached = false;
    field = s.text;
    drawn = s.version;
    feed(Drawn(drawn), 'draw');
  }

  bool mayCut(String range, Set<int> own) =>
      cfg.cross || range.runes.every(own.contains);

  void type(int kind) {
    final before = field;
    final current = before == s.text;
    if (current) detached = false;
    var caret = current ? s.selExtent : place(before);
    if (caret > before.length || parts(before, caret)) caret = place(before);
    var from = caret, to = caret;
    var ins = '';
    switch (kind) {
      case 0:
        ins = runes(cfg.p, min: 1, max: 2);
      case 1:
        if (caret == 0) return;
        from = parts(before, caret - 1) ? caret - 2 : caret - 1;
      case 2:
        from = place(before);
        to = place(before, from: from, max: min(before.length, from + 4));
        ins = runes(cfg.p, max: 3);
      default:
        // Selection only.
        final a = place(before);
        final b = tc.b() ? a : place(before);
        if (!detached) {
          caretP = proj(before.substring(0, b), P).length;
          anchorP = proj(before.substring(0, a), P).length;
        }
        feed(
          Typed(before, a, b, drawn: drawn, from: before),
          'select [$a,$b] in ${vis(before)}',
        );
        return;
    }
    final gone = before.substring(from, to);
    if (!mayCut(gone, P)) return;
    if (gone == ins) return;
    final typed = before.replaceRange(from, to, ins);
    if (!s.editable && typed != before) return;
    final a = from + ins.length;
    if (!detached) {
      for (final r in gone.runes) {
        cutP[r] = (cutP[r] ?? 0) + 1;
      }
      for (final r in ins.runes) {
        total[r] = (total[r] ?? 0) + 1;
      }
      shadowP = proj(typed, P);
      caretP = anchorP = proj(typed.substring(0, a), P).length;
    }
    final prior = s;
    field = typed;
    feed(
      Typed(typed, a, a, drawn: drawn, from: before),
      'type ${vis(before)} [$from,$to)->${vis(ins)} = ${vis(typed)}${current ? '' : ' (stale; editor had ${vis(s.text)})'}',
    );
    if (current) {
      expectTyping(prior, s, typed, a, a, why);
    }
  }

  void tell({int? answersSeq}) =>
      inbox.add(CoreDoc(core.say(), answersSeq: answersSeq));

  /// The person lets go of the texts kept beside the note, which
  /// changes nothing else.
  void discard() {
    final was = s;
    feed(const Discard(), 'discard');
    expect(s.kept, isEmpty, reason: why);
    expect([s.text, s.base, s.sent], [was.text, was.base, was.sent]);
  }

  void skip() {
    final next = inbox.firstOrNull;
    if (next is! CoreDoc || next.answersSeq == unanswered?.seq) return;
    if (inbox.length < 2) return;
    trail.add('skip r${next.doc.revision}');
    inbox.removeFirst();
  }

  void remote() {
    final now = core.text;
    final at = place(now);
    final end = place(now, from: at, max: min(now.length, at + 3));
    final gone = now.substring(at, end);
    if (!mayCut(gone, Q)) return;
    final ins = runes(cfg.q);
    if (gone == ins || (gone.isEmpty && ins.isEmpty)) return;
    for (final r in gone.runes) {
      cutQ[r] = (cutQ[r] ?? 0) + 1;
    }
    for (final r in ins.runes) {
      total[r] = (total[r] ?? 0) + 1;
    }
    core.note.change(core.note.revision, [Splice(at, end - at, ins)]);
    trail.add(
      'remote ${vis(now)} [$at,$end)->${vis(ins)} = r${core.note.revision} ${vis(core.text)}',
    );
    shadowQ = proj(core.text, Q);
    if (!cfg.cross) {
      expect(proj(core.text, P), proj(now, P), reason: 'model: $why');
    }
    tell();
  }

  void integrate({String? kind}) {
    final edit = wire;
    if (edit == null) return;
    wire = null;
    final refusal =
        kind ?? core.edit(edit.base, edit.text, edit.token, diffKind, tc);
    if (refusal != null) {
      trail.add('core refuses ${edit.seq}: $refusal');
      inbox.add(EditRefused(edit.seq, refusal, 'no ($refusal)', core.say()));
    } else {
      trail.add(
        'core takes ${edit.seq} -> r${core.note.revision} ${vis(core.text)}',
      );
      landed(edit);
      tell(answersSeq: edit.seq);
    }
  }

  void landed(SendEdit edit) {
    if (cfg.cross) return;
    if (proj(core.text, Q) != shadowQ) {
      coreUndid++;
      shadowQ = proj(core.text, Q);
    }
    expect(
      vis(proj(core.text, P)),
      vis(proj(edit.text, P)),
      reason: 'the core does not have the person\'s text as sent: $why',
    );
  }

  void deliver() {
    if (inbox.isEmpty) return;
    final event = inbox.removeFirst();
    final awaited = unanswered;
    switch (event) {
      case CoreDoc(:final doc, :final answersSeq):
        final answer = awaited != null && answersSeq == awaited.seq;
        if (answer) unanswered = null;
        final was = told;
        final gap = was == null || doc.since(was) == null;
        if (gap) {
          // Nothing says where the person was in this text.
          aligned++;
          caretP = anchorP = null;
        }
        told = doc;
        feed(
          event,
          'hear r${doc.revision} ${vis(doc.text)} from r${doc.from} ${doc.splices} answering $answersSeq last=${doc.lastEdit}',
        );
      case EditRefused(seq: final n, :final kind, :final doc):
        expect(n, awaited?.seq, reason: why);
        if (doc == null) fail('the core always says how the note stands');
        final was = told;
        final gap = was != null && doc.since(was) == null;
        if (gap) {
          aligned++;
          caretP = anchorP = null;
        }
        told = doc;
        unanswered = null;
        feed(event, 'hear refusal of $n: $kind');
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

void body(Src tc, Cfg cfg) {
  final r = Run(tc, cfg);
  r.settle();
  final steps = tc.i(1, cfg.steps);
  for (var i = 0; i < steps; i++) {
    if (!cfg.stale || tc.b(cfg.redraw)) r.draw();
    if (r.s.conflict) keptApart++;
    switch (tc.i(0, 22)) {
      case 0 || 1 || 2:
        r.type(0);
      case 3 || 4:
        r.type(1);
      case 5 || 6:
        r.type(2);
      case 7:
        r.type(3);
      case 8 || 9 || 10 || 11:
        r.remote();
      case 13 when cfg.busy:
        r.remote();
      case 14 || 16 when cfg.busy:
        r.type(tc.i(0, 2));
      case 12 || 13 || 14:
        r.integrate();
      case 15 || 16 || 17:
        r.deliver();
      case 18 when cfg.chaos:
        const kinds = ['base', ''];
        r.integrate(kind: kinds[tc.i(0, 1)]);
      case 19 when cfg.chaos:
        r.trail.add('editable flips');
        r.core.editable = tc.b(0.6);
        r.tell();
      case 20 when cfg.chaos:
        r.tell(answersSeq: r.seq++);
      case 21 when cfg.gaps:
        r.skip();
      case 22 when cfg.gaps:
        r.discard();
      default:
        r.deliver();
    }
  }
  r.trail.add('--- end');
  r.core.editable = true;
  r.tell();
  r.settle();
  if (r.s.stuck) {
    r.feed(const SendAgain(), 'send again');
    r.settle();
  }
  runs++;
  if (r.aligned > 1) fellBack++;
  undone += r.coreUndid;
  expect(r.s.sent, isNull, reason: r.why);
  expect(vis(r.s.text), vis(r.core.text), reason: 'not converged: ${r.why}');
  expect(r.s.base, r.core.text, reason: r.why);
  expect(r.s.label, startsWith('Saved on this device'), reason: r.why);
  if (!cfg.cross) {
    expect(vis(proj(r.core.text, r.P)), vis(r.shadowP), reason: r.why);
  } else {
    final end = <int, int>{};
    for (final c in r.core.text.runes) {
      end[c] = (end[c] ?? 0) + 1;
    }
    for (final c in {...r.total.keys, ...end.keys}) {
      final n = end[c] ?? 0;
      final t = (r.total[c] ?? 0) - (r.aside[c] ?? 0);
      final a = r.cutP[c] ?? 0;
      final b = r.cutQ[c] ?? 0;
      expect(
        n,
        inInclusiveRange(t - a - b, t - a),
        reason:
            '${vis(String.fromCharCode(c))}: typed $t, the person cut $a, '
            'the other $b, left $n: ${r.why}',
      );
    }
  }
}

int runs = 0, fellBack = 0, undone = 0, keptApart = 0;

const a = 0x61, b = 0x62, nl = 0x0A, sp = 0x20, x = 0x78, grin = 0x1F600;

void main() {
  const cases = int.fromEnvironment('CASES', defaultValue: 200);
  const seeds = int.fromEnvironment('SEEDS', defaultValue: 3000);
  final failed = <String, int>{};
  for (final (name, cfg) in [
    (
      'apart, quiet, reference diff',
      Cfg(p: [a, nl], q: [x, sp], cross: false, chaos: false, stale: false),
    ),
    (
      'apart, quiet, stale field',
      Cfg(p: [a, nl], q: [x, sp], cross: false, chaos: false),
    ),
    (
      'apart, quiet, any diff',
      Cfg(
        p: [a, b, grin],
        q: [x, nl],
        cross: false,
        chaos: false,
        diffKinds: 3,
      ),
    ),
    (
      'apart, refusals and access',
      Cfg(p: [a, nl], q: [x, sp], cross: false, diffKinds: 3),
    ),
    (
      'apart, refusals and access, one letter each',
      Cfg(p: [a], q: [x], cross: false, diffKinds: 3),
    ),
    (
      'apart, busy',
      Cfg(
        p: [a, nl],
        q: [x, sp],
        cross: false,
        diffKinds: 3,
        busy: true,
        steps: 90,
      ),
    ),
    (
      'apart, busy, one letter each, quiet',
      Cfg(p: [a], q: [x], cross: false, chaos: false, busy: true, steps: 90),
    ),
    (
      'apart, clusters',
      Cfg(
        p: [a, 0x301, nl, grin],
        q: [x, 0x308, 0x0D, 0x200D],
        cross: false,
        diffKinds: 3,
        busy: true,
        steps: 60,
      ),
    ),
    (
      'across, busy',
      Cfg(
        p: [a, nl, x],
        q: [a, nl, x],
        cross: true,
        diffKinds: 3,
        busy: true,
        steps: 90,
      ),
    ),
    (
      'apart, a core that reads drafts any way',
      Cfg(p: [a, nl], q: [x, sp], cross: false, diffKinds: 4, steps: 60),
    ),
    (
      'across, a core that reads drafts any way',
      Cfg(p: [a, nl, x], q: [a, nl, x], cross: true, diffKinds: 4, steps: 60),
    ),
    (
      'across, two letters, a core that reads drafts any way',
      Cfg(
        p: [a, 0x4C],
        q: [a, 0x4C],
        cross: true,
        diffKinds: 4,
        busy: true,
        chaos: false,
        steps: 60,
      ),
    ),
    (
      'apart, a field seldom redrawn',
      Cfg(
        p: [a, nl],
        q: [x, sp],
        cross: false,
        chaos: false,
        busy: true,
        redraw: 0.3,
        steps: 60,
      ),
    ),
    (
      'across, a field seldom redrawn',
      Cfg(
        p: [a, nl, x],
        q: [a, nl, x],
        cross: true,
        chaos: false,
        busy: true,
        redraw: 0.3,
        steps: 60,
      ),
    ),
    (
      'apart, gaps',
      Cfg(p: [a, nl], q: [x, sp], cross: false, chaos: false, gaps: true),
    ),
    (
      'across, quiet',
      Cfg(p: [a, nl, grin], q: [a, nl, sp], cross: true, chaos: false),
    ),
    (
      'across, refusals and access, any diff',
      Cfg(p: [a, nl], q: [a, nl, x], cross: true, diffKinds: 3),
    ),
    (
      'across, gaps',
      Cfg(p: [a, nl], q: [a, nl, x], cross: true, chaos: false, gaps: true),
    ),
  ]) {
    // Many stories from seeds, which are quick; then Hegel on the same
    // story, which makes a failure small.
    test('$name, from seeds', () {
      for (var seed = 0; seed < seeds; seed++) {
        try {
          body(Seeded(seed), cfg);
        } on TestFailure catch (e) {
          failed[name] = seed;
          fail('seed $seed: ${e.message}');
        }
      }
    });
    property(name, (tc) => body(Searched(tc), cfg), testCases: cases);
  }
  test('the stories reach what they are for', () {
    // ignore: avoid_print
    print(
      '$runs stories: $fellBack heard a text without its splices after '
      'the first, texts were kept apart at $keptApart steps, and the '
      'core itself changed the other author\'s text $undone times',
    );
    expect(fellBack, greaterThan(0));
    expect(keptApart, greaterThan(0));
  });
}
