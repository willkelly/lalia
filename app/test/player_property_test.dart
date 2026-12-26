// The player's promises in app/README.md, from the numbers on the wire.
// Neither the pipeline nor the room's projection supplies an expectation.

import 'dart:math';

import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/player_device.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/player.dart';
import 'package:lalia/ui/player_channel.dart';
import 'package:lalia/ui/watch.dart';

import 'support/hegel.dart';
import 'support/player.dart';

int _difference(TestCase tc) {
  final ms = tc.draw(
    sampled([0, 1, 249, 250, 251, tc.draw(integers(min: 0, max: 600))]),
  );
  return tc.draw(booleans()) ? ms : -ms;
}

const _start = 10000;
const _longest = 9007199254740991;
const _film = (chat: '#general', sender: 'mira', id: 'f1');

RoomShown _sample(
  int at,
  int position, {
  int rate = 1000,
  int duration = 60000,
  bool playing = true,
  String session = 's1',
  String token = 't1',
  bool asking = true,
}) => RoomShown(
  room: WatchRoom.fromJson(
    roomJson(
      status: asking ? 'syncing' : 'in_sync',
      session: session,
      token: token,
      playing: playing,
      durationMs: duration,
      groupMs: position,
      rateMilli: rate,
      asOfMs: 1000000 + at,
    ),
  ),
  simulated: false,
  media: const MediaHere(_film),
  atMs: at,
);

RoomShown _leave(int at) =>
    RoomShown(room: null, simulated: false, media: null, atMs: at);

T _only<T extends PlayerEffect>(List<PlayerEffect> effects) {
  if (effects case [final T effect]) return effect;
  fail('Expected one $T, got $effects');
}

/// Drive only through inputs, taking the player and revision from effects.
class _Player {
  _Player(
    RoomShown room, {
    int fileMs = 60000,
    PlayerUi? previous,
    _Player? stale,
  }) : state = previous ?? PlayerUi() {
    final request = _only<LocateMedia>(send(room)).request;
    located = MediaLocated(_film, secretPath, request: request);
    if (stale != null) ignored(stale.located);
    id = _only<OpenPlayer>(send(located)).player;
    final surface = PlayerSurface(
      texture: 7,
      durationMs: fileMs,
      width: 640,
      height: 480,
    );
    opened = DeviceOpened(id, surface, nowMs: room.atMs);
    if (stale != null) ignored(stale.opened);
    first = _only<SetTarget>(send(opened)).target;
  }

  PlayerUi state;
  late final MediaLocated located;
  late final DeviceOpened opened;
  late final int id;
  late final PlayerTarget first;

  List<PlayerEffect> send(PlayerInput input) {
    final (next, effects) = playerStep(state, input);
    state = next;
    return effects;
  }

  List<PlayerEffect> hear(PlayerEvent event, int now) =>
      send(DeviceSaid(event, nowMs: now, sinceMs: _start));

  void ignored(PlayerInput input) {
    final before = state.toJson();
    expect(send(input), isEmpty);
    expect(state.toJson(), before);
  }

  void checkPlace(bool expected) {
    expect(state.inPlace, expected);
    expect(playerView(state)!.inPlace, expected);
  }

  void land(
    int position, {
    PlayerTarget? target,
    String token = 't1',
    int at = _start,
    int now = _start,
    bool playing = true,
    bool ready = true,
  }) {
    target ??= first;
    final effects = hear(
      PlayerAligned(
        id,
        target.revision,
        positionMs: position,
        atMs: at,
        rateMilli: target.rateMilli,
        playing: playing,
      ),
      now,
    );
    if (ready) {
      final reply = _only<ReportReady>(effects);
      expect((reply.session, reply.target), ('s1', token));
    } else {
      expect(effects, isEmpty);
    }
    checkPlace(ready);
  }
}

const _reports = {
  'aligned': PlayerAligned,
  'position': PlayerPosition,
  'stalled': PlayerStalled,
  'slow': PlayerSlow,
  'resumed': PlayerResumed,
  'ended': PlayerEnded,
};

