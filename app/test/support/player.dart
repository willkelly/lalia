// A player for tests: what a real pipeline does, done only when the
// test says so.

import 'dart:async';

import 'package:lalia/core/core.dart';
import 'package:lalia/core/player_device.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';

/// The path every test's file is at.  It is the core's to know and the
/// player's to open: found anywhere else, it has leaked.
const String secretPath = '/SECRET/store/film';

class _Deck {
  _Deck(this.id, this.revision, this.atMs);
  final int id;

  /// The newest revision taken: what every event is said under.
  int revision;
  bool opened = false;
  int? texture;

  /// The target it is on its way to, if a seek is under way.
  PlayerTarget? pending;

  /// Where the picture is: at [positionMs] at [atMs], moving or not.
  int positionMs = 0;
  int atMs;
  int rateMilli = 1000;
  bool playing = false;
  bool stalled = false;
}

/// The runner's player (`doc/linux-playback.md`), without the waiting:
/// it takes `open`, `target` and `close` and answers them as the runner
/// does, and says something only when the test has it say so.  Time is
/// [nowMs], the test's.
///
/// In one thing it is harsher than the runner: [position] can be asked
/// for while a seek is under way, which the runner never says.
class Pipeline {
  Pipeline(this.nowMs, {this.durationMs = 60000, this.lagMs = 0});

  final int Function() nowMs;

  /// How long after a seek has landed the picture starts to move, as
  /// with a sound device that takes a while to start.
  final int lagMs;

  /// How long the file is, which may not be what a room says.
  final int durationMs;

  /// Every call made, in order, as the channel carries it.
  final List<(String, Map<String, Object?>)> calls = [];

  /// The players open or opening: two at most, as there are two
  /// texture slots.
  final Map<int, _Deck> _active = {};
  static const List<int> slots = [7, 8];

  /// The player the test speaks for: the one opened last.
  int? get player => _active.keys.lastOrNull;
  _Deck? get _deck => _active[player];
  _Deck? get _open => (_deck?.opened ?? false) ? _deck : null;
  int get revision => _deck?.revision ?? 0;
  bool get stalled => _deck?.stalled ?? false;
  int get count => _active.length;

  /// Takes an `open`; answers the code it is refused with, or null:
  /// then it is under way until the test ends it with [finish] or
  /// [drop].
  String? open(int id, String path, int revision, {String? stamp}) {
    calls.add((
      'open',
      {'player': id, 'path': path, 'revision': revision, 'stamp': ?stamp},
    ));
    if (id <= 0 || revision < 0) return 'invalid';
    if (_active.containsKey(id) || _active.length >= 2) return 'busy';
    _active[id] = _Deck(id, revision, nowMs());
    return null;
  }

  /// The open under way succeeds: the texture it draws on.
  int finish() {
    final deck = _deck!;
    final taken = {for (final d in _active.values) d.texture};
    deck
      ..opened = true
      ..texture = slots.firstWhere((slot) => !taken.contains(slot));
    return deck.texture!;
  }

  /// The player the test speaks for is gone without a word: an open
  /// that failed.
  void drop() => _active.remove(player);

  /// Takes a `target`; answers the code it is refused with, or null.
  String? target(int id, PlayerTarget target) {
    calls.add(('target', {'player': id, ...target.toJson()}));
    final deck = _active[id];
    if (id <= 0 || target.revision < 0) return 'invalid';
    if (deck == null) return 'closed';
    if (!deck.opened) return 'busy';
    // A duplicate, or an older one that comes late, is ignored.
    if (target.revision <= deck.revision) return null;
    if (target.positionMs < 0 ||
        target.positionMs > durationMs ||
        target.rateMilli < 250 ||
        target.rateMilli > 4000) {
      return 'invalid';
    }
    deck
      ..revision = target.revision
      ..pending = target;
    return null;
  }

  void close(int id) {
    calls.add(('close', {'player': id}));
    _active.remove(id);
  }

  /// Nobody listens any more: every player is closed.
  void deaf() => _active.clear();

  int _at(_Deck deck) {
    if (!deck.playing || deck.stalled) return deck.positionMs;
    final elapsed = nowMs() - deck.atMs;
    final moved = (elapsed < 0 ? 0 : elapsed) * deck.rateMilli ~/ 1000;
    return (deck.positionMs + moved).clamp(0, durationMs);
  }

  /// Where the picture is now.
  int get positionMs => switch (_deck) {
    final deck? => _at(deck),
    null => 0,
  };

