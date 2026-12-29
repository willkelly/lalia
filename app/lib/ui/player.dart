/// The watch room's player on this device, as a pure state machine.
///
/// The room is the core's and says where the group is; a
/// [PlayerDevice] plays a file.  [playerStep] stands between them: it
/// decides when a player is opened and closed, where it is told to be,
/// and when the core may be told that this device is `ready`.  It
/// reads no clock and calls nothing: every moment it knows of came
/// with an input, and everything it wants done is an effect.
///
/// It decides nothing about the room: who hosts, who controls and what
/// may be pressed are the core's (`watch.dart`).
library;

import 'dart:convert';

import '../core/player_device.dart';
import '../core/protocol.dart';
import 'file_card.dart' show fileErrorText;
import 'general_watch.dart';
import 'model.dart' show FileKey;
import 'watch.dart';

/// How far a player may be from where the room puts it before it is
/// moved there: `doc/watch.md` has a client correct "drift of 250 ms or
/// more".
const int playerDriftMs = driftToleranceMs;

// Leave at least half the alignment budget for the decoder to start.
const int _resumeWindowMs = playerDriftMs ~/ 2;

/// The most that a target is aimed ahead to allow for the time a
/// player takes to get there.
const int maxLeadMs = 2000;

/// How a room names a file as its media (`doc/files.md`): `blake3:` and
/// the lowercase id of its blob, within the room's chat.
const String _blob = 'blake3:';

String fileMediaId(FileRow file) => '$_blob${file.blob.id.toLowerCase()}';

/// Where the room's media is, as far as this device's files say.
sealed class Media {
  const Media();
}

/// The room's media is no file shared in its chat.
class MediaAbsent extends Media {
  const MediaAbsent();
}

/// It is the file [file], which is not on this device.
class MediaAway extends Media {
  const MediaAway(this.file);
  final FileKey file;
}

/// It is the file [file], which the core will open here.
class MediaHere extends Media {
  const MediaHere(this.file);
  final FileKey file;
}

/// A network invitation names one signed file, not any copy of a digest.
Media generalMediaOf(FileRow? file, {required bool streaming}) {
  if (file == null) return const MediaAbsent();
  final key = (chat: file.chat, sender: file.sender, id: file.id);
  return generalPlayable(file, streaming: streaming)
      ? MediaHere(key)
      : MediaAway(key);
}

/// The card among [files] that is [room]'s media, preferring one that
/// can be opened here.
Media mediaOf(WatchRoom room, List<FileRow> files) {
  final id = room.mediaId, chat = room.chat;
  if (id == null || chat == null || !id.startsWith(_blob)) {
    return const MediaAbsent();
  }
  Media found = const MediaAbsent();
  for (final f in files) {
    if (f.chat != chat || fileMediaId(f) != id) continue;
    final key = (chat: f.chat, sender: f.sender, id: f.id);
    if (f.controls.contains('open')) return MediaHere(key);
    if (found is MediaAbsent) found = MediaAway(key);
  }
  return found;
}

/// Where a player belongs.
typedef Desired = ({int positionMs, int rateMilli, bool playing});

/// Where this device's player belongs at [nowMs], by the room sampled
/// in [basis]: with the group, as `doc/watch.md` projects it, or
/// standing where "Pause for me" left it.  Null where the room has no
/// place for a player.
///
/// A player takes a while to reach a moving target, and by then the
/// target has moved on; [leadMs] aims that much ahead, so that the
/// player arrives where the group then is.  [limitMs] is how long the
/// file the player has open is: a player cannot be anywhere past it,
/// whatever the room says of the media's length.
///
/// Supply [settled] only when issuing a command. A direct resume costs
/// no seek, so ignore seek lead for it. Always measure readiness and
/// drift against the moving room, without [settled].
Desired? desiredTarget(
  Baseline basis, {
  required int nowMs,
  int leadMs = 0,
  int? limitMs,
  PlayerTarget? settled,
}) {
  final room = basis.room;
  if (!room.joined && !room.canContinue) return null;
  final here = room.status == 'paused_here';
  final moving = !here && basis.playingAt(nowMs);
  final current = basis.at(nowMs);
  if (current == null) return null;
  if (moving &&
      settled != null &&
      !settled.playing &&
      settled.rateMilli == room.rateMilli &&
      settled.positionMs == room.playFromMs &&
      (limitMs == null || settled.positionMs < limitMs) &&
      (current - settled.positionMs).abs() < _resumeWindowMs) {
    return (
      positionMs: settled.positionMs,
      rateMilli: settled.rateMilli,
      playing: true,
    );
  }
  final when = moving ? nowMs + leadMs : nowMs;
  final position = when == nowMs ? current : basis.at(when);
  if (position == null) return null;
  return (
    positionMs: limitMs != null && position > limitMs ? limitMs : position,
    rateMilli: room.rateMilli.clamp(minRateMilli, maxRateMilli),
    playing: !here && basis.playingAt(when),
  );
}

