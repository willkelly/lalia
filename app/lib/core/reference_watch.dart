/// Watching together as the `lalia-core` simulator has it
/// (`doc/sim-watch.md`): the local viewer and Mira, each with the
/// coordinator of `doc/watch.md`, joined by a stream with no delay and
/// driven by one clock that only `watch_advance` moves.
///
/// A mirror of `backend/core/src/watch.rs` (the room), `backend/src/
/// watch.rs` (the coordinator) and `backend/src/simulator/watch.rs`, kept
/// in their shape so that the two can be read side by side.  What the
/// stream's delay would need (a clock estimate, a command still under
/// way when the next one comes) is left out: here a request and its
/// answer are one step.
library;

import 'dart:convert';

import 'protocol.dart';

/// The other viewer, and the most a clock or a length may count to.
const String watchPeer = 'mira';
const int _maxExact = 9007199254740991;

/// A refusal, by the code the core answers with.
class WatchRefusal implements Exception {
  const WatchRefusal(this.code);
  final String code;

  @override
  String toString() => code;
}

Never _refuse(String code) => throw WatchRefusal(code);

/// Rust's `char::is_whitespace`, and a byte order mark.
final RegExp _notBlank = RegExp(
  r'[^\t-\r \x85\xA0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000\ufeff]',
);
bool _blank(String text) => !_notBlank.hasMatch(text);

/// What a title may not hold: controls, and what hides or reorders text.
final RegExp _unprintable = RegExp(
  r'[\u0000-\u001f\u007f-\u009f\u00ad\u061c\u200b\u200e\u200f'
  r'\u2028-\u202e\u2060\u2066-\u2069\ufeff]',
);

int _bytes(String text) => utf8.encode(text).length;

class _Playback {
  const _Playback(this.positionMs, this.rateMilli, this.playing, this.asOfMs);
  final int positionMs;
  final int rateMilli;
  final bool playing;
  final int asOfMs;

  bool same(_Playback o) =>
      positionMs == o.positionMs &&
      rateMilli == o.rateMilli &&
      playing == o.playing &&
      asOfMs == o.asOfMs;
}

class _Member {
  _Member(this.instance, this.lastSeq, {this.requesting = false});
  final int instance;
  int lastSeq;
  bool requesting;

  _Member copy() => _Member(instance, lastSeq, requesting: requesting);
}

enum _Phase { active, interrupted, ended }

/// A command to the room, with what it was decided on.
class _Input {
  const _Input({
    required this.session,
    required this.instance,
    required this.seq,
    required this.grant,
    required this.seen,
    required this.op,
    this.member,
    this.value,
  });

  final String session;
  final int? instance;
  final int seq;
  final int grant;
  final int seen;
  final String op;

  /// Whom `grant` and `decline` answer, and the position or rate of
  /// `seek` and `set_rate`.
  final String? member;
  final int? value;

  bool same(_Input o) =>
      session == o.session &&
      instance == o.instance &&
      seq == o.seq &&
      grant == o.grant &&
      seen == o.seen &&
      op == o.op &&
      member == o.member &&
      value == o.value;
}

/// The room both sides replay: `Session` in the core.
class _Session {
  _Session(
    this.session,
    this.host,
    this.mediaId,
    this.title,
    this.durationMs,
    int nowMs,
  ) : controller = host,
      playback = _Playback(0, 1000, false, nowMs),
      lastMs = nowMs {
    if (durationMs == 0 ||
        _unprintable.hasMatch(title) ||
        [session, host, mediaId, title].any(_blank)) {
      _refuse('invalid_session');
    }
    members[host] = _Member(0, 0);
  }

  final String session;
  final String host;
  final String mediaId;
  final String title;
  final int durationMs;
  int revision = 0;
  final Map<String, _Member> members = {};
  _Phase phase = _Phase.active;

  /// Who controls playback while the room is active.
  String controller;
  int grant = 0;
  _Playback playback;
  int playbackRevision = 0;
  String? guest;
  int lastMs;
  int lastInstance = 0;

