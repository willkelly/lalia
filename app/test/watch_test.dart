// The watch room's view and machine (`lib/ui/watch.dart`): what holds
// of the view for any room a core could show, known to this version or
// not; the rule for the playhead; and, on the reference core, what holds
// whatever the person and the other viewer do.

import 'dart:async';
import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';
import 'package:lalia/ui/watch.dart';

import 'support/hegel.dart';
import 'support/player.dart' show roomJson;

const _statuses = [
  'preview', 'syncing', 'in_sync', 'paused_here', 'interrupted', 'ended', //
  'dismissed', 'buffering', '',
];
const _controls = [
  'join', 'dismiss', 'reopen', 'host', 'resume', 'pause_for_me', 'rejoin', //
  'ready', 'leave', 'play', 'pause', 'seek', 'set_rate', 'grant', 'decline',
  'release', 'reclaim', 'request', 'cancel', 'escape', 'retry', 'abandon',
  'teleport',
];
const _codes = [
  'busy', 'room_active', 'disconnected', 'interrupted', 'ended', //
  'no_session', 'wrong_session', 'not_joined', 'stale_revision',
  'future_revision', 'stale_membership', 'stale_grant', 'stale_request',
  'stale_response', 'no_request', 'not_host', 'not_controller', 'not_allowed',
  'invalid_actor', 'invalid_command', 'invalid_session', 'invalid_rate',
  'invalid_position', 'unsupported', 'clock', 'exhausted', 'refused',
  'something_new',
];

/// Any view a core might send, sensible or not: every status and control
/// this version knows and some it does not, with or without each field
/// that is not promised.
WatchRoom drawRoom(TestCase tc) {
  T pick<T>(List<T> xs) => tc.draw(sampled(xs));
  final status = pick(_statuses);
  if (status.isEmpty) {
    return WatchRoom.fromJson({
      'error': pick(const ['clock', 'weather']),
      if (tc.draw(booleans())) 'session': 's',
      'pending': tc.draw(booleans()),
      'controls': tc.draw(lists(sampled(_controls), maxSize: 3)),
    });
  }
  final duration = pick(const [1, 3000, 1690000, 9007199254740991]);
  final position = tc.draw(integers(min: 0, max: duration));
  final paused = status == 'paused_here';
  final ids = pick(const [
    <String>[],
    ['mira'],
    ['mira', 'will'],
    ['will'],
  ]);
  final host = pick(const ['mira', 'will']);
  final full = playerStatuses.contains(status) || tc.draw(booleans());
  return WatchRoom.fromJson({
    'status': status,
    'session': 's',
    'chat': '#dev',
    'controls': tc.draw(lists(sampled(_controls), maxSize: 8)).toSet().toList(),
    if (tc.draw(booleans())) 'title': pick(['Alpine Light', '', 'x' * 90]),
    if (tc.draw(booleans())) 'host': host,
    if (tc.draw(booleans())) 'subtitles': 'cy',
    if (full) ...{
      'revision': tc.draw(integers(min: 0, max: 9)),
      'pending': tc.draw(booleans(p: 0.2)),
      'online': tc.draw(booleans()),
      'title': pick(const ['Alpine Light', 'Forest at dusk']),
      'duration_ms': duration,
      'me': 'will',
      'host': host,
      'peer': 'mira',
      'controller': pick(const ['mira', 'will', null]),
      'can_control': tc.draw(booleans()),
      'reason': pick(const [
        null, 'left', 'host_left', 'disconnected', 'peer_escaped', 'rain', //
      ]),
      if (tc.draw(booleans())) 'peer_wants_to_host': tc.draw(booleans()),
      'members': [
        for (final id in ids)
          {
            'id': id,
            'label': id == 'will' ? 'You' : 'Mira',
            'me': id == 'will',
            'host': id == host,
            'requesting': tc.draw(booleans(p: 0.2)),
          },
      ],
      'position_ms': paused
          ? tc.draw(integers(min: 0, max: duration))
          : position,
      'group_position_ms': position,
      'playing': tc.draw(booleans()),
      'rate_milli': pick(const [1000, 250, 4000, 1500, 0, 100, 90000]),
      'as_of_ms': tc.draw(integers(min: 0, max: 100000)),
      'peer_requesting': tc.draw(booleans(p: 0.3)),
      'requesting': tc.draw(booleans(p: 0.2)),
      'target': pick(const [null, '1:2:0']),
    },
  });
}

/// Where the group should be, from the numbers in a snapshot alone.
int? _projected(WatchRoom room, int elapsed) {
  final duration = room.durationMs, start = room.groupPositionMs;
  if (start == null || duration == null) return null;
  final speed = room.rateMilli.clamp(250, 4000);
  final advance = room.playing ? elapsed * speed ~/ 1000 : 0;
  return (start + advance).clamp(0, duration);
}

/// The window's own state around [room]: sampled at [atMs], with or
/// without a refusal, a title being chosen and an action under way.
WatchUi drawUi(TestCase tc, WatchRoom? room, {int atMs = 0}) {
  final ui = WatchUi()
    ..watches = room != null || tc.draw(booleans(p: 0.9))
    ..available = tc.draw(booleans())
    ..canRetry = tc.draw(booleans())
    ..stream = tc.draw(
      sampled(const [null, 'offline', 'negotiating', 'ready', 'warming']),
    )
    ..simulated = tc.draw(booleans())
    ..room = room
    ..open = tc.draw(booleans());
  ui.baseline = room == null
      ? null
      : Baseline(room, atMs, manual: ui.simulated);
  if (tc.draw(booleans(p: 0.3))) {
    ui.problem = WatchProblem(tc.draw(sampled(_codes)), 'join');
  }
  if (tc.draw(booleans(p: 0.3))) {
    ui.browsing = '#dev';
    if (tc.draw(booleans())) ui.chosen = mediaCollection.first.id;
  }
  if (tc.draw(booleans(p: 0.2))) ui.outstanding[1] = 'join';
  return ui;
}

/// A core that counts what it is sent.
class Counted implements Core {
  final ReferenceCore inner = ReferenceCore();
  final List<Command> sent = [];

