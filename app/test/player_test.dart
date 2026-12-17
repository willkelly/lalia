// The room's player (`lib/ui/player.dart`): the pure machine against a
// pipeline that does what a real one does, and the store that carries
// out what the machine asks.

import 'dart:convert';
import 'dart:math';

import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/player_device.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/model.dart' show FileKey, Inject;
import 'package:lalia/ui/player.dart';
import 'package:lalia/ui/store.dart';
import 'package:lalia/ui/watch.dart';

import 'support/hegel.dart';
import 'support/player.dart';

const FileKey film = (chat: '#general', sender: 'mira', id: 'f1');

/// A stamp as a core might give one: nothing about it may be assumed.
const String oddStamp = 'SECRET ü\n"\\{}\u0000 9';

/// The watcher's clock, from the snapshot and its receipt time alone.
class Sample {
  Sample(this.room, this.atMs);
  final WatchRoom room;
  final int atMs;

  int get rate => room.rateMilli.clamp(250, 4000);
  bool get here => room.status == 'paused_here';

  int groupAt(int now) {
    final elapsed = room.playing ? max(0, now - atMs) : 0;
    return min(
      room.durationMs!,
      room.groupPositionMs! + elapsed * rate ~/ 1000,
    );
  }

  int at(int now) =>
      here ? min(room.positionMs!, room.durationMs!) : groupAt(now);

  bool moving(int now) =>
      !here && room.playing && groupAt(now) < room.durationMs!;
}

/// The machine with a pipeline behind it, and beside it a record of
/// what a watcher from outside knows: what the room last said, what
/// was sent, and what the player said.  [feed] gives the machine one
/// input, carries out what it asks, and checks all of it against that
/// record.
class Rig {
  /// [skewMs] is how far the player's clock is from this device's:
  /// anything but nothing, and they are two clocks.
  Rig({int fileMs = 60000, int lagMs = 0, this.skewMs = 0}) {
    pipe = Pipeline(() => now + skewMs, durationMs: fileMs, lagMs: lagMs);
  }

  final int skewMs;
  static const int since = 1000;

  PlayerUi state = PlayerUi();
  int now = since;
  late final Pipeline pipe;

  PlayerSurface get surface => PlayerSurface(
    texture: 7,
    durationMs: pipe.durationMs,
    width: 1920,
    height: 1080,
  );

  // What the room last said.
  Map<String, Object?>? shown;
  bool simulated = false;
  Media? media;
  (String, String, String)? wanted;
  Sample? basis;
  (String, String)? request;
  int requestStep = -1;
  final Set<(String, String)> readied = {};

  // What was sent to the device.
  int lastAsked = 0;
  int lastRevision = 0;
  final Set<int> open = {};
  final Set<int> closed = {};
  int? opening;
  int? live;

  /// The player a file to host is looked at with, and what was hosted.
  int? hostId;
  final List<HostRoom> hosted = [];
  bool stamped = false;
  PlayerTarget? newest;
  Sample? newestBasis;
  int newestStep = -1;

  // What the player said of the newest target.
  bool aligned = false;
  bool misplaced = false;

  /// Whether there has been reason to doubt that the newest target
  /// will be reached, and whether the player was opened unasked and has
  /// not been in place since: what "Try again" goes by.
  bool doubted = false;
  bool recovered = false;
  bool anchored = false;
  int anchorAt = 0;
  int anchorNow = 0;
  bool stalled = false;
  bool ended = false;
  int lead = 0;

  /// How often a file was opened again without the person asking, since
  /// they last asked or the room changed what it watches.
  int unasked = 0;

  int step = 0;
  final List<PlayerEvent> queue = [];
  final List<PlayerEvent> history = [];
  final List<PlayerEffect> sent = [];

  /// The asking of the core that an answer is now waited for.
  int get asked => state.locating?.request ?? 0;

  Iterable<SetTarget> get targets => sent.whereType<SetTarget>();
  Iterable<ReportReady> get readies => sent.whereType<ReportReady>();

  /// Whether the file is not as long as the room says its media is.
  bool get mismatched => switch (basis?.room.durationMs) {
    final ms? => (pipe.durationMs - ms).abs() >= 250,
    null => false,
  };

  /// Neither the seek lead nor the play origin changes where the group
  /// actually is when the player reports alignment or drift.
  Desired desired(int at) {
    final sample = basis!;
    return (
      positionMs: min(pipe.durationMs, sample.at(at)),
      rateMilli: sample.rate,
      playing: sample.moving(at),
    );
  }

  /// Only a paused target we saw land and have not seen stall or end
  /// can be started directly. Judge the hint as sent, before adding lead.
  Desired get command {
    final sample = basis!, last = newest;
    final room = sample.room;
    final origin = room.json['play_from_ms'];
    if (aligned &&
        !misplaced &&
        !stalled &&
        !ended &&
        last != null &&
        !last.playing &&
        sample.moving(now) &&
        last.rateMilli == room.rateMilli &&
        last.positionMs < pipe.durationMs &&
        origin is int &&
        origin >= 0 &&
        origin <= room.groupPositionMs! &&
        origin == last.positionMs &&
        sample.groupAt(now) - origin < 125) {
      return (positionMs: origin, rateMilli: sample.rate, playing: true);
    }
    return desired(now + lead);
  }

  void room(
    Map<String, Object?>? json, {
    bool simulated = false,
    bool hosting = false,
    Media? media,
  }) {
    shown = json;
    feed(
      RoomShown(
        room: json == null ? null : WatchRoom.fromJson(json),
        simulated: simulated,
        hosting: hosting,
        media: media ?? const MediaHere(film),
        atMs: now,
      ),
    );
  }

  /// The file is found and its player opens, for a room or a preview.
  void load({String? stamp}) {
    feed(MediaLocated(film, secretPath, request: asked, stamp: stamp));
    pipe.finish();
    feed(DeviceOpened((opening ?? hostId)!, surface, nowMs: now));
  }

  /// Dismiss any local preview and leave any room. Nothing the device
  /// said on the way out can bring a player back.
  void drain() {
    feed(const HostCancelled());
    room(null);
    queue.forEach(say);
    expect(state.locating, isNull);
    expect(open, isEmpty);
    expect(pipe.count, 0);
  }

  void say(PlayerEvent? event) {
    if (event != null) {
      feed(DeviceSaid(event, nowMs: now, sinceMs: since));
    }
  }

  /// The seek lands and the player says so, and where it is, as the
  /// runner does at once.
  void land() {
    say(pipe.align());
    say(pipe.position());
  }