  /// The revision at which each member last came, went or changed what
  /// it asks for: an answer decided before that is not for it.
  final Map<String, int> participation = {};
  _Input? lastTransfer;

  _Session copy() {
    final s =
        _Session(session, host, mediaId, title, durationMs, playback.asOfMs)
          ..revision = revision
          ..phase = phase
          ..controller = controller
          ..grant = grant
          ..playback = playback
          ..playbackRevision = playbackRevision
          ..guest = guest
          ..lastMs = lastMs
          ..lastInstance = lastInstance
          ..lastTransfer = lastTransfer;
    s.members
      ..clear()
      ..addAll({for (final e in members.entries) e.key: e.value.copy()});
    s.participation.addAll(participation);
    return s;
  }

  /// The members in the order the core lists them: by id.
  List<String> get ids => members.keys.toList()..sort();

  bool canControl(String actor) =>
      phase == _Phase.active && controller == actor;

  _Playback playbackAt(int nowMs) {
    if (nowMs < playback.asOfMs) _refuse('clock');
    final p = playback;
    if (!p.playing) return _Playback(p.positionMs, p.rateMilli, false, nowMs);
    final position =
        BigInt.from(p.positionMs) +
        BigInt.from(nowMs - p.asOfMs) *
            BigInt.from(p.rateMilli) ~/
            BigInt.from(1000);
    final end = BigInt.from(durationMs);
    return _Playback(
      position < end ? position.toInt() : durationMs,
      p.rateMilli,
      position < end,
      nowMs,
    );
  }

  _Input input(String actor, String op, {String? member, int? value}) {
    final m = members[actor];
    return _Input(
      session: session,
      instance: m?.instance,
      seq: m == null ? 0 : m.lastSeq + 1,
      grant: grant,
      seen: revision,
      op: op,
      member: member,
      value: value,
    );
  }

  /// Binds the room to one chat of the pair [local] and [remote], who
  /// may watch in [allowed].
  void pair(String local, String remote, String chat, Set<String> allowed) {
    final other = host == local
        ? remote
        : host == remote
        ? local
        : _refuse('invalid_actor');
    if (!allowed.contains(chat) || revision != 0 || host == other) {
      _refuse('not_allowed');
    }
    guest = other;
  }

  /// The same media under a new name, paused where this one stopped.
  _Session resume(String actor, String next, int nowMs) {
    if (actor != host) _refuse('not_host');
    if (phase != _Phase.interrupted || next == session) {
      _refuse('invalid_session');
    }
    return _Session(next, actor, mediaId, title, durationMs, nowMs)
      ..guest = guest
      ..startAt(playback.positionMs, playback.rateMilli);
  }

  void startAt(int positionMs, int rateMilli) {
    if (revision != 0) _refuse('invalid_session');
    if (positionMs > durationMs) _refuse('invalid_position');
    if (rateMilli < 250 || rateMilli > 4000) _refuse('invalid_rate');
    playback = _Playback(positionMs, rateMilli, false, playback.asOfMs);
  }

  /// The host's connection went: the room stops where it is.
  void disconnect(int nowMs) => apply(
    host,
    _Input(
      session: session,
      instance: members[host]!.instance,
      seq: 0,
      grant: 0,
      seen: 0,
      op: 'leave',
    ),
    nowMs,
    disconnect: true,
  );

