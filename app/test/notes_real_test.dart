// The editor of a shared note (notesStep) against the real core
// (LALIA_CORE), one process to a story.  The oracle is that of
// notes_authors_test.dart, apart: the person types and cuts only
// characters of P, Mira only of Q, so the editor's text read without Q
// must be what a plain field holds.  The stories are the second
// independent reviewer's.
//
// Two examples at the end say what the core makes of a draft where the
// text repeats: an edit is a whole text, the core has to work out what
// was changed, and it can take what was kept for cut and typed again.
// No editor can prevent that while an edit is a text.

import 'dart:async';
import 'dart:collection';
import 'dart:convert';
import 'dart:io';
import 'dart:math';

import 'package:flutter/foundation.dart' show listEquals;
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/notes.dart' show Splice;
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/notes_sync.dart';

import 'support/notes.dart' show Driver, expectCopyKey, noteExamples;

String vis(String s) => jsonEncode(s);

bool parts(String s, int i) =>
    i > 0 &&
    i < s.length &&
    (s.codeUnitAt(i - 1) & 0xFC00) == 0xD800 &&
    (s.codeUnitAt(i) & 0xFC00) == 0xDC00;

String proj(String s, Set<int> keep) =>
    String.fromCharCodes(s.runes.where(keep.contains));

class Real {
  Real._(this._process)
    : _lines = StreamIterator(
        _process.stdout.transform(utf8.decoder).transform(const LineSplitter()),
      );

  static Future<Real> start(String executable, [String? state]) async {
    final p = await Process.start(executable, [?state]);
    p.stderr.drain<void>().ignore();
    p.stdin.done.ignore();
    return Real._(p);
  }

  final Process _process;
  final StreamIterator<String> _lines;

  /// Every snapshot read while waiting for the answer to [seq], in
  /// order, the answer last.
  Future<List<Snapshot>> call(Command command, int seq) async {
    _process.stdin.writeln(command.encode(seq));
    final heard = <Snapshot>[];
    while (await _lines.moveNext()) {
      final snapshot = Snapshot.decode(_lines.current);
      heard.add(snapshot);
      if (snapshot.seq == seq) return heard;
    }
    throw StateError('the core ended before answering $seq');
  }

  /// Sends without reading the answer.
  void post(Command command, int seq) =>
      _process.stdin.writeln(command.encode(seq));

  Future<int> close() async {
    await _process.stdin.close();
    return _process.exitCode;
  }
}

Doc note(Snapshot snapshot) =>
    snapshot.docs!.firstWhere((d) => d.chat == '#dev' && d.id == 'notes');

Command edit(SendEdit e) => Command.edit(
  chat: '#dev',
  id: 'notes',
  base: e.base,
  text: e.text,
  editToken: e.token,
);

class Story {
  Story(this.core, this.random, this.p, this.q);
  final Real core;
  final Random random;
  final List<int> p;
  final List<int> q;
  late final Set<int> P = p.toSet();
  late final Set<int> Q = q.toSet();
  NotesSync s = NotesSync(chat: '#dev', id: 'notes');
  String field = '';
  int drawn = 0;
  bool detached = false;
  String coreText = '';
  SendEdit? wire;
  SendEdit? unanswered;
  final Queue<NotesEvent> inbox = Queue();
  int seq = 1;
  Doc? told;
  String shadowP = '';
  int? caretP;
  int coreUndid = 0;
  final List<String> trail = [];

  String get why =>
      '${trail.join('\n')}\n${jsonEncode(s.toJson())}\ncore ${vis(coreText)}';

  String runes(List<int> from, int least, int most) => String.fromCharCodes([
    for (var n = least + random.nextInt(most - least + 1); n > 0; n--)
      from[random.nextInt(from.length)],
  ]);

  int place(String t, {int from = 0, int? max}) {
    var i = from + random.nextInt((max ?? t.length) - from + 1);
    while (parts(t, i)) {
      i++;
    }
    return i;
  }

  void hear(List<Snapshot> heard, {int? answers}) {
    for (final snapshot in heard) {
      final doc = note(snapshot);
      coreText = doc.text;
      final error = snapshot.error;
      inbox.add(
        answers != null && snapshot.seq == answers && error != null
            ? EditRefused(answers, snapshot.errorKind ?? '', error, doc)
            : CoreDoc(doc, answersSeq: snapshot.seq),
      );
    }
  }

