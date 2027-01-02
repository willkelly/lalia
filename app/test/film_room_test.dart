// The film of a room on one device, against 2.1, 2.2, 2.4 and 2.5 of
// doc/design/watch-together.md: any history of the people, the clock and the
// player. Two real devices are in screens_history_test.dart.
import 'dart:async';
import 'dart:ffi' as ffi;
import 'dart:io' show Directory, Platform;
import 'dart:math';

import 'package:flutter/gestures.dart'
    show PointerDeviceKind, kDoubleTapTimeout;
import 'package:flutter/material.dart' hide Row;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show TestCase, booleans, integers, sampled;
import 'package:lalia/core/core.dart' show FilmStore;
import 'package:lalia/core/frb/api.dart'
    show FeatureDto, closeSession, createProfile;
import 'package:lalia/core/frb/api/voice.dart' show filmClockUs;
import 'package:lalia/core/frb_core.dart' show ensureFrbInitialized;
import 'package:lalia/core/player_device.dart';
import 'package:lalia/core/protocol.dart' show generalChannel;
import 'package:lalia/core/voice.dart';
import 'package:lalia/ui/film.dart';
import 'package:lalia/ui/film_view.dart' show filmProblem, filmRest;
import 'package:lalia/ui/store.dart';

import 'scale_test.dart' show checkFit;
import 'support/app.dart';
import 'support/film_player.dart';
import 'support/fonts.dart';
import 'support/hegel.dart';
import 'support/voice.dart';

final _film = (generalChannel.id, 'e1', 0);
const _names = ['Ada', 'Bo'];

/// A press as the design defines it.
typedef _Step = ({
  int count,
  String by,
  bool playing,
  int positionMs,
  int atMs,
  int speed,
});

/// The core of a device in a room, with the rules of the core: the higher
/// count wins, and nobody can press while a later step waits.
class _Core extends StagedVoice implements FilmStore {
  _Core(this.wrong);
  final Wrong wrong;
  final films = <Completer<Film>>[];
  final closedFilms = <Completer<Film>>[];

  @override
  Future<Film> film(String chat, String item, int part, Future<void> closed) {
    wrong.unless((chat, item, part), _film);
    final answer = Completer<Film>();
    films.add(answer);
    unawaited(closed.then((_) => closedFilms.add(answer)));
    return answer.future;
  }

  late void Function() onJoin;
  int joins = 0;
  bool isIn = false;
  FilmWaitsDto? waits;
  _Step step = first;
  (FilmSignDto?, int)? sign;
  var there = <String>[];

  static const first = (
    count: 0,
    by: 'me',
    playing: false,
    positionMs: 0,
    atMs: 0,
    speed: 1000,
  );

  void tell() {
    final mine = MyVoiceDto(
      join: BigInt.from(joins),
      chatIdHex: '',
      film: MyFilmDto(
        id: FilmIdDto(
          feature: FeatureDto.chat,
          item: _film.$2,
          part_: _film.$3,
        ),
        step: FilmStepDto(
          count: BigInt.from(step.count),
          byHex: step.by,
          byName: step.by,
          join: BigInt.one,
          mine: step.by == 'me',
          playing: step.playing,
          positionMs: step.positionMs,
          atUs: step.atMs * 1000,
          speedMilli: step.speed,
        ),
        withinUs: 0,
        waits: waits,
      ),
      mic: VoiceMicDto.off,
      outgoing: VoiceOutgoingDto.quiet,
      muted: true,
      sound: VoiceSoundDto.running,
    );
    told.add((
      mine: isIn ? mine : null,
      place: null,
      film: isIn ? _film : null,
      places: const {},
      films: {
        if (there.isNotEmpty)
          _film: [
            for (final name in there)
              VoicePersonDto(
                deviceHex: name,
                memberIdHex: name,
                name: name,
                mic: false,
                muted: true,
                relayed: false,
                volume: 100,
                place: 0,
                ownPlace: false,
                loaded: 0,
              ),
          ],
      },
      filmNames: {_film: 'Trip.mp4'},
      notice: null,
      way: VoiceWayDto.speak,
      muted: true,
      hasWorker: true,
    ));
  }

  /// What I pressed for all since the test looked last.
  final presses = <PressFilm>[];

  @override
  void doVoice(VoiceDeed deed) {
    switch (deed) {
      case PressFilm():
        wrong.unless(deed.join.toInt(), joins);
        wrong.unless(waits, isNull, reason: 'pressed while a step waits');
        presses.add(deed);
        step = (
          count: max(step.count, deed.playing ? 1 : 0) + 1,
          by: 'me',
          playing: deed.playing,
          positionMs: deed.positionMs,
          atMs: deed.atUs ~/ 1000,
          speed: deed.speed,
        );
        tell();
      case SignFilm(:final join, sign: final now, :final loaded):
        wrong.unless(join.toInt(), joins);
        sign = (now, loaded);
      case LeaveVoice():
        isIn = false;
        tell();
      case JoinFilm(:final film):
        wrong.unless(film, _film);
        onJoin();
      default:
        wrong.unless(deed, isNull);
    }
  }
}

/// What must have happened in a run.
const _rows = {
  'joined where it plays',
  'joined, and it waits',
  'moved again after a drift',
  'followed the others',
  'the end for all',
  'another pressed just before my finger',
  'somebody came and pressed nothing',
  'one notice for two presses',
  'told how far they are',
  'back to the others',
  'back while a later step waits',
  'broke just before it started',
  'started on time',
  'went on alone',
  'the button in the pane of my own film',
  'took my place along',
  'my place stayed out of theirs',
  'stopped its download',
  'could not play',
  'went on out of sight',
  'stood until enough was here',
  'waited for the last part',
  'loaded at the pause of the room',
  'ran dry while playing with the room',
  'the film was cut short',
  'ran dry in the last half second',
  'the player ended ahead of the others',
};

typedef _Pressed = ({bool playing, int positionMs, int speed});

class _History {
  _History(
    this.tc,
    this.tester,
    this.store,
    this.core,
    this.runner,
    this.reached,
  );
  final TestCase tc;
  final WidgetTester tester;
  final Store store;
  final _Core core;
  final FilmRunner runner;
  final Set<String> reached;

  int? pausedAt;
  bool alone = false;

  /// Its pane is not on the screen, and the small bar is.
  bool hidden = false;

  /// Somebody else turned play into pause or back then.
  int? turned;

  /// Before the presses that the last notice sums up, and when it came.
  (_Step, int)? noticed;
  Completer<void>? inChat;
  bool small = false;
  int films = 0, taken = 0;
  int get lengthMs => runner.lengthMs;
  String? problem;
  bool knowsLength = false;

  /// What the core says of the loading, for each film.
  final _loads = <int, StreamController<FilmLoad>>{};

  /// The film whose player waits, and how much is ahead of it, in thousandths
  /// of the film. It is too little at every speed.
  (int, int)? dry;

  /// My player can wait for bytes even after the others reach the end.
  bool get waitsForData => deck != null && dry?.$1 == deck!.film.id;

  /// The others see the sign only while their film runs.
  bool get starved =>
      core.isIn && isOpen && waitsForData && pausedAt == null && runs;

  void _enough() {
    final deck = this.deck!;
    if (dry == null) return;
    dry = null;
    _loads[deck.film.id]!.add((waits: false, at: 0, to: 1000));
    // If the picture was already ahead, it still waits for the room.
    waitsTill = max(waitsTill, runner.now + 2 * moved);
  }

  FilmDeck? get deck => runner.decks.values.firstOrNull;
  bool get isOpen => deck?.opening.isCompleted ?? false;
  bool get asked => core.films.isNotEmpty && !core.films.last.isCompleted;

  int _cut(int ms) => max(0, knowsLength ? min(lengthMs, ms) : ms);
  int lineAt(int ms) {
    final s = core.step;
    return _cut(
      s.positionMs + (s.playing ? max(0, ms - s.atMs) * s.speed ~/ 1000 : 0),
    );
  }

  int get line => lineAt(runner.now);
  bool get atEnd => knowsLength && line == lengthMs;
  bool get runs => core.step.playing && !atEnd;
  bool get moves => core.waits == null && pausedAt == null;

  /// So long the last move ahead of the others took. The next one goes
  /// ahead by twice that, and waits for them there.
  int moved = 0;

  /// The last start delay the room could measure. The held picture can
  /// arrive before the clock starts, and a stall can hide the start entirely.
  int startDelay = 0;
  int? pendingDelay;

  // Count misses from the clock and reports, independently of the moves
  // the app chooses to make. A single step can have several bad starts.
  (_Step, bool)? _following;
  bool _plays = false;
  int _misses = 0;
  bool _slow = false;
  bool get _warned => _slow || _misses == 4;
  int? _nearSince;
  (int, int)? _lastPlaying;
  PlayerTarget? _waited;

  void _follow() {
    final following = (core.step, pausedAt != null);
    if (following == _following) return;
    _following = following;
    // A jump can go straight to the end. A move to a running line, on
    // the other hand, can still be late if the line ends during the move.
    _plays = pausedAt == null && runs;
    _misses = 0;
    _slow = false;
    _nearSince = null;
    pendingDelay = null;
  }

  void _checkWarning() {
    expect(
      store.film!.tooMuch,
      _warned ? core.step.speed : null,
      reason: '$_misses misses, player slow: $_slow at ${runner.now}',
    );
  }