  /// Whether [input] changed the room; false for one that was already
  /// applied or has been overtaken.
  bool apply(String actor, _Input input, int nowMs, {bool disconnect = false}) {
    final op = input.op;
    if (input.session != session) _refuse('wrong_session');
    if (_blank(actor)) _refuse('invalid_actor');
    if (actor != host && guest != null && guest != actor) {
      _refuse('not_allowed');
    }
    if (input.seen > revision) _refuse('future_revision');
    if (nowMs < lastMs) _refuse('clock');
    final member = members[actor];
    if (op == 'leave' && member == null) return false;
    if (phase == _Phase.ended) _refuse('ended');
    if (phase == _Phase.interrupted) _refuse('interrupted');
    if (op != 'join') {
      if (member == null) _refuse('not_joined');
      if (input.instance != member.instance) _refuse('stale_membership');
      if (!const {'leave', 'request', 'cancel'}.contains(op) &&
          input.grant != grant) {
        if (lastTransfer?.same(input) ?? false) return false;
        _refuse('stale_grant');
      }
      if (!disconnect && input.seq <= member.lastSeq) return false;
    }
    final next = revision + 1;
    final controls = canControl(actor);
    bool superseded(String name) => (participation[name] ?? -1) > input.seen;
    String? transfer;
    switch (op) {
      case 'join':
        if (member != null || superseded(actor)) return false;
        if (input.instance != null) _refuse('stale_membership');
        lastInstance += 1;
        members[actor] = _Member(lastInstance, input.seq);
        participation[actor] = next;
      case 'leave':
        if (actor == host) {
          final p = playbackAt(nowMs);
          playback = _Playback(p.positionMs, p.rateMilli, false, p.asOfMs);
          playbackRevision = next;
          phase = disconnect ? _Phase.interrupted : _Phase.ended;
          members.clear();
        } else {
          members.remove(actor);
          participation[actor] = next;
          if (controls) transfer = host;
        }
      case 'request' || 'cancel':
        final want = op == 'request';
        if (controls || input.grant != grant) return false;
        if (member!.requesting != want) {
          member.requesting = want;
          participation[actor] = next;
        }
      case 'reclaim':
        if (actor != host) _refuse('not_host');
        if (controls) return false;
        transfer = host;
      case _ when !controls:
        _refuse('not_controller');
      case 'release':
        if (actor == host) return false;
        transfer = host;
      case 'grant' || 'decline':
        final whom = input.member!;
        if (superseded(whom)) return false;
        final target = members[whom];
        if (target == null || !target.requesting) _refuse('no_request');
        if (op == 'grant') {
          transfer = whom;
        } else {
          target.requesting = false;
          participation[whom] = next;
        }
      default:
        final before = playbackAt(nowMs);
        var p = before;
        switch (op) {
          case 'play':
            if (p.positionMs == durationMs) _refuse('invalid_position');
            p = _Playback(p.positionMs, p.rateMilli, true, p.asOfMs);
          case 'pause':
            p = _Playback(p.positionMs, p.rateMilli, false, p.asOfMs);
          case 'set_rate':
            final rate = input.value!;
            if (rate < 250 || rate > 4000) _refuse('invalid_rate');
            p = _Playback(p.positionMs, rate, p.playing, p.asOfMs);
          case 'seek':
            final to = input.value!;
            if (to > durationMs) _refuse('invalid_position');
            p = _Playback(to, p.rateMilli, p.playing && to < durationMs, nowMs);
        }
        // A change is one against the room as projected to now: play
        // while playing changes nothing, and neither does a seek to
        // where the playhead already is.
        if (!p.same(before)) {
          playback = p;
          playbackRevision = next;
        }
    }
    members[actor]?.lastSeq = input.seq;
    if (transfer != null) {
      if (phase == _Phase.active) participation[controller] = next;
      members[transfer]!.requesting = false;
      participation[transfer] = next;
      controller = transfer;
      grant += 1;
      lastTransfer = input;
    }
    revision = next;
    lastMs = nowMs;
    return true;
  }
}

/// One side's room with what only that side knows: `Room` and `Viewer`.
class _Room {
  _Room(this.chat, this.session);

  final String chat;
  _Session session;

  /// The private pause and the target reported ready, each with the
  /// session and visit it belongs to.
  ({String session, int instance, int position})? paused;
  ({String session, int instance, int revision})? ready;
  int targetEpoch = 0;
  bool dismissed = false;

  /// Whether this side left of its own accord.
  bool left = false;

  /// Whether the other side said it was stopping, when the room was
  /// interrupted; and whether, since then, it has offered to host over
  /// the room this side can still resume.
  bool peerEscaped = false;
  bool peerWantsToHost = false;

