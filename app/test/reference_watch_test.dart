// Watching together on the reference machine (`doc/watch.md`,
// `doc/sim-watch.md`): the stories of `support/watch.dart` by themselves,
// what holds of every room random commands lead to, and what the app
// accepts as a `watch`.

import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';

import 'support/commands.dart';
import 'support/hegel.dart';
import 'support/watch.dart';

/// A full view, as the core sends one.
Map<String, Object?> fullView() {
  final machine = ReferenceMachine();
  machine.handleLine('{"op":"watch_offer"}');
  final room = machine.handleLine('{"op":"snapshot"}').watch!;
  return {...room.toJson()};
}

/// The command for [op], one of [room]'s controls, with arguments the
/// room takes.
Map<String, Object?> controlCommand(TestCase tc, WatchRoom room, String op) => {
  'op': 'watch',
  if (op != 'retry') 'session': room.session,
  if (op != 'retry') 'revision': room.revision,
  'action': {
    'op': op,
    ...switch (op) {
      'host' => {
        'chat': room.chat,
        'media_id': 'clip',
        'title': 'Clip',
        'duration_ms': 3000,
      },
      'ready' => {'target': room.target},
      'pause_for_me' || 'seek' => {
        'position_ms': tc.draw(integers(min: 0, max: room.durationMs!)),
      },
      'set_rate' => {'rate_milli': tc.draw(integers(min: 250, max: 4000))},
      'grant' || 'decline' => {'member': room.peer},
      _ => const <String, Object?>{},
    },
  },
};

/// Non-watch commands and refusals preserve the room. The simulator
/// reports Mira's refusal and our view together: a valid offer over our
/// saved interruption adds just the notice (`doc/sim-watch.md`).
void expectRoomKept(Snapshot last, Snapshot next, Object? op, String why) {
  final room = last.watch;
  final notice =
      op == 'watch_offer' &&
      next.errorKind == 'room_active' &&
      room != null &&
      room.allows('resume');
  expect(
    next.watch?.toJson(),
    notice ? {...room.toJson(), 'peer_wants_to_host': true} : room?.toJson(),
    reason: why,
  );
  expect(next.watchStream, last.watchStream, reason: why);
}

