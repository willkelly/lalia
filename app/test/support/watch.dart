import 'dart:convert';
import 'dart:io';

import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/protocol.dart';

// Watching together, as protocol lines: stories with the outcome each
// step must have, and a generator of commands that mostly fit the room
// as it stands.  Used on the reference machine alone and against the
// real core.

/// Snapshot fragments shared with the peer driver.
Map<String, Map<String, Object?>> watchRetryVectors() {
  final file = File('../doc/vectors/watch-retry.json');
  final Object? vectors = jsonDecode(file.readAsStringSync());
  if (vectors is! Map<String, Object?>) {
    throw FormatException('Invalid ${file.path}');
  }
  return vectors.map((name, example) {
    if (example is! Map<String, Object?> || example.isEmpty) {
      throw FormatException('Invalid $name example in ${file.path}');
    }
    return MapEntry(name, example);
  });
}

/// One step of a story: the line to send, given the answer to the step
/// before, and what its answer must say.
class WatchStep {
  const WatchStep(this.line, {this.error, this.status, this.check});

  final String Function(Snapshot last) line;

  /// The `error_kind` the answer must have; null for none.
  final String? error;

  /// The status the room must then have; `none` for no room at all, and
  /// null to leave it unsaid.
  final String? status;

  /// Anything else the answer must satisfy; returns what is wrong.
  final String? Function(Snapshot answer)? check;
}

/// A line whatever came before.
WatchStep line(
  Map<String, Object?> command, {
  String? error,
  String? status,
  String? Function(Snapshot)? check,
}) => WatchStep(
  (_) => jsonEncode(command),
  error: error,
  status: status,
  check: check,
);

/// The simulator's event [op].
WatchStep sim(
  String op, {
  Map<String, Object?> args = const {},
  String? error,
  String? status,
  String? Function(Snapshot)? check,
}) => line({'op': op, ...args}, error: error, status: status, check: check);

/// The viewer's action [op] on the room as the last answer showed it.
WatchStep act(
  String op, {
  Map<String, Object?> args = const {},
  String? error,
  String? status,
  String? Function(Snapshot)? check,
}) => WatchStep(
  (last) => jsonEncode({
    'op': 'watch',
    'session': last.watch?.session,
    'revision': last.watch?.revision,
    'action': {'op': op, ...args},
  }),
  error: error,
  status: status,
  check: check,
);

/// Reports the room's current target as loaded.
WatchStep ready({String? status = 'in_sync'}) => WatchStep(
  (last) => jsonEncode({
    'op': 'watch',
    'session': last.watch?.session,
    'revision': last.watch?.revision,
    'action': {'op': 'ready', 'target': last.watch?.target},
  }),
  status: status,
);

/// Hosts a short clip in [chat].
WatchStep host({
  String chat = '#dev',
  Object? title = 'Clip',
  Object? mediaId = 'clip',
  Object? durationMs = 3000,
  String? error,
  String? status,
}) => line(
  {
    'op': 'watch',
    'action': {
      'op': 'host',
      'chat': chat,
      'media_id': mediaId,
      'title': title,
      'duration_ms': durationMs,
    },
  },
  error: error,
  status: status,
);

String? Function(Snapshot) _room(String? Function(WatchRoom room) check) =>
    (answer) => switch (answer.watch) {
      final room? => check(room),
      null => 'no room',
    };

/// Requires the room to have exactly these controls.
String? Function(Snapshot) controls(List<String> expected) => _room(
  (room) => room.controls.join(' ') == expected.join(' ')
      ? null
      : 'controls are ${room.controls}, not $expected',
);

/// Requires the local and the group position, and whether the group
/// plays.
String? Function(Snapshot) at(int position, {int? group, bool? playing}) =>
    _room(
      (room) =>
          room.positionMs == position &&
              room.groupPositionMs == (group ?? position) &&
              (playing == null || room.playing == playing)
          ? null
          : 'at ${room.positionMs} with the group at '
                '${room.groupPositionMs}, playing ${room.playing}',
    );

String? Function(Snapshot) both(
  String? Function(Snapshot) a,
  String? Function(Snapshot) b,
) =>
    (answer) => a(answer) ?? b(answer);

