/// Watching together (W03) as a pure state machine and a pure view.
///
/// The room is the core's: every snapshot says what it is and which
/// actions it takes (`controls`), as `doc/watch.md` has it.  This file
/// keeps only what the window adds: whether the room's panel is open,
/// the title being chosen, the commands whose answers have not come, the
/// last refusal, and when the playhead was last sampled.  [watchStep]
/// gives the next state and the commands to send; [watchView] is what
/// the panel then shows, and offers no action the room does not list.
library;

import 'dart:convert';

import '../core/protocol.dart';
import 'general_watch.dart';
import 'player.dart' show PlayerView;

/// Something to watch.  The collection is a sample, as W03's is.
class MediaTitle {
  const MediaTitle(this.id, this.title, this.durationMs);
  final String id;
  final String title;
  final int durationMs;
}

const List<MediaTitle> mediaCollection = [
  MediaTitle('collection:42', 'Alpine Light', 1690000),
  MediaTitle('collection:7', 'Forest at dusk', 1690000),
  MediaTitle('collection:19', 'Night train', 5400000),
];

/// How far the arrow keys seek, and the speeds the speed button goes
/// through.
const int seekStepMs = 10000;
const List<int> rates = [1000, 1500, 2000, 500];

/// From how far between a new sample of the playhead and where the last
/// one already puts it the display gives up its own count for the
/// sample: the drift `doc/watch.md` has a player correct, "250 ms or
/// more".
const int driftToleranceMs = 250;

/// The speeds a room can have (`doc/watch.md`); one outside them is
/// drawn as the nearest.
const int minRateMilli = 250;
const int maxRateMilli = 4000;

/// The actions that need no answer from the other side: one of them
/// under way does not hold up the rest, and they stay enabled while
/// something else is.
const Set<String> _localOps = {'pause_for_me', 'rejoin', 'ready'};

/// A sample of the room's playhead and when, on this device's clock, it
/// was taken.
///
/// Time passes for it in one of two ways, and this class is the one
/// place that says which.  A real core samples on a clock that runs, so
/// between its snapshots the playhead is carried forward by this
/// device's own clock.  The simulator's clock is [manual]: it moves only
/// when told to (`watch_advance`), every move comes with a snapshot,
/// and so the playhead is wherever the last snapshot put it, however
/// long ago that was.
class Baseline {
  const Baseline(this.room, this.atMs, {this.manual = false, int? from})
    : _from = from;

  /// The view the sample was taken from or last agreed with.
  final WatchRoom room;
  final int atMs;

  /// Whether the core's clock stands still between snapshots.
  final bool manual;

  /// Where the group was at [atMs], when that is not what [room] says:
  /// see [rebased].
  final int? _from;

  Playhead? get _group =>
      switch ((_from ?? room.groupPositionMs, room.durationMs)) {
        (final position?, final duration?) => Playhead(
          positionMs: position,
          durationMs: duration,
          playing: room.playing,
          rateMilli: room.rateMilli.clamp(minRateMilli, maxRateMilli),
          atMs: atMs,
        ),
        _ => null,
      };

  /// The moment to project to: none later than the sample's own while
  /// the core's clock is moved by hand.
  int _when(int nowMs) => manual ? atMs : nowMs;

  /// Where the group is at [nowMs]; null for a view without a player.
  int? groupAt(int nowMs) => _group?.at(_when(nowMs));

  /// Where this device's player is at [nowMs]: with the group, or where
  /// "Pause for me" left it.
  int? at(int nowMs) => room.status == 'paused_here'
      ? room.positionMs?.clamp(0, room.durationMs ?? 0)
      : groupAt(nowMs);

  /// Whether the group plays at [nowMs]: it stops at the end by itself,
  /// with no snapshot to say so.
  bool playingAt(int nowMs) {
    final group = _group;
    return group != null && group.playing && !group.endedAt(_when(nowMs));
  }

  /// Whether the group has reached the end by [nowMs].
  bool endedAt(int nowMs) => _group?.endedAt(_when(nowMs)) ?? false;

  /// The one rule for when a new view of the room replaces this sample.
  ///
  /// It does not when the view says the same of the playhead as the one
  /// this sample was taken from: a snapshot about something else changes
  /// nothing here, so the display neither jumps nor stutters.  Nor does
  /// it when both play towards the same target at the same speed and
  /// the new position is less than [driftToleranceMs] from where this
  /// sample already puts the playhead at [atMs]: that is the two clocks
  /// drifting, and the display is right as it is.  Anything else is
  /// taken as the truth, exactly, from [atMs] on: another room, a
  /// pause, a speed, a private pause, a clock that moved differently,
  /// and any new `target`.  The core gives a new target for every seek,
  /// however short, so a seek is told from drift by that and never by
  /// how far the playhead moved.
  ///
  /// A [manual] clock has no drift to forgive: every view is the truth.
  Baseline rebased(WatchRoom next, int atMs, {bool? manual}) {
    if (manual ?? this.manual) return Baseline(next, atMs, manual: true);
    bool same(Object? Function(WatchRoom) field) => field(room) == field(next);
    final sameMedia =
        same((r) => r.session) &&
        same((r) => r.durationMs) &&
        same((r) => r.target) &&
        same((r) => r.status == 'paused_here') &&
        same((r) => r.positionMs == r.groupPositionMs) &&
        same((r) => r.playing) &&
        same((r) => r.rateMilli);
    if (!sameMedia) return Baseline(next, atMs);
    if (same((r) => r.asOfMs) &&
        same((r) => r.groupPositionMs) &&
        same((r) => r.positionMs)) {
      return Baseline(next, this.atMs, from: _from);
    }
    final shown = groupAt(atMs), said = next.groupPositionMs;
    return next.playing &&
            next.status != 'paused_here' &&
            shown != null &&
            said != null &&
            (shown - said).abs() < driftToleranceMs
        // The count goes on from where the display is.
        ? Baseline(next, atMs, from: shown)
        : Baseline(next, atMs);
  }
}