  /// `preview`, `syncing`, `in_sync`, `paused_here`, `interrupted` or
  /// `ended`.
  String status(String actor) {
    final s = session;
    if (s.phase == _Phase.interrupted) return 'interrupted';
    if (s.phase == _Phase.ended) return 'ended';
    final member = s.members[actor];
    if (member == null) return 'preview';
    final p = paused, r = ready;
    if (p != null && p.session == s.session && p.instance == member.instance) {
      return 'paused_here';
    }
    return r != null &&
            r.session == s.session &&
            r.instance == member.instance &&
            r.revision == s.playbackRevision
        ? 'in_sync'
        : 'syncing';
  }

  String? target(String local) {
    final visit = session.members[local]?.instance;
    return visit == null
        ? null
        : '$visit:${session.playbackRevision}:$targetEpoch';
  }

  /// Stops the room where it is, as a lost connection does.
  void interrupt(int nowMs) {
    peerWantsToHost = false;
    if (session.members.containsKey(session.host)) session.disconnect(nowMs);
  }

  /// Applies an input both sides must apply alike.
  void apply(String actor, _Input input, int hostMs) {
    if (input.session != session.session) _refuse('wrong_session');
    if (input.seen != session.revision) _refuse('stale_revision');
    if (!session.apply(actor, input, hostMs)) _refuse('stale_request');
  }
}

/// What one side sends the other.
sealed class _Request {}

class _Offer extends _Request {
  _Offer(this.session, this.media, this.positionMs, this.rateMilli);
  final String session;
  final ({String chat, String mediaId, String title, int durationMs}) media;
  final int positionMs;
  final int rateMilli;
}

/// A change the host has made, for the guest to replay.
class _Push extends _Request {
  _Push(this.input);
  final _Input input;
}

/// A change the guest asks the host to make.
class _Apply extends _Request {
  _Apply(this.input);
  final _Input input;
}

/// What a command did besides changing the room.
enum _Reset { escape, abandon, retry }

/// One side of the pair: `Coordinator` in the driver.
class _Coordinator {
  _Coordinator(this.local, this.remote, this.label, this.boot, this.chats);

  final String local;
  final String remote;

  /// What this side calls the other.
  final String label;

  /// The process nonce session ids start with, as hex.
  final String boot;
  final Set<String> chats;
  _Room? room;
  int sent = 0;
  int received = 0;

  _Room _newRoom(
    String id,
    String host,
    ({String chat, String mediaId, String title, int durationMs}) media,
    int hostMs,
  ) {
    if (media.durationMs > _maxExact ||
        hostMs > _maxExact ||
        _bytes(media.mediaId) > 1024 ||
        _bytes(media.title) > 1024 ||
        _bytes(id) > 128) {
      _refuse('invalid_session');
    }
    final session = _Session(
      id,
      host,
      media.mediaId,
      media.title,
      media.durationMs,
      hostMs,
    )..pair(local, remote, media.chat, chats);
    return _Room(media.chat, session);
  }

  void _available() {
    if (room?.session.phase == _Phase.active) _refuse('room_active');
  }

  /// The connection went.
  void disconnect(int nowMs) {
    received = 0;
    room?.interrupt(nowMs);
  }

  /// The other side gave the connection up, and said so.  An earlier
  /// interruption keeps its own reason.
  void peerEscaped(int nowMs) {
    final room = this.room;
    if (room != null && room.session.phase == _Phase.active) {
      room.peerEscaped = true;
    }
    disconnect(nowMs);
  }

