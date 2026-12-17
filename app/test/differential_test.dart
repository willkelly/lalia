// Runs the same random commands through the real core and the Dart
// reference machine and requires identical snapshots, full and windowed,
// so each implementation of doc/contract.md checks the other.
//
// Needs LALIA_CORE to name the core executable.

import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/note_text.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/core/reference_files.dart';

import 'support/commands.dart';
import 'support/hegel.dart';
import 'support/rust_trace.dart';

/// A decoded snapshot with the error text reduced to whether there was
/// one; the contract leaves the wording free.  It leaves the splices that
/// lead to a note's text free as well, so those are left out here and
/// checked by [follows].  Everything else, including fields this app does
/// not read, must match exactly.
///
/// The note of the chat [unsure], if there is one, has just merged a
/// large draft with somebody else's edit, and its text and the title
/// read from it are the core's to choose: those are left out too.
///
/// A command about the account is [exact]: its errors are codes, which
/// the contract fixes, and they are compared as they are.
Object? normal(Object? snapshot, {String? unsure, bool exact = false}) =>
    snapshot is Map
    ? {
        for (final e in snapshot.entries) e.key: e.value,
        'error': exact ? snapshot['error'] : snapshot['error'] != null,
        if (snapshot['docs'] case final List<Object?> docs)
          'docs': [
            for (final doc in docs)
              if (doc is Map)
                {
                  for (final e in doc.entries)
                    if (e.key != 'splices' &&
                        !(doc['chat'] == unsure &&
                            const {'text', 'title'}.contains(e.key)))
                      e.key: e.value,
                }
              else
                doc,
          ],
      }
    : snapshot;

/// Half of a surrogate pair written as an escape: a line with one is
/// not JSON to the core, whatever the decoder here makes of it.
final _loneSurrogate = RegExp(
  r'\\u[dD][89abAB][0-9a-fA-F]{2}(?!\\u[dD][c-fC-F])|'
  r'(?<!\\u[dD][89abAB][0-9a-fA-F]{2})\\u[dD][c-fC-F][0-9a-fA-F]{2}',
);

/// Whether [line] is a command about the account.  One that no core
/// can read is a command about nothing.
bool aboutAccount(String line) {
  if (_loneSurrogate.hasMatch(line)) return false;
  try {
    return switch (jsonDecode(line)) {
      {'op': final String op} => const {
        'register_begin',
        'register_status',
        'register_finish',
        'register_cancel',
        'account_confirm',
        'account_error',
      }.contains(op),
      _ => false,
    };
  } on FormatException {
    return false;
  }
}

/// Requires the splices of each note in [next] to turn its text in
/// [last], the snapshot before, into its text now.
void follows(Snapshot last, Snapshot next, String reason) {
  final before = {for (final doc in last.docs ?? const <Doc>[]) doc.chat: doc};
  for (final doc in next.docs!) {
    final old = before[doc.chat];
    final splices = old == null ? null : doc.since(old);
    // The first answer has nothing to lead from; every later one does.
    expect(splices == null, old == null, reason: reason);
    if (old != null && splices != null) {
      expect(
        splices.fold(old.text, (text, splice) => splice.apply(text)),
        doc.text,
        reason: '${doc.chat}: $reason',
      );
    }
  }
}

/// The stories in which a large draft meets somebody else's edit, and
/// how often: the only texts that are not compared.
const crossings = {
  'a large draft, alone and over somebody else\'s edit': 1,
  // A full note drafted from nothing, over what was there by then.
  'the size of a note': 1,
};

/// Commands that give later ones a row to act on.
const seeds = [
  '{"op":"online","value":true}',
  '{"op":"online","value":false}',
  '{"op":"receipt","chat":"#dev","id":"m1","kind":"peer"}',
  '{"op":"timeout","chat":"@mira","id":"m2","attempt":1}',
  '{"op":"submit","chat":"#dev","id":"m1","text":"hi","reply":null}',
  '{"op":"submit","chat":"@mira","id":"m2","text":"hi","reply":null}',
  '{"op":"incoming","chat":"#dev","id":"m3","author":"mira","text":"yo"}',
  '{"op":"incoming","chat":"@mira","id":"m4","author":"mira","text":"yo"}',
  '{"op":"snapshot","limit":1}',
  '{"op":"snapshot","limit":2}',
];