void main() {
  group('on the reference machine,', () {
    test('only a valid offer over a saved room adds a notice, once', () {
      final machine = ReferenceMachine();
      var last = machine.handleLine(host().line(Snapshot.empty));
      void refused(String error, [String? chat]) {
        final offer = Command.watchOffer(chat);
        final next = machine.handleLine(offer.encode());
        expect(next.errorKind, error);
        expectRoomKept(last, next, offer.op, offer.encode());
        last = next;
      }

      refused('room_active'); // An active room has no such notice.
      machine.handleLine('{"op":"watch_disconnect"}');
      last = machine.handleLine(const Command.watchRetry().encode());
      expect(last.watch!.peerWantsToHost, isFalse);
      refused('not_allowed', '@noah');
      refused('room_active');
      expect(last.watch!.peerWantsToHost, isTrue);
      refused('room_active', '@mira');
    });

    test('only a failed probe carries a watch retry notice', () {
      final vectors = watchRetryVectors();
      final used = <String>{};
      void check(String name, Snapshot snapshot) {
        used.add(name);
        final example = vectors[name];
        if (example == null) fail('Missing $name in watch-retry.json');
        final wire = snapshot.toJson();
        for (final field in example.entries) {
          expect(wire, containsPair(field.key, field.value), reason: name);
        }
        for (final key in ['watch_retry_error', 'watch_retry_notice']) {
          expect(wire.containsKey(key), example.containsKey(key), reason: name);
        }
        expect(snapshot.watchProbeFailure, example['watch_retry_notice']);
      }

      for (final code in ['unsupported', 'busy', 'disconnected']) {
        final machine = ReferenceMachine(deferWatchRetry: true);
        machine.handleLine(Command.online(true).encode());
        machine.handleLine('{"op":"watch_offer"}');
        machine.handleLine('{"op":"watch_disconnect"}');
        check(
          'unrelated',
          machine.handleLine(const Command.watchAbandon().encode()),
        );
        Snapshot retry(int seq) =>
            machine.handleLine(const Command.watchRetry().encode(seq));
        final started = retry(11);
        expect(
          (started.seq, started.error, started.watchStream),
          (11, null, 'negotiating'),
        );
        check('busy_reply', retry(13));
        final unsupported = code == 'unsupported';
        final failed = machine.failWatchRetry(code);
        final wire = failed.toJson();
        check(code, failed);
        expect(wire.containsKey('watch_retry_error'), unsupported);
        final decoded = Snapshot.decode(jsonEncode(wire));
        expect(decoded.watchRetryNotice, code);
        expect(decoded.watchProbeFailure, code);
        expect(
          decoded.unprompted.toJson(),
          isNot(contains('watch_retry_notice')),
        );
        expect(decoded.online, isTrue);
        expect(decoded.watchStream, 'offline');
        expect(decoded.watch!.status, 'interrupted');
        // Cinema overrides the flag after the coordinator lists controls.
        expect(decoded.watch!.controls, contains('retry'));
        final next = machine.handleLine('{"op":"snapshot","seq":14}');
        if (unsupported) check('unsupported_later', next);
        expect(next.error, isNull);
        expect(next.toJson(), isNot(contains('watch_retry_notice')));
        for (final s in [decoded, decoded.unprompted, next]) {
          expect(s.watchCanRetry, !unsupported);
          expect(s.watchRetryError, unsupported ? code : null);
          expect(s.toJson()['watch_retry_error'], unsupported ? code : null);
        }
        final again = retry(15);
        expect(again.seq, 15);
        expect(again.errorKind, unsupported ? code : null);
        expect(again.watchStream, unsupported ? 'offline' : 'negotiating');
        expect(again.toJson(), isNot(contains('watch_retry_notice')));
        final replaced = machine.handleLine('{"op":"watch_negotiate"}');
        expect(replaced.watchRetryError, isNull);
        // The new preface is not a probe, even though both negotiate.
        expect(() => machine.failWatchRetry('unsupported'), throwsStateError);
        expect(
          machine
              .handleLine(const Command.watchAbandon().encode())
              .watchCanRetry,
          isTrue,
        );
      }
      expect(used, unorderedEquals(vectors.keys));
    });

    for (final story in watchStories.entries) {
      test(story.key, () {
        final machine = ReferenceMachine();
        var last = Snapshot.empty;
        for (final (i, step) in story.value.indexed) {
          final sent = step.line(last);
          last = machine.handleLine(sent);
          final why = 'step $i: $sent\n${jsonEncode(last.watch?.toJson())}';
          expect(last.errorKind, step.error, reason: why);
          if (step.status != null) {
            expect(last.watch?.status ?? 'none', step.status, reason: why);
          }
          expect(step.check?.call(last), isNull, reason: why);
        }
      });
    }
  });

  property('only the probe result carries a notice among other commands', (tc) {
    final machine = ReferenceMachine(deferWatchRetry: true);
    if (tc.draw(booleans())) machine.handleLine('{"op":"watch_offer"}');
    machine.handleLine('{"op":"watch_disconnect"}');
    final codes = tc.draw(
      lists(
        sampled(['busy', 'disconnected', 'unsupported', 'future']),
        minSize: 1,
        maxSize: 8,
      ),
    );
    for (final (seq, code) in codes.indexed) {
      final started = machine.handleLine(
        const Command.watchRetry().encode(seq),
      );
      expect(started.watchStream, 'negotiating');
      expect(started.watchRetryNotice, isNull);
      final during = machine.handle(drawCommand(tc));
      expect(during.watchRetryNotice, isNull);
      final failed = Snapshot.decode(jsonEncode(machine.failWatchRetry(code)));
      expect((failed.seq, failed.watchProbeFailure), (null, code));
      expect(failed.watch?.session, started.watch?.session);
      final blocked = code == 'unsupported';
      for (var i = tc.draw(integers(min: 1, max: 5)); i > 0; i--) {
        final next = machine.handle(drawCommand(tc));
        expect(next.toJson(), isNot(contains('watch_retry_notice')));
        expect(next.watchRetryError, blocked ? code : null);
        expect(next.watchCanRetry, !blocked);
        expect(next.watch?.toJson(), failed.watch?.toJson());
      }
      if (blocked) {
        machine.handleLine('{"op":"watch_negotiate"}');
        machine.handleLine(const Command.watchAbandon().encode());
      }
    }
  });

  property('a room is always one the contract describes', (tc) {
    final machine = ReferenceMachine();
    final twin = ReferenceMachine();
    var last = machine.handleLine('{"op":"snapshot"}');
    twin.handleLine('{"op":"snapshot"}');
    final seen = <WatchRoom>[];
    for (var i = tc.draw(integers(min: 1, max: 40)); i > 0; i--) {
      final watching = tc.draw(booleans(p: 0.8));
      final command = watching
          ? drawWatchCommand(tc, last, seen: seen)
          : drawCommand(tc);
      final line = jsonEncode(command);
      final next = machine.handleLine(line);
      final why = '$line -> ${jsonEncode(next.watch?.toJson())}';
      // The same lines give the same rooms, ids and all.
      expect(
        jsonEncode(twin.handleLine(line).toJson()),
        jsonEncode(next.toJson()),
        reason: why,
      );
      if (!command['op'].toString().startsWith('watch') || next.error != null) {
        expectRoomKept(last, next, command['op'], why);
      }
      expect(next.watches, isTrue, reason: why);
      // Where the pair may watch never changes, and a room is there.
      expect(next.watchChats, last.watchChats, reason: why);
      expect(next.watchChats, contains('@mira'), reason: why);
      expect(next.watchChats, isNot(contains('@noah')), reason: why);
      if (next.watch?.chat case final chat?) {
        expect(next.watchChats, contains(chat), reason: why);
      }
      // The stream is in one of three states, and the two flags say no
      // more than it does.
      final stream = next.watchStream;
      expect(const ['offline', 'negotiating', 'ready'], contains(stream));
      expect(next.watchAvailable, stream == 'ready', reason: why);
      expect(next.watchCanRetry, stream == 'offline', reason: why);
      final room = next.watch;
      if (room != null) {
        seen.add(room);
        // With no delay between the two sides nothing is ever pending.
        expect(room.pending, isFalse, reason: why);
        expect(room.online, next.watchAvailable, reason: why);
        expect(room.allows('retry'), stream == 'offline', reason: why);
        expect(room.allows('abandon'), stream == 'negotiating', reason: why);
        // Only a room this side can resume is one the other side can
        // ask to host over, and only an interruption has been escaped.
        if (room.peerWantsToHost) {
          expect(room.status, 'interrupted', reason: why);
          expect(room.host, room.me, reason: why);
          expect(stream, 'ready', reason: why);
        }
        if (room.reason == 'peer_escaped') {
          expect(room.status, 'interrupted', reason: why);
        }
        if (room.status == 'dismissed') {
          expect(room.controls, ['reopen', 'escape'], reason: why);
          expect(room.positionMs, isNull, reason: why);
        } else {
          expect(playerStatuses, contains(room.status), reason: why);
          final duration = room.durationMs!;
          expect(room.positionMs, inInclusiveRange(0, duration), reason: why);
          expect(
            room.groupPositionMs,
            inInclusiveRange(0, duration),
            reason: why,
          );
          expect(
            room.endedAtEnd,
            room.groupPositionMs == duration,
            reason: why,
          );
          if (room.playing) expect(room.endedAtEnd, isFalse, reason: why);
          final mine = room.members.where((m) => m.me);
          expect(mine.length, room.joined ? 1 : 0, reason: why);
          expect(room.target != null, room.joined, reason: why);
          final active = !const {'interrupted', 'ended'}.contains(room.status);
          expect(room.controller != null, active, reason: why);
          expect(room.members.isEmpty, !active, reason: why);
          expect(room.canControl, room.controller == room.me, reason: why);
          if (room.status != 'paused_here') {
            expect(room.positionMs, room.groupPositionMs, reason: why);
          }
          expect(room.reason, switch (room.status) {
            'interrupted' => anyOf('disconnected', 'peer_escaped'),
            'ended' => 'host_left',
            'preview' => anyOf(isNull, 'left'),
            _ => isNull,
          }, reason: why);
          // Exactly one of each pair is offered where either is.
          for (final (a, b) in const [
            ('play', 'pause'),
            ('request', 'cancel'),
          ]) {
            expect(room.allows(a) && room.allows(b), isFalse, reason: why);
          }
        }
      }
      last = next;
    }
  }, testCases: 400);

  // The one exception is as the contract means it (`doc/watch.md`,
  // "If the guest tries to host while the host has a saved
  // interruption"): `host` is an offer to host, made without knowing
  // what the other side has.  If that side hosted a room it can still
  // resume, the offer is answered `room_active` and the other side is
  // told of it.
  property('a control the room lists is taken when pressed', (tc) {
    final machine = ReferenceMachine();
    var last = machine.handleLine('{"op":"snapshot"}');
    for (var i = tc.draw(integers(min: 1, max: 40)); i > 0; i--) {
      final room = last.watch;
      final ops = [
        for (final op in room?.controls ?? const <String>[]) op,
        if (room == null && last.watchAvailable) 'host',
        if (room == null && (last.watchCanRetry ?? false)) 'retry',
        if (room == null && last.watchStream == 'negotiating') 'abandon',
      ];
      if (ops.isEmpty || tc.draw(booleans(p: 0.4))) {
        last = machine.handleLine(
          jsonEncode(drawWatchCommand(tc, last, damage: false)),
        );
        continue;
      }
      final op = tc.draw(sampled(ops));
      final command = room == null
          ? {
              'op': 'watch',
              'action': op != 'host'
                  ? {'op': op}
                  : {
                      'op': 'host',
                      'chat': '#dev',
                      'media_id': 'clip',
                      'title': 'Clip',
                      'duration_ms': 3000,
                    },
            }
          : controlCommand(tc, room, op);
      final next = machine.handleLine(jsonEncode(command));
      final resumable =
          op == 'host' &&
          (room == null ||
              room.status == 'interrupted' && room.host != room.me);
      expect(
        next.errorKind,
        resumable ? anyOf(isNull, 'room_active') : isNull,
        reason: '${jsonEncode(command)} on ${jsonEncode(room?.toJson())}',
      );
      last = next;
    }
  }, testCases: 400);

  group('a watch view', () {
    property('only a past or present integer play origin is usable', (tc) {
      final group = tc.draw(integers(min: 0, max: 1690000));
      final origin = tc.draw(integers(min: 0, max: group));
      final old = fullView()..remove('play_from_ms');
      final snapshot = ReferenceMachine().handleLine('{"op":"snapshot"}');
      for (final (hint, expected) in <(Map<String, Object?>, int?)>[
        ({}, null),
        ({'play_from_ms': 0}, 0),
        ({'play_from_ms': origin}, origin),
        ({'play_from_ms': group}, group),
        for (final bad in <Object?>[
          null,
          -1,
          group + 1,
          9007199254740991,
          '$origin',
          origin + 0.5,
          false,
          [origin],
          {'future': origin},
        ])
          ({'play_from_ms': bad}, null),
      ]) {
        final view = {
          ...old,
          'position_ms': group,
          'group_position_ms': group,
          ...hint,
        };
        final wire = {...snapshot.toJson(), 'watch': view};
        final decoded = Snapshot.decode(jsonEncode(wire));
        expect(decoded.watch!.playFromMs, expected, reason: '$hint');
        // Ignoring a hint for playback does not discard an extension
        // or turn an absent key from an older core into explicit null.
        expect(decoded.toJson()['watch'], view);
        expect(decoded.unprompted.watch!.toJson(), view);
      }
    });

    test('survives decoding and encoding as it came', () {
      final view = fullView();
      final snapshot = {
        ...ReferenceMachine().handleLine('{"op":"snapshot"}').toJson(),
        'watch': view,
      };
      final decoded = Snapshot.decode(jsonEncode(snapshot));
      expect(decoded.toJson(), jsonDecode(jsonEncode(snapshot)));
      expect(decoded.watch!.title, 'Alpine Light');
      expect(decoded.watch!.members.single.label, 'Mira');
      expect(decoded.watch!.controls, ['join', 'dismiss', 'escape']);
      expect(decoded.unprompted.watch!.toJson(), decoded.watch!.toJson());
    });

    test('keeps a status, a control, a reason and a field it does not '
        'know', () {
      final view = {
        ...fullView(),
        'status': 'buffering',
        'reason': 'weather',
        'controls': ['join', 'teleport'],
        'subtitles': {'language': 'cy'},
      };
      final room = WatchRoom.fromJson(view);
      expect(room.status, 'buffering');
      expect(room.reason, 'weather');
      expect(room.controls, ['join', 'teleport']);
      expect(room.joined, isFalse);
      expect(room.toJson(), view);
      // Of an unknown status nothing but the status is required.
      final bare = WatchRoom.fromJson(const {'status': 'buffering'});
      expect(bare.controls, isEmpty);
      expect(bare.members, isEmpty);
      expect(bare.positionMs, isNull);
    });

    test('may be the stub of a dismissed preview, or a failed view', () {
      final stub = WatchRoom.fromJson(const {
        'status': 'dismissed',
        'session': 's',
        'chat': '#dev',
        'title': 'Alpine Light',
        'host': 'mira',
        'online': true,
        'pending': false,
        'controls': ['reopen', 'escape'],
      });
      expect(stub.title, 'Alpine Light');
      expect(stub.positionMs, isNull);
      // An older core's stub says less.
      expect(
        WatchRoom.fromJson(const {
          'status': 'dismissed',
          'session': 's',
          'chat': '#dev',
          'controls': ['reopen'],
        }).title,
        isNull,
      );
      final failed = WatchRoom.fromJson(const {
        'error': 'clock',
        'session': 's',
        'online': true,
        'pending': true,
        'controls': ['escape'],
      });
      expect(failed.error, 'clock');
      expect(failed.status, '');
      expect(failed.pending, isTrue);
      expect(failed.allows('escape'), isTrue);
    });

    test('with a field of the wrong kind is refused', () {
      for (final (key, value) in const <(String, Object?)>[
        ('status', 7),
        ('title', 7),
        ('duration_ms', '1690000'),
        ('duration_ms', 1.5),
        ('duration_ms', -1),
        ('position_ms', -1),
        ('position_ms', true),
        ('playing', 'yes'),
        ('rate_milli', 1.5),
        ('controls', 'join'),
        ('controls', [7]),
        ('members', {}),
        ('members', ['mira']),
        (
          'members',
          [
            {'id': 7},
          ],
        ),
        (
          'members',
          [
            {'id': 'mira', 'host': 'yes'},
          ],
        ),
        ('pending', 0),
        ('reason', 7),
        ('session', 7),
        ('error', 7),
        ('target', 7),
      ]) {
        expect(
          () => WatchRoom.fromJson({...fullView(), key: value}),
          throwsFormatException,
          reason: '$key: $value',
        );
      }
      expect(
        () => Snapshot.decode(
          jsonEncode({
            ...ReferenceMachine().handleLine('{"op":"snapshot"}').toJson(),
            'watch': 'room',
          }),
        ),
        throwsFormatException,
      );
      expect(
        () => Snapshot.decode(
          jsonEncode({
            ...ReferenceMachine().handleLine('{"op":"snapshot"}').toJson(),
            'watch_available': 'yes',
          }),
        ),
        throwsFormatException,
      );
    });

    test('of a known status missing what is promised for it is refused', () {
      expect(() => WatchRoom.fromJson(const {}), throwsFormatException);
      for (final key in const [
        'session', 'revision', 'chat', 'title', 'duration_ms', 'me', 'host', //
        'members', 'controls', 'position_ms', 'group_position_ms', 'playing',
        'rate_milli', 'as_of_ms', 'pending', 'online', 'status',
      ]) {
        expect(
          () => WatchRoom.fromJson(fullView()..remove(key)),
          throwsFormatException,
          reason: key,
        );
      }
      for (final key in const ['session', 'chat', 'controls']) {
        expect(
          () => WatchRoom.fromJson(
            {
              'status': 'dismissed',
              'session': 's',
              'chat': '#dev',
              'controls': <Object?>[],
            }..remove(key),
          ),
          throwsFormatException,
          reason: key,
        );
      }
    });

    // The store shows the window an answer to a watch command as a
    // snapshot that answers nothing, and an account's as one settled:
    // both must still say everything of the room.
    test('stays in a snapshot shown as answering nothing, or settled', () {
      final machine = ReferenceMachine();
      machine.handleLine('{"op":"watch_offer"}');
      machine.handleLine('{"op":"watch_negotiate"}');
      final refused = machine.handleLine(
        '{"op":"watch","seq":4,"action":{"op":"retry"}}',
      );
      expect(refused.errorKind, 'busy');
      expect(refused.watch!.status, 'interrupted');
      final listed = Snapshot.fromJson({
        ...refused.toJson(),
        'watch_chats': ['#dev'],
      });
      for (final shown in [listed.unprompted, listed.settled]) {
        expect(shown.watches, isTrue);
        expect(shown.watchStream, 'negotiating');
        expect(shown.watchAvailable, isFalse);
        expect(shown.watchCanRetry, isFalse);
        expect(shown.watchChats, ['#dev']);
        expect(shown.watch!.toJson(), refused.watch!.toJson());
      }
      expect(
        listed.unprompted.toJson(),
        {...listed.toJson(), 'seq': null, 'error': null}..remove('error_kind'),
      );
    });

    test('is absent from a core that does not watch, and stays absent', () {
      final old = ReferenceMachine().handleLine('{"op":"snapshot"}').toJson()
        ..remove('watch')
        ..remove('watch_stream')
        ..remove('watch_chats')
        ..remove('watch_available')
        ..remove('watch_can_retry');
      final decoded = Snapshot.decode(jsonEncode(old));
      expect(decoded.watches, isFalse);
      expect(decoded.watchStream, isNull);
      expect(decoded.toJson().containsKey('watch_stream'), isFalse);
      expect(decoded.watch, isNull);
      expect(decoded.toJson().containsKey('watch'), isFalse);
      expect(decoded.toJson().containsKey('watch_available'), isFalse);
      // A core that says only whether it can, as before `watch_can_retry`.
      final earlier = Snapshot.decode(
        jsonEncode({...old, 'watch_available': true, 'watch': null}),
      );
      expect(earlier.watches, isTrue);
      expect(earlier.watchCanRetry, isNull);
      expect(earlier.watchRetryError, isNull);
      expect(earlier.toJson().containsKey('watch_retry_error'), isFalse);
      expect(earlier.watchRetryNotice, isNull);
      expect(earlier.toJson().containsKey('watch_retry_notice'), isFalse);
      expect(earlier.watchStream, isNull);
      expect(earlier.watchChats, isNull);
      // A stream state from a newer core is kept; one of the wrong kind
      // is refused, as is a chat that is no id.
      final newer = Snapshot.decode(
        jsonEncode({
          ...old,
          'watch_stream': 'warming',
          'watch_retry_error': 'unknown',
          'watch': null,
        }),
      );
      expect(newer.watchStream, 'warming');
      expect(newer.toJson()['watch_stream'], 'warming');
      expect(newer.toJson()['watch_retry_error'], 'unknown');
      expect(newer.watchRetryNotice, isNull);
      for (final bad in const [
        {'watch_stream': 7},
        {'watch_retry_error': false},
        {'watch_retry_notice': true},
        {'watch_chats': '#dev'},
        {
          'watch_chats': [7],
        },
      ]) {
        expect(
          () => Snapshot.decode(jsonEncode({...old, 'watch': null, ...bad})),
          throwsFormatException,
          reason: '$bad',
        );
      }
      expect(earlier.toJson().containsKey('watch_can_retry'), isFalse);
      expect(earlier.toJson()['watch'], isNull);
      expect(earlier.toJson().containsKey('watch'), isTrue);
    });

    test('commands are the contract\'s lines', () {
      final room = WatchRoom.fromJson(fullView());
      expect(
        jsonDecode(
          Command.watchHost(
            chat: '#dev',
            mediaId: 'collection:42',
            title: 'Alpine Light',
            durationMs: 1690000,
          ).encode(1),
        ),
        {
          'op': 'watch',
          'seq': 1,
          'action': {
            'op': 'host',
            'chat': '#dev',
            'media_id': 'collection:42',
            'title': 'Alpine Light',
            'duration_ms': 1690000,
          },
        },
      );
      expect(jsonDecode(Command.watchAction(room, 'join').encode(2)), {
        'op': 'watch',
        'seq': 2,
        'session': room.session,
        'revision': room.revision,
        'action': {'op': 'join'},
      });
      expect(
        jsonDecode(
          Command.watchAction(room, 'seek', {'position_ms': 5}).encode(),
        ),
        {
          'op': 'watch',
          'session': room.session,
          'revision': room.revision,
          'action': {'op': 'seek', 'position_ms': 5},
        },
      );
      expect(jsonDecode(const Command.watchRetry().encode(8)), {
        'op': 'watch',
        'seq': 8,
        'action': {'op': 'retry'},
      });
      expect(Command.watchOffer().encode(), '{"op":"watch_offer"}');
      expect(
        Command.watchOffer('@mira').encode(),
        '{"op":"watch_offer","chat":"@mira"}',
      );
      expect(
        const Command.watchEvent('watch_join').encode(),
        '{"op":"watch_join"}',
      );
      expect(
        Command.watchAdvance(10000).encode(),
        '{"op":"watch_advance","ms":10000}',
      );
    });
  });

  group('a playhead', () {
    Playhead head({bool playing = true, int rate = 1000, int position = 5}) =>
        Playhead(
          positionMs: position,
          durationMs: 1000,
          playing: playing,
          rateMilli: rate,
          atMs: 100,
        );

    test('moves at its rate, rounded down, and stops at the end', () {
      expect(head().at(100), 5);
      expect(head().at(101), 6);
      expect(head(rate: 250).at(103), 5);
      expect(head(rate: 250).at(104), 6);
      expect(head(rate: 4000).at(110), 45);
      expect(head().at(1095), 1000);
      expect(head().at(1 << 60), 1000);
      expect(head(rate: 4000).at(9007199254740991), 1000);
      expect(head().endedAt(1094), isFalse);
      expect(head().endedAt(1095), isTrue);
    });

    test('stays where it is while paused, or before it was sampled', () {
      expect(head(playing: false).at(100000), 5);
      expect(head().at(0), 5);
      expect(head(position: 5000).at(100), 1000);
      expect(head(position: -5).at(100), 0);
    });
  });
}
