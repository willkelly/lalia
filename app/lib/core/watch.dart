/// What the core says about watching together (`doc/watch.md`): the room
/// view each snapshot carries as `watch`, and how a playhead is projected
/// from it between snapshots.
///
/// Decoding keeps what it does not know.  A view is kept as the JSON it
/// came as, so that a field or a status a newer core adds survives a
/// round trip; a field this app reads must be of its type, and a view
/// with one of the statuses known here must have every field promised
/// for it, or decoding fails.
library;

T _as<T>(Object? value, String what) => value is T
    ? value
    : throw FormatException('$what is ${value.runtimeType}, not $T');

T? _opt<T extends Object>(Map<String, Object?> j, String key) =>
    j[key] == null ? null : _as<T>(j[key], 'watch.$key');

/// The statuses of a view that has a player: every field of a full view
/// is promised for these.
const Set<String> playerStatuses = {
  'preview',
  'syncing',
  'in_sync',
  'paused_here',
  'interrupted',
  'ended',
};

/// The statuses in which this device is in the room.
const Set<String> joinedStatuses = {'syncing', 'in_sync', 'paused_here'};

/// Someone in the room.
class WatchMember {
  const WatchMember({
    required this.id,
    required this.label,
    required this.me,
    required this.host,
    required this.requesting,
  });

  /// The endpoint id commands name; [label] is only for display.
  final String id;
  final String label;
  final bool me;
  final bool host;

  /// Whether this member is asking for control.
  final bool requesting;

  factory WatchMember.fromJson(Map<String, Object?> j) => WatchMember(
    id: _as<String>(j['id'], 'watch member id'),
    label: _opt<String>(j, 'label') ?? '',
    me: _opt<bool>(j, 'me') ?? false,
    host: _opt<bool>(j, 'host') ?? false,
    requesting: _opt<bool>(j, 'requesting') ?? false,
  );
}

/// The `watch` of a snapshot: a room, the stub of a dismissed one, or a
/// view the core could not make (`error`).
class WatchRoom {
  WatchRoom._(this.json, this.members, this.controls);

  /// The view as the core sent it, unknown fields included.
  final Map<String, Object?> json;
  final List<WatchMember> members;

  /// The actions the core will take now, by name.  Names this app does
  /// not know are kept and offered nowhere.
  final List<String> controls;

  /// Why the core could not make a view (`clock`), or null when it did.
  String? get error => _opt<String>(json, 'error');

  /// `preview`, `syncing`, `in_sync`, `paused_here`, `interrupted`,
  /// `ended` or `dismissed`; another value is kept, and the empty string
  /// stands for a view that has only an [error].
  String get status => _opt<String>(json, 'status') ?? '';

  /// `left`, `disconnected`, `host_left`, null, or one kept as it came.
  String? get reason => _opt<String>(json, 'reason');
  String? get session => _opt<String>(json, 'session');
  int? get revision => _opt<int>(json, 'revision');

  /// Whether a command of ours awaits the other side's answer.
  bool get pending => _opt<bool>(json, 'pending') ?? false;
  bool get online => _opt<bool>(json, 'online') ?? false;
  bool get solo => json['solo'] == true && joined && me != null && host == me;
  bool get localOnly => solo && json['local_only'] == true;
  bool localControl(String op) =>
      localOnly &&
      const {
        'ready',
        'play',
        'pause',
        'seek',
        'set_rate',
        'leave',
        'escape',
      }.contains(op);
  int get invitationsWaiting => _opt<int>(json, 'invitations_waiting') ?? 0;

  /// Only the core can tell a former guest from a preview after the host
  /// clears the roster. The final group position is frozen, even for a
  /// guest who had paused privately.
  bool get canContinue =>
      status == 'ended' &&
      reason == 'host_left' &&
      !playing &&
      me != null &&
      host != null &&
      host != me &&
      allows('solo');
  String? get chat => _opt<String>(json, 'chat');
  String? get mediaId => _opt<String>(json, 'media_id');
  String? get title => _opt<String>(json, 'title');
  int? get durationMs => _opt<int>(json, 'duration_ms');
  String? get me => _opt<String>(json, 'me');
  String? get host => _opt<String>(json, 'host');
  String? get peer => _opt<String>(json, 'peer');
  String? get controller => _opt<String>(json, 'controller');
  bool get canControl => _opt<bool>(json, 'can_control') ?? false;
  bool get requesting => _opt<bool>(json, 'requesting') ?? false;
  bool get peerRequesting => _opt<bool>(json, 'peer_requesting') ?? false;

  /// Whether the other side has offered to host over this room, which
  /// only this side can give up; an older core does not say.
  bool get peerWantsToHost => _opt<bool>(json, 'peer_wants_to_host') ?? false;

  /// The token to answer `ready` with once a player has loaded.
  String? get target => _opt<String>(json, 'target');