  void _say(
    FilmDeck deck,
    PlayerReport Function(
      int,
      int, {
      required int positionMs,
      required int atMs,
      int rateMilli,
      bool playing,
    })
    what,
  ) {
    if (!core.isIn) return runner.say(deck, what);
    _follow();
    final target = deck.target!, now = runner.now, position = deck.positionMs;
    final speed = core.step.speed;
    final half = speed ~/ 2;
    final standsAtEnd = !target.playing && position == lengthMs;
    var miss = false;
    if (what == PlayerSlow.new) {
      _slow = true;
    } else if (what == PlayerStalled.new) {
      pendingDelay = _nearSince = null;
    } else if (standsAtEnd) {
      _plays = false;
    } else if (what == PlayerEnded.new && _plays) {
      // Use the last playing report. Even a truncated film says its full
      // length when it ends.
      if (_lastPlaying case (final at, final place)?) {
        final left = lengthMs - place - (now - at) * speed ~/ 1000;
        miss = left <= half && lineAt(now + 500) < lengthMs;
      }
    } else if (deck.moves) {
      expect(_plays, isTrue, reason: 'playing without a running step');
      _lastPlaying = (now, position);
      final behind = line - position;
      // A held picture ahead of the line is not yet an early start.
      if (pendingDelay != null &&
          (position != target.positionMs || behind > half)) {
        final played = (position - target.positionMs) * 1000 ~/ speed;
        if (played >= 0) {
          startDelay = (now - deck.askedAt - played).clamp(0, 30000);
        }
        pendingDelay = null;
      }
      if (behind.abs() <= half) {
        _nearSince ??= now;
        if (!_warned && now - _nearSince! >= 60000) _misses = 0;
      } else {
        _nearSince = null;
        miss = pendingDelay == null;
      }
    } else if (what == PlayerAligned.new && _plays) {
      _nearSince = null;
      if (target != _waited && !waitsForData) {
        // The seek has to finish in time to ask for Play. Near the end
        // there may be no room for a lead at all.
        final lead = min(30000, max(500, 2 * moved) + startDelay);
        final due = lineAt(deck.askedAt + lead) == lengthMs
            ? deck.askedAt
            : deck.askedAt + lead - startDelay;
        miss = now > max(core.step.atMs, due) + 500;
        waitsTill = now + 2 * moved;
        moved = now - deck.askedAt;
      }
    }
    if (miss && !_warned) {
      _nearSince = null;
      _misses++;
    }
    if (what == PlayerEnded.new && (!miss || _warned)) _plays = false;
    runner.say(deck, what);
    _checkWarning();
    if (standsAtEnd) {
      expect(deck.target, target, reason: 'stand at the end');
      expect(store.film!.phase, FilmPhase.end);
    } else if (_warned) {
      expect(deck.target, target, reason: 'no timing move after the warning');
    } else if (miss) {
      expect(deck.target, isNot(target), reason: 'correct miss $_misses');
      expect(deck.target!.playing, isFalse);
    }
  }

  /// Until then it can wait for them after the last move, which went ahead by
  /// the time of the one before.
  int waitsTill = 0;

  /// So long my picture has stood while the film goes on for the others.
  int lag = 0;
  bool get lags =>
      core.isIn &&
      isOpen &&
      problem == null &&
      pausedAt == null &&
      runs &&
      !deck!.ended &&
      runner.now >= core.step.atMs &&
      // Waiting for data it stands too, and may have to move on after that.
      (!deck!.moves || deck!.stalled);

  /// The clock and the player go on together.
  Future<void> pass(int ms) async {
    // Take a new step or opening before advancing the clock even 1 ms.
    if (core.isIn && isOpen) _follow();
    for (var left = ms; left > 0; left -= 50) {
      final now = min(50, left);
      lag = lags ? lag + now : 0;
      runner.now += now;
      if (deck case final deck? when deck.moves && !deck.stalled) {
        deck.runs(now);
      }
      await tester.pump(Duration(milliseconds: now));
    }
  }

  void join({bool empty = false}) {
    final own = alone ? store.film : null;
    final mine = own == null || own.phase == FilmPhase.end ? 0 : own.positionMs;
    alone = hidden = false;
    pausedAt = turned = problem = null;
    noticed = null;
    knowsLength = false;
    core
      ..joins += 1
      ..isIn = true
      ..waits = null
      ..there = [
        for (final name in _names)
          if (!empty && tc.draw(booleans())) name,
      ]
      ..step = _Core.first;
    if (core.there.isNotEmpty) {
      final they = tc.draw(sampled(['wait', 'pressed', 'only came']));
      if (they == 'wait') {
        core.waits = FilmWaitsDto.clock;
        reached.add('joined, and it waits');
      } else if (they == 'pressed') {
        _others();
        // I see the button for the first time, so nobody turned it.
        turned = null;
        if (core.step.playing) reached.add('joined where it plays');
      }
    }
    core
      ..presses.clear()
      ..tell();
    _came = (mine: mine, alone: core.there.isEmpty);
  }

  /// Where I was as I came, and whether nobody was there.
  ({int mine, bool alone})? _came;

  /// From the pane of my own film.
  Future<void> _together() async {
    final button = byId('film-together');
    if (button.evaluate().isEmpty) {
      await tester.tap(byHint('Speed, volume and more'));
      await tester.pumpAndSettle();
      // The row in the chat can say it too.
      await tester.tap(
        find.descendant(
          of: find.byType(PopupMenuItem<void>),
          matching: find.text(_label),
        ),
      );
      await tester.pumpAndSettle();
    } else {
      await tester.tap(button);
    }
    expect(core.isIn, isTrue);
    reached.add('the button in the pane of my own film');
  }

  String get _label => core.there.isEmpty ? 'Watch together' : 'Join';

  /// Somebody else presses something.
  void _others({bool lastPart = false, bool pause = false}) {
    final s = core.step, ran = runs;
    // The way takes a while, or the step is old.
    final late = lastPart ? 0 : tc.draw(sampled([-20000, -400, 0, 200, 300]));
    final at = runner.now + late;
    final places = sampled(['here', 'anywhere', 'the end']);
    core
      ..waits = null
      ..step = (
        count: max(s.count, s.playing ? 1 : 0) + 1,
        by: tc.draw(sampled(core.there)),
        playing: lastPart || !pause && tc.draw(booleans()),
        positionMs: switch (lastPart ? 'last' : tc.draw(places)) {
          'last' => lengthMs - tc.draw(integers(min: 50, max: 120)),
          'here' => lineAt(max(runner.now, at)),
          'anywhere' => tc.draw(integers(min: 0, max: lengthMs)),
          _ => lengthMs - 1000,
        },
        atMs: at,
        speed: tc.draw(booleans()) ? s.speed : tc.draw(sampled(filmSpeeds)),
      );
    turned = ran == runs ? null : runner.now;
  }

  /// Somebody else presses, and I read what became different by it.
  Future<void> _pressed({bool lastPart = false, bool pause = false}) async {
    final before = core.step, said = _said;
    final loading = starved;
    final joining = core.waits != null && before.count == 0;
    _others(lastPart: lastPart, pause: pause);
    core.tell();
    await tester.pump();
    if (loading && !core.step.playing) {
      final target = deck!.target!;
      expect((target.playing, target.positionMs), (false, line));
      reached.add('loaded at the pause of the room');
    }
    // As I come, it can be an hour old.
    if (joining) return expect(_said, said);
    final after = core.step;
    var from = before;
    if (noticed case (
      final first,
      final at,
    ) when before.by == after.by && runner.now - at < 2000) {
      from = first;
      reached.add('one notice for two presses');
    }
    noticed = (from, runner.now);
    final speed = after.speed == from.speed ? null : rateLabel(after.speed);
    final words = after.playing != from.playing
        ? [after.playing ? 'started the film' : 'paused', ?speed].join(' · ')
        : speed == null
        ? 'jumped to ${time(after.positionMs)}'
        : 'set the speed to $speed';
    expect(_said, '${after.by} $words');
  }

  String? get _said => (store.film! as RoomFilm).said;

  /// Of two who pressed nothing the core takes the step of the higher device.
  Future<void> _comes() async {
    final by = tc.draw(sampled(_names)), said = _said, s = core.step;
    core
      ..there = [by]
      ..step = (
        count: 0,
        by: by,
        playing: s.playing,
        positionMs: s.positionMs,
        atMs: s.atMs,
        speed: s.speed,
      )
      ..tell();
    await tester.pump();
    expect(_said, said, reason: 'coming is no press');
    reached.add('somebody came and pressed nothing');
  }

  /// What must come of a gesture that moves only me.
  void _onlyMe() {
    if (pausedAt != null) {
      pausedAt = null;
      reached.add('back to the others');
      if (core.waits != null) reached.add('back while a later step waits');
    } else if (core.waits == null && runs) {
      pausedAt = store.film!.positionMs;
    }
  }

  /// [go] presses [want] for all, or nothing if that is null.
  Future<void> _forAll(Future<void> Function() go, _Pressed? want) async {
    core.presses.clear();
    final now = runner.now;
    await go();
    if (want == null) return expect(core.presses, isEmpty);
    turned = null;
    final press = core.presses.single;
    expect((
      playing: press.playing,
      positionMs: press.positionMs,
      speed: press.speed,
    ), want);
    expect(press.atUs, (now + (press.playing ? 300 : 0)) * 1000);
  }

  _Pressed? _turn() {
    final speed = core.step.speed;
    if (core.waits != null) return null;
    if (turned case final at? when runner.now - at < 500) {
      reached.add('another pressed just before my finger');
      return null;
    }
    return runs
        ? (playing: false, positionMs: line, speed: speed)
        : (playing: true, positionMs: atEnd ? 0 : line, speed: speed);
  }

  _Pressed? _jump(int by) => moves
      ? (
          playing: core.step.playing,
          positionMs: _cut(line + by),
          speed: core.step.speed,
        )
      : null;

  /// On the picture, which takes the keyboard by Tab.
  Future<void> _key(
    LogicalKeyboardKey key, {
    bool shift = false,
    String? character,
    int held = 0,
  }) async {
    pictureKeys(tester).requestFocus();
    await tester.pump();
    if (shift) await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
    await tester.sendKeyDownEvent(key, character: character);
    for (var n = 0; n < held; n++) {
      await tester.sendKeyRepeatEvent(key, character: character);
    }
    await tester.sendKeyUpEvent(key);
    if (shift) await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
    await tester.pump();
  }