String? _is(Object? actual, Object? expected, String what) =>
    actual == expected ? null : '$what is $actual, not $expected';

/// Stories of a room, each step with what must come of it.
final watchStories = <String, List<WatchStep>>{
  'the moving target keeps its origin until transport changes': [
    host(),
    act('seek', args: {'position_ms': 700}),
    act('play'),
    sim(
      'watch_advance',
      args: {'ms': 23},
      check: both(
        at(723, playing: true),
        _room((r) => _is(r.playFromMs, 700, 'play origin')),
      ),
    ),
    // Repeated Play is not a new target. A change of speed is, at
    // exactly the position the old speed brought the group to.
    act('play', check: _room((r) => _is(r.playFromMs, 700, 'same origin'))),
    act('set_rate', args: {'rate_milli': 1500}),
    sim(
      'watch_advance',
      args: {'ms': 83},
      check: both(
        at(847, playing: true),
        _room((r) => _is(r.playFromMs, 723, 'rate origin')),
      ),
    ),
    act(
      'seek',
      args: {'position_ms': 701},
      check: _room((r) => _is(r.playFromMs, 701, 'seek origin')),
    ),
    act('pause', check: _room((r) => _is(r.playFromMs, null, 'paused origin'))),
    act('play', check: _room((r) => _is(r.playFromMs, 701, 'resume origin'))),
    sim(
      'watch_advance',
      args: {'ms': 2000},
      check: both(
        at(3000, playing: false),
        _room((r) => _is(r.playFromMs, null, 'ended origin')),
      ),
    ),
  ],
  // W03: "Choose a title, preview the group session, and join at the
  // host's current position.  The active room continues while the user
  // returns to a conversation."  And its Check: "Pause locally, return
  // to chat, switch to @mira, and reopen Cinema.  It should still be
  // paused here.  Rejoin, then leave."
  'W03 from the invitation to leaving': [
    line(
      {'op': 'snapshot', 'seq': 1},
      status: 'none',
      check: (s) =>
          _is(s.watchAvailable, true, 'watch_available') ??
          _is(s.watchCanRetry, false, 'watch_can_retry'),
    ),
    sim(
      'watch_offer',
      status: 'preview',
      check: both(
        at(768000, playing: true),
        controls(['join', 'dismiss', 'escape']),
      ),
    ),
    // Browsing and looking at the preview send nothing; any other
    // command leaves the room as it is.
    line({'op': 'snapshot'}, status: 'preview'),
    act('join', status: 'syncing', check: at(768000, playing: true)),
    ready(),
    act(
      'pause_for_me',
      args: {'position_ms': 768000},
      status: 'paused_here',
      check: controls(['rejoin', 'leave', 'request', 'escape']),
    ),
    // Back to the chat and over to @mira: nothing is sent for either.
    line({
      'op': 'submit',
      'chat': '@mira',
      'id': 'm1',
      'text': 'still here',
      'reply': null,
    }, status: 'paused_here'),
    sim(
      'watch_advance',
      args: {'ms': 5000},
      status: 'paused_here',
      check: at(768000, group: 773000, playing: true),
    ),
    act('rejoin', status: 'syncing', check: at(773000)),
    ready(),
    act(
      'leave',
      status: 'preview',
      check: _room((room) => _is(room.reason, 'left', 'reason')),
    ),
    act('dismiss', status: 'dismissed'),
    sim('watch_end', status: 'none'),
  ],
  'every refusal': [
    act('join', error: 'no_session', status: 'none'),
    line({'op': 'watch'}, error: 'invalid_command'),
    line({'op': 'watch', 'action': 'join'}, error: 'invalid_command'),
    line({
      'op': 'watch',
      'action': {'op': 'fly'},
    }, error: 'invalid_command'),
    line({
      'op': 'watch',
      'action': {'op': 'retry', 'now': true},
    }, error: 'invalid_command'),
    line({
      'op': 'watch',
      'action': {'op': 'seek', 'position_ms': '5'},
    }, error: 'invalid_command'),
    line({
      'op': 'watch',
      'action': {'op': 'seek'},
    }, error: 'invalid_command'),
    line({
      'op': 'watch',
      'action': {'op': 'set_rate', 'rate_milli': 4294967296},
    }, error: 'invalid_command'),
    line({
      'op': 'watch',
      'action': {'op': 'retry'},
    }, error: 'busy'),
    host(chat: '@noah', error: 'not_allowed'),
    host(chat: '#nope', error: 'not_allowed'),
    host(title: ' ', error: 'invalid_session'),
    host(title: 'a\u202eb', error: 'invalid_session'),
    host(title: 'a\nb', error: 'invalid_session'),
    host(mediaId: '', error: 'invalid_session'),
    host(durationMs: 0, error: 'invalid_session'),
    host(durationMs: 9007199254740992, error: 'invalid_session'),
    host(durationMs: -1, error: 'invalid_command'),
    host(title: 7, error: 'invalid_command'),
    host(title: 'é' * 513, error: 'invalid_session'),
    host(title: 'é' * 512, status: 'syncing'),
    act('leave', status: 'ended'),
    host(title: 'x' * 40000, error: 'invalid_command', status: 'ended'),
    sim('watch_advance', args: {'ms': -1}, error: 'invalid_command'),
    sim('watch_advance', error: 'invalid_command'),
    sim('watch_advance', args: {'ms': 1.5}, error: 'invalid_command'),
    sim('watch_advance', args: {'ms': 9007199254740992}, error: 'clock'),
    sim('watch_offer', args: {'chat': null}, error: 'invalid_command'),
    sim('watch_offer', args: {'chat': '@noah'}, error: 'not_allowed'),
    sim('watch_join', error: 'ended'),
    sim('watch_grant', error: 'ended'),
    act('escape', error: 'stale_request', status: 'ended'),
    act('reopen', error: 'stale_request'),
    act('resume', error: 'invalid_session'),
    sim('watch_offer', args: {'chat': '@mira'}, status: 'preview'),
    host(error: 'room_active', status: 'preview'),
    sim('watch_offer', error: 'room_active'),
    line({
      'op': 'watch',
      'session': 'elsewhere',
      'revision': 2,
      'action': {'op': 'join'},
    }, error: 'wrong_session'),
    line({
      'op': 'watch',
      'action': {'op': 'dismiss'},
    }, error: 'wrong_session'),
    WatchStep(
      (last) => jsonEncode({
        'op': 'watch',
        'session': last.watch?.session,
        'revision': 1,
        'action': {'op': 'join'},
      }),
      error: 'stale_revision',
    ),
    WatchStep(
      (last) => jsonEncode({
        'op': 'watch',
        'session': last.watch?.session,
        'action': {'op': 'join'},
      }),
      error: 'stale_revision',
    ),
    act('pause_for_me', args: {'position_ms': 0}, error: 'not_joined'),
    act('rejoin', error: 'not_joined'),
    act('ready', args: {'target': '1:2:0'}, error: 'stale_request'),
    act('play', error: 'not_joined'),
    act('resume', error: 'not_host'),
    sim('watch_request', error: 'stale_request'),
    act('join', status: 'syncing'),
    act('join', error: 'stale_request', status: 'syncing'),
    act('dismiss', error: 'room_active'),
    act('ready', args: {'target': 'other'}, error: 'stale_request'),
    act(
      'pause_for_me',
      args: {'position_ms': 1690001},
      error: 'invalid_position',
    ),
    act('play', error: 'not_controller'),
    act('seek', args: {'position_ms': 5}, error: 'not_controller'),
    act('grant', args: {'member': 'mira'}, error: 'not_controller'),
    act('release', error: 'not_controller'),
    act('reclaim', error: 'not_host'),
    // Nothing was asked; taking it back is accepted all the same.
    act('cancel', status: 'syncing'),
    sim('watch_grant', error: 'no_request'),
    act('request', status: 'syncing'),
    sim('watch_grant', status: 'syncing'),
    act('seek', args: {'position_ms': 1690001}, error: 'invalid_position'),
    act('set_rate', args: {'rate_milli': 249}, error: 'invalid_rate'),
    act('set_rate', args: {'rate_milli': 4001}, error: 'invalid_rate'),
    act('grant', args: {'member': 'mira'}, error: 'no_request'),
    act('decline', args: {'member': 'noah'}, error: 'no_request'),
    act('request', error: 'stale_request'),
    act('seek', args: {'position_ms': 1690000}, status: 'syncing'),
    act('play', error: 'invalid_position'),
    sim('watch_disconnect', status: 'interrupted'),
    host(error: 'disconnected', status: 'interrupted'),
    act('join', error: 'disconnected'),
    act('resume', error: 'disconnected'),
    sim('watch_offer', error: 'disconnected'),
    line({
      'op': 'watch',
      'action': {'op': 'retry'},
    }, status: 'interrupted'),
    act('join', error: 'interrupted'),
    act('resume', error: 'not_host'),
    sim('watch_join', error: 'interrupted'),
    sim('watch_finish', error: 'no_session'),
    sim('watch_end', error: 'interrupted'),
    line(
      {'op': 'watch_fly'},
      status: 'interrupted',
      check: (s) => _is(s.error != null, true, 'refused'),
    ),
  ],
  'the host ends the room': [
    sim('watch_offer', status: 'preview'),
    act('join', status: 'syncing'),
    ready(),
    sim(
      'watch_end',
      status: 'ended',
      check: both(
        controls(['host', 'dismiss']),
        _room(
          (room) =>
              _is(room.reason, 'host_left', 'reason') ??
              _is(room.members.length, 0, 'members') ??
              _is(room.playing, false, 'playing'),
        ),
      ),
    ),
    act('leave', error: 'stale_request', status: 'ended'),
    act('join', error: 'ended'),
    act('dismiss', status: 'none'),
    // Hosting oneself: leaving is ending it, for both.
    host(status: 'syncing'),
    sim('watch_join', status: 'syncing'),
    act('leave', status: 'ended'),
    sim('watch_leave', error: 'stale_request'),
    host(status: 'syncing'),
    // The simulator's "host ends" is the viewer's own leave here.
    sim('watch_end', status: 'ended'),
  ],
  'the end of the media': [
    sim('watch_offer', status: 'preview'),
    act('join', status: 'syncing'),
    ready(),
    // No snapshot comes at the end by itself; the next one says so.
    sim(
      'watch_advance',
      args: {'ms': 922000},
      status: 'in_sync',
      check: both(
        at(1690000, playing: false),
        _room((room) => _is(room.endedAtEnd, true, 'ended_at_end')),
      ),
    ),
    act('request'),
    sim(
      'watch_grant',
      check: controls([
        'pause_for_me', 'leave', 'seek', 'set_rate', 'release', 'escape', //
      ]),
    ),
    act('play', error: 'invalid_position'),
    act('pause', check: at(1690000, playing: false)),
    act(
      'seek',
      args: {'position_ms': 1000},
      status: 'syncing',
      check: both(
        at(1000, playing: false),
        _room((room) => _is(room.allows('play'), true, 'play offered')),
      ),
    ),
    act('play', check: at(1000, playing: true)),
    sim(
      'watch_finish',
      check: both(
        at(1690000, playing: false),
        _room((room) => _is(room.endedAtEnd, true, 'ended_at_end')),
      ),
    ),
    act('set_rate', args: {'rate_milli': 2000}),
    act('seek', args: {'position_ms': 1689000}),
    act('play'),
    sim('watch_advance', args: {'ms': 499}, check: at(1689998, playing: true)),
    sim('watch_advance', args: {'ms': 1}, check: at(1690000, playing: false)),
  ],
  'a lost connection, and resuming': [
    host(status: 'syncing'),
    sim('watch_join'),
    act('play'),
    sim('watch_advance', args: {'ms': 350}),
    sim(
      'watch_disconnect',
      status: 'interrupted',
      check: both(
        both(at(350, playing: false), controls(['dismiss', 'retry'])),
        (s) =>
            _is(s.watchAvailable, false, 'watch_available') ??
            _is(s.watchCanRetry, true, 'watch_can_retry'),
      ),
    ),
    sim('watch_advance', args: {'ms': 100}, check: at(350)),
    line(
      {
        'op': 'watch',
        'action': {'op': 'retry'},
      },
      status: 'interrupted',
      check: controls(['resume', 'host', 'dismiss']),
    ),
    // Mira cannot replace the room the viewer may still resume; the
    // viewer is told that she would like to host.
    sim(
      'watch_offer',
      error: 'room_active',
      status: 'interrupted',
      check: both(
        controls(['resume', 'host', 'dismiss']),
        _room((room) => _is(room.peerWantsToHost, true, 'peer_wants_to_host')),
      ),
    ),
    act(
      'resume',
      status: 'syncing',
      check: both(
        at(350, playing: false),
        _room((room) => _is(room.members.length, 1, 'members')),
      ),
    ),
    sim('watch_join'),
    // Giving the stream up oneself: the room is gone here at once.
    act(
      'escape',
      status: 'none',
      check: (s) => _is(s.watchAvailable, false, 'watch_available'),
    ),
    sim('watch_join', error: 'disconnected'),
    line({
      'op': 'watch',
      'action': {'op': 'retry'},
    }, status: 'none'),
    sim('watch_join', error: 'interrupted'),
    // Mira's room was interrupted too; she hosts anew.
    sim('watch_offer', status: 'preview'),
    act('join'),
    sim(
      'watch_disconnect',
      status: 'interrupted',
      check: controls(['dismiss', 'retry']),
    ),
    line({
      'op': 'watch',
      'action': {'op': 'retry'},
    }, check: controls(['host', 'dismiss'])),
    // An interruption put away is given up: there is nothing to resume.
    act('dismiss', status: 'none'),
    sim('watch_offer', status: 'preview'),
  ],
  // doc/sim-watch.md: "To simulate a stalled preface, send
  // `watch_negotiate`.  Advancing time does not finish negotiation.  A
  // `retry` now returns `busy`.  Either send `watch_ready` or use
  // `abandon` and then `retry`.  Abandonment leaves the interrupted room
  // intact."
  // doc/watch.md: "`watch_chats`: eligible conversation IDs in
  // directory order.  Only show hosting in these chats."  And a viewer's
  // line that is not a watch command is refused as one, the room as it
  // was.
  'where the pair may watch, and lines that are no command': [
    line(
      {'op': 'snapshot'},
      status: 'none',
      check: (s) =>
          _is(
            s.watchChats?.join(' '),
            [
              for (final c in s.chats)
                if (c.id != '@noah') c.id,
            ].join(' '),
            'watch_chats',
          ) ??
          _is(s.watchChats?.contains('@mira'), true, 'Mira among them') ??
          _is(s.chats.any((c) => c.id == '@noah'), true, 'Noah in chats'),
    ),
    host(chat: '@noah', error: 'not_allowed', status: 'none'),
    sim('watch_offer', args: {'chat': '@noah'}, error: 'not_allowed'),
    sim('watch_offer', args: {'chat': '@mira'}, status: 'preview'),
    WatchStep(
      (last) => jsonEncode({
        'op': 'watch',
        'seq': 1,
        'session': last.watch?.session,
        'revision': last.watch?.revision,
        'action': ['join'],
      }),
      error: 'invalid_command',
      status: 'preview',
      check: (s) => _is(s.seq, 1, 'seq'),
    ),
    for (final seq in const <Object>[-1, 1.5, '1', true])
      WatchStep(
        (last) => jsonEncode({
          'op': 'watch',
          'seq': seq,
          'session': last.watch?.session,
          'revision': last.watch?.revision,
          'action': {'op': 'join'},
        }),
        error: 'invalid_command',
        status: 'preview',
        check: (s) => _is(s.seq, null, 'seq'),
      ),
    act('join', status: 'syncing'),
  ],
  'a connection that stalls, waited for and given up': [
    line(
      {
        'op': 'watch',
        'action': {'op': 'abandon'},
      },
      error: 'busy',
      status: 'none',
      check: (s) => _is(s.watchStream, 'ready', 'watch_stream'),
    ),
    sim('watch_ready', error: 'stale_request'),
    sim(
      'watch_negotiate',
      status: 'none',
      check: (s) =>
          _is(s.watchStream, 'negotiating', 'watch_stream') ??
          _is(s.watchAvailable, false, 'watch_available') ??
          _is(s.watchCanRetry, false, 'watch_can_retry'),
    ),
    host(error: 'disconnected'),
    sim(
      'watch_ready',
      check: (s) => _is(s.watchStream, 'ready', 'watch_stream'),
    ),
    sim('watch_offer', status: 'preview'),
    sim(
      'watch_negotiate',
      status: 'interrupted',
      check: controls(['dismiss', 'abandon']),
    ),
    sim('watch_advance', args: {'ms': 1000000}, status: 'interrupted'),
    line({
      'op': 'watch',
      'action': {'op': 'retry'},
    }, error: 'busy'),
    line(
      {
        'op': 'watch',
        'action': {'op': 'abandon'},
      },
      status: 'interrupted',
      check: both(
        controls(['dismiss', 'retry']),
        (s) =>
            _is(s.watchStream, 'offline', 'watch_stream') ??
            _is(s.watchCanRetry, true, 'watch_can_retry'),
      ),
    ),
    // The first word of a stream given up comes too late.
    sim('watch_ready', error: 'stale_request'),
    line(
      {
        'op': 'watch',
        'action': {'op': 'retry'},
      },
      check: both(
        controls(['host', 'dismiss']),
        (s) => _is(s.watchStream, 'ready', 'watch_stream'),
      ),
    ),
    sim('watch_negotiate'),
    sim('watch_ready'),
    line({
      'op': 'watch',
      'action': {'op': 'abandon'},
    }, error: 'busy'),
  ],
  // doc/sim-watch.md, `watch_escape`, and "To test competing offers,
  // host a clip, send `watch_disconnect`, `retry` and then
  // `watch_offer`.  Mira gets `room_active`; the simulator reports that
  // error alongside your saved room with `peer_wants_to_host:true`.  Use
  // `resume` to keep hosting or `dismiss` and send a new `watch_offer`."
  'the other side stops, and offers to host over the room it left': [
    host(status: 'syncing'),
    sim('watch_join'),
    sim(
      'watch_escape',
      status: 'interrupted',
      check: both(
        controls(['dismiss', 'retry']),
        _room(
          (room) =>
              _is(room.reason, 'peer_escaped', 'reason') ??
              _is(room.peerWantsToHost, false, 'peer_wants_to_host'),
        ),
      ),
    ),
    // She has no room left to stop.
    sim('watch_escape', error: 'no_session', status: 'interrupted'),
    line({
      'op': 'watch',
      'action': {'op': 'retry'},
    }, check: controls(['resume', 'host', 'dismiss'])),
    // An offer that could be no room is refused as that, and is no
    // notice.
    sim(
      'watch_offer',
      args: {'chat': '@noah'},
      error: 'not_allowed',
      check: _room(
        (room) => _is(room.peerWantsToHost, false, 'peer_wants_to_host'),
      ),
    ),
    sim(
      'watch_offer',
      error: 'room_active',
      status: 'interrupted',
      check: _room(
        (room) =>
            _is(room.peerWantsToHost, true, 'peer_wants_to_host') ??
            _is(room.title, 'Clip', 'title') ??
            _is(room.reason, 'peer_escaped', 'reason'),
      ),
    ),
    // Losing the stream again takes the notice with it.
    sim(
      'watch_disconnect',
      check: _room(
        (room) =>
            _is(room.peerWantsToHost, false, 'peer_wants_to_host') ??
            _is(room.reason, 'peer_escaped', 'reason'),
      ),
    ),
    line({
      'op': 'watch',
      'action': {'op': 'retry'},
    }),
    sim('watch_offer', error: 'room_active'),
    act('dismiss', status: 'none'),
    sim('watch_offer', status: 'preview'),
    act('join'),
    // The viewer's own stop is Mira's to see, not the viewer's.
    act(
      'escape',
      status: 'none',
      check: (s) => _is(s.watchStream, 'offline', 'watch_stream'),
    ),
  ],
  'asking for control, and giving it': [
    sim('watch_offer', args: {'chat': '@mira'}, status: 'preview'),
    act('join'),
    act(
      'request',
      check: both(
        controls(['pause_for_me', 'ready', 'leave', 'cancel', 'escape']),
        _room((room) => _is(room.requesting, true, 'requesting')),
      ),
    ),
    act('cancel', check: _room((r) => _is(r.requesting, false, 'requesting'))),
    act('request'),
    sim(
      'watch_grant',
      check: both(
        controls([
          'pause_for_me', 'ready', 'leave', 'pause', 'seek', 'set_rate', //
          'release', 'escape',
        ]),
        _room(
          (room) =>
              _is(room.canControl, true, 'can_control') ??
              _is(room.host, 'mira', 'host') ??
              _is(room.controller, 'will', 'controller'),
        ),
      ),
    ),
    act('pause', check: at(768000, playing: false)),
    sim(
      'watch_request',
      check: _room((r) => _is(r.peerRequesting, true, 'asked')),
    ),
    act('decline', args: {'member': 'mira'}),
    sim('watch_request'),
    act(
      'grant',
      args: {'member': 'mira'},
      check: _room((room) => _is(room.canControl, false, 'can_control')),
    ),
    act('request'),
    sim('watch_grant'),
    act(
      'release',
      check: _room((r) => _is(r.controller, 'mira', 'controller')),
    ),
    act('leave', status: 'preview'),
    sim('watch_end', status: 'ended'),
    act('dismiss', status: 'none'),
    // As the host: grant, then take it back.
    host(status: 'syncing'),
    sim('watch_join'),
    sim(
      'watch_request',
      check: _room(
        (room) =>
            _is(room.allows('grant') && room.allows('decline'), true, 'asked'),
      ),
    ),
    act('grant', args: {'member': 'mira'}),
    act(
      'play',
      error: 'not_controller',
      check: controls([
        'pause_for_me', 'ready', 'leave', 'request', 'reclaim', 'escape', //
      ]),
    ),
    act('reclaim', check: _room((r) => _is(r.canControl, true, 'can_control'))),
    sim('watch_request'),
    act('grant', args: {'member': 'mira'}),
    // A controller who leaves hands control back to the host.
    sim('watch_leave', check: _room((r) => _is(r.controller, 'will', 'whose'))),
  ],
  'putting a preview away and taking it out again': [
    sim('watch_offer', status: 'preview'),
    act(
      'dismiss',
      status: 'dismissed',
      check: both(
        controls(['reopen', 'escape']),
        _room(
          (room) =>
              _is(room.title, 'Alpine Light', 'title') ??
              _is(room.host, 'mira', 'host') ??
              _is(room.positionMs, null, 'position'),
        ),
      ),
    ),
    host(error: 'room_active', status: 'dismissed'),
    act('join', error: 'no_session'),
    act('dismiss', error: 'no_session'),
    sim('watch_advance', args: {'ms': 1000}, status: 'dismissed'),
    WatchStep(
      (last) => jsonEncode({
        'op': 'watch',
        'session': last.watch?.session,
        'action': {'op': 'reopen'},
      }),
      status: 'preview',
      check: at(769000, playing: true),
    ),
    act('join'),
    act('leave', status: 'preview'),
    act('dismiss', status: 'dismissed'),
    act(
      'reopen',
      status: 'preview',
      check: _room((room) => _is(room.reason, 'left', 'reason')),
    ),
    act('join', check: _room((room) => _is(room.reason, null, 'reason'))),
    act('leave'),
    act('dismiss'),
    sim('watch_end', status: 'none'),
    sim('watch_offer', status: 'preview'),
    act('dismiss'),
    act('escape', status: 'none'),
  ],
  'pausing for oneself while the group goes on': [
    sim('watch_offer'),
    act('join'),
    // Before the player has loaded, and again once it has.
    act('pause_for_me', args: {'position_ms': 700000}, status: 'paused_here'),
    act(
      'pause_for_me',
      args: {'position_ms': 5},
      status: 'paused_here',
      check: at(700000, group: 768000),
    ),
    act('ready', args: {'target': '1:2:2'}, error: 'stale_request'),
    act('rejoin', status: 'syncing'),
    ready(),
    ready(),
    // The group seeks: the target is a new one, and the old is stale.
    sim('watch_finish', status: 'syncing'),
    act('ready', args: {'target': '1:2:2'}, error: 'stale_request'),
    ready(),
    act('pause_for_me', args: {'position_ms': 1690000}, status: 'paused_here'),
    // Without a stream the private pause still answers.
    sim('watch_disconnect', status: 'interrupted'),
    act('rejoin', error: 'not_joined'),
  ],
};