/// Whether [a] and [b] say the same of the playhead, so that the later
/// one is no new sample of it.
bool _sameSample(WatchRoom a, WatchRoom b) =>
    (a.status == 'paused_here') == (b.status == 'paused_here') &&
    a.durationMs == b.durationMs &&
    a.target == b.target &&
    a.asOfMs == b.asOfMs &&
    a.groupPositionMs == b.groupPositionMs &&
    a.positionMs == b.positionMs &&
    a.playing == b.playing &&
    a.rateMilli == b.rateMilli;

/// A file to host a room over: its card, the chat the room would be
/// in, and what the room would say it is.
typedef HostOffer = ({FileKey file, String title, String mediaId});

HostOffer offerFor(FileRow file, {bool network = false}) => (
  file: (chat: file.chat, sender: file.sender, id: file.id),
  title: watchTitle(file.filename),
  mediaId: network ? generalMediaId(file) : fileMediaId(file),
);

/// What the room is watching, for which a player is wanted.
typedef Wanted = ({String session, String chat, String media});

class PlayerUi {
  /// The next player's number, and the last revision given out.  Neither
  /// is ever used twice.
  int nextPlayer = 1;
  int revision = 0;

  /// What a player is wanted for: the media of the room this device is
  /// in.  Null in no room, in a preview, and with the simulator.
  Wanted? wanted;

  /// Where that media is.
  Media? media;

  /// The room's playhead as the core last sampled it, by when the
  /// sample came.
  Baseline? basis;

  /// The file whose path the core has been asked for, and which asking
  /// that was: none is numbered twice, so an answer to one given up
  /// (the room left, and joined again before it came) is known as old
  /// though it is of the same file.
  ({FileKey file, int request})? locating;
  int located = 0;

  /// The player being opened, and the one that is open.
  int? opening;
  int? player;
  PlayerSurface? surface;

  /// Whether the file being opened, or open, came with a stamp.
  bool stamped = false;

  /// The newest target the open player was given, and the sample it was
  /// made from.
  PlayerTarget? issued;
  Baseline? issuedBasis;

  /// Whether the player has said that it reached [issued], and whether
  /// where it then was is not where it was told to be.
  bool aligned = false;
  bool misplaced = false;

  /// Whether there is reason to think [issued] may never be reached:
  /// since it was given the player said something else of it than that
  /// it was reached, or the room changed and gave it no newer one.  A
  /// seek that simply lands gives none.
  bool doubted = false;

  /// Whether the player there is was opened unasked in place of one
  /// that broke, and has not been in place since.
  bool recovered = false;

  /// Whether the player has said where it is since it reached
  /// [issued], and when that first was: by its own clock ([anchorAt])
  /// and, heard, by this device's ([anchorNow]).  Drift is judged from
  /// what it says after that.
  bool anchored = false;
  int anchorAt = 0;
  int anchorNow = 0;

  /// Whether the player's clock was found not to be this device's: it
  /// said something at a moment that had not come yet, or from before
  /// the app started.  Then its moments are only ever compared with
  /// each other.
  bool foreign = false;

  /// How far ahead a moving target is aimed, to allow for how late the
  /// player has been found to run.
  int leadMs = 0;

  /// The core's request to be told when the player is in place: its
  /// session and target token, while it asks.  [fresh] is whether a
  /// target has been given out since it came, and [reported] the last
  /// request answered.
  (String, String)? request;
  bool fresh = false;
  (String, String)? reported;

  bool stalled = false;
  bool ended = false;

  /// Why there is no player: a [PlayerFailure.kind], or `file` where
  /// the core would not open the file.
  String? failure;

  /// Whether a player that broke has been opened again unasked.  That
  /// is done once; after it, trying again is the person's to ask for.
  bool retried = false;

  /// The file this device's person is about to host a room over, where
  /// and under which title, while they are asked whether to: it is
  /// opened, paused, to see that it plays and how long it is. Uses the
  /// same player and verified open as a room, but has no target.
  HostOffer? host;

  /// After confirmation keep the paused player for the matching room
  /// while the host command is outstanding.
  bool confirmed = false;

  /// Whether a player exists or is coming to exist: whether there is
  /// anything to hear from the device.
  bool get active => opening != null || player != null;

  /// Whether the file that is open is not as long as the room says its
  /// media is, by [playerDriftMs] or more: then it is not that media,
  /// and being anywhere in it is being in sync with nobody.
  bool get mismatched {
    final file = surface?.durationMs, room = basis?.room.durationMs;
    return file != null && room != null && (file - room).abs() >= playerDriftMs;
  }

