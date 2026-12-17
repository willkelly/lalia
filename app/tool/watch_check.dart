// Build with -t tool/watch_check.dart and run tool/linux-player.py --watch.
import 'dart:async';
import 'dart:convert';
import 'dart:developer' show Timeline;
import 'dart:io';
import 'dart:ui' show FramePhase, FrameTiming;

import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart' hide Baseline;
import 'package:lalia/core/player_device.dart' show PlayerTarget;
import 'package:lalia/core/protocol.dart' show WatchRoom;
import 'package:lalia/ui/player.dart' show desiredTarget;
import 'package:lalia/ui/watch.dart' show Baseline;

import '../test/support/paired_profiles.dart';

typedef Json = Map<String, Object?>;
typedef Frame = ({int pts, String rgba});
typedef Sample = ({int position, int atUs, int rate, Frame? frame});
typedef Display = ({
  int player,
  int revision,
  int pts,
  int atUs,
  int rate,
  int ageUs,
  int copyOffsetNs,
  int readOffsetNs,
});

Sample sample(Object? event, bool playing, int rate) {
  if (event case {
    'position_ms': int ms,
    'at_us': int us,
    'playing': bool moving,
    'rate_milli': int speed,
  } when moving == playing && speed == rate) {
    final frame = switch (event) {
      _ when playing => null,
      {'pts_ns': int pts, 'rgba': String rgba}
          when pts >= 0 && rgba.isNotEmpty =>
        (pts: pts, rgba: rgba),
      _ => throw StateError('Missing paused frame evidence'),
    };
    return (position: ms, atUs: us, rate: playing ? rate : 0, frame: frame);
  }
  throw StateError('Unexpected playback sample: $event');
}

// Both decoders use the same monotonic clock. Compare their actual readings
// at the later sample, independent of when either peer got its room view.
void comparePlayers(List<Sample> samples) {
  final [first, second] = samples;
  final latest = first.atUs > second.atUs ? first.atUs : second.atUs;
  int project(Sample s) => s.position + (latest - s.atUs) * s.rate ~/ 1000000;
  check(
    first.rate == second.rate && (project(first) - project(second)).abs() < 250,
    'Players disagree at ${first.position} and ${second.position} ms',
  );
  check(first.frame?.pts == second.frame?.pts, 'Different paused PTS');
  check(first.frame?.rgba == second.frame?.rgba, 'Different paused pictures');
}

// Compare the last frame Flutter copied with the measured sink position
// from the same event. A moving playback clock alone can hide a frozen view.
Display measureDisplay(Object? event) {
  if (event case {
    'player': int id,
    'revision': int revision,
    'position_ns': int position,
    'at_us': int positionUs,
    'displayed_ns': int pts,
    'displayed_at_us': int atUs,
    'copied_at_us': int copiedUs,
    'rate_milli': int rate,
  } when pts >= 0 && copiedUs > 0 && copiedUs <= atUs) {
    // Microseconds times thousandths of normal speed gives nanoseconds.
    int project(int us) => position + (us - positionUs) * rate;
    return (
      player: id,
      revision: revision,
      pts: pts,
      atUs: atUs,
      rate: rate,
      ageUs: atUs - copiedUs,
      copyOffsetNs: pts - project(copiedUs),
      readOffsetNs: pts - project(atUs),
    );
  }
  throw StateError('Missing displayed frame evidence: $event');
}

Display displayedFrame(Object? event, {Display? previous}) {
  final display = measureDisplay(event);
  // A picture on time when copied can be stale by the time we read it.
  check(
    display.readOffsetNs.abs() < 250000000,
    'Displayed frame out of sync: player ${display.player} '
    'revision ${display.revision} PTS ${display.pts} ns; $display: $event',
  );
  check(
    previous == null || display.pts > previous.pts,
    'Displayed frame did not advance from $previous to $display: $event',
  );
  return display;
}