  Future<void> open() async {
    hear(await core(const Command.snapshot(), seq++));
    feed(const Opened(), 'open');
  }

  void feed(NotesEvent event, String what) {
    trail.add(what);
    final was = s;
    final step = notesStep(s, event, seq: seq, token: 'tok-$seq');
    s = step.state;
    if (event is Typed && detached) {
      expectCopyKey(was, s, event, why);
      expect(step.effects, isEmpty, reason: why);
    } else if (event is CoreDoc &&
        was.sent != null &&
        event.answersSeq == was.sent!.seq &&
        was.text != s.text &&
        s.kept.contains(was.text) &&
        s.text == event.doc.text) {
      // Check both branches in their disjoint alphabets: the copy has
      // every key and the committed note has exactly the submitted keys.
      expect(s.kept.toSet(), {...was.kept, was.text}, reason: why);
      expect(proj(was.text, P), shadowP, reason: why);
      shadowP = proj(was.sent!.text, P);
      expect(step.effects, isEmpty, reason: why);
      expect(s.sent, isNull, reason: why);
      caretP = null;
      detached = true;
    } else {
      expect(s.kept, was.kept, reason: why);
    }
    for (final e in step.effects) {
      expect(unanswered, isNull, reason: 'two in flight: $why');
      expect(e.text, s.text, reason: why);
      expect(proj(e.text, Q), proj(s.base, Q), reason: why);
      trail.add('  -> send ${e.seq} base r${e.base} ${vis(e.text)}');
      wire = unanswered = e;
    }
    seq += 1;
    check();
  }

  void check() {
    final text = s.text;
    for (final o in [s.selBase, s.selExtent]) {
      expect(o, inInclusiveRange(0, text.length), reason: why);
      expect(parts(text, o), isFalse, reason: 'caret inside a pair: $why');
    }
    expect(s.sent?.seq, unanswered?.seq, reason: why);
    final doc = told;
    if (doc == null) return;
    expect(
      vis(proj(text, P)),
      vis(shadowP),
      reason: 'the person\'s own text is not what they typed: $why',
    );
    expect(
      vis(proj(text, Q)),
      vis(proj(s.base, Q)),
      reason: 'the editor changed the other author\'s text: $why',
    );
    final at = caretP;
    if (at != null) {
      expect(
        proj(text.substring(0, s.selExtent), P).length,
        at,
        reason: 'the caret moved across the person\'s own text: $why',
      );
    }
    final label = s.label;
    if (label.contains('Saved') || label.contains('Shared')) {
      expect(unanswered, isNull, reason: 'label "$label": $why');
      expect(text, doc.text, reason: 'label "$label": $why');
    }
    if (unanswered != null) expect(label, 'Saving…', reason: why);
  }

  void type(int kind) {
    final before = field;
    final current = before == s.text;
    var caret = current ? s.selExtent : place(before);
    if (caret > before.length || parts(before, caret)) caret = place(before);
    var from = caret, to = caret;
    var ins = '';
    switch (kind) {
      case 0:
        ins = runes(p, 1, 2);
      case 1:
        if (caret == 0) return;
        from = parts(before, caret - 1) ? caret - 2 : caret - 1;
      default:
        from = place(before);
        to = place(before, from: from, max: min(before.length, from + 4));
        ins = runes(p, 0, 3);
    }
    final gone = before.substring(from, to);
    if (!gone.runes.every(P.contains) || gone == ins) return;
    final typed = before.replaceRange(from, to, ins);
    final a = from + ins.length;
    if (current) detached = false;
    if (!detached) {
      shadowP = proj(typed, P);
      caretP = proj(typed.substring(0, a), P).length;
    }
    field = typed;
    feed(
      Typed(typed, a, a, drawn: drawn, from: before),
      'type ${vis(before)} [$from,$to)->${vis(ins)} = ${vis(typed)}${current ? '' : ' (stale; editor had ${vis(s.text)})'}',
    );
  }