  /// Whether the player is known to be where the room has it: it said
  /// so of the newest target, and nothing has been asked of it since.
  bool get inPlace => player != null && aligned && !misplaced && !mismatched;

  PlayerUi copy() => PlayerUi()
    ..nextPlayer = nextPlayer
    ..revision = revision
    ..wanted = wanted
    ..media = media
    ..basis = basis
    ..locating = locating
    ..located = located
    ..opening = opening
    ..player = player
    ..surface = surface
    ..issued = issued
    ..issuedBasis = issuedBasis
    ..stamped = stamped
    ..aligned = aligned
    ..misplaced = misplaced
    ..doubted = doubted
    ..recovered = recovered
    ..anchored = anchored
    ..anchorAt = anchorAt
    ..anchorNow = anchorNow
    ..foreign = foreign
    ..leadMs = leadMs
    ..request = request
    ..fresh = fresh
    ..reported = reported
    ..stalled = stalled
    ..ended = ended
    ..failure = failure
    ..retried = retried
    ..host = host
    ..confirmed = confirmed;

  Map<String, Object?> toJson() => {
    'nextPlayer': nextPlayer,
    'revision': revision,
    'wanted': switch (wanted) {
      final w? => [w.session, w.chat, w.media],
      null => null,
    },
    'media': switch (media) {
      MediaAbsent() => 'absent',
      MediaAway(:final file) => ['away', file.chat, file.sender, file.id],
      MediaHere(:final file) => ['here', file.chat, file.sender, file.id],
      null => null,
    },
    'basis': switch (basis) {
      final b? => [b.room.toJson(), b.atMs],
      null => null,
    },
    'locating': switch (locating) {
      (:final file, :final request) => [
        file.chat,
        file.sender,
        file.id,
        request,
      ],
      null => null,
    },
    'located': located,
    'opening': opening,
    'player': player,
    'surface': switch (surface) {
      final s? => [s.texture, s.durationMs, s.width, s.height, s.audio],
      null => null,
    },
    'issued': issued?.toJson(),
    'issuedBasis': issuedBasis?.atMs,
    'stamped': stamped,
    'aligned': aligned,
    'misplaced': misplaced,
    'doubted': doubted,
    'recovered': recovered,
    'anchored': anchored,
    'anchorAt': anchorAt,
    'anchorNow': anchorNow,
    'foreign': foreign,
    'leadMs': leadMs,
    'request': switch (request) {
      (final session, final target) => [session, target],
      null => null,
    },
    'fresh': fresh,
    'reported': switch (reported) {
      (final session, final target) => [session, target],
      null => null,
    },
    'stalled': stalled,
    'ended': ended,
    'failure': failure,
    'retried': retried,
    'host': switch (host) {
      final h? => [h.file.chat, h.file.sender, h.file.id, h.title, h.mediaId],
      null => null,
    },
    'confirmed': confirmed,
  };
}

// Inputs.

sealed class PlayerInput {
  const PlayerInput();
}

/// The core showed [room] in a snapshot that came at [atMs] on this
/// device's clock; [media] is where its media is.
class RoomShown extends PlayerInput {
  const RoomShown({
    required this.room,
    required this.simulated,
    required this.media,
    required this.atMs,
    this.hosting = false,
    this.network = false,
  });
  final WatchRoom? room;
  final bool simulated;
  final Media? media;
  final int atMs;
  final bool hosting;
  final bool network;
}

/// The core's answer to [LocateMedia]: the private path or stream for
/// [file], and the stamp it gave with it, if it gave one.  Both go
/// to [OpenPlayer] and are kept nowhere.
///
/// [request] is the [LocateMedia.request] it answers.  A [stamp] is
/// null only where the core gave none at all.
class MediaLocated extends PlayerInput {
  const MediaLocated(this.file, this.path, {required this.request, this.stamp});
  final FileKey file;
  final String path;
  final int request;
  final String? stamp;
}

/// The core would not open [file], asked by [request]; or, as [kind]
/// `stamp`, it gave a stamp that is none.
class MediaRefused extends PlayerInput {
  const MediaRefused(this.file, {required this.request, this.kind = 'file'});
  final FileKey file;
  final int request;
  final String kind;
}

/// The device opened [player], or would not.
class DeviceOpened extends PlayerInput {
  const DeviceOpened(this.player, this.surface, {required this.nowMs});
  final int player;
  final PlayerSurface surface;
  final int nowMs;
}

class DeviceRefused extends PlayerInput {
  const DeviceRefused(this.player, this.kind);
  final int player;
  final String kind;
}

/// A player said [event], heard at [nowMs] on this device's clock,
/// which has run since [sinceMs] at the latest.
class DeviceSaid extends PlayerInput {
  const DeviceSaid(this.event, {required this.nowMs, this.sinceMs = 0});
  final PlayerEvent event;
  final int nowMs;
  final int sinceMs;
}