// Prove that the delayed fixture is moving and already late at copy,
// rather than accepting a second frozen picture as the expected failure.
void checkLag(Display first, Display last) {
  bool late(int ns) => ns >= -400000000 && ns <= -250000000;
  bool delayed(Display d) => late(d.copyOffsetNs) && late(d.readOffsetNs);
  check(
    first.pts >= 200000000 && // Beyond the black introduction.
        last.pts > first.pts &&
        last.atUs - last.ageUs > first.atUs - first.ageUs &&
        delayed(first) &&
        delayed(last),
    'Expected advancing pictures 250–400 ms late: $first -> $last',
  );
}

void compareDisplays(List<Display> displays) {
  final [first, second] = displays;
  // Project the first display to the instant the second texture was read.
  final projected = first.pts + (second.atUs - first.atUs) * first.rate;
  check(
    first.rate == second.rate && (projected - second.pts).abs() < 250000000,
    'Displayed pictures disagree: $displays',
  );
}

const player = MethodChannel('lalia/player');
final events = const EventChannel(
  'lalia/player/events',
).receiveBroadcastStream();
const offer = {'chat': '#dev', 'id': 'card'};
final recording = Platform.environment['LALIA_CHECK_RECORDING'] == '1';
final finalRevision = recording ? 8 : 4;

// endOfFrame completes on the UI thread. The private display must not be
// sampled while the raster thread is still drawing the previous picture.
Future<void> painted() async {
  final binding = WidgetsBinding.instance;
  final start = Timeline.now;
  final painted = Completer<void>();
  void report(List<FrameTiming> timings) {
    if (timings.any(
      (t) => t.timestampInMicroseconds(FramePhase.buildStart) >= start,
    )) {
      binding.removeTimingsCallback(report);
      painted.complete();
    }
  }

  binding.addTimingsCallback(report);
  binding.scheduleFrame();
  await painted.future;
}

void check(bool ok, Object reason) {
  if (!ok) throw StateError('$reason');
}

// Keep consuming pushes even while waiting for the native player. In
// particular, a file worker's progress or a pending watch is not a reply.
class Peer {
  Peer(this.process, this.id, this.profile) {
    process.stderr.listen(stderr.add);
    process.stdin.done.ignore();
  }

  final Process process;
  final int id;
  final String profile;
  var seq = 0;
  var receivedUs = 0;
  PlayerTarget? settled;
  Json latest = {};
  late final updates = process.stdout
      .transform(utf8.decoder)
      .transform(const LineSplitter())
      .map((line) {
        receivedUs = Timeline.now;
        final Object? value = jsonDecode(line);
        if (value is! Json) throw FormatException('Peer $id: invalid reply');
        latest = value;
        return value;
      })
      .asBroadcastStream();

  Future<void> until(bool Function(Json) test) async {
    if (!test(latest)) await updates.firstWhere(test);
  }

  // A failure can arrive on the peer whose reply we aren't waiting for.
  Future<void> monitor() async {
    await for (final s in updates) {
      check(s['file_error'] == null, 'Peer $id: ${s['file_error']}');
      if (s['watch'] case {'status': 'interrupted'}) {
        throw StateError('Peer $id lost the room');
      }
    }
    throw StateError('Peer $id stopped early');
  }

  Future<Json> send(String op, Json action, [Json? room]) async {
    final next = ++seq;
    process.stdin.writeln(
      jsonEncode({
        'op': op,
        'seq': next,
        'action': action,
        if (room != null) ...{
          'session': room['session'],
          'revision': room['revision'],
        },
      }),
    );
    final reply = await updates.firstWhere((s) => s['seq'] == next);
    check(
      reply['error'] == null,
      'Peer $id ${action['op']}: ${reply['error']}',
    );
    return reply;
  }

  Json get room => switch (latest['watch']) {
    Json view => view,
    _ => throw StateError('Peer $id has no room'),
  };