/// A real core and a reference machine fed the same lines.
class Pair {
  Pair._(this._rust);

  static Future<Pair> start(String executable) async =>
      Pair._(await RustTrace.start(executable));

  final RustTrace _rust;
  late final ReferenceMachine _model = ReferenceMachine(digest: _digest);
  final List<String> _sent = [];

  /// The BLAKE3 digests the core has shown, by what they are of: the
  /// id of an offer, in the id of its post, and the size and name of a
  /// file, as its content.  The reference machine has no BLAKE3, so it
  /// is given these; everything else about a file is compared.
  final Map<String, String> digests = {};

  String _digest(String input) =>
      digests[input] ??
      (throw StateError('the core has shown no digest of "$input"'));

  void _learn(Snapshot core) {
    for (final row in [...core.rows, ...?core.extra]) {
      final file = row.file;
      if (file == null) continue;
      final prefix = filePostId(file.sender, '');
      expect(row.id, startsWith(prefix));
      digests[file.id] = row.id.substring(prefix.length);
    }
    for (final file in core.files ?? const <FileRow>[]) {
      digests['${file.blob.size}:${file.filename}'] = file.blob.id;
    }
  }

  Snapshot _core = Snapshot.empty;
  Snapshot _expected = Snapshot.empty;

  /// The core's text of each chat's note at each revision.
  final Map<String, Map<int, String>> _texts = {};

  /// After how many lines the reference took its text from the core.
  int resynced = 0;

  /// If [line] is a draft that the core need not compare the way the
  /// reference does (see [beyondComparing]), the chat of its note, the
  /// revision it was made against and the draft.
  ({String chat, int base, String draft})? _large(String line) {
    Object? command;
    try {
      command = jsonDecode(line);
    } on FormatException {
      return null;
    }
    if (command case {
      'op': 'edit',
      'chat': final String chat,
      'base': final int base,
      'text': final String draft,
    }) {
      final old = _texts[chat]?[base];
      if (old != null && beyondComparing(old, draft)) {
        return (chat: chat, base: base, draft: draft);
      }
    }
    return null;
  }

  /// Sends [line] to both and requires the same answer, which it returns.
  ///
  /// One thing is not required.  When a large draft was made against a
  /// text that somebody has changed since, the two may merge it
  /// differently, and both be right.  Everything but the note's text
  /// and title is compared all the same, and the reference then takes
  /// the core's text, so that what follows is compared in full again.
  Future<Snapshot> send(String line) async {
    _sent.add(line);
    final large = _large(line);
    Doc? note(Snapshot s) =>
        s.docs?.where((d) => d.chat == large?.chat).firstOrNull;
    final before = note(_core)?.revision;
    final commands = 'commands:\n${_sent.join('\n')}';
    final reply = await _rust.send(line, commands);
    final reason = '$commands\ncore: $reply';
    final core = Snapshot.decode(reply);
    // The core first, for the digests the reference is to answer with.
    _learn(core);
    final Snapshot expected;
    try {
      expected = _model.handleLine(line);
    } on StateError catch (e) {
      fail('$e\n$reason');
    }
    final made = note(core);
    // The text the draft was made against has been changed since.
    final crossed = switch ((large, made, before)) {
      (final large?, final made?, final before?)
          when core.error == null && large.base < before =>
        (chat: large.chat, text: made.text),
      _ => null,
    };
    final exact = aboutAccount(line);
    final theirs = normal(
      jsonDecode(reply),
      unsure: crossed?.chat,
      exact: exact,
    );
    final ours = normal(expected.toJson(), unsure: crossed?.chat, exact: exact);
    expect(theirs, ours, reason: reason);
    follows(_core, core, 'the core, $reason');
    follows(_expected, expected, 'the reference machine, $reason');
    for (final doc in core.docs ?? const <Doc>[]) {
      (_texts[doc.chat] ??= {})[doc.revision] = doc.text;
    }
    _core = core;
    if (crossed == null) {
      if (large != null && made != null && core.error == null) {
        // Nobody else had a hand in it: the text is the draft.
        expect(made.text, large.draft, reason: reason);
      }
      return _expected = expected;
    }
    resynced++;
    _model.adopt(crossed.chat, crossed.text);
    return _expected = core;
  }