  /// The player reaches its target, if it has one to go to.
  void _arrive() {
    final deck = this.deck, target = deck?.target;
    if (deck == null || target == null || deck.there) return;
    _follow();
    pendingDelay = target.playing ? runner.now - deck.askedAt : null;
    deck
      ..there = true
      ..positionMs = target.positionMs;
    _say(deck, PlayerAligned.new);
    // The alignment itself may have caused a new seek.
    if (deck.target == target) _say(deck, PlayerPosition.new);
  }

  void _report() {
    final deck = this.deck;
    if (deck == null || !deck.moves || deck.stalled) return;
    if (deck.positionMs >= lengthMs) {
      deck.ended = true;
      _say(deck, PlayerEnded.new);
    } else {
      _say(deck, PlayerPosition.new);
    }
  }

  Film _given() => (
    session: 1,
    id: ++films,
    size: 1000,
    drop: () => taken++,
    gone: (inChat = Completer()).future,
    loads: (_loads[films] = StreamController()).stream,
  );

  /// Leaves the room with a film of my own, not at its start.
  Future<void> goAlone() => _steps([
    'the core gives the film',
    'opened',
    'the globe button',
    'all goes well',
    'the person button',
    'continue on my own',
  ]);

  /// Takes my place back to the room unless somebody gets there first.
  Future<void> rare() async {
    await goAlone();
    await _steps(['nobody is there', 'watch it together']);
  }

  Future<void> lastPart() => _steps([
    'somebody comes',
    'the core gives the film',
    'opened',
    'the film runs dry',
    'in place',
    'play the last part',
    'in place',
    'pause while loading',
  ]);

  // A wait stops presses for everyone. It must still be possible to
  // give up my own pause and follow the others again.
  Future<void> backWhileWaiting() => _steps([
    'somebody comes',
    'the core gives the film',
    'opened',
    'play the last part',
    'the person button',
    'a later step waits',
    'the person button',
  ]);

  Future<void> runDry() => _steps([
    'the core gives the film',
    'opened',
    'the globe button',
    'all goes well',
    'the film runs dry',
    'in place',
    'enough is here',
    'all goes well',
  ]);

  /// Two drifts, then a late start and a quick one in the same step.
  Future<void> fourthMiss() async {
    core
      ..waits = null
      ..step = (
        count: core.step.count + 1,
        by: 'Bo',
        playing: true,
        positionMs: 10000,
        atMs: runner.now,
        speed: 500,
      )
      ..tell();
    await tester.pump();
    await _steps(['the core gives the film', 'opened', 'in place']);
    final player = deck!;
    for (final drift in [9000, -9000]) {
      await pass(500);
      _arrive();
      expect(player.moves, isTrue);
      player.positionMs += drift;
      _report();
      _arrive();
    }
    expect(_misses, 2);
    // The room goes on while the player has yet to answer Play. A stall
    // or a wait for bytes would show a different message.
    await pass(1501);
    expect(runner.now - player.askedAt, 1001);
    await check('waiting for Play');
    expect(reached, contains('my picture stood, and it was said'));
    await _allGoesWell();
    await check('playing again');
    expect(_misses, 4);
    expect(player.positionMs - line, 500);
    final playing = player.target;
    await pass(500);
    _report();
    expect(player.target, playing);
    expect(player.moves, isTrue);
    expect(player.positionMs - line, 500);

    // A new step at my current position needs no seek of its own. The
    // first drift after that step must get a correction again.
    core
      ..step = (
        count: core.step.count + 1,
        by: 'Bo',
        playing: true,
        positionMs: player.positionMs,
        atMs: runner.now,
        speed: 500,
      )
      ..tell();
    await tester.pump();
    _follow();
    _checkWarning();
    expect(_misses, 0);
    expect(player.target, playing);
    player.positionMs += 9000;
    _report();
    expect(_misses, 1);
    expect(player.target, isNot(playing));
  }

  Future<void> endsEarly() async {
    await _steps(['the core gives the film', 'opened']);
    final deck = this.deck!;

    // The others reach the end before my picture arrives. By then it
    // needs more data. The wait is no miss, even without a sign.
    turned = null;
    core
      ..waits = null
      ..step = (
        count: max(2, core.step.count + 1),
        by: 'me',
        playing: true,
        positionMs: lengthMs - 1000,
        atMs: runner.now - 400,
        speed: 1000,
      )
      ..tell();
    await tester.pump();
    final held = deck.target!;
    expect((held.positionMs, held.playing), (lengthMs - 100, false));
    await pass(1500);
    expect(atEnd, isTrue);
    await _steps(['the film runs dry', 'in place']);
    expect((waitsForData, starved), (true, false));
    expect((deck.target, _misses), (held, 0));
    await step('enough is here');
    expect(deck.target!.positionMs, lengthMs);
    await step('in place');
    expect(store.film!.phase, FilmPhase.end);
    expect(store.film!.tooMuch, isNull);
    await step('all goes well');

    // Leave this much film after the half second it takes to start.
    Future<void> play(int left, int speed) async {
      tc.note('$left ms left at $speed');
      turned = null;
      core
        ..waits = null
        ..step = (
          count: max(2, core.step.count + 1),
          by: 'me',
          playing: true,
          positionMs: lengthMs - left - speed ~/ 2,
          atMs: runner.now,
          speed: speed,
        )
        ..tell();
      await tester.pump();
      _arrive();
      await pass(500);
      _arrive();
      await tester.pump();
      expect(deck.moves, isTrue);
      expect(deck.target!.rateMilli, speed);
      expect((deck.positionMs, line), (lengthMs - left, lengthMs - left));
      expect(core.sign, (null, 0));
      await check('playing at $speed');
    }

    // The runner says the stated duration even when the data ends here.
    for (final speed in [1000, 1750]) {
      await play(40000, speed);
      final target = deck.target, sign = core.sign;
      deck.positionMs = lengthMs;
      _report();
      await tester.pump();
      expect(deck.ended, isTrue, reason: 'no new move at $speed');
      expect(core.sign, sign);
      await check('the film was cut short at $speed');
      await step('a while goes by');
      expect((deck.target, deck.ended, core.sign), (target, true, sign));
      expect(core.presses, isEmpty);
    }
    reached.add('the film was cut short');

    // At 1.75x these 700 ms of film take only 400 ms on the clock.
    await play(700, 1750);
    final target = deck.target;
    deck.positionMs = lengthMs;
    _report();
    await step('the film runs dry');
    expect(starved, isTrue);
    expect((deck.target, deck.ended), (target, true));
    await pass(400);
    await check('the others reached the end');
    expect(atEnd, isTrue);
    expect((deck.target, deck.ended), (target, true));
    reached.add('ran dry in the last half second');
    await step('enough is here');

    // Once warned, it stays where it ended.
    await play(11450, 1750);
    _say(deck, PlayerSlow.new);
    deck.positionMs += 9000;
    _report();
    await pass(1000);
    expect(deck.positionMs, lengthMs - 700);
    final warned = deck.target;
    deck.positionMs = lengthMs;
    _report();
    expect(deck.target, warned);

    // The player is 400 ms ahead, and its last word was a second ago.
    // It is within 400 ms of the end, with 800 ms left in the room.
    await play(3150, 1750);
    deck.positionMs += 700;
    _report();
    await pass(1000);
    expect(deck.positionMs, lengthMs - 700);
    final before = deck.target;
    deck.positionMs = lengthMs;
    _report();
    expect(deck.target, isNot(before), reason: 'back to the others');
    await step('the film runs dry');
    expect(starved, isTrue);
    reached.add('the player ended ahead of the others');
  }

  Future<void> _steps(List<String> names) async {
    for (final name in names) {
      await step(name);
    }
  }