/// A refusal to show: the core's code and the action it answered, or
/// null for a notice from the other side after the action completed.
class WatchProblem {
  const WatchProblem(this.code, this.op);
  final String code;
  final String? op;
}

class WatchUi {
  /// Whether the core says anything of watching, whether a room can be
  /// hosted now, and whether asking for the stream again would be taken.
  bool watches = false;
  bool available = false;
  bool canRetry = false;

  /// A property of this connection, even with no room or refusal.
  String? retryError;

  /// The watch stream as the core names it (`offline`, `negotiating`,
  /// `ready`), from a core that does.
  String? stream;

  /// Whether the player can read General files on demand.
  bool streaming = false;

  /// The chats a room can be hosted in, from a core that says; null
  /// from one that does not, and then any chat may be tried.
  List<String>? chats;

  /// Null for a paired room. Network commands name endpoints even when
  /// the corresponding display names are identical.
  Map<String, String>? networkNames;
  bool get network => networkNames != null;

  /// Whether "Watch together" belongs in [chat].
  bool hostsIn(String? chat) =>
      chat != null && chat != safeChannel.id && (chats?.contains(chat) ?? true);

  /// Whether a room over a file can be hosted in [chat] now: on a core
  /// that has files, with a stream to host on, in a chat the core lists
  /// for it, with nothing still under way, and over no room or one that
  /// lists `host`.
  bool canHostIn(String? chat) =>
      !simulated &&
      watches &&
      available &&
      (stream == null || stream == 'ready') &&
      !busy &&
      hostsIn(chat) &&
      switch (room) {
        null => true,
        final r =>
          r.error == null &&
              (r.status == 'interrupted' || r.status == 'ended') &&
              r.allows('host'),
      };

  /// Whether the core is the simulator: its clock moves only by hand
  /// (see [Baseline]), and its player is this placeholder, which has
  /// nothing to load.
  bool simulated = false;

  /// The room as the core last showed it.
  WatchRoom? room;

  /// Its playhead, sampled as [Baseline.rebased] says.
  Baseline? baseline;

  /// Whether the room's panel is on screen.  The room is the core's and
  /// goes on whether it is or not.
  bool open = false;

  /// The conversation a title is being chosen for, and the title: no
  /// command is sent until "Watch together" is pressed.
  String? browsing;
  String? chosen;

  /// Where the seek bar is being dragged to; sent once, on release.
  int? scrub;

  /// The actions whose answers have not come, by request number, and
  /// those among them given up by a later "Stop watching".
  final Map<int, String> outstanding = {};
  final Set<int> abandoned = {};

  /// The last refusal, kept until an action succeeds or it is dismissed:
  /// the core says it once.
  WatchProblem? problem;

  /// The session and target last reported ready.
  (String?, String)? readied;
  int nextSeq = 1;

  /// Whether an action is under way that the others must wait for.
  bool get busy =>
      (room?.pending ?? false) ||
      outstanding.values.any((op) => !_localOps.contains(op));

  WatchUi copy() => WatchUi()
    ..watches = watches
    ..available = available
    ..canRetry = canRetry
    ..retryError = retryError
    ..stream = stream
    ..streaming = streaming
    ..chats = chats
    ..networkNames = networkNames
    ..simulated = simulated
    ..room = room
    ..baseline = baseline
    ..open = open
    ..browsing = browsing
    ..chosen = chosen
    ..scrub = scrub
    ..outstanding.addAll(outstanding)
    ..abandoned.addAll(abandoned)
    ..problem = problem
    ..readied = readied
    ..nextSeq = nextSeq;

  Map<String, Object?> toJson() => {
    'watches': watches,
    'available': available,
    'canRetry': canRetry,
    'retryError': retryError,
    'stream': stream,
    if (streaming) 'streaming': true,
    'chats': chats,
    'simulated': simulated,
    'room': room?.toJson(),
    'baseline': baseline?.atMs,
    'open': open,
    'browsing': browsing,
    'chosen': chosen,
    'scrub': scrub,
    'outstanding': {for (final e in outstanding.entries) '${e.key}': e.value},
    'abandoned': abandoned.toList(),
    'problem': switch (problem) {
      final p? => [p.code, p.op],
      null => null,
    },
    'readied': switch (readied) {
      (final session, final target) => [session, target],
      null => null,
    },
    'nextSeq': nextSeq,
  };
}

// Events.

sealed class WatchEvent {
  const WatchEvent();
}

/// A snapshot arrived at [atMs] on this device's clock.  [seq] is the
/// request of [WatchSend] it answers, if it answers one, and [error] why
/// that was refused or, without [seq], a watch retry notice.
class WatchArrived extends WatchEvent {
  const WatchArrived({
    required this.watches,
    required this.available,
    this.canRetry,
    this.retryError,
    this.stream,
    this.streaming = false,
    this.chats,
    this.networkNames,
    this.simulated = false,
    required this.room,
    required this.atMs,
    this.seq,
    this.error,
  });

  factory WatchArrived.from(Snapshot s, {required int atMs, int? seq}) {
    final network = s.networkId != null;
    final room = network ? s.generalRoom : s.watch;
    return WatchArrived(
      watches: network ? s.generalWatch : s.watches,
      available: network ? s.generalWatchReady : s.watchAvailable,
      canRetry: network ? false : s.watchCanRetry,
      retryError: network ? null : s.watchRetryError,
      stream: network
          ? (s.generalWatchReady ? 'ready' : 'offline')
          : s.watchStream,
      streaming: s.watchStreaming,
      chats: network ? s.publicWatchChats : s.watchChats,
      networkNames: network ? watchNames(s, room) : null,
      simulated: s.simulated,
      room: room?.chat == safeChannel.id ? null : room,
      atMs: atMs,
      seq: seq,
      error: seq == null
          ? s.watchProbeFailure
          : s.errorKind ?? (s.error == null ? null : 'refused'),
    );
  }

  final bool watches;
  final bool available;
  final bool? canRetry;
  final String? retryError;
  final String? stream;
  final bool streaming;
  final List<String>? chats;
  final Map<String, String>? networkNames;
  final bool simulated;
  final WatchRoom? room;
  final int atMs;
  final int? seq;
  final String? error;
}

