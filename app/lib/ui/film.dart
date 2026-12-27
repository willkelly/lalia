import 'dart:async';
import 'dart:math';

import 'package:flutter/foundation.dart';

import '../core/player_device.dart';
import '../core/voice.dart';
import '../core/watch.dart' show mediaAdvance;
import 'watch.dart' show rateLabel, time;

part 'film_room.dart';

/// The speeds to choose from, in thousandths of normal speed.
const filmSpeeds = [
  250, 500, 750, 1000, 1250, 1500, 1750, 2000, 3000, 4000, //
];

/// So much of a film is ahead before it goes on after it had to wait. As long
/// as it takes to play that.
const _fedMs = 5000;

/// Where my player is. The table is 2.2 of `doc/design/watch-together.md`.
enum FilmPhase {
  noFile,
  opening,

  /// On its way to a place, or without data there.
  moving,
  standing,
  playing,

  /// The last picture stays.
  end,
  cannotPlay,

  /// For good. Only a new click plays the film again.
  closed,
}

/// A film that I watch alone. I am told nothing by others, and tell nobody.
///
/// My wishes are kept in every phase, and the newest one counts: whoever
/// presses Play while the film opens sees it start.
class MyFilm extends ChangeNotifier {
  MyFilm({
    required this.name,
    required FilmDevice device,
    required Future<Film> Function() open,
    required int Function() now,
    int startMs = 0,
    int speed = 1000,
  }) : _device = device,
       _now = now,
       _source = open,
       _positionMs = startMs,
       _speed = speed {
    _said = device.events.listen(
      _hear,
      onError: (Object e) => _fail(e is PlayerFailure ? e.kind : 'unknown'),
    );
    unawaited(_open());
  }

  /// A room can be known before the message with its film.
  String name;
  final FilmDevice _device;

  /// A clock in milliseconds that never goes back.
  final int Function() _now;

  /// Asked again at each opening. It answers once the film begins to be here,
  /// and fails if it cannot be read.
  final Future<Film> Function() _source;
  late final StreamSubscription<PlayerEvent> _said;

  FilmPhase get phase => _phase;
  FilmPhase _phase = FilmPhase.noFile;

  /// Null until the film is open, and after it failed.
  PlayerSurface? get surface => _surface;
  PlayerSurface? _surface;

  /// Whether the film plays as soon as it can.
  bool get plays => _plays;
  bool _plays = true;

  /// Where the film is now, or where I sent it. The player says it only now
  /// and then, so while it plays the time since then is added.
  int get positionMs => _phase != FilmPhase.playing
      ? _positionMs
      : min(_playerAt(_now()), _surface!.durationMs);
  int _positionMs;
  int _heardMs = 0;

  int _playerAt(int ms) => _positionMs + mediaAdvance(ms - _heardMs, _speed);

  /// In thousandths of normal speed.
  int get speed => _speed;
  int _speed;

  /// The speed that was too much for this computer, until my next wish.
  int? get tooMuch => _tooMuch;
  int? _tooMuch;

  /// The player waits for data.
  bool get waits => _waits || starved;
  bool _waits = false;

  /// It would play, but the picture stands until more of the film is here.
  bool get starved => _starved && _plays;
  bool _starved = false;

  /// While the player opens too.
  bool get reads => _load?.waits ?? false;
  FilmLoad? _load;
  StreamSubscription<FilmLoad>? _loads;
  int _size = 0;

  int _msOf(int bytes) =>
      _size == 0 ? 0 : bytes * (_surface?.durationMs ?? 0) ~/ _size;

  /// So much of it is here from where the player reads.
  int get aheadMs =>
      _load == null ? 0 : _msOf(_load!.to - _load!.at) * 1000 ~/ speed;

  /// Up to there the film is here. Null if nothing of it is on its way.
  int? get loadedMs =>
      _load == null || _load!.to >= _size ? null : _msOf(_load!.to);

  /// Of what it needs to go on, in percent.
  int get fedPercent => _isFed ? 100 : aheadMs * 100 ~/ _fedMs;

  bool get _isFed => _load == null || _load!.to >= _size || aheadMs >= _fedMs;

  /// The device's word for why it cannot play.
  String? get problem => _problem;
  String? _problem;

  /// The format that it cannot play, if that is why.
  String? get format => _format;
  String? _format;

  // Unique in the app: a new film may open while the last one still closes.
  static int _players = 0;
  int? _player;

  /// The last one that was opened, also after it failed.
  int? _newest;
  int _revision = 0;

  /// The place in the last target, and whether it plays from there.
  int _sentMs = 0;
  bool _sentPlaying = false;

  bool get _isOpen => _surface != null;

  void tryAgain() {
    if (_phase == FilmPhase.cannotPlay && _problem != PlayerFailure.gone) {
      unawaited(_open());
    }
  }

  /// From the start if the film is at its end.
  void play() {
    if (_plays) return;
    if (_phase == FilmPhase.end) _positionMs = 0;
    _plays = true;
    _starved = reads;
    _go();
  }

  void pause() {
    if (!_plays) return;
    _positionMs = positionMs;
    _plays = false;
    _go();
  }

  /// From here on, without a jump.
  void setSpeed(int speed) {
    if (speed == _speed) return;
    _positionMs = positionMs;
    _speed = speed;
    _go();
  }