  void _settle(_Deck deck) {
    deck
      ..positionMs = _at(deck)
      ..atMs = nowMs();
  }

  T _say<T extends PlayerEvent>(
    _Deck deck,
    T Function(
      int,
      int, {
      required int positionMs,
      required int atMs,
      int rateMilli,
      bool playing,
    })
    make,
  ) => make(
    deck.id,
    deck.revision,
    positionMs: _at(deck),
    atMs: nowMs(),
    rateMilli: deck.rateMilli,
    playing: deck.playing && !deck.stalled,
  );

  /// The seek under way lands: the picture is at the newest target,
  /// now.  At the very end it does not play.
  PlayerEvent? align() {
    final deck = _open, to = deck?.pending;
    if (deck == null || to == null) return null;
    deck
      ..pending = null
      ..stalled = false
      ..positionMs = to.positionMs
      ..rateMilli = to.rateMilli
      ..playing = to.playing && to.positionMs < durationMs;
    // Said to be playing at once; moving only after [lagMs].
    deck.atMs = nowMs() + (deck.playing ? lagMs : 0);
    return _say(deck, PlayerAligned.new);
  }

  /// Where the picture is, said under the newest revision taken: while
  /// a seek is under way that is still where it was.
  PlayerEvent? position() => switch (_open) {
    final deck? => _say(deck, PlayerPosition.new),
    null => null,
  };

  /// The picture slips by [ms], as a decoder that cannot keep up does.
  void slip(int ms) {
    final deck = _open;
    if (deck == null) return;
    _settle(deck);
    deck.positionMs = (deck.positionMs + ms).clamp(0, durationMs);
  }

  PlayerEvent? stall() {
    final deck = _open;
    if (deck == null || !deck.playing || deck.stalled) return null;
    _settle(deck);
    deck.stalled = true;
    return _say(deck, PlayerStalled.new);
  }

  PlayerEvent? resume() {
    final deck = _open;
    if (deck == null || !deck.stalled) return null;
    deck
      ..stalled = false
      ..atMs = nowMs();
    return _say(deck, PlayerResumed.new);
  }

  /// The picture plays to its end; or, as a runner may also say it, a
  /// seek to the very end has landed there.
  PlayerEvent? end() {
    final deck = _open;
    if (deck == null || deck.pending != null) return null;
    if (!deck.playing && deck.positionMs < durationMs) return null;
    deck
      ..positionMs = durationMs
      ..atMs = nowMs()
      ..playing = false;
    return _say(deck, PlayerEnded.new);
  }

  /// The pipeline breaks: it says so, as `playback`, and is gone.
  PlayerEvent? fail() {
    final deck = _open;
    if (deck == null) return null;
    _active.remove(deck.id);
    return PlayerBroke(deck.id, deck.revision, 'playback');
  }
}

/// A [Pipeline] behind the interface the app plays through.  An `open`
/// is answered when the test answers it, and an event comes when the
/// test has the pipeline say it and somebody listens.
class FakePlayer implements PlayerDevice {
  FakePlayer(this.pipe);

  final Pipeline pipe;

  /// How many are listening to what the players say.
  int listeners = 0;

  late final StreamController<PlayerEvent> _out = StreamController.broadcast(
    sync: true,
    onListen: () => listeners += 1,
    onCancel: () {
      listeners -= 1;
      // The runner closes every player when nobody listens.
      pipe.deaf();
      for (final open in _opens.values) {
        open.completeError(const PlayerFailure('closed'));
      }
      _opens.clear();
    },
  );
  final Map<int, Completer<PlayerSurface>> _opens = {};

  @override
  Stream<PlayerEvent> get events => _out.stream;

  @override
  Future<PlayerSurface> open(
    int player,
    String path,
    int revision, {
    String? stamp,
  }) {
    // The runner opens nothing for nobody.
    if (listeners == 0) return Future.error(const PlayerFailure('closed'));
    final refused = pipe.open(player, path, revision, stamp: stamp);
    if (refused != null) return Future.error(PlayerFailure(refused));
    return (_opens[player] = Completer()).future;
  }

  @override
  Future<void> target(int player, PlayerTarget target) async {
    final refused = pipe.target(player, target);
    if (refused != null) throw PlayerFailure(refused);
  }

  @override
  Future<void> close(int player) async {
    pipe.close(player);
    // An open under way is answered `closed`.
    _opens.remove(player)?.completeError(const PlayerFailure('closed'));
  }