/// Nothing more will be heard from the device, or it would not take
/// something it was told: whatever player there is, is lost.
class DeviceLost extends PlayerInput {
  const DeviceLost(this.kind);
  final String kind;
}

/// The device would not take the target [revision] it was given for
/// [player].  It matters only while that is the newest target: a player
/// that would not take one it has since been moved from is still
/// following.
class TargetRefused extends PlayerInput {
  const TargetRefused(this.player, this.revision, this.kind);
  final int player;
  final int revision;
  final String kind;
}

/// The person asked to watch [offer]'s file together.
class HostAsked extends PlayerInput {
  const HostAsked(this.offer);
  final HostOffer offer;
}

/// They thought better of it, or the question went away.
class HostCancelled extends PlayerInput {
  const HostCancelled();
}

/// They saw what it is and how long, and said yes.
class HostConfirmed extends PlayerInput {
  const HostConfirmed();
}

/// "Try again": under a failure, and over a player that has not come
/// to where it was told to be.
class RetryPressed extends PlayerInput {
  const RetryPressed();
}

/// "Reload this video": whatever player there is or is coming is closed
/// and the file opened afresh, because the person asked.
class ReloadPressed extends PlayerInput {
  const ReloadPressed();
}

// Effects.

sealed class PlayerEffect {
  const PlayerEffect();
}

/// Ask the core for a verified path or a stream for [file].
class LocateMedia extends PlayerEffect {
  const LocateMedia(this.file, this.request);
  final FileKey file;
  final int request;
}

/// Open [path] as [player], with the [stamp] that came with it.  The
/// one effect that carries either.
class OpenPlayer extends PlayerEffect {
  const OpenPlayer(this.player, this.path, this.revision, {this.stamp});
  final int player;
  final String path;
  final int revision;
  final String? stamp;
}

class SetTarget extends PlayerEffect {
  const SetTarget(this.player, this.target);
  final int player;
  final PlayerTarget target;
}

class ClosePlayer extends PlayerEffect {
  const ClosePlayer(this.player);
  final int player;
}

/// Host a room over [offer]'s file, which the device measured to be
/// [durationMs] long.
class HostRoom extends PlayerEffect {
  const HostRoom(this.offer, this.durationMs);
  final HostOffer offer;
  final int durationMs;
}

/// Tell the core that the player is in place for [target] of [session].
class ReportReady extends PlayerEffect {
  const ReportReady(this.session, this.target);
  final String session;
  final String target;
}