  /// Carries out the local command [c], with [exchange] to put a
  /// request to the other side and hear its refusal as a
  /// [WatchRefusal].
  _Reset? command(
    Map<String, Object?> c,
    String stream,
    int nowMs,
    void Function(int id, _Request request) exchange,
  ) {
    final action = _Action.parse(c['action']);
    final op = action.op;
    if (op == 'abandon') {
      if (stream != 'negotiating') _refuse('busy');
      return _Reset.abandon;
    }
    if (op == 'retry') {
      if (stream != 'offline') _refuse('busy');
      return _Reset.retry;
    }
    final network = !_Action.local.contains(op);
    if (network && stream != 'ready') _refuse('disconnected');
    final id = sent + 1;
    final name = '$boot-$id';
    final media = action.media;
    if (media != null) {
      _available();
      final before = this.room;
      final next = _newRoom(name, local, media, nowMs);
      this.room = next;
      sent = id;
      try {
        exchange(id, _Offer(name, media, 0, 1000));
      } on WatchRefusal {
        this.room = before;
        rethrow;
      }
      return null;
    }
    final room = this.room;
    if (room == null ||
        room.dismissed && !const {'reopen', 'escape'}.contains(op)) {
      _refuse('no_session');
    }
    final s = room.session;
    if (c['session'] != s.session) _refuse('wrong_session');
    final revision = c['revision'];
    if (network && !(revision is int && revision == s.revision)) {
      _refuse('stale_revision');
    }
    switch (op) {
      case 'escape':
        if (s.phase != _Phase.active) _refuse('stale_request');
        this.room = null;
        received = 0;
        return _Reset.escape;
      case 'reopen':
        if (!room.dismissed || room.status(local) != 'preview') {
          _refuse('stale_request');
        }
        room.dismissed = false;
      case 'dismiss':
        if (s.members.containsKey(local)) _refuse('room_active');
        room.dismissed = true;
      case 'pause_for_me':
        final member = s.members[local];
        if (member == null) _refuse('not_joined');
        final position = action.value!;
        if (position > s.durationMs) _refuse('invalid_position');
        if (room.status(local) != 'paused_here') {
          room.paused = (
            session: s.session,
            instance: member.instance,
            position: position,
          );
          room.ready = null;
        }
        room.targetEpoch += 1;
      case 'ready':
        final status = room.status(local);
        if (room.target(local) != action.target ||
            !const {'syncing', 'in_sync'}.contains(status)) {
          _refuse('stale_request');
        }
        if (status == 'syncing') {
          room.ready = (
            session: s.session,
            instance: s.members[local]!.instance,
            revision: s.playbackRevision,
          );
        }
      case 'rejoin':
        if (!s.members.containsKey(local)) _refuse('not_joined');
        room.paused = null;
      case 'resume':
        final next = _Room(room.chat, s.resume(local, name, nowMs));
        this.room = next;
        sent = id;
        try {
          exchange(
            id,
            _Offer(
              name,
              (
                chat: room.chat,
                mediaId: s.mediaId,
                title: s.title,
                durationMs: s.durationMs,
              ),
              next.session.playback.positionMs,
              next.session.playback.rateMilli,
            ),
          );
        } on WatchRefusal {
          this.room = room;
          rethrow;
        }
      default:
        if (s.phase == _Phase.interrupted) _refuse('interrupted');
        final input = s.input(
          local,
          op,
          member: action.member,
          value: action.value,
        );
        if (s.host == local) {
          final before = s.copy();
          room.apply(local, input, nowMs);
          sent = id;
          try {
            exchange(id, _Push(input));
          } on WatchRefusal {
            // What the guest refused did not happen; a target named
            // for it must not be reported ready for what comes next.
            room.session = before;
            room.targetEpoch += 1;
            room.ready = null;
            rethrow;
          }
        } else {
          sent = id;
          exchange(id, _Apply(input));
          room.apply(local, input, nowMs);
          room.left = op == 'leave';
        }
    }
    return null;
  }