  Future<void> remote() async {
    final now = coreText;
    final at = place(now);
    final end = place(now, from: at, max: min(now.length, at + 3));
    final gone = now.substring(at, end);
    if (!gone.runes.every(Q.contains)) return;
    final ins = runes(q, 0, 3);
    if (gone == ins) return;
    final heard = await core(
      Command.edited(
        chat: '#dev',
        id: 'notes',
        author: 'mira',
        at: at,
        delete: end - at,
        insert: ins,
      ),
      seq++,
    );
    expect(heard.last.error, isNull, reason: why);
    hear(heard);
    trail.add('remote ${vis(now)} [$at,$end)->${vis(ins)} = ${vis(coreText)}');
    expect(proj(coreText, P), proj(now, P), reason: 'core: $why');
  }

  Future<void> integrate() async {
    final edit = wire;
    if (edit == null) return;
    wire = null;
    final was = proj(coreText, Q);
    final heard = await core(
      Command.edit(
        chat: '#dev',
        id: 'notes',
        base: edit.base,
        text: edit.text,
        editToken: edit.token,
      ),
      edit.seq,
    );
    hear(heard, answers: edit.seq);
    trail.add(
      'core answers ${edit.seq}: ${heard.last.error ?? 'took it'} -> ${vis(coreText)}',
    );
    if (heard.last.error != null) return;
    if (proj(coreText, Q) != was) {
      coreUndid++;
      trail.add('  (the core changed the other author\'s text itself)');
    }
    expect(
      vis(proj(coreText, P)),
      vis(proj(edit.text, P)),
      reason: 'the core does not have the person\'s text as sent: $why',
    );
  }

