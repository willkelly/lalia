part of 'film.dart';

/// How far my player may be from the others, on the clock.
const _nearMs = 500;

/// Nobody goes further ahead of the others to wait for them.
const _mostLeadMs = 30000;

/// So long after a press the film starts, for the way to the others.
const _soonMs = 300;

/// The film of a room. The step that the core tells says where it is for all;
/// my player follows it, or stands while I have paused for myself. The tables
/// are 2.1 to 2.5 of `doc/design/watch-together.md`.
class RoomFilm extends MyFilm {
  RoomFilm({
    required super.name,
    required super.device,
    required super.open,
    required super.now,
    super.language,
    super.remember,
    super.subtitleChoices,
    super.subtitleFiles,
    super.rememberSubtitles,
    required this.join,
    required MyFilmDto film,
    required void Function(VoiceDeed) tell,
    this.log,
    int beginMs = 0,
  }) : _step = film.step,
       _wait = film.waits,
       _beginMs = beginMs,
       _tell = tell {
    _follow();
    _begin();
  }

  /// Where I was as I came, if nobody was here.
  int _beginMs;

  /// Takes everybody there, unless somebody has moved the film before.
  void _begin() {
    if (_wait != null) return;
    if (_beginMs > 0 && _step.count == BigInt.zero) jump(_beginMs);
    _beginMs = 0;
  }

  /// Of my voice. A later join has a player of its own.
  final BigInt join;
  final void Function(VoiceDeed) _tell;
  final void Function(String)? log;

  FilmStepDto _step;
  FilmWaitsDto? _wait;

  /// Somebody tells a later step that I cannot place yet, or never can.
  FilmWaitsDto? get wait => _wait;

  /// Nobody could tell me yet where the film is.
  bool get joining => _wait != null && _step.count == BigInt.zero;

  int? _lengthMs;

  int get _sinceMs => _step.atUs ~/ 1000;

  /// Where the film is for all at [ms].
  int _placeAt(int ms) {
    final on = _step.playing
        ? mediaAdvance(max(0, ms - _sinceMs), _step.speedMilli)
        : 0;
    return min(_step.positionMs + on, _lengthMs ?? _step.positionMs + on);
  }

  int get roomMs => _placeAt(_now());

  bool get atEnd => _lengthMs != null && roomMs >= _lengthMs!;

  /// Whether it goes on for the others. Only the step counts, not my player.
  bool get runs => _step.playing && !atEnd;

  /// Where I stand, after [pause].
  int? _pausedAt;
  bool get pausedForMe => _pausedAt != null;

  /// Where the others are from where I stand, in whole seconds.
  int get ahead => _aheadMs ~/ 1000;
  int get _aheadMs => roomMs - positionMs;

  /// Until [ahead] is another one, while it goes on for them.
  int _aheadChangesIn(int now) {
    final next = ahead < 0 ? ahead * 1000 + 1 : (ahead + 1) * 1000;
    return max(0, _sinceMs - now) + ((next - _aheadMs) * 1000 / speed).ceil();
  }

  @override
  int get speed => _step.speedMilli;

  @override
  int get positionMs =>
      _pausedAt ?? (_phase == FilmPhase.playing ? super.positionMs : roomMs);

  // What only moves me.

  bool get canPause => _wait == null && !pausedForMe && runs;

  @override
  void pause() {
    if (!canPause) return;
    _pausedAt = positionMs;
    _follow();
  }

  /// Back to the others. It never moves them.
  @override
  void play() {
    if (!pausedForMe) return;
    _pausedAt = null;
    _follow();
  }

  /// A click on the picture, or Space. False if it moves nothing, because the
  /// film stands for all.
  bool pauseOrReturn() {
    if (pausedForMe) {
      play();
    } else if (_wait == null) {
      if (!runs) return false;
      pause();
    }
    return true;
  }

  // What moves everybody. The step that comes back moves me too.

  bool get canPress => _wait == null;
  bool get canMove => canPress && !pausedForMe;

  /// The place that I asked for last, until the core has told it.
  int? _asked;

  /// When somebody else turned Play into Pause, or back.
  int? _turnedMs;

