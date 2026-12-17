// Watching together through the real core and the reference machine:
// each story of `support/watch.dart` and random commands, the viewer's
// and the simulator's, among chat commands.  Snapshots must be
// identical, `watch`, `watch_stream`, `watch_available`,
// `watch_can_retry` and the error of each command included.
//
// Pair also checks every raw reply against LALIA_EMBEDDED_SIM when set.
// Needs LALIA_CORE to name the core executable.

import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/protocol.dart';

import 'differential_test.dart' show Pair;
import 'support/commands.dart';
import 'support/hegel.dart';
import 'support/rust_trace.dart';
import 'support/watch.dart';

void main() {
  final executable = childExecutable;
  final skip = executable == null ? 'LALIA_CORE is not set' : null;

  group('the core and the reference machine agree on', () {
    for (final story in watchStories.entries) {
      test(story.key, () async {
        final pair = await Pair.start(executable!);
        try {
          var last = Snapshot.empty;
          for (final (i, step) in story.value.indexed) {
            final sent = step.line(last);
            last = await pair.send(sent);
            final why = 'step $i: $sent\n${jsonEncode(last.watch?.toJson())}';
            expect(last.errorKind, step.error, reason: why);
            if (step.status != null) {
              expect(last.watch?.status ?? 'none', step.status, reason: why);
            }
            expect(step.check?.call(last), isNull, reason: why);
          }
        } finally {
          await pair.close();
        }
      }, skip: skip);
    }
  });

  var steps = 0;
  final statuses = <String>{};
  final refusals = <String>{};
  final streams = <String>{};
  final reasons = <String>{};
  final pages = <String>{};

  property(
    'the core and the reference machine agree on watching, among chat',
    (tc) async {
      final pair = await Pair.start(executable!);
      try {
        var last = await pair.send('{"op":"snapshot"}');
        var rows = const <Row>[];
        List<Doc>? notes = const [];
        final seen = <WatchRoom>[];
        // Sometimes from a room of the viewer's that was interrupted and
        // can be resumed: what Mira can only ask to host over.
        if (tc.draw(booleans(p: 0.15))) {
          for (final step in [
            host(),
            sim('watch_disconnect'),
            line({
              'op': 'watch',
              'action': {'op': 'retry'},
            }),
          ]) {
            last = await pair.send(step.line(last));
          }
        }
        final n = tc.draw(integers(min: 1, max: 40));
        for (var i = 0; i < n; i++) {
          final command = tc.draw(booleans(p: 0.8))
              ? drawWatchCommand(tc, last, seen: seen)
              // Chat, notes, and windows and pages of history.
              : drawCommand(tc, aim: rows, notes: notes, windows: true);
          last = await pair.send(jsonEncode(command));
          rows = [...last.rows, ...?last.extra];
          notes = last.docs;
          streams.add(last.watchStream ?? 'unsaid');
          if (last.watch?.reason case final reason?) reasons.add(reason);
          if (last.watch?.peerWantsToHost ?? false) {
            reasons.add('wants to host');
          }
          if (command['op'] == 'snapshot' && command.length > 1) {
            pages.add(last.errorKind ?? 'accepted');
          }
          final room = last.watch;
          if (room != null) seen.add(room);
          steps++;
          statuses.add(room?.status ?? 'none');
          if (command['op'].toString().startsWith('watch')) {
            refusals.add(last.errorKind ?? 'accepted');
          }
        }
      } finally {
        await pair.close();
      }
    },
    testCases: 600,
    skip: skip,
  );

  // A generator that only ever drew refusals, or never left the preview,
  // would prove nothing.  What it draws is chance, and chance has left
  // out, in one run or another, a speed out of range and a guest's own
  // leaving.  So this names only what some thousands of steps meet
  // hundreds of times over, and for the rest asks how much was met, not
  // which; each rare outcome has its step in the stories above.
  test('the random commands reached every kind of room', () {
    printOnFailure('$steps steps, $statuses, $refusals, $streams, $reasons');
    expect(streams, {'offline', 'negotiating', 'ready'});
    expect(reasons, contains('disconnected'));
    expect(reasons.length, greaterThanOrEqualTo(3));
    // Pages of history were asked for among it all.
    expect(pages, contains('accepted'));
    expect(statuses, containsAll(['none', 'preview', 'interrupted']));
    expect(statuses.length, greaterThanOrEqualTo(6));
    const known = {
      'accepted', 'no_session', 'wrong_session', 'stale_revision', //
      'stale_request', 'not_joined', 'not_controller', 'not_host',
      'room_active', 'disconnected', 'interrupted', 'ended', 'busy',
      'invalid_command', 'invalid_position', 'invalid_rate', 'not_allowed',
      'invalid_session', 'no_request',
    };
    expect(refusals, containsAll(['accepted', 'no_session']));
    expect(refusals.intersection(known).length, greaterThanOrEqualTo(13));
  }, skip: skip);
}