  void deliver() {
    if (inbox.isEmpty) return;
    final event = inbox.removeFirst();
    switch (event) {
      case CoreDoc(:final doc, :final answersSeq):
        if (answersSeq == unanswered?.seq) unanswered = null;
        told = doc;
        feed(
          event,
          'hear r${doc.revision} ${vis(doc.text)} from r${doc.from} ${doc.splices} answering $answersSeq last=${doc.lastEdit}',
        );
      case EditRefused(:final kind, :final doc):
        if (doc == null) fail('the core always says how the note stands');
        told = doc;
        unanswered = null;
        feed(event, 'hear refusal: $kind');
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

  Future<void> settle() async {
    var turns = 0;
    while (wire != null || inbox.isNotEmpty) {
      expect(turns++, lessThan(200), reason: 'never settles: $why');
      await integrate();
      deliver();
    }
    draw();
  }

  /// The field is drawn with the editor's text.
  void draw() {
    detached = false;
    field = s.text;
    drawn = s.version;
    feed(Drawn(drawn), 'draw');
  }

  Future<void> run(int steps, {bool stale = true}) async {
    await open();
    await settle();
    for (var i = 0; i < steps; i++) {
      if (!stale || random.nextInt(5) > 0) draw();
      switch (random.nextInt(16)) {
        case 0 || 1 || 2:
          type(0);
        case 3 || 4:
          type(1);
        case 5 || 6:
          type(2);
        case 7 || 8 || 9 || 10:
          await remote();
        case 11 || 12 || 13:
          await integrate();
        default:
          deliver();
      }
    }
    trail.add('--- end');
    await settle();
    expect(s.sent, isNull, reason: why);
    expect(vis(s.text), vis(coreText), reason: 'not converged: $why');
    expect(vis(proj(coreText, P)), vis(shadowP), reason: why);
    expect(s.label, startsWith('Saved on this device'), reason: why);
  }
}

const a = 0x61, b = 0x62, nl = 0x0A, sp = 0x20, x = 0x78, grin = 0x1F600;

void main() {
  final executable = Platform.environment['LALIA_CORE'];
  final skip = executable == null ? 'LALIA_CORE is not set' : null;
  const stories = int.fromEnvironment('STORIES', defaultValue: 150);

  test('the shared examples through the core, losing the edit reply '
      'and recovering after the peer edits', () async {
    final (:diffs, :rebases) = noteExamples();
    final core = await Real.start(executable!);
    addTearDown(core.close);
    var seq = 1;
    Future<Doc> send(Command command) async {
      final answer = (await core(command, seq++)).last;
      expect(answer.error, isNull, reason: command.encode());
      return note(answer);
    }

    Future<Doc> peer(Splice change) => send(
      Command.edited(
        chat: '#dev',
        id: 'notes',
        author: 'mira',
        at: change.at,
        delete: change.delete,
        insert: change.insert,
      ),
    );
    var current = await send(const Command.snapshot());
    Future<Doc> reset(String text) => send(
      Command.edit(
        chat: '#dev',
        id: 'notes',
        base: current.revision,
        text: text,
      ),
    );
    for (final v in diffs) {
      current = await reset(v.from);
      expect(current.text, v.from);
      current = await peer(v.splice);
      expect(current.text, v.to, reason: '$v');
    }
    for (final v in rebases) {
      current = await reset('');
      final d = Driver()..seq = seq - 1;
      d(CoreDoc(current));
      d(Typed(v.text, v.text.length, v.text.length));
      final sent = d.sent.single;
      final at = v.mine.at + v.mine.insert.length;
      d(Typed(v.mine.apply(v.text), at, at));
      // The editor sees neither the answer nor the intervening changes.
      await send(edit(sent));
      for (final change in v.over) {
        await peer(change);
      }
      current = await send(const Command.snapshot());
      expect(current.lastEdit, sent.token);
      final step = recoverNote(
        d.s,
        current,
        singleWriter: true,
        seq: seq,
        token: 'next-$seq',
      );
      // For a tie, accept either order recorded for these exact inputs.
      final outcomes = {
        for (final other in rebases)
          if (other.text == v.text &&
              other.mine == v.mine &&
              listEquals(other.over, v.over))
            other.result,
      };
      expect(outcomes, contains(step.state.text), reason: '$v');
      expect(step.state.kept, isEmpty, reason: '$v');
      if (current.text != step.state.text) {
        final next = step.effects.single;
        expect(next.base, current.revision);
        expect(next.token, isNot(sent.token));
        current = await send(edit(next));
      } else {
        expect(step.effects, isEmpty);
      }
      expect(current.text, step.state.text, reason: '$v');
    }
  }, skip: skip);

  for (final committed in [false, true]) {
    test(
      'recover a lost ${committed ? 'reply' : 'edit'} on a restarted core',
      () async {
        final dir = await Directory.systemTemp.createTemp('lalia-note');
        addTearDown(() => dir.delete(recursive: true));
        final file = '${dir.path}/state.json';
        final core = await Real.start(executable!, file);
        final d = Driver();
        d(CoreDoc(note((await core(const Command.snapshot(), 1)).last)));
        d(const Typed('once', 4, 4));
        final sent = d.sent.single;
        if (committed) core.post(edit(sent), sent.seq);
        d(const Typed('once!', 5, 5));
        expect(await core.close(), 0);
        d(const Stopped());

        final again = await Real.start(executable, file);
        addTearDown(again.close);
        final fresh = note((await again(const Command.snapshot(), 1)).last);
        expect(fresh.lastEdit, committed ? sent.token : isNull);
        var step = recoverNote(
          d.s,
          fresh,
          singleWriter: true,
          seq: 3,
          token: 'next',
        );
        if (!committed) {
          final retry = step.effects.single;
          expect(edit(retry).encode(), edit(sent).encode());
          final answer = (await again(edit(retry), retry.seq)).last;
          expect(answer.error, isNull);
          step = notesStep(
            step.state,
            CoreDoc(note(answer), answersSeq: answer.seq),
            seq: 4,
            token: 'next',
          );
        }
        final next = step.effects.single;
        expect((next.base, next.text, next.token), (1, 'once!', 'next'));
        final answer = (await again(edit(next), next.seq)).last;
        expect(answer.error, isNull);
        expect((note(answer).revision, note(answer).text), (2, 'once!'));
      },
      skip: skip,
    );
  }

  test('the editor follows either core order at a tie and sends only the '
      'remaining change on the merged revision', () async {
    final core = await Real.start(executable!);
    addTearDown(core.close);
    final d = Driver();
    final initial = note((await core(const Command.snapshot(), 1)).last);
    expect(initial.supportsEditTokens, isTrue);
    d(CoreDoc(initial));
    d(const Typed('L', 1, 1));
    final first = d.sent.single;
    d(const Typed('L!', 2, 2));
    final peer = await core(
      Command.edited(
        chat: '#dev',
        id: 'notes',
        author: 'mira',
        at: 0,
        delete: 0,
        insert: 'R',
      ),
      4,
    );
    d(CoreDoc(note(peer.last), answersSeq: 4));
    expect(d.sent, hasLength(1));
    Future<Doc> commit(SendEdit edit) async {
      final answer = (await core(
        Command.edit(
          chat: '#dev',
          id: 'notes',
          base: edit.base,
          text: edit.text,
          editToken: edit.token,
        ),
        edit.seq,
      )).last;
      expect(answer.error, isNull);
      final doc = note(answer);
      expect(doc.lastEdit, edit.token);
      d(CoreDoc(doc, answersSeq: answer.seq));
      return doc;
    }

    final merged = await commit(first);
    expect(merged.text, anyOf('LR', 'RL'));
    final want = merged.text == 'LR' ? 'L!R' : 'RL!';
    expect(d.sent, hasLength(2));
    final next = d.sent.last;
    expect([next.base, next.text], [merged.revision, want]);
    expect(next.token, isNot(first.token));
    expect((await commit(next)).text, want);
    expect(d.s.selExtent, want.indexOf('!') + 1);
    expect(d.s.sent, isNull);
    expect(d.s.kept, isEmpty);
  }, skip: skip);

  for (final (name, p, q) in [
    ('lines of a, words of x', [a, nl], [x, sp]),
    ('one letter each', [a], [x]),
    ('a b and an emoji, x and lines', [a, b, grin], [x, nl]),
  ]) {
    test(
      'with the real core: $name',
      () async {
        var undid = 0;
        for (var seed = 0; seed < stories; seed++) {
          final core = await Real.start(executable!);
          final story = Story(core, Random(seed), p, q);
          try {
            await story.run(30);
          } on TestFailure catch (e) {
            fail('seed $seed: ${e.message}');
          } finally {
            await core.close();
          }
          undid += story.coreUndid;
        }
        // ignore: avoid_print
        print(
          '$name: the core itself changed the other author\'s text '
          '$undid times in $stories stories',
        );
      },
      skip: skip,
      timeout: const Timeout(Duration(minutes: 8)),
    );
  }

  test('the real core brings back what Mira cut when the person moves a '
      'letter like its neighbour', () async {
    final core = await Real.start(executable!);
    var n = 1;
    addTearDown(core.close);
    await core(const Command.snapshot(), n++);
    final first = await core(
      Command.edit(chat: '#dev', id: 'notes', base: 0, text: 'aax'),
      n++,
    );
    final base = note(first.last).revision;
    expect(note(first.last).text, 'aax');
    final cut = await core(
      Command.edited(
        chat: '#dev',
        id: 'notes',
        author: 'mira',
        at: 2,
        delete: 1,
        insert: '',
      ),
      n++,
    );
    expect(note(cut.last).text, 'aa');
    // The person, who still sees aax, cuts the second a and types an a
    // after the x.
    final moved = await core(
      Command.edit(chat: '#dev', id: 'notes', base: base, text: 'axa'),
      n++,
    );
    // Were the edit what was done, a cut and a letter typed, the x
    // would stay cut and the note read aa.  As a text it reads to the
    // core as the x kept between two letters.
    expect(note(moved.last).text, 'axa');
  }, skip: skip);

  test('the real core takes the second of two empty items for the one cut '
      'when the first is, and leaves what Mira wrote in it without its '
      'item', () async {
    final core = await Real.start(executable!);
    var n = 1;
    addTearDown(core.close);
    await core(const Command.snapshot(), n++);
    final first = await core(
      Command.edit(
        chat: '#dev',
        id: 'notes',
        base: 0,
        text: '- [ ] \n- [ ] \n',
      ),
      n++,
    );
    final base = note(first.last).revision;
    final wrote = await core(
      Command.edited(
        chat: '#dev',
        id: 'notes',
        author: 'mira',
        at: 13,
        delete: 0,
        insert: 'milk',
      ),
      n++,
    );
    expect(note(wrote.last).text, '- [ ] \n- [ ] milk\n');
    // The person, who still sees two empty items, selects the first
    // line and cuts it.  All the editor can send is the text left.
    final cut = await core(
      Command.edit(chat: '#dev', id: 'notes', base: base, text: '- [ ] \n'),
      n++,
    );
    // What the person did was leave `- [ ] milk⏎`.  A core told which
    // line was cut could say so; this one is told a text, and takes it
    // for the first item kept and the second cut.
    expect(note(cut.last).text, '- [ ] \nmilk');
  }, skip: skip);
}