/// The core stopped: there is no room and nothing will be answered.
class WatchStopped extends WatchEvent {
  const WatchStopped();
}

/// "Watch together" in the header of [chat], or the room chip: shows the
/// panel, on the room if there is one and else on the titles to choose
/// from for [chat].
class PanelOpened extends WatchEvent {
  const PanelOpened([this.chat]);
  final String? chat;
}

/// Back to the chat.  The room stays as it is.
class PanelClosed extends WatchEvent {
  const PanelClosed();
}

/// A title picked from the collection.  Starts nothing.
class TitleChosen extends WatchEvent {
  const TitleChosen(this.id);
  final String id;
}

/// Host a room in [chat] over a file this device has opened and
/// measured: [mediaId] names it by its content, [title] is its name
/// made fit to be one, and [durationMs] is what the player found.
class HostFile extends WatchEvent {
  const HostFile({
    required this.chat,
    required this.mediaId,
    required this.title,
    required this.durationMs,
  });
  final String chat;
  final String mediaId;
  final String title;
  final int durationMs;
}

/// One of the room's buttons, by the action it stands for, pressed at
/// [nowMs] on this device's clock.
class ActionPressed extends WatchEvent {
  const ActionPressed(this.op, {required this.nowMs, this.member});
  final String op;
  final int nowMs;
  final String? member;
}

/// Space on the video surface: play or pause, whichever is offered.
class TogglePressed extends WatchEvent {
  const TogglePressed({required this.nowMs});
  final int nowMs;
}

/// An arrow key on the video surface: seek [byMs] from where it shows.
class SeekBy extends WatchEvent {
  const SeekBy(this.byMs, {required this.nowMs});
  final int byMs;
  final int nowMs;
}

/// The seek bar dragged to [positionMs], and let go.
class ScrubMoved extends WatchEvent {
  const ScrubMoved(this.positionMs);
  final int positionMs;
}

class ScrubEnded extends WatchEvent {
  const ScrubEnded();
}

class ProblemDismissed extends WatchEvent {
  const ProblemDismissed();
}

/// This device's player has reached the place [target] of [session]
/// asked for (`player.dart`).
class PlayerInPlace extends WatchEvent {
  const PlayerInPlace(this.session, this.target);
  final String session;
  final String target;
}

// Effects.

/// Send [command]; its answer comes back as a [WatchArrived] with this
/// [seq].
class WatchSend {
  const WatchSend(this.command, this.seq);
  final Command command;
  final int seq;
}