/// The transition function.  [state] is left untouched.
(PlayerUi, List<PlayerEffect>) playerStep(PlayerUi state, PlayerInput input) {
  final s = state.copy();
  final effects = <PlayerEffect>[];

  /// Lets go of whatever player there is or is coming.
  void close() {
    final id = s.player ?? s.opening;
    if (id != null) effects.add(ClosePlayer(id));
    s
      ..locating = null
      ..opening = null
      ..player = null
      ..surface = null
      ..issued = null
      ..issuedBasis = null
      ..stamped = false
      ..aligned = false
      ..misplaced = false
      ..doubted = false
      ..recovered = false
      ..anchored = false
      ..stalled = false
      ..ended = false;
  }

  /// Gives [player] a new target: where the room has it at [nowMs].
  void issue(int player, Baseline basis, int nowMs) {
    final desired = desiredTarget(
      basis,
      nowMs: nowMs,
      leadMs: s.leadMs,
      limitMs: s.surface?.durationMs,
      settled: s.aligned && !s.misplaced && !s.stalled && !s.ended
          ? s.issued
          : null,
    );
    if (desired == null) return;
    s.revision += 1;
    final target = PlayerTarget(
      revision: s.revision,
      positionMs: desired.positionMs,
      rateMilli: desired.rateMilli,
      playing: desired.playing,
    );
    s
      ..issued = target
      ..issuedBasis = basis
      ..aligned = false
      ..misplaced = false
      ..doubted = false
      ..anchored = false
      ..stalled = false
      ..ended = false
      ..fresh = true;
    effects.add(SetTarget(player, target));
  }

  /// Asks where the file is, to open it, if there is a player
  /// to make.  The path is asked for then and never sooner, and the
  /// player never starts a download.
  void locate() {
    if (s.active || s.locating != null || s.failure != null) return;
    final media = s.host == null ? s.media : MediaHere(s.host!.file);
    if (media case MediaHere(:final file)) {
      s.located += 1;
      s.locating = (file: file, request: s.located);
      effects.add(LocateMedia(file, s.located));
    }
  }

  /// The player there was broke, as [kind], or the file was not the
  /// one stamped when it came to be opened.  The file is asked for and
  /// opened again once; after that nothing is opened in a loop.
  void lost(String kind) {
    close();
    if (s.retried || s.basis?.room.localOnly == true) {
      s.failure = kind;
    } else {
      s.retried = true;
      locate();
      s.recovered = s.host == null && s.locating != null;
    }
  }

  /// Brings what is asked of the device in line with the room.
  void follow(int nowMs) {
    final basis = s.basis;
    if (s.wanted == null || basis == null || s.failure != null) return;
    final player = s.player;
    if (player == null) return locate();
    final desired = desiredTarget(
      basis,
      nowMs: nowMs,
      leadMs: s.leadMs,
      limitMs: s.surface?.durationMs,
    );
    final issued = s.issued, from = s.issuedBasis;
    if (desired == null) return;
    // A new target when the core asks anew to be told; when the room
    // has a new target of its own (someone sought, however little);
    // when what the player should be doing changed; and when the room
    // now puts the playhead somewhere else than the sample the last
    // target was made from does.
    final changed =
        issued == null ||
        from == null ||
        !s.fresh ||
        from.room.target != basis.room.target ||
        desired.playing != issued.playing ||
        desired.rateMilli != issued.rateMilli ||
        (desired.playing
            ? ((from.at(nowMs) ?? 0) - (basis.at(nowMs) ?? 0)).abs() >=
                  playerDriftMs
            : desired.positionMs != issued.positionMs);
    if (changed) issue(player, basis, nowMs);
  }

  /// What the player says of where it is at [atMs], heard at [nowMs],
  /// once it has reached its target.  The first such after `aligned`
  /// only marks the moment: a player that has just started to play may
  /// still be starting its sound, and where it is then says little.
  /// From the next on, where it is is compared with where the room has
  /// it at that moment, and 250 ms or more either way gets it a new
  /// target, aimed ahead by as much as it was found behind.
  ///
  /// The moment is the player's own ([atMs]) when its clock is this
  /// device's.  When it is not, it is the moment the mark was heard
  /// plus what the player's clock says has passed since: its clock is
  /// then only ever compared with itself.
  void placed(int player, Baseline basis, int positionMs, int atMs, int nowMs) {
    if (!s.anchored) {
      s
        ..anchored = true
        ..anchorAt = atMs
        ..anchorNow = nowMs;
      return;
    }
    final when = s.foreign ? s.anchorNow + (atMs - s.anchorAt) : atMs;
    final desired = desiredTarget(
      basis,
      nowMs: when,
      limitMs: s.surface?.durationMs,
    );
    if (desired == null) return;
    final behind = desired.positionMs - positionMs;
    if (behind.abs() < playerDriftMs) return;
    s.leadMs = (s.leadMs + behind * 1000 ~/ desired.rateMilli).clamp(
      0,
      maxLeadMs,
    );
    issue(player, basis, nowMs);
  }

  switch (input) {
    case RoomShown(:final room, :final simulated, :final media, :final atMs):
      final session = room?.session;
      // The simulator's player is the placeholder (`watch.dart`), and a
      // preview is not played: neither has a player.
      final Wanted? wanted =
          room == null ||
              session == null ||
              simulated ||
              room.error != null ||
              !(room.joined || input.network && room.canContinue)
          ? null
          : (
              session: session,
              chat: room.chat ?? '',
              media: room.mediaId ?? '',
            );
      // A local preview can become the host's player without verifying
      // and decoding a second time. An invitation never takes it over.
      final offer = s.host;
      // Unlike a paired digest, a General offer must remain authorized
      // even after the player has its path. Drop pending lookups too.
      final detached =
          input.network &&
          room?.localOnly == true &&
          s.basis?.room.solo == true &&
          wanted != null &&
          wanted == s.wanted;
      if (detached) {
        // Only the current decoder can use the locally retained blocks.
        // No pending lookup, reload or fallback to a different source.
        s.locating = null;
      } else if (s.media case MediaHere(:final file) when input.network) {
        if (media is! MediaHere || media.file != file) close();
      }
      final previous = s.media;
      final continuing =
          input.network &&
          s.basis?.room.canContinue == true &&
          room != null &&
          room.joined &&
          room.me != null &&
          room.host == room.me &&
          wanted != null &&
          wanted.media == s.wanted?.media &&
          media is MediaHere &&
          previous is MediaHere &&
          previous.file == media.file;
      final takeOver =
          s.confirmed &&
          offer != null &&
          (!input.network || media is MediaHere && media.file == offer.file) &&
          wanted != null &&
          room != null &&
          room.me != null &&
          room.host == room.me &&
          wanted.chat == offer.file.chat &&
          wanted.media == offer.mediaId &&
          room.durationMs == s.surface?.durationMs;
      if (wanted != s.wanted ||
          s.confirmed && (!input.hosting || room?.status == 'preview')) {
        if (!takeOver && !continuing) close();
        s
          ..host = null
          ..confirmed = false
          ..wanted = wanted
          ..basis = null
          ..failure = null
          ..retried = false
          ..request = null
          ..fresh = false
          ..leadMs = 0;
      }
      if (wanted == null || room == null) {
        s.media = null;
        break;
      }
      s.media = detached ? const MediaAbsent() : media;
      final old = s.basis;
      final revision = s.revision;
      final same =
          old != null && jsonEncode(old.room.json) == jsonEncode(room.json);
      s.basis = old != null && _sameSample(old.room, room)
          ? Baseline(room, old.atMs)
          : Baseline(room, atMs);
      final token = room.target;
      final request = token != null && room.allows('ready')
          ? (wanted.session, token)
          : null;
      if (request != s.request) {
        s.request = request;
        if (request != null) s.fresh = false;
      }
      follow(atMs);
      // The room changed and the target the player has yet to reach
      // was left standing: by now it is no seek that simply lands.
      if (s.player != null &&
          s.issued != null &&
          !s.aligned &&
          !same &&
          s.revision == revision) {
        s.doubted = true;
      }
    case HostAsked(:final offer):
      if (s.basis?.room.canContinue ?? false) {
        close();
        s
          ..wanted = null
          ..basis = null
          ..media = null
          ..failure = null
          ..retried = false;
      }
      if (s.host != null || s.wanted != null) break;
      s.host = offer;
      locate();
    case HostCancelled():
      if (s.host == null) break;
      close();
      s
        ..host = null
        ..confirmed = false
        ..failure = null
        ..retried = false;
    case HostConfirmed():
      final offer = s.host, surface = s.surface;
      // Only what was opened and measured is hosted.
      if (s.confirmed ||
          offer == null ||
          surface == null ||
          !validWatchLength(surface.durationMs)) {
        break;
      }
      s.confirmed = true;
      effects.add(HostRoom(offer, surface.durationMs));
    case MediaLocated(:final file, :final path, :final request, :final stamp):
      if (s.locating != (file: file, request: request)) break;
      s.locating = null;
      // An empty stamp is a broken one, not none: the file is not
      // opened as if the core had not said what it is.
      if (stamp == '' || s.host != null && s.retried && stamp == null) {
        s.failure = 'stamp';
        break;
      }
      s.revision += 1;
      s.opening = s.nextPlayer;
      s.nextPlayer += 1;
      s.stamped = stamp != null;
      effects.add(OpenPlayer(s.opening!, path, s.revision, stamp: stamp));
    case MediaRefused(:final file, :final request, :final kind):
      if (s.locating != (file: file, request: request)) break;
      s
        ..locating = null
        ..failure = kind;
    case DeviceOpened(:final player, :final surface, :final nowMs):
      // A player given up while it opened has been told to close.
      if (s.opening != player) break;
      s
        ..opening = null
        ..player = player
        ..surface = surface;
      follow(nowMs);
    case DeviceRefused(:final player, :final kind):
      if (s.opening != player) break;
      s.opening = null;
      if (kind == 'unreadable' && s.stamped) {
        // The file is not the one the core stamped: it changed since,
        // which can be honest.  The core is asked again, once, for the
        // file and its stamp; never is it opened without one.
        lost(kind);
      } else {
        s
          ..stamped = false
          ..failure = kind;
      }
    case DeviceLost(:final kind) when s.host != null:
    case DeviceSaid(event: PlayerBroke(:final player, :final kind))
        when s.host != null && (player == s.player || player == s.opening):
      close();
      s.failure = kind;
    case DeviceLost(:final kind):
      if (s.active) lost(kind);
    case TargetRefused(:final player, :final revision, :final kind):
      if (s.player == player && s.issued?.revision == revision) lost(kind);
    case RetryPressed():
      if (s.host != null || s.basis?.room.localOnly == true) break;
      if (s.failure case final kind?) {
        if (kind == PlayerFailure.absent) break;
        s.failure = null;
        locate();
      } else if (s.player != null && (!s.aligned || s.misplaced)) {
        // A player that has not come to where it was told, and may
        // never: closed and opened afresh, because the person asked.
        close();
        locate();
      }
    case ReloadPressed():
      if (s.host != null || s.basis?.room.localOnly == true) break;
      if (s.active) {
        close();
        locate();
      }
    case DeviceSaid(:final event, :final nowMs, :final sinceMs):
      final player = s.player, issued = s.issued, basis = s.basis;
      // Whatever a player that is gone still says is nothing now.
      if (player == null || event.player != player) break;
      // A moment that has not come yet, or from before the app ran, is
      // on no clock of ours.
      final current = issued != null && event.revision == issued.revision;
      if (event case PlayerReport(
        :final atMs,
      ) when current && (atMs > nowMs || atMs < sinceMs)) {
        s.foreign = true;
      }
      // It took the newest target and says something else than that it
      // reached it.
      if (current &&
          !s.aligned &&
          event is! PlayerAligned &&
          event is! PlayerBroke) {
        s.doubted = true;
      }
      switch (event) {
        case PlayerBroke(:final kind):
          lost(kind);
        case _ when issued == null || !current:
          // Said of an older target: where the player was on its way
          // to somewhere it is no longer going.
          break;
        // The room has one speed for all, and step 2 decides what follows.
        case PlayerOther() || PlayerSlow():
          break;
        case PlayerStalled():
          s.stalled = true;
        case PlayerResumed(:final positionMs, :final atMs):
          s.stalled = false;
          // Where the wait for data left it.
          if (s.aligned && basis != null) {
            placed(player, basis, positionMs, atMs, nowMs);
          }
        case PlayerEnded():
          s.ended = true;
        case PlayerAligned(:final positionMs, :final atMs, :final playing):
          if (s.aligned) break;
          s
            ..aligned = true
            ..anchored = false;
          // A file of another length is not the room's media: nothing
          // it does is in place, and no other try would make it so.
          if (s.mismatched) break;
          // In place if it does what it was told (plays or stands; at
          // the very end of its file it stands whatever it was told)
          // and is where the room has the playhead at the moment it
          // speaks of: it says where it is, not where it was asked to
          // be, and a room that plays has moved on while it sought.  On
          // a clock that is not ours that moment is the one it was
          // heard at.
          final want = basis == null
              ? null
              : desiredTarget(
                  basis,
                  nowMs: s.foreign ? nowMs : atMs,
                  limitMs: s.surface?.durationMs,
                );
          final atEnd = !playing && positionMs == s.surface?.durationMs;
          final there =
              want != null &&
              (playing == issued.playing || atEnd) &&
              (positionMs - want.positionMs).abs() < playerDriftMs;
          s.misplaced = !there;
          if (!there) break;
          s.recovered = false;
          if (s.request case final request? when s.reported != request) {
            s.reported = request;
            effects.add(ReportReady(request.$1, request.$2));
          }
        case PlayerPosition(:final positionMs, :final atMs):
          // While a seek is under way or the player waits for data,
          // where it is says nothing of where it will be.
          if (!s.aligned || s.stalled || basis == null) break;
          placed(player, basis, positionMs, atMs, nowMs);
      }
  }
  return (s, effects);
}

