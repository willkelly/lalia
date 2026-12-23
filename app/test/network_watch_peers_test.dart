// Alice shares the file, Bob hosts the room. Alice and Carol have no link.
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/player_device.dart';
import 'package:lalia/core/process_core.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';
import 'package:lalia/ui/watch.dart';

import 'support/network_profiles.dart';
import 'support/player.dart';
import 'support/until.dart';

const _chat = '#general';

Future<(Store, FakePlayer, Future<void> Function())> _open(
  NetworkProfile profile, [
  String? channel,
]) async {
  final core = await ProcessCore.start(
    profile.executable,
    stateFile: profile.dir,
  );
  late final Store store;
  final player = FakePlayer(Pipeline(() => store.now()));
  store = Store(
    core,
    clientId: 'watch',
    player: player,
    launch: (_) async => fail('Watch must use the in-app player'),
  );
  var stopped = false;
  Future<void> stop() async {
    if (stopped) return;
    stopped = true;
    try {
      await store.close();
    } finally {
      expect(await core.close(), 0);
    }
  }

  addTearDown(stop);
  await until(store, (s) => s.baseline);
  await store.flushChannelPreferences();
  store.dispatch(const SelectChat(_chat));
  expect(store.state.core.watchChats, [_chat, ?channel]);
  return (store, player, stop);
}

Future<void> _press(Store store, String op, {String? member}) async {
  final sent = store.watching(
    ActionPressed(op, nowMs: store.now(), member: member),
    observed: store.watch.room,
  );
  expect(sent, isTrue, reason: '$op: ${store.watch.room?.controls}');
  // Local actions such as pause_for_me await a reply without making us busy.
  await until(store, (_) => store.watch.outstanding.isEmpty);
  expect(store.watch.problem?.code, isNull, reason: op);
}

void main() {
  _party('General');
  _party('Studio');
}