  void pauseOrPlayForAll() {
    final now = _now();
    // The hand was on its way to what the button said before, and now it is so.
    if (_turnedMs case final at? when now - at < _nearMs) return;
    if (runs) return _press(_placeAt(now), now, playing: false);
    _press(atEnd ? 0 : _placeAt(now), now + _soonMs, playing: true);
  }

  @override
  void jump(int positionMs) {
    if (!canMove) return;
    _asked = positionMs.clamp(0, _lengthMs ?? max(0, positionMs));
    _press(_asked!, _now() + (_step.playing ? _soonMs : 0));
  }

  void jumpBy(int ms) => jump((_asked ?? roomMs) + ms);

  @override
  void setSpeed(int speed) {
    if (!canMove || speed == this.speed) return;
    final at = _now() + (_step.playing ? _soonMs : 0);
    _press(_placeAt(at), at, speed: speed);
  }

  void _press(int positionMs, int atMs, {bool? playing, int? speed}) {
    if (!canPress) return;
    _tell(
      PressFilm(
        join,
        playing: playing ?? _step.playing,
        positionMs: positionMs,
        atUs: atMs * 1000,
        speed: speed ?? _step.speedMilli,
      ),
    );
  }

  /// What the core says of this room now.
  void told(MyFilmDto film, {String? name}) {
    this.name = name ?? this.name;
    final before = _step, after = film.step, ran = runs, waited = joining;
    _wait = film.waits;
    if (_wait != null) _asked = null;
    if ((before.count, before.byHex, before.join) ==
        (after.count, after.byHex, after.join)) {
      notifyListeners();
      return _begin();
    }
    _step = after;
    _asked = null;
    _turnedMs = !after.mine && ran != runs ? _now() : null;
    // The step that I waited for as I came can be an hour old. And who has
    // pressed nothing only came.
    if (!after.mine && !waited && after.count > BigInt.zero) {
      _notice(before, after);
    }
    _follow();
    _begin();
  }

  /// What somebody did, or why my key did nothing.
  String? get said => _saidNow;
  String? _saidNow;
  Timer? _saidEnds;

  void say(String? words) {
    _saidEnds?.cancel();
    _saidNow = words;
    _saidEnds = words == null
        ? null
        : Timer(const Duration(seconds: 6), () => say(null));
    notifyListeners();
  }

  (FilmStepDto, int)? _noticed;

  void _notice(FilmStepDto before, FilmStepDto after) {
    // A search with five jumps reads as one.
    final from = switch (_noticed) {
      (final first, final at)
          when before.byHex == after.byHex && _now() - at < 2000 =>
        first,
      _ => before,
    };
    _noticed = (from, _now());
    final speed = after.speedMilli == from.speedMilli
        ? null
        : rateLabel(after.speedMilli);
    final what = switch (after.playing) {
      _ when after.playing == from.playing =>
        speed != null
            ? 'set the speed to $speed'
            : 'jumped to ${time(after.positionMs)}',
      true => ['started the film', ?speed].join(' · '),
      false => ['paused', ?speed].join(' · '),
    };
    say('${after.byName} $what');
  }

  // My player.

  /// It begins to play then.
  Timer? _start;
  int _startMs = 0;

  /// The last move began then, and the next one may take so long.
  int _movedMs = 0;
  int _leadMs = _nearMs;
  int _playSentMs = 0;
  int _delayMs = 0;
  bool _starting = false;
  bool _waitedForData = false;
  int _corrections = 0;
  int? _nearSince;

  /// Only a new miss can cause a move. A player running too slowly can
  /// be near for a few seconds after every move.
  bool _correct() {
    if (_tooMuch != null) return false;
    if (_corrections == 3) {
      _tooMuch = _speed;
      return false;
    }
    _corrections++;
    _prepare();
    return true;
  }

  /// Since then my picture stands while the film goes on for the others.
  int? _lagsSince;

  /// It is said after a second. Most moves are over by then.
  int get _saysLagIn => _lagsSince == null ? 1000 : 1000 + _lagsSince! - _now();
  bool get catchingUp => _lagsSince != null && _saysLagIn <= 0;

