// What a file's card says and offers, for every row a core could send.

import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/file_card.dart';

import 'support/hegel.dart';

const mb = 1024 * 1024;

FileRow row({
  String download = 'offered',
  String access = 'open',
  int bytes = 0,
  int size = 24 * mb,
  String? waitingFor,
  String? failure,
  bool retryable = false,
  bool outgoing = false,
  String retention = 'unrequested',
  int? savedBytes,
  String? refusal,
  bool senderOnline = true,
  bool recorderOnline = true,
  bool? checking,
  String? lastCheck,
  List<String> controls = const [],
  Map<String, Object?>? handoffErrors,
  bool? postRejected,
}) => FileRow(
  chat: '#dev',
  id: 'case',
  sender: outgoing ? 'will' : 'mira',
  recipient: outgoing ? 'mira' : 'will',
  filename: 'case.zip',
  outgoing: outgoing,
  blob: Blob(id: 'c2', size: size),
  access: access,
  download: download,
  checking: checking,
  lastCheck: lastCheck,
  bytes: bytes,
  waitingFor: waitingFor,
  failure: failure,
  retryable: retryable,
  refusal: refusal,
  senderOnline: senderOnline,
  sourceStatus: 'allowed',
  retention: retention,
  savedBytes: savedBytes,
  recorder: outgoing ? 'mira' : 'will',
  canApprove: controls.contains('approve'),
  controls: controls,
  recorderOnline: recorderOnline,
  handoffErrors: handoffErrors,
  postRejected: postRejected,
);

/// The states the contract names, and some it does not.
const downloads = [
  'offered', 'waiting', 'fetching', 'verifying', 'publishing', 'cached', //
  'failed', 'closed', 'teleporting', '',
];
const accesses = ['open', 'revoked', 'expired', 'paused'];
const waits = [
  null,
  'reachability',
  'retention',
  'source_failed',
  'source_denied',
  'moon', //
];
const failures = [null, 'integrity', 'disk', 'gremlins'];
const retentions = [
  'unrequested', 'saving', 'retained', 'refused', 'revoked', 'expired', //
  'engraved',
];
const refusals = [null, 'policy', 'cancelled', 'source_denied', 'mood'];
const controlPool = [
  'download', 'cancel', 'open', 'export', 'approve', 'revoke', 'expire',
  'verify', 'levitate', '', //
];
const checks = [null, null, 'verified', 'unverifiable', 'lost', 'dreamt'];
const sizes = [
  0,
  1,
  1023,
  1024,
  1536,
  24 * mb,
  8 * 1024 * mb,
  9007199254740991,
];

FileRow drawRow(TestCase tc, {int? size, int? bytes}) {
  final int total = size ?? tc.draw(sampled<int>(sizes));
  return row(
    download: tc.draw(sampled(downloads)),
    access: tc.draw(sampled(accesses)),
    size: total,
    // Mostly within the file; a core gone wrong may say anything.
    bytes:
        bytes ??
        (tc.draw(booleans(p: 0.9))
            ? tc.draw(integers(min: 0, max: total))
            : tc.draw(sampled<int>([-1, total + 1, 9007199254740991]))),
    waitingFor: tc.draw(sampled(waits)),
    failure: tc.draw(sampled(failures)),
    retryable: tc.draw(booleans()),
    outgoing: tc.draw(booleans(p: 0.3)),
    retention: tc.draw(sampled(retentions)),
    savedBytes: tc.draw(booleans())
        ? tc.draw(integers(min: 0, max: total))
        : null,
    refusal: tc.draw(sampled(refusals)),
    senderOnline: tc.draw(booleans()),
    recorderOnline: tc.draw(booleans()),
    checking: tc.draw(sampled(const [null, false, true])),
    lastCheck: tc.draw(sampled(checks)),
    controls: tc.draw(lists(sampled(controlPool), maxSize: 4)),
  );
}