  Future<void> close() => _rust.close();
}

void main() {
  final executable = childExecutable;
  final skip = executable == null ? 'LALIA_CORE is not set' : null;

  test(
    'the core and the reference machine agree',
    () async {
      var steps = 0;
      await checkProperty((tc) async {
        final pair = await Pair.start(executable!);
        try {
          var rows = const <Row>[];
          List<Doc>? notes = const [];
          var files = const <FileRow>[];
          final seeded = tc.draw(lists(sampled(seeds), maxSize: 8));
          final n = tc.draw(integers(min: 1, max: 30));
          for (var i = 0; i < seeded.length + n; i++) {
            final line = i < seeded.length
                ? seeded[i]
                : tc.draw(booleans(p: 0.05))
                ? tc.draw(sampled(const ['', '{', '[]', '"x"', '{"op":null}']))
                : jsonEncode(
                    drawCommand(
                      tc,
                      aim: rows,
                      notes: notes,
                      windows: true,
                      account: true,
                      files: files,
                    ),
                  );
            final answer = await pair.send(line);
            steps++;
            rows = [...answer.rows, ...?answer.extra];
            notes = answer.docs;
            files = answer.files ?? const [];
          }
          // Every text was compared: a step where it was not is one where
          // the reference machine was told the answer, and this draws
          // drafts too small for that, or it would prove little about
          // merging.
          expect(pair.resynced, 0);
        } finally {
          await pair.close();
        }
      }, testCases: 1000);
      expect(steps, greaterThan(1000));
      // A thousand cases take as long as they take, as for any property.
    },
    skip: skip,
    timeout: Timeout.none,
  );

  test('reaction commands agree on unknown removals and opid replay', () async {
    final pair = await Pair.start(executable!);
    addTearDown(pair.close);
    await pair.send('{"op":"submit","chat":"#dev","id":"x","text":"hi"}');
    Future<Snapshot> change(String who, String emoji, bool want, String id) =>
        pair.send(
          jsonEncode({
            'op': who == 'will' ? 'react' : 'reacted',
            'chat': '#dev',
            'msg': 'x',
            'emoji': emoji,
            'want': want,
            'opid': id,
            if (who != 'will') 'member': who,
          }),
        );

    const members = ['will', 'mira'];
    for (final who in members) {
      expect((await change(who, 'unknown', false, 'skip')).error, isNull);
      final replay = await change(who, 'unknown', true, 'skip');
      expect(replay.rows.single.reactions, isEmpty);
    }
    // Leave exactly enough room for 👍. An unknown removal that allocated
    // a key would have used that room; ignoring its opid would too.
    final filler = '🎉' * ((1024 * 1024 - 2 * 128 - 4) ~/ 4);
    expect((await change('mira', filler, true, 'add')).error, isNull);
    expect((await change('mira', filler, false, 'remove')).error, isNull);
    for (final who in members) {
      final refused = await change(who, 'large', true, 'try');
      expect(refused.error, isNotNull);
      final added = await change(who, '👍', true, 'try');
      expect(added.error, isNull);
      expect(added.rows.single.reactions['👍']!.members, contains(who));
      expect((await change(who, 'large', true, 'try')).error, isNull);
    }
  }, skip: skip);

  test('the digests written down are the core\'s', () async {
    final pair = await Pair.start(executable!);
    try {
      await pair.send(Command.fileOffer().encode());
      await pair.send(Command.fileOffer(id: 'q').encode());
      expect(pair.digests, blake3Vectors);
    } finally {
      await pair.close();
    }
  }, skip: skip);

  group('the core and the reference machine agree on', () {
    final scripts = {
      ...deliveryScripts,
      ...noteScripts,
      ...fileScripts,
      'history windows': windowScript,
      ...accountScripts,
    };
    for (final script in scripts.entries) {
      test(script.key, () async {
        final pair = await Pair.start(executable!);
        try {
          for (final line in script.value) {
            await pair.send(line);
          }
          expect(pair.resynced, crossings[script.key] ?? 0);
          // A story names a post by a digest written down beforehand.
          for (final MapEntry(key: of, value: digest) in pair.digests.entries) {
            expect(blake3Vectors[of] ?? digest, digest, reason: of);
          }
        } finally {
          await pair.close();
        }
      }, skip: skip);
    }
  });
}
