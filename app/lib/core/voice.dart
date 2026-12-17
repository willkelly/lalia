part of 'protocol.dart';

enum VoicePhase {
  idle,
  ringing,
  connecting,
  listening,
  preparing,
  talking,
  deafened,
  suspended,
}

enum VoiceRoute { mono, headphones, listenOnly, unknown }

typedef VoiceSeat = ({String account, String endpoint, bool ready});

class VoiceRoom {
  const VoiceRoom._(
    this.root,
    this.target,
    this.members,
    this.limit,
    this.movable,
  );

  final String root;
  final String target;
  final List<VoiceSeat> members;
  final int limit;
  final String? movable;
  bool get general => target == generalChannel.id;
  bool get full => members.length >= limit;

  static VoiceRoom? _read(
    Snapshot s,
    String own,
    String root,
    Map<String, Object?> row,
  ) {
    if (row case {
      'general': bool general,
      'target': String target,
      'limit': int limit,
      'members': List<Object?> members,
    }) {
      if (!isEndpointId(root) || members.isEmpty || limit < 2) return null;
      if (general) {
        if (target != generalChannel.id) return null;
      } else if (!isDirectChat(target) || limit != 2) {
        return null;
      }
      final other = general ? null : target.substring(1);
      if (other != null &&
          (other == own ||
              s.dmBlocked(other) ||
              !s.networkMembers!.containsValue(other))) {
        return null;
      }
      final seats = <String, VoiceSeat>{};
      for (final item in members) {
        if (item case {
          'endpoint': String endpoint,
          'account': String account,
          'ready': bool ready,
        }) {
          if (s.networkMembers?[endpoint] != account ||
              seats.containsKey(account) ||
              !general && account != own && account != other) {
            return null;
          }
          seats[account] = (account: account, endpoint: endpoint, ready: ready);
        } else {
          return null;
        }
      }
      final movable = row['movable'];
      if (movable != null &&
          (movable is! String ||
              !isEndpointId(movable) ||
              !seats.containsKey(own) ||
              seats[own]?.endpoint == s.localEndpoint)) {
        return null;
      }
      return VoiceRoom._(
        root,
        target,
        List.unmodifiable(seats.values),
        limit,
        movable is String ? movable : null,
      );
    }
    return null;
  }
}

/// Bad or ambiguous room data must not take away Mute or Leave.
class VoiceCall {
  const VoiceCall._(
    this.generation,
    this.phase,
    this.root,
    this.rooms,
    this.dialing,
    this.output,
    this.route,
    this.interval,
    this.ended,
    this.movedTo,
    this.rejoin,
  );
  final int generation;
  final VoicePhase phase;
  final String? root, ended, movedTo, rejoin;
  final Map<String, VoiceRoom> rooms;
  final bool dialing, output;
  final VoiceRoute route;
  final int? interval;
  VoiceRoom? get room => rooms[root];

  static VoiceCall? read(Snapshot s) {
    final own = s.networkMembers?[s.localEndpoint];
    if (s.networkId == null) return null;
    final call = s._extensions['voice_call'];
    if (call is! Map<String, Object?>) return null;
    final phase = VoicePhase.values
        .where((p) => p.name == call['phase'])
        .firstOrNull;
    final generation = call['generation'];
    if (phase == null || generation is! int || generation < 0) return null;
    // A mixed view can report a live gate while authority or the local
    // link is changing. Keep its phase, but don't offer any new consent.
    final eligible =
        own != null &&
        s.voiceLink == VoiceLink.connected &&
        !s.textOnly &&
        !s.checkingBlocks &&
        s.networkReadOnly == null;
    if (!eligible && phase == VoicePhase.idle) return null;
    String? id(String field) => switch (call[field]) {
      String value when isEndpointId(value) => value,
      _ => null,
    };
    final rooms = <String, VoiceRoom>{};
    final seen = <String>{};
    if (s._extensions['voice_rooms'] case List<Object?> rows when eligible) {
      for (final row in rows) {
        if (row is! Map<String, Object?>) continue;
        final key = row['root'];
        if (key is! String) continue;
        if (!seen.add(key)) {
          rooms.remove(key);
        } else if (VoiceRoom._read(s, own, key, row) case final room?) {
          rooms[key] = room;
        }
      }
    }
    final root = id('root');
    if (phase == VoicePhase.idle && call['root'] != null) return null;
    final moved = id('moved_to');
    final displaced =
        moved != null &&
        moved != s.localEndpoint &&
        s.networkMembers?[moved] == own &&
        phase == VoicePhase.idle;
    return VoiceCall._(
      generation,
      phase,
      root,
      Map.unmodifiable(rooms),
      call['dialing'] == true,
      call['output'] == true,
      switch (call['route']) {
        'mono_aec' => VoiceRoute.mono,
        'headphones' => VoiceRoute.headphones,
        'listen_only' => VoiceRoute.listenOnly,
        _ => VoiceRoute.unknown,
      },
      switch (call['interval']) {
        int value when value >= 0 => value,
        _ => null,
      },
      switch (call['ended']) {
        String reason => reason,
        _ => null,
      },
      displaced ? moved : null,
      displaced ? id('rejoin') : null,
    );
  }
}