// The view.

/// What the room's surface shows of the player.
class PlayerView {
  const PlayerView({
    this.texture,
    this.aspect = 16 / 9,
    this.note,
    this.unsynced,
    this.waiting = false,
    this.ended = false,
    this.fetch,
    this.canRetry = false,
    this.canReload = false,
    this.silent = false,
    this.inPlace = false,
  });

  /// The texture the picture is drawn on, and its width over its
  /// height; null while there is no picture.
  final int? texture;
  final double aspect;

  /// What to say in place of the picture, or null.
  final String? note;

  /// Why the others are not told that this device is in sync, where the
  /// reason is not simply that the player is still getting there.
  final String? unsynced;

  /// Whether the picture is being waited for: loading, seeking or out
  /// of data.
  final bool waiting;
  final bool ended;

  /// The file to show the card of, where the media is not on this
  /// device: fetching it is the person's to ask for there.
  final FileKey? fetch;

  /// Whether "Try again" is offered: under a failure, and over a player
  /// of which there is reason to think it may never come to where it
  /// was told ([PlayerUi.doubted], [PlayerUi.recovered], or it said it
  /// is somewhere else).  Never over a seek that simply lands.
  final bool canRetry;

  /// Whether "Reload this video" is there: for as long as there is a
  /// player or one is opening, whatever it does or does not say.
  final bool canReload;