  /// Takes a request from the other side, or refuses it.
  void receive(int id, _Request request, int nowMs) {
    if (id <= received) _refuse('stale_request');
    received = id;
    switch (request) {
      case _Offer():
        _available();
        // An offer that could not be a room is refused as that, whatever
        // room there is.
        final next = _newRoom(request.session, remote, request.media, nowMs);
        next.session.startAt(request.positionMs, request.rateMilli);
        final old = room;
        // Only the local host can give up where its room stopped; it is
        // told that the other side would like to host.
        if (old != null &&
            !old.dismissed &&
            old.session.phase == _Phase.interrupted &&
            old.session.host == local) {
          old.peerWantsToHost = true;
          _refuse('room_active');
        }
        room = next;
      case _Apply(:final input):
        final room = this.room ?? _refuse('no_session');
        if (room.session.host != local) _refuse('not_host');
        room.apply(remote, input, nowMs);
      case _Push(:final input):
        final room = this.room ?? _refuse('no_session');
        if (room.session.host != remote) _refuse('not_host');
        room.apply(remote, input, nowMs);
    }
  }

  /// What a client of this side is shown as `watch`.
  Map<String, Object?>? view(int nowMs, String stream) {
    final online = stream == 'ready';
    final room = this.room;
    if (room == null) return null;
    final s = room.session;
    if (room.dismissed) {
      return s.phase != _Phase.active
          ? null
          : {
              'session': s.session,
              'chat': room.chat,
              'status': 'dismissed',
              'title': s.title,
              'host': s.host,
              'online': online,
              'pending': false,
              'controls': ['reopen', 'escape'],
            };
    }
    final p = s.playbackAt(nowMs);
    final status = room.status(local);
    final atEnd = p.positionMs == s.durationMs;
    final me = s.members[local];
    final requesting = me?.requesting ?? false;
    final peerRequesting = s.members[remote]?.requesting ?? false;
    final joined = me != null && s.phase == _Phase.active;
    final controls = [
      if (!joined) ...[
        if (online)
          if (status == 'preview')
            'join'
          else ...[
            if (status == 'interrupted' && s.host == local) 'resume',
            'host',
          ],
        'dismiss',
      ] else ...[
        if (status == 'paused_here')
          'rejoin'
        else ...[
          'pause_for_me',
          if (status == 'syncing') 'ready',
        ],
        if (online) ...[
          'leave',
          if (s.canControl(local)) ...[
            if (!atEnd) p.playing ? 'pause' : 'play',
            'seek',
            'set_rate',
            if (peerRequesting) ...['grant', 'decline'],
            if (s.host != local) 'release',
          ] else ...[
            requesting ? 'cancel' : 'request',
            if (s.host == local) 'reclaim',
          ],
        ],
      ],
      if (s.phase == _Phase.active) 'escape',
      // What can be done about the stream itself.
      if (stream == 'offline') 'retry',
      if (stream == 'negotiating') 'abandon',
    ];
    return {
      'session': s.session,
      'revision': s.revision,
      'pending': false,
      'online': online,
      'reason': switch (status) {
        'preview' when room.left => 'left',
        'ended' => 'host_left',
        'interrupted' when room.peerEscaped => 'peer_escaped',
        'interrupted' => 'disconnected',
        _ => null,
      },
      'ended_at_end': atEnd,
      'target': room.target(local),
      'as_of_ms': p.asOfMs,
      'chat': room.chat,
      'media_id': s.mediaId,
      'title': s.title,
      'duration_ms': s.durationMs,
      'status': status,
      'controls': controls,
      'position_ms': status == 'paused_here'
          ? room.paused!.position
          : p.positionMs,
      'group_position_ms': p.positionMs,
      'play_from_ms': p.playing ? s.playback.positionMs : null,
      'playing': p.playing,
      'rate_milli': p.rateMilli,
      'host': s.host,
      'peer': remote,
      'controller': s.phase == _Phase.active ? s.controller : null,
      'can_control': s.canControl(local),
      'me': local,
      'members': [
        for (final id in s.ids)
          {
            'id': id,
            'label': id == local ? 'You' : label,
            'me': id == local,
            'host': id == s.host,
            'requesting': s.members[id]!.requesting,
          },
      ],
      'member_count': s.members.length,
      'request_count': s.members.values.where((m) => m.requesting).length,
      'requesting': requesting,
      'peer_requesting': peerRequesting,
      'peer_wants_to_host': room.peerWantsToHost,
    };
  }
}

