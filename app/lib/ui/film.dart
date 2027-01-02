import 'dart:async';
import 'dart:math';

import 'package:flutter/foundation.dart';

import '../core/player_device.dart';
import '../core/subtitle_files.dart';
import '../core/voice.dart';
import '../core/watch.dart' show mediaAdvance;
import 'path.dart' show lastName;
import 'subtitle_choices.dart';

part 'film_room.dart';
part 'film_files.dart';
part 'film_subtitles.dart';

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

const tracksApart =
    'The picture and sound of this video are too far apart to play here.';

/// Minutes and seconds, with hours once there are any: `12:48`.
String time(int? ms) {
  if (ms == null) return '--:--';
  final s = (ms < 0 ? 0 : ms) ~/ 1000;
  String two(int n) => n.toString().padLeft(2, '0');
  final h = s ~/ 3600, m = s % 3600 ~/ 60;
  return h > 0 ? '$h:${two(m)}:${two(s % 60)}' : '${two(m)}:${two(s % 60)}';
}

String rateLabel(int milli) {
  final whole = milli ~/ 1000, rest = milli % 1000;
  final fraction = rest == 0
      ? ''
      : '.${rest.toString().padLeft(3, '0').replaceAll(RegExp(r'0+$'), '')}';
  return '$whole$fraction×';
}

/// Keep listening to the old player's reads until the new sound is in step.
/// If the change fails, its last report applies again.
class _Reading {
  final closed = Completer<void>();
  StreamSubscription<FilmLoad>? loads;
  FilmLoad? load;
  int size = 0;

  void close() {
    closed.complete();
    unawaited(loads?.cancel());
  }
}