  /// Whether the file has sound that this device has nothing to play
  /// on.
  final bool silent;

  /// Whether the player is known to be where the room has it.  Only
  /// then may this device say of itself that it is in sync, whatever
  /// the room still counts it as: the core cannot be told that a player
  /// it was told of is gone.
  final bool inPlace;
}

const String noPlayer = 'No player on this device yet';
const tracksApart =
    'The picture and sound of this video are too far apart to play here.';
const String wrongLength =
    'This copy is not the same length as the video the room is playing.';
const String _untold = 'the others are not told that it is in sync.';

const Map<String, String> _failures = {
  'busy': 'another player is still open',
  'closed': 'the player was closed',
  'playback': 'playback failed',
  'file': 'the file could not be opened',
  'stamp': 'what the core said of the file could not be used',
};

/// What a failure of [kind] is in words.  `invalid` and a kind this
/// version does not know read the same, and neither is shown as it
/// came.  `unreadable` is only ever said after the file was asked for
/// and opened again, where it came with a stamp.
String failureText(String kind, {bool streaming = false}) => switch (kind) {
  PlayerFailure.absent => noPlayer,
  'apart' => tracksApart,
  'file_busy' => fileErrorText(kind),
  'unsupported' || 'decoder' => 'This device cannot play this kind of video.',
  'package' => 'This copy of Lalia is incomplete. Download Lalia again.',
  'unreadable' || 'file' when streaming => 'This video could not be streamed.',
  'unreadable' =>
    'This device could not read its copy of the video. Try saving it '
        'again.',
  _ => switch (_failures[kind]) {
    final words? => 'Not playable on this device: $words.',
    null => 'This device could not play this video.',
  },
};