  /// The open under way succeeds, with a picture [width] by [height].
  void finish({int width = 1920, int height = 1080, String? audio}) {
    final id = pipe.player;
    final texture = pipe.finish();
    _opens
        .remove(id)
        ?.complete(
          PlayerSurface(
            texture: texture,
            durationMs: pipe.durationMs,
            width: width,
            height: height,
            audio: audio,
          ),
        );
  }

  /// The open under way fails.
  void refuse(String kind) {
    final id = pipe.player;
    pipe.drop();
    _opens.remove(id)?.completeError(PlayerFailure(kind));
  }

  /// Delivers what the pipeline said, if it said anything: to whoever
  /// listens, for what is said to nobody is not kept.
  void say(PlayerEvent? event) {
    if (event != null && listeners > 0) _out.add(event);
  }
}

/// A full room view as a core sends one to a member of the room.
Map<String, Object?> roomJson({
  String status = 'syncing',
  String session = 's1',
  String? token = 't1',
  String media = 'blake3:abc123',
  bool playing = false,
  int rateMilli = 1000,
  int groupMs = 0,
  int? positionMs,
  int asOfMs = 0,
  int durationMs = 60000,
  bool? ready,
}) => {
  'status': status,
  'session': session,
  'revision': 1,
  'pending': false,
  'online': true,
  'chat': '#general',
  'media_id': media,
  'title': 'Film',
  'duration_ms': durationMs,
  'me': 'me',
  'host': 'mira',
  'peer': 'mira',
  'controller': 'mira',
  'members': [
    {'id': 'mira', 'label': 'Mira', 'host': true},
    {'id': 'me', 'label': 'Me', 'me': true},
  ],
  'controls': [
    if (ready ?? status == 'syncing') 'ready',
    if (status == 'paused_here') 'rejoin' else 'pause_for_me',
    'leave',
  ],
  'target': ?token,
  'position_ms': positionMs ?? groupMs,
  'group_position_ms': groupMs,
  'playing': playing,
  'rate_milli': rateMilli,
  'as_of_ms': asOfMs,
};

/// The card of the file [roomJson]'s media names, on this device or not.
Map<String, Object?> fileJson({bool here = true}) => {
  'chat': '#general',
  'id': 'f1',
  'sender': 'mira',
  'recipient': 'me',
  'filename': 'film.mkv',
  'outgoing': false,
  // The room names it in lower case, whatever case the card has it in.
  'blob': {'id': 'ABC123', 'size': 10},
  'access': 'open',
  'download': here ? 'cached' : 'offered',
  'bytes': here ? 10 : 0,
  'retryable': false,
  'sender_online': true,
  'source_status': 'online',
  'retention': 'kept',
  'recorder': 'none',
  'can_approve': false,
  'controls': here ? ['open', 'export'] : ['download'],
  'recorder_online': false,
};

/// A real core (it does not say it is the simulator) that the test
/// speaks for.
class Staged implements Core {
  final StreamController<Snapshot> out = StreamController.broadcast(sync: true);
  final List<(Command, int)> sent = [];
  final ReferenceMachine _base = ReferenceMachine();
  Map<String, Object?>? _watch;
  List<Map<String, Object?>> _files = [];

  @override
  Stream<Snapshot> get snapshots => out.stream;

  @override
  void send(Command command, int seq) => sent.add((command, seq));

  /// The commands sent with [op], with their request numbers.
  List<(Command, int)> asked(String op) => [
    for (final (command, seq) in sent)
      if (command.op == op) (command, seq),
  ];

  /// A snapshot.  The room and the files stay as last shown unless
  /// given; [seq] is the request it answers, [path] the `file_path` of
  /// the answer and [error] why it was refused.
  void show({
    Map<String, Object?>? watch,
    bool noRoom = false,
    List<Map<String, Object?>>? files,
    int? seq,
    String? path,
    String? stamp,
    String? error,
    Map<String, Object?> extra = const {},
  }) {
    if (watch != null) _watch = watch;
    if (noRoom) _watch = null;
    if (files != null) _files = files;
    out.add(
      Snapshot.fromJson({
        ..._base.handleLine('{"op":"snapshot"}').toJson(),
        'seq': seq,
        'error': error,
        'error_kind': ?error,
        'simulated': false,
        'files': _files,
        'file_path': ?path,
        'file_stamp': ?stamp,
        'watch_chats': null,
        'watch_stream': 'ready',
        'watch_available': true,
        'watch_can_retry': false,
        'watch': _watch,
        ...extra,
      }),
    );
  }

  @override
  Future<void> close() => out.close();
}