void main() {
  property(
    'event maps keep their type and fields; each required field is checked',
    (tc) {
      int number() => tc.draw(booleans(p: 0.2))
          ? 0
          : tc.draw(integers(min: -17179869184, max: 17179869184));
      final player = number(), revision = number(), position = number();
      final ms = number(), fraction = tc.draw(integers(min: 0, max: 999));
      // Whole milliseconds truncate towards zero even before the origin.
      final us = ms * 1000 + ms.sign * fraction;
      final rate = tc.draw(integers(min: -4000, max: 4000));
      final playing = tc.draw(booleans());
      final kind = tc.draw(sampled(['', 'playback', 'future $position']));
      final future = 'new $ms';
      final extra = tc.draw(
        sampled<Object?>([
          null,
          0.0,
          false,
          'later',
          [position],
        ]),
      );
      expect(() => decodeEvent(extra), throwsFormatException);
      // A whole double is also an int on the web.
      final nonIntegers = <Object>[1.0, 1.5, '1', false]
        ..removeWhere((v) => v is int);
      for (final name in [..._reports.keys, 'error', future]) {
        final map = <String, Object>{
          'event': name,
          'player': player,
          'revision': revision,
          if (name == 'error') 'kind': kind,
          if (_reports.containsKey(name)) ...{
            'position_ms': position,
            'at_us': us,
            'rate_milli': rate,
            'playing': playing,
          },
        };
        final event = decodeEvent({...map, 'extension': extra})!;
        expect((event.player, event.revision), (player, revision));
        if (name == 'error') {
          if (event is! PlayerBroke) fail('Expected error, got $event');
          expect(event.kind, kind.isEmpty ? 'unknown' : kind);
        } else if (name == future) {
          expect(event, isA<PlayerOther>());
        } else {
          expect(event.runtimeType, _reports[name]);
          if (event is! PlayerReport) fail('Expected report, got $event');
          expect(
            (event.positionMs, event.atMs, event.rateMilli, event.playing),
            (position, ms, rate, playing),
          );
        }
        for (final key in map.keys) {
          final wrong = switch (map[key]) {
            int() => tc.draw(sampled(nonIntegers)),
            bool() => 1,
            _ => true,
          };
          for (final bad in [
            {...map}..remove(key),
            {...map, key: null},
            {...map, key: wrong},
          ]) {
            if (name == future && key != 'event') {
              expect(decodeEvent(bad), isNull);
            } else {
              expect(
                () => decodeEvent(bad),
                throwsFormatException,
                reason: '$name.$key',
              );
            }
          }
        }
      }
    },
  );

  property(
    'a target follows the sampled group or the private pause, bounded by both ends',
    (tc) {
      final duration = tc.draw(booleans())
          ? tc.draw(integers(min: 2, max: 120000))
          : tc.draw(sampled([0, 1, _longest]));
      final group = tc.draw(
        integers(min: 0, max: min(_longest, duration + 600)),
      );
      final local = tc.draw(integers(min: 0, max: duration));
      final playing = tc.draw(booleans());
      final manual = tc.draw(booleans());
      final rate = tc.draw(booleans())
          ? tc.draw(integers(min: 100, max: 5000))
          : tc.draw(sampled([100, 249, 250, 4000, 4001, 5000]));
      final speed = min(4000, max(250, rate));
      final elapsed = tc.draw(integers(min: -_start, max: 30000));
      final lead = tc.draw(integers(min: 0, max: 2000));
      final limit = tc.draw(booleans())
          ? (duration + _difference(tc)).clamp(0, _longest)
          : null;
      final advance = playing && !manual
          ? max(0, elapsed + lead) * speed ~/ 1000
          : 0;
      final projected = min(duration, group + advance);
      for (final status in [
        'syncing',
        'in_sync',
        'paused_here',
        'preview',
        'ended',
      ]) {
        final room = WatchRoom.fromJson(
          roomJson(
            status: status,
            groupMs: group,
            positionMs: local,
            durationMs: duration,
            rateMilli: rate,
            playing: playing,
            asOfMs: 9000000,
          ),
        );
        final got = desiredTarget(
          Baseline(room, _start, manual: manual),
          nowMs: _start + elapsed,
          leadMs: lead,
          limitMs: limit,
        );
        if (status == 'preview' || status == 'ended') {
          expect(got, isNull);
          continue;
        }
        final here = status == 'paused_here';
        expect(got, (
          positionMs: min(here ? local : projected, limit ?? duration),
          rateMilli: speed,
          playing: !here && playing && projected < duration,
        ), reason: status);
      }
    },
    testCases: 300,
  );

  property('only a recent matching pause can bypass a lead seek', (tc) {
    final origin = tc.draw(integers(min: 1, max: 30000));
    final rate = tc.draw(integers(min: 250, max: 4000));
    final elapsed = tc.draw(integers(min: 0, max: 60));
    final lead = tc.draw(integers(min: 10, max: 2000));
    final delay = tc.draw(sampled([0, 1, 23, 124, 125, 126, 249, 250]));
    final group = origin + delay;
    final projected = group + (elapsed + lead) * rate ~/ 1000;
    final recent = delay + elapsed * rate ~/ 1000 < 125;
    for (final (hint, speed, moving, local, limit, expected) in [
      (origin, rate, false, false, null, recent ? origin : projected),
      (origin, rate, true, false, null, projected),
      (origin, rate == 1000 ? 1500 : 1000, false, false, null, projected),
      (origin, rate, false, true, null, origin - 1),
      (origin, rate, false, false, origin - 1, origin - 1),
      (origin - 1, rate, false, false, null, projected),
      (-1, rate, false, false, null, projected),
      (group + 1, rate, false, false, null, projected),
      ('$origin', rate, false, false, null, projected),
      (null, rate, false, false, null, projected),
    ]) {
      final room = WatchRoom.fromJson({
        ...roomJson(
          status: local ? 'paused_here' : 'syncing',
          groupMs: group,
          positionMs: local ? origin - 1 : group,
          rateMilli: rate,
          playing: true,
        ),
        'play_from_ms': ?hint,
      });
      final aim = desiredTarget(
        Baseline(room, _start),
        nowMs: _start + elapsed,
        leadMs: lead,
        limitMs: limit,
        settled: PlayerTarget(
          revision: 1,
          positionMs: origin,
          rateMilli: speed,
          playing: moving,
        ),
      );
      expect(aim, (positionMs: expected, rateMilli: rate, playing: !local));
    }
  });

  property('long projections are exact up to the protocol limit', (tc) {
    final rate = tc.draw(integers(min: 250, max: 4000));
    final tail = tc.draw(integers(min: 0, max: 999));
    // Count whole seconds separately: elapsed * rate would lose precision
    // on the web, even though this position fits exactly on every platform.
    final room = WatchRoom.fromJson(
      roomJson(durationMs: _longest, playing: true, rateMilli: rate),
    );
    for (final elapsed in [2000000000000000 + tail, _longest]) {
      final got = desiredTarget(Baseline(room, 0), nowMs: elapsed);
      final position = elapsed == _longest && rate >= 1000
          ? _longest
          : elapsed ~/ 1000 * rate + elapsed % 1000 * rate ~/ 1000;
      expect(got?.positionMs, position);
      expect(got?.playing, position < _longest);
    }
  });

  property(
    'a seek always moves the player; drift is from the last target, not the last sample',
    (tc) {
      final rate = tc.draw(integers(min: 250, max: 4000));
      final first = tc.draw(integers(min: 1, max: 1500));
      final elapsed = first + tc.draw<int>(integers(min: 1, max: 1500));
      final delta = _difference(tc);
      for (final playing in [true, false]) {
        final p = _Player(_sample(_start, 10000, rate: rate, playing: playing));
        p.land(10000, playing: playing);
        // Acknowledging ready can move the sample, but does not replace
        // the target from which the next movement must be measured.
        final small = playing ? tc.draw(integers(min: -249, max: 249)) : 0;
        int projected(int ms) => 10000 + (playing ? ms * rate ~/ 1000 : 0);
        final near = _sample(
          _start + first,
          projected(first) + small,
          rate: rate,
          playing: playing,
          asking: false,
        );
        expect(p.send(near), isEmpty);
        p.checkPlace(true);
        final position = projected(elapsed) + delta;
        final drift = playing ? delta.abs() >= 250 : delta != 0;
        for (final (token, speed, play, move) in [
          ('t1', rate, playing, drift),
          ('t2', rate, playing, true),
          ('t1', rate, !playing, true),
          ('t1', rate == 4000 ? 3999 : rate + 1, playing, true),
        ]) {
          final next = _sample(
            _start + elapsed,
            position,
            rate: speed,
            playing: play,
            token: token,
            asking: false,
          );
          final (state, effects) = playerStep(p.state, next);
          if (move) {
            final effect = _only<SetTarget>(effects);
            expect(effect.player, p.id);
            final target = effect.target;
            expect(target.revision, greaterThan(p.first.revision));
            expect(
              (target.positionMs, target.rateMilli, target.playing),
              (position, speed, play),
            );
          } else {
            expect(effects, isEmpty);
          }
          expect(playerView(state)!.inPlace, !move);
        }
      }
    },
  );

  property(
    'the file end may stop a playing target but cannot disguise a wrong length',
    (tc) {
      final difference = _difference(tc);
      final duration = tc.draw(integers(min: 1000, max: 7200000));
      final file = duration + difference;
      final left = tc.draw(integers(min: 0, max: 300));
      final group = duration - left;
      final room = _sample(_start, group, duration: duration);
      final p = _Player(room, fileMs: file);
      final position = min(group, file);
      expect(p.first.positionMs, position);
      expect(p.first.playing, left > 0);
      final same = difference.abs() < 250;
      final playing = left > 0 && position < file;
      p.land(position, playing: playing, ready: same);
      expect(playerView(p.state)!.note, same ? null : wrongLength);
      // A repeated snapshot and the runner's position after aligned must
      // neither undo readiness nor manufacture it for a mismatched file.
      expect(p.send(room), isEmpty);
      p.checkPlace(same);
      final report = PlayerPosition(
        p.id,
        p.first.revision,
        positionMs: position,
        atMs: _start,
        playing: playing,
      );
      expect(p.hear(report, _start), isEmpty);
      p.checkPlace(same);
      // A seek well inside both lengths cannot cure a mismatch either.
      final to = tc.draw(integers(min: 0, max: min(file, duration) - 1));
      final seek = _sample(_start, to, duration: duration, token: 't2');
      final target = _only<SetTarget>(p.send(seek)).target;
      expect(target.positionMs, to);
      p.checkPlace(false);
      p.land(to, target: target, token: 't2', ready: same);
      expect(playerView(p.state)!.note, same ? null : wrongLength);
    },
  );

  property(
    'alignment uses the event clock inside the session and receipt outside it',
    (tc) {
      final elapsed = tc.draw(integers(min: 250, max: 3000));
      final now = _start + elapsed;
      final at = tc.draw(
        sampled(<int>[
          _start - 1,
          _start,
          _start + 1,
          now - 1,
          now,
          now + 1,
          now + tc.draw(integers(min: -5000, max: 5000)),
        ]),
      );
      final foreign = at < _start || at > now;
      final delta = _difference(tc);
      final rate = tc.draw(integers(min: 250, max: 4000));
      final p = _Player(_sample(_start, 10000, rate: rate));
      p.land(
        10000 + ((foreign ? now : at) - _start) * rate ~/ 1000 + delta,
        at: at,
        now: now,
        ready: delta.abs() < 250,
      );
      // The next event has a plausible timestamp but is heard a second
      // late. Only a clock already found foreign uses receipt again.
      final seek = _sample(now, 20000, rate: rate, token: 't2');
      final target = _only<SetTarget>(p.send(seek)).target;
      p.land(
        20000,
        target: target,
        token: 't2',
        at: now,
        now: now + 1000,
        ready: !foreign,
      );
    },
  );

  property(
    'drift uses elapsed player time; the accumulated lead buys at most two seconds',
    (tc) {
      final rate = tc.draw(integers(min: 250, max: 4000));
      final skew = tc.draw(
        sampled([
          0,
          -1,
          1,
          _difference(tc),
          tc.draw(integers(min: -10000, max: 86400000)),
        ]),
      );
      final p = _Player(_sample(_start, 20000, rate: rate));
      p.land(20000, at: _start + skew);
      var revision = p.first.revision;
      var lead = 0;
      for (var second = 0; second < 6; second += 2) {
        final mark = _start + second * 1000;
        final initial = 20000 + second * rate;
        PlayerPosition report(int at, int position) => PlayerPosition(
          p.id,
          revision,
          atMs: at + skew,
          positionMs: position,
          rateMilli: rate,
          playing: true,
        );
        expect(p.hear(report(mark, initial), mark), isEmpty);
        p.checkPlace(true);
        // It took a second to move, then another second to be heard.
        final behind = switch (second) {
          0 => tc.draw(integers(min: 250, max: 10000)),
          2 => tc.draw(integers(min: -5000, max: 5000)),
          _ => _difference(tc),
        };
        final now = mark + 2000;
        final actual = initial + rate - behind;
        final resume = second == 2 || tc.draw(booleans());
        if (resume) {
          final stalled = PlayerStalled(
            p.id,
            revision,
            atMs: mark + skew,
            positionMs: initial,
          );
          expect(p.hear(stalled, mark), isEmpty);
          expect(playerView(p.state)!.waiting, isTrue);
          // Even a gross error while waiting is no reason to seek.
          expect(p.hear(report(mark + 500, 0), mark + 500), isEmpty);
          p.checkPlace(true);
        }
        final event = resume
            ? PlayerResumed(
                p.id,
                revision,
                atMs: mark + 1000 + skew,
                positionMs: actual,
                rateMilli: rate,
                playing: true,
              )
            : report(mark + 1000, actual);
        final effects = p.hear(event, now);
        if (behind.abs() < 250) {
          expect(effects, isEmpty);
          expect(playerView(p.state)!.waiting, isFalse);
          p.checkPlace(true);
          continue;
        }
        p.checkPlace(false);
        // Count whole milliseconds of compensation that fit in this
        // distance, stopping at either end of the allowance.
        for (var ms = 1; ms * rate <= behind.abs() * 1000; ms++) {
          if (lead == (behind > 0 ? 2000 : 0)) break;
          lead += behind.sign;
        }
        final target = _only<SetTarget>(effects).target;
        expect(target.revision, greaterThan(revision));
        revision = target.revision;
        final position = initial + 2 * rate;
        expect(target.positionMs, position + (lead * rate / 1000).floor());
        expect((target.rateMilli, target.playing), (rate, true));
        // Back in place without a second ready for the same request.
        final aligned = PlayerAligned(
          p.id,
          revision,
          atMs: now + skew,
          positionMs: position,
          rateMilli: rate,
          playing: true,
        );
        expect(p.hear(aligned, now), isEmpty);
        p.checkPlace(true);
        if (second == 0) {
          // Leave while compensation is nonzero. Even the same file in
          // another room starts exactly where that room put it.
          final (left, _) = playerStep(p.state, _leave(now));
          final next = _Player(
            _sample(now, 20000, session: 's2', rate: rate),
            previous: left,
          );
          expect(next.first.positionMs, 20000);
        }
      }
    },
  );

  property('drift is measured up to the actual end of a shorter file', (tc) {
    final file = 60000 - tc.draw<int>(integers(min: 1, max: 249));
    final rate = tc.draw(integers(min: 250, max: 4000));
    final start = file - rate;
    final p = _Player(_sample(_start, start, rate: rate), fileMs: file);
    p.land(start);
    final revision = p.first.revision;
    final mark = PlayerPosition(
      p.id,
      revision,
      positionMs: start,
      atMs: _start,
      rateMilli: rate,
      playing: true,
    );
    expect(p.hear(mark, _start), isEmpty);
    final behind = _difference(tc).abs();
    final now = _start + 2000;
    final report = PlayerPosition(
      p.id,
      revision,
      positionMs: file - behind,
      atMs: now,
      rateMilli: rate,
      playing: behind > 0,
    );
    final effects = p.hear(report, now);
    if (behind < 250) {
      expect(effects, isEmpty);
    } else {
      final target = _only<SetTarget>(effects).target;
      expect((target.positionMs, target.playing), (file, false));
    }
    p.checkPlace(behind < 250);
  });

  property(
    'only an error about the live player counts with a noncurrent revision',
    (tc) {
      final old = _Player(_sample(_start, 10000));
      old.send(_leave(_start));
      final p = _Player(
        _sample(_start, 10000),
        previous: old.state,
        stale: old,
      );
      expect(p.id, isNot(old.id));
      final position = 10000 + _difference(tc);
      final target = _only<SetTarget>(
        p.send(_sample(_start, position, token: 't2')),
      ).target;
      final skew = tc.draw(integers(min: 1, max: 10000));
      final at = _start + skew;
      final revisions = [
        (p.id, p.first.revision),
        (p.id, target.revision + tc.draw<int>(integers(min: 1, max: 1000))),
        (old.id, old.first.revision),
        (old.id, target.revision),
      ];
      void stale() {
        for (final (player, revision) in revisions) {
          p.ignored(TargetRefused(player, revision, 'playback'));
          for (final name in [..._reports.keys, 'new', 'error']) {
            final event = decodeEvent({
              'event': name,
              'player': player,
              'revision': revision,
              'position_ms': position,
              'playing': true,
              'at_us': at * 1000,
              'rate_milli': 1000,
              'kind': 'playback',
            })!;
            final input = DeviceSaid(event, nowMs: _start);
            if (name == 'error' && player == p.id) {
              final (state, effects) = playerStep(p.state, input);
              expect(effects.first, isA<ClosePlayer>());
              expect(state.player, isNull);
              expect(state.inPlace, isFalse);
            } else {
              p.ignored(input);
            }
          }
        }
      }

      stale();
      p.land(position, target: target, token: 't2');
      stale();
      p.checkPlace(true);
      final refused = p.send(TargetRefused(p.id, target.revision, 'playback'));
      expect(refused.first, isA<ClosePlayer>());
      p.checkPlace(false);
    },
  );
}