  void _follow() {
    _cancelStart();
    _starting = false;
    _nearSince = _tooMuch = null;
    _corrections = 0;
    _plays = !pausedForMe && runs;
    if (_surface == null) return notifyListeners();
    if (!_plays) {
      _starved = false;
      return _stand(_pausedAt ?? roomMs);
    }
    final now = _now();
    if (_starved = _starved || reads) return _prepare();
    if (_phase == FilmPhase.playing && _isNear(now)) {
      if (_speed == speed) return notifyListeners();
      return _playFrom(max(now, _sinceMs), () => roomMs);
    }
    if (_phase == FilmPhase.standing &&
        _sentMs == _step.positionMs &&
        now <= _sinceMs + _nearMs) {
      return _playFrom(_sinceMs, () => _sentMs);
    }
    _prepare();
  }

  /// Whether my player is where the others are, or will be at the step.
  bool _isNear(int now) {
    final at = max(now, _sinceMs);
    return (_playerAt(at) - _placeAt(at)).abs() <= mediaAdvance(_nearMs, speed);
  }

  void _stand(int ms) {
    _speed = speed;
    final there = _phase == FilmPhase.end
        ? ms >= _lengthMs!
        : _phase == FilmPhase.standing && ms == _sentMs;
    if (there) return notifyListeners();
    _positionMs = ms;
    _send(playing: false);
  }

  /// Goes ahead of the others and holds the picture until they are there.
  void _prepare() {
    _nearSince = null;
    _starting = false;
    _waitedForData = _starved || reads;
    _movedMs = _now();
    final ahead = min(_mostLeadMs, _leadMs + _delayMs);
    _startMs = max(_sinceMs, _movedMs + ahead);
    // Seeking to the end would finish my film while the room still plays.
    if (_placeAt(_startMs) == _lengthMs) {
      _startMs = max(_sinceMs, _movedMs);
    }
    _positionMs = _placeAt(_startMs);
    _speed = speed;
    _send(playing: false);
  }

  /// A read can wait even in the last half second, after my player stopped.
  /// Tell the others until they reach the end, without moving the player.
  @override
  bool get starved =>
      (super.starved || _phase == FilmPhase.end && !pausedForMe && reads) &&
      runs;

  /// The others go on meanwhile, so what I wait for is ahead of them. Before it
  /// plays, my player is there already.
  @override
  void _hold() {
    _nearSince = null;
    _starting = false;
    _waitedForData = true;
    if (_sentPlaying) {
      if (_tooMuch != null) return super._hold();
      return _prepare();
    }
    if (_start == null && _phase != FilmPhase.standing) return;
    _start?.cancel();
    _start = null;
    // It can have stood there for an hour before the others went on.
    _movedMs = _now();
    _enter(FilmPhase.standing);
  }

  @override
  void _fed() {
    if (_phase == FilmPhase.standing) _came(_phase);
  }

  void _playFrom(int atMs, int Function() place) {
    _start = Timer(Duration(milliseconds: max(0, atMs - _now())), () {
      _start = null;
      _positionMs = place();
      _speed = speed;
      _playSentMs = _now();
      _starting = _tooMuch == null;
      _send(playing: true);
    });
    notifyListeners();
  }

  @override
  void _opened() {
    _delayMs = 0;
    _leadMs = _nearMs;
    final length = _lengthMs = _surface!.durationMs;
    // I may have paused before anybody could tell me where it ends.
    if (_pausedAt case final at? when at > length) _pausedAt = length;
    _follow();
  }

  @override
  int _saidAt(PlayerReport event) {
    if (event is PlayerStalled || reads || _starved) {
      _starting = false;
      _nearSince = null;
      _waitedForData = true;
    }
    if (event.playing && (event is PlayerAligned || _starting)) {
      final at = event.atMs;
      final progress = (event.positionMs - _sentMs) * 1000 ~/ _speed;
      final delay = at - _playSentMs - progress;
      final behind = _placeAt(at) - event.positionMs;
      if (event is PlayerAligned && log != null) {
        final late = behind * 1000 ~/ _speed;
        log!(
          'play=$_revision start_ms=$delay late_ms=$late '
          'delivery_ms=${_now() - at}',
        );
      }
      // PLAYING can precede the first advance of the sound clock. The
      // held picture alone cannot tell us that it started too early.
      // After the longest lead even that picture must have advanced.
      final late =
          event is PlayerAligned && behind > mediaAdvance(_nearMs, speed);
      if (_starting &&
          (event.positionMs != _sentMs || delay >= _mostLeadMs || late)) {
        if (progress >= 0) _delayMs = delay.clamp(0, _mostLeadMs);
        _starting = false;
      }
    }
    return event.atMs;
  }

