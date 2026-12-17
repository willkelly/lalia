// Build with -t tool/host_check.dart. Only the host has a player.
import 'dart:async';
import 'dart:io';
import 'dart:ui' show PlatformDispatcher;

import 'package:flutter/widgets.dart';
import 'package:lalia/core/player_device.dart';
import 'package:lalia/core/process_core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/player.dart';
import 'package:lalia/ui/player_channel.dart';
import 'package:lalia/ui/store.dart';
import 'package:lalia/ui/watch.dart';

import '../test/support/paired_profiles.dart';
import '../test/support/until.dart';

void check(bool ok, String reason) {
  if (!ok) throw StateError(reason);
}

// Observe the actual channel boundary. Capture each report *before* Store
// hears it: ready can be sent synchronously from that very callback.
class HostPlayer extends ChannelPlayerDevice {
  HostPlayer(this.profile, this.fixture);
  final String profile, fixture;
  int? id, revision;
  PlayerEvent? last;
  Future<void>? closed;

  @override
  Stream<PlayerEvent> get events => super.events.map((event) => last = event);

  @override
  Future<PlayerSurface> open(
    int player,
    String path,
    int revision, {
    String? stamp,
  }) async {
    check(id == null, 'Reopened the preview instead of taking it over');
    id = player;
    check(
      path.startsWith('$profile/') && stamp != null && stamp.isNotEmpty,
      'Expected a stamped private copy',
    );
    // Same bytes, different inode. Also catches dropping the stamp in
    // ChannelPlayerDevice: native accepts an unstamped open for old cores.
    try {
      await super.open(player + 1, fixture, revision, stamp: stamp);
      throw StateError('Native accepted the private stamp on the original');
    } on PlayerFailure catch (e) {
      check(e.kind == 'unreadable', 'Unexpected stamp refusal: $e');
    }
    return super.open(player, path, revision, stamp: stamp);
  }

  @override
  Future<void> target(int player, PlayerTarget target) {
    revision = target.revision;
    return super.target(player, target);
  }

  @override
  Future<void> close(int player) {
    check(player == id && closed == null, 'Unexpected close: $player');
    return closed = super.close(player);
  }
}

void press(Store store, String action) {
  check(
    store.watching(ActionPressed(action, nowMs: store.now())),
    '$action not offered',
  );
}