  Future<void> close() async {
    await process.stdin.close();
    check(await process.exitCode == 0, 'Peer $id failed');
  }
}

Json? card(Json snapshot, String sender) {
  if (snapshot['files'] case List<Object?> files) {
    for (final file in files.whereType<Json>()) {
      if (file['chat'] == offer['chat'] &&
          file['id'] == offer['id'] &&
          file['sender'] == sender) {
        check(file['failure'] == null, 'Download failed: $file');
        return file;
      }
    }
  }
  return null;
}

String mediaId(Json? card, {required bool outgoing}) => switch (card) {
  {'outgoing': bool sent, 'blob': {'id': String digest}}
      when sent == outgoing =>
    'blake3:$digest',
  _ => throw StateError('Bad card: $card'),
};

Future<({int duration, Widget picture})> open(
  Peer peer,
  Json key, {
  String? original,
}) async {
  final opened = await peer.send('file', {'op': 'open', ...key});
  final private = opened['file_path'];
  if (private is! String || !private.startsWith('${peer.profile}/')) {
    throw StateError('Peer ${peer.id} did not open its private copy');
  }
  final stamp = opened['file_stamp'];
  if (stamp is! String || stamp.isEmpty) {
    throw StateError('Peer ${peer.id} returned no file identity');
  }
  final args = {
    'player': peer.id,
    'revision': 0,
    'path': private,
    'stamp': stamp,
  };
  if (original != null) {
    // Same bytes and size, different inode. A stale verification must
    // not authorize a replacement between the peer and the decoder.
    try {
      await player.invokeMethod<Object?>('open', {
        ...args,
        'player': 3,
        'path': original,
      });
      throw StateError('Opened a different file with a stale stamp');
    } on PlatformException catch (error) {
      check(error.code == 'unreadable', 'Unexpected mismatch: ${error.code}');
    }
  }
  final info = await player.invokeMethod<Object?>('open', args);
  if (info case {
    'duration_ms': int ms,
    'texture': int texture,
    'width': int width,
    'height': int height,
  }) {
    return (
      duration: ms,
      picture: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          // Keep the 1:1 crop on whole texels, even for odd dimensions.
          SizedBox(
            width: 160,
            height: 90,
            child: Stack(
              textDirection: TextDirection.ltr,
              children: [
                Positioned(
                  left: ((160 - width) ~/ 2).toDouble(),
                  top: ((90 - height) ~/ 2).toDouble(),
                  width: width.toDouble(),
                  height: height.toDouble(),
                  child: Texture(
                    textureId: texture,
                    filterQuality: FilterQuality.none,
                  ),
                ),
              ],
            ),
          ),
          // The centre of a moving scene can be completely stationary.
          SizedBox(width: 320, height: 180, child: Texture(textureId: texture)),
        ],
      ),
    );
  }
  throw StateError('Bad preroll: $info');
}