/// The transition function.  [state] is left untouched.
(WatchUi, List<WatchSend>) watchStep(WatchUi state, WatchEvent event) {
  final s = state.copy();
  final effects = <WatchSend>[];

  void send(String op, Command command) {
    s.outstanding[s.nextSeq] = op;
    effects.add(WatchSend(command, s.nextSeq));
    s.nextSeq += 1;
  }

  /// Sends the action [op] if the view at [nowMs] offers it now.
  void press(String op, int nowMs, {int? positionMs, String? member}) {
    final view = watchView(s, nowMs: nowMs);
    final room = s.room;
    final offered =
        view.buttons.any(
          (b) => b.op == op && b.member == member && b.enabled,
        ) ||
        op == 'seek' && view.canSeek;
    if (!offered) return;
    final shown = view.positionMs ?? 0;
    switch (op) {
      case 'host' when s.browsing == null:
        // The room there was is over; choose what to watch next, where
        // it was.
        if (!s.hostsIn(room?.chat)) return;
        s.browsing = room?.chat;
        s.chosen = null;
      case 'host':
        // Only where the core says a room can be hosted, however the
        // choice came to stand; and the collection is the simulator's
        // alone: a real core hosts files ([HostFile]).
        if (!s.hostsIn(s.browsing) || !s.simulated) return;
        final title = mediaCollection.where((t) => t.id == s.chosen).first;
        send(
          op,
          Command.watchHost(
            chat: s.browsing!,
            mediaId: title.id,
            title: title.title,
            durationMs: title.durationMs,
          ),
        );
      case 'retry':
        send(op, const Command.watchRetry());
      case 'abandon':
        send(op, const Command.watchAbandon());
      case 'pause_for_me':
        send(op, Command.watchAction(room!, op, {'position_ms': shown}));
      case 'seek':
        send(
          op,
          Command.watchAction(room!, op, {
            'position_ms': (positionMs ?? shown).clamp(0, room.durationMs ?? 0),
          }),
        );
      case 'set_rate':
        // From a speed that is none of these, the first.
        final at = rates.indexOf(room!.rateMilli);
        send(
          op,
          Command.watchAction(room, op, {
            'rate_milli': rates[(at + 1) % rates.length],
          }),
        );
      case 'grant' || 'decline':
        send(
          op,
          Command.watchAction(room!, op, {'member': member ?? room.peer}),
        );
      case 'escape':
        // Whatever was under way is given up with the stream.
        s.abandoned.addAll(s.outstanding.keys);
        send(op, Command.watchAction(room!, op));
      default:
        send(op, Command.watchAction(room!, op));
    }
  }

  /// Reports [target] of [session] ready, once, while the room asks.
  void ready(String? session, String? target) {
    final room = s.room;
    if (room == null ||
        target == null ||
        room.session != session ||
        room.target != target ||
        !room.allows('ready') ||
        s.readied == (session, target)) {
      return;
    }
    s.readied = (session, target);
    send('ready', Command.watchAction(room, 'ready', {'target': target}));
  }

  switch (event) {
    case WatchArrived():
      // A probe notice lasts until dismissed or the stream moves on.
      if (s.problem
          case WatchProblem(op: null) || WatchProblem(code: 'busy', op: 'retry')
          when event.stream != s.stream || event.canRetry != s.canRetry) {
        s.problem = null;
      }
      s.watches = event.watches;
      s.available = event.available;
      s.stream = event.stream;
      s.streaming = event.streaming;
      s.chats = event.chats;
      s.networkNames = event.networkNames;
      // A title is chosen only for a chat a room can be hosted in.
      if (!s.hostsIn(s.browsing)) s.browsing = null;
      s.simulated = event.simulated;
      if (!s.simulated || s.browsing == null) s.chosen = null;
      final room = event.room;
      // A peer can override the coordinator's `retry` control for the
      // whole connection. Only older cores leave the room to decide.
      s.retryError = event.retryError;
      s.canRetry =
          s.retryError != 'unsupported' &&
          (event.canRetry ?? room?.allows('retry') ?? false);
      s.baseline = room == null
          ? null
          : s.baseline?.rebased(room, event.atMs, manual: s.simulated) ??
                Baseline(room, event.atMs, manual: s.simulated);
      // A seek is against the room it was dragged in: it does not
      // outlast that room's session, nor its being offered.
      if (room == null ||
          !room.allows('seek') ||
          room.session != s.room?.session ||
          s.network && room.revision != s.room?.revision) {
        s.scrub = null;
      }
      s.room = room;
      final op = s.outstanding.remove(event.seq);
      if (event.error case final code? when event.seq == null) {
        s.problem = code == s.retryError ? null : WatchProblem(code, null);
      } else if (op != null) {
        final abandoned = s.abandoned.remove(event.seq);
        final error = event.error;
        if (error == null) {
          if (op != 'ready') s.problem = null;
          switch (op) {
            case 'join' || 'host' || 'resume' || 'reopen' || 'solo' || 'rehost':
              s.open = true;
              s.browsing = null;
              s.chosen = null;
            case 'leave' || 'dismiss' || 'escape':
              s.open = false;
              // Ending one's own room leaves nothing to keep on screen.
              if (op == 'leave' &&
                  room != null &&
                  room.status == 'ended' &&
                  room.allows('dismiss')) {
                send('dismiss', Command.watchAction(room, 'dismiss'));
              }
          }
        } else if (op == 'retry' && error == s.retryError) {
          // The standing banner already explains this refusal.
          s.problem = null;
        } else if (op != 'ready' && !abandoned) {
          // A target reported late is nothing to tell the person.
          s.problem = WatchProblem(error, op);
        }
      }
      // `ready` says that a player has loaded the target and is in
      // place.  The simulator's player is this placeholder, in place as
      // soon as it is drawn, so each new target is reported once.  A
      // real core is told only when a player says so ([PlayerInPlace]):
      // anything sooner would tell the others a falsehood.
      if (s.simulated) ready(room?.session, room?.target);
    case PlayerInPlace(:final session, :final target):
      if (!s.simulated) ready(session, target);
    case WatchStopped():
      if (s.network) s.watches = false;
      s
        ..room = null
        ..baseline = null
        ..available = false
        ..canRetry = false
        ..retryError = null
        ..problem = null
        ..stream = null
        ..streaming = false
        ..chats = null
        ..open = false
        ..browsing = null
        ..chosen = null
        ..scrub = null
        ..outstanding.clear()
        ..abandoned.clear();
    case PanelOpened(:final chat):
      // With no room, the panel is for hosting one in [chat], which
      // only some chats allow.
      if ((s.network || s.room == null) && chat != null && !s.hostsIn(chat)) {
        break;
      }
      s.open = true;
      if (s.room == null && chat != null && s.browsing != chat) {
        s.browsing = chat;
        s.chosen = null;
      }
    case PanelClosed():
      // The room stays; a title picked and not started is let go.
      s.open = false;
      s.scrub = null;
      s.browsing = null;
      s.chosen = null;
    case TitleChosen(:final id):
      if (s.simulated &&
          s.browsing != null &&
          mediaCollection.any((t) => t.id == id)) {
        s.chosen = id;
      }
    case HostFile(:final chat, :final mediaId, :final title, :final durationMs):
      // Gated as every way of hosting is, whatever the caller checked.
      if (!s.canHostIn(chat) ||
          !validWatchLength(durationMs) ||
          !(s.network ? generalMedia(mediaId) : validWatchMedia(mediaId)) ||
          watchTitle(title) != title) {
        break;
      }
      s
        ..open = true
        ..browsing = null
        ..chosen = null;
      send(
        'host',
        Command.watchHost(
          chat: chat,
          mediaId: mediaId,
          title: title,
          durationMs: durationMs,
        ),
      );
    case ActionPressed(:final op, :final nowMs, :final member):
      press(op, nowMs, member: member);
    case TogglePressed(:final nowMs):
      // What this device shows comes first: a private pause is undone
      // before anything is done to the group, and whoever cannot stop
      // the group stops only here.
      final view = watchView(s, nowMs: nowMs);
      for (final op in const ['rejoin', 'pause', 'play', 'pause_for_me']) {
        if (view.buttons.any((b) => b.op == op && b.enabled)) {
          press(op, nowMs);
          break;
        }
      }
    case SeekBy(:final byMs, :final nowMs):
      final shown = watchView(s, nowMs: nowMs).positionMs;
      if (shown != null) press('seek', nowMs, positionMs: shown + byMs);
    case ScrubMoved(:final positionMs):
      if (s.room?.allows('seek') ?? false) s.scrub = positionMs;
    case ScrubEnded():
      final to = s.scrub;
      s.scrub = null;
      // Any moment does: the position sent is the one let go at.
      if (to != null) press('seek', s.baseline?.atMs ?? 0, positionMs: to);
    case ProblemDismissed():
      s.problem = null;
  }
  return (s, effects);
}

// The view.

enum Tone { plain, good, attention, problem }

/// A button of the panel: the action [op] of the room's `controls`.
class RoomButton {
  const RoomButton(
    this.op,
    this.label, {
    this.enabled = true,
    this.primary = false,
    this.member,
  });
  final String op;
  final String label;
  final bool enabled;
  final bool primary;
  final String? member;
}

class MemberView {
  const MemberView(this.id, this.label, this.roles);
  final String id;
  final String label;

  /// "Host", "controls playback", "asks for control" and, for this
  /// device, how its player stands.
  final List<String> roles;
}