  @override
  Stream<Snapshot> get snapshots => inner.snapshots;

  @override
  void send(Command command, int seq) {
    sent.add(command);
    inner.send(command, seq);
  }

  @override
  Future<void> close() => inner.close();
}

void main() {
  property('the connection can veto retry in any room, even a broken view', (
    tc,
  ) {
    final room = tc.draw(booleans())
        ? WatchRoom.fromJson({
            ...drawRoom(tc).json,
            'controls': ['retry'],
            'pending': false,
          })
        : null;
    WatchArrived offline({bool? canRetry, String? reason}) => WatchArrived(
      watches: true,
      stream: 'offline',
      available: false,
      canRetry: canRetry,
      retryError: reason,
      room: room,
      atMs: 0,
    );
    const press = ActionPressed('retry', nowMs: 0);
    var ui = WatchUi();
    for (final reason in [null, 'unsupported', 'future']) {
      final (next, sent) = watchStep(
        ui,
        offline(canRetry: false, reason: reason),
      );
      ui = next;
      expect(sent, isEmpty);
      final view = watchView(ui, nowMs: 0);
      expect(view.button('retry'), isNull);
      expect(
        view.banner?.contains('too old') ?? false,
        reason == 'unsupported',
      );
      if (reason == 'future') expect(view.banner, contains('future'));
      expect(watchStep(ui, press).$2, isEmpty);
    }
    // An older core can leave it to the room. A replacement connection
    // can explicitly offer retry again, but only the press sends it.
    final (older, _) = watchStep(ui, offline());
    expect(watchStep(older, press).$2.isNotEmpty, room != null);
    final (replaced, sent) = watchStep(ui, offline(canRetry: true));
    expect(sent, isEmpty);
    final (asking, retry) = watchStep(replaced, press);
    expect(retry.single.command.args['action'], {'op': 'retry'});
    expect(watchStep(asking, press).$2, isEmpty);
  });

  property('a similar chat or file failure is not a watch probe', (tc) {
    final code = tc.draw(
      sampled(['unsupported', 'busy', 'disconnected', 'future']),
    );
    final blocked = code == 'unsupported';
    final wire = {
      ...Snapshot.empty.toJson(),
      'rev': 1,
      'online': true,
      'watch_stream': 'offline',
      'watch_available': false,
      'watch_can_retry': !blocked,
      'watch': null,
      if (blocked) 'watch_retry_error': code,
      'error': code,
      'error_kind': code,
      'watch_retry_notice': code,
    };
    final notWatch = Snapshot.fromJson({
      ...wire,
      ...tc.draw(
        sampled(<Map<String, Object?>>[
          {'watch_retry_notice': null},
          {'watch_retry_notice': 'something_else'},
          {'seq': tc.draw(integers(min: 0, max: 10000))},
          {'error': 'could not save'},
          {'error_kind': null},
          {'file_error': code},
          {
            'error': 'file_busy',
            'error_kind': 'file_busy',
            'file_error': 'file_busy',
          },
        ]),
      ),
    });
    final chat = step(UiState(clientId: 't'), CoreSnapshot(notWatch)).state;
    expect(chat.lastError, isNotNull, reason: '${notWatch.toJson()}');
    final (ui, _) = watchStep(WatchUi(), WatchArrived.from(notWatch, atMs: 0));
    expect(ui.problem, isNull);
    final notice = Snapshot.fromJson({
      ...wire,
      'rev': 2,
      'file_error': 'storage',
    });
    final after = step(chat, CoreSnapshot(notice)).state;
    expect(after.lastError, chat.lastError);
    expect(after.fileNotice, contains('storage'));
    expect(after.core.error, isNull);
    final pending = WatchUi()..outstanding[1] = 'dismiss';
    final (watch, sent) = watchStep(
      pending,
      WatchArrived.from(notice, atMs: 0),
    );
    expect(watch.outstanding, pending.outstanding);
    expect(sent, isEmpty);
    expect(watch.problem?.code, blocked ? null : code);
  });

  property('the view of any room offers only what the room lists', (tc) {
    final room = tc.draw(booleans(p: 0.9)) ? drawRoom(tc) : null;
    final t0 = tc.draw(integers(min: 0, max: 1000));
    final ui = drawUi(tc, room, atMs: t0);
    final why = jsonEncode(ui.toJson());
    final times = [
      t0,
      for (final by in tc.draw(
        lists(integers(min: 0, max: 4000000), maxSize: 4),
      ))
        t0 + by,
    ]..sort();
    RoomView? last;
    for (final now in times) {
      // Never a crash, whatever the core said.
      final view = watchView(ui, nowMs: now);
      // Buttons come only from `controls`; with no room, only hosting
      // where there is a stream, asking for one where there is not, and
      // giving up one that is being set up.
      for (final b in view.buttons) {
        expect(b.label, isNotEmpty, reason: why);
        expect(b.label, isNot(b.op), reason: why);
        if (room != null) {
          expect(room.controls, contains(b.op), reason: why);
        } else {
          expect(ui.watches, isTrue, reason: why);
          if (b.op == 'abandon') {
            expect(ui.stream, 'negotiating', reason: why);
          } else {
            expect(b.op, ui.available ? 'host' : 'retry', reason: why);
          }
        }
      }
      if (room == null && ui.watches) {
        expect(
          view.button('abandon') != null,
          ui.stream == 'negotiating',
          reason: why,
        );
      }
      // Hosting over a room the other side hosted is an offer to it;
      // putting away one's own gives up resuming it.  Both are said.
      if (room != null && view.known && ui.browsing == null) {
        final interrupted = room.status == 'interrupted';
        final mine = room.host != null && room.host == room.me;
        if (view.button('host') case final host?) {
          expect(
            host.label == 'Offer to host',
            interrupted && !mine,
            reason: why,
          );
        }
        if (view.button('dismiss') case final dismiss?) {
          expect(
            dismiss.label,
            interrupted && mine ? 'Discard room' : 'Dismiss',
            reason: why,
          );
        }
      }
      // A speed is drawn as one a room can have.
      expect(
        const ['0.25×', '1×', '1.5×', '4×'],
        contains(view.rateLabel),
        reason: why,
      );
      // The other side's offer to host is said where it is made.
      if (room != null &&
          room.error == null &&
          room.status == 'interrupted' &&
          room.peerWantsToHost) {
        expect(view.banner, contains('wants to host'), reason: why);
      }
      expect(
        view.buttons.map((b) => b.op).toSet().length,
        view.buttons.length,
        reason: 'an action offered twice: $why',
      );
      expect(view.buttons.any((b) => b.op == 'ready'), isFalse, reason: why);
      expect(view.buttons.any((b) => b.op == 'teleport'), isFalse, reason: why);
      expect(view.canSeek, anyOf(isFalse, room?.allows('seek')), reason: why);
      // The state is always said.
      expect(view.status, isNotEmpty, reason: why);
      expect(view.statusLine, contains(view.status), reason: why);
      // The playhead stays on the media and never runs backwards; it
      // stands still while nothing plays here.
      final position = view.positionMs, duration = view.durationMs;
      final group = room == null
          ? null
          : _projected(room, ui.simulated ? 0 : now - t0);
      final here = room?.status == 'paused_here';
      expect(position, here ? room?.positionMs : group, reason: why);
      final joined = const {
        'syncing',
        'in_sync',
        'paused_here',
      }.contains(room?.status);
      final ended = joined && group == room?.durationMs;
      expect(view.ended, ended, reason: why);
      expect(
        view.playing,
        joined && !here && !ended && room?.playing == true,
        reason: why,
      );
      if (position != null) {
        expect(position, inInclusiveRange(0, duration ?? 0), reason: why);
        expect(view.fraction, inInclusiveRange(0, 1), reason: why);
        final before = last?.positionMs;
        if (before != null) {
          expect(position, greaterThanOrEqualTo(before), reason: why);
          // Nor while the core's clock is the simulator's, which
          // moves only with a snapshot.
          if (!(room?.playing ?? false) ||
              room?.status == 'paused_here' ||
              ui.simulated) {
            expect(position, before, reason: why);
          }
        }
      }
      if (view.playing) {
        expect(room?.playing, isTrue, reason: why);
        expect(room?.joined, isTrue, reason: why);
        expect(position, lessThan(duration!), reason: why);
      }
      // At the end there is nothing to play or pause.
      if (view.ended) {
        expect(view.button('play'), isNull, reason: why);
        expect(view.button('pause'), isNull, reason: why);
        expect(view.playing, isFalse, reason: why);
      }
      // A state this version does not know is said to be one, and only
      // the ways out of it are offered.
      final known =
          room == null ||
          room.error == null &&
              const {...playerStatuses, 'dismissed'}.contains(room.status);
      expect(view.known, known, reason: why);
      if (!known) {
        expect(view.banner, isNotNull, reason: why);
        if (room.error == null) {
          expect(view.banner, contains('Update Lalia'), reason: why);
          expect(view.status, 'Update Lalia', reason: why);
        }
        expect(
          const {'leave', 'dismiss', 'escape', 'retry', 'abandon'},
          containsAll(view.buttons.map((b) => b.op)),
          reason: why,
        );
        expect(view.invite, isNull, reason: why);
      }
      // While something is under way everything waits but the way out.
      if (ui.busy) {
        expect(view.waiting, isNotNull, reason: why);
        expect(view.canSeek, isFalse, reason: why);
        // ... and what is this device's alone.
        for (final b in view.buttons) {
          expect(
            b.enabled,
            const {'escape', 'pause_for_me', 'rejoin'}.contains(b.op),
            reason: '${b.op}: $why',
          );
        }
        if (room != null && room.allows('escape')) {
          expect(view.button('escape'), isNotNull, reason: why);
        }
      } else {
        expect(view.waiting, isNull, reason: why);
      }
      // The chip is for a room there is to return to; an invitation is
      // not one, and the two are never shown together.
      expect(
        view.chip != null,
        room != null && !const {'preview', 'dismissed'}.contains(room.status),
        reason: why,
      );
      if (view.invite != null) expect(view.chip, isNull, reason: why);
      for (final b in view.invite?.buttons ?? const <RoomButton>[]) {
        expect(view.buttons, contains(b), reason: why);
      }
      // A refusal is explained, with at most one way on, which is one
      // of the buttons.
      final problem = ui.problem;
      expect(view.explanation != null, problem != null, reason: why);
      final explanation = view.explanation;
      if (explanation != null) {
        expect(explanation.text, isNotEmpty, reason: why);
        if (problem != null && !_codes.sublist(0, 26).contains(problem.code)) {
          expect(explanation.text, contains(problem.code), reason: why);
        }
        final recovery = explanation.recovery;
        if (recovery != null) {
          expect(view.buttons, contains(recovery), reason: why);
        }
      }
      // Titles are chosen only where one could be hosted.
      if (view.titles.isNotEmpty) {
        expect(room == null || room.allows('host'), isTrue, reason: why);
      }
      last = view;
    }
  }, testCases: 500);

  group('the playhead', () {
    property('a snapshot about something else keeps the original clock', (tc) {
      final first = drawRoom(tc);
      final t0 = tc.draw(integers(min: 0, max: 1000));
      final int t1 = t0 + tc.draw<int>(integers(min: 0, max: 600000));
      final int t2 = t1 + tc.draw<int>(integers(min: 0, max: 600000));
      final base = Baseline(first, t0);
      // The same room again, as any other command's answer shows it.
      final again = WatchRoom.fromJson({
        ...first.json,
        'revision': 99,
        'controls': const <String>[],
        'requesting': true,
      });
      final kept = base.rebased(again, t1);
      expect(kept.atMs, t0);
      final group = _projected(first, t2 - t0);
      expect(kept.groupAt(t2), group);
      expect(
        kept.at(t2),
        first.status == 'paused_here' ? first.positionMs : group,
      );
      expect(kept.room, same(again));

      // A new target in any view, even one without a player, replaces it.
      final next = WatchRoom.fromJson({...drawRoom(tc).json, 'target': 'new'});
      final moved = base.rebased(next, t1);
      expect(moved.atMs, t1);
      expect(moved.room, same(next));
      expect(moved.groupAt(t1), next.groupPositionMs);
      expect(moved.at(t1), next.positionMs);
      expect(moved.groupAt(t2), _projected(next, t2 - t1));
    }, testCases: 500);

    property('any pair of snapshots agrees only on the same playhead', (tc) {
      final first = drawRoom(tc), other = drawRoom(tc);
      final elapsed = tc.draw(integers(min: 1, max: 600000));
      final base = Baseline(first, 0);
      final shown = _projected(first, elapsed);
      // In addition to the arbitrary pair, try a position past the end.
      final duration = other.durationMs;
      for (final next in [
        other,
        if (duration != null && duration < 9007199254740991)
          WatchRoom.fromJson({
            ...other.json,
            'group_position_ms': duration + 1,
            'position_ms': duration + 1,
          }),
      ]) {
        final samePlayback =
            first.session == next.session &&
            first.target == next.target &&
            first.durationMs == next.durationMs &&
            first.rateMilli == next.rateMilli &&
            first.playing == next.playing &&
            (first.status == 'paused_here') == (next.status == 'paused_here');
        final repeated =
            samePlayback &&
            first.asOfMs == next.asOfMs &&
            first.groupPositionMs == next.groupPositionMs &&
            first.positionMs == next.positionMs;
        final said = next.groupPositionMs;
        final drift =
            samePlayback &&
            next.playing &&
            next.status != 'paused_here' &&
            shown != null &&
            said != null &&
            (shown - said).abs() < 250;
        final moved = base.rebased(next, elapsed);
        final expected = repeated || drift ? shown : _projected(next, 0);
        expect(moved.room, same(next));
        expect(moved.atMs, repeated ? 0 : elapsed);
        expect(moved.groupAt(elapsed), expected);
        expect(
          moved.at(elapsed),
          next.status == 'paused_here'
              ? next.positionMs!.clamp(0, next.durationMs!)
              : expected,
        );
      }
    }, testCases: 500);

    property('a changed target always lands on the stated position', (tc) {
      final start = tc.draw(integers(min: 600, max: 30000));
      final rate = tc.draw(booleans())
          ? 0
          : tc.draw(integers(min: 250, max: 4000));
      final speed = rate.clamp(250, 4000);
      final elapsed = tc.draw(integers(min: 0, max: 5000));
      final t0 = tc.draw(integers(min: 0, max: 1000));
      final t1 = t0 + elapsed;
      final first = roomJson(groupMs: start, playing: true, rateMilli: rate);
      final base = Baseline(WatchRoom.fromJson(first), t0);
      final shown = start + elapsed * speed ~/ 1000;
      final distance = tc.draw(
        sampled([0, 1, 249, 250, 251, tc.draw(integers(min: 0, max: 600))]),
      );
      final said = shown + (tc.draw(booleans()) ? distance : -distance);
      // Only uninterrupted playback of the same target can forgive a
      // small disagreement between clocks.
      final otherRate = speed == 4000 ? 3999 : speed + 1;
      for (final (change, advance) in <(Map<String, Object>, int)>[
        ({}, speed),
        ({'target': 't2'}, speed),
        ({'session': 's2'}, speed),
        ({'duration_ms': 60001}, speed),
        ({'playing': false}, 0),
        ({'rate_milli': otherRate}, otherRate),
        ({'target': 't2', 'rate_milli': otherRate}, otherRate),
        ({'status': 'paused_here', 'position_ms': 42}, speed),
      ]) {
        final next = WatchRoom.fromJson({
          ...first,
          'as_of_ms': elapsed + 1,
          'group_position_ms': said,
          'position_ms': said,
          ...change,
        });
        final moved = base.rebased(next, t1);
        final expected = change.isEmpty && distance < 250 ? shown : said;
        expect(moved.atMs, t1);
        expect(moved.room, same(next));
        expect(moved.groupAt(t1), expected, reason: '$change');
        expect(moved.at(t1), change.containsKey('status') ? 42 : expected);
        expect(moved.groupAt(t1 + 1000), expected + advance);
      }
    }, testCases: 500);

    // The simulator's clock: only a snapshot moves the playhead, and
    // every snapshot is taken as it is.
    property('stands still between the snapshots of a clock moved by '
        'hand', (tc) {
      final first = drawRoom(tc);
      final t0 = tc.draw(integers(min: 0, max: 1000));
      final int t1 = t0 + tc.draw<int>(integers(min: 0, max: 4000000));
      final int t2 = t1 + tc.draw<int>(integers(min: 0, max: 4000000));
      final base = Baseline(first, t0, manual: true);
      final ended =
          first.durationMs != null && first.groupPositionMs == first.durationMs;
      expect(base.at(t1), first.positionMs);
      expect(base.groupAt(t2), first.groupPositionMs);
      expect(base.endedAt(t2), ended);
      expect(base.playingAt(t2), first.playing && !ended);
      final next = drawRoom(tc);
      final moved = base.rebased(next, t1);
      expect(moved.manual, isTrue);
      expect(moved.at(t2), next.positionMs);
      expect(moved.groupAt(t2), next.groupPositionMs);
      expect(moved.room, same(next));
      // And a real core's playhead never runs backwards for waiting.
      final real = Baseline(first, t0);
      expect(
        real.groupAt(t2) ?? 0,
        greaterThanOrEqualTo(real.groupAt(t1) ?? 0),
      );
    }, testCases: 300);

    test('goes on smoothly within the tolerance and jumps beyond it', () {
      WatchRoom room(
        int position,
        int asOf, {
        bool playing = true,
        String target = '1:1:0',
      }) => WatchRoom.fromJson({
        'target': target,
        'status': 'in_sync',
        'session': 's',
        'revision': 3,
        'pending': false,
        'online': true,
        'chat': '#dev',
        'title': 'Alpine Light',
        'duration_ms': 1690000,
        'me': 'will',
        'host': 'mira',
        'members': const <Object?>[],
        'controls': const <Object?>[],
        'position_ms': position,
        'group_position_ms': position,
        'playing': playing,
        'rate_milli': 1000,
        'as_of_ms': asOf,
      });
      final base = Baseline(room(768000, 0), 1000);
      expect(base.at(1000), 768000);
      expect(base.at(3500), 770500);
      // The core's clock and ours agree to within 250 ms: no jump.
      final near = base.rebased(room(770251, 2251), 3500);
      expect(near.at(3500), 770500);
      expect(near.at(4500), 771500);
      final edge = base.rebased(room(770749, 2749), 3500);
      expect(edge.at(3500), 770500);
      // Drift of 250 ms or more is corrected, either way.
      expect(base.rebased(room(770750, 2750), 3500).at(3500), 770750);
      expect(base.rebased(room(770250, 2250), 3500).at(3500), 770250);
      // A new target is no drift: someone sought, and where they sought
      // to is taken exactly, however near it is to where this was.
      final sought = base.rebased(room(770400, 2400, target: '1:2:0'), 3500);
      expect(sought.at(3500), 770400);
      expect(sought.at(4500), 771400);
      expect(sought.atMs, 3500);
      // Back from the end by a little, as after "The end".
      final end = Baseline(room(1689900, 0), 1000);
      expect(end.endedAt(3500), isTrue);
      final back = end.rebased(room(1689800, 2500, target: '1:2:0'), 3500);
      expect(back.at(3500), 1689800);
      expect(back.endedAt(3500), isFalse);
      // Beyond it, what the core says is taken: the simulator's clock
      // moved ten seconds while ours moved two and a half.
      final far = base.rebased(room(778000, 10000), 3500);
      expect(far.at(3500), 778000);
      expect(far.at(4500), 779000);
      expect(base.rebased(room(770751, 2751), 3500).at(3500), 770751);
      // A pause is never within any tolerance.
      final paused = base.rebased(room(770500, 2500, playing: false), 3500);
      expect(paused.at(9999), 770500);
      expect(paused.playingAt(9999), isFalse);
      // By hand, the same samples: nothing moves but by a snapshot, and
      // a snapshot a little off is still taken as it is.
      final hand = Baseline(room(768000, 0), 1000, manual: true);
      expect(hand.at(3500), 768000);
      expect(hand.at(1000 + 922000), 768000);
      expect(hand.endedAt(1000 + 922000), isFalse);
      expect(hand.playingAt(1000 + 922000), isTrue);
      expect(hand.rebased(room(768100, 100), 3500).at(9000), 768100);
      expect(hand.rebased(room(1690000, 9), 3500).endedAt(3500), isTrue);
      // A speed no room can have is drawn as the nearest it can.
      final fast = Baseline(
        WatchRoom.fromJson({...room(0, 0).json, 'rate_milli': 90000}),
        0,
      );
      expect(fast.at(1000), 4000);
      // Running into the end stops it, with no snapshot to say so.
      expect(base.at(1000 + 922000), 1690000);
      expect(base.playingAt(1000 + 921999), isTrue);
      expect(base.playingAt(1000 + 922000), isFalse);
      expect(base.endedAt(1000 + 922000), isTrue);
    });
  });

  test('a seek bar dragged in one room is let go when another room comes', () {
    WatchArrived shows(String session) => WatchArrived(
      watches: true,
      available: true,
      room: WatchRoom.fromJson({
        'status': 'in_sync',
        'session': session,
        'revision': 3,
        'pending': false,
        'online': true,
        'chat': '#dev',
        'title': 'Alpine Light',
        'duration_ms': 1690000,
        'me': 'will',
        'host': 'will',
        'members': const <Object?>[],
        'controls': const ['seek', 'leave'],
        'position_ms': 0,
        'group_position_ms': 0,
        'playing': false,
        'rate_milli': 1000,
        'as_of_ms': 0,
      }),
      atMs: 0,
    );
    var (ui, _) = watchStep(WatchUi(), shows('one'));
    (ui, _) = watchStep(ui, const ScrubMoved(900000));
    expect(watchView(ui, nowMs: 0).positionMs, 900000);
    // The same room again: the drag goes on.
    (ui, _) = watchStep(ui, shows('one'));
    expect(ui.scrub, 900000);
    // Another room, which can be sought in too: nothing was dragged in
    // it, and letting go sends it nothing.
    (ui, _) = watchStep(ui, shows('two'));
    expect(ui.scrub, isNull);
    expect(watchView(ui, nowMs: 0).positionMs, 0);
    final (_, sent) = watchStep(ui, const ScrubEnded());
    expect(sent, isEmpty);
  });

  // `watch_chats` at each place hosting can start, for a chat that is
  // not in it.  (The header's button and the sidebar's are in
  // `room_test.dart`: they are not drawn.)
  group('in a chat the core does not list, no room is hosted', () {
    WatchArrived arrived({Map<String, Object?>? room, bool simulated = true}) =>
        WatchArrived(
          watches: true,
          available: true,
          chats: const ['#dev'],
          simulated: simulated,
          room: room == null ? null : WatchRoom.fromJson(room),
          atMs: 0,
        );
    Map<String, Object?> over(String status, String chat) => {
      'status': status,
      'session': 's',
      'revision': 3,
      'pending': false,
      'online': true,
      'chat': chat,
      'title': 'Alpine Light',
      'duration_ms': 1690000,
      'me': 'will',
      'host': status == 'interrupted' ? 'will' : 'mira',
      'members': const <Object?>[],
      'controls': const ['host', 'dismiss'],
      'position_ms': 0,
      'group_position_ms': 0,
      'playing': false,
      'rate_milli': 1000,
      'as_of_ms': 0,
    };

    test('by opening the panel for it', () {
      var (ui, _) = watchStep(WatchUi(), arrived());
      (ui, _) = watchStep(ui, const PanelOpened('@noah'));
      expect([ui.open, ui.browsing], [false, null]);
      expect(watchView(ui, nowMs: 0).button('host'), isNull);
    });

    test('by the button under the titles', () {
      // However the choice came to stand, pressing it sends nothing.
      final (listed, _) = watchStep(WatchUi(), arrived());
      final ui = listed.copy()
        ..open = true
        ..browsing = '@noah'
        ..chosen = mediaCollection.first.id;
      final (after, sent) = watchStep(
        ui,
        const ActionPressed('host', nowMs: 0),
      );
      expect(sent, isEmpty);
      expect(after.outstanding, isEmpty);
      // Where it is listed, the same press hosts.
      final (_, hosted) = watchStep(
        ui.copy()..browsing = '#dev',
        const ActionPressed('host', nowMs: 0),
      );
      expect(hosted.single.command.op, 'watch');
    });

    for (final (status, label) in const [
      ('ended', 'Watch something else'),
      ('interrupted', 'Host again'),
    ]) {
      test('by "$label" over a room there', () {
        final (ui, _) = watchStep(
          WatchUi(),
          arrived(room: over(status, '@noah')),
        );
        final view = watchView(ui, nowMs: 0);
        expect(view.button('host'), isNull);
        // What the room does offer besides is still there.
        expect(view.button('dismiss'), isNotNull);
        final (after, sent) = watchStep(
          ui,
          const ActionPressed('host', nowMs: 0),
        );
        expect(sent, isEmpty);
        expect(after.browsing, isNull);
        // In a chat that is listed the same room offers it.
        final (there, _) = watchStep(
          WatchUi(),
          arrived(room: over(status, '#dev')),
        );
        expect(watchView(there, nowMs: 0).button('host')?.label, label);
      });
    }

    test('by "Offer to host" over a room the other side hosted there', () {
      final theirs = {...over('interrupted', '@noah'), 'host': 'mira'};
      final (ui, _) = watchStep(WatchUi(), arrived(room: theirs));
      expect(watchView(ui, nowMs: 0).button('host'), isNull);
      final (there, _) = watchStep(
        WatchUi(),
        arrived(room: {...theirs, 'chat': '#dev'}),
      );
      expect(watchView(there, nowMs: 0).button('host')?.label, 'Offer to host');
    });
    // With a real core what is hosted is a file, and that is gated
    // as the rest is.
    final film = HostFile(
      chat: '@noah',
      mediaId: 'blake3:${'ab01' * 16}',
      title: 'Film.webm',
      durationMs: 61500,
    );
    HostFile filmIn(String chat, {int durationMs = 61500, String? mediaId}) =>
        HostFile(
          chat: chat,
          mediaId: mediaId ?? film.mediaId,
          title: film.title,
          durationMs: durationMs,
        );

    test('over a file, with or without a room there', () {
      for (final room in [null, over('ended', '@noah')]) {
        final (ui, _) = watchStep(
          WatchUi(),
          arrived(room: room, simulated: false),
        );
        expect(ui.canHostIn('@noah'), isFalse);
        final (after, sent) = watchStep(ui, film);
        expect(sent, isEmpty);
        expect(after.outstanding, isEmpty);
        expect(after.open, isFalse);
      }
    });

    test('a listed chat can host a measured file once', () {
      for (final room in [
        null,
        over('ended', '#dev'),
        over('interrupted', '#dev'),
      ]) {
        final (ui, _) = watchStep(
          WatchUi(),
          arrived(room: room, simulated: false),
        );
        expect(ui.canHostIn('#dev'), isTrue);
        final (after, sent) = watchStep(ui, filmIn('#dev'));
        expect(sent.single.command.toJson(1)['action'], {
          'op': 'host',
          'chat': '#dev',
          'media_id': film.mediaId,
          'title': 'Film.webm',
          'duration_ms': 61500,
        });
        expect(after.open, isTrue);
        // One thing at a time: not again while that is unanswered.
        expect(after.canHostIn('#dev'), isFalse);
        expect(watchStep(after, filmIn('#dev')).$2, isEmpty);
        // And never with a length nobody measured.
        expect(watchStep(ui, filmIn('#dev', durationMs: 0)).$2, isEmpty);
        for (final id in ['collection:42', '/local/file', 'blake3:1234']) {
          expect(watchStep(ui, filmIn('#dev', mediaId: id)).$2, isEmpty);
        }
      }
    });

    test('over a file where the room there does not list hosting, on the '
        'simulator, or with no stream to host on', () {
      final joined = {
        ...over('in_sync', '#dev'),
        'controls': const ['leave'],
      };
      final (inRoom, _) = watchStep(
        WatchUi(),
        arrived(room: joined, simulated: false),
      );
      final (simulator, _) = watchStep(WatchUi(), arrived());
      final (offline, _) = watchStep(
        WatchUi(),
        const WatchArrived(
          watches: true,
          available: false,
          chats: ['#dev'],
          room: null,
          atMs: 0,
        ),
      );
      for (final ui in [inRoom, simulator, offline]) {
        expect(ui.canHostIn('#dev'), isFalse);
        expect(watchStep(ui, filmIn('#dev')).$2, isEmpty);
      }
    });
  });

  test('with a real core there are no titles to choose from: a room is '
      'hosted over a file, at its card', () {
    var (ui, _) = watchStep(
      WatchUi(),
      const WatchArrived(watches: true, available: true, room: null, atMs: 0),
    );
    (ui, _) = watchStep(ui, const PanelOpened('#dev'));
    final choice = TitleChosen(mediaCollection.first.id);
    (ui, _) = watchStep(ui, choice);
    expect(ui.chosen, isNull);
    final view = watchView(ui, nowMs: 0);
    expect(view.titles, isEmpty);
    expect(view.button('host'), isNull);
    expect(
      view.hint,
      'To watch a video together, choose "Watch together" on its file in '
      'this conversation. The file has to be on this device.',
    );
    // However a choice came to stand, no demo title is ever hosted.
    final (_, sent) = watchStep(
      ui.copy()..chosen = mediaCollection.first.id,
      const ActionPressed('host', nowMs: 0),
    );
    expect(sent, isEmpty);
    // The simulator keeps its collection.
    var (sim, _) = watchStep(
      WatchUi(),
      const WatchArrived(
        watches: true,
        available: true,
        simulated: true,
        room: null,
        atMs: 0,
      ),
    );
    (sim, _) = watchStep(sim, const PanelOpened('#dev'));
    expect(watchView(sim, nowMs: 0).titles, isNotEmpty);
    expect(watchView(sim, nowMs: 0).hint, isNull);
    (sim, _) = watchStep(sim, choice);
    expect(sim.chosen, choice.id);
    (ui, _) = watchStep(
      sim,
      const WatchArrived(watches: true, available: true, room: null, atMs: 1),
    );
    expect(ui.chosen, isNull);
  });

  test('the title of a room over a file is its name, on one line, with '
      'nothing hidden in it, and never blank', () {
    expect(watchTitle('Alpine Light.webm'), 'Alpine Light.webm');
    expect(watchTitle('🧑‍🚀.webm'), '🧑‍🚀.webm');
    expect(watchTitle('  a\nb\u202Ec\u200Bd\u0000 '), 'a b c d');
    expect(watchTitle('\u202E\u2066'), 'Untitled video');
    expect(watchTitle(''), 'Untitled video');
    // At most 1024 bytes of UTF-8, and no character cut in two.
    final long = watchTitle('é' * 600);
    expect(utf8.encode(long).length, 1024);
    expect(long, 'é' * 512);
    expect(utf8.encode(watchTitle('a${'😀' * 300}')).length, 1021);
  });

  // `watch_chats`: "Only show hosting in these chats."
  test('a room is offered only in the chats the core says it can be '
      'hosted in', () {
    WatchArrived arrived(List<String>? chats) => WatchArrived(
      watches: true,
      available: true,
      chats: chats,
      simulated: true,
      room: null,
      atMs: 0,
    );
    var (ui, _) = watchStep(WatchUi(), arrived(const ['#dev']));
    expect(ui.hostsIn('#dev'), isTrue);
    expect(ui.hostsIn('@noah'), isFalse);
    (ui, _) = watchStep(ui, const PanelOpened('@noah'));
    expect([ui.open, ui.browsing], [false, null]);
    (ui, _) = watchStep(ui, const PanelOpened('#dev'));
    expect([ui.open, ui.browsing], [true, '#dev']);
    expect(watchView(ui, nowMs: 0).titles, isNotEmpty);
    // The chat stops being one to watch in: the choice is let go.
    (ui, _) = watchStep(ui, arrived(const ['@mira']));
    expect(ui.browsing, isNull);
    expect(watchView(ui, nowMs: 0).titles, isEmpty);
    // A core that does not say lets any chat be tried.
    (ui, _) = watchStep(ui, arrived(null));
    (ui, _) = watchStep(ui, const PanelOpened('@noah'));
    expect([ui.open, ui.browsing], [true, '@noah']);
  });

  test('time is written in minutes and seconds, with hours when any', () {
    expect(time(768000), '12:48');
    expect(time(1690000), '28:10');
    expect(time(0), '00:00');
    expect(time(999), '00:00');
    expect(time(5400000), '1:30:00');
    expect(time(-5), '00:00');
    expect(time(null), '--:--');
  });

  final pressed = <String>{};
  final reached = <String>{};

  // The UI on the reference core: the store carries commands and answers
  // as it does in the app, at once.
  property(
    'whatever the two viewers do, the room and the chat stay sound',
    (tc) async {
      T pick<T>(List<T> xs) => tc.draw(sampled(xs));
      var now = 0;
      final core = Counted();
      final store = Store(core, clientId: 't', clock: () => now);
      final log = <String>[];
      try {
        final chat = store.state.activeChat!;
        const draft = 'half a thought';
        store.dispatch(const DraftChanged('#general', draft, 3, 3));
        expect(chat, '#general');
        // Often the room is already under way: as a guest of Mira's, or
        // as the host with Mira in it, perhaps asking for control.
        final start = tc.draw(integers(min: 0, max: 3));
        if (start == 1) {
          store.dispatch(Inject(Command.watchOffer()));
          store.watching(ActionPressed('join', nowMs: now));
        } else if (start >= 2) {
          store.watching(const PanelOpened('#dev'));
          store.watching(TitleChosen(mediaCollection[1].id));
          store.watching(ActionPressed('host', nowMs: now));
          store.dispatch(const Inject(Command.watchEvent('watch_join')));
          if (start == 3) {
            store.dispatch(const Inject(Command.watchEvent('watch_request')));
          }
          expect(store.watch.room?.title, 'Forest at dusk');
          expect(store.watch.room?.members, hasLength(2));
        }
        for (var i = tc.draw(integers(min: 1, max: 80)); i > 0; i--) {
          final view = watchView(store.watch, nowMs: now);
          final room = store.watch.room;
          final sentBefore = core.sent.length;
          final errorBefore = store.state.lastError;
          final roomBefore = jsonEncode(room?.toJson());
          var roomAction = true;
          switch (tc.draw(integers(min: 0, max: 13))) {
            case 0 || 1 || 2 || 3:
              final offered = [
                for (final b in view.buttons)
                  if (b.enabled) b.op,
              ];
              if (offered.isEmpty) continue;
              final op = pick(offered);
              log.add('press $op');
              pressed.add(op);
              store.watching(
                ActionPressed(
                  op,
                  nowMs: now,
                  rateMilli: op == 'set_rate' ? pick(rates) : null,
                ),
              );
              // What was offered is taken.  One refusal cannot be
              // foreseen: the other side may hold a room it can still
              // resume, which nothing shows this one.
              final problem = store.watch.problem;
              // Nor does anything say in which conversations the pair
              // may watch: the simulator's are the channels and @mira.
              final hidden =
                  op == 'host' &&
                  problem?.code == 'room_active' &&
                  (room == null || room.status == 'interrupted');
              if (!hidden) {
                expect(
                  problem,
                  isNull,
                  reason: '${problem?.code}:\n${log.join('\n')}',
                );
              } else {
                store.watching(const ProblemDismissed());
              }
            case 4:
              log.add('open');
              final wasOpen = store.watch.open;
              final where = pick(const [null, '#dev', '@noah']);
              store.watching(PanelOpened(where));
              expect(core.sent.length, sentBefore, reason: log.join('\n'));
              // No room can be hosted with Noah, so there is no way in
              // from there; a room there is can be returned to.
              expect(
                store.watch.open,
                wasOpen || room != null || where != '@noah',
                reason: log.join('\n'),
              );
              expect(store.watch.browsing, isNot('@noah'));
            case 5:
              log.add('close');
              store.watching(const PanelClosed());
              expect(core.sent.length, sentBefore, reason: log.join('\n'));
              expect(store.watch.open, isFalse);
            case 6:
              log.add('choose');
              store.watching(TitleChosen(pick(mediaCollection).id));
              // Choosing a title alone never starts a session.
              expect(core.sent.length, sentBefore, reason: log.join('\n'));
            case 7:
              log.add('space');
              store.watching(TogglePressed(nowMs: now));
              expect(store.watch.problem, isNull, reason: log.join('\n'));
            case 8:
              final by = pick(const [-seekStepMs, seekStepMs]);
              log.add('seek by $by');
              store.watching(SeekBy(by, nowMs: now));
              // Arrows seek only where seeking is offered.
              if (!view.canSeek) expect(core.sent.length, sentBefore);
              expect(store.watch.problem, isNull, reason: log.join('\n'));
            case 9:
              final to = tc.draw(
                integers(min: 0, max: room?.durationMs ?? 1000),
              );
              log.add('scrub to $to');
              store.watching(ScrubMoved(to));
              // Dragging sends nothing; letting go sends one seek.
              expect(core.sent.length, sentBefore, reason: log.join('\n'));
              store.watching(const ScrubEnded());
              expect(
                core.sent.where((c) => c.op == 'watch').length -
                    core.sent
                        .take(sentBefore)
                        .where((c) => c.op == 'watch')
                        .length,
                view.canSeek ? greaterThanOrEqualTo(1) : 0,
                reason: log.join('\n'),
              );
              expect(store.watch.problem, isNull, reason: log.join('\n'));
            case 10 || 11 || 12:
              roomAction = false;
              // The other viewer and the stream: the simulator's events.
              final command = switch (pick(const [
                'watch_offer', 'watch_offer', 'watch_join', 'watch_join', //
                'watch_leave', 'watch_request', 'watch_request',
                'watch_grant', 'watch_grant', 'watch_end', 'watch_end',
                'watch_finish', 'watch_disconnect', 'watch_advance',
                'watch_escape', 'watch_negotiate', 'watch_ready',
              ])) {
                'watch_offer' => Command.watchOffer(
                  pick(const [null, '@mira', '#general']),
                ),
                'watch_advance' => Command.watchAdvance(
                  pick(const [0, 250, 10000, 2000000]),
                ),
                final op => Command.watchEvent(op),
              };
              log.add(command.encode());
              store.dispatch(Inject(command));
            default:
              roomAction = false;
              now += pick(const [0, 16, 1000, 60000, 2000000]);
              log.add('time $now');
              // The simulator's clock did not move: nor does the
              // playhead.
              expect(
                watchView(store.watch, nowMs: now).positionMs,
                view.positionMs,
                reason: log.join('\n'),
              );
          }
          final why = log.join('\n');
          final after = store.watch;
          final next = watchView(after, nowMs: now);
          // The machine's room is the core's.
          expect(
            jsonEncode(after.room?.toJson()),
            jsonEncode(store.state.core.watch?.toJson()),
            reason: why,
          );
          // Opening and closing the panel leave the room as it was.
          if (log.last == 'open' || log.last == 'close') {
            expect(jsonEncode(after.room?.toJson()), roomBefore, reason: why);
          }
          // Every answer has come: nothing is left waiting.
          expect(after.outstanding, isEmpty, reason: why);
          expect(after.busy, isFalse, reason: why);
          // One room at most, and the chip exactly while there is one
          // to return to.
          final status = after.room?.status;
          reached.add(status ?? 'none');
          expect(
            next.chip != null,
            status != null && status != 'preview' && status != 'dismissed',
            reason: why,
          );
          expect(next.invite != null && next.chip != null, isFalse);
          if (after.room?.joined ?? false) {
            expect(next.titles, isEmpty, reason: why);
          }
          // A room being synced to is reported ready without being
          // asked, so it never stays syncing.
          expect(status, isNot('syncing'), reason: why);
          // Nothing a room does touches what is being written.
          expect(store.state.conv('#general').draft, draft, reason: why);
          expect(store.state.activeChat, chat, reason: why);
          // Nor does a room's refusal show as the chat's.
          if (roomAction) {
            expect(store.state.lastError, errorBefore, reason: why);
          }
        }
      } finally {
        store.dispose();
        await core.close();
      }
    },
    testCases: 1500,
  );

  // What the viewers draw is chance: this asks for what so many cases
  // cannot miss and for nearly all of the rest, so that a run is not
  // failed by the one rare button it happened not to reach.
  test('the random viewers pressed nearly every button and saw the rooms', () {
    const rooms = {
      'none', 'preview', 'in_sync', 'paused_here', 'interrupted', 'ended', //
      'dismissed',
    };
    const buttons = {
      'join', 'dismiss', 'reopen', 'host', 'resume', 'pause_for_me', //
      'rejoin', 'leave', 'play', 'pause', 'set_rate', 'grant', 'decline',
      'release', 'reclaim', 'request', 'cancel', 'retry', 'abandon',
    };
    // Nothing was pressed or reached that this test does not know of.
    expect(reached.difference(rooms), isEmpty);
    expect(pressed.difference(buttons), isEmpty);
    // Half the cases start in a room, so these two cannot be missed;
    // of the rest, how much was met and not which.
    expect(reached, containsAll(['none', 'in_sync']));
    expect(reached.length, greaterThanOrEqualTo(5));
    expect(pressed, containsAll(['leave', 'dismiss']));
    expect(pressed.length, greaterThanOrEqualTo(14), reason: '$pressed');
  });
}