void _party(String name) {
  final peer = Platform.environment['LALIA_PEER'];
  test(
    '$name guests share control, pause privately and opt in again after host loss',
    () async {
      final root = await Directory.systemTemp.createTemp(
        'lalia-network-watch-',
      );
      addTearDown(() => root.delete(recursive: true));
      final (:alice, :bob, :carol) = await networkProfiles(
        root,
        peer!,
        displayName: 'Sam',
      );
      final (a, left, stopAlice) = await _open(alice);
      final (b, host, stopBob) = await _open(bob);
      final (c, right, _) = await _open(carol);
      final aid = a.state.core.localEndpoint!;
      final bid = b.state.core.localEndpoint!;
      final cid = c.state.core.localEndpoint!;
      final guests = [(a, left), (c, right)];
      final players = [(b, host), ...guests];
      for (final (store, _) in players) {
        await until(store, (_) => store.watch.available);
        expect(store.watch.canHostIn(_chat), isTrue);
        expect(store.watch.canHostIn('#safe-mode'), isFalse);
      }
      expect(a.state.core.routes.keys, [bid]);
      expect(c.state.core.routes.keys, [bid]);

      if (name != 'General') {
        a.dispatch(const OpenNewChannel());
        a.dispatch(ChannelNameChanged(name));
        a.dispatch(const CreateChannel());
        await until(a, (s) => s.creation.sent == null);
        expect(a.state.activeChat, startsWith('#native-'));
      }
      final chat = a.state.activeChat!;
      final channel = chat == _chat ? null : chat;
      final bytes = List.generate(256, (i) => i);
      final source = await File('${root.path}/film.mkv').writeAsBytes(bytes);
      a.dispatch(AttachFile(chat));
      a.dispatch(OfferPath(source.path));
      a.dispatch(const ConfirmOffer());
      await until(a, (s) => !s.diskBusy);
      expect(a.state.lastError, isNull);
      await source.delete();
      final event = a.state.rowsOf(chat).single.eventId!;
      final key = (chat: chat, sender: aid, id: event);
      final media = 'general:$event:${a.state.file(key)!.blob.id}';

      Future<void> download(Store store) async {
        final card = store.state.file(key)!;
        expect(card.download, 'offered');
        expect(card.bytes, 0);
        expect(card.controls, contains('download'));
        expect(card.controls, isNot(contains('open')));
        store.dispatch(FileAct(key, 'download'));
        expect(store.state.filing, isNotEmpty);
        await until(store, (s) => s.filing.isEmpty);
        expect(store.state.lastError, isNull);
        await until(
          store,
          (s) => const {
            'cached',
            'failed',
            'closed',
          }.contains(s.file(key)?.download),
        );
        final cached = store.state.file(key)!;
        expect(cached.download, 'cached', reason: cached.failure);
        expect(cached.controls, contains('open'));
      }

      // Only the decoder is fake. Never print a stream capability, even
      // in a failing assertion. Older peers supply a private local copy.
      Future<void> openPlayer(
        Store store,
        FakePlayer player,
        NetworkProfile profile,
      ) async {
        await until(store, (s) => !s.diskBusy);
        final (op, args) = player.pipe.calls.last;
        expect(op, 'open');
        final path = args.remove('path');
        if (path is! String) fail('Missing player path');
        if (store.state.core.watchStreaming) {
          expect(RegExp(r'^lalia-stream:[a-f0-9]{64}$').hasMatch(path), isTrue);
          expect(args['stamp'] == 'stream:${bytes.length}', isTrue);
        } else {
          expect(path.startsWith('${profile.dir}/'), isTrue);
          expect(await File(path).readAsBytes(), bytes);
          expect(args['stamp'], isNotEmpty);
        }
        expect(store.state.core.filePath == null, isTrue);
        expect(store.state.core.fileStamp == null, isTrue);
        player.finish();
        await until(
          store,
          (_) =>
              store.hostShown?.canConfirm == true ||
              store.playerShown?.texture != null,
        );
      }

      Future<void> startRoom(Store store, FakePlayer player) async {
        expect(store.canHostFile(store.state.file(key)!), isTrue);
        store.hostFile(key);
        await openPlayer(store, player, bob);
        expect(store.watch.room, isNull);
        expect(player.pipe.calls.last.$1, 'open');
        store.confirmHost();
        await until(store, (_) => !store.watch.busy);
        expect(store.watch.problem?.code, isNull);
      }

      for (final recipient in [b, c]) {
        await until(recipient, (s) => s.file(key) != null);
        expect(
          recipient.canHostFile(recipient.state.file(key)!),
          recipient.state.core.watchStreaming,
        );
      }
      // The fake decoder cannot read a stream to prove that the host
      // has a playable source. Bob also serves Carol after Alice exits.
      await download(b);
      await startRoom(b, host);
      final room = b.watch.room!;
      expect(room.chat, chat);
      expect(room.mediaId, media);
      expect(room.durationMs, host.pipe.durationMs);
      expect(room.playing, isFalse);
      await _press(b, 'play');
      for (final (store, player) in guests) {
        await until(store, (_) => store.watch.room?.playing == true);
        final preview = store.watch.room!;
        expect(preview.status, 'preview');
        expect(preview.chat, chat);
        expect(store.inviteFile, key);
        expect(preview.session, room.session);
        expect(preview.host, bid);
        expect(preview.mediaId, media);
        expect(preview.members.single.id, bid);
        expect(preview.controls, containsAll(['join', 'dismiss']));
        expect(store.watch.open, isFalse);
        expect(store.playerShown, isNull);
        expect(player.pipe.calls.isEmpty, isTrue);
        expect(store.state.filing, isEmpty);
      }
      expect(c.state.file(key)!.download, 'offered');
      await _press(c, 'dismiss');
      expect(c.watch.room?.status, 'dismissed');
      expect(c.inviteFile, key);
      await _press(c, 'reopen');
      expect(c.watch.room?.status, 'preview');
      expect(c.watch.room?.chat, chat);
      expect(c.watch.room?.session, room.session);
      expect(c.playerShown, isNull);

      await _press(b, 'pause');
      await until(a, (_) => !a.watch.room!.playing);
      await _press(a, 'join');
      await openPlayer(a, left, alice);
      await until(c, (_) => c.watch.room?.members.length == 2);
      // Alice must know Carol's membership before accepting her in the room.
      await until(a, (s) => s.core.networkNames.containsKey(cid));
      await _press(c, 'join');
      expect(c.watch.room!.status, 'syncing');
      if (c.state.core.watchStreaming) {
        expect(c.playerShown?.fetch, isNull);
      } else {
        expect(c.playerShown?.fetch, key);
        expect(c.state.filing, isEmpty);
        expect(right.pipe.calls, isEmpty);
        await download(c);
      }
      await openPlayer(c, right, carol);
      if (c.state.core.watchStreaming) {
        expect(c.state.file(key)!.download, 'offered');
      }

      for (final (store, player) in players) {
        await until(store, (_) => store.watch.room?.members.length == 3);
        final joined = store.watch.room!;
        expect(
          joined.members.map((m) => m.id),
          unorderedEquals([aid, bid, cid]),
        );
        expect(joined.status, 'syncing');
        expect(player.pipe.calls.last.$1, 'target');
        expect(player.pipe.calls.last.$2['playing'], isFalse);
        player.say(player.pipe.align());
        await until(store, (_) => store.watch.room?.status == 'in_sync');
        expect(store.playerShown!.inPlace, isTrue);
      }

      // Grant the second listed request, then let that guest hand the
      // remaining request across the room through Bob.
      await _press(a, 'request');
      await until(c, (_) => c.watch.room!.peerRequesting);
      await _press(c, 'request');
      await until(
        b,
        (_) => b.watch.room!.members.where((m) => m.requesting).length == 2,
      );
      final buttons = watchView(b.watch, nowMs: b.now()).buttons;
      final grants = buttons
          .where((button) => button.op == 'grant')
          .map((button) => button.member);
      expect(grants, unorderedEquals([aid, cid]));
      final byEndpoint = {aid: a, cid: c};
      var controller = b;
      for (final id in [grants.last, grants.first]) {
        await _press(controller, 'grant', member: id);
        expect(controller.watch.room!.controller, id);
        controller = byEndpoint[id]!;
        await until(controller, (_) => controller.watch.room!.canControl);
      }
      await _press(controller, 'play');
      for (final (store, player) in players) {
        await until(store, (_) => store.watch.room!.playing);
        expect(store.watch.room!.controller, grants.first);
        expect(store.watch.room!.canControl, store == controller);
        expect(store.watch.room!.members.any((m) => m.requesting), isFalse);
        expect(player.pipe.calls.last.$2['playing'], isTrue);
      }
      await _press(b, 'leave');
      for (final (store, player) in guests) {
        await until(store, (_) => store.watch.room?.status == 'ended');
        final ended = store.watch.room!;
        expect(ended.canContinue, isTrue);
        expect(player.pipe.count, 1);
        expect(player.pipe.calls.last.$2['playing'], isFalse);
        expect(player.pipe.calls.last.$2['position_ms'], ended.positionMs);
        player.say(player.pipe.align());
      }
      final point = a.watch.room!.positionMs;
      expect(point, c.watch.room!.positionMs);
      // Carol's clock is private. Alice can invite Bob independently.
      final firstLeft = left.pipe.player, firstRight = right.pipe.player;
      await _press(c, 'solo');
      expect(c.watch.room!.solo, isTrue);
      expect(c.watch.room!.chat, chat);
      expect(c.watch.room!.playing, isFalse);
      expect(right.pipe.calls.last.$2['position_ms'], point);
      right.say(right.pipe.align());
      await until(c, (_) => c.watch.room!.playing);
      expect(c.watch.room!.playFromMs, point);
      expect(right.pipe.player, firstRight);
      await _press(c, 'pause');
      await _press(a, 'rehost');
      final replacement = a.watch.room!;
      expect(replacement.chat, chat);
      expect(replacement.session, isNot(room.session));
      expect(replacement.host, aid);
      expect(replacement.members.single.id, aid);
      expect(replacement.positionMs, point);
      expect(replacement.playing, isFalse);
      expect(left.pipe.player, firstLeft);
      await until(b, (_) => b.watch.room?.session == replacement.session);
      expect(b.watch.room!.status, 'preview');
      expect(b.watch.room!.positionMs, point);
      expect(host.pipe.count, 0);
      await _press(c, 'leave');
      expect(right.pipe.count, 0);
      await _press(a, 'leave');
      await until(b, (_) => b.watch.room?.status == 'ended');
      expect(b.watch.room!.canContinue, isFalse);
      await _press(b, 'dismiss');
      expect(left.pipe.count, 0);

      // A second visit to the same file ends by losing the host, not by
      // "End for everyone". First lose just the unrelated guest.
      await startRoom(b, host);
      final session = b.watch.room!.session;
      expect(session, isNot(room.session));
      await until(a, (_) => a.watch.room?.session == session);
      await _press(a, 'join');
      await openPlayer(a, left, alice);
      await until(c, (_) => c.watch.room?.members.length == 2);
      await _press(c, 'join');
      await openPlayer(c, right, carol);
      await until(b, (_) => b.watch.room?.members.length == 3);
      await _press(b, 'play');
      for (final (store, player) in players) {
        await until(store, (_) => store.watch.room!.playing);
        player.say(player.pipe.align());
      }
      await _press(c, 'pause_for_me');
      final paused = c.watch.room!;
      expect(paused.status, 'paused_here');
      expect(right.pipe.calls.last.$2['playing'], isFalse);
      right.say(right.pipe.align());

      // This request follows the private pause on Carol's ordered link.
      // Neither check can pass just by seeing the earlier Play snapshot.
      await _press(c, 'request');
      for (final (store, player) in [(a, left), (b, host)]) {
        await until(store, (_) => store.watch.room!.peerRequesting);
        expect(store.watch.room!.playing, isTrue);
        expect(player.pipe.calls.last.$2['playing'], isTrue);
        expect(
          player.pipe.position(),
          isA<PlayerPosition>().having((p) => p.playing, 'playing', isTrue),
        );
      }

      await stopAlice();
      for (final store in [b, c]) {
        await until(store, (_) => store.watch.room?.members.length == 2);
        final active = store.watch.room!;
        expect(active.session, session);
        expect(active.members.map((m) => m.id), unorderedEquals([bid, cid]));
        expect(active.controller, bid);
        expect(active.playing, isTrue);
      }
      expect(c.watch.room!.status, 'paused_here');
      expect(c.watch.room!.positionMs, paused.positionMs);
      await _press(c, 'rejoin');
      expect(c.watch.room!.status, 'syncing');
      expect(right.pipe.calls.last.$2['playing'], isTrue);
      right.say(right.pipe.align());
      await until(c, (_) => c.watch.room?.status == 'in_sync');

      // Restore Alice's visit and give Carol playback control. Neither
      // guest should be able to take over when Bob exits without Leave.
      final (returned, newLeft, _) = await _open(alice, channel);
      await until(returned, (_) => returned.watch.room?.status == 'preview');
      expect(returned.watch.room!.session, session);
      await _press(returned, 'join');
      await openPlayer(returned, newLeft, alice);
      await until(b, (_) => b.watch.room?.members.length == 3);
      await _press(b, 'grant', member: cid);
      final live = [(returned, newLeft, alice), (c, right, carol)];
      for (final (store, player, _) in live) {
        await until(store, (_) => store.watch.room?.controller == cid);
        expect(store.watch.room!.canControl, store == c);
        expect(player.pipe.count, 1);
      }
      // The guest who controls the party can still stop just their player.
      await _press(c, 'pause_for_me');
      expect(c.watch.room!.status, 'paused_here');
      expect(right.pipe.calls.last.$2['playing'], isFalse);
      expect(c.watch.room!.controls, containsAll(['pause', 'rejoin']));
      expect(c.watch.room!.playing, isTrue);
      await _press(c, 'rejoin');
      expect(right.pipe.calls.last.$2['playing'], isTrue);
      right.say(right.pipe.align());
      await until(c, (_) => c.watch.room?.status == 'in_sync');
      expect(c.watch.room!.canControl, isTrue);
      await stopBob();
      for (final (store, player, _) in live) {
        await until(store, (_) => store.watch.room?.status == 'interrupted');
        final interrupted = store.watch.room!;
        expect(interrupted.session, session);
        expect(interrupted.reason, 'disconnected');
        expect(interrupted.host, bid);
        expect(interrupted.controller, isNull);
        expect(interrupted.canControl, isFalse);
        expect(interrupted.playing, isFalse);
        expect(interrupted.members, isEmpty);
        expect(player.pipe.count, 0);
      }

      // A full link alone cannot resume the old room or its playback grant.
      final (restarted, newHost, _) = await _open(bob, channel);
      for (final (store, player, _) in live) {
        await until(store, (_) => store.watch.available);
        expect(store.watch.room!.status, 'interrupted');
        expect(store.watch.room!.session, session);
        expect(store.watch.room!.canControl, isFalse);
        expect(player.pipe.count, 0);
        for (final op in [
          'resume',
          'rejoin',
          'reclaim',
          'play',
          'join',
          'solo',
          'rehost',
        ]) {
          expect(
            store.watching(ActionPressed(op, nowMs: store.now())),
            isFalse,
          );
        }
      }
      await until(restarted, (_) => restarted.watch.available);
      expect(restarted.watch.room, isNull);
      await startRoom(restarted, newHost);
      final fresh = restarted.watch.room!.session;
      expect(fresh, isNot(session));
      await _press(restarted, 'play');
      for (final (store, player, _) in live) {
        await until(store, (_) => store.watch.room?.playing == true);
        final preview = store.watch.room!;
        expect(preview.session, fresh);
        expect(preview.chat, chat);
        expect(preview.status, 'preview');
        expect(preview.members.single.id, bid);
        expect(preview.controller, bid);
        expect(store.playerShown, isNull);
        expect(store.state.filing, isEmpty);
        expect(player.pipe.count, 0);
      }
      for (final (i, (store, player, profile)) in live.indexed) {
        await until(store, (_) => store.watch.room?.members.length == i + 1);
        expect(store.watch.room!.status, 'preview');
        expect(player.pipe.count, 0);
        await _press(store, 'join');
        await openPlayer(store, player, profile);
        expect(store.watch.room!.canControl, isFalse);
        expect(player.pipe.calls.last.$2['playing'], isTrue);
      }
      await until(restarted, (_) => restarted.watch.room?.members.length == 3);
      expect(restarted.watch.room!.controller, bid);
    },
    timeout: const Timeout(Duration(minutes: 3)),
    skip: peer == null ? 'LALIA_PEER is not set' : null,
  );
}