/// The `action` of a `watch` command, decoded as the driver does: an
/// operation with exactly its own arguments, each of its type.
class _Action {
  _Action._(this.op, {this.media, this.member, this.value, this.target});

  /// The actions that need no answer from the other side.
  static const local = {
    'pause_for_me', 'rejoin', 'dismiss', 'reopen', 'escape', 'retry', //
    'abandon', 'ready',
  };

  static const _arguments = <String, List<String>>{
    'host': ['chat', 'media_id', 'title', 'duration_ms'],
    'pause_for_me': ['position_ms'],
    'rejoin': [],
    'dismiss': [],
    'reopen': [],
    'escape': [],
    'abandon': [],
    'retry': [],
    'ready': ['target'],
    'resume': [],
    'join': [],
    'leave': [],
    'request': [],
    'cancel': [],
    'grant': ['member'],
    'decline': ['member'],
    'release': [],
    'reclaim': [],
    'play': [],
    'pause': [],
    'set_rate': ['rate_milli'],
    'seek': ['position_ms'],
  };

  final String op;
  final ({String chat, String mediaId, String title, int durationMs})? media;
  final String? member;
  final int? value;
  final String? target;

  static _Action parse(Object? action) {
    if (action is! Map<String, Object?>) _refuse('invalid_command');
    final op = action['op'];
    final arguments = _arguments[op];
    if (op is! String ||
        arguments == null ||
        action.length != arguments.length + 1 ||
        !arguments.every(action.containsKey)) {
      _refuse('invalid_command');
    }
    T arg<T>(String name) => switch (action[name]) {
      final T value => value,
      _ => _refuse('invalid_command'),
    };
    int count(String name, [int? most]) {
      final value = arg<int>(name);
      return value < 0 || (most != null && value > most)
          ? _refuse('invalid_command')
          : value;
    }

    return switch (op) {
      'host' => _Action._(
        op,
        media: (
          chat: arg<String>('chat'),
          mediaId: arg<String>('media_id'),
          title: arg<String>('title'),
          durationMs: count('duration_ms'),
        ),
      ),
      'pause_for_me' || 'seek' => _Action._(op, value: count('position_ms')),
      'set_rate' => _Action._(op, value: count('rate_milli', 0xffffffff)),
      'ready' => _Action._(op, target: arg<String>('target')),
      'grant' || 'decline' => _Action._(op, member: arg<String>('member')),
      _ => _Action._(op),
    };
  }
}

/// The simulator's watch scenario: `Watch` in `simulator/watch.rs`.
class ReferenceWatch {
  /// [chats] is the directory; the pair may watch in its channels and
  /// in the direct messages with Mira.
  ReferenceWatch(List<Chat> chats, {this.deferRetry = false}) {
    final allowed = {
      for (final c in chats)
        if (!c.isDm || c.id == '@$watchPeer') c.id,
    };
    this.chats = List.unmodifiable(allowed);
    _viewer = _Coordinator(localMember, watchPeer, 'Mira', '01' * 16, allowed);
    _mira = _Coordinator(watchPeer, localMember, 'Will', '02' * 16, allowed);
  }

  /// The ops this handles; any other is not about watching.
  static const ops = {
    'watch', 'watch_offer', 'watch_join', 'watch_leave', 'watch_request', //
    'watch_grant', 'watch_end', 'watch_finish', 'watch_disconnect',
    'watch_advance', 'watch_escape', 'watch_negotiate', 'watch_ready',
  };

  /// The chats the pair may watch in, in the directory's order:
  /// `watch_chats`.
  late final List<String> chats;
  late final _Coordinator _viewer;
  late final _Coordinator _mira;
  String _stream = 'ready';
  int _now = 0;

  /// The simulator connects immediately. To model a paired peer, wait
  /// for `watch_ready` or [failRetry] after answering the retry command.
  final bool deferRetry;
  String? _retryError;

  String? get retryError => _retryError;