  /// To the next speed of the list, if there is one.
  void faster() => _speedTo(filmSpeeds.where((s) => s > _speed).firstOrNull);
  void slower() => _speedTo(filmSpeeds.where((s) => s < _speed).lastOrNull);
  void _speedTo(int? speed) => setSpeed(speed ?? _speed);

  void jump(int positionMs) {
    final last = _surface?.durationMs;
    _positionMs = last == null
        ? (positionMs < 0 ? 0 : positionMs)
        : positionMs.clamp(0, last);
    // What is there may be here.
    _starved = false;
    _go();
  }

  void close() {
    if (_phase == FilmPhase.closed) return;
    _release();
    _enter(FilmPhase.closed);
    unawaited(_said.cancel());
  }

  @override
  void dispose() {
    close();
    super.dispose();
  }

  Future<void> _open() async {
    final player = _player = _newest = ++_players;
    _problem = _format = null;
    _enter(FilmPhase.noFile);
    // What comes back may belong to an opening that is over.
    bool over() => _player != player;
    Film? film;
    try {
      film = await _source();
      if (over()) return;
      unawaited(
        film.gone.then((_) {
          // It counts also if the player failed first, at its next read.
          if (_newest == player) _fail(PlayerFailure.gone);
        }),
      );
      _size = film.size;
      _loads = film.loads.listen(_hearLoad);
      _enter(FilmPhase.opening);
      final surface = await _device.openFilm(player, film, 0);
      // Whoever ended it has also closed the player.
      if (over()) return;
      _surface = surface;
      _revision = 0;
      _opened();
    } catch (e) {
      if (over()) return;
      if (e is PlayerFailure) {
        _fail(e.kind, format: e.format);
      } else {
        _fail('unreadable');
      }
    } finally {
      // Nothing, if the player has taken it.
      film?.drop();
    }
  }

  /// The player is there, and goes to where I want it.
  void _opened() => jump(_positionMs);

  void _hearLoad(FilmLoad load) {
    _load = load;
    if (_isOpen) _feed();
    notifyListeners();
  }

  /// A film whose bytes come too slowly stands until there are enough of them.
  void _feed() {
    if (!_plays) return;
    if (_starved) {
      if (!_isFed) return;
      _starved = false;
      _fed();
    } else if (reads) {
      // During a move or stall keep the player's own position. The room
      // can be showing where everybody else has got to meanwhile.
      if (_phase == FilmPhase.playing) _positionMs = positionMs;
      _starved = true;
      _hold();
    }
  }

  void _hold() => _send(playing: false);
  void _fed() => _send(playing: true);

  /// Sends the player to where I want it.
  void _go() {
    _tooMuch = null;
    if (!_isOpen) return notifyListeners();
    _send(playing: _plays && !_starved);
  }

  void _send({required bool playing}) {
    _waits = false;
    _enter(FilmPhase.moving);
    final target = PlayerTarget(
      revision: ++_revision,
      positionMs: _sentMs = _positionMs,
      rateMilli: _speed,
      playing: _sentPlaying = playing,
    );
    final player = _player!;
    unawaited(
      _device.target(player, target).catchError((Object e) {
        if (_player == player) {
          _fail(e is PlayerFailure ? e.kind : 'unknown');
        }
      }),
    );
  }

  void _hear(PlayerEvent event) {
    if (event.player != _player) return;
    if (event is PlayerBroke) return _fail(event.kind);
    // Said before the player knew my last wish.
    if (!_isOpen || event is! PlayerReport || event.revision != _revision) {
      return;
    }
    if (event is PlayerEnded ||
        event is! PlayerSlow &&
            !event.playing &&
            event.positionMs >= _surface!.durationMs) {
      _waits = false;
      _ended(event);
    } else {
      _positionMs = event.positionMs;
      _heardMs = _saidAt(event);
      if (event is PlayerSlow) return _slow();
      _waits = event is PlayerStalled;
      if (_waits) {
        _came(FilmPhase.moving);
      } else {
        _came(event.playing ? FilmPhase.playing : FilmPhase.standing);
      }
    }
    // The player can have asked before I sent it here.
    _feed();
  }

  /// When it was so, on [_now].
  int _saidAt(PlayerReport event) => _now();

  /// The player is there now.
  void _came(FilmPhase next) => _enter(next);

  void _ended(PlayerReport event) {
    _positionMs = event.positionMs;
    _plays = _starved = false;
    _enter(FilmPhase.end);
  }

  void _slow() {
    final speed = _speed;
    setSpeed(1000);
    _tooMuch = speed;
    notifyListeners();
  }

  void _fail(String kind, {String? format}) {
    if (_phase == FilmPhase.closed) return;
    if (kind == PlayerFailure.asleep) return close();
    _release();
    _problem = kind;
    _format = format;
    _enter(FilmPhase.cannotPlay);
  }

  void _release() {
    _positionMs = positionMs;
    final player = _player;
    _player = null;
    _surface = null;
    unawaited(_loads?.cancel());
    _load = null;
    _waits = _starved = false;
    if (player != null) {
      // One that failed or never opened is closed already.
      unawaited(_device.close(player).catchError((Object _) {}));
    }
  }

  /// The device keeps the screen on.
  bool _awake = false;

  void _enter(FilmPhase phase) {
    _phase = phase;
    // Also while its data is on the way.
    final runs = _isOpen && _plays;
    if (runs != _awake) unawaited(_device.keepAwake(_awake = runs));
    notifyListeners();
  }
}