  List<PlayerEffect> feed(PlayerInput input) {
    step += 1;
    final why = 'step $step, ${input.runtimeType}';
    final before = jsonEncode(state.toJson());
    final liveBefore = live, openingBefore = opening;
    final newestBefore = newest, newestStepBefore = newestStep;
    final basisBefore = newestBasis;
    final wasAligned = aligned, wasStalled = stalled;
    final wasMisplaced = misplaced, wasStamped = stamped;
    final requestBefore = request, failureBefore = state.failure;
    final hostedBefore = hosted.length;
    final roomBefore = basis?.room;
    final waitedBefore = state.locating?.request;
    final hostBefore = hostId, confirmed = state.confirmed;
    final offerBefore = state.host, measured = state.surface != null;

    // What the input tells a watcher, before the machine answers.
    if (input is RoomShown) {
      final room = input.room;
      simulated = input.simulated;
      media = input.media;
      final session = room?.session;
      final key = room != null && session != null && !simulated && room.joined
          ? (session, room.chat ?? '', room.mediaId ?? '')
          : null;
      if (key != wanted) {
        wanted = key;
        basis = null;
        request = null;
        lead = 0;
        unasked = 0;
        recovered = false;
      }
      if (key == null || room == null) {
        basis = null;
      } else {
        // The same sample keeps the moment it first came at.
        final old = basis;
        final repeated =
            old != null &&
            old.room.asOfMs == room.asOfMs &&
            old.room.target == room.target &&
            old.room.positionMs == room.positionMs &&
            old.room.groupPositionMs == room.groupPositionMs &&
            old.room.durationMs == room.durationMs &&
            old.room.playing == room.playing &&
            old.room.rateMilli == room.rateMilli &&
            old.here == (room.status == 'paused_here');
        basis = Sample(room, repeated ? old.atMs : now);
        final token = room.target;
        final asked = token != null && room.allows('ready')
            ? (key.$1, token)
            : null;
        if (asked != request) {
          request = asked;
          if (asked != null) requestStep = step;
        }
      }
    }
    if (input is RetryPressed ||
        input is ReloadPressed ||
        input is HostAsked && offerBefore == null && wanted == null) {
      unasked = 0;
    }
    final event = input is DeviceSaid ? input.event : null;
    final heard =
        event != null &&
        event.player == liveBefore &&
        (event is PlayerBroke ||
            newestBefore != null && event.revision == newestBefore.revision);
    // Whether the player is where it was told to be, by its `aligned`.
    var there = false;
    if (heard && event is PlayerAligned && !wasAligned) {
      // It does what it was told (at the very end of its file it
      // stands, whatever it was told), where the room has the playhead
      // at the moment it speaks of; and its file is the room's media.
      final want = desired(skewMs == 0 ? event.atMs : now);
      there =
          !mismatched &&
          (event.playing == newestBefore!.playing ||
              !event.playing && event.positionMs == pipe.durationMs) &&
          (event.positionMs - want.positionMs).abs() < 250;
      aligned = true;
      anchored = false;
      misplaced = !there && !mismatched;
      if (there) recovered = false;
    }
    // Anything else it says of the newest target before it reaches it.
    if (heard &&
        !wasAligned &&
        event is! PlayerAligned &&
        event is! PlayerBroke) {
      doubted = true;
    }
    if (heard && event is PlayerStalled) stalled = true;
    if (heard && event is PlayerResumed) stalled = false;
    if (heard && event is PlayerEnded) ended = true;
    // Whether this is a word on where the player is that counts, and
    // whether by it the player has drifted.
    final placed =
        heard &&
        wasAligned &&
        (event is PlayerPosition && !wasStalled || event is PlayerResumed);
    var drifted = false;
    if (placed && event is PlayerReport) {
      if (!anchored) {
        // The first after `aligned` marks the moment, and no more.
        anchored = true;
        anchorAt = event.atMs;
        anchorNow = now;
      } else {
        // On two clocks, only what the player's own says has passed
        // since the mark is used.
        final when = skewMs == 0
            ? event.atMs
            : anchorNow + (event.atMs - anchorAt);
        final want = desired(when);
        final behind = want.positionMs - event.positionMs;
        if (behind.abs() >= 250) {
          drifted = true;
          lead = (lead + behind * 1000 ~/ want.rateMilli).clamp(0, 2000);
        }
      }
    }
    if (input is DeviceOpened && input.player == openingBefore) {
      live = input.player;
      opening = null;
    }
    if (input is DeviceRefused &&
        (input.player == openingBefore ||
            input.player == hostBefore && !measured)) {
      opening = null;
      if (input.player == hostBefore) hostId = null;
      open.remove(input.player);
      closed.add(input.player);
    }
    final lost =
        heard && event is PlayerBroke ||
        input is DeviceLost ||
        input is TargetRefused &&
            input.player == liveBefore &&
            input.revision == newestBefore?.revision ||
        input is DeviceRefused;

    final aim = basis == null ? null : command;
    final (next, effects) = playerStep(state, input);
    state = next;
    sent.addAll(effects);
    if (lost && effects.any((e) => e is LocateMedia)) {
      // A file is opened again unasked once, and never in a loop.
      unasked += 1;
      expect(unasked, 1, reason: why);
    }

    for (final effect in effects) {
      switch (effect) {
        case LocateMedia(:final file, :final request):
          // Asked only of a file that is here; nothing is ever fetched.
          // No asking is numbered as another was.
          // The file to host is asked for because the person asked, at
          // its card, which is there only when it is here.
          if (state.host != null) {
            expect(wanted, isNull, reason: why);
            expect(
              input is HostAsked ||
                  input is DeviceRefused &&
                      input.kind == 'unreadable' &&
                      wasStamped,
              isTrue,
              reason: why,
            );
          } else {
            expect(media, isA<MediaHere>(), reason: why);
          }
          expect(file, film, reason: why);
          expect(request, greaterThan(lastAsked), reason: why);
          lastAsked = request;
        case OpenPlayer(
          :final player,
          :final path,
          :final revision,
          :final stamp,
        ):
          // (v) never two players at once.
          expect(open, isEmpty, reason: why);
          expect(closed.contains(player), isFalse, reason: why);
          expect(revision, greaterThan(lastRevision), reason: why);
          // (vi) the path and the stamp are the ones the core just
          // gave, as they came, in answer to the newest asking and no
          // older one; and an empty stamp opens nothing.
          expect(input, isA<MediaLocated>(), reason: why);
          expect(path, secretPath, reason: why);
          final given = input is MediaLocated ? input.stamp : null;
          expect(stamp, given, reason: why);
          expect(stamp, isNot(''), reason: why);
          expect(
            input is MediaLocated ? input.request : null,
            lastAsked,
            reason: why,
          );
          expect(
            pipe.open(player, path, revision, stamp: stamp),
            isNull,
            reason: why,
          );
          lastRevision = revision;
          open.add(player);
          stamped = stamp != null;
          if (offerBefore != null) {
            hostId = player;
          } else {
            opening = player;
          }
        case SetTarget(:final player, :final target):
          if (player == hostId) {
            // Only our own joined room can take the preview over.
            expect(input, isA<RoomShown>(), reason: why);
            expect(confirmed, isTrue, reason: why);
            expect(wanted, isNotNull, reason: why);
            live = player;
            hostId = null;
          }
          expect(player, live, reason: why);
          // (ii) revisions grow, and the target is where the room has
          // the player at this moment.
          expect(target.revision, greaterThan(lastRevision), reason: why);
          final want = aim!;
          expect(target.positionMs, want.positionMs, reason: why);
          expect(target.rateMilli, want.rateMilli, reason: why);
          expect(target.playing, want.playing, reason: why);
          // Nothing the runner would refuse (never `busy`: no target
          // goes out before `open` is answered), unless the player
          // broke and its saying so has yet to arrive.
          final refused = pipe.target(player, target);
          expect(
            refused == null || refused == 'closed' && pipe.player != player,
            isTrue,
            reason: '$refused: $why',
          );
          lastRevision = target.revision;
          newest = target;
          newestBasis = basis;
          newestStep = step;
          aligned = false;
          misplaced = false;
          doubted = false;
          anchored = false;
          stalled = false;
          ended = false;
        case ClosePlayer(:final player):
          expect(open.remove(player), isTrue, reason: why);
          closed.add(player);
          pipe.close(player);
          if (live == player) live = null;
          if (opening == player) opening = null;
          if (hostId == player) hostId = null;
          newest = null;
          newestBasis = null;
          aligned = false;
          misplaced = false;
          doubted = false;
          recovered = false;
          anchored = false;
          stalled = false;
          ended = false;
        case HostRoom(:final offer, :final durationMs):
          // Only what the person was shown and said yes to: the file
          // they asked for, as long as the device measured it.
          expect(input, isA<HostConfirmed>(), reason: why);
          expect(offer, offerBefore, reason: why);
          expect(measured, isTrue, reason: why);
          expect(durationMs, pipe.durationMs, reason: why);
          expect(hostId, isNotNull, reason: why);
          hosted.add(effect);
        case ReportReady(:final session, :final target):
          // (i) only on the newest target's own `aligned`, for a target
          // given out since the core asked, and once.
          expect(
            heard && event is PlayerAligned && !wasAligned && there,
            isTrue,
            reason: why,
          );
          expect(
            newestStepBefore,
            greaterThanOrEqualTo(requestStep),
            reason: why,
          );
          expect((session, target), request, reason: why);
          expect(readied.add((session, target)), isTrue, reason: why);
      }
    }
    expect(open.length, lessThanOrEqualTo(1), reason: why);
    if (lost && state.host == null && effects.any((e) => e is LocateMedia)) {
      recovered = true;
    }
    // The room changed and left the unreached target standing.
    final room = input is RoomShown ? input.room : null;
    if (room != null &&
        roomBefore != null &&
        live != null &&
        live == liveBefore &&
        newest == newestBefore &&
        !wasAligned &&
        jsonEncode(room.json) != jsonEncode(roomBefore.json)) {
      doubted = true;
    }
    // "Try again" is offered under a failure whose file is here, and
    // over a player only where there is something to doubt; "Reload
    // this video" for as long as a player is open or opening.
    final shown = playerView(state);
    final failed = state.host == null ? state.failure : null;
    expect(
      shown?.canRetry ?? false,
      failed != null
          ? failed != PlayerFailure.absent && media is MediaHere
          : live != null &&
                !mismatched &&
                (misplaced || !aligned && (doubted || recovered)),
      reason: why,
    );
    // Only a player that said it is where the room has it lets this
    // device say of itself that it is in sync.
    expect(
      shown?.inPlace ?? false,
      live != null && aligned && !misplaced && !mismatched,
      reason: why,
    );
    if (live != null && mismatched) {
      expect(shown?.note, wrongLength, reason: why);
    }
    expect(
      shown?.canReload ?? false,
      failed == null && (live != null || opening != null),
      reason: why,
    );
    final aimed = effects.whereType<SetTarget>().length;
    final unchanged = effects.isEmpty && jsonEncode(state.toJson()) == before;
    bool only<T>(Iterable<PlayerEffect> some) => some.every((e) => e is T);

    switch (input) {
      case DeviceSaid(:final event) when event.player == hostBefore:
        // The file to host is only looked at: it is aimed nowhere, and
        // of what it says only that it broke matters.
        if (event is PlayerBroke) {
          expect(effects.single, isA<ClosePlayer>(), reason: why);
          expect(hostView(state)?.canConfirm ?? false, isFalse, reason: why);
        } else {
          expect(unchanged, isTrue, reason: why);
        }
      case HostAsked():
        if (offerBefore != null || wanted != null) {
          expect(unchanged, isTrue, reason: why);
        } else {
          expect(effects.single, isA<LocateMedia>(), reason: why);
          expect(live ?? opening, isNull, reason: why);
        }
      case HostCancelled():
        if (offerBefore == null) {
          expect(unchanged, isTrue, reason: why);
        } else {
          expect(state.locating, isNull, reason: why);
          expect(open, isEmpty, reason: why);
        }
        expect(state.host, isNull, reason: why);
        expect(hosted.length, hostedBefore, reason: why);
      case HostConfirmed():
        if (offerBefore == null || !measured || confirmed) {
          expect(unchanged, isTrue, reason: why);
        } else {
          expect(effects.single, isA<HostRoom>(), reason: why);
          expect(state.confirmed, isTrue, reason: why);
          expect(hostView(state), isNull, reason: why);
        }
      case DeviceSaid(:final event):
        if (!heard) {
          // (iv) what a closed player says, or what was said of an
          // older target, is nothing.
          expect(unchanged, isTrue, reason: why);
        } else if (event is PlayerBroke) {
          expect(effects.first, isA<ClosePlayer>(), reason: why);
          expect(only<LocateMedia>(effects.skip(1)), isTrue, reason: why);
          expect(playerView(state)?.texture, isNull, reason: why);
        } else if (event is PlayerAligned && !wasAligned) {
          // How late it came is not judged from this: no new target.
          // In place and asked, the core is told; else nothing.
          expect(aimed, 0, reason: why);
          if (there && request != null) {
            expect(readied.contains(request), isTrue, reason: why);
          }
          expect(only<ReportReady>(effects), isTrue, reason: why);
        } else if (placed) {
          // (iii) drift of 250 ms or more is corrected once, less not.
          expect(aimed, drifted ? 1 : 0, reason: why);
          expect(effects.length, aimed, reason: why);
        } else {
          expect(effects, isEmpty, reason: why);
        }
      case DeviceOpened(:final player):
        if (player == openingBefore) {
          expect(effects.single, isA<SetTarget>(), reason: why);
        } else if (player == hostBefore && !measured) {
          // Opened paused and left so.
          expect(effects, isEmpty, reason: why);
          expect(hostView(state)?.durationMs, pipe.durationMs, reason: why);
        } else {
          expect(unchanged, isTrue, reason: why);
        }
      case DeviceRefused(:final player, :final kind):
        if (player != openingBefore && (player != hostBefore || measured)) {
          expect(unchanged, isTrue, reason: why);
        } else if (kind != 'unreadable' || !wasStamped) {
          // Only a file that is not the one stamped is asked for
          // again, and never opened without its stamp.
          expect(effects, isEmpty, reason: why);
          expect(state.failure, kind, reason: why);
        }
        expect(only<LocateMedia>(effects), isTrue, reason: why);
      case RoomShown():
        if (confirmed && hostBefore != null) {
          if (wanted != null) {
            // The very same player must be used if the room matches,
            // otherwise released before asking for the room's file.
            final takeOver =
                room!.me != null &&
                room.host == room.me &&
                room.chat == offerBefore!.file.chat &&
                room.mediaId == offerBefore.mediaId &&
                room.durationMs == pipe.durationMs;
            if (takeOver) {
              expect(live, hostBefore, reason: why);
              expect(effects.single, isA<SetTarget>(), reason: why);
            } else {
              expect(effects, [
                isA<ClosePlayer>(),
                if (media is MediaHere) isA<LocateMedia>(),
              ], reason: why);
            }
          } else if (room?.status == 'preview' || !input.hosting) {
            // An invitation supersedes our preview even before the
            // host command is answered.
            expect(open, isEmpty, reason: why);
            expect(state.host, isNull, reason: why);
          } else {
            expect(open, {hostBefore}, reason: why);
            expect(effects, isEmpty, reason: why);
          }
        }
        if (wanted == null) {
          // No room to play in, a preview, the simulator: no player
          // but the one a file to host is looked at with.
          expect(open.difference({hostId}), isEmpty, reason: why);
          expect(effects.whereType<LocateMedia>(), isEmpty, reason: why);
          expect(playerView(state), isNull, reason: why);
        } else if (live != null) {
          final want = aim!, has = newest!;
          expect(has.playing, want.playing, reason: why);
          expect(has.rateMilli, want.rateMilli, reason: why);
          if (!want.playing) {
            expect(has.positionMs, want.positionMs, reason: why);
          }
          // Asked anew, the core gets an answer of its own; and a new
          // target of the room's is followed however little it moved.
          final asked = request != null && request != requestBefore;
          final sought =
              liveBefore == live &&
              basisBefore != null &&
              basisBefore.room.target != basis!.room.target;
          if (asked || sought) expect(newestStep, step, reason: why);
          if (newestStep != step) {
            expect(aimed, 0, reason: why);
          } else if (!asked &&
              !sought &&
              newestBefore != null &&
              liveBefore == live &&
              want.playing == newestBefore.playing &&
              want.rateMilli == newestBefore.rateMilli) {
            // Nothing else changed: the room moved the playhead, and
            // by 250 ms or more if it plays.
            expect(
              !want.playing ||
                  (basisBefore!.at(now) - basis!.at(now)).abs() >= 250,
              isTrue,
              reason: why,
            );
          }
        }
      case RetryPressed():
        if (failureBefore != null) {
          expect(only<LocateMedia>(effects), isTrue, reason: why);
        } else if (liveBefore != null && (!wasAligned || wasMisplaced)) {
          // Silence is not progress: closed and opened afresh.
          expect(effects.first, isA<ClosePlayer>(), reason: why);
          expect(only<LocateMedia>(effects.skip(1)), isTrue, reason: why);
        } else {
          expect(unchanged, isTrue, reason: why);
        }
      case ReloadPressed():
        if (liveBefore != null || openingBefore != null) {
          expect(effects.first, isA<ClosePlayer>(), reason: why);
          expect(only<LocateMedia>(effects.skip(1)), isTrue, reason: why);
        } else {
          expect(unchanged, isTrue, reason: why);
        }
      case MediaLocated(:final request, :final stamp):
        expect(aimed, 0, reason: why);
        if (request != waitedBefore) {
          // The answer to an asking given up, or answered already.
          expect(unchanged, isTrue, reason: why);
        } else if (stamp == '') {
          expect(effects, isEmpty, reason: why);
          expect(state.failure, 'stamp', reason: why);
        }
      case MediaRefused(:final request):
        expect(effects, isEmpty, reason: why);
        if (request != waitedBefore) expect(unchanged, isTrue, reason: why);
      case TargetRefused():
        // Only of the newest target does it matter.
        if (lost) {
          expect(effects.first, isA<ClosePlayer>(), reason: why);
          expect(only<LocateMedia>(effects.skip(1)), isTrue, reason: why);
        } else {
          expect(unchanged, isTrue, reason: why);
        }
      case DeviceLost():
        expect(aimed, 0, reason: why);
    }
    // Nothing is hosted but by the person's yes, and the file to host
    // is never aimed anywhere: it stands where it was opened.
    if (input is! HostConfirmed) {
      expect(hosted.length, hostedBefore, reason: why);
    }
    if (state.host != null) {
      expect(aimed, 0, reason: why);
      expect(effects.whereType<ReportReady>(), isEmpty, reason: why);
    }
    // After a close nothing more is said to that player.
    expect(
      pipe.player == null || open.contains(pipe.player),
      isTrue,
      reason: why,
    );
    // (vi) the path and the stamp are nowhere but in `open`.
    final view = playerView(state);
    for (final text in [
      jsonEncode(state.toJson()),
      view?.note ?? '',
      view?.unsynced ?? '',
      hostView(state)?.note ?? '',
    ]) {
      expect(text.contains('SECRET'), isFalse, reason: why);
    }
    for (final (method, arguments) in pipe.calls) {
      if (method != 'open') {
        expect(jsonEncode(arguments).contains('SECRET'), isFalse, reason: why);
      }
    }
    return effects;
  }
}