/// What a refusal means, and the one way on from it, if the room
/// offers one.
class Explanation {
  const Explanation(this.text, this.recovery);
  final String text;
  final RoomButton? recovery;
}

class RoomView {
  const RoomView({
    required this.exists,
    required this.known,
    required this.title,
    required this.chat,
    required this.hostLine,
    required this.status,
    required this.statusLine,
    required this.tone,
    required this.banner,
    required this.members,
    required this.controlLine,
    required this.positionMs,
    required this.durationMs,
    required this.playing,
    required this.ended,
    required this.canSeek,
    required this.rateLabel,
    required this.buttons,
    required this.waiting,
    required this.asked,
    required this.explanation,
    required this.chip,
    required this.invite,
    required this.titles,
    this.titlesLine = '',
    this.hint,
    required this.chosen,
  });

  /// Whether the core shows a room at all, and whether this version
  /// knows what state it is in.
  final bool exists;
  final bool known;
  final String title;
  final String? chat;

  /// "Mira is hosting" or "You are hosting"; empty when nobody is said
  /// to be.
  final String hostLine;

  /// The state in a word or two ("In sync"), and with the audience
  /// ("In sync · 2 watching").  Never empty.
  final String status;
  final String statusLine;
  final Tone tone;

  /// What needs saying about the state, if anything does.
  final String? banner;
  final List<MemberView> members;

  /// "Mira controls playback"; empty outside a room.
  final String controlLine;

  /// The playhead to draw, within `[0, durationMs]`; null without one.
  final int? positionMs;
  final int? durationMs;

  /// Whether the picture moves on this device now, and whether the
  /// media has run out.
  final bool playing;
  final bool ended;

  /// Whether the seek bar can be dragged; otherwise it only shows.
  final bool canSeek;
  final String rateLabel;

  /// The actions offered, each one of the room's `controls`; or `host`
  /// with no room and a stream to host on, and `retry` where the core
  /// says it would be taken.
  final List<RoomButton> buttons;

  /// Whom an action under way waits for ("Waiting for Mira…"), or null.
  final String? waiting;

  /// "Mira asks for control", while she does and it is ours to give.
  final String? asked;
  final Explanation? explanation;

  /// What the title bar says of the room, or null where there is none
  /// to return to.
  final String? chip;

  /// The invitation to show in [chat]: what it says and its buttons.
  final ({String text, List<RoomButton> buttons})? invite;

  /// The titles to choose from, while one is being chosen, and what is
  /// said over them.
  final List<MediaTitle> titles;
  final String titlesLine;

  /// With a real core, in place of titles: how a room is hosted.
  final String? hint;
  final String? chosen;

  String get positionText => time(positionMs);
  String get durationText => time(durationMs);

  /// How far along the playhead is, from 0 to 1.
  double get fraction => switch ((positionMs, durationMs)) {
    (final p?, final d?) when d > 0 => (p / d).clamp(0.0, 1.0).toDouble(),
    _ => 0,
  };

  RoomButton? button(String op) {
    for (final b in buttons) {
      if (b.op == op) return b;
    }
    return null;
  }
}

/// Minutes and seconds, with hours once there are any: `12:48`.
String time(int? ms) {
  if (ms == null) return '--:--';
  final s = (ms < 0 ? 0 : ms) ~/ 1000;
  String two(int n) => n.toString().padLeft(2, '0');
  final h = s ~/ 3600, m = s % 3600 ~/ 60;
  return h > 0 ? '$h:${two(m)}:${two(s % 60)}' : '${two(m)}:${two(s % 60)}';
}

const Map<String, String> _statusNames = {
  'preview': 'Preview',
  'syncing': 'Syncing',
  'in_sync': 'In sync',
  'paused_here': 'Paused here',
  'interrupted': 'Interrupted',
  'ended': 'Ended',
  'dismissed': 'Preview hidden',
};

const String hostHint =
    'To watch a video together, choose "Watch together" on its file in '
    'this conversation. The file has to be on this device.';

/// The protocol carries integral milliseconds exactly, including on web.
bool validWatchLength(int ms) => ms > 0 && ms <= 9007199254740991;

/// A host names the 32-byte digest, never a path or a demo title.
final _fileId = RegExp(r'^blake3:[0-9a-f]{64}$');
bool validWatchMedia(String mediaId) => _fileId.hasMatch(mediaId);

/// What a title may not hold (`doc/watch.md`): controls, and what hides
/// or reorders text.
final RegExp _untitled = RegExp(
  r'[\u0000-\u001f\u007f-\u009f\u00ad\u061c\u200b\u200e\u200f'
  r'\u2028-\u202e\u2060\u2066-\u2069\ufeff]',
);

/// The title of a room over the file named [filename]: the name on one
/// line with nothing hidden in it, in at most 1024 bytes of UTF-8, and
/// never blank.
String watchTitle(String filename) {
  final clean = filename.replaceAll(_untitled, ' ').trim();
  if (clean.isEmpty) return 'Untitled video';
  if (utf8.encode(clean).length <= 1024) return clean;
  final out = StringBuffer();
  var bytes = 0;
  for (final rune in clean.runes) {
    final size = utf8.encode(String.fromCharCode(rune)).length;
    if (bytes + size > 1024) break;
    bytes += size;
    out.writeCharCode(rune);
  }
  return out.toString().trimRight();
}

/// Keep a General title's direction inside the title, not the adjacent
/// label or clock. The isolates are for display only, never for `host`.
String generalTitleLabel(String title) => '\u2068${watchTitle(title)}\u2069';

