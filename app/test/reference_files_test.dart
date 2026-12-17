// The simulated file scenario on the reference machine alone: what W02
// asks of a core, and what a core refuses.  differential_test.dart
// holds the same stories against the real core.

import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/core/reference_files.dart';

import 'support/commands.dart';

const mb = 1024 * 1024;

String brief(Snapshot s) {
  final f = s.files?.singleOrNull;
  return [
    if (s.fileError case final e?) 'refused $e',
    if (f != null)
      '${f.download}${f.waitingFor == null ? '' : '(${f.waitingFor})'} '
          '${f.bytes ~/ mb} ${f.controls.join('+')}',
  ].join(': ');
}

void main() {
  test('W02, step by step', () {
    final m = ReferenceMachine(digest: vectorDigest);
    final seen = w02Script.map(m.handleLine).toList();
    expect(seen.map(brief).toList(), [
      'offered 0 download',
      'fetching 0 cancel',
      'fetching 8 cancel',
      // The source is lost: what came is kept.
      'waiting(reachability) 8 cancel',
      // Cancelled once, at 8 MB: nothing is kept.
      'offered 0 download',
      'waiting(reachability) 0 cancel',
      'fetching 0 cancel',
      'fetching 8 cancel',
      'waiting(reachability) 8 cancel',
      // Offered again: the same card, untouched.
      'waiting(reachability) 8 cancel',
      // Reconnected without cancelling: on from 8 MB.
      'fetching 8 cancel',
      'cached 24 open+export+verify',
      'cached 24 open+export+verify',
      'cached 24 open+export+verify',
    ]);
    for (final s in seen) {
      expect(s.error, isNull);
      // One attachment: one card and one post, which name each other.
      final post = s.rows.where((r) => r.file != null).single;
      final card = s.files!.single;
      expect(post.id, casePost);
      expect((post.chat, post.author, post.text), ('#dev', 'mira', 'case.zip'));
      expect(card.postId, post.id);
      expect(card.ts, post.ts);
      expect(s.fileOf(post), same(card));
      expect(card.blob.id, blake3Vectors['25165824:case.zip']);
    }
    // A simulated core has no file to hand over.
    expect(seen.last.filePath, isNull);
  });

  test('a card says that its post was refused, until the post arrives', () {
    final m = ReferenceMachine(digest: vectorDigest);
    final seen = ownPostScript.map(m.handleLine).toList();
    FileRow card(Snapshot s, {required bool own}) =>
        s.files!.singleWhere((f) => f.outgoing == own);
    expect(
      [
        for (final s in seen)
          (
            s.rows.singleWhere((r) => r.id == ownCasePost).status,
            card(s, own: true).postRejected,
          ),
      ],
      [
        ('queued', null),
        ('queued', null),
        // Not on its way, so not refused.
        ('queued', null),
        ('sending', null),
        // Another attempt, and Mira's post, which is not ours to refuse.
        ('sending', null),
        ('sending', null),
        ('rejected', true),
        // Asking for a copy to be kept and withdrawing leave it said,
        ('rejected', true),
        ('rejected', true),
        // and so do the same offer again and asking to send once more.
        ('rejected', true),
        ('rejected', true),
        // The post arrived after all.
        ('sent', null),
        ('sent', null),
      ],
    );
    for (final s in seen) {
      // Said only where it is so, and never of Mira's file.
      final j = s.toJson()['files'] as List<Object?>;
      for (final f in j.cast<Map<String, Object?>>()) {
        expect(
          f.containsKey('post_rejected'),
          f['outgoing'] == true && f['post_rejected'] == true,
        );
      }
      if (s.seq! >= 2) expect(card(s, own: false).postRejected, isNull);
      expect(card(s, own: true).postId, ownCasePost);
    }
    expect(seen[5].error, isNotNull);
    expect([for (final s in seen) s.fileError], everyElement(isNull));
  });

  test('a refusal says its code three ways and changes nothing', () {
    final m = ReferenceMachine(digest: vectorDigest);
    for (final line in w02Script.take(3)) {
      m.handleLine(line);
    }
    String state() =>
        jsonEncode(m.handleLine('{"op":"snapshot"}').toJson()..remove('rev'));
    final before = state();
    for (final (line, code) in [
      (Command.fileProgress(bytes: 7 * mb).encode(), 'progress_out_of_bounds'),
      (Command.fileProgress(bytes: 25 * mb).encode(), 'progress_out_of_bounds'),
      (Command.fileProgress(bytes: 9 * mb, id: 'x').encode(), 'unknown_offer'),
      (fileAction('open', sender: 'mira'), 'unavailable'),
      (fileAction('export', sender: 'mira', path: 'p'), 'unavailable'),
      (fileAction('export', sender: 'mira'), 'invalid_command'),
      (fileAction('open'), 'invalid_command'),
      (fileAction('download', sender: 'noah'), 'wrong_peer'),
      (fileAction('download', id: 'x'), 'unknown_offer'),
      (fileAction('download', chat: '#general'), 'unknown_offer'),
      // What a sender does is asked of the local member's own offers,
      // of which there is none.
      (fileAction('revoke'), 'unknown_offer'),
      (fileAction('approve'), 'unknown_offer'),
      (fileAction('expire', sender: 'mira'), 'wrong_peer'),
      (fileAction('verify', sender: 'mira'), 'unavailable'),
      (Command.fileDeny(id: 'x').encode(), 'unknown_offer'),
      (Command.fileRecorder('retained').encode(), 'unknown_offer'),
      (
        '{"op":"file","action":{"op":"cancel_pending","seq":1}}',
        'stale_pending',
      ),
      (Command.fileOffer(size: 1).encode(), 'conflicting_offer'),
      (Command.fileOffer(filename: 'b').encode(), 'conflicting_offer'),
      (Command.fileOffer(id: 'y', chat: '#nope').encode(), 'invalid_offer'),
      (Command.fileOffer(id: 'y', chat: '@noah').encode(), 'invalid_offer'),
      (
        Command.fileOffer(id: 'y', filename: 'a/b').encode(),
        'invalid_filename',
      ),
      (Command.fileOffer(id: 'y', filename: '..').encode(), 'invalid_filename'),
      (
        Command.fileOffer(id: 'y', size: simulatedFileLimit + 1).encode(),
        'too_large',
      ),
      ('{"op":"file_offer","size":"1"}', 'invalid_command'),
      ('{"op":"file_source"}', 'invalid_command'),
      (
        '{"op":"file","action":{"op":"fly","chat":"#dev","id":"case"}}',
        'invalid_command',
      ),
    ]) {
      final s = m.handleLine(line);
      expect(
        (s.error, s.errorKind, s.fileError),
        (code, code, code),
        reason: line,
      );
      expect(state(), before, reason: line);
    }
    // The same offer again is the same offer, whenever it says it was
    // made; and a late reader changes nothing.
    for (final line in [
      Command.fileOffer(ts: 9).encode(),
      Command.fileProgress(bytes: 20 * mb, attempt: 0).encode(),
      Command.fileDeny(attempt: 0).encode(),
    ]) {
      expect(m.handleLine(line).error, isNull, reason: line);
      expect(state(), before, reason: line);
    }
    // A file as large as is allowed is allowed.
    final most = m.handleLine(
      Command.fileOffer(id: 'y', size: simulatedFileLimit).encode(),
    );
    expect(most.error, isNull);
    expect(most.fileMaxBytes, simulatedFileLimit);
  });

  test('an ordinary message in the way of the post refuses the offer', () {
    final m = ReferenceMachine(digest: vectorDigest);
    m.handleLine(
      jsonEncode({
        'op': 'incoming',
        'chat': '#dev',
        'id': casePost,
        'author': 'mira',
        'text': 'case.zip',
      }),
    );
    final s = m.handleLine(Command.fileOffer().encode(4));
    expect((s.seq, s.fileError), (4, 'file_post_failed'));
    // No card without its post.
    expect(s.files, isEmpty);
    expect(s.rows.single.file, isNull);
  });

  test('the page that ends with a card\'s post, and the one after it', () {
    final m = ReferenceMachine(digest: vectorDigest);
    for (final line in fileScripts['the page a card says its post is on']!.take(
      6,
    )) {
      expect(m.handleLine(line).error, isNull);
    }
    List<String> ids(Snapshot s) => [for (final r in s.rows) r.id];
    Snapshot page(Command c) => m.handleLine(c.encode(40));
    final one = page(
      Command.pageThrough(chat: '#dev', limit: 1, through: casePost),
    );
    expect(ids(one), [casePost]);
    expect(one.windows?.keys, ['#dev']);
    expect((one.windows?['#dev']?.start, one.windows?['#dev']?.total), (1, 4));
    expect(one.seq, 40);
    // The card is on every answer, whatever rows are.
    expect(one.files?.single.postId, casePost);
    expect(one.files?.single.ts, 7);
    expect(
      ids(page(Command.pageThrough(chat: '#dev', limit: 9, through: casePost))),
      ['a', casePost],
    );
    expect(
      ids(page(Command.pageAfter(chat: '#dev', limit: 1, after: casePost))),
      ['b'],
    );
    expect(
      ids(page(Command.pageAfter(chat: '#dev', limit: 9, after: casePost))),
      ['b', 'c'],
    );
    expect(
      ids(page(Command.pageAfter(chat: '#dev', limit: 9, after: 'c'))),
      isEmpty,
    );
    final lost = page(
      Command.pageThrough(chat: '#general', limit: 1, through: casePost),
    );
    expect(lost.errorKind, 'unknown_cursor');
    // A refusal, and a page, leave the subscription as it was.
    expect(ids(lost).toSet(), {'c', 'g'});
  });
}