FilePending? drawPending(TestCase tc) => tc.draw(booleans(p: 0.2))
    ? FilePending(
        seq: 1,
        op: tc.draw(sampled(const ['open', 'export', 'offer', 'future'])),
        chat: tc.draw(sampled(const ['#dev', '#general'])),
        id: 'case',
      )
    : null;

void main() {
  property('a card offers only what the core allows, and always says '
      'something', (tc) {
    final f = drawRow(tc);
    final pending = drawPending(tc);
    final busy = tc.draw(booleans(p: 0.2));
    final view = fileCard(f, pending: pending, busy: busy);
    final why = '${f.toJson()} $pending';
    // Never more than the controls, each at most as often, in order.
    // But for the way to stop what the core is doing on disk for it,
    // which is no control of the card's and comes last.
    final stop = [
      for (final a in view.actions)
        if (a.op == stopWork) a,
    ];
    final mine =
        pending != null &&
        filePendingIs(pending, f, twin: false) &&
        pending.seq != null;
    expect(stop, hasLength(mine ? 1 : 0), reason: why);
    if (mine) expect(view.actions.last.op, stopWork, reason: why);
    final ops = [
      for (final a in view.actions)
        if (a.op != stopWork) a.op,
    ];
    final allowed = [
      for (final op in f.controls)
        if (ops.contains(op)) op,
    ];
    expect(ops, allowed, reason: why);
    for (final a in view.actions) {
      expect(a.label.trim(), isNotEmpty, reason: why);
      if (busy && a.op != stopWork) expect(a.enabled, isFalse, reason: why);
    }
    expect(view.status.trim(), isNotEmpty, reason: why);
    expect(view.title, 'case.zip');
    expect(view.size.trim(), isNotEmpty);
    final progress = view.progress;
    if (progress != null) {
      expect(progress, inInclusiveRange(0, 1), reason: why);
    }
    // What this app does not know, it says it does not know.
    final strange =
        !downloads.take(8).contains(f.download) && !f.outgoing ||
        f.outgoing && f.access == 'open' && f.retention == 'engraved' ||
        !f.outgoing &&
            f.download == 'cached' &&
            f.lastCheck == 'dreamt' &&
            f.checking != true;
    if (strange && pending == null) {
      expect(view.tone, FileTone.unknown, reason: why);
      expect(view.status, contains('Update Lalia'), reason: why);
    }
  });

  property('the bar never goes back as bytes come', (tc) {
    final size = tc.draw(sampled(sizes));
    final a = tc.draw(integers(min: 0, max: size));
    final b = tc.draw(integers(min: a, max: size));
    final shape = drawRow(tc, size: size, bytes: 0);
    FileCardView at(int bytes) => fileCard(
      row(
        download: shape.download,
        access: shape.access,
        size: size,
        bytes: bytes,
        waitingFor: shape.waitingFor,
        failure: shape.failure,
        retryable: shape.retryable,
        controls: shape.controls,
      ),
    );
    final before = at(a).progress, after = at(b).progress;
    // Whether there is a bar is the state's to say, not the count's.
    expect(before == null, after == null);
    if (before != null && after != null) {
      expect(after, greaterThanOrEqualTo(before));
      if (b == size) expect(after, 1);
    }
  });

  property('byte counts read as sizes and never say more than is there', (tc) {
    final size = tc.draw(
      tc.draw(booleans()) ? sampled(sizes) : integers(min: 0, max: 1 << 50),
    );
    final bytes = tc.draw(integers(min: 0, max: size));
    final text = byteSize(size);
    final m = RegExp(
      r'^(\d+)(?:\.(\d))? (B|KB|MB|GB|TB|PB|EB)$',
    ).firstMatch(text);
    expect(m, isNotNull, reason: text);
    // The number shown, in its unit, is no more than the count, and
    // less than one unit above it.
    final unit = BigInt.from(
      1024,
    ).pow(const ['B', 'KB', 'MB', 'GB', 'TB', 'PB', 'EB'].indexOf(m![3]!));
    final shown =
        (BigInt.parse(m[1]!) * BigInt.from(10) + BigInt.parse(m[2] ?? '0')) *
        unit;
    final exact = BigInt.from(size) * BigInt.from(10);
    expect(shown <= exact, isTrue, reason: text);
    expect(exact - shown < unit * BigInt.from(10), isTrue, reason: text);
    expect(int.parse(m[1]!), lessThan(1024), reason: text);
    // Progress is said in the unit of the whole.
    final progress = byteProgress(bytes, size);
    expect(progress, endsWith(' of ${text.split(' ').first} ${m[3]}'));
    expect(byteProgress(size, size), '${text.split(' ').first} of $text');
  });

  test('byte counts, by example', () {
    expect(byteSize(0), '0 B');
    expect(byteSize(1023), '1023 B');
    expect(byteSize(1024), '1 KB');
    expect(byteSize(1536), '1.5 KB');
    expect(byteSize(24 * mb), '24 MB');
    expect(byteSize(24 * mb - 1), '23.9 MB');
    expect(byteSize(8 * 1024 * mb), '8 GB');
    expect(byteSize(150 * mb + mb ~/ 2), '150 MB');
    expect(byteSize(0x7fffffffffffffff), '7.9 EB');
    expect(byteSize(-5), '0 B');
    expect(byteProgress(8 * mb, 24 * mb), '8 of 24 MB');
    expect(byteProgress(0, 24 * mb), '0 of 24 MB');
    expect(byteProgress(24 * mb, 24 * mb), '24 of 24 MB');
    expect(byteProgress(mb ~/ 2, 24 * mb), '0.5 of 24 MB');
    expect(byteProgress(0, 0), '0 of 0 B');
    // A count gone wrong is held to the file.
    expect(byteProgress(99 * mb, 24 * mb), '24 of 24 MB');
    expect(byteProgress(-1, 24 * mb), '0 of 24 MB');
  });

  // An offer that is over cannot be fetched again, so a copy that is
  // gone is gone for good: the card must say both, whatever the core
  // calls the state it is then in.
  test('a file both lost and no longer shared says both', () {
    for (final access in const ['revoked', 'expired']) {
      for (final download in downloads) {
        for (final (failure, lastCheck) in const [
          ('disk', null),
          (null, 'lost'),
          ('disk', 'lost'),
        ]) {
          final view = fileCard(
            row(
              download: download,
              access: access,
              failure: failure,
              lastCheck: lastCheck,
              checking: false,
              bytes: 24 * mb,
            ),
          );
          final why = '$download $access $failure $lastCheck: ${view.status}';
          expect(
            view.status,
            anyOf(contains('lost'), contains('did not find')),
            reason: why,
          );
          expect(
            view.status,
            access == 'revoked' ? contains('withdr') : contains('ended'),
            reason: why,
          );
          expect(view.status, isNot(contains('On this device ·')), reason: why);
          if (view.tone != FileTone.unknown) {
            expect(view.tone, FileTone.problem, reason: why);
          }
        }
      }
    }
    // By example, and the copy that is there is not called lost.
    expect(
      fileCard(
        row(download: 'closed', access: 'revoked', failure: 'disk'),
      ).status,
      'mira withdrew this file · the copy on this device was lost',
    );
    expect(
      fileCard(
        row(download: 'failed', access: 'expired', failure: 'disk'),
      ).status,
      'Sharing of this file has ended · the copy on this device was lost',
    );
    expect(
      fileCard(
        row(download: 'cached', access: 'revoked', lastCheck: 'lost'),
      ).status,
      'mira withdrew this file · the last check did not find the copy',
    );
    expect(
      fileCard(
        row(download: 'cached', access: 'revoked', lastCheck: 'verified'),
      ).status,
      'On this device · mira has withdrawn the offer · checked',
    );
    expect(
      fileCard(row(download: 'closed', access: 'revoked')).status,
      'mira withdrew this file',
    );
  });

  // To stop a copy being saved for the sender is to refuse this offer
  // for good: no later approval is taken.  The button says so; the one
  // that stops a download of one's own does not, as that can be asked
  // for again.
  test('stopping a copy kept for the sender says that it is for good', () {
    for (final download in const ['fetching', 'verifying', 'waiting']) {
      final kept = fileCard(
        row(
          download: download,
          retention: 'saving',
          bytes: 8 * mb,
          controls: ['cancel'],
        ),
      );
      expect(kept.actions.single.label, 'Stop, and never keep a copy');
      expect(
        kept.status,
        endsWith('· keeping a copy for mira'),
        reason: download,
      );
      final own = fileCard(
        row(download: download, bytes: 8 * mb, controls: ['cancel']),
      );
      expect(own.actions.single.label, 'Cancel');
      expect(own.status, isNot(contains('keeping a copy')));
    }
    // A sender's own card has no such button, whatever it is saving.
    final sender = fileCard(
      row(outgoing: true, retention: 'saving', controls: ['cancel', 'revoke']),
    );
    expect(sender.actions.first.label, 'Cancel');
    // And the sender is told that the refusal stands.
    expect(
      fileCard(
        row(outgoing: true, retention: 'refused', refusal: 'cancelled'),
      ).status,
      'mira stopped saving the copy and will not keep one',
    );
  });

  // A command that succeeded says only that this device saved it; the
  // card keeps what the other side then did not take.
  test('a copy declined by policy is said as that, with no reason guessed, '
      'and asking again is promised only where the core offers it', () {
    FileRow declined(List<String> controls) => row(
      outgoing: true,
      retention: 'refused',
      refusal: 'policy',
      controls: controls,
    );
    final again = fileCard(declined(['approve', 'revoke']), name: (who) => who);
    expect(
      again.status,
      'mira\'s device declined to keep this copy, and does not say why. '
      'Ask them, then choose "Keep a copy available" to ask again.',
    );
    expect(again.tone, FileTone.problem);
    expect(
      [for (final a in again.actions) a.label],
      ['Keep a copy available', 'Withdraw'],
    );
    // It may be full, or busy with an earlier copy: nothing says that
    // it never keeps copies.
    expect(again.status, isNot(contains('does not keep')));
    final never = fileCard(declined(['revoke']), name: (who) => who);
    expect(
      never.status,
      'mira\'s device declined to keep this copy, and does not say why.',
    );
  });

  test('each thing wrong with a card is said, whatever else is, and '
      'nothing that is not', () {
    // What says each fact, and says nothing else.
    final said = {
      'post': RegExp('refused the chat message'),
      'approve': RegExp('Approval not delivered'),
      'lost': RegExp('lost|did not find', caseSensitive: false),
      'closed': RegExp('withdr|ended|No longer'),
      'pending': RegExp('Opening…'),
    };
    const pending = FilePending(
      seq: 4,
      op: 'open',
      chat: '#dev',
      sender: null,
      id: 'case',
    );
    var cards = 0;
    for (final outgoing in [true, false]) {
      // How a copy is lost, which only one that came here can be, and
      // what a sender's card says of the copy kept for it.
      final ways = outgoing
          ? const [(null, 'unrequested'), (null, 'saving'), (null, 'refused')]
          : const [
              (null, 'unrequested'),
              ('disk', 'unrequested'),
              ('check', 'unrequested'),
              ('disk', 'saving'),
            ];
      for (final (lost, retention) in ways) {
        for (var bits = 0; bits < 16; bits++) {
          final facts = {
            'post': bits & 1 != 0,
            'approve': bits & 2 != 0,
            'closed': bits & 4 != 0,
            'pending': bits & 8 != 0,
            'lost': lost != null,
          };
          final f = row(
            outgoing: outgoing,
            access: facts['closed']! ? 'revoked' : 'open',
            download: outgoing
                ? 'offered'
                : lost == 'disk'
                ? 'failed'
                : lost == 'check'
                ? 'cached'
                : facts['closed']!
                ? 'closed'
                : 'offered',
            failure: lost == 'disk' ? 'disk' : null,
            lastCheck: lost == 'check' ? 'lost' : null,
            retention: retention,
            savedBytes: retention == 'saving' ? mb : null,
            refusal: retention == 'refused' ? 'policy' : null,
            postRejected: facts['post']! ? true : null,
            handoffErrors: facts['approve']!
                ? {
                    'approve': {'reason': 'unsupported', 'lease': 1},
                  }
                : null,
            controls: const ['open', 'export', 'revoke'],
          );
          final card = fileCard(
            f,
            pending: facts['pending']! ? pending : null,
            name: (who) => who,
            postReason: 'no',
          );
          cards++;
          for (final MapEntry(key: fact, value: there) in facts.entries) {
            expect(
              said[fact]!.hasMatch(card.status),
              there,
              reason:
                  '${outgoing ? 'outgoing' : 'incoming'} $retention $facts: '
                  '${card.status}',
            );
          }
          // An approval that did not arrive is never a copy being saved.
          if (facts['approve']! && retention == 'saving' && outgoing) {
            expect(card.status, isNot(contains('Saving a copy with')));
          }
        }
      }
    }
    expect(cards, 7 * 16);
  });

  test('what the peer did not take of a request is said on the card', () {
    FileCardView saving(Map<String, Object?>? errors) => fileCard(
      row(
        outgoing: true,
        retention: 'saving',
        savedBytes: 0,
        controls: ['revoke'],
        handoffErrors: errors,
      ),
    );
    expect(saving(null).status, 'Saving a copy with mira · 0 of 24 MB');
    expect(saving(const {}).status, 'Saving a copy with mira · 0 of 24 MB');
    // An approval that did not arrive is not a copy being saved.
    final unsupported = saving({
      'approve': {'reason': 'unsupported', 'lease': 1},
    });
    expect(
      unsupported.status,
      'Approval not delivered. Check both peers support lease renewal, '
      'then reconnect.',
    );
    expect(unsupported.status, isNot(contains('Saving')));
    expect(unsupported.progress, isNull);
    expect(unsupported.tone, FileTone.problem);
    expect(unsupported.actions.single.op, 'revoke');
    expect(
      saving({
        'approve': {'reason': 'storage', 'lease': 2},
      }).status,
      'Approval not delivered (storage). Reconnect to send it again.',
    );
    // Both requests of a sender can have failed, and the card then
    // still says what the file is.
    final both = fileCard(
      row(
        outgoing: true,
        handoffErrors: {
          'offer': {'reason': 'closed', 'access': 'revoked'},
          'approve': {'reason': 'unsupported', 'lease': 1},
        },
      ),
    );
    expect(
      both.status,
      'The offer was not delivered (closed). Reconnect to send it again. · '
      'Approval not delivered. Check both peers support lease renewal, '
      'then reconnect. · Shared from this device',
    );
    // On a file received: the sender was not told of the copy.
    final kept = fileCard(
      row(
        download: 'cached',
        bytes: 24 * mb,
        retention: 'retained',
        handoffErrors: {
          'retention': {'reason': 'offline', 'lease': 2},
        },
      ),
    );
    expect(
      kept.status,
      'mira was not told of the copy kept here (offline). Reconnect to say '
      'it again. · On this device',
    );
    expect(kept.tone, FileTone.problem);
    // What this app does not know is said as it came, not dropped.
    final odd = fileCard(row(handoffErrors: {'engrave': 7}));
    expect(odd.status, contains('(engrave: unknown) · Update Lalia'));
    expect(odd.status, endsWith('Not downloaded'));
  });

  test('a post the peer refused is said, and the offer goes on', () {
    FileRow own(bool? rejected) => row(
      outgoing: true,
      controls: ['approve', 'revoke', 'expire'],
      postRejected: rejected,
    );
    final refused = fileCard(own(true), postReason: 'conflicting id');
    expect(
      refused.status,
      'Shared from this device · The other device refused the chat message '
      'for this file (conflicting id)',
    );
    // Nothing is offered to send the post again, and nothing is taken
    // away from what the offer allows.
    expect(
      [for (final a in refused.actions) a.op],
      ['approve', 'revoke', 'expire'],
    );
    expect(refused.actions.every((a) => a.enabled), isTrue);
    expect(
      fileCard(own(true)).status,
      'Shared from this device · The other device refused the chat message '
      'for this file',
    );
    // Absent is no, and so is a post taken after all.
    for (final rejected in const [null, false]) {
      expect(
        fileCard(own(rejected), postReason: 'conflicting id').status,
        'Shared from this device',
      );
    }
  });

  test('every state of the contract reads differently', () {
    final cards = <String, FileCardView>{
      'offered': fileCard(row(controls: ['download'])),
      'offered, source away': fileCard(
        row(senderOnline: false, controls: ['download']),
      ),
      for (final reason in waits)
        'waiting for $reason': fileCard(
          row(
            download: 'waiting',
            waitingFor: reason,
            bytes: 8 * mb,
            controls: ['cancel'],
          ),
        ),
      'waiting, may retry a failed source': fileCard(
        row(
          download: 'waiting',
          waitingFor: 'source_failed',
          retryable: true,
          bytes: 8 * mb,
          controls: ['download', 'cancel'],
        ),
      ),
      'waiting, offered again after a refusal': fileCard(
        row(
          download: 'waiting',
          waitingFor: 'source_denied',
          retryable: true,
          bytes: 8 * mb,
          controls: ['download', 'cancel'],
        ),
      ),
      'fetching': fileCard(
        row(download: 'fetching', bytes: 8 * mb, controls: ['cancel']),
      ),
      'verifying': fileCard(
        row(download: 'verifying', bytes: 24 * mb, controls: ['cancel']),
      ),
      'publishing': fileCard(
        row(download: 'publishing', bytes: 24 * mb, controls: ['cancel']),
      ),
      'cached': fileCard(
        row(download: 'cached', bytes: 24 * mb, controls: ['open', 'export']),
      ),
      'cached, being checked': fileCard(
        row(download: 'cached', bytes: 24 * mb, checking: true),
      ),
      for (final check in checks.skip(2))
        'cached, last check $check': fileCard(
          row(
            download: 'cached',
            bytes: 24 * mb,
            checking: false,
            lastCheck: check,
          ),
        ),
      'mine, saving, recipient away': fileCard(
        row(
          outgoing: true,
          retention: 'saving',
          savedBytes: 8 * mb,
          recorderOnline: false,
        ),
      ),
      for (final access in ['revoked', 'expired', 'paused']) ...{
        'cached, $access': fileCard(
          row(
            download: 'cached',
            access: access,
            bytes: 24 * mb,
            controls: ['open', 'export'],
          ),
        ),
        'closed, $access': fileCard(row(download: 'closed', access: access)),
      },
      for (final failure in failures)
        'failed: $failure': fileCard(
          row(
            download: 'failed',
            failure: failure,
            retryable: true,
            controls: ['download', 'cancel'],
          ),
        ),
      'failed to save a whole download': fileCard(
        row(
          download: 'failed',
          failure: 'disk',
          bytes: 24 * mb,
          retryable: true,
          controls: ['download', 'cancel'],
        ),
      ),
      'a state from the future': fileCard(row(download: 'teleporting')),
      for (final retention in retentions)
        'mine, $retention': fileCard(
          row(
            outgoing: true,
            retention: retention,
            savedBytes: retention == 'saving' ? 8 * mb : null,
            controls: ['open', 'revoke', 'expire'],
          ),
        ),
      for (final refusal in refusals.skip(1))
        'mine, refused for $refusal': fileCard(
          row(outgoing: true, retention: 'refused', refusal: refusal),
        ),
      'mine, recipient away': fileCard(
        row(outgoing: true, recorderOnline: false),
      ),
      for (final access in ['revoked', 'expired'])
        'mine, $access': fileCard(
          row(outgoing: true, access: access, download: 'closed'),
        ),
    };
    final by = <String, String>{};
    for (final MapEntry(key: state, value: card) in cards.entries) {
      final other = by[card.status];
      expect(other, isNull, reason: '"${card.status}": $state and $other');
      by[card.status] = state;
    }

    // And as the wireframe says it.
    expect(cards['offered']!.status, 'Not downloaded');
    expect(cards['offered']!.size, '24 MB');
    expect(
      cards['waiting for reachability']!.status,
      'Waiting for a source · 8 of 24 MB',
    );
    expect(cards['waiting for reachability']!.progress, closeTo(1 / 3, 1e-9));
    expect(cards['fetching']!.status, 'Downloading · 8 of 24 MB');
    expect(cards['cached']!.status, 'On this device');
    expect(cards['cached']!.progress, isNull);
    expect(
      [for (final a in cards['cached']!.actions) a.label],
      ['Open a copy…', 'Save a copy…'],
    );
    expect(
      cards['cached, being checked']!.status,
      'On this device · checking the copy…',
    );
    expect(cards['cached, last check verified']!.tone, FileTone.done);
    expect(cards['cached, last check lost']!.tone, FileTone.problem);
    expect(cards['cached, last check dreamt']!.tone, FileTone.unknown);
    expect(cards['waiting for moon']!.tone, FileTone.unknown);
    expect(cards['failed: gremlins']!.tone, FileTone.unknown);
    expect(cards['cached, paused']!.tone, FileTone.unknown);
    expect(cards['failed: integrity']!.actions.first.label, 'Try again');
    expect(cards['closed, revoked']!.actions, isEmpty);
    expect(cards['closed, revoked']!.tone, FileTone.closed);
  });

  test(
    'a control this app does not know is not offered, and is not hidden',
    () {
      final view = fileCard(row(controls: ['levitate', 'download']));
      expect([for (final a in view.actions) a.op], ['download']);
      expect(view.status, 'Not downloaded · Update Lalia to do more');
    },
  );

  test('a command still on the core\'s disk holds the card, and no other', () {
    const pending = FilePending(seq: 4, op: 'export', chat: '#dev', id: 'case');
    final f = row(
      download: 'cached',
      bytes: 24 * mb,
      controls: ['open', 'export'],
    );
    final held = fileCard(f, pending: pending);
    expect(held.status, 'Saving a copy…');
    expect(held.actions.map((a) => a.enabled), [false, false, true]);
    // It can be stopped, by the command's own seq, until it is too late
    // or has been asked; one that has no seq cannot be named.
    expect(held.actions.last.op, stopWork);
    expect(held.actions.last.label, 'Stop');
    FileCardView with_(FilePending p, {bool stoppable = true}) =>
        fileCard(f, pending: p, busy: true, stoppable: stoppable);
    expect(with_(pending).actions.last.enabled, isTrue);
    expect(with_(pending, stoppable: false).actions.last.enabled, isFalse);
    final finishing = with_(
      const FilePending(
        seq: 4,
        op: 'export',
        chat: '#dev',
        id: 'case',
        phase: 'finishing',
      ),
    );
    expect(finishing.actions.last.enabled, isFalse);
    expect(finishing.status, 'Saving a copy… · finishing');
    final stopping = with_(
      const FilePending(
        seq: 4,
        op: 'export',
        chat: '#dev',
        id: 'case',
        cancelling: true,
      ),
    );
    expect(stopping.actions.last.enabled, isFalse);
    expect(stopping.status, 'Saving a copy… · stopping');
    expect(
      with_(
        const FilePending(op: 'export', chat: '#dev', id: 'case'),
      ).actions.map((a) => a.op),
      ['open', 'export'],
    );
    const other = FilePending(
      seq: 4,
      op: 'export',
      chat: '#general',
      id: 'case',
    );
    final free = fileCard(f, pending: other);
    expect(free.status, 'On this device');
    expect(free.actions.map((a) => a.enabled), [true, true]);
    // How far the work on disk is, once that is known.
    const far = FilePending(
      seq: 4,
      op: 'export',
      chat: '#dev',
      id: 'case',
      phase: 'copying',
      bytes: 6 * mb,
      total: 24 * mb,
      cancelling: true,
    );
    final going = fileCard(f, pending: far);
    expect(going.status, 'Saving a copy… 6 of 24 MB · stopping');
    expect(going.progress, 0.25);
    // A core that says whose card it is about is taken at its word:
    // either side may open its copy, and both may use one id.
    const opening = FilePending(
      seq: 6,
      op: 'open',
      chat: '#dev',
      sender: 'will',
      id: 'case',
    );
    final sent = row(outgoing: true, controls: ['open', 'revoke']);
    expect(fileCard(f, pending: opening).status, 'On this device');
    expect(fileCard(f, pending: opening).actions.first.enabled, isTrue);
    expect(fileCard(sent, pending: opening).status, 'Opening…');
    const theirs = FilePending(
      seq: 6,
      op: 'open',
      chat: '#dev',
      sender: 'mira',
      id: 'case',
    );
    expect(fileCard(f, pending: theirs).status, 'Opening…');
    expect(fileCard(sent, pending: theirs).status, 'Shared from this device');
    // One that does not say is not guessed at: with a card of that id
    // on each side, an opening is shown on neither.
    const unsaid = FilePending(seq: 6, op: 'open', chat: '#dev', id: 'case');
    expect(fileCard(f, pending: unsaid, twin: true).status, 'On this device');
    expect(
      fileCard(sent, pending: unsaid, twin: true).status,
      'Shared from this device',
    );
    expect(fileCard(f, pending: unsaid).status, 'Opening…');
    expect(fileCard(sent, pending: unsaid).status, 'Opening…');
    // What only one side does is that side's, said or not.
    expect(fileCard(f, pending: pending, twin: true).status, 'Saving a copy…');
    expect(
      fileCard(sent, pending: pending, twin: true).status,
      'Shared from this device',
    );
    // Reading a file to offer is about the sender's card alone.
    const offer = FilePending(seq: 5, op: 'offer', chat: '#dev', id: 'case');
    expect(fileCard(f, pending: offer).status, 'On this device');
    expect(
      fileCard(row(outgoing: true), pending: offer).status,
      'Reading the file…',
    );
  });

  test('every code of the contract has words of its own kind', () {
    for (final code in [
      'file_busy', 'file_post_failed', 'invalid_path', 'invalid_filename', //
      'too_large', 'file_changed', 'destination_exists', 'unavailable',
      'unknown_offer', 'closed', 'not_trusted', 'wrong_peer', 'not_sender',
      'not_recipient', 'invalid_offer', 'conflicting_offer', 'invalid_recorder',
      'file_handoff_failed', 'storage', 'reopen', 'invalid_stage',
      'invalid_snapshot',
    ]) {
      expect(fileErrorText(code), isNot(startsWith('File problem')));
    }
    // One it has never heard of is passed on as it came.
    expect(fileErrorText('quantum_flux'), 'File problem: quantum_flux');
  });
}