  void failRetry(String code) {
    if (_stream != 'probing') throw StateError('No watch retry in progress');
    _stream = 'offline';
    if (code == 'unsupported') _retryError = code;
  }

  /// A pending probe and a fresh stream waiting for its preface both
  /// look like `negotiating` to the coordinator and the client.
  String get stream => _stream == 'probing' ? 'negotiating' : _stream;
  bool get available => _stream == 'ready';

  /// Whether `retry` would be taken: only while the stream is down.
  bool get canRetry => _stream == 'offline' && _retryError == null;

  /// The viewer's room as a snapshot shows it.
  WatchRoom? get view => switch (_viewer.view(_now, stream)) {
    final view? => WatchRoom.fromJson(view),
    null => null,
  };

  /// Carries out [c], one of [ops], or throws the [WatchRefusal].
  void handle(Map<String, Object?> c) {
    switch (c['op']) {
      case 'watch':
        _exchange(_viewer, c);
      case 'watch_offer':
        final chat = c.containsKey('chat') ? c['chat'] : '#dev';
        if (chat is! String) _refuse('invalid_command');
        _act(_mira, {
          'op': 'host',
          'chat': chat,
          'media_id': 'collection:42',
          'title': 'Alpine Light',
          'duration_ms': 1690000,
        });
        _act(_mira, {'op': 'seek', 'position_ms': 768000});
        _act(_mira, {'op': 'play'});
      case 'watch_join':
        _act(_mira, {'op': 'join'});
      case 'watch_leave':
        _act(_mira, {'op': 'leave'});
      case 'watch_escape':
        _act(_mira, {'op': 'escape'});
      case 'watch_request':
        _act(_mira, {'op': 'request'});
      case 'watch_grant':
        _act(_mira, {'op': 'grant', 'member': localMember});
      case 'watch_end':
        final room = _mira.view(_now, 'ready') ?? _refuse('no_session');
        _act(_side(room['host']), {'op': 'leave'});
      case 'watch_finish':
        final room = _mira.view(_now, 'ready') ?? _refuse('no_session');
        _act(_side(room['controller']), {
          'op': 'seek',
          'position_ms': room['duration_ms'],
        });
      case 'watch_disconnect':
        _disconnect();
      case 'watch_negotiate':
        _disconnect();
        _retryError = null;
        _stream = 'negotiating';
      case 'watch_ready':
        if (stream != 'negotiating') _refuse('stale_request');
        _stream = 'ready';
      case 'watch_advance':
        final ms = c['ms'];
        if (ms is! int || ms < 0) _refuse('invalid_command');
        if (ms > _maxExact - _now) _refuse('clock');
        _now += ms;
    }
  }

  void _disconnect() {
    _stream = 'offline';
    _viewer.disconnect(_now);
    _mira.disconnect(_now);
  }

  _Coordinator _side(Object? id) => id == localMember
      ? _viewer
      : id == watchPeer
      ? _mira
      : _refuse('no_session');

  /// Has [actor] do [action] in the room as Mira sees it now.
  void _act(_Coordinator actor, Map<String, Object?> action) {
    final room = _mira.view(_now, 'ready');
    _exchange(actor, {
      'op': 'watch',
      'action': action,
      'session': room?['session'],
      'revision': room?['revision'],
    });
  }

  void _exchange(_Coordinator from, Map<String, Object?> command) {
    if (_bytes(jsonEncode(command)) > 32 * 1024) _refuse('invalid_command');
    final to = identical(from, _viewer) ? _mira : _viewer;
    final reset = from.command(
      command,
      stream,
      _now,
      (id, request) => to.receive(id, request, _now),
    );
    switch (reset) {
      case _Reset.escape:
        _stream = 'offline';
        to.peerEscaped(_now);
      case _Reset.abandon:
        _stream = 'offline';
      case _Reset.retry:
        if (_retryError case final code?) _refuse(code);
        _stream = deferRetry ? 'probing' : 'ready';
      case null:
    }
  }
}