Future<void> exercise(
  Store host,
  Store guest,
  HostPlayer device,
  String sender,
) async {
  final started = host.now();
  for (final store in [host, guest]) {
    store.addListener(() {
      check(store.state.coreStopped == null, 'Peer stopped');
      check(store.state.lastError == null, 'Peer command failed');
      check(store.state.core.fileError == null, 'File command failed');
      check(store.watch.problem == null, 'Watch command failed');
      check(store.watch.room?.error == null, 'Room error');
      check(store.playerShown?.unsynced == null, 'Player out of sync');
      check(store.watch.room?.status != 'interrupted', 'Lost the room');
      check(
        store.hostShown?.failed != true,
        'Preview: ${store.hostShown?.note}',
      );
    });
  }
  (String?, String)? ready;
  host.addListener(() {
    final event = device.last;
    if (event is PlayerReport) {
      // Use the Store's production clock. A foreign time base would fall
      // back to receipt time, so reaching in_sync alone isn't proof.
      final now = host.now();
      check(
        event.atMs >= started && event.atMs <= now,
        'Native time ${event.atMs} outside Store clock $started..$now',
      );
    }
    if (host.playerShown case PlayerView(canRetry: true, waiting: false)) {
      throw StateError('Player missed target ${device.revision}');
    }
    if (host.watch.readied == ready) return;
    ready = host.watch.readied;
    final basis = host.watch.baseline!;
    final room = basis.room;
    check(
      room.status == 'syncing' &&
          ready == (room.session, room.target) &&
          event is PlayerAligned &&
          event.player == device.id &&
          event.revision == device.revision &&
          event.playing == room.playing &&
          event.rateMilli == room.rateMilli &&
          (event.positionMs - basis.at(event.atMs)!).abs() < 250,
      'Ready without current native alignment: $ready',
    );
    if (room.playing) {
      stdout.writeln('host_check: playing ready ${device.revision}');
    }
  });

  for (final store in [host, guest]) {
    await until(store, (_) => store.watch.available);
  }
  final file = (chat: '#dev', sender: sender, id: 'card');
  final offer = Command.file(
    op: 'offer',
    chat: file.chat,
    id: file.id,
    path: device.fixture,
  );
  host.dispatch(Inject(offer));
  await until(host, (s) => s.file(file) != null && !s.diskBusy);
  final card = host.state.file(file)!;
  host.hostFile(file);
  check(host.hostShown?.canConfirm == false, 'Expected unmeasured preview');
  await until(host, (_) => host.hostShown?.canConfirm == true);
  final preview = host.hostShown!;
  final duration = preview.durationMs!;
  check(
    preview.texture != null &&
        (duration - 4000).abs() < 100 &&
        preview.title == card.filename &&
        preview.chat == file.chat &&
        host.watch.room == null &&
        guest.watch.room == null &&
        !host.watch.busy &&
        device.revision == null,
    'Bad local preview',
  );
  stdout.writeln('host_check: measured $duration ms');
  host.confirmHost();

  Future<void> synced(bool playing) async {
    await until(
      host,
      (_) =>
          !host.watch.busy &&
          host.watch.room?.status == 'in_sync' &&
          host.watch.room?.playing == playing,
    );
    final room = host.watch.room!;
    check(
      ready == (room.session, room.target) &&
          host.playerShown?.inPlace == true &&
          host.playerShown?.texture == preview.texture,
      'Not in place',
    );
  }

  await synced(false);
  await until(guest, (_) => guest.watch.room != null);
  final invite = guest.watch.room!;
  check(
    invite.status == 'preview' &&
        invite.target == null &&
        invite.session == host.watch.room!.session &&
        invite.chat == file.chat &&
        invite.mediaId == 'blake3:${card.blob.id}' &&
        invite.title == preview.title &&
        invite.durationMs == duration,
    'Wrong invitation',
  );
  press(guest, 'join');
  await until(
    guest,
    (_) => !guest.watch.busy && guest.watch.room?.joined == true,
  );
  await until(host, (_) => host.watch.room?.members.length == 2);
  stdout.writeln('host_check: joined');

  Future<void> setPlaying(bool playing) async {
    final previous = ready;
    press(host, playing ? 'play' : 'pause');
    await synced(playing);
    await until(guest, (_) => guest.watch.room?.playing == playing);
    check(
      ready != previous && guest.watch.readied == null,
      'Only the measured host should ready the new target',
    );
  }

  await setPlaying(true);
  await until(host, (_) {
    final event = device.last;
    return event is PlayerPosition && event.playing && event.positionMs >= 500;
  });
  await setPlaying(false);
  final paused = host.watch.room!.positionMs!;
  check(
    paused > 0 && paused < duration && guest.watch.room!.positionMs == paused,
    'Bad shared pause at $paused ms',
  );
  stdout.writeln('host_check: paused at $paused ms');
  await setPlaying(true);
  await until(host, (_) => host.playerShown?.ended == true);
  final end = device.last;
  check(
    end is PlayerEnded && end.positionMs == duration && !end.playing,
    'Unexpected end',
  );
  press(host, 'leave');
  await until(guest, (_) => guest.watch.room?.status == 'ended');
  await until(host, (_) => !host.watch.busy && host.playerShown == null);
  await device.closed!;
}

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  runApp(const SizedBox.shrink());
  try {
    final executable =
        '${File(Platform.resolvedExecutable).parent.path}/lalia-peer';
    final fixture = Platform.environment['LALIA_PLAYER_FIXTURE']!;
    final root = await Directory.systemTemp.createTemp('lalia-host');
    final peers = <ProcessCore>[];
    final stores = <Store>[];
    try {
      final (:dirs, :ids) = await pairedProfiles(executable, root);
      final device = HostPlayer(dirs.first, fixture);
      final failed = Completer<void>();
      bool fail(Object error, StackTrace? stack) {
        if (!failed.isCompleted) failed.completeError(error, stack);
        return true;
      }

      PlatformDispatcher.instance.onError = fail;
      FlutterError.onError = (details) =>
          fail(details.exception, details.stack);
      for (final dir in dirs) {
        final peer = await ProcessCore.start(executable, stateFile: dir);
        peers.add(peer);
        stores.add(
          Store(
            peer,
            clientId: 'c${peers.length}',
            player: peers.length == 1 ? device : null,
            launch: (_) async => throw StateError('Unexpected external launch'),
          ),
        );
      }
      await Future.any([
        failed.future,
        exercise(stores.first, stores.last, device, ids.first),
      ]);
    } finally {
      for (final store in stores) {
        store.dispose();
      }
      try {
        final codes = await Future.wait(peers.map((p) => p.close()));
        check(codes.every((code) => code == 0), 'Peer exits: $codes');
      } finally {
        await root.delete(recursive: true);
      }
    }
  } catch (error, stack) {
    stderr.writeln('host_check: FAIL: $error\n$stack');
    exit(1);
  }
  stdout.writeln('host_check: PASS');
  exit(0);
}