/// What each refusal means, and the action that leads on from it.
const Map<String, (String, String?)> _problems = {
  'busy': ('The last action is still under way.', 'escape'),
  'room_active': (
    'The other side still has a room. Ask them to dismiss or resume it.',
    'reopen',
  ),
  'disconnected': ('Watching together is not connected.', 'retry'),
  'interrupted': ('The connection to the room was lost.', 'resume'),
  'ended': ('That room has ended.', 'dismiss'),
  'no_session': ('That room is no longer there.', null),
  'wrong_session': ('That room is no longer there.', null),
  'not_joined': ('You are not in that room.', 'join'),
  'stale_revision': (
    'The room changed first. Try again if still needed.',
    null,
  ),
  'future_revision': (
    'The room changed first. Try again if still needed.',
    null,
  ),
  'stale_membership': (
    'The room changed first. Try again if still needed.',
    null,
  ),
  'stale_grant': ('Control changed hands first.', 'request'),
  'stale_request': ('The room changed first. Try again if still needed.', null),
  'stale_response': (
    'The room changed first. Try again if still needed.',
    null,
  ),
  'no_request': ('Nobody is asking for control any more.', null),
  'not_host': ('Only the host can do that.', null),
  'not_controller': ('Only whoever controls playback can do that.', 'request'),
  'not_allowed': ('You cannot watch together in this conversation.', null),
  'invalid_actor': ('You cannot watch together in this conversation.', null),
  'invalid_command': (
    'This version of Lalia sent something the room does '
        'not take.',
    null,
  ),
  'invalid_session': ('That title cannot be watched together.', null),
  'invalid_rate': ('That speed is not available.', null),
  'invalid_position': ('That is beyond the end. Seek back first.', null),
  'unsupported': ('The other side cannot do that yet.', null),
  'clock': (
    'Watching together lost track of time and must start '
        'again.',
    'escape',
  ),
  'exhausted': ('Watching together must start again.', 'escape'),
};

String _retryMessage(String code) => switch (code) {
  'unsupported' =>
    'The other side’s version of Lalia is too old to reconnect '
        'Watch together independently. Ask them to update Lalia. '
        'Chat and file sharing can continue.',
  'busy' => 'The other side is busy. Try again later.',
  'disconnected' =>
    'The connection was lost while reconnecting Watch together.',
  _ => 'Could not reconnect Watch together ($code).',
};

const Map<String, String> _labels = {
  'join': 'Join',
  'dismiss': 'Dismiss',
  'reopen': 'Reopen preview',
  'host': 'Watch something else',
  'resume': 'Resume',
  'pause_for_me': 'Pause for me',
  'rejoin': 'Rejoin',
  'leave': 'Leave',
  'play': 'Play for everyone',
  'pause': 'Pause for everyone',
  'set_rate': 'Speed',
  'grant': 'Give control',
  'decline': 'Decline',
  'release': 'Give control back',
  'reclaim': 'Take control back',
  'request': 'Request control',
  'cancel': 'Cancel request',
  'escape': 'Stop watching here',
  'retry': 'Retry connection',
  'abandon': 'Stop connecting',
};

String _rate(int milli) {
  final whole = milli ~/ 1000, rest = milli % 1000;
  final fraction = rest == 0
      ? ''
      : '.${rest.toString().padLeft(3, '0').replaceAll(RegExp(r'0+$'), '')}';
  return '$whole$fraction×';
}