  @override
  void _came(FilmPhase next) {
    if (next == FilmPhase.standing && _plays) {
      if (_start != null) return;
      // Its place is far enough ahead only if it is fed when they come there.
      if (_starved && !_isFed) return _enter(next);
      _starved = false;
      final now = _now();
      if (_tooMuch != null) return _playFrom(now, () => _sentMs);
      final took = now - _movedMs;
      if (!_waitedForData) {
        _leadMs = min(max(_nearMs, 2 * took), _mostLeadMs);
      }
      log?.call('seek=$_revision took_ms=$took early_ms=${_startMs - now}');
      // Near the end we may have taken the present place instead.
      final ask = max(max(_sinceMs, _movedMs), _startMs - _delayMs);
      if (now > ask + _nearMs) {
        if (_waitedForData) return _prepare();
        if (_correct()) return;
      }
      return _playFrom(ask, () => _sentMs);
    }
    // It never played for the person if it has to move on at once.
    if (next == FilmPhase.playing && _start == null && _tooMuch == null) {
      if (_isNear(_heardMs)) {
        _nearSince ??= _heardMs;
        if (_heardMs - _nearSince! >= 60000) _corrections = 0;
      } else {
        _nearSince = null;
        if (!_starting && _correct()) return;
      }
    }
    _enter(next);
  }

  @override
  void _ended(PlayerReport event) {
    _start?.cancel();
    _start = null;
    // The player says the full length even if the film was cut short.
    // Only go back to the others if my last report puts me near the end.
    if (_sentPlaying &&
        _plays &&
        _phase == FilmPhase.playing &&
        _playerAt(event.atMs) + mediaAdvance(_nearMs, _speed) >= _lengthMs! &&
        _placeAt(_now() + _nearMs) < _lengthMs! &&
        _correct()) {
      return;
    }
    super._ended(event);
  }

  /// The speed belongs to all, so it stays.
  @override
  void _slow() {
    _tooMuch = _speed;
    notifyListeners();
  }

  @override
  void _cancelStart() {
    _start?.cancel();
    _start = null;
  }

  /// The person stopped the download. They stay with the others. That the
  /// player hears so too says nothing new.
  void stopped() {
    _newest = null;
    _fail(PlayerFailure.stopped);
  }

  /// What the others see beside my name.
  FilmSignDto? get sign => switch (_phase) {
    FilmPhase.cannotPlay => FilmSignDto.cannotPlay,
    FilmPhase.noFile || FilmPhase.opening => FilmSignDto.loads,
    _ when starved => FilmSignDto.loads,
    FilmPhase.moving when _waits => FilmSignDto.loads,
    _ when catchingUp => FilmSignDto.loads,
    _ when pausedForMe => FilmSignDto.paused,
    _ => null,
  };

  /// While my player says nothing the time of the others still goes on. They
  /// can also reach the end before it does.
  Timer? _clock;

  @override
  void notifyListeners() {
    _clock?.cancel();
    _clock = null;
    final lags = runs && _isOpen && _plays && _phase != FilmPhase.playing;
    final now = _now();
    // After a press the film goes on for nobody until it begins there.
    // A new step can have started before the one we were waiting for.
    final since = _sinceMs > now ? _sinceMs : min(_lagsSince ?? now, now);
    _lagsSince = lags ? since : null;
    if (runs && _phase != FilmPhase.closed) {
      final quiet = _phase != FilmPhase.playing;
      final wait = pausedForMe
          ? _aheadChangesIn(now)
          : catchingUp
          ? 1000
          : min(1000, _saysLagIn);
      final left = _lengthMs == null
          ? null
          : _sinceMs +
                ((_lengthMs! - _step.positionMs) * 1000 / speed).ceil() -
                now;
      _clock = Timer(
        Duration(milliseconds: min(left ?? 1000, quiet ? wait : left!)),
        notifyListeners,
      );
    }
    super.notifyListeners();
  }

  @override
  void close() {
    _saidEnds?.cancel();
    super.close();
  }
}