  /// One that is drawn, or [only] this one if it can be done now.
  Future<void> step([String? only]) async {
    final inRoom = core.isIn, deck = this.deck;
    final steps = <String, FutureOr<void> Function()>{
      if (!inRoom) 'join': () => store.watchPosted(_film),
      'time goes by': () => pass(tc.draw(integers(min: 1, max: 3000))),
      // Those are mostly short.
      'a while goes by': () => pass(1500),
      if (asked)
        'the core gives the film': () => core.films.last.complete(_given()),
      if (deck != null && !isOpen) 'opened': _opened,
      if (deck?.target != null && !deck!.there) 'in place': _arrive,
      if (deck != null && deck.moves && !deck.stalled) ...{
        'the player says where it is': _report,
        'the player drifts': () {
          final before = deck.target;
          deck.positionMs = _cut(
            deck.positionMs + tc.draw(sampled([-9000, 9000])),
          );
          // Say where it drifted before saying it ended. Otherwise a jump
          // over the end looks exactly like a film that was cut short.
          if (inRoom && runs && deck.positionMs == lengthMs) {
            _say(deck, PlayerPosition.new);
          }
          _report();
          if (inRoom && before != deck.target) {
            reached.add('moved again after a drift');
          }
        },
        'data is missing': () {
          deck.stalled = true;
          _say(deck, PlayerStalled.new);
        },
        'the computer is too slow': () {
          core.presses.clear();
          _say(deck, PlayerSlow.new);
          expect(core.presses, isEmpty, reason: 'the speed belongs to all');
        },
      },
      if (inRoom && deck != null) ...{
        if (dry?.$1 != deck.film.id)
          'the film runs dry': () {
            core.presses.clear();
            if (deck.moves && runs && core.waits == null) {
              reached.add('ran dry while playing with the room');
            }
            final ahead = lengthMs == filmMs && tc.draw(booleans()) ? 20 : 0;
            dry = (deck.film.id, ahead);
            _loads[deck.film.id]!.add((waits: true, at: 500, to: 500 + ahead));
          }
        else
          'enough is here': () {
            core.presses.clear();
            if (starved) reached.add('stood until enough was here');
            _enough();
          },
      },
      if (deck != null && deck.moves && deck.stalled)
        'data comes': () {
          deck.stalled = false;
          _say(deck, PlayerResumed.new);
        },
      if (inRoom) ...{
        if (core.there.isEmpty && core.step.count == 0)
          'somebody comes': _comes,
        if (core.there.isNotEmpty) ...{
          'another presses': _pressed,
          if (only == 'play the last part')
            'play the last part': () => _pressed(lastPart: true),
          if (only == 'pause while loading')
            'pause while loading': () => _pressed(pause: true),
          'a later step waits': () => core
            ..waits = tc.draw(sampled(FilmWaitsDto.values))
            ..tell(),
        },
        if (pausedAt != null || core.waits == null && runs)
          'the person button': () async {
            core.presses.clear();
            await tester.tap(await _show(byId('film-mine')));
            _onlyMe();
            expect(core.presses, isEmpty);
          },
        'the globe button': () => _forAll(
          () async =>
              tester.tap(await _show(byId('film-all')), warnIfMissed: false),
          _turn(),
        ),
        if (!hidden && tester.getSize(byId('film-picture')).height > 40)
          'a click on the picture': () async {
            core.presses.clear();
            final mouse = await tester.createGesture(
              kind: PointerDeviceKind.mouse,
            );
            await mouse.down(tester.getCenter(byId('film-picture')));
            await mouse.up();
            // Else it rests on a button that comes there, whose hint hides words.
            await mouse.removePointer();
            // Until then it could become a double click, and the film goes on.
            await pass(kDoubleTapTimeout.inMilliseconds);
            _onlyMe();
            expect(core.presses, isEmpty);
          },
        if (!hidden) ...{
          'Space': () async {
            final stands = moves && !runs;
            core.presses.clear();
            await _key(LogicalKeyboardKey.space, held: 1);
            _onlyMe();
            expect(core.presses, isEmpty);
            if (stands) {
              expect(find.textContaining('Shift+Space plays'), findsOneWidget);
            }
          },
          'Shift+Space': () => _forAll(
            () => _key(LogicalKeyboardKey.space, shift: true, held: 1),
            _turn(),
          ),
          'a key that jumps': () async {
            final (key, by) = tc.draw(
              sampled([
                (LogicalKeyboardKey.arrowLeft, -5000),
                (LogicalKeyboardKey.arrowRight, 5000),
                (LogicalKeyboardKey.keyJ, -10000),
                (LogicalKeyboardKey.keyL, 10000),
              ]),
            );
            final shift = tc.draw(booleans());
            await _forAll(
              () => _key(key, shift: shift, held: 2),
              shift ? _jump(by) : null,
            );
            if (!shift) {
              expect(find.textContaining('moves it for everyone'), findsOne);
            }
          },
          'a key that does nothing here': () async {
            final (key, character) = tc.draw(
              sampled([
                (LogicalKeyboardKey.home, null),
                (LogicalKeyboardKey.end, null),
                (LogicalKeyboardKey.comma, '<'),
                (LogicalKeyboardKey.period, '>'),
              ]),
            );
            await _forAll(() => _key(key, character: character), null);
          },
        },
        if (isOpen && !hidden) ...{
          'touch the slider': () async {
            final at = tc.draw(sampled([0.0, 0.3, 0.8]));
            final box = tester.getRect(
              find.descendant(
                of: byId('film-position'),
                matching: find.byType(Slider),
              ),
            );
            core.presses.clear();
            final may = moves;
            await tester.tapAt(
              Offset(box.left + 13 + (box.width - 26) * at, box.center.dy),
            );
            if (!may) return expect(core.presses, isEmpty);
            final asked = core.presses.single.positionMs;
            expect(asked, closeTo(lengthMs * at, lengthMs / 20));
            turned = null;
          },
          'the menu of speeds': () async {
            final may = moves, speed = tc.draw(sampled(filmSpeeds));
            // The volume in it is always mine.
            final opens =
                may || byHint('Speed, volume and sound').evaluate().isNotEmpty;
            await tester.tap(byId('film-speed'), warnIfMissed: false);
            await tester.pump();
            await pass(400);
            expect(
              find.byType(PopupMenuItem<void>),
              opens ? findsWidgets : findsNothing,
            );
            if (!opens) return;
            checkChosen(core.step.speed);
            if (!may) {
              await _forAll(
                () => tester.tap(
                  find.text(rateLabel(speed)).last,
                  warnIfMissed: false,
                ),
                null,
              );
              await tester.sendKeyEvent(LogicalKeyboardKey.escape);
              return pass(400);
            }
            final s = core.step;
            await _forAll(
              () => tester.tap(find.text(rateLabel(speed)).last),
              speed == s.speed
                  ? null
                  : (
                      playing: s.playing,
                      positionMs: lineAt(runner.now + (s.playing ? 300 : 0)),
                      speed: speed,
                    ),
            );
            await tester.pump();
            await pass(400);
          },
        },
        // Its left edge has no button.
        if (byId('film-people').evaluate().isNotEmpty)
          'a click on the people': () async {
            final active = store.state.activeItem;
            final line = tester.getRect(byId('film-people'));
            await tester.tapAt(line.centerLeft + const Offset(2, 0));
            await tester.pump();
            expect(store.state.activeItem, active, reason: 'the pane in use');
          },
        'leave': () async {
          await tester.tap(await _show(byId('voice:leave')));
          expect(core.isIn, isFalse);
        },
        if (!hidden)
          'hide it': () async {
            await hideFilm(tester, store.film!.name);
            hidden = true;
          }
        else
          'show it again': () async {
            await tester.tap(await _show(byId('film-show')));
            hidden = false;
          },
        'a deed on the panes': () async {
          final name = tc.draw(sampled([...layoutDeeds.keys]));
          tc.note(name);
          core.presses.clear();
          store.dispatch(layoutDeeds[name]!);
          await tester.pump();
          await _slides();
          expect(core.presses, isEmpty);
          hidden = filmHidden(tester, name);
          if (hidden) reached.add('went on out of sight');
        },
        if (pausedAt case final at? when !hidden)
          'continue on my own': () async {
            final speed = core.step.speed;
            await tester.tap(await _show(find.text('Continue on my own')));
            expect(core.isIn, isFalse);
            final film = store.film!;
            expect(film, isNot(isA<RoomFilm>()));
            expect((film.positionMs, film.speed), (at, speed));
            alone = true;
            reached.add('went on alone');
            if (only == null && !tc.draw(booleans())) return;
            // Its button leads back to the room.
            core.films.last.complete(_given());
            await tester.pump();
            _opened();
          },
        if (asked && problem == null)
          'stop the download': () {
            (store.film! as RoomFilm).stopped();
            problem = PlayerFailure.stopped;
            reached.add('stopped its download');
          },
        if (deck != null)
          'it breaks': () {
            runner.breaks(deck, 'playback');
            problem = 'playback';
            reached.add('could not play');
          },
        if (deck?.target?.playing == false && !deck!.there && runs)
          'it breaks just before it starts': () async {
            _arrive();
            runner.breaks(deck, 'playback');
            problem = 'playback';
            await tester.pump();
            if (!hidden && tc.draw(booleans())) await _tryAgain();
            await pass(600);
            reached.add('broke just before it started');
          },
        if (problem != null && !hidden) 'try again': _tryAgain,
        if (isOpen)
          'the message is deleted': () async {
            inChat!.complete();
            // The core hears of it by itself, a little sooner or later.
            if (tc.draw(booleans())) await tester.pump();
            core
              ..isIn = false
              ..tell();
          },
        if (isOpen) 'all goes well': _allGoesWell,
      },
      if (alone) ...{
        if (store.film?.surface != null) 'watch it together': _together,
        'people come and go': () => core
          ..there = [
            for (final name in _names)
              if (tc.draw(booleans())) name,
          ]
          ..tell(),
        'nobody is there': () => core
          ..there = []
          ..tell(),
        'close it': () {
          store.closeFilm();
          alone = false;
        },
      },
    };
    final often = {
      'join',
      'somebody comes',
      'the core gives the film',
      'opened',
      'in place',
      'continue on my own',
      'watch it together',
      'another presses',
      'all goes well',
      'it breaks just before it starts',
      if (starved) 'enough is here' else if (runs) 'the film runs dry',
      if (pausedAt != null)
        core.waits == null ? 'a later step waits' : 'the person button',
    };
    if (only != null && !steps.containsKey(only)) return;
    final String name =
        only ??
        tc.draw(
          sampled([
            for (final name in steps.keys)
              for (var n = often.contains(name) ? 6 : 2; n > 0; n--) name,
          ]),
        );
    tc.note(name);
    final before = _panes;
    await steps[name]!();
    await tester.pump();
    await pass(1);
    // A press would change the room itself and could hide the starvation.
    if (name == 'the film runs dry' || name == 'enough is here') {
      expect(core.presses, isEmpty, reason: name);
    }
    if (_panes != before) await _slides();
    await check(name);
  }

  void _opened() {
    _following = null;
    _lastPlaying = null;
    moved = 0;
    startDelay = 0;
    pendingDelay = null;
    knowsLength = true;
    if (pausedAt case final at?) pausedAt = min(lengthMs, at);
    deck!.opening.complete(
      PlayerSurface(
        texture: 7,
        durationMs: lengthMs,
        width: 640,
        height: 360,
        audio: 'available',
        tracks: const [SoundTrack(1), SoundTrack(2)],
        sound: 1,
      ),
    );
  }

  /// The strip of panes comes to rest.
  Future<void> _slides() => pass(400);

  /// What the strip of panes shows.
  String get _panes =>
      [for (final item in store.state.visibleItems) item.chat].join(' ');

  Future<void> _tryAgain() async {
    for (final film in core.films) {
      if (!film.isCompleted) film.complete(_given());
    }
    await tester.tap(await _show(find.text('Try again')));
    problem = null;
  }