Future<void> exercise(Peer host, Peer guest, String sender, String path) async {
  final peers = [host, guest];
  for (final peer in peers) {
    await peer.until((s) => s['watch_available'] == true);
  }
  final key = {...offer, 'sender': sender};
  final sent = await host.send('file', {'op': 'offer', ...offer, 'path': path});
  final media = mediaId(card(sent, sender), outgoing: true);
  await guest.until((s) => card(s, sender) != null);
  await guest.send('file', {'op': 'download', ...key});
  await guest.until((s) => card(s, sender)?['download'] == 'cached');
  check(
    mediaId(card(guest.latest, sender), outgoing: false) == media,
    'Wrong download',
  );
  stdout.writeln('watch_check: downloaded');
  final local = await open(host, key, original: path);
  final duration = local.duration;
  check(
    recording ? duration >= 4000 : (duration - 4000).abs() < 100,
    'Bad duration: $duration',
  );
  stdout.writeln('watch_check: duration $duration ms');
  await host.send('watch', {
    'op': 'host',
    'chat': offer['chat'],
    'title': 'Test card',
    'media_id': media,
    'duration_ms': duration,
  });
  final session = host.room['session'];
  await guest.until((s) => s['watch'] != null);
  final preview = guest.room;
  check(
    session is String &&
        preview['session'] == session &&
        preview['media_id'] == media &&
        preview['chat'] == offer['chat'] &&
        preview['status'] == 'preview' &&
        preview['target'] == null,
    'Bad preview: $preview',
  );
  await guest.send('watch', {'op': 'join'}, preview);
  await host.until((_) => host.room['member_count'] == 2);
  final remote = await open(guest, key);
  check(remote.duration == duration, 'The two copies disagree on duration');
  runApp(
    Center(
      child: Row(
        mainAxisSize: MainAxisSize.min,
        textDirection: TextDirection.ltr,
        children: [local.picture, remote.picture],
      ),
    ),
  );
  await WidgetsBinding.instance.endOfFrame;

  Future<Sample> align(
    Peer peer,
    int revision,
    bool playing, {
    bool late = false,
  }) async {
    final view = peer.room;
    final target = view['target'];
    if (view case {
      'status': 'syncing',
      'member_count': 2,
      'position_ms': int position,
      'rate_milli': int rate,
    }) {
      check(
        target is String &&
            view['session'] == session &&
            view['media_id'] == media &&
            view['playing'] == playing &&
            view['duration_ms'] == duration,
        'Bad target: $view',
      );
      final received = peer.receivedUs;
      // Let the test card actually advance before applying the guest's
      // first Play. Keep its receipt time, even if a newer push arrives.
      if (late) {
        await events.firstWhere(
          (e) =>
              e['player'] == host.id &&
              e['revision'] == revision &&
              e['event'] == 'position' &&
              e['playing'] == true &&
              e['at_us'] >= received + 300000,
        );
      }
      int projected(int us) => playing
          ? (position + (us - received) * rate ~/ 1000000).clamp(0, duration)
          : position;
      // Native revisions identify individual alignments, not room revisions.
      // Subscribe before target: an event can beat the method reply.
      final aligned = events.firstWhere(
        (e) =>
            e['player'] == peer.id &&
            e['revision'] == revision &&
            e['event'] == 'aligned',
      );
      final now = Timeline.now;
      final aim = desiredTarget(
        Baseline(WatchRoom.fromJson(view), received ~/ 1000),
        nowMs: now ~/ 1000,
        leadMs: late ? 20 : 0,
        limitMs: duration,
        settled: peer.settled,
      )!;
      final command = PlayerTarget(
        revision: revision,
        playing: aim.playing,
        rateMilli: aim.rateMilli,
        positionMs: aim.positionMs,
      );
      await player.invokeMethod<void>('target', {
        'player': peer.id,
        ...command.toJson(),
      });
      final Object? event = await aligned;
      if (playing) {
        final resume = aim.positionMs == peer.settled?.positionMs;
        check(
          event is Map && event['reused_preroll'] == resume,
          'Player ${peer.id}: expected preroll reuse=$resume at ${aim.positionMs}',
        );
        check(
          !late ||
              !resume && (aim.positionMs - projected(now + 20000)).abs() <= 1,
          'Late guest did not seek with lead',
        );
        stdout.writeln(
          'watch_check: player ${peer.id} ${resume ? "resumed" : "sought"}',
        );
      }
      final reading = sample(event, playing, rate);
      final offset = reading.position - projected(reading.atUs);
      stdout.writeln(
        'watch_check: player ${peer.id} target $revision skew $offset ms',
      );
      check(offset.abs() < 250, 'Misaligned: $event');
      peer.settled = command;
      final current = peer.room;
      check(
        current['session'] == session &&
            current['target'] == target &&
            current['status'] == 'syncing',
        'Obsolete alignment: $event',
      );
      await peer.send('watch', {'op': 'ready', 'target': target}, current);
      check(
        peer.room['status'] == 'in_sync' &&
            peer.room['session'] == session &&
            peer.room['target'] == target,
        'Not in sync: ${peer.room}',
      );
      return reading;
    } else {
      throw StateError('Not syncing: $view');
    }
  }

  Future<void> alignBoth(int revision, bool playing) async {
    comparePlayers(
      await Future.wait([
        align(host, revision, playing),
        align(guest, revision, playing, late: !recording && revision == 2),
      ]),
    );
    if (!playing) stdout.writeln('watch_check: full frames and PTS match');
  }

  Future<List<Object?>> positions(int revision, int position) async {
    final readings = await Future.wait(
      peers.map(
        (p) => events.firstWhere(
          (e) =>
              e['player'] == p.id &&
              e['revision'] == revision &&
              e['event'] == 'position' &&
              e['playing'] == true &&
              e['position_ms'] >= position,
        ),
      ),
    );
    comparePlayers([for (final e in readings) sample(e, true, 1000)]);
    return readings;
  }

  int? frozenCopyUs;
  final lag = Platform.environment['LALIA_CHECK_LAG_HOST'] == '1';
  Future<List<Display>> progress(
    int revision,
    int position, {
    List<Display>? previous,
    List<Object?>? lagStart,
  }) async {
    final readings = await positions(revision, position);
    if (lagStart != null) {
      displayedFrame(readings.last, previous: displayedFrame(lagStart.last));
      final before = measureDisplay(lagStart.first);
      final after = measureDisplay(readings.first);
      checkLag(before, after);
      stdout.writeln(
        'watch_check: advancing late host $before -> $after; PTS ${after.pts}',
      );
      await stdout.flush();
    }
    if (frozenCopyUs != null) {
      final frame = measureDisplay(readings.first);
      check(
        frame.pts == 0 && frame.atUs - frame.ageUs == frozenCopyUs,
        'Host did not retain the paused frame: ${readings.first}',
      );
    }
    final displayed = [
      for (final (i, event) in readings.indexed)
        displayedFrame(event, previous: previous?[i]),
    ];
    compareDisplays(displayed);
    stdout.writeln('watch_check: displayed $displayed');
    return displayed;
  }

  await alignBoth(1, false);
  if (lag || Platform.environment['LALIA_CHECK_FREEZE_HOST'] == '1') {
    await painted();
    final preroll = await player.invokeMethod<Object?>(lag ? 'lag' : 'freeze', {
      'player': host.id,
    });
    if (preroll case {'displayed_ns': 0, 'copied_at_us': int us} when us > 0) {
      if (!lag) {
        frozenCopyUs = us;
        stdout.writeln('watch_check: froze host preroll');
      }
    } else {
      throw StateError('Missing host preroll: $preroll');
    }
  }
  await host.send('watch', {'op': 'play'}, host.room);
  await guest.until((_) => guest.room['playing'] == true);
  await alignBoth(2, true);
  stdout.writeln('watch_check: both in_sync');
  if (frozenCopyUs != null) await stdout.flush();
  if (lag) {
    // The fixture switches from 160 ms to 280 ms at one second.
    // Require the smaller delay to pass the ordinary paired checks first.
    final control = (await progress(2, 600)).first;
    check(
      control.copyOffsetNs <= -150000000,
      'Missing sub-threshold host delay: $control',
    );
    stdout.writeln('watch_check: host delay control passed');
    await progress(2, 1500, lagStart: await positions(2, 1200));
    throw StateError('Late host passed playback checks');
  }
  await progress(2, 500);
  await host.send('watch', {'op': 'pause'}, host.room);
  await guest.until((_) => guest.room['playing'] == false);
  final paused = host.room['position_ms'];
  check(
    paused is int &&
        paused > 0 &&
        paused < duration &&
        guest.room['position_ms'] == paused,
    'Bad group pause: ${guest.room}',
  );
  await alignBoth(3, false);
  Future<void> seek(int revision, int position) async {
    await host.send('watch', {
      'op': 'seek',
      'position_ms': position,
    }, host.room);
    await guest.until((_) => guest.room['position_ms'] == position);
    await alignBoth(revision, false);
  }

  Future<void> capture(String state) async {
    await painted();
    final checked = File(path).parent
        .watch(events: FileSystemEvent.create)
        .firstWhere((event) => event.path == '$path.$state');
    stdout.writeln('watch_check: $state');
    await checked;
  }

  // Skip a recording's potentially black introduction and closing credits.
  if (recording) await seek(4, duration ~/ 2);
  await capture('paused');
  var endedYet = false;
  final ended = Future.wait(
    peers.map((p) async {
      final end = await events.firstWhere(
        (e) =>
            e['player'] == p.id &&
            e['revision'] == finalRevision &&
            e['event'] == 'ended',
      );
      endedYet = true;
      return end;
    }),
  );
  Future<void> play(int revision) async {
    await host.send('watch', {'op': 'play'}, host.room);
    await guest.until((_) => guest.room['playing'] == true);
    await alignBoth(revision, true);
  }

  final moving = recording ? 5 : finalRevision;
  final start = host.settled!.positionMs;
  await play(moving);
  final first = await progress(moving, start + 500);
  if (!recording) await capture('resumed');
  check(!endedYet, 'Playback ended before the first moving picture');
  await progress(moving, start + 1000, previous: first);
  if (!recording) await capture('advancing');
  check(!endedYet, 'Playback ended before the last moving picture');
  if (recording) {
    await host.send('watch', {'op': 'pause'}, host.room);
    await guest.until((_) => guest.room['playing'] == false);
    await alignBoth(6, false);
    await seek(7, duration - 3000);
    await play(finalRevision);
  }
  for (final event in await ended) {
    check(
      event['position_ms'] == duration && event['playing'] == false,
      'Unexpected end: $event',
    );
  }
  stdout.writeln('watch_check: both reached the end');
  await host.send('watch', {'op': 'leave'}, host.room);
  await guest.until((_) => guest.room['status'] == 'ended');
}

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  runApp(const SizedBox.shrink());
  try {
    final executable =
        '${File(Platform.resolvedExecutable).parent.path}/lalia-peer';
    final path = Platform.environment['LALIA_PLAYER_FIXTURE']!;
    final root = await Directory.systemTemp.createTemp('lalia-watch');
    final peers = <Peer>[];
    try {
      final (:dirs, :ids) = await pairedProfiles(executable, root);
      for (final dir in dirs) {
        peers.add(
          Peer(await Process.start(executable, [dir]), peers.length + 1, dir),
        );
      }
      final failed = Completer<void>();
      void fail(Object error) {
        if (!failed.isCompleted) failed.completeError(error);
      }

      FlutterError.onError = (details) => fail(details.exception);
      final subscription = events.listen(
        (e) {
          if (e['event'] == 'error' ||
              e['event'] == 'ended' && e['revision'] != finalRevision) {
            fail(e);
          }
        },
        onError: fail,
        onDone: () => fail('Event stream ended'),
      );
      try {
        await Future.any([
          for (final peer in peers) peer.monitor(),
          exercise(peers.first, peers.last, ids.first, path),
          failed.future,
        ]);
      } finally {
        runApp(const SizedBox.shrink());
        await WidgetsBinding.instance.endOfFrame;
        try {
          await Future.wait(
            peers.map(
              (p) => player.invokeMethod<void>('close', {'player': p.id}),
            ),
          );
        } finally {
          await subscription.cancel();
        }
      }
    } finally {
      try {
        await Future.wait(peers.map((p) => p.close()));
      } finally {
        await root.delete(recursive: true);
      }
    }
  } catch (error, stack) {
    stderr.writeln('watch_check: FAIL: $error\n$stack');
    exit(1);
  }
  stdout.writeln('watch_check: PASS');
  exit(0);
}