/// What the panel shows for [ui] at [nowMs] on this device's clock.
///
/// [player] is what this device's player shows (`player.dart`), where
/// there can be one: then it is the player that says why a room is
/// still syncing.
RoomView watchView(WatchUi ui, {required int nowMs, PlayerView? player}) {
  final room = ui.room;
  final busy = ui.busy;
  final members = room?.members ?? const <WatchMember>[];
  String name(String? id) {
    if (id == null) return 'Someone';
    if (id == room?.me) return 'You';
    if (ui.networkNames case final names?) return names[id] ?? 'Unknown';
    for (final m in members) {
      if (m.id == id && m.label.isNotEmpty) return m.label;
    }
    // Whoever is not in the room has no label there; the stub of a
    // dismissed preview names its host by id alone.
    return id.length > 12 ? id.substring(0, 8) : _capital(id);
  }

  String verb(String? id, String they, String you) =>
      '${name(id)} ${id == room?.me ? you : they}';
  final other = name(
    room?.peer ??
        members.where((m) => !m.me).map((m) => m.id).firstOrNull ??
        room?.host,
  );

  RoomButton make(
    String op, {
    String? label,
    bool primary = false,
    String? member,
  }) => RoomButton(
    op,
    label ?? _labels[op] ?? op,
    // What waits for the other side waits; what is this device's
    // alone, and the way out, does not.
    enabled: !busy || op == 'escape' || _localOps.contains(op),
    primary: primary,
    member: member,
  );

  final status = room?.status ?? '';
  final failure = room?.error;
  final known =
      room == null || failure == null && _statusNames.containsKey(status);
  final baseline = ui.baseline;
  // The room may count this device as in sync when its player is no
  // longer in place: one that broke or was reloaded cannot be taken
  // back from the core.  This device does not say it of itself then.
  final shownStatus = status == 'in_sync' && player != null && !player.inPlace
      ? 'syncing'
      : status;
  final hostsHere = room != null && room.host != null && room.host == room.me;
  final solo = ui.network && (room?.solo ?? false);
  final localOnly = solo && room!.localOnly;
  final unavailable =
      localOnly && player != null && player.texture == null && !player.waiting;
  final joined = room?.joined ?? false;
  final ended = joined && !unavailable && (baseline?.endedAt(nowMs) ?? false);
  final shown = unavailable ? null : ui.scrub ?? baseline?.at(nowMs);
  final playing =
      joined &&
      !unavailable &&
      status != 'paused_here' &&
      (baseline?.playingAt(nowMs) ?? false);

  final rate = (room?.rateMilli ?? 1000).clamp(minRateMilli, maxRateMilli);
  final connecting = ui.stream == 'negotiating';
  // A room the other side hosted and may still be able to resume.
  final theirs = status == 'interrupted' && !hostsHere;
  final buttons = <RoomButton>[];
  if (room == null) {
    // The one action with no room to list it: hosting, while there is a
    // stream to host on; and asking for the stream where there is none.
    if (ui.simulated && ui.watches && ui.available && ui.browsing != null) {
      buttons.add(
        RoomButton(
          'host',
          'Watch together',
          enabled: !busy && ui.chosen != null,
          primary: true,
        ),
      );
    }
    if (ui.watches && !ui.available && ui.canRetry) {
      buttons.add(make('retry', primary: true));
    }
    // A stream being set up can be given up, room or no room.
    if (ui.watches && connecting) buttons.add(make('abandon'));
  } else {
    bool has(String op) {
      if (!room.allows(op)) return false;
      if (unavailable && op != 'leave' && op != 'escape') return false;
      if (localOnly && !room.localControl(op)) return false;
      if (!ui.network) return op != 'retry' || ui.canRetry;
      if (const {'retry', 'abandon', 'resume'}.contains(op)) return false;
      if (op == 'solo') return room.canContinue;
      if (!ui.available && !solo) {
        return const {'dismiss', 'leave', 'escape'}.contains(op);
      }
      if (status == 'preview') {
        return op == 'dismiss' ||
            op == 'next_invitation' && room.invitationsWaiting > 0 ||
            op == 'escape' ||
            op == 'join' && generalMedia(room.mediaId ?? '');
      }
      if (status == 'dismissed') return op == 'reopen' || op == 'escape';
      if (status == 'interrupted') {
        return op == 'host' || op == 'dismiss' || op == 'escape';
      }
      return true;
    }

    void offer(String op, {String? label, bool primary = false}) {
      if (has(op)) buttons.add(make(op, label: label, primary: primary));
    }

    if (!known) {
      // A state this version does not know: only the ways out.
      for (final op in const [
        'leave', 'dismiss', 'escape', 'retry', 'abandon', //
      ]) {
        offer(op);
      }
    } else if (ui.browsing != null && has('host')) {
      if (ui.simulated) {
        buttons.add(
          RoomButton(
            'host',
            theirs ? 'Offer to host' : 'Watch together',
            enabled: !busy && ui.chosen != null,
            primary: true,
          ),
        );
      }
      offer('dismiss');
      if (busy) offer('escape');
    } else {
      final join = room.reason == 'left' ? 'Join again' : 'Join';
      offer(
        'join',
        label: ui.streaming ? '$join and stream' : join,
        primary: true,
      );
      offer('reopen', primary: true);
      if (ui.network && status == 'preview') {
        offer(
          'next_invitation',
          label: 'Next invitation (${room.invitationsWaiting} more)',
        );
      }
      offer('resume', primary: true);
      if (ui.network && room.canContinue && generalMedia(room.mediaId ?? '')) {
        offer('solo', label: 'Continue on my own', primary: true);
        offer('rehost', label: 'Start a watch party');
      }
      // Where the media has run out there is nothing to play or pause,
      // whatever the last snapshot offered.
      if (!ended) {
        offer('play', label: solo ? 'Play' : null);
        offer('pause', label: solo ? 'Pause' : null);
      }
      if (has('set_rate')) {
        buttons.add(make('set_rate', label: 'Speed ${_rate(rate)}'));
      }
      offer('pause_for_me');
      offer('rejoin', primary: true);
      if (ui.network) {
        for (final m in members) {
          if (!m.requesting || m.id == room.me || !isEndpointId(m.id)) continue;
          if (has('grant')) {
            buttons.add(
              make(
                'grant',
                label: 'Give control to ${name(m.id)}',
                member: m.id,
                primary: true,
              ),
            );
          }
          if (has('decline')) {
            buttons.add(
              make('decline', label: 'Decline ${name(m.id)}', member: m.id),
            );
          }
        }
      } else {
        offer('grant', primary: true);
        offer('decline');
      }
      offer('request');
      offer('cancel');
      offer('release');
      offer('reclaim');
      // Hosting is an offer: the other side may still have the room it
      // hosted, and then it is asked, not replaced.  It is made only in
      // a chat the core lists for it, whatever the room there allows.
      if (ui.simulated ? ui.hostsIn(room.chat) : ui.canHostIn(room.chat)) {
        offer(
          'host',
          label: ui.network && status == 'interrupted'
              ? 'Host a new room'
              : theirs
              ? 'Offer to host'
              : status == 'interrupted'
              ? 'Host again'
              : null,
        );
      }
      offer('retry');
      offer('abandon');
      offer(
        'leave',
        label: solo
            ? 'Stop watching'
            : hostsHere
            ? 'End for everyone'
            : null,
      );
      // Putting away one's own interrupted room gives up resuming it.
      offer(
        'dismiss',
        label: room.canContinue && room.invitationsWaiting > 0
            ? 'Leave this video and view invitation'
            : status == 'interrupted' && hostsHere
            ? 'Discard room'
            : null,
      );
      // The way out that asks nobody: where waiting, where the room
      // cannot be left properly, and where the view itself failed.
      if (busy ||
          joined && !has('leave') ||
          ui.network && status == 'dismissed') {
        offer('escape');
      }
    }
  }

  final watching = members.length;
  final statusName = room == null
      ? (!ui.watches
            ? 'Not available'
            : ui.available
            ? 'No room'
            : connecting
            ? 'Connecting'
            : 'Not connected')
      : failure != null || unavailable
      ? 'Stopped'
      : solo
      ? 'Watching on your own'
      : _statusNames[shownStatus] ?? 'Update Lalia';
  final roomBanner = switch (shownStatus) {
    _ when room == null =>
      !ui.watches
          ? 'This core cannot watch together.'
          : ui.available
          ? null
          : connecting
          ? 'Connecting for watching together…'
          : 'Watching together is not connected.',
    _ when failure != null =>
      'Watching together stopped (${_problems[failure]?.$1 ?? failure}).',
    _ when !known =>
      'Update Lalia to continue: this room is in a state '
          'this version does not know.',
    'preview' when ui.network && room.reason == 'left' =>
      'You left. ${verb(room.host, 'is', 'are')} still hosting.',
    'preview' when room.reason == 'left' =>
      'You left. $other ${other == 'You' ? 'are' : 'is'} still watching.',
    _ when localOnly =>
      'Access ended. This player will only use video already on this device.',
    'syncing' when solo => null,
    'syncing' =>
      ui.simulated
          ? 'Syncing to the group…'
          : player == null
          ? 'No player on this device yet: the others are not told '
                'that it is in sync.'
          : player.unsynced ?? 'Syncing to the group…',
    'paused_here' => 'Paused here. The group continues.',
    'interrupted' when ui.network && hostsHere =>
      'The room disconnected. Host a new room to invite everyone again.',
    'interrupted' when ui.network && buttons.any((b) => b.op == 'host') =>
      'Lost connection to the host. Host a new room or wait for an invitation to join.',
    'interrupted' when ui.network =>
      'Lost connection to the host. Wait for a new invitation, then choose Join.',
    'interrupted' when room.peerWantsToHost =>
      '$other wants to host. Resume your room, or dismiss it and ask '
          '$other to offer again.',
    'interrupted' =>
      '${room.reason == 'peer_escaped' ? '$other stopped watching.' : 'The connection was lost.'}'
          ' The room is paused'
          '${room.allows('resume')
              ? ' and can be resumed.'
              : connecting
              ? ' while it is connecting again.'
              : room.online || ui.retryError != null
              ? '.'
              : ' until it is back.'}',
    'ended' when ui.network && room.canContinue && shown != null =>
      '${verb(room.host, 'ended', 'ended')} the party at ${time(shown)}.'
          '${buttons.any((b) => b.op == 'rehost') ? ' A new party starts paused here in the same channel.' : ''}',
    'ended' => switch (room.reason) {
      'host_left' => '${verb(room.host, 'ended', 'ended')} the room.',
      null => 'The room has ended.',
      final reason => 'The room has ended ($reason).',
    },
    'dismissed' => 'You put this preview away.',
    _ when ended =>
      room.canControl ? 'The end. Seek back to watch again.' : 'The end.',
    _ => null,
  };
  final banner = switch (ui.retryError) {
    null => roomBanner,
    final code => [
      if (room != null) ?roomBanner,
      _retryMessage(code),
    ].join(' '),
  };
  final tone = switch (shownStatus) {
    _ when room == null =>
      ui.watches && !ui.available ? Tone.attention : Tone.plain,
    _ when failure != null || unavailable => Tone.problem,
    _ when !known => Tone.attention,
    'in_sync' => Tone.good,
    'paused_here' || 'interrupted' => Tone.attention,
    _ => Tone.plain,
  };

  final problem = ui.problem;
  Explanation? explanation;
  if (problem != null) {
    final (text, way) = switch ((problem.code, problem.op)) {
      (final code, null) => (_retryMessage(code), 'retry'),
      ('busy', 'retry') when connecting => (
        'Watch together is already connecting.',
        'abandon',
      ),
      _ =>
        _problems[problem.code] ??
            ('That did not work (${problem.code}).', null),
    };
    final recovery = way == null ? null : buttons.where((b) => b.op == way);
    explanation = Explanation(text, recovery?.firstOrNull);
  }

  final title = switch (room?.title) {
    null => room == null ? '' : 'Watch together',
    final title => ui.network ? generalTitleLabel(title) : title,
  };
  final choosing =
      ui.browsing != null &&
      (room == null
          ? ui.watches && ui.available
          : known && room.allows('host'));
  final invitable = status == 'preview' || status == 'dismissed';
  return RoomView(
    exists: room != null,
    known: known,
    title: title,
    chat: room?.chat,
    hostLine:
        solo ||
            room?.host == null ||
            ui.network && (status == 'ended' || status == 'interrupted')
        ? ''
        : verb(room?.host, 'is hosting', 'are hosting'),
    status: statusName,
    statusLine: !solo && watching > 0 && failure == null
        ? '$statusName · $watching watching'
        : statusName,
    tone: tone,
    banner: banner,
    members: [
      if (!solo)
        for (final m in members)
          MemberView(m.id, !ui.network && m.me ? 'You' : name(m.id), [
            if (ui.network ? m.id == room?.host : m.host) 'host',
            if (m.id == room?.controller) 'controls playback',
            if (m.requesting) 'asks for control',
            if ((ui.network ? m.id == room?.me : m.me) && joined)
              statusName.toLowerCase(),
          ]),
    ],
    controlLine: switch (solo ? null : room?.controller) {
      null => '',
      final id when ui.network && joined && id != room?.me =>
        'Only ${name(id)} can change playback for everyone.',
      final id => verb(id, 'controls playback', 'control playback'),
    },
    positionMs: shown,
    durationMs: room?.durationMs,
    playing: playing,
    ended: ended,
    canSeek:
        known &&
        !unavailable &&
        !busy &&
        (!ui.network || solo || ui.available && joined) &&
        (room?.allows('seek') ?? false),
    rateLabel: _rate(rate),
    buttons: List.unmodifiable(buttons),
    waiting: busy
        ? (ui.network ? 'Waiting for the room…' : 'Waiting for $other…')
        : null,
    asked:
        !ui.network &&
            room != null &&
            room.peerRequesting &&
            room.allows('grant')
        ? '$other asks for control.'
        : null,
    explanation: explanation,
    chip: room == null || invitable
        ? null
        : '${title.isEmpty ? 'Watch together' : title} · $statusName',
    invite: room == null || !invitable || !known
        ? null
        : (
            text:
                '${verb(room.host, 'is', 'are')} ${ui.network ? 'hosting' : 'watching'} '
                '${title.isEmpty ? 'something' : title}'
                '${shown == null ? '' : ' · ${time(shown)}'}',
            buttons: [
              for (final b in buttons)
                if (const {
                  'join',
                  'reopen',
                  'dismiss',
                  'next_invitation',
                }.contains(b.op))
                  b,
            ],
          ),
    // The collection is a sample, and the simulator's alone: with a
    // real core what is watched is a file, chosen at its card.
    titles: choosing && ui.simulated ? mediaCollection : const [],
    titlesLine: 'Choose what to watch together',
    hint: !ui.canHostIn(ui.browsing)
        ? null
        : ui.streaming
        ? 'Choose “Stream together” on a video in this channel to preview it '
              'without downloading the whole file first.'
        : hostHint,
    chosen: ui.chosen,
  );
}

String _capital(String id) =>
    id.isEmpty ? id : id[0].toUpperCase() + id.substring(1);