/// What the person is shown of the file they asked to watch together,
/// before they say yes.
class HostView {
  const HostView({
    required this.title,
    required this.chat,
    this.texture,
    this.aspect = 16 / 9,
    this.durationMs,
    this.note,
    this.failed = false,
  });

  /// The title the room would have, exactly, and the chat it would be
  /// in.
  final String title;
  final String chat;

  /// The file's first picture, standing, once it is open.
  final int? texture;
  final double aspect;

  /// How long the device measured it to be; null until it has.  Only
  /// then can the person say yes.
  final int? durationMs;

  /// What is being waited for, or why it cannot be hosted.
  final String? note;
  final bool failed;

  bool get canConfirm => durationMs != null;
}

/// What to show of the file to host in [s]; null where there is none.
HostView? hostView(PlayerUi s, {bool streaming = false}) {
  final offer = s.host;
  if (offer == null || s.confirmed) return null;
  final surface = s.surface, failure = s.failure;
  final measured = surface != null && validWatchLength(surface.durationMs);
  return HostView(
    title: offer.title,
    chat: offer.file.chat,
    texture: surface?.texture,
    aspect: surface != null && surface.width > 0 && surface.height > 0
        ? surface.width / surface.height
        : 16 / 9,
    durationMs: measured ? surface.durationMs : null,
    note: failure != null
        ? failureText(failure, streaming: streaming)
        : surface == null
        ? (streaming ? 'Opening the stream…' : 'Opening the file…')
        : measured
        ? null
        : 'This device could not tell how long this video is.',
    failed: failure != null || surface != null && !measured,
  );
}

/// What to show of the player [s]; null where none is wanted, and the
/// surface is the placeholder it always was.
PlayerView? playerView(PlayerUi s, {bool streaming = false}) {
  if (s.wanted == null) return null;
  final detached = s.basis?.room.localOnly == true;
  if (detached && !s.active) {
    return const PlayerView(
      note: 'Playback stopped. This part of the video isn’t on this device.',
    );
  }
  PlayerView without(
    String note, {
    String? unsynced,
    FileKey? fetch,
    bool canRetry = false,
  }) => PlayerView(
    note: note,
    unsynced: unsynced ?? '$note The others are not told that it is in sync.',
    fetch: fetch,
    canRetry: canRetry,
  );
  if (s.failure case final kind?) {
    return kind == PlayerFailure.absent
        ? without(noPlayer, unsynced: '$noPlayer: $_untold')
        : without(
            failureText(kind, streaming: streaming),
            canRetry: s.media is MediaHere,
          );
  }
  final surface = s.surface;
  if (s.player == null || surface == null) {
    if (s.active || s.locating != null) {
      return PlayerView(
        note: streaming ? 'Opening the stream…' : 'Loading…',
        waiting: true,
        canReload: !detached && s.active,
      );
    }
    return switch (s.media) {
      MediaAway(:final file) => without(
        'This title is not on this device yet. Fetch its file to watch it '
        'here.',
        fetch: file,
      ),
      _ => without(
        'Not playable on this device: this title is not a file shared in '
        'this conversation.',
      ),
    };
  }
  final mismatched = s.mismatched;
  return PlayerView(
    note: mismatched ? wrongLength : null,
    unsynced: mismatched
        ? '$wrongLength The others are not told that it is in sync.'
        : null,
    // Silence is not progress, and neither is it a failure: trying
    // afresh is offered once there is something to doubt, and reloading
    // always.  The same file again would be as long as it was.
    canRetry:
        !detached &&
        !mismatched &&
        (s.misplaced || !s.aligned && (s.doubted || s.recovered)),
    canReload: !detached,
    inPlace: s.inPlace,
    texture: surface.texture,
    aspect: surface.width > 0 && surface.height > 0
        ? surface.width / surface.height
        : 16 / 9,
    waiting: !s.aligned || s.stalled,
    ended: s.ended,
    silent: surface.audio == 'silent',
  );
}