const HostOffer offer = (
  file: film,
  title: 'Film.webm',
  mediaId: 'blake3:abc123',
);

/// A room drawn at random, or the last one said again.
void drawRoom(TestCase tc, Rig rig, List<int> counters) {
  T pick<T>(List<T> xs) => tc.draw(sampled(xs));
  final status = pick(const [
    'none', 'preview', 'interrupted', 'again', 'syncing', 'syncing', //
    'in_sync', 'in_sync', 'in_sync', 'paused_here',
  ]);
  final media = pick(const <Media>[
    MediaHere(film), MediaHere(film), MediaHere(film), MediaHere(film), //
    MediaAway(film), MediaAbsent(),
  ]);
  final simulated = tc.draw(booleans(p: 0.05));
  final confirmed = rig.state.confirmed;
  final hosting = confirmed && (status == 'preview' || tc.draw(booleans()));
  final last = rig.shown;
  if (status == 'none') {
    return rig.room(null, simulated: simulated, hosting: hosting, media: media);
  }
  if (status == 'again' && last != null) {
    // The same sample of the playhead, in a snapshot about something
    // else.
    return rig.room(
      {...last, 'pending': tc.draw(booleans())},
      simulated: rig.simulated,
      hosting: hosting,
      media: rig.media,
    );
  }
  counters[0] += 1;
  final basis = rig.basis;
  final lastTarget = rig.newest;
  // Give Play a chance to find an actual pause, including one whose
  // alignment, stall, or end might still be in the delivery queue.
  if (basis != null &&
      lastTarget != null &&
      !lastTarget.playing &&
      tc.draw(booleans(p: 0.4))) {
    counters[1] += 1;
    final origin = lastTarget.positionMs;
    final delay = pick([1, 23, 124, 125, 126, 249, 250]);
    return rig.room({
      ...roomJson(
        session: basis.room.session!,
        token: 't${counters[1]}',
        durationMs: basis.room.durationMs!,
        asOfMs: counters[0],
        playing: true,
        rateMilli: lastTarget.rateMilli,
        groupMs: min(origin + delay, basis.room.durationMs!),
      ),
      'play_from_ms': origin,
    }, media: rig.media);
  }
  if (tc.draw(booleans(p: 0.4))) counters[1] += 1;
  final near = basis != null && tc.draw(booleans(p: 0.4));
  // Even a millisecond matters for taking over a measured preview.
  final duration = confirmed
      ? rig.pipe.durationMs + pick<int>(const [0, 0, -1, 1, 250])
      : basis?.room.durationMs ?? 60000;
  rig.room(
    {
      ...roomJson(
        durationMs: duration,
        status: status == 'again' ? 'in_sync' : status,
        session: tc.draw(booleans(p: 0.1)) ? 's2' : 's1',
        token: tc.draw(booleans(p: 0.9)) ? 't${counters[1]}' : null,
        playing: near ? basis.room.playing : tc.draw(booleans()),
        rateMilli: near ? basis.room.rateMilli : pick(const [500, 1000, 2000]),
        // Near where it was already, or anywhere.
        groupMs: near
            ? max(
                0,
                min(
                  duration,
                  basis.groupAt(rig.now) +
                      tc.draw(integers(min: -400, max: 400)),
                ),
              )
            : tc.draw(integers(min: 0, max: duration)),
        positionMs: status == 'paused_here'
            ? tc.draw(integers(min: 0, max: duration))
            : null,
        asOfMs: counters[0],
        ready: status == 'syncing' && tc.draw(booleans(p: 0.9)),
      ),
      if (tc.draw(booleans()))
        'play_from_ms': pick<Object?>([
          null,
          -1,
          0,
          lastTarget?.positionMs,
          duration + 1,
          1.5,
          'future',
        ]),
      if (status != 'preview' && tc.draw(booleans())) 'host': 'me',
    },
    simulated: simulated,
    hosting: hosting,
    media: media,
  );
}