  /// A player whose moves succeed is where the room is, or where I paused.
  Future<void> _allGoesWell() async {
    _follow();
    _checkWarning();
    final before = deck!;
    _enough();
    await tester.pump();
    if (before.stalled) {
      before.stalled = false;
      _say(before, PlayerResumed.new);
    }
    _arrive();
    final until = max(waitsTill, runner.now + 2 * moved) + 5000;
    for (var n = 0; runner.now < until; n++) {
      _arrive();
      await pass(250);
      if (n.isOdd) _report();
    }
    _arrive();
    await tester.pump();
    final now = deck!, s = core.step;
    _checkWarning();
    if (pausedAt case final at?) {
      expect((now.positionMs, now.moves), (at, false), reason: 'my pause');
    } else if (!s.playing) {
      expect((now.positionMs, now.moves), (line, false), reason: 'it stands');
    } else if (_warned) {
      // After the warning the player can also reach the end at its own time.
      expect(now.moves || now.ended, isTrue, reason: 'plays on until its end');
      if (now.moves) expect(core.sign, (null, 0));
    } else if (lineAt(runner.now - 1000) == lengthMs) {
      expect((now.positionMs, now.moves), (lengthMs, false), reason: 'the end');
      reached.add('the end for all');
    } else if (s.atMs < runner.now - 1000 && line < lengthMs - 1000) {
      expect(now.moves, isTrue, reason: 'it plays with the others');
      expect(now.positionMs, closeTo(line, s.speed * .55));
      reached.add('followed the others');
      if (!tc.draw(booleans())) return;
      final before = now.target;
      now.positionMs += line > lengthMs ~/ 2 ? -9000 : 9000;
      _report();
      if (_warned) {
        expect(now.target, before, reason: 'no more moves after the warning');
        expect(now.moves, isTrue);
        expect(core.sign, (null, 0));
        return;
      }
      expect(now.target, isNot(before), reason: 'it goes back to the others');
      reached.add('moved again after a drift');
      // Repeat the last measurable start, even though we now move in
      // 10 ms steps instead of on the 250 ms grid above.
      while (!now.moves && !atEnd) {
        if (now.target!.playing) await pass(startDelay);
        _arrive();
        await pass(10);
      }
      if (atEnd) return;
      expect(now.positionMs, closeTo(line, s.speed * .1));
      reached.add('started on time');
    }
  }

  /// Scrolls to it, but only where not everything has room.
  Future<Finder> _show(Finder what) async {
    if (small) {
      await tester.ensureVisible(what);
      await tester.pump();
    }
    return what;
  }

  Future<void> check(String after) async {
    expect(runner.wrong.all, isEmpty, reason: after);
    final film = store.film;
    expect(runner.decks.length, lessThanOrEqualTo(1), reason: after);
    if (!core.isIn) {
      expect(film, alone ? isNotNull : isNull, reason: after);
      if (!alone) {
        expect(runner.decks, isEmpty, reason: after);
      } else if (film!.surface != null) {
        // In a narrow pane it is in the menu.
        final menu = byHint('Speed, volume and more').evaluate();
        expect(
          find.descendant(
            of: byId('film-together'),
            matching: find.text(_label),
          ),
          menu.isEmpty ? findsOneWidget : findsNothing,
          reason: after,
        );
        _ownKeeps.check(tester, 640 / 360, after);
        checkFit(tester, after);
      }
      return;
    }
    if (_came case (:final mine, alone: final nobody)?) {
      _came = null;
      if (nobody && mine > 0) {
        final s = core.step;
        expect((s.count, s.playing, s.positionMs), (1, false, mine));
        reached.add('took my place along');
      } else {
        expect(core.presses, isEmpty, reason: 'who comes moves nobody');
        if (mine > 0) reached.add('my place stayed out of theirs');
      }
    }
    film as RoomFilm;
    if (isOpen) {
      _follow();
      _checkWarning();
      if (waitsForData) {
        _nearSince = pendingDelay = null;
        _waited = deck!.target;
      }
    }
    if (!lags) lag = 0;
    // It is said after a second. Just then nothing is asked.
    final catching = lag > 1100 ? true : (lag < 900 ? false : null);
    final saysIt =
        !(deck?.stalled ?? false) &&
        !starved &&
        core.waits != FilmWaitsDto.clock;
    if (starved) {
      expect(deck!.moves, isFalse, reason: 'starved, after $after');
      expect(
        deck!.target!.positionMs,
        lessThan(lengthMs),
        reason: 'the room has film left to play',
      );
      final ahead = dry!.$2 * 60 * 1000 ~/ core.step.speed;
      expect(core.sign, (
        FilmSignDto.loads,
        min(95, ahead * 100 ~/ 5000 ~/ 5 * 5),
      ), reason: after);
      if (after == 'in place' && lengthMs - line <= 200) {
        reached.add('waited for the last part');
      }
    }
    expect(filmHidden(tester, after), hidden, reason: after);
    expect(film.join.toInt(), core.joins);
    expect(film.pausedForMe, pausedAt != null, reason: after);
    if (pausedAt case final at?) expect(film.positionMs, at, reason: after);
    expect(film.roomMs, line, reason: after);
    expect(film.speed, core.step.speed, reason: after);
    final mine = pausedAt != null
        ? 'Back to the others'
        : core.waits == null && runs
        ? 'Pause for me'
        : null;
    Future<void> seen(Finder what, bool expected, {bool inBar = false}) async {
      // In a small window a person may have to scroll to the words, but never
      // to the buttons below a picture.
      if (expected && !(inBar && film.surface != null)) await _show(what);
      expect(
        what.hitTestable(),
        expected ? findsOneWidget : findsNothing,
        reason: '$what after $after',
      );
    }

    for (final words in ['Back to the others', 'Pause for me']) {
      await seen(byHint(words), words == mine, inBar: true);
    }
    for (final words in ['Pause for everyone', 'Play for everyone']) {
      await seen(byHint(words), words.startsWith('Pause') == runs, inBar: true);
    }
    Future<void> caught(String words) async {
      if (catching == null) return;
      await seen(find.text(words), catching && saysIt);
      if (catching && saysIt) reached.add('my picture stood, and it was said');
    }

    if (hidden) {
      if (film.said == null && core.waits == null) await caught('Catching up');
      return checkFit(tester, after);
    }
    await seen(find.text('Continue on my own'), pausedAt != null);
    final ahead = (line - (pausedAt ?? line)) ~/ 1000;
    await seen(
      find.text(switch (ahead) {
        0 => 'Paused for you',
        > 0 => 'Paused for you. The others are ${time(ahead * 1000)} ahead',
        _ => 'Paused for you. The others are ${time(-ahead * 1000)} behind',
      }),
      pausedAt != null && core.waits == null,
    );
    if (pausedAt != null && ahead != 0) reached.add('told how far they are');
    await seen(
      find.text('Joining the film'),
      core.waits != null && core.step.count == 0,
    );
    // Else nothing says why the buttons are off.
    await seen(
      find.textContaining('Somebody changed the playback'),
      core.waits == FilmWaitsDto.clock && core.step.count > 0,
    );
    await caught('Catching up…');
    await seen(find.textContaining('s ahead'), starved);
    if (problem case final kind?) {
      await seen(find.text(filmProblem(kind)), true);
    }
    await seen(find.text('Try again'), problem != null);
    // Only a pane too low for it, where all buttons are in one line, does
    // without the line of people.
    final people = byId('film-people'), slider = byId('film-position');
    final low = people.evaluate().isEmpty;
    if (low) {
      expect(
        tester.getSize(pictureInPane).height,
        lessThan(tester.view.physicalSize.height / 2),
        reason: 'nobody to be seen after $after',
      );
    } else {
      expect(
        find.descendant(
          of: people,
          matching: find.text(
            core.there.isEmpty ? 'Waiting for others' : core.there.join(' · '),
          ),
        ),
        findsOneWidget,
        reason: after,
      );
    }
    if (film.surface != null) {
      final apart =
          tester.getCenter(slider).dy - tester.getCenter(byId('film-all')).dy;
      expect(apart.abs() < 1, low, reason: 'one line of buttons after $after');
    }
    final still = pausedAt != null ? FilmSignDto.paused : null;
    expect(
      core.sign?.$1,
      problem != null
          ? FilmSignDto.cannotPlay
          : !isOpen || deck!.stalled || starved || (catching ?? false)
          ? FilmSignDto.loads
          : catching == null
          ? isIn([still, FilmSignDto.loads])
          : still,
      reason: 'the sign after $after',
    );
    checkFit(tester, after);
    // Else a word that comes leads the hand to the wrong button. They move with
    // the pane, when the bar of voice below it grows.
    if (film.surface != null) {
      final button = tester.getCenter(byId('film-all'));
      final pane = tester.getRect(pictureInPane);
      expect(
        button,
        // Apart from the rounding of a sum.
        offsetMoreOrLessEquals(_places[pane] ??= button, epsilon: .01),
        reason: 'the buttons stay after $after',
      );
      _keeps.check(tester, 640 / 360, after);
    }
  }

  final _places = <Rect, Offset>{};
  final _keeps = PictureKeeps(), _ownKeeps = PictureKeeps();

  /// Every socket is let go, once.
  Future<void> end() async {
    for (final film in core.films) {
      if (!film.isCompleted) film.complete(_given());
    }
    await tester.pump(filmRest);
    expect(runner.decks, isEmpty);
    expect(taken, films, reason: 'sockets let go, once');
  }
}

/// I join the room of the film, in a window of [size] with a text of [scale].
Future<_History> _join(
  WidgetTester tester,
  TestCase tc,
  Set<String> reached, {
  required Object key,
  required int lengthMs,
  required Size size,
  required double scale,
  int emptyJoins = 0,
}) async {
  final runner = FilmRunner(lengthMs: lengthMs)..now = 100000;
  final core = _Core(runner.wrong)..clock = () => runner.now;
  tester.platformDispatcher.textScaleFactorTestValue = scale;
  final store = await pumpApp(
    tester,
    core: core,
    key: key,
    size: size,
    player: runner,
    clock: () => runner.now,
    disposeAtEnd: false,
  );
  core.out.add(network({generalChannel.id: 'General', 'random': 'Random'}));
  await tester.pump();
  final history = _History(tc, tester, store, core, runner, reached)
    ..small = size.height < 800 || scale > 1;
  core.onJoin = () => history.join(empty: core.joins < emptyJoins);
  core.tell();
  store.watchPosted(_film);
  await tester.pump();
  await history.check('the first join');
  return history;
}