const _actions = [
  'join', 'join', 'leave', 'ready', 'ready', 'pause_for_me', 'rejoin', //
  'pause_for_me', 'pause_for_me',
  'request', 'cancel', 'grant', 'decline', 'release', 'reclaim', 'play',
  'pause', 'seek', 'set_rate', 'dismiss', 'reopen', 'escape', 'resume',
  'host', 'retry', 'abandon', 'fly',
];

const _events = [
  'watch_offer', 'watch_offer', 'watch_join', 'watch_join', 'watch_leave', //
  'watch_request', 'watch_grant', 'watch_end', 'watch_finish',
  'watch_disconnect', 'watch_advance', 'watch_advance', 'watch_escape',
  'watch_negotiate', 'watch_ready', 'watch_ready',
];

/// A command about watching: the viewer's action, mostly on the room as
/// [last] shows it and sometimes on an older or a made-up one, or one of
/// the simulator's events.  With [damage], sometimes not a command at
/// all.
Map<String, Object?> drawWatchCommand(
  TestCase tc,
  Snapshot last, {
  List<WatchRoom> seen = const [],
  bool damage = true,
}) {
  T pick<T>(List<T> xs) => tc.draw(sampled(xs));
  final c = <String, Object?>{};
  if (tc.draw(booleans(p: 0.4))) {
    final op = pick(_events);
    c['op'] = op;
    if (op == 'watch_offer' && tc.draw(booleans(p: 0.4))) {
      c['chat'] = pick(const ['#dev', '@mira', '@noah', '#general', '#nope']);
    }
    if (op == 'watch_advance') {
      c['ms'] = pick(const [0, 1, 250, 5000, 5000, 100000, 2000000]);
    }
  } else {
    final op = pick(_actions);
    // The room acted on: usually the one on screen.
    final room = seen.isNotEmpty && tc.draw(booleans(p: 0.12))
        ? pick(seen)
        : last.watch;
    c['op'] = 'watch';
    if (room?.session != null) c['session'] = room?.session;
    if (room?.revision != null) c['revision'] = room?.revision;
    final duration = room?.durationMs ?? 1690000;
    c['action'] = {
      'op': op,
      ...switch (op) {
        'host' => {
          'chat': pick(const ['#dev', '#dev', '@mira', '@noah', '#nope']),
          'media_id': pick(const ['clip', 'clip', '']),
          'title': pick(const ['Clip', 'Clip', 'Forest at dusk', ' ', 'a\tb']),
          'duration_ms': pick(const [3000, 3000, 600000, 0]),
        },
        'ready' => {
          'target': tc.draw(booleans(p: 0.85))
              ? room?.target ?? '1:2:0'
              : pick(const ['1:2:0', '0:0:0', '']),
        },
        'pause_for_me' || 'seek' => {
          'position_ms': pick([
            0, 1000, duration ~/ 2, duration, duration + 1, duration + 1, //
            room?.positionMs ?? 0,
          ]),
        },
        'set_rate' => {
          'rate_milli': pick(const [1000, 250, 4000, 2000, 249, 4001]),
        },
        'grant' || 'decline' => {
          'member': pick(const ['mira', 'mira', 'mira', 'will', 'noah']),
        },
        _ => const <String, Object?>{},
      },
    };
  }
  if (tc.draw(booleans(p: 0.3))) c['seq'] = tc.draw(integers(min: 0, max: 99));
  if (damage && tc.draw(booleans(p: 0.06))) {
    final key = pick([...c.keys, 'extra']);
    if (tc.draw(booleans())) {
      c.remove(key);
    } else {
      c[key] = pick(const <Object?>[
        null, 7, -1, true, '', 1.5, {}, ['join'], //
      ]);
    }
  }
  return c;
}