  /// Where this device's player belongs, where the group is, whether
  /// the group plays and how fast (1000 is normal), all as of
  /// [asOfMs] on the core's own clock, which is no clock of ours.
  int? get positionMs => _opt<int>(json, 'position_ms');
  int? get groupPositionMs => _opt<int>(json, 'group_position_ms');

  /// Original position of this moving target, before clock projection.
  /// Without this optional hint use the current position as usual.
  int? get playFromMs => switch (json['play_from_ms']) {
    final int start when start >= 0 && start <= (groupPositionMs ?? -1) =>
      start,
    _ => null,
  };
  bool get playing => _opt<bool>(json, 'playing') ?? false;
  int get rateMilli => _opt<int>(json, 'rate_milli') ?? 1000;
  int? get asOfMs => _opt<int>(json, 'as_of_ms');

  /// Whether the group has reached the end of the media.
  bool get endedAtEnd => _opt<bool>(json, 'ended_at_end') ?? false;

  /// Whether this device is in the room: a room there is to leave.
  bool get joined => joinedStatuses.contains(status);

  bool allows(String control) => controls.contains(control);

  factory WatchRoom.fromJson(Map<String, Object?> j) {
    final room = WatchRoom._(
      Map.unmodifiable(j),
      List.unmodifiable([
        for (final m in _opt<List<Object?>>(j, 'members') ?? const [])
          WatchMember.fromJson(_as<Map<String, Object?>>(m, 'watch member')),
      ]),
      List.unmodifiable([
        for (final c in _opt<List<Object?>>(j, 'controls') ?? const [])
          _as<String>(c, 'watch control'),
      ]),
    );
    // Read every field once, so that one of the wrong type is refused
    // here and not when something is drawn.
    final read = [
      room.error, room.reason, room.session, room.revision, room.pending, //
      room.online, room.chat, room.mediaId, room.title, room.durationMs,
      room.me, room.host, room.peer, room.controller, room.canControl,
      room.requesting, room.peerRequesting, room.peerWantsToHost, //
      room.target, room.positionMs,
      room.groupPositionMs, room.playing, room.rateMilli, room.asOfMs,
      room.endedAtEnd,
    ];
    assert(read.isNotEmpty);
    if (room.error == null) _as<String>(j['status'], 'watch.status');
    final promised = switch (room.status) {
      _ when room.error != null => const <String>[],
      'dismissed' => const ['session', 'chat', 'controls'],
      final s when playerStatuses.contains(s) => const [
        'session', 'revision', 'pending', 'online', 'chat', 'title', //
        'duration_ms', 'me', 'host', 'members', 'controls', 'position_ms',
        'group_position_ms', 'playing', 'rate_milli', 'as_of_ms',
      ],
      _ => const <String>[],
    };
    for (final key in promised) {
      if (j[key] == null) throw FormatException('watch.$key is missing');
    }
    for (final key in const [
      'duration_ms', 'position_ms', 'group_position_ms', 'as_of_ms', //
      'revision', 'rate_milli',
    ]) {
      if ((_opt<int>(j, key) ?? 0) < 0) {
        throw FormatException('watch.$key is negative');
      }
    }
    return room;
  }

  Map<String, Object?> toJson() => json;
}

/// How far media moves in [elapsedMs] at [rateMilli] thousandths of
/// normal speed, rounded down; exact however large the numbers.
int mediaAdvance(int elapsedMs, int rateMilli) {
  final moved =
      BigInt.from(elapsedMs) * BigInt.from(rateMilli) ~/ BigInt.from(1000);
  return moved.isValidInt ? moved.toInt() : _farthest;
}

/// Further than any media is long: 2⁵³−1, the most the protocol counts.
const int _farthest = 9007199254740991;

/// A sample of a playhead: where it was at [atMs] on some clock, and
/// how it moves from there.
class Playhead {
  const Playhead({
    required this.positionMs,
    required this.durationMs,
    required this.playing,
    required this.rateMilli,
    required this.atMs,
  });

  final int positionMs;
  final int durationMs;
  final bool playing;
  final int rateMilli;
  final int atMs;

  /// Where the playhead is at [nowMs] on the clock of [atMs]:
  /// `min(duration, position + floor(elapsed * rate / 1000))` while
  /// playing, as `doc/watch.md` has it, and [positionMs] while not.  It
  /// never leaves `[0, durationMs]`, never passes the end and never
  /// moves backwards as [nowMs] grows; a [nowMs] before [atMs] is [atMs].
  int at(int nowMs) {
    final duration = durationMs < 0 ? 0 : durationMs;
    final start = positionMs.clamp(0, duration);
    if (!playing || nowMs <= atMs || rateMilli <= 0) return start;
    final left = duration - start;
    final moved = mediaAdvance(nowMs - atMs, rateMilli);
    return moved >= left ? duration : start + moved;
  }

  /// Whether the playhead has reached the end by [nowMs].
  bool endedAt(int nowMs) => at(nowMs) >= durationMs;
}