MyFilmDto _running(int since, int position, int speed, {int count = 2}) =>
    MyFilmDto(
      id: FilmIdDto(feature: FeatureDto.chat, item: _film.$2, part_: _film.$3),
      step: FilmStepDto(
        count: BigInt.from(count),
        byHex: 'Bo',
        byName: 'Bo',
        join: BigInt.one,
        mine: false,
        playing: true,
        positionMs: position,
        atUs: since * 1000,
        speedMilli: speed,
      ),
      withinUs: 0,
    );

RoomFilm _watch(
  FilmRunner runner,
  MyFilmDto told, {
  void Function(String)? log,
  Stream<FilmLoad> loads = const Stream<FilmLoad>.empty(),
}) => RoomFilm(
  name: 'Trip.mp4',
  device: runner,
  open: (_) async => (
    session: 1,
    id: 1,
    size: 1000,
    gone: Completer<void>().future,
    drop: () {},
    loads: loads,
  ),
  now: () => runner.now,
  join: BigInt.one,
  film: told,
  log: log,
  tell: (_) => fail('the player moved everybody'),
);

/// A fed player. Its clock says when it measured a position, even if Dart
/// hears it later. Each start can cost time after the seek has settled.
class _TimedPlayer extends FilmRunner {
  _TimedPlayer(this.tester, {this.delay = 0, this.rate = 1000})
    : super(lengthMs: 7200000);

  final WidgetTester tester;
  late final _origin = tester.binding.clock.now();
  @override
  int get now => tester.binding.clock.now().difference(_origin).inMilliseconds;
  @override
  set now(int value) => fail('the clock belongs to the tester');

  int delay, rate, delivery = 0, move = 100;
  int? first;
  bool earlyReport = false;
  int seeks = 0, plays = 0;
  Timer? _answer, _reports;
  final loads = StreamController<FilmLoad>.broadcast(sync: true);
  final lines = <String>[];
  late final film = _watch(
    this,
    _running(now, 0, 1000),
    loads: loads.stream,
    log: lines.add,
  );

  Future<void> joinRoom() async {
    expect(film.surface, isNull);
    await tester.pump();
    decks.values.single.opening.complete(
      PlayerSurface(texture: 1, durationMs: lengthMs, width: 640, height: 360),
    );
    await tester.pump();
  }

  Future<void> pass(int ms) => tester.pump(Duration(milliseconds: ms));

  void hiccup({bool stall = false, int drift = 750}) {
    final deck = decks.values.single;
    final what = stall ? PlayerStalled.new : PlayerPosition.new;
    said.add(
      what(
        deck.id,
        deck.target!.revision,
        positionMs: film.roomMs + (stall ? 0 : drift),
        atMs: now,
        playing: true,
      ),
    );
  }

  @override
  Future<void> target(int player, PlayerTarget target) async {
    await super.target(player, target);
    _answer?.cancel();
    _reports?.cancel();
    final play = target.playing;
    if (play) {
      plays++;
    } else {
      seeks++;
    }
    final start = play ? (plays == 1 ? first : null) ?? delay : move;
    final from = now + start;
    final transit = play ? delivery : 0;
    void report(bool aligned) {
      final at = now - transit;
      final progress = max(0, at - from) * target.rateMilli * rate ~/ 1000000;
      final say = aligned ? PlayerAligned.new : PlayerPosition.new;
      said.add(
        say(
          player,
          target.revision,
          positionMs: target.positionMs + progress,
          atMs: at,
          rateMilli: target.rateMilli,
          playing: play,
        ),
      );
    }

    final wait = play && earlyReport ? 0 : start;
    _answer = Timer(Duration(milliseconds: wait + transit), () {
      if (play) {
        _reports = Timer.periodic(
          const Duration(milliseconds: 100),
          (_) => report(false),
        );
      }
      report(true);
    });
  }

  @override
  Future<void> close(int player) {
    _answer?.cancel();
    _reports?.cancel();
    return super.close(player);
  }

  void check({required bool slow}) {
    expect(wrong.all, isEmpty);
    expect(film.phase, FilmPhase.playing);
    expect(film.catchingUp, isFalse);
    expect(film.sign, isNull);
    expect(film.tooMuch, slow ? film.speed : null);
    if (!slow) {
      // The rule judges a report, this the clock between two of them. At a
      // broken speed the room can gain 1 ms there: each drops its fraction.
      final limit = film.speed ~/ 2, lost = film.speed % 1000 == 0 ? 0 : 1;
      expect(
        film.positionMs - film.roomMs,
        inInclusiveRange(-limit - lost, limit),
      );
    }
  }
}