/// A film that I watch alone. I am told nothing by others, and tell nobody.
///
/// My wishes are kept in every phase, and the newest one counts: whoever
/// presses Play while the film opens sees it start.
class MyFilm extends ChangeNotifier {
  MyFilm({
    required this.name,
    required FilmDevice device,
    required Future<Film?> Function(Future<void> closed) open,
    required int Function() now,
    this.language,
    this.remember,
    this.subtitleChoices,
    this.subtitleFiles,
    this.rememberSubtitles,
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
  final SubtitleChoices Function()? subtitleChoices;
  final SubtitleFiles? Function()? subtitleFiles;
  final ValueChanged<SubtitleChoices>? rememberSubtitles;
  late final subtitles = FilmSubtitles._(
    _device,
    notifyListeners,
    subtitleChoices,
    rememberSubtitles,
    subtitleFiles,
  );
  final String? Function()? language;
  final ValueChanged<String>? remember;

  /// A clock in milliseconds that never goes back.
  final int Function() _now;

  /// Asked again at each opening. It answers once the film begins to be here,
  /// and fails if it cannot be read.
  final Future<Film?> Function(Future<void> closed) _source;
  final _readings = <int, _Reading>{};
  late final StreamSubscription<PlayerEvent> _said;

  FilmPhase get phase => _phase;
  FilmPhase _phase = FilmPhase.noFile;

  /// Null until the film is open, and after it failed.
  PlayerSurface? get surface => _held?.surface ?? _surface;
  PlayerSurface? _surface;

  /// A failed player loses its texture immediately. Keep the shape and
  /// controls, but never show another player's preroll in that slot.
  bool get hasPicture => _held == null ? _surface != null : _held!.id != null;

  // During a change the old picture stays on screen. Only the new player
  // takes targets and reports positions. A broken old player cannot resume.
  ({int? id, int revision, PlayerSurface surface})? _held;
  int? _choice;
  final _failed = <int>{};
  String? _soundProblem;
  String? get soundProblem => _soundProblem;

  bool canChoose(SoundTrack track) =>
      track.playable && !_failed.contains(track.number);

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
  FilmLoad? get _load => _readings[_player]?.load;
  int get _size => _readings[_player]?.size ?? 0;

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
  // The preview player numbers count up from one on the same channel.
  static int _players = 1 << 32;
  int? _player;

  /// The last one that was opened, also after it failed.
  int? _newest;
  int _revision = 0;

  /// The place in the last target, and whether it plays from there.
  int _sentMs = 0;
  bool _sentPlaying = false;

  bool get _isOpen => surface != null;

  void tryAgain() {
    if (_phase == FilmPhase.cannotPlay && _problem != PlayerFailure.gone) {
      unawaited(_open());
    }
  }

  /// From the start if the film is at its end.
  void play() {
    if (_plays) return;
    if (_phase == FilmPhase.end ||
        _held != null && _positionMs == surface?.durationMs) {
      _positionMs = 0;
    }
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
    final last = surface?.durationMs;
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
    subtitles._end();
    unawaited(_said.cancel());
  }

  @override
  void dispose() {
    close();
    super.dispose();
  }

  void chooseSound(int number) {
    final old = surface;
    if (old == null ||
        !old.tracks.any((t) => t.number == number && canChoose(t))) {
      return;
    }
    _waiting = null;
    _soundProblem = null;
    if (old.sound == number && _held?.id != null) {
      _closePlayer(_player);
      return _resume();
    }
    if (_held == null && old.sound == number) return notifyListeners();
    _choice = number;
    if (_held == null) {
      _positionMs = positionMs;
      _cancelStart();
      final id = _player!;
      _held = (id: id, revision: ++_revision, surface: old);
      unawaited(
        _device
            .target(
              id,
              PlayerTarget(
                revision: _revision,
                positionMs: _positionMs,
                rateMilli: speed,
                playing: false,
              ),
            )
            .catchError((Object _) => _lostOld(id)),
      );
    } else {
      _cancelStart();
      _closePlayer(_player);
    }
    unawaited(_open());
  }

  void _lostOld(int id) {
    final held = _held;
    if (held == null || held.id != id) return;
    _held = (id: null, revision: held.revision, surface: held.surface);
    _closePlayer(id);
    notifyListeners();
  }

  void _cancelStart() {}

  void _resume() {
    _cancelStart();
    final held = _held!;
    _held = null;
    _choice = null;
    _player = _newest = held.id!;
    _starved = false;
    _surface = held.surface;
    _revision = held.revision;
    _opened();
  }

  int? _waiting;

  Future<void> _open() async {
    final player = _player = _newest = ++_players;
    final reading = _readings[player] = _Reading();
    _problem = _format = null;
    _surface = null;
    _waits = _starved = false;
    _enter(_held == null ? FilmPhase.noFile : FilmPhase.moving);
    // What comes back may belong to an opening that is over.
    bool over() => _player != player;
    Film? film;
    Future<void>? free;
    try {
      film = await _source(reading.closed.future);
      if (over()) return;
      if (film == null) return close();
      unawaited(
        film.gone.then((_) {
          // It counts also if the player failed first, at its next read.
          if (_newest == player || _held?.id == player) {
            _fail(PlayerFailure.gone);
          }
        }),
      );
      reading.size = film.size;
      reading.loads = film.loads.listen((load) {
        reading.load = load;
        if (_player != player) return;
        if (_surface != null) _feed();
        notifyListeners();
      });
      if (_held == null) _enter(FilmPhase.opening);
      free = _device.nextClose;
      final surface = await _device.openFilm(
        player,
        film,
        0,
        sound: _choice,
        language: language?.call(),
        skip: _failed,
      );
      // Whoever ended it has also closed the player.
      if (over()) return;
      if (_held != null &&
          (surface.durationMs != _held!.surface.durationMs ||
              _choice != null && surface.sound != _choice)) {
        return _broke('playback');
      }
      _surface = surface;
      _revision = 0;
      _opened();
    } catch (e) {
      if (over()) return;
      if (e is PlayerFailure &&
          e.kind == 'busy' &&
          free != null &&
          _held != null) {
        // The runner never took this player. Closing it would wake our
        // own waiter and make a loop while both slots are occupied.
        _readings.remove(player)?.close();
        _player = null;
        final choice = _choice;
        if (_held?.id != null) _resume();
        _waiting = player;
        unawaited(
          free.then((_) {
            if (_waiting != player) return;
            _waiting = null;
            if (_held == null && choice != null) {
              chooseSound(choice);
            } else {
              unawaited(_open());
            }
          }),
        );
      } else if (e is PlayerFailure) {
        _broke(e.kind, format: e.format, sound: e.sound);
      } else {
        _broke('unreadable');
      }
    } finally {
      // Nothing, if the player has taken it.
      film?.drop();
    }
  }

  /// The player is there, and goes to where I want it.
  void _opened() => jump(_positionMs);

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
    if (_surface == null) return notifyListeners();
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
        if (_player == player && _revision == target.revision) {
          _broke(e is PlayerFailure ? e.kind : 'unknown');
        }
      }),
    );
  }

  void _hear(PlayerEvent event) {
    if (event is PlayerBroke && event.player == _held?.id) {
      if (event.kind == PlayerFailure.asleep) return close();
      if (event.kind == 'sound' && _held?.surface.sound != null) {
        _failed.add(_held!.surface.sound!);
      }
      return _lostOld(event.player);
    }
    if (event.player != _player) return;
    if (event is PlayerBroke) return _broke(event.kind, sound: event.sound);
    // Said before the player knew my last wish.
    if (_surface == null ||
        event is! PlayerReport ||
        event.revision != _revision) {
      return;
    }
    if (_held != null && event is! PlayerAligned && event is! PlayerEnded) {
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

  void _broke(String kind, {String? format, int? sound}) {
    if (kind == PlayerFailure.gone || kind == PlayerFailure.asleep) {
      return _fail(kind);
    }
    if (_held?.id != null && _choice != null) {
      _failed.add(_choice!);
      _soundProblem = 'This sound track cannot be played.';
      _closePlayer(_player);
      return _resume();
    }
    // Each failed decoder removes one possibility from this film only.
    final failed = sound ?? _surface?.sound;
    if (kind == 'sound' && failed != null && _failed.add(failed)) {
      _positionMs = positionMs;
      _cancelStart();
      _waiting = null;
      _choice = null;
      if (_surface case final old?) {
        _held ??= (id: null, revision: _revision, surface: old);
      }
      _closePlayer(_player);
      unawaited(_open());
      return;
    }
    _fail(kind, format: format);
  }

  void _fail(String kind, {String? format}) {
    if (_phase == FilmPhase.closed) return;
    if (kind == PlayerFailure.asleep) return close();
    // A late cancellation or player error cannot make a gone film retryable.
    if (_problem == PlayerFailure.gone) return;
    _release();
    _problem = kind;
    if (kind == PlayerFailure.gone) subtitles._end();
    _format = format;
    _enter(FilmPhase.cannotPlay);
  }

  void _release() {
    _positionMs = positionMs;
    _cancelStart();
    _closePlayer(_held?.id);
    _closePlayer(_player);
    _held = null;
    _waiting = null;
    _choice = null;
    _player = null;
    _surface = null;
    _waits = _starved = false;
  }

  void _closePlayer(int? player) {
    if (player != null) {
      subtitles._close(player);
      _readings.remove(player)?.close();
      // One that failed or never opened is closed already.
      unawaited(_device.close(player).catchError((Object _) {}));
    }
  }

  /// The device keeps the screen on.
  bool _awake = false;

  void _enter(FilmPhase phase) {
    _phase = phase;
    if (_held != null &&
        (phase == FilmPhase.playing ||
            phase == FilmPhase.standing ||
            phase == FilmPhase.end)) {
      _closePlayer(_held!.id);
      _held = null;
      final choice = _choice;
      _choice = null;
      if (choice != null) {
        final track = _surface!.tracks.firstWhere((t) => t.number == choice);
        if (!track.commentary && track.language != null) {
          remember?.call(track.language!);
        }
      }
    }
    if (_held == null && _surface != null) {
      subtitles._show(_player!, _surface!);
    }
    // Also while its data is on the way.
    final runs = _isOpen && _plays;
    if (runs != _awake) unawaited(_device.keepAwake(_awake = runs));
    notifyListeners();
  }
}