void main() {
  property('a local preview is still until both the person and the room '
      'agree; late replies cannot host or align it', (tc) {
    final length = tc.draw(integers(min: 1, max: 5000000));
    final rig = Rig(fileMs: length);
    const ask = HostAsked(offer), yes = HostConfirmed();
    rig.feed(ask);
    rig.feed(yes);
    final first = rig.asked;
    rig.feed(const HostCancelled());
    rig.feed(ask);
    rig.feed(MediaLocated(film, secretPath, request: first, stamp: oddStamp));
    expect(rig.pipe.calls, isEmpty);

    void locate() => rig.feed(
      MediaLocated(film, secretPath, request: rig.asked, stamp: oddStamp),
    );
    locate();
    if (tc.draw(booleans())) {
      final old = rig.hostId!;
      rig.pipe.drop();
      rig.feed(DeviceRefused(old, 'unreadable'));
      expect(rig.asked, greaterThan(first + 1));
      locate();
      rig.feed(DeviceOpened(old, rig.surface, nowMs: rig.now));
    }
    final player = rig.hostId!;
    rig.feed(yes);
    expect(rig.hosted, isEmpty);
    rig.pipe.finish();
    rig.feed(DeviceOpened(player, rig.surface, nowMs: rig.now));
    rig.say(rig.pipe.position());
    expect(rig.targets, isEmpty);
    if (tc.draw(booleans())) {
      if (tc.draw(booleans())) {
        rig.feed(const HostCancelled());
      } else {
        rig.say(rig.pipe.fail());
      }
      rig.feed(yes);
      expect(rig.hosted, isEmpty);
      expect(rig.open, isEmpty);
      rig.drain();
      return;
    }
    rig.feed(yes);
    rig.feed(yes);
    expect(rig.hosted.single.durationMs, length);
    expect(rig.targets, isEmpty);
    final own = tc.draw(booleans());
    rig.room({
      ...roomJson(status: own ? 'syncing' : 'preview', durationMs: length),
      'host': own ? 'me' : 'mira',
    });
    expect(rig.readies, isEmpty);
    if (own) {
      expect(rig.targets.single.player, player);
      rig.land();
      expect(rig.readies.single.target, 't1');
    } else {
      expect(rig.targets, isEmpty);
      expect(rig.open, isEmpty);
    }
    rig.drain();
  });

  property('a preview can be handed off only once; neither its revision '
      'nor a previous visit can answer for the new target', (tc) {
    final rig = Rig();
    final position = tc.draw(integers(min: 1, max: 59999));
    final room = {...roomJson(groupMs: position), 'host': 'me'};

    // Even an alignment exactly where the room wants the player, or
    // a refusal that would ordinarily close it, is stale.
    void stale(PlayerEvent event) {
      rig.say(event);
      rig.feed(TargetRefused(event.player, event.revision, 'closed'));
      expect(rig.readies, isEmpty);
    }

    void confirm() {
      rig.feed(const HostAsked(offer));
      rig.load();
      rig.feed(const HostConfirmed());
    }

    confirm();
    final preview = PlayerAligned(
      rig.hostId!,
      rig.pipe.revision,
      positionMs: position,
      atMs: rig.now,
    );
    stale(preview);
    final cancelled = tc.draw(booleans());
    if (cancelled) rig.feed(const HostCancelled());
    rig.room(room, hosting: true);
    if (cancelled) {
      expect(rig.targets, isEmpty);
      rig.load();
    }
    final first = rig.targets.single;
    expect(first.player == preview.player, !cancelled);
    expect(first.target.revision, greaterThan(preview.revision));
    expect(first.target.positionMs, position);
    stale(preview);

    // Leave before the first alignment arrives. Even the identical
    // room and target need a fresh player, from another preview or
    // opened for the room itself.
    final late = rig.pipe.align()!;
    rig.room(null);
    expect(rig.open, isEmpty);
    final again = tc.draw(booleans());
    if (again) confirm();
    stale(late);
    rig.room(room);
    if (!again) {
      expect(rig.state.locating, isNotNull);
      rig.load();
    }
    expect(rig.live, isNot(first.player));
    expect(rig.targets, hasLength(2));
    stale(late);
    rig.land();
    expect(rig.readies.single.target, 't1');
    rig.drain();
  });

  property(
    'a settled pause resumes directly; late or legacy Play seeks with lead',
    (tc) {
      final origin = tc.draw(integers(min: 0, max: 30000));
      final rate = tc.draw(integers(min: 250, max: 4000));
      final elapsed = tc.draw(integers(min: 1, max: 800));
      final lag = tc.draw(integers(min: 250, max: 2000));
      // Every run exercises both sides of the resume window, even if the
      // arbitrary history below never delivers an alignment before Play.
      for (final (distance, hint) in [
        (124, true),
        (125, true),
        (124, false),
        (elapsed * rate ~/ 1000, true),
      ]) {
        final rig = Rig()
          ..room(roomJson(status: 'in_sync', playing: true, groupMs: 10000))
          ..load()
          ..land();
        // Measure real drift through a position report, then let that
        // correction land. A subsequent seek must still allow for it.
        rig.pipe.slip(-lag);
        rig.say(rig.pipe.position());
        expect(rig.newest!.positionMs, 10000 + lag);
        rig.now += lag;
        rig.land();
        rig.room(
          roomJson(
            status: 'in_sync',
            token: 'pause',
            groupMs: origin,
            rateMilli: rate,
          ),
        );
        rig.land();
        expect(rig.pipe.positionMs, origin);
        final play = roomJson(
          token: 'play',
          playing: true,
          groupMs: origin + distance,
          rateMilli: rate,
        );
        rig.room({...play, if (hint) 'play_from_ms': origin});
        final resume = hint && distance < 125;
        final position = resume
            ? origin
            : origin + distance + lag * rate ~/ 1000;
        expect(rig.newest!.positionMs, position);
        expect(rig.newest!.playing, isTrue);
        expect(rig.readies, isEmpty);
        if (!resume) rig.now += lag;
        rig.land();
        expect(rig.readies.single.target, 'play');
        // A later snapshot of the same sample from the other generation
        // of core neither repeats the command nor loses the alignment.
        final count = rig.targets.length;
        rig.room({...play, if (!hint) 'play_from_ms': origin});
        expect(rig.targets, hasLength(count));
        expect(rig.readies, hasLength(1));
        rig.drain();
      }
    },
  );

  property('whatever the room, the player and the clock do, the device is '
      'told the truth and the core only what the player said', (tc) {
    final rig = Rig(
      fileMs: tc.draw(sampled(const [60000, 60000, 60200, 45000])),
      lagMs: tc.draw(sampled(const [0, 0, 400])),
      // One clock, or two: the player's far ahead of ours or far behind.
      skewMs: tc.draw(sampled(const [0, 0, 10000000, -10000000])),
    );
    final counters = [0, 0];
    // Start with a player in a room, with a measured preview awaiting
    // the host reply, or with neither.
    final start = tc.draw(integers(min: 0, max: 9));
    if (start < 6) {
      counters[0] += 1;
      rig.room(
        roomJson(
          status: tc.draw(sampled(const ['syncing', 'in_sync'])),
          token: 't0',
          playing: tc.draw(booleans(p: 0.8)),
          groupMs: tc.draw(integers(min: 0, max: 40000)),
          asOfMs: counters[0],
        ),
      );
      rig.load(stamp: tc.draw(sampled(const [null, oddStamp])));
    } else if (start < 9) {
      rig.feed(const HostAsked(offer));
      rig.load(stamp: tc.draw(sampled(const [null, oddStamp])));
      rig.feed(const HostConfirmed());
      rig.room(null, hosting: true);
      drawRoom(tc, rig, counters);
    }
    final steps = tc.draw(integers(min: 30, max: 90));
    for (var i = 0; i < steps; i++) {
      // What the player has said is mostly heard before much else
      // happens.
      final pick = rig.queue.isNotEmpty && tc.draw(booleans(p: 0.4))
          ? 11
          : tc.draw(integers(min: 0, max: 14));
      switch (pick) {
        case 0 || 1 || 2:
          drawRoom(tc, rig, counters);
        case 3:
          rig.now += tc.draw(integers(min: 0, max: 1500));
        case 4:
          // Mostly the answer waited for; now and then one to an older
          // asking, of the same file.
          final waited = rig.state.locating?.request;
          final request = waited != null && tc.draw(booleans(p: 0.85))
              ? waited
              : tc.draw(integers(min: 0, max: rig.lastAsked));
          rig.feed(
            tc.draw(booleans(p: 0.9))
                ? MediaLocated(
                    film,
                    secretPath,
                    request: request,
                    stamp: tc.draw(sampled(const [null, null, '', oddStamp])),
                  )
                : MediaRefused(
                    film,
                    request: request,
                    kind: tc.draw(sampled(const ['file', 'stamp'])),
                  ),
          );
        case 5:
          final opening =
              rig.opening ?? (rig.state.surface == null ? rig.hostId : null);
          if (opening == null) break;
          if (tc.draw(booleans(p: 0.9))) {
            rig.pipe.finish();
            rig.feed(DeviceOpened(opening, rig.surface, nowMs: rig.now));
          } else {
            rig.pipe.drop();
            rig.feed(
              DeviceRefused(
                opening,
                tc.draw(sampled(const ['unreadable', 'unsupported', 'new'])),
              ),
            );
          }
        case 6 || 7:
          if (rig.pipe.align() case final PlayerAligned event?) {
            // It says where it is, which now and then is not where it
            // was told to be.
            final off = tc.draw(booleans(p: 0.2))
                ? tc.draw(integers(min: -600, max: 600))
                : 0;
            rig.queue.add(
              PlayerAligned(
                event.player,
                event.revision,
                positionMs: max(0, event.positionMs + off),
                atMs: event.atMs,
                rateMilli: event.rateMilli,
                // Nor, now and then, doing what it was told to do.
                playing: event.playing != tc.draw(booleans(p: 0.15)),
              ),
            );
            // The runner says where it is at once after, and at the
            // very end of the file it may or may not say `ended`.
            if (tc.draw(booleans())) rig.queue.add(rig.pipe.position()!);
            if (tc.draw(booleans(p: 0.3))) {
              if (rig.pipe.end() case final ended?) rig.queue.add(ended);
            }
          }
        case 8:
          if (rig.pipe.position() case final event?) rig.queue.add(event);
        case 9:
          rig.pipe.slip(tc.draw(integers(min: -600, max: 600)));
          if (rig.pipe.position() case final event?) rig.queue.add(event);
        case 10:
          final live = rig.live, newest = rig.newest;
          final event = switch (tc.draw(integers(min: 0, max: 11))) {
            < 4 => rig.pipe.stall(),
            < 8 => rig.pipe.resume(),
            8 => rig.pipe.end(),
            9 => rig.pipe.fail(),
            // It breaks, and says so of a target it has been moved from.
            10 => switch (rig.pipe.fail()) {
              PlayerBroke(:final player, :final revision, :final kind) =>
                PlayerBroke(player, revision - 1, kind),
              _ => null,
            },
            // Something a newer runner says.
            _ =>
              live != null && newest != null
                  ? PlayerOther(live, newest.revision)
                  : null,
          };
          if (event != null) rig.queue.add(event);
        case 11 || 12:
          // What the player said arrives, mostly in order.
          if (rig.queue.isEmpty) break;
          final at = tc.draw(booleans(p: 0.8))
              ? 0
              : tc.draw(integers(min: 0, max: rig.queue.length - 1));
          final event = rig.queue.removeAt(at);
          rig.history.add(event);
          rig.say(event);
        case 14:
          // The person asks to watch the file together, thinks better
          // of it, or says yes.
          rig.feed(
            tc.draw(
              sampled(const <PlayerInput>[
                HostAsked(offer),
                HostAsked(offer),
                HostCancelled(),
                HostConfirmed(),
                HostConfirmed(),
              ]),
            ),
          );
        case 13:
          // And arrives again, late.
          if (rig.history.isEmpty || tc.draw(booleans(p: 0.1))) {
            rig.feed(
              tc.draw(
                sampled(<PlayerInput>[
                  const DeviceLost('closed'),
                  const RetryPressed(),
                  const ReloadPressed(),
                  // A target it would not take: the newest, or one it
                  // has been moved from since.
                  TargetRefused(
                    rig.live ?? 1,
                    rig.lastRevision - tc.draw(integers(min: 0, max: 1)),
                    'closed',
                  ),
                ]),
              ),
            );
          } else {
            rig.say(tc.draw(sampled(rig.history)));
          }
      }
    }
    rig.drain();
  }, testCases: 300);

  group('the room is told', () {
    test('once the player has reached the target given since it asked', () {
      final rig = Rig()..room(roomJson());
      expect(rig.sent.single, isA<LocateMedia>());
      rig.load();
      expect(rig.readies, isEmpty);
      rig.say(rig.pipe.align());
      final told = rig.readies.single;
      expect((told.session, told.target), ('s1', 't1'));
      // Said again, it is not told again.
      rig.feed(
        DeviceSaid(
          PlayerAligned(1, rig.newest!.revision, positionMs: 0, atMs: rig.now),
          nowMs: rig.now,
          sinceMs: Rig.since,
        ),
      );
      expect(rig.readies.length, 1);
    });

    test('nothing by a player that reached a target the room has left', () {
      final rig = Rig()
        ..room(roomJson())
        ..load();
      final first = rig.pipe.align()!;
      // The group seeks before the player says so: a new request.
      rig.room(roomJson(token: 't2', groupMs: 30000, asOfMs: 1));
      rig.say(first);
      expect(rig.readies, isEmpty);
      rig.say(rig.pipe.align());
      expect(rig.readies.single.target, 't2');
    });

    test('once, though the player is moved again while it asks', () {
      final rig = Rig()
        ..room(roomJson(playing: true))
        ..load()
        ..land();
      expect(rig.readies.length, 1);
      // It drifts, is put right, and says it is in place once more.
      rig.now += 5000;
      rig.pipe.slip(300);
      rig.say(rig.pipe.position());
      expect(rig.sent.last, isA<SetTarget>());
      rig.land();
      expect(rig.aligned, isTrue);
      expect(rig.readies.length, 1);
    });

    test('only by a target given since it asked, though nothing moved', () {
      final rig = Rig()
        ..room(roomJson(status: 'in_sync', ready: false))
        ..load();
      final old = rig.pipe.align()!;
      rig.say(old);
      // The core asks, of the same target and a playhead where it was.
      rig.room(roomJson());
      expect(rig.sent.last, isA<SetTarget>());
      // What the player said before is no answer.
      rig.say(old);
      expect(rig.readies, isEmpty);
      rig.say(rig.pipe.align());
      expect(rig.readies.single.target, 't1');
    });

    test('nothing when it did not ask', () {
      final rig = Rig()
        ..room(roomJson(status: 'in_sync'))
        ..load();
      rig.say(rig.pipe.align());
      expect(rig.aligned, isTrue);
      expect(rig.readies, isEmpty);
    });

    test('only by a player doing what it was told: playing if told to '
        'play, standing if told to stand, but for the very end', () {
      for (final (told, does, at, ready) in const [
        (true, true, 30000, true),
        (false, false, 30000, true),
        // Stopped where it was told to play, and the other way round.
        (true, false, 30000, false),
        (false, true, 30000, false),
        // At the very end of its file it stands whatever it was told.
        (true, false, 60000, true),
        (true, false, 59999, false),
      ]) {
        final rig = Rig()
          ..room(roomJson(playing: told, groupMs: at))
          ..load();
        rig.say(
          PlayerAligned(
            1,
            rig.newest!.revision,
            positionMs: at,
            atMs: rig.now,
            playing: does,
          ),
        );
        final why = '$told $does $at';
        expect(rig.readies.length, ready ? 1 : 0, reason: why);
        final view = playerView(rig.state)!;
        expect((view.inPlace, view.canRetry), (ready, !ready), reason: why);
      }
    });

    test('by where the room has the playhead when the player says it is '
        'in place, not by where it was sent', () {
      for (final (late, ready) in const [
        (0, true),
        (249, true),
        (250, false),
      ]) {
        final rig = Rig()
          ..room(roomJson(playing: true, groupMs: 30000))
          ..load();
        // The seek took a while, and the room played on meanwhile.
        rig.now += late;
        rig.say(rig.pipe.align());
        expect(rig.readies.length, ready ? 1 : 0, reason: '$late');
        expect(playerView(rig.state)!.canRetry, !ready, reason: '$late');
        if (ready) continue;
        // It is brought there as any drift is: by the next two things
        // it says of where it is, aimed ahead by as much.
        rig.say(rig.pipe.position());
        expect(rig.targets.length, 1);
        rig.say(rig.pipe.position());
        expect(rig.targets.length, 2);
        expect(rig.newest!.positionMs, 30000 + 2 * late);
        rig.now += late;
        rig.say(rig.pipe.align());
        expect(rig.readies.length, 1);
      }
      // On a clock that is not ours, the moment is the one it was heard
      // at.
      final rig = Rig(skewMs: 10000000)
        ..room(roomJson(playing: true, groupMs: 30000))
        ..load();
      rig.now += 250;
      rig.say(rig.pipe.align());
      expect(rig.readies, isEmpty);
    });

    test('nothing by a copy that is not as long as the room says the '
        'video is', () {
      for (final (fileMs, same) in const [
        (60000, true), (60249, true), (59751, true), //
        (60250, false), (59750, false), (45000, false),
      ]) {
        final rig = Rig(fileMs: fileMs)
          ..room(roomJson(groupMs: 30000))
          ..load()
          ..land();
        final view = playerView(rig.state)!;
        expect(rig.readies.length, same ? 1 : 0, reason: '$fileMs');
        expect(view.inPlace, same, reason: '$fileMs');
        expect(
          view.note,
          same
              ? null
              : 'This copy is not the same length as the video the room is '
                    'playing.',
          reason: '$fileMs',
        );
        // The picture is still shown; the same file again would be as
        // long, so that is not offered as a way on.
        expect(view.texture, 7, reason: '$fileMs');
        expect(view.canRetry, isFalse, reason: '$fileMs');
      }
    });

    test('nothing by a player that is gone: one that broke, or was '
        'reloaded, is not in place until it says so again', () {
      for (final reload in const [false, true]) {
        final rig = Rig()
          ..room(roomJson(status: 'in_sync', playing: true))
          ..load()
          ..land();
        expect(playerView(rig.state)!.inPlace, isTrue);
        if (reload) {
          rig.feed(const ReloadPressed());
        } else {
          // Said of a target it has since been moved from: it is gone
          // all the same.
          rig.now += 1000;
          rig.room(
            roomJson(
              status: 'in_sync',
              token: 't2',
              playing: true,
              groupMs: 30000,
              asOfMs: 1,
            ),
          );
          final old = rig.newest!.revision - 1;
          rig.say(PlayerPosition(1, old, positionMs: 0, atMs: rig.now));
          expect(rig.live, 1);
          rig.say(PlayerBroke(1, old, 'playback'));
          rig.pipe.fail();
        }
        expect(rig.live, isNull, reason: '$reload');
        expect(playerView(rig.state)!.inPlace, isFalse, reason: '$reload');
        rig.load();
        expect(playerView(rig.state)!.inPlace, isFalse, reason: '$reload');
        rig.say(rig.pipe.align());
        expect(playerView(rig.state)!.inPlace, isTrue, reason: '$reload');
      }
    });

    test('nothing by a player that says it is somewhere else than told', () {
      final rig = Rig()
        ..room(roomJson(groupMs: 30000))
        ..load();
      // It says where it is, which is not where it was asked to be.
      rig.say(
        PlayerAligned(
          1,
          rig.newest!.revision,
          positionMs: 29000,
          atMs: rig.now,
        ),
      );
      expect(rig.readies, isEmpty);
      expect(rig.targets.length, 1);
      // Nothing is tried in a loop; the person can ask.
      expect(playerView(rig.state)!.canRetry, isTrue);
    });

    test('nothing, ever, by a target that is never answered', () {
      final rig = Rig()
        ..room(roomJson(playing: true))
        ..load();
      var view = playerView(rig.state)!;
      // Silence is not progress, and no failure either: it loads, and
      // says so, and can be reloaded.
      expect((view.waiting, view.canRetry, view.unsynced), (true, false, null));
      expect(view.canReload, isTrue);
      rig.now += 600000;
      // The room moves on, and is followed with newer targets.
      rig.room(roomJson(token: 't2', playing: true, groupMs: 30000, asOfMs: 1));
      rig.room(
        roomJson(token: 't3', playing: false, groupMs: 31000, asOfMs: 2),
      );
      expect(rig.targets.length, 3);
      expect(rig.newest!.positionMs, 31000);
      expect(rig.readies, isEmpty);
      view = playerView(rig.state)!;
      expect((view.canRetry, view.canReload), (false, true));
      // Asked for, it is closed and opened afresh.
      rig.feed(const ReloadPressed());
      expect(rig.sent.sublist(rig.sent.length - 2), [
        isA<ClosePlayer>(),
        isA<LocateMedia>(),
      ]);
      rig.load();
      expect(rig.live, 2);
      // And leaving closes whatever there is.
      rig.room(null);
      expect(rig.sent.last, isA<ClosePlayer>());
      expect(rig.open, isEmpty);
      expect(rig.readies, isEmpty);
    });
  });

  group('"Try again" is offered over a player', () {
    Rig seeking() {
      final rig = Rig()
        ..room(roomJson(status: 'in_sync', playing: true))
        ..load()
        ..land();
      // Someone seeks.
      rig.now += 1000;
      rig.room(
        roomJson(
          status: 'in_sync',
          token: 't2',
          playing: true,
          groupMs: 30000,
          asOfMs: 1,
        ),
      );
      expect(rig.targets.length, 2);
      return rig;
    }

    bool offered(Rig rig) => playerView(rig.state)!.canRetry;

    test('never by a seek that simply lands', () {
      final rig = Rig()..room(roomJson(status: 'in_sync', playing: true));
      expect(offered(rig), isFalse);
      rig.feed(MediaLocated(film, secretPath, request: rig.asked));
      expect(offered(rig), isFalse);
      rig.pipe.finish();
      rig.feed(DeviceOpened(rig.opening!, rig.surface, nowMs: rig.now));
      expect(offered(rig), isFalse);
      rig.land();
      expect(offered(rig), isFalse);
      rig.now += 1000;
      rig.room(
        roomJson(
          status: 'in_sync',
          token: 't2',
          playing: true,
          groupMs: 30000,
          asOfMs: 1,
        ),
      );
      expect(offered(rig), isFalse);
      // The same snapshot again, and what the player said before it
      // took the target, are no reason either.
      rig.room(rig.shown);
      rig.say(
        PlayerPosition(
          1,
          rig.newest!.revision - 1,
          positionMs: 0,
          atMs: rig.now,
        ),
      );
      expect(offered(rig), isFalse);
      expect(playerView(rig.state)!.canReload, isTrue);
      rig.say(rig.pipe.align());
      expect(offered(rig), isFalse);
      rig.say(rig.pipe.position());
      expect(offered(rig), isFalse);
      expect(rig.targets.length, 2);
    });

    test('once it says something else of the target than that it reached '
        'it, until it does', () {
      for (final said in <PlayerEvent Function(int)>[
        (r) => PlayerPosition(1, r, positionMs: 1000, atMs: 2000),
        (r) => PlayerStalled(1, r, positionMs: 1000, atMs: 2000),
        (r) => PlayerEnded(1, r, positionMs: 1000, atMs: 2000),
        (r) => PlayerOther(1, r),
      ]) {
        final rig = seeking();
        final event = said(rig.newest!.revision);
        rig.say(event);
        expect(offered(rig), isTrue, reason: '$event');
        rig.say(rig.pipe.align());
        expect(offered(rig), isFalse, reason: '$event');
      }
    });

    test('once the room changes and leaves the target standing, until a '
        'newer one is given', () {
      final rig = seeking();
      // Someone else is ready: the room changed, the playhead did not.
      rig.room({...?rig.shown, 'pending': true});
      expect(rig.targets.length, 2);
      expect(offered(rig), isTrue);
      rig.room(
        roomJson(
          status: 'in_sync',
          token: 't3',
          playing: true,
          groupMs: 40000,
          asOfMs: 2,
        ),
      );
      expect(rig.targets.length, 3);
      expect(offered(rig), isFalse);
    });

    test('opened unasked in place of one that broke, until it is in '
        'place', () {
      final rig = seeking()..land();
      rig.say(rig.pipe.fail());
      rig.load();
      expect(offered(rig), isTrue);
      rig.say(rig.pipe.align());
      expect(offered(rig), isFalse);
      // From then on its seeks are as any other's.
      rig.now += 1000;
      rig.room(
        roomJson(
          status: 'in_sync',
          token: 't3',
          playing: true,
          groupMs: 40000,
          asOfMs: 2,
        ),
      );
      expect(offered(rig), isFalse);
    });

    test('and pressed, closes it and opens the file afresh', () {
      final rig = seeking();
      rig.say(rig.pipe.position());
      rig.feed(const RetryPressed());
      expect(rig.sent.sublist(rig.sent.length - 2), [
        isA<ClosePlayer>(),
        isA<LocateMedia>(),
      ]);
      rig.load();
      expect(rig.live, 2);
      expect(offered(rig), isFalse);
    });

    test('"Reload this video" is there while one is open or opening, and '
        'not without', () {
      final rig = Rig()..room(roomJson(status: 'in_sync', playing: true));
      expect(playerView(rig.state)!.canReload, isFalse);
      rig.feed(MediaLocated(film, secretPath, request: rig.asked));
      expect(playerView(rig.state)!.canReload, isTrue);
      // An open that is never answered can be given up and begun again.
      rig.feed(const ReloadPressed());
      expect(rig.sent.sublist(rig.sent.length - 2), [
        isA<ClosePlayer>(),
        isA<LocateMedia>(),
      ]);
      rig.load();
      rig.land();
      expect(playerView(rig.state)!.canReload, isTrue);
      rig.feed(const ReloadPressed());
      expect(rig.open, isEmpty);
      rig.feed(MediaLocated(film, secretPath, request: rig.asked));
      rig.pipe.drop();
      rig.feed(DeviceRefused(rig.opening!, 'unsupported'));
      expect(playerView(rig.state)!.canReload, isFalse);
      expect(rig.feed(const ReloadPressed()), isEmpty);
    });
  });

  group('the player is told', () {
    for (final skew in const [0, 10000000, -10000000]) {
      final clocks = skew == 0 ? 'on one clock' : 'on a clock $skew ms off';
      for (final (by, corrected) in const [
        (249, false), (250, true), (-249, false), (-250, true), //
      ]) {
        test('${corrected ? 'to move' : 'nothing'} when it is $by ms off, '
            '$clocks', () {
          final rig = Rig(skewMs: skew)
            ..room(roomJson(status: 'in_sync', playing: true, groupMs: 10000))
            ..load()
            ..land();
          expect(rig.state.foreign, skew != 0);
          rig.now += 5000;
          rig.pipe.slip(by);
          final before = rig.sent.length;
          rig.say(rig.pipe.position());
          final after = rig.sent.sublist(before);
          if (corrected) {
            expect(after.single, isA<SetTarget>());
            // Aimed ahead by as much as it was behind, and not at all
            // for having been ahead.
            expect(rig.newest!.positionMs, by < 0 ? 15250 : 15000);
          } else {
            expect(after, isEmpty);
          }
        });
      }

      // A sound device takes a while to start: the picture trails the
      // clock by that much after every seek.
      test('to move once, and not again and again, by a player that '
          'starts late, $clocks', () {
        final rig = Rig(skewMs: skew, lagMs: 400)
          ..room(roomJson(playing: true, groupMs: 10000))
          ..load()
          ..land();
        // It reached where it was told: the room is told.  How late it
        // runs is not judged from that, nor from where it says it is
        // at once after.
        expect(rig.readies.length, 1);
        expect(rig.targets.length, 1);
        rig.now += 1000;
        rig.say(rig.pipe.position());
        // The second word since `aligned` is the first one judged: it
        // is 400 ms behind, and the next target is aimed 400 ms ahead.
        expect(rig.targets.length, 2);
        expect(rig.newest!.positionMs, 11400);
        rig.land();
        // Its own late start is allowed for: nothing more to correct,
        // however long it plays.
        for (var i = 0; i < 5; i++) {
          rig.now += 1000;
          rig.say(rig.pipe.position());
        }
        expect(rig.targets.length, 2);
        expect(rig.readies.length, 1);
      });
    }

    test('nowhere past the end of its file, whatever the room says', () {
      final rig = Rig(fileMs: 45000)
        ..room(roomJson(playing: true, groupMs: 50000))
        ..load();
      expect(rig.newest!.positionMs, 45000);
      rig.say(rig.pipe.align());
      expect(rig.targets.length, 1);
    });

    test('to follow the room to a new target however near', () {
      final rig = Rig()
        ..room(roomJson(status: 'in_sync', playing: true, groupMs: 10000))
        ..load()
        ..land();
      rig.now += 1000;
      // The same target, 100 ms off where it was thought: drift
      // between clocks, and nothing to do.
      rig.room(
        roomJson(status: 'in_sync', playing: true, groupMs: 11100, asOfMs: 1),
      );
      expect(rig.targets.length, 1);
      // A new target 100 ms off: someone sought.
      rig.room(
        roomJson(
          status: 'in_sync',
          token: 't2',
          playing: true,
          groupMs: 11100,
          asOfMs: 2,
        ),
      );
      expect(rig.targets.length, 2);
      expect(rig.newest!.positionMs, 11100);
    });

    test('to stand still by "Pause for me", and to move again after', () {
      final rig = Rig()
        ..room(roomJson(status: 'in_sync', playing: true, groupMs: 10000))
        ..load()
        ..land();
      rig.now += 1000;
      rig.room(
        roomJson(
          status: 'paused_here',
          playing: true,
          groupMs: 11000,
          positionMs: 11000,
          asOfMs: 1,
        ),
      );
      expect(rig.newest!.playing, isFalse);
      expect(rig.newest!.positionMs, 11000);
      rig.now += 100;
      // Back with the group, whether or not the core asks to be told
      // or names a new target, and however near the group still is.
      rig.room(
        roomJson(status: 'in_sync', playing: true, groupMs: 11100, asOfMs: 2),
      );
      expect(rig.newest!.playing, isTrue);
      expect(rig.newest!.positionMs, 11100);
    });

    test('nothing while a seek is under way or it waits for data', () {
      final rig = Rig()
        ..room(roomJson(status: 'in_sync', playing: true))
        ..load();
      final before = rig.sent.length;
      // Not there yet: where it is says nothing.
      rig.pipe.slip(3000);
      rig.say(rig.pipe.position());
      rig.say(rig.pipe.position());
      expect(rig.sent.length, before);
      expect(playerView(rig.state)!.waiting, isTrue);
      rig.land();
      expect(playerView(rig.state)!.waiting, isFalse);
      rig.say(rig.pipe.stall());
      rig.now += 3000;
      rig.say(rig.pipe.position());
      expect(rig.sent.length, before);
      expect(playerView(rig.state)!.waiting, isTrue);
      // Data came: now where it is counts, and it is 3 s behind.
      rig.say(rig.pipe.resume());
      expect(rig.sent.sublist(before).single, isA<SetTarget>());
      expect(rig.stalled, isFalse);
    });
  });

  group('the file', () {
    test('is opened with the stamp the core gave, as it came', () {
      final rig = Rig()
        ..room(roomJson())
        ..load(stamp: oddStamp);
      final opened = rig.sent.whereType<OpenPlayer>().single;
      expect(opened.stamp, oddStamp);
      expect(opened.stamp!.codeUnits, oddStamp.codeUnits);
      expect(rig.pipe.calls.first.$2['stamp'], oddStamp);
    });

    test('is opened without one when the core gave none', () {
      final rig = Rig()
        ..room(roomJson())
        ..load();
      expect(rig.sent.whereType<OpenPlayer>().single.stamp, isNull);
      // No key at all: the runner takes no null and no empty one.
      expect(rig.pipe.calls.first.$2.containsKey('stamp'), isFalse);
    });

    test('is not opened at all with a stamp that is none', () {
      final rig = Rig()..room(roomJson());
      rig.feed(MediaLocated(film, secretPath, request: rig.asked, stamp: ''));
      // Not as if the core had given none.
      expect(rig.sent.whereType<OpenPlayer>(), isEmpty);
      expect(rig.pipe.calls, isEmpty);
      final view = playerView(rig.state)!;
      expect(
        view.note,
        'Not playable on this device: what the core said of the file '
        'could not be used.',
      );
      expect(view.canRetry, isTrue);
      rig.feed(const RetryPressed());
      expect(rig.sent.last, isA<LocateMedia>());
    });

    test('is not opened by the answer to an asking given up, though it is '
        'of the same file', () {
      final rig = Rig()..room(roomJson());
      final first = rig.asked;
      // The room is left, and joined again, before the core answers.
      rig.room(null);
      rig.room(roomJson());
      final second = rig.asked;
      expect(second, isNot(first));
      expect(
        rig.feed(
          MediaLocated(film, secretPath, request: first, stamp: 'SECRET old'),
        ),
        isEmpty,
      );
      expect(rig.feed(MediaRefused(film, request: first)), isEmpty);
      expect(rig.state.failure, isNull);
      rig.feed(
        MediaLocated(film, secretPath, request: second, stamp: 'SECRET new'),
      );
      expect(rig.sent.whereType<OpenPlayer>().single.stamp, 'SECRET new');
      // And answered, it is answered: the same again opens nothing.
      expect(
        rig.feed(MediaLocated(film, secretPath, request: second)),
        isEmpty,
      );
    });

    test('is not let go because the player would not take a target it '
        'has since been moved from', () {
      final rig = Rig()
        ..room(roomJson(groupMs: 1000))
        ..load()
        ..land();
      rig.room(roomJson(token: 't2', groupMs: 30000, asOfMs: 1));
      final newest = rig.newest!.revision;
      expect(rig.feed(TargetRefused(1, newest - 1, 'invalid')), isEmpty);
      expect(rig.feed(TargetRefused(2, newest, 'invalid')), isEmpty);
      expect(rig.live, 1);
      // The newest it must take, or it is not following.
      rig.feed(TargetRefused(1, newest, 'invalid'));
      expect(rig.live, isNull);
      expect(rig.sent.last, isA<LocateMedia>());
    });

    test('that is not the one stamped is asked for again once, with its '
        'new stamp, and never opened without one', () {
      final rig = Rig()..room(roomJson());
      rig.feed(
        MediaLocated(film, secretPath, request: rig.asked, stamp: 'SECRET one'),
      );
      rig.pipe.drop();
      rig.feed(DeviceRefused(rig.opening!, 'unreadable'));
      // The core is asked again, for the file and its stamp.
      expect(rig.sent.last, isA<LocateMedia>());
      expect(playerView(rig.state)!.note, 'Loading…');
      rig.feed(
        MediaLocated(film, secretPath, request: rig.asked, stamp: 'SECRET two'),
      );
      expect(rig.sent.whereType<OpenPlayer>().last.stamp, 'SECRET two');
      rig.pipe.drop();
      rig.feed(DeviceRefused(rig.opening!, 'unreadable'));
      // Twice is enough: it says so, and waits to be asked.
      expect(rig.sent.whereType<LocateMedia>().length, 2);
      final view = playerView(rig.state)!;
      expect(
        view.note,
        'This device could not read its copy of the video. Try saving it '
        'again.',
      );
      expect(view.canRetry, isTrue);
    });

    test('that came without a stamp is not asked for again unasked', () {
      final rig = Rig()..room(roomJson());
      rig.feed(MediaLocated(film, secretPath, request: rig.asked));
      rig.pipe.drop();
      rig.feed(DeviceRefused(rig.opening!, 'unreadable'));
      expect(rig.sent.whereType<LocateMedia>().length, 1);
      expect(playerView(rig.state)!.canRetry, isTrue);
    });
  });

  group('without a player', () {
    test('the simulator is left as it was', () {
      final rig = Rig()..room(roomJson(), simulated: true);
      expect(rig.sent, isEmpty);
      expect(playerView(rig.state), isNull);
    });

    test('a file that is not here is offered, and not fetched', () {
      final rig = Rig()..room(roomJson(), media: const MediaAway(film));
      expect(rig.sent, isEmpty);
      final view = playerView(rig.state)!;
      expect(view.fetch, film);
      expect(view.note, contains('not on this device yet'));
      expect(view.texture, isNull);
      // Fetched by the person, it is opened.
      rig.room(roomJson());
      expect(rig.sent.single, isA<LocateMedia>());
    });

    test('media that is no file says so', () {
      final rig = Rig()..room(roomJson(), media: const MediaAbsent());
      expect(rig.sent, isEmpty);
      expect(playerView(rig.state)!.note, startsWith('Not playable'));
    });

    test('a file the device will not open is said so, and tried again only '
        'when the person asks', () {
      final rig = Rig()..room(roomJson());
      rig.feed(MediaLocated(film, secretPath, request: rig.asked));
      rig.pipe.drop();
      rig.feed(DeviceRefused(rig.opening!, 'unsupported'));
      final view = playerView(rig.state)!;
      expect(view.note, 'This device cannot play this kind of video.');
      expect(view.canRetry, isTrue);
      // Whatever the room does next, it is not tried again unasked.
      rig.room(roomJson(token: 't2', groupMs: 5000, asOfMs: 1));
      expect(rig.sent.whereType<LocateMedia>().length, 1);
      rig.feed(const RetryPressed());
      expect(rig.sent.last, isA<LocateMedia>());
      expect(playerView(rig.state)!.note, 'Loading…');
    });

    test('a player that breaks is opened again once; breaking again, it '
        'says why and waits to be asked', () {
      final rig = Rig()
        ..room(roomJson(status: 'in_sync', playing: true))
        ..load()
        ..land();
      rig.say(rig.pipe.fail());
      // Closed, its picture gone, and its file asked for again.
      expect(rig.sent.sublist(rig.sent.length - 2), [
        isA<ClosePlayer>(),
        isA<LocateMedia>(),
      ]);
      expect(playerView(rig.state)!.texture, isNull);
      rig.load();
      // A new player, and never the old one's number.
      expect(rig.live, 2);
      rig.land();
      rig.say(rig.pipe.fail());
      expect(rig.sent.last, isA<ClosePlayer>());
      final view = playerView(rig.state)!;
      expect(view.texture, isNull);
      expect(view.note, 'Not playable on this device: playback failed.');
      expect(view.canRetry, isTrue);
      rig.feed(const RetryPressed());
      expect(rig.sent.last, isA<LocateMedia>());
    });

    test('a seek to the very end is in place with or without `ended`', () {
      for (final ends in const [false, true]) {
        final rig = Rig()
          ..room(roomJson(playing: true, groupMs: 60000))
          ..load();
        expect(rig.newest!.positionMs, 60000);
        rig.say(rig.pipe.align());
        if (ends) rig.say(rig.pipe.end());
        expect(rig.readies.length, 1, reason: '$ends');
        expect(rig.targets.length, 1, reason: '$ends');
        expect(playerView(rig.state)!.ended, ends);
      }
    });

    test('a player that stops short of where the room is, is not in place '
        'there', () {
      final rig = Rig()
        ..room(roomJson(playing: true, groupMs: 59000))
        ..load();
      // Asked to play at 59 s, it says it stands at 58 s: the last of
      // its picture.
      rig.say(
        PlayerAligned(
          1,
          rig.newest!.revision,
          positionMs: 58000,
          atMs: rig.now,
        ),
      );
      expect(rig.readies, isEmpty);
      expect(playerView(rig.state)!.canRetry, isTrue);
    });

    test('a file with sound and nothing to play it on says so', () {
      for (final (audio, silent) in const [
        ('silent', true), ('available', false), ('none', false), //
        ('unknown', false), (null, false), ('surround', false),
      ]) {
        final rig = Rig()..room(roomJson());
        rig.feed(MediaLocated(film, secretPath, request: rig.asked));
        rig.pipe.finish();
        rig.feed(
          DeviceOpened(
            rig.opening!,
            PlayerSurface(
              texture: 7,
              durationMs: 60000,
              width: 4,
              height: 3,
              audio: audio,
            ),
            nowMs: rig.now,
          ),
        );
        expect(playerView(rig.state)!.silent, silent, reason: '$audio');
      }
    });

    test('every kind of failure has words, and none shows what it does not '
        'know', () {
      final texts = {
        for (final kind in const ['busy', 'closed', 'playback', 'file'])
          kind: failureText(kind),
      };
      expect(texts.values.toSet().length, texts.length);
      for (final text in texts.values) {
        expect(text, startsWith('Not playable on this device: '));
      }
      // What the device was asked wrongly, and what this version does
      // not know, read the same and show nothing of what came.
      for (final kind in const ['invalid', '/SECRET/kind', '']) {
        expect(failureText(kind), 'This device could not play this video.');
      }
      expect(
        failureText('unsupported'),
        'This device cannot play this kind of video.',
      );
      expect(
        failureText('unreadable'),
        'This device could not read its copy of the video. Try saving it '
        'again.',
      );
      expect(failureText(PlayerFailure.absent), 'No player on this device yet');
    });
  });

  test('the media of a room is the card of its blob, in its chat', () {
    final room = WatchRoom.fromJson(roomJson());
    FileRow card(Map<String, Object?> changes) =>
        FileRow.fromJson({...fileJson(), ...changes});
    expect(mediaOf(room, const []), isA<MediaAbsent>());
    expect(mediaOf(room, [card({})]), isA<MediaHere>());
    expect(mediaOf(room, [card(fileJson(here: false))]), isA<MediaAway>());
    // The copy that is here, whichever card comes first.
    expect(
      mediaOf(room, [
        card({...fileJson(here: false), 'id': 'f0'}),
        card({}),
      ]),
      isA<MediaHere>().having((m) => m.file, 'file', film),
    );
    expect(
      mediaOf(room, [
        card({'chat': '@mira'}),
      ]),
      isA<MediaAbsent>(),
    );
    expect(
      mediaOf(room, [
        card({
          'blob': {'id': 'other', 'size': 1},
        }),
      ]),
      isA<MediaAbsent>(),
    );
    // A title of the sample collection is no file.
    expect(
      mediaOf(WatchRoom.fromJson(roomJson(media: 'collection:42')), [card({})]),
      isA<MediaAbsent>(),
    );
  });

  group('through the store', () {
    Future<(Store, Staged, FakePlayer, List<int>)> start({
      bool disposed = true,
    }) async {
      final clock = [1000];
      final core = Staged();
      final device = FakePlayer(Pipeline(() => clock[0]));
      final store = Store(
        core,
        clientId: 't',
        clock: () => clock[0],
        player: device,
      );
      if (disposed) addTearDown(store.dispose);
      core.show(watch: roomJson(), files: [fileJson()]);
      return (store, core, device, clock);
    }

    test('the file is asked for, opened, aimed, and the room told; leaving '
        'closes it; and the players are listened to throughout', () async {
      final (store, core, device, _) = await start();
      // Listened to from the start: the runner opens nothing for
      // nobody.
      expect(device.listeners, 1);
      // The core is asked where its copy is, and nothing else of files.
      final (asked, seq) = core.asked('file').single;
      expect(asked.toJson()['action'], {
        'op': 'open',
        'chat': '#general',
        'id': 'f1',
        'sender': 'mira',
      });
      expect(device.pipe.calls, isEmpty);
      core.show(seq: seq, path: secretPath, stamp: oddStamp);
      expect(device.pipe.calls.single.$1, 'open');
      expect(device.pipe.calls.single.$2, {
        'player': 1,
        'path': secretPath,
        'revision': 1,
        'stamp': oddStamp,
      });
      // The answer opened nothing outside the app, and neither the
      // path nor the stamp stayed anywhere in the window's state.
      expect(store.state.lastError, isNull);
      expect(store.state.core.filePath, isNull);
      expect(store.state.core.fileStamp, isNull);
      expect(jsonEncode(store.state.toJson()).contains('SECRET'), isFalse);
      expect(jsonEncode(store.watch.toJson()).contains('SECRET'), isFalse);
      device.finish();
      await pumpEventQueue();
      expect(device.pipe.calls.last.$1, 'target');
      expect(store.playerShown!.texture, 7);
      expect(core.asked('watch'), isEmpty);
      device.say(device.pipe.align());
      final (ready, _) = core.asked('watch').single;
      expect(ready.toJson()['action'], containsPair('op', 'ready'));
      expect(ready.toJson()['action'], containsPair('target', 't1'));
      // Out of the room: closed.  Still listened to: to stop would
      // close every player there may yet be.
      core.show(noRoom: true);
      expect(device.pipe.calls.last.$1, 'close');
      expect(device.pipe.calls.last.$2, {'player': 1});
      expect(device.listeners, 1);
      expect(store.playerShown, isNull);
      // And a room after that plays again.
      core.show(watch: roomJson(session: 's2'));
      core.show(seq: core.asked('file').last.$2, path: secretPath);
      expect(device.pipe.calls.last.$1, 'open');
      // No stamp from the core: no such key, not an empty one.
      expect(device.pipe.calls.last.$2.containsKey('stamp'), isFalse);
      device.finish();
      await pumpEventQueue();
      expect(store.playerShown!.texture, isNotNull);
      // The path and the stamp went to `open` and nowhere else.
      for (final (command, _) in core.sent) {
        expect(command.encode().contains('SECRET'), isFalse);
      }
    });

    test('Play reuses only the settled origin, not a nearby seek', () async {
      for (final (origin, elapsed, rate, state, aim) in [
        (1000, 23, 1000, 'paused', 1000),
        (1000, 124, 1000, 'paused', 1000),
        (1000, 125, 1000, 'paused', 1125),
        (1000, 249, 1000, 'paused', 1249),
        (1000, 250, 1000, 'paused', 1250),
        (1001, 23, 1000, 'paused', 1023),
        (1000, 23, 1500, 'paused', 1023),
        (1000, 23, 1000, 'pending', 1023),
        (1000, 23, 1000, 'stalled', 1023),
        (1000, 23, 1000, 'misplaced', 1023),
        (1000, 23, 1000, 'ended', 1023),
        (1000, 23, 1000, 'playing', 1023),
        // A future origin matches the old pause exactly but must not
        // override the position the group actually reported.
        (1000, -1, 1000, 'paused', 999),
        (-1, 23, 1000, 'paused', 1023),
        ('1000', 23, 1000, 'paused', 1023),
        (1000.5, 23, 1000, 'paused', 1023),
        (null, 23, 1000, 'legacy', 1023),
        (null, 23, 1000, 'paused', 1023),
      ]) {
        final (_, core, device, clock) = await start();
        core.show(
          seq: core.asked('file').single.$2,
          path: secretPath,
          watch: roomJson(
            status: 'in_sync',
            groupMs: 1000,
            playing: state == 'playing',
          ),
        );
        device.finish();
        await pumpEventQueue();
        final pipe = device.pipe;
        final id = pipe.player!;
        final rev = pipe.revision;
        if (state == 'misplaced') {
          device.say(PlayerAligned(id, rev, positionMs: 750, atMs: clock[0]));
        } else if (state != 'pending') {
          device.say(pipe.align());
          if (state == 'stalled') {
            device.say(
              PlayerStalled(id, rev, positionMs: 1000, atMs: clock[0]),
            );
          }
          if (state == 'ended') {
            device.say(PlayerEnded(id, rev, positionMs: 60000, atMs: clock[0]));
          }
        }
        core.show(
          watch: {
            ...roomJson(
              token: 'play',
              playing: true,
              rateMilli: rate,
              groupMs: 1000 + elapsed,
            ),
            if (state != 'legacy') 'play_from_ms': origin,
          },
        );
        expect(pipe.revision, greaterThan(rev));
        expect(device.pipe.calls.last.$2['position_ms'], aim);
        expect(device.pipe.calls.last.$2['playing'], isTrue);
        // A reused picture alone cannot establish readiness. In the
        // first case the clock has advanced 250 ms since the origin.
        if (aim == 1000) {
          clock[0] += 250 - elapsed;
          device.say(device.pipe.align());
          expect(core.asked('watch'), isEmpty);
        }
      }
    });

    test(
      'Play can reuse the picture but controls follow the moving group',
      () async {
        final (store, core, device, clock) = await start();
        core.show(
          seq: core.asked('file').single.$2,
          path: secretPath,
          watch: {
            ...roomJson(status: 'in_sync', groupMs: 1000),
            'controls': ['play', 'leave'],
          },
        );
        device.finish();
        await pumpEventQueue();
        final pipe = device.pipe;
        device.say(pipe.align());

        int toggle(Map<String, Object> action) {
          final before = pipe.calls.length;
          expect(store.watching(TogglePressed(nowMs: clock[0])), isTrue);
          final (command, seq) = core.asked('watch').last;
          expect(command.args['action'], action);
          expect(command.args, isNot(contains('play_from_ms')));
          expect(pipe.calls, hasLength(before));
          return seq;
        }

        final play = toggle({'op': 'play'});
        core.show(
          seq: play,
          watch: {
            ...roomJson(token: 'moving', playing: true, groupMs: 1124),
            'play_from_ms': 1000,
          },
        );
        expect(pipe.calls.last.$2['position_ms'], 1000);
        expect(pipe.calls.last.$2['playing'], isTrue);
        clock[0] += 125;
        device.say(pipe.align());
        // The reused picture is 249 ms behind: just in place. The
        // corresponding 250 ms case above must not send this command.
        final (ready, seq) = core.asked('watch').last;
        expect(ready.args['action'], {'op': 'ready', 'target': 'moving'});
        core.show(
          seq: seq,
          watch: roomJson(
            status: 'in_sync',
            token: 'moving',
            playing: true,
            groupMs: 1124,
          ),
        );
        // Even if this answer omitted the hint, the sample did not move.
        final pause = toggle({'op': 'pause_for_me', 'position_ms': 1249});
        core.show(
          seq: pause,
          watch: {
            ...roomJson(
              status: 'paused_here',
              token: 'moving',
              playing: true,
              groupMs: 1249,
              positionMs: 1249,
              asOfMs: 125,
            ),
            'play_from_ms': 1000,
          },
        );
        expect(pipe.calls.last.$2['position_ms'], 1249);
        expect(pipe.calls.last.$2['playing'], isFalse);
        device.say(pipe.align());
        clock[0] += 500;
        final rejoin = toggle({'op': 'rejoin'});
        core.show(
          seq: rejoin,
          watch: {
            ...roomJson(
              token: 'return',
              playing: true,
              groupMs: 1749,
              asOfMs: 625,
            ),
            'play_from_ms': 1000,
          },
        );
        expect(pipe.calls.last.$2['position_ms'], 1749);
        expect(pipe.calls.last.$2['playing'], isTrue);
        device.say(pipe.align());
        expect(core.asked('watch').last.$1.args['action'], {
          'op': 'ready',
          'target': 'return',
        });
      },
    );

    test('a buffered lookup cannot reopen a stopped room', () async {
      final (store, core, device, _) = await start();
      final seq = core.asked('file').single.$2;
      expect(store.watch.room, isNotNull);
      core.out.addError(StateError('lost connection'));
      expect(store.watch.room, isNull);
      core.show(seq: seq, path: secretPath, watch: roomJson());
      expect(store.watch.room, isNull);
      expect(store.state.filing, isEmpty);
      expect(device.pipe.calls, isEmpty);
      expect(core.asked('file'), hasLength(1));
    });

    test('a late lookup after the core stops fails without waiting', () async {
      final (store, core, device, _) = await start();
      final (open, seq) = core.asked('file').single;
      expect(store.state.filing, contains(seq));
      final room = store.watch.room!;
      await core.close();
      // Neither a queued command nor the player asking again can leave
      // the file waiting for an answer that will never come.
      store.dispatch(Inject(open, locating: film));
      store.playing(
        RoomShown(
          room: room,
          simulated: false,
          media: const MediaHere(film),
          atMs: store.now(),
        ),
      );
      expect(store.playerShown!.note, contains('the file could not be opened'));
      expect(store.state.filing, isEmpty);
      expect(core.asked('file'), hasLength(1));
      expect(device.pipe.calls, isEmpty);
    });

    test('a core that will not open the file, and a device that will not '
        'play it, are said in words', () async {
      final (store, core, device, _) = await start();
      core.show(seq: core.asked('file').single.$2, error: 'file_busy');
      expect(
        store.playerShown!.note,
        'Another file is being read or saved. Wait for it to finish, then try again.',
      );
      expect(device.pipe.calls, isEmpty);
      // The person asks again; this time the device refuses.
      store.playing(const RetryPressed());
      core.show(seq: core.asked('file').last.$2, path: secretPath);
      device.refuse('unreadable');
      await pumpEventQueue();
      expect(
        store.playerShown!.note,
        'This device could not read its copy of the video. Try saving it '
        'again.',
      );
      expect(core.asked('watch'), isEmpty);
    });

    test('a stamp that is none is no stamp left out: only a core that '
        'sends no such key gives none', () async {
      for (final (extra, opens) in <(Map<String, Object?>, bool)>[
        (const {}, true),
        (const {'file_stamp': 'SECRET stamp'}, true),
        (const {'file_stamp': null}, false),
        (const {'file_stamp': ''}, false),
        (const {'file_stamp': 7}, false),
        (
          const {
            'file_stamp': ['SECRET stamp'],
          },
          false,
        ),
      ]) {
        final (store, core, device, _) = await start();
        core.show(
          seq: core.asked('file').single.$2,
          path: secretPath,
          extra: extra,
        );
        final why = '$extra';
        expect(device.pipe.calls.length, opens ? 1 : 0, reason: why);
        if (opens) {
          expect(
            device.pipe.calls.single.$2['stamp'],
            extra['file_stamp'],
            reason: why,
          );
          expect(
            device.pipe.calls.single.$2.containsKey('stamp'),
            extra.isNotEmpty,
            reason: why,
          );
        } else {
          expect(
            store.playerShown!.note,
            'Not playable on this device: what the core said of the file '
            'could not be used.',
            reason: why,
          );
        }
        // Neither the path nor the stamp stays in what is shown.
        expect(store.state.core.filePath, isNull, reason: why);
        expect(store.state.core.fileStamp, isNull, reason: why);
        expect(store.state.core.fileStampBad, isFalse, reason: why);
      }
    });

    test('the answer to an asking given up opens nothing, though the room '
        'is joined again over the same file before it comes', () async {
      final (store, core, device, _) = await start();
      final first = core.asked('file').single.$2;
      core.show(noRoom: true);
      core.show(watch: roomJson());
      expect(core.asked('file').length, 2);
      core.show(seq: first, path: '/SECRET/old', stamp: 'SECRET old');
      expect(device.pipe.calls, isEmpty);
      core.show(
        seq: core.asked('file').last.$2,
        path: secretPath,
        stamp: 'SECRET new',
      );
      expect(device.pipe.calls.single.$2['path'], secretPath);
      expect(device.pipe.calls.single.$2['stamp'], 'SECRET new');
      expect(store.playerShown!.note, 'Loading…');
    });

    test('a file changed since the core stamped it is asked for again, and '
        'opened with the new stamp', () async {
      final (store, core, device, _) = await start();
      core.show(
        seq: core.asked('file').single.$2,
        path: secretPath,
        stamp: 'SECRET one',
      );
      device.refuse('unreadable');
      await pumpEventQueue();
      // Asked again of the core, not opened again with what it had.
      expect(core.asked('file').length, 2);
      expect(device.pipe.calls.length, 1);
      core.show(
        seq: core.asked('file').last.$2,
        path: secretPath,
        stamp: 'SECRET two',
      );
      expect(device.pipe.calls.last.$2['stamp'], 'SECRET two');
      device.finish();
      await pumpEventQueue();
      expect(store.playerShown!.texture, isNotNull);
    });

    test('a player whose clock is not ours is still kept in place', () async {
      final (store, core, device, clock) = await start();
      core.show(
        watch: roomJson(status: 'in_sync', playing: true),
        seq: core.asked('file').single.$2,
        path: secretPath,
      );
      device.finish();
      await pumpEventQueue();
      // What it says comes stamped a long way from this device's now.
      PlayerEvent? far(PlayerEvent? event) => switch (event) {
        PlayerAligned(:final positionMs, :final atMs) => PlayerAligned(
          event.player,
          event.revision,
          positionMs: positionMs,
          atMs: atMs + 50000000,
          playing: true,
        ),
        PlayerPosition(:final positionMs, :final atMs) => PlayerPosition(
          event.player,
          event.revision,
          positionMs: positionMs,
          atMs: atMs + 50000000,
          playing: true,
        ),
        _ => event,
      };
      device.say(far(device.pipe.align()));
      device.say(far(device.pipe.position()));
      final targets = device.pipe.calls.length;
      clock[0] += 4000;
      device.say(far(device.pipe.position()));
      // In step by its own clock: left alone.
      expect(device.pipe.calls.length, targets);
      clock[0] += 4000;
      device.pipe.slip(-800);
      device.say(far(device.pipe.position()));
      // Behind by its own clock: moved.
      expect(device.pipe.calls.length, targets + 1);
      expect(device.pipe.calls.last.$1, 'target');
      expect(store.playerShown!.texture, isNotNull);
    });

    test('the window closing closes the player and stops listening', () async {
      final (store, core, device, _) = await start(disposed: false);
      core.show(seq: core.asked('file').single.$2, path: secretPath);
      device.finish();
      await pumpEventQueue();
      store.dispose();
      expect(device.pipe.calls.last.$1, 'close');
      expect(device.pipe.calls.last.$2, {'player': 1});
      expect(device.listeners, 0);
    });
  });
}