void main() {
  testWidgets('a new step can bring the start of the lag forward', (
    tester,
  ) async {
    for (final replaced in [false, true]) {
      final runner = _TimedPlayer(tester)..move = 5000;
      final film = runner.film;
      try {
        await runner.joinRoom();
        film.told(_running(runner.now + 300, 10000, 1000, count: 3));
        await runner.pass(50);
        if (replaced) {
          // The others are already playing. My picture still stands.
          film.told(_running(runner.now - 2000, 20000, 1000, count: 4));
        } else {
          await runner.pass(250);
        }
        FilmSignDto? sign;
        film.addListener(() => sign = film.sign);
        await runner.pass(999);
        expect(film.catchingUp, isFalse);
        expect(film.sign, isNull);
        await runner.pass(1);
        expect(film.catchingUp, isTrue);
        expect(sign, FilmSignDto.loads);
        expect(runner.wrong.all, isEmpty);
      } finally {
        film.dispose();
      }
    }
  });

  testWidgets('late starts need at most two corrections', (tester) async {
    for (final (first, delay, corrections) in [
      (0, 0, 0),
      (500, 500, 0),
      (600, 600, 1),
      (1000, 1000, 1),
      (2000, 2000, 1),
      (2000, 0, 2),
    ]) {
      for (final early in [false, true]) {
        final runner = _TimedPlayer(tester, delay: delay)
          ..first = first
          ..earlyReport = early;
        try {
          await runner.joinRoom();
          await runner.pass(15000);
          expect(runner.seeks, 1 + corrections, reason: '$first $delay $early');
          runner.check(slow: false);
        } finally {
          runner.film.dispose();
        }
      }
    }
  });

  testWidgets('one correction uses the new start delay in either direction', (
    tester,
  ) async {
    for (final (first, next) in [(150, 0), (0, 150)]) {
      final runner = _TimedPlayer(tester, delay: next)..first = first;
      try {
        await runner.joinRoom();
        await runner.pass(2000);
        final film = runner.film;
        film.told(_running(runner.now, 60000, 1000, count: 3));
        await runner.pass(2000);
        runner.check(slow: false);
        expect(film.positionMs - film.roomMs, closeTo(first - next, 25));
        expect(runner.seeks, 2);
        runner.hiccup();
        await runner.pass(2000);
        runner.check(slow: false);
        expect(film.positionMs, closeTo(film.roomMs, 25));
        expect(runner.seeks, 3);
      } finally {
        runner.film.dispose();
      }
    }
  });

  testWidgets('late starts settle after a step', (tester) async {
    await checkProperty(testCases: 100, (tc) async {
      final slow = tc.draw(booleans());
      final runner =
          _TimedPlayer(
              tester,
              delay: tc.draw(integers(min: 0, max: 2000)),
              rate: slow ? tc.draw(integers(min: 600, max: 900)) : 1000,
            )
            ..move = tc.draw(integers(min: 1, max: 500))
            ..delivery = tc.draw(integers(min: 0, max: 1000))
            ..earlyReport = tc.draw(booleans());
      if (tc.draw(booleans())) runner.first = 2000;
      try {
        await runner.joinRoom();
        await runner.pass(tc.draw(integers(min: 0, max: 15000)));
        expect(runner.seeks, lessThanOrEqualTo(4));
        final before = runner.seeks;
        final speed = tc.draw(sampled([500, 1000, 2000]));
        final step = _running(runner.now, 60000, speed, count: 3);
        runner.film.told(step);
        await runner.pass(50000);
        runner.check(slow: slow);
        expect(runner.seeks - before, lessThanOrEqualTo(4));
        final settled = runner.seeks;
        runner.film.told(step);
        await runner.pass(10000);
        expect(runner.seeks, settled);
        runner.check(slow: slow);
      } finally {
        runner.film.dispose();
      }
    });
  });

  testWidgets('a good minute renews the three corrections', (tester) async {
    for (final rate in [800, 995]) {
      final runner = _TimedPlayer(tester, rate: rate);
      try {
        await runner.joinRoom();
        await runner.pass(rate == 800 ? 30000 : 405000);
        runner.check(slow: rate == 800);
        expect(runner.seeks, rate == 800 ? 4 : 5);
        if (rate == 800) {
          runner.rate = 1000;
          await runner.pass(61000);
          runner.check(slow: true);
          expect(runner.seeks, 4);
          runner.film.pause();
          await runner.pass(200);
          expect(runner.film.sign, FilmSignDto.paused);
          runner.film.play();
          await runner.pass(3000);
          runner.check(slow: false);
        }
      } finally {
        runner.film.dispose();
      }
    }
  });

  testWidgets('misses close together and far apart', (tester) async {
    await checkProperty(testCases: 24, (tc) async {
      final gap = tc.draw(sampled([2000, 30000, 61000, 70000]));
      final stall = tc.draw(booleans());
      final runner = _TimedPlayer(tester);
      try {
        await runner.joinRoom();
        for (var i = 0; i < 4; i++) {
          await runner.pass(gap ~/ 2);
          if (stall) runner.hiccup(stall: true);
          await runner.pass(gap ~/ 2);
          runner.hiccup();
        }
        final slow = stall || gap < 60000;
        await runner.pass(2000);
        expect(runner.seeks, slow ? 4 : 5);
        runner.check(slow: slow);
      } finally {
        runner.film.dispose();
      }
    });
  });

  testWidgets('three corrections, then play on at 1.75x', (tester) async {
    final runner = _TimedPlayer(tester);
    try {
      await runner.joinRoom();
      runner.film.told(_running(runner.now, 20000, 1750, count: 3));
      await runner.pass(5000);
      final initial = runner.seeks;
      final deck = runner.decks.values.single;
      for (final drift in [9000, -9000, -9000]) {
        final before = runner.seeks;
        final playing = deck.target;
        runner.hiccup(drift: drift);
        expect(deck.target, isNot(playing));
        expect(deck.target!.playing, isFalse);
        await runner.pass(5000);
        expect(runner.seeks, before + 1);
        runner.check(slow: false);
      }
      final target = deck.target;
      runner.hiccup(drift: -9000);
      expect(deck.target, target);
      await tester.pump();
      expect(runner.seeks, initial + 3);
      runner.check(slow: true);
      final here = runner.film.positionMs;
      runner.loads.add((waits: true, at: 500, to: 500));
      await runner.pass(2000);
      expect(runner.film.sign, FilmSignDto.loads);
      expect(deck.target!.playing, isFalse);
      expect(deck.target!.positionMs, here);
      // Reusing the paused picture needs the exact target, even if the
      // measured position differs by a millisecond.
      runner.say(deck, PlayerPosition.new, positionMs: here + 1);
      final held = deck.target, plays = runner.plays;
      runner.loads.add((waits: false, at: 500, to: 600));
      // A second read waits before the queued Play goes out.
      runner.loads.add((waits: true, at: 600, to: 600));
      await runner.pass(2000);
      expect(deck.target, held);
      expect(runner.plays, plays);
      expect(runner.film.sign, FilmSignDto.loads);
      runner.loads.add((waits: false, at: 0, to: 1000));
      await runner.pass(2000);
      expect(deck.target!.playing, isTrue);
      expect(deck.target!.positionMs, here);
      expect(runner.lines.last, contains(' start_ms=0 '));
      expect(runner.seeks, initial + 4);
      runner.check(slow: true);
    } finally {
      runner.film.dispose();
    }
  });

  testWidgets('after the warning each read waits at my own position', (
    tester,
  ) async {
    final runner = _TimedPlayer(tester, rate: 800);
    try {
      await runner.joinRoom();
      await runner.pass(30000);
      runner.check(slow: true);
      final deck = runner.decks.values.single;
      final here = runner.film.positionMs;
      runner.delay = 800;
      runner.loads.add((waits: true, at: 500, to: 500));
      await runner.pass(2000);
      runner.loads.add((waits: false, at: 500, to: 600));
      await runner.pass(100);
      expect(deck.target!.playing, isTrue);
      // Play has gone out but has not answered yet.
      runner.loads.add((waits: true, at: 600, to: 600));
      await runner.pass(2000);
      expect(deck.target!.playing, isFalse);
      expect(deck.target!.positionMs, here);
      expect(runner.film.sign, FilmSignDto.loads);
      runner.loads.add((waits: false, at: 600, to: 700));
      await runner.pass(3000);
      runner.check(slow: true);
      final at = runner.film.positionMs;
      runner.say(deck, PlayerStalled.new, positionMs: at);
      runner.loads.add((waits: true, at: 700, to: 700));
      await runner.pass(2000);
      expect(deck.target!.playing, isFalse);
      expect(deck.target!.positionMs, at);
      expect(runner.film.sign, FilmSignDto.loads);
      runner.loads.add((waits: false, at: 700, to: 1000));
      await runner.pass(2000);
      expect(deck.target!.positionMs, at);
      runner.check(slow: true);
    } finally {
      runner.film.dispose();
    }
  });

  testWidgets('late starts cannot wait forever for progress', (tester) async {
    final runner = _TimedPlayer(tester, rate: 0)..earlyReport = true;
    try {
      await runner.joinRoom();
      await runner.pass(130000);
      runner.check(slow: true);
      expect(runner.seeks, 4);
    } finally {
      runner.film.dispose();
    }
  });

  testWidgets('a data wait breaks a good minute without adding lead', (
    tester,
  ) async {
    final runner = _TimedPlayer(tester);
    try {
      await runner.joinRoom();
      for (var n = 0; n < 3; n++) {
        await runner.pass(2000);
        runner.hiccup();
      }
      await runner.pass(35000);
      runner.loads.add((waits: true, at: 500, to: 500));
      await runner.pass(10000);
      expect(runner.film.sign, FilmSignDto.loads);
      runner.loads.add((waits: false, at: 0, to: 1000));
      await runner.pass(2000);
      runner.check(slow: false);
      await runner.pass(30000);
      final before = runner.seeks;
      runner.hiccup();
      expect(runner.seeks, before);
      runner.check(slow: true);
    } finally {
      runner.film.dispose();
    }
  });

  testWidgets('every way back after the warning', (tester) async {
    for (final action in ['step', 'speed', 'reopen']) {
      final runner = _TimedPlayer(tester, rate: 800);
      try {
        await runner.joinRoom();
        await runner.pass(30000);
        runner.check(slow: true);
        runner.rate = 1000;
        final film = runner.film;
        if (action == 'reopen') {
          runner.breaks(runner.decks.values.single, 'playback');
          expect(film.sign, FilmSignDto.cannotPlay);
          film.tryAgain();
          await runner.joinRoom();
        } else {
          final speed = action == 'speed' ? 2000 : 1000;
          film.told(_running(runner.now, 5000, speed, count: 3));
        }
        await runner.pass(3000);
        runner.check(slow: false);
      } finally {
        runner.film.dispose();
      }
    }
  });

  // Unlike the histories, the core and the player start with independent
  // clocks. The desktop media builds supply their own copy of GLib.
  const clocks = 'the player and room agree on when Play began';
  final glib = Platform.environment['LALIA_PLAYER_GLIB'];
  if (glib == null) {
    test(clocks, () {}, skip: 'needs the player GLib library');
  } else {
    testWidgets(clocks, (tester) async {
      final lib = ffi.DynamicLibrary.open(glib);
      final player = lib.lookupFunction<ffi.Int64 Function(), int Function()>(
        'g_get_monotonic_time',
      );
      final times = await tester.runAsync(() async {
        await ensureFrbInitialized();
        final dir = Directory.systemTemp.createTempSync('film-clock');
        try {
          final session = await createProfile(
            dataDir: dir.path,
            memberName: 'one',
            localOnly: true,
          );
          try {
            final before = player();
            final room = filmClockUs(sessionId: session.sessionId);
            return (before, room, player());
          } finally {
            await closeSession(sessionId: session.sessionId);
          }
        } finally {
          dir.deleteSync(recursive: true);
        }
      });
      final (before, room, after) = times!;
      // Allow for preemption anywhere between the three calls.
      final at = room.clamp(before, after);
      final runner = FilmRunner()..now = room ~/ 1000;
      final film = _watch(runner, _running(runner.now, 0, 1000));
      await tester.pump();
      final deck = runner.decks.values.single;
      deck.opening.complete(
        const PlayerSurface(
          texture: 1,
          durationMs: filmMs,
          width: 640,
          height: 360,
        ),
      );
      await tester.pump();
      final move = deck.target!;
      deck.positionMs = move.positionMs;
      runner.say(deck, PlayerAligned.new);
      runner.now += move.positionMs;
      await tester.pump(Duration(milliseconds: move.positionMs));
      expect(deck.target!.playing, isTrue);
      runner.said.add(
        PlayerAligned(
          deck.id,
          deck.target!.revision,
          positionMs: move.positionMs,
          atMs: at ~/ 1000 + move.positionMs,
          playing: true,
        ),
      );
      final phase = film.phase;
      film.dispose();
      expect(phase, FilmPhase.playing, reason: 'clock gap ${room - at} us');
      expect(room, inInclusiveRange(before - 2000, after + 2000));
      expect(runner.wrong.all, isEmpty);
    });
  }

  testWidgets('the log separates start and delivery delays', (tester) async {
    final lines = <String>[];
    final runner = FilmRunner()..now = 50000;
    final film = _watch(runner, _running(runner.now, 0, 2000), log: lines.add);
    await tester.pump();
    final deck = runner.decks.values.single;
    deck.opening.complete(
      const PlayerSurface(
        texture: 1,
        durationMs: filmMs,
        width: 640,
        height: 360,
      ),
    );
    await tester.pump();
    runner.now += 80;
    deck.positionMs = deck.target!.positionMs;
    runner.say(deck, PlayerAligned.new);
    runner.now += 420;
    await tester.pump(const Duration(milliseconds: 420));
    final at = runner.now + 300;
    runner.now = at + 800;
    runner.said.add(
      PlayerAligned(
        deck.id,
        deck.target!.revision,
        positionMs: deck.positionMs + 200,
        atMs: at,
        rateMilli: 2000,
        playing: true,
      ),
    );
    expect(film.phase, FilmPhase.playing);
    film.dispose();
    expect(lines, [
      'seek=1 took_ms=80 early_ms=420',
      'play=2 start_ms=200 late_ms=200 delivery_ms=800',
    ]);
    expect(runner.wrong.all, isEmpty);
  });

  testWidgets('only a requested room takes the keys', (tester) async {
    await tester.runAsync(loadFontsForPictures);
    final runner = FilmRunner();
    final core = _Core(runner.wrong);
    final store = await pumpApp(tester, core: core, player: runner);
    final chat = generalChannel.id;
    core.out.add(network({chat: 'General'}));
    core.tell();
    await tester.pumpAndSettle();
    final field = composer(chat);
    await tester.enterText(field, 'draft');
    void joined() {
      core
        ..joins += 1
        ..isIn = true
        ..tell();
    }

    core.onJoin = joined;
    store.watchPosted(_film);
    await tester.pumpAndSettle();
    expect(pictureKeys(tester).hasPrimaryFocus, isTrue);
    await tester.tap(field);
    await tester.pumpAndSettle();
    core.there.add('Bo');
    core.tell();
    await tester.pumpAndSettle();
    expect(typingGoesTo(tester, chat), isTrue);
    expect(store.state.conv(chat).draft, 'draft');

    store.closeFilm();
    await tester.pumpAndSettle();
    expect(core.closedFilms, [core.films.single]);
    core.onJoin = () {};
    store.watchPosted(_film);
    await tester.enterText(field, 'draft edited before the answer');
    joined();
    await tester.pumpAndSettle();
    expect(store.film, isA<RoomFilm>());
    expect(core.closedFilms, [core.films.first]);
    expect(typingGoesTo(tester, chat), isTrue);
    expect(store.state.conv(chat).draft, 'draft edited before the answer');

    // A room I did not request must not displace the only visible pane.
    store.closeFilm();
    tester.view.physicalSize = const Size(420, 800);
    await tester.pumpAndSettle();
    joined();
    await tester.pumpAndSettle();
    expect(store.state.filmHidden, isTrue);
    expect(typingGoesTo(tester, chat), isTrue);
    expect(runner.wrong.all, isEmpty);
  }, variant: filmPlatforms);

  // Hold the second player open across somebody else's step. GoodPlayer
  // in the screens history reaches every target immediately.
  testWidgets(
    'changing sound follows the room without pressing for all',
    (tester) async {
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      await tester.runAsync(loadFontsForPictures);
      var run = 0;
      await checkProperty(testCases: 16, (tc) async {
        final h = await _join(
          tester,
          tc,
          {},
          key: 'sound ${run++}',
          lengthMs: filmMs,
          size: const Size(1280, 800),
          scale: 1,
        );
        final runner = h.runner, core = h.core;
        final film = h.store.film! as RoomFilm;
        Future<FilmDeck> open(int number) async {
          core.films.last.complete(h._given());
          await tester.pump();
          final deck = runner.decks.values.last;
          deck.opening.complete(
            PlayerSurface(
              texture: deck.id,
              durationMs: filmMs,
              width: 640,
              height: 360,
              sound: number,
              tracks: const [SoundTrack(1), SoundTrack(2)],
            ),
          );
          await tester.pump();
          return deck;
        }

        void arrive(FilmDeck deck) {
          deck
            ..there = true
            ..positionMs = deck.target!.positionMs;
          runner.say(deck, PlayerAligned.new);
        }

        try {
          core
            ..waits = null
            ..step = (
              count: core.step.count + 1,
              by: 'Ada',
              playing: true,
              positionMs: 1000,
              atMs: runner.now,
              speed: 1000,
            )
            ..tell();
          await tester.pump();
          final old = await open(1);
          arrive(old);
          await h.pass(500);
          arrive(old);
          expect(old.moves, isTrue);
          final mine = tc.draw(booleans());
          if (mine) film.pause();
          final at = film.positionMs;
          core.presses.clear();
          film.chooseSound(2);
          await h.pass(1100);
          expect(core.sign?.$1, mine ? FilmSignDto.paused : FilmSignDto.loads);
          final next = await open(2);
          expect(core.presses, isEmpty, reason: 'sound stays local');
          final speed = tc.draw(sampled([500, 1000, 2000]));
          final jump = tc.draw(integers(min: 10000, max: 30000));
          final runs = tc.draw(booleans());
          core
            ..step = (
              count: core.step.count + 1,
              by: 'Bo',
              playing: runs,
              positionMs: jump,
              atMs: runner.now,
              speed: speed,
            )
            ..tell();
          await tester.pump();
          final expected = mine
              ? at
              : runs
              ? jump + speed ~/ 2
              : jump;
          expect(
            next.target!.positionMs,
            expected,
            reason: 'local pause or newest room target',
          );
          final rollback = tc.draw(booleans());
          if (rollback) {
            // Even the first alignment hasn't handed over the picture if
            // the room starts later. Throw away that pending start, too.
            if (!mine && runs) arrive(next);
            runner.breaks(next, 'sound');
            expect(old.target!.positionMs, expected, reason: 'resume in step');
            expect(film.soundProblem, isNotNull);
          }
          final kept = rollback ? old : next;
          arrive(kept);
          if (!mine && runs) {
            await h.pass(500);
            arrive(kept);
          }
          expect(
            (film.surface!.sound, film.positionMs, kept.moves),
            (rollback ? 1 : 2, expected, !mine && runs),
          );
          expect(core.presses, isEmpty, reason: 'sound stays local');
          expect(runner.decks.keys, [kept.id]);
          expect(runner.wrong.all, isEmpty);
        } finally {
          await tester.pumpWidget(const SizedBox());
          h.store.dispose();
          await h.end();
        }
      });
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'a fourth miss while starting again at half speed warns and plays on',
    (tester) async {
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      await tester.runAsync(loadFontsForPictures);
      await checkProperty(testCases: 1, (tc) async {
        final history = await _join(
          tester,
          tc,
          {},
          key: 'fourth miss',
          lengthMs: 60000,
          size: const Size(1280, 800),
          scale: 1,
        );
        try {
          await history.fourthMiss();
        } finally {
          await tester.pumpWidget(const SizedBox());
          history.store.dispose();
          await history.end();
        }
      });
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'the film of a room follows the others',
    (tester) async {
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      await tester.runAsync(loadFontsForPictures);
      final reached = <String>{};
      var run = 0;
      await checkProperty(testCases: 200, (tc) async {
        // The time of a long one grows wider while it plays.
        final lengthMs = tc.draw(sampled([60000, 60000, 40000000]));
        final (drawn, scale) = tc.draw(sampled(filmWindows));
        // A tile can have any width, and at some of them the buttons just fit.
        final size = drawn.width > 800
            ? drawn
            : Size(
                tc.draw(integers(min: 400, max: 700)).toDouble(),
                drawn.height,
              );
        final start = tc.draw(integers(min: 0, max: 9));
        final history = await _join(
          tester,
          tc,
          reached,
          key: 'room ${run++}',
          lengthMs: lengthMs,
          size: size,
          scale: scale,
          // For rare and runDry the globe button must start the film.
          // On 0 I come back to an empty room. On 5 somebody may beat me.
          emptyJoins: switch (start) {
            0 => 2,
            2 || 5 => 1,
            _ => 0,
          },
        );
        try {
          if (start == 0 || start == 5) await history.rare();
          if (start == 1) await history.lastPart();
          if (start == 2) await history.runDry();
          if (start == 3) await history.backWhileWaiting();
          if (start == 4) await history.endsEarly();
          for (var n = tc.draw(integers(min: 1, max: 40)); n > 0; n--) {
            await history.step();
          }
        } finally {
          await letGoOfKeys(tester);
        }
        await tester.pumpWidget(const SizedBox());
        history.store.dispose();
        await history.end();
      });
      expect(_rows.difference(reached), isEmpty, reason: 'rows not reached');
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets('the end of the film is told when it is there', (tester) async {
    await checkProperty(testCases: 100, (tc) async {
      final runner = FilmRunner()..now = 100000;
      final speed = tc.draw(sampled(filmSpeeds));
      final left = tc.draw(integers(min: 1, max: 20));
      final late = tc.draw(integers(min: -10, max: 10));
      final since = runner.now + late;
      final told = _running(since, runner.lengthMs - left, speed);
      final film = _watch(runner, told);
      late bool shown;
      film.addListener(() => shown = film.runs);
      await tester.pump();
      // The length is known from here on, at any part of a millisecond of film.
      final opens = tc.draw(integers(min: 0, max: 90));
      final again = tc.draw(integers(min: 0, max: 90));
      for (var ms = 0; ms < 100; ms++) {
        if (ms == opens) {
          runner.decks.values.single.opening.complete(
            PlayerSurface(
              texture: 7,
              durationMs: runner.lengthMs,
              width: 640,
              height: 360,
              audio: 'available',
            ),
          );
          await tester.pump();
        }
        if (ms == again) film.told(told);
        if (ms >= opens) {
          final on = max(0, runner.now - since) * speed ~/ 1000;
          expect(shown, on < left, reason: '$ms ms, at speed $speed');
        }
        runner.now += 1;
        await tester.pump(const Duration(milliseconds: 1));
      }
      expect(shown, isFalse);
      film.dispose();
      expect(runner.wrong.all, isEmpty);
    });
  });

  testWidgets(
    'the buttons of my own film fit at every width',
    (tester) async {
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      await tester.runAsync(loadFontsForPictures);
      var run = 0;
      final lines = <bool>{};
      await checkProperty(testCases: 6, (tc) async {
        final history = await _join(
          tester,
          tc,
          {},
          key: 'widths ${run++}',
          lengthMs: tc.draw(sampled([60000, 40000000])),
          size: const Size(1280, 800),
          scale: tc.draw(sampled([1.0, 1.0, 1.3])),
        );
        await history.goAlone();
        final core = history.core;
        final first = tc.draw(integers(min: 0, max: 2));
        for (var width = 700 + first; width < 2300; width += 3) {
          tester.view.physicalSize = Size(width.toDouble(), 1400);
          await tester.pump();
          final sizes = <Size>{};
          for (final there in [<String>[], _names]) {
            core
              ..there = [...there]
              ..tell();
            await tester.pump();
            final why = '${there.length} people, $width wide';
            expect(tester.takeException(), isNull, reason: why);
            if (byId('film-together').evaluate().isEmpty) continue;
            sizes.add(tester.getSize(byId('film-picture')));
            lines.add(
              (tester.getCenter(byId('film-play')).dy -
                          tester.getCenter(byId('film-speed')).dy)
                      .abs() <
                  1,
            );
          }
          expect(sizes.length, lessThan(2), reason: 'the picture at $width');
        }
        await tester.pumpWidget(const SizedBox());
        history.store.dispose();
        await history.end();
      });
      expect(lines, {true, false}, reason: 'on one line and on two');
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );
}
