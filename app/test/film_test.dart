// A film that I watch alone, against table 2.2 of
// doc/design/watch-together.md: any history of the person, the file and the
// player.
import 'dart:async';
import 'dart:math';

import 'package:flutter/foundation.dart' show defaultTargetPlatform;
import 'package:flutter/gestures.dart'
    show PointerDeviceKind, PointerScrollEvent, kDoubleTapTimeout;
import 'package:flutter/material.dart' hide Row;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show TestCase, booleans, integers, sampled;
import 'package:lalia/core/core.dart' show FilmStore;
import 'package:lalia/core/player_device.dart';
import 'package:lalia/core/protocol.dart'
    show FileUse, FileUseState, NamedFile, Row, Snapshot, generalChannel;
import 'package:lalia/ui/film.dart';
import 'package:lalia/ui/film_view.dart';
import 'package:lalia/ui/hint.dart' show HintsAbove;
import 'package:lalia/ui/store.dart';

import '../tool/film_check.dart' show waitForDeletion;
import 'scale_test.dart' show checkFit;
import 'support/app.dart';
import 'support/film_player.dart';
import 'support/fonts.dart';
import 'support/hegel.dart';
import 'support/voice.dart';

final _goesOn = {
  LogicalKeyboardKey.arrowLeft,
  LogicalKeyboardKey.arrowRight,
  LogicalKeyboardKey.arrowUp,
  LogicalKeyboardKey.arrowDown,
};

/// The columns of the table.
enum _Event {
  fileCame,
  inPlace,
  wish,
  dataMissing,

  /// Its player reads what is not loaded yet, and then there is enough of it.
  starved,
  fed,
  tooSlow,
  error,
  gone,
  close,
}

/// Every cell in which something can happen.
final _cells = <(FilmPhase, _Event)>{
  (FilmPhase.noFile, _Event.fileCame),
  (FilmPhase.opening, _Event.inPlace),
  (FilmPhase.moving, _Event.inPlace),
  (FilmPhase.playing, _Event.dataMissing),
  (FilmPhase.playing, _Event.starved),
  (FilmPhase.standing, _Event.fed),
  (FilmPhase.playing, _Event.tooSlow),
  for (final phase in FilmPhase.values)
    if (phase != FilmPhase.closed) ...{
      (phase, _Event.close),
      if (phase != FilmPhase.cannotPlay) (phase, _Event.error),
      if (phase != FilmPhase.noFile) (phase, _Event.gone),
      (phase, _Event.wish),
    },
};

/// What leads to a playing film comes often, and what ends it seldom.
const _weights = {
  'the core gives the film': 15,
  'opened': 15,
  'in place': 30,
  'it runs on': 6,
  'data is missing': 5,
  'a word about the loading': 10,
  'the computer is too slow': 15,
  'play another': 1,
  'close': 1,
  'it breaks': 1,
  'the computer sleeps': 1,
  'the core has no film': 1,
  'the message is deleted': 1,
};

class _History {
  _History(this.tc, this.tester, this.store, this.runner);
  final TestCase tc;
  final WidgetTester tester;
  final Store store;
  final FilmRunner runner;
  final reached = <(FilmPhase, _Event)>{};

  // What is true, kept beside the app.
  bool shown = false;
  Completer<void>? inChat;
  String? problem, format;
  bool plays = true;
  int place = 0;

  /// Where the film was at its last word. The bar is never older than that.
  int told = 0;
  MyFilm? _heard;
  bool full = false;

  /// Its pane is not on the screen, and the small bar is.
  bool hidden = false;

  /// The system said that the window is full, since the last F.
  bool confirmed = false;
  int speed = 1000;

  /// The speed that the computer could not keep up with, and the target
  /// that took it back.
  (int, PlayerTarget)? tooMuch;
  int level = 100;
  bool muted = false;
  int films = 0, taken = 0;
  Completer<Film>? source;
  FilmDeck? gone;

  /// What the core said last of the loading of this film.
  StreamController<FilmLoad>? loads;
  FilmLoad? load;

  /// The person wants it to play, and too little of it is here.
  bool starved = false;

  /// The player goes elsewhere now, and nobody has wished it.
  bool noWish = false;

  bool get _waits => load?.waits ?? false;

  /// Five seconds of the film, at its speed, or all to the end.
  bool get _fed =>
      load == null ||
      load!.to == 1000 ||
      (load!.to - load!.at) * filmMs / speed >= 5000;

  /// The app has heard something of the player or of the loading.
  void _heardIt() {
    if (!isOpen || !plays) return;
    final before = starved;
    starved = starved ? !_fed : _waits;
    if (before == starved) return;
    _mark(starved ? _Event.starved : _Event.fed);
    noWish = true;
  }

  void _letGoOfLoads() {
    load = loads = null;
    starved = false;
  }

  FilmDeck? get deck => runner.decks.values.firstOrNull;
  bool get isOpen => deck?.opening.isCompleted ?? false;

  FilmPhase get phase {
    if (!shown) return FilmPhase.closed;
    if (problem != null) return FilmPhase.cannotPlay;
    if (source != null) return FilmPhase.noFile;
    if (!isOpen) return FilmPhase.opening;
    final deck = this.deck!;
    if (!deck.there || deck.stalled) return FilmPhase.moving;
    if (deck.ended || !deck.moves && deck.positionMs == filmMs) {
      return FilmPhase.end;
    }
    return deck.moves ? FilmPhase.playing : FilmPhase.standing;
  }

  Future<Film> _source(Future<void> closed) {
    expectSync(source, isNull, reason: 'asked twice for one opening');
    return (source = Completer()).future;
  }

  Film _film() => (
    session: 1,
    id: ++films,
    size: 1000,
    drop: () => taken++, // checked below: it can come within a pump
    gone: (inChat = Completer()).future,
    loads: (loads = StreamController()).stream,
  );

  /// It is gone: closed by me, or by sleep.
  void _over() {
    _letGoOfLoads();
    shown = false;
    problem = null;
    full = false;
    // An answer may still come, and must be let go.
    late.addAll([?source]);
    source = null;
  }

  final late = <Completer<Film>>[];

  void _failed(String kind, [String? named]) {
    if (kind == PlayerFailure.asleep) return _over();
    _letGoOfLoads();
    problem = kind;
    format = named;
    source = null;
    full = false;
  }

  void _mark(_Event event) => reached.add((phase, event));

  Future<void> _settle() async {
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    // The app hands the keyboard on by a timer after a frame. Leaving the
    // whole screen takes a frame of its own first.
    await tester.pump(const Duration(milliseconds: 1));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 1));
  }

  Future<void> _wish(
    Future<void> Function() press,
    void Function() want,
  ) async {
    _mark(_Event.wish);
    await press();
    want();
  }

  void _toggle(FilmPhase before) {
    if (before == FilmPhase.end) place = 0;
    plays = !plays;
    starved = plays && _waits && isOpen;
  }

  /// To another place, where the film may be here.
  void _jump(int to) {
    place = to;
    starved = false;
  }

  void _start() {
    inChat = null;
    store.playFilm('Film ${films + late.length}', _source);
    shown = true;
    hidden = false;
    problem = null;
    plays = true;
    place = 0;
    speed = 1000;
    muted = false;
  }

  void _speedTo(int? next) => speed = next ?? speed;

  void _louder(int by) {
    if (!isOpen) return;
    if (by > 0) {
      if (!muted) level = min(100, level + by);
      muted = false;
    } else if (muted || level + by <= 0) {
      muted = true;
    } else {
      level += by;
    }
  }

  TestGesture? _mouse;
  double _shake = 0;

  /// The mouse passes over the picture, so the bar is there.
  Future<Offset> _point() async {
    _shake = 1 - _shake;
    var at = tester.getCenter(byId('film-picture')) + Offset(_shake, 0);
    if (_mouse case final mouse?) {
      await mouse.moveTo(at);
    } else {
      _mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
      await _mouse!.addPointer(location: at);
    }
    await tester.pump();
    if (full && at.dy > _overBar) {
      await _mouse!.moveTo(at = Offset(at.dx, _overBar / 2));
      await tester.pump();
    }
    return at;
  }

  /// So much of the whole screen lies over the bar. With large letters that can
  /// be less than half, and then a hand in the middle rests on the bar.
  double get _overBar {
    final bar = find.ancestor(
      of: byId('film-position'),
      matching: find.byType(HintsAbove),
    );
    final free = tester.getRect(bar).top;
    expect(free, greaterThan(40), reason: 'room for a hand');
    return free;
  }

  Future<void> _click(Offset at) async {
    // Each press has a number of its own, on the same mouse.
    final press = await tester.createGesture(kind: PointerDeviceKind.mouse);
    await press.down(at);
    await press.up();
  }

  Future<void> letGo() async {
    await _mouse?.removePointer();
    await letGoOfKeys(tester);
  }

  /// A word of the system about the window.
  Future<void> _window(bool nowFull) =>
      tester.binding.defaultBinaryMessenger.handlePlatformMessage(
        'lalia/window',
        const StandardMethodCodec().encodeMethodCall(
          MethodCall('fullscreen', nowFull),
        ),
        (_) {},
      );

  late final _keys = <(LogicalKeyboardKey, String?, void Function(FilmPhase))>[
    (LogicalKeyboardKey.space, null, _toggle),
    (LogicalKeyboardKey.arrowLeft, null, (_) => _jump(place - 5000)),
    (LogicalKeyboardKey.arrowRight, null, (_) => _jump(place + 5000)),
    (LogicalKeyboardKey.keyJ, null, (_) => _jump(place - 10000)),
    (LogicalKeyboardKey.keyL, null, (_) => _jump(place + 10000)),
    (LogicalKeyboardKey.home, null, (_) => _jump(0)),
    (LogicalKeyboardKey.end, null, (_) => isOpen ? _jump(filmMs) : null),
    (LogicalKeyboardKey.arrowUp, null, (_) => _louder(5)),
    (LogicalKeyboardKey.arrowDown, null, (_) => _louder(-5)),
    (LogicalKeyboardKey.keyM, null, (_) => muted ^= isOpen),
    (LogicalKeyboardKey.keyF, null, (_) => full ^= isOpen),
    (
      LogicalKeyboardKey.comma,
      '<',
      (_) => _speedTo(filmSpeeds.reversed.where((s) => s < speed).firstOrNull),
    ),
    (
      LogicalKeyboardKey.period,
      '>',
      (_) => _speedTo(filmSpeeds.where((s) => s > speed).firstOrNull),
    ),
  ];

  static const _opening = ['the core gives the film'];
  static const _moving = [..._opening, 'opened'];
  static const _playing = [..._moving, 'in place'];
  static const _standing = [..._moving, 'press the button', 'in place'];

  /// Together these ways from the first press of Play visit every cell.
  static final rare = [
    for (final last in ['close', 'it breaks', 'the message is deleted'])
      [
        // Playing another itself closes this one.
        for (final way in [_opening, _moving, _playing, _standing]) ...[
          ...way,
          if (last != 'close') last,
          'play another',
        ],
        // The same three ways out of the last picture.
        ..._playing,
        'it runs on',
        last,
      ],
    // Pause before the file comes and play again while it opens.
    [
      'a click on the picture',
      ..._opening,
      'a click on the picture',
      'opened',
      'in place',
      'it runs on',
      'press the button',
    ],
    [
      'play another',
      'the core has no film',
      'play another',
      ..._opening,
      'it breaks',
      'try again',
      ..._playing,
      'the menu of speeds',
      'in place',
      'the computer is too slow',
    ],
    [
      ..._opening,
      'it breaks',
      'the message is deleted',
      'play another',
      ..._standing,
      'press the button',
      'in place',
      'data is missing',
      'data comes',
      // Run out, finish pausing, then get the rest while standing still.
      'a word about the loading',
      'in place',
      'a word about the loading',
    ],
  ];

  Future<void> begin(List<String> way) async {
    await step('play');
    for (final name in way) {
      await step(name);
    }
  }

  /// One that is drawn, or [only] this one, with what it is there for.
  Future<void> step([String? only]) async {
    final deck = this.deck, before = phase;
    final target = deck?.target;
    final steps = <String, FutureOr<void> Function()>{
      if (!shown) 'play': _start,
      if (shown && !full) ...{
        'play another': () {
          _mark(_Event.close);
          gone = deck ?? gone;
          _over();
          _start();
        },
        'close': () async {
          _mark(_Event.close);
          gone = deck ?? gone;
          if (!hidden) {
            await hideFilm(tester, store.film!.name);
            await _settle();
            hidden = true;
            check('hide it, to close it');
          }
          await tester.tap(byId('film-close'));
          _over();
        },
        if (!hidden)
          'hide it': () async {
            await hideFilm(tester, store.film!.name);
            hidden = true;
          }
        else
          'show it again': () async {
            await tester.tap(byId('film-show'));
            hidden = false;
          },
      },
      if (!full)
        'a deed on the panes': () async {
          final name = tc.draw(sampled([...layoutDeeds.keys]));
          tc.note(name);
          store.dispatch(layoutDeeds[name]!);
          await _settle();
          if (shown) hidden = filmHidden(tester, name);
        },
      if (!hidden &&
          before == FilmPhase.cannotPlay &&
          problem != PlayerFailure.gone)
        'try again': () async {
          _mark(_Event.wish);
          // Below the words, which scroll where they have little room.
          await tester.ensureVisible(find.text('Try again'));
          await tester.pump();
          await tester.tap(find.text('Try again'));
          inChat = null;
          problem = null;
        },
      if (shown && inChat != null && !inChat!.isCompleted)
        'the message is deleted': () {
          _mark(_Event.gone);
          gone = deck ?? gone;
          inChat!.complete();
          _failed(PlayerFailure.gone);
        },
      if (late.isNotEmpty)
        // Its message is not the one that is shown.
        'a late answer': () {
          final now = inChat, comes = loads;
          late.removeAt(0).complete(_film());
          inChat = now;
          loads = comes;
        },
      if (source case final asked?) ...{
        'the core gives the film': () {
          _mark(_Event.fileCame);
          source = null;
          asked.complete(_film());
        },
        'the core has no film': () {
          _mark(_Event.error);
          final gone = tc.draw(booleans());
          asked.completeError(
            gone
                ? const PlayerFailure(PlayerFailure.gone)
                : StateError('the disk'),
          );
          _failed(gone ? PlayerFailure.gone : 'unreadable');
        },
      },
      if (loads case final comes? when problem == null)
        'a word about the loading': () {
          final at = only != null && starved
              ? load!.at
              : tc.draw(integers(min: 0, max: 999));
          final len = switch (only) {
            null => tc.draw(sampled([0, 50, 100, 300, 1000])),
            _ => starved ? 1000 : 0,
          };
          comes.add(
            load = (
              waits: only == null ? tc.draw(booleans()) : !starved,
              at: at,
              to: min(1000, at + len),
            ),
          );
          _heardIt();
        },
      if (deck != null && !isOpen)
        'opened': () {
          _mark(_Event.inPlace);
          final audio = tc.draw(
            sampled(['available', 'silent', 'refused', 'none']),
          );
          final format = tc.draw(sampled([null, 'DTS']));
          deck.opening.complete(
            PlayerSurface(
              texture: 7,
              durationMs: filmMs,
              width: tc.draw(sampled([640, 100, 3000])),
              height: 480,
              audio: audio == 'refused' ? 'none' : audio,
              tracks: [
                if (audio == 'refused')
                  SoundTrack(1, playable: false, format: format),
              ],
            ),
          );
          place = place.clamp(0, filmMs);
        },
      if (deck != null) ...{
        'it breaks': () {
          _mark(_Event.error);
          final kind = tc.draw(
            sampled([
              'playback',
              'apart',
              'unsupported',
              'sound',
              'decoder',
              'package',
              'new word',
            ]),
          );
          // Known only of a file that never opened.
          final format = isOpen
              ? null
              : tc.draw(sampled([null, 'AV1', 'H.265 (Main 10 Profile)']));
          gone = deck;
          runner.breaks(deck, kind, format);
          _failed(kind, format);
        },
        'the computer sleeps': () {
          _mark(_Event.error);
          gone = deck;
          runner.breaks(deck, PlayerFailure.asleep);
          _failed(PlayerFailure.asleep);
        },
      },
      if (target != null && !deck!.there)
        'in place': () {
          _mark(_Event.inPlace);
          deck
            ..there = true
            ..positionMs = target.positionMs;
          if (target.positionMs == filmMs) {
            // A pause for missing data can land on the last picture too.
            // A paused player says only that it is in place.
            deck.ended = target.playing;
            runner.say(deck, PlayerAligned.new);
            if (target.playing) runner.say(deck, PlayerEnded.new);
            plays = starved = false;
          } else {
            runner.say(deck, PlayerAligned.new);
            _heardIt();
          }
        },
      if (deck != null && deck.moves && !deck.stalled) ...{
        'time goes by': () {
          final ms = tc.draw(integers(min: 1, max: 1500));
          runner.now += ms;
          deck.runs(ms);
          place = deck.positionMs;
        },
        'it runs on': () {
          deck.positionMs += only != null || tc.draw(booleans())
              ? filmMs
              : tc.draw(integers(min: 0, max: 30000));
          if (deck.positionMs >= filmMs) {
            deck
              ..positionMs = filmMs
              ..ended = true;
            runner.say(deck, PlayerEnded.new);
            plays = starved = false;
          } else {
            runner.say(deck, PlayerPosition.new);
            _heardIt();
          }
          place = deck.positionMs;
        },
        if (speed != 1000)
          'the computer is too slow': () {
            _mark(_Event.tooSlow);
            runner.say(deck, PlayerSlow.new);
            place = deck.positionMs;
            tooMuch = (speed, deck.target!);
            speed = 1000;
          },
        'data is missing': () {
          _mark(_Event.dataMissing);
          deck.stalled = true;
          runner.say(deck, PlayerStalled.new);
          _heardIt();
        },
      },
      if (deck != null && deck.moves && deck.stalled)
        'data comes': () {
          deck.stalled = false;
          runner.say(deck, PlayerResumed.new);
          _heardIt();
        },
      if (target != null)
        'a word from before my wish': () => runner.say(
          deck!,
          tc.draw(
            sampled([PlayerPosition.new, PlayerStalled.new, PlayerSlow.new]),
          ),
          revision: target.revision - 1,
          positionMs: 1,
        ),
      if (gone case final old?)
        'a word from an old player': () => runner.said.add(
          tc.draw(booleans())
              ? PlayerBroke(old.id, 1, 'playback')
              : PlayerEnded(old.id, 1, positionMs: 3, atMs: 0),
        ),
      if (isOpen) ...{
        'press the button': () =>
            _wish(() => tester.tap(byId('film-play')), () => _toggle(before)),
        if (!hidden) ...{
          'touch the slider': () {
            final at = tc.draw(sampled([0.0, 0.3, 0.8, 1.0]));
            final box = tester.getRect(
              find.descendant(
                of: byId('film-position'),
                matching: find.byType(Slider),
              ),
            );
            return _wish(
              () => tester.tapAt(
                // Beside it lies a margin that takes no touch.
                Offset(box.left + 13 + (box.width - 26) * at, box.center.dy),
              ),
              () {
                // Where the hand was, to a hundredth of the film or so.
                final asked = store.film!.positionMs;
                expect(asked, closeTo(filmMs * at, filmMs / 20));
                _jump(asked);
              },
            );
          },
          'the whole screen, or not': () async {
            await tester.tap(
              byId(full ? 'watch-exit-fullscreen' : 'watch-fullscreen'),
            );
            full = !full;
          },
          'the menu of speeds': () async {
            await tester.tap(byId('film-speed'));
            await _settle();
            checkChosen(speed);
            final next = tc.draw(
              sampled([
                for (final s in filmSpeeds)
                  if (only == null || s != speed) s,
              ]),
            );
            final chosen = only != null || tc.draw(booleans());
            if (chosen) {
              // The tap can already have sent the player to a new target.
              await _wish(
                () => tester.tap(find.text(rateLabel(next)).last),
                () => speed = next,
              );
            } else {
              await tester.sendKeyEvent(LogicalKeyboardKey.escape);
            }
          },
          'the wheel over the volume': () async {
            final down = tc.draw(booleans());
            final inMenu = byId('watch-mute').evaluate().isEmpty;
            if (inMenu) {
              await tester.tap(byId('film-speed'));
              await _settle();
            }
            await tester.sendEventToBinding(
              PointerScrollEvent(
                position: tester.getCenter(byId('watch-mute')),
                scrollDelta: Offset(0, down ? 20 : -20),
              ),
            );
            _louder(down ? -5 : 5);
            if (inMenu) {
              await tester.pump();
              await tester.sendKeyEvent(LogicalKeyboardKey.escape);
            }
          },
        },
      },
      if (full) ...{
        'Escape': () async {
          await tester.sendKeyEvent(LogicalKeyboardKey.escape);
          full = false;
        },
        // It opens the chat, and the film goes on in the window.
        'a click on an alert': () async {
          await tester.binding.defaultBinaryMessenger.handlePlatformMessage(
            'lalia/notify',
            const StandardMethodCodec().encodeMethodCall(
              MethodCall('opened', generalChannel.id),
            ),
            (_) {},
          );
          await _settle();
          expect(composer(generalChannel.id).hitTestable(), findsOneWidget);
          full = false;
          hidden = filmHidden(tester, 'a click on an alert');
        },
        'the system says that it is full': () async {
          await _window(true);
          confirmed = true;
        },
        'the system says that it is not full': () async {
          await _window(false);
          // Else it speaks of an earlier one.
          if (confirmed) full = false;
          confirmed = false;
        },
        'nothing moves for a while': () async {
          final overBar = tc.draw(booleans());
          if (overBar) {
            await _mouse!.moveTo(tester.getCenter(byId('film-play')));
            await tester.pump();
          }
          await tester.pump(filmRest + const Duration(milliseconds: 100));
          expect(
            byId('film-play'),
            phase == FilmPhase.playing && !overBar
                ? findsNothing
                : findsOneWidget,
          );
        },
        'a finger on the picture, twice': () async {
          final picture = Offset(
            tester.getCenter(byId('film-picture')).dx,
            _overBar / 2,
          );
          for (final bar in [findsNothing, findsOneWidget]) {
            await tester.tapAt(picture);
            await _settle();
            expect(byId('film-play'), bar);
          }
        },
      },
      if (shown &&
          !hidden &&
          tester.getSize(byId('film-picture')).height > 40) ...{
        'a click on the picture': () async {
          _mark(_Event.wish);
          await _click(await _point());
          await _settle();
          _toggle(before);
          expect(pictureKeys(tester).hasPrimaryFocus, isTrue);
        },
        'a double click on the picture': () async {
          // The first press can widen the pane. The mouse stays put.
          final at = await _point();
          for (var i = 0; i < 2; i++) {
            await _click(at);
            await tester.pump(const Duration(milliseconds: 100));
          }
          full ^= isOpen;
        },
        'a key on the picture': () async {
          final focus = pictureKeys(tester);
          // Alone on the whole screen it has the keyboard already.
          if (!full) focus.requestFocus();
          await tester.pump();
          expect(focus.hasPrimaryFocus, isTrue);
          final (key, character, want) = tc.draw(sampled(_keys));
          // Without a player a wish is kept for the next one.
          _mark(_Event.wish);
          await tester.sendKeyDownEvent(key, character: character);
          final held = tc.draw(integers(min: 0, max: 2));
          for (var n = 0; n < held; n++) {
            await tester.sendKeyRepeatEvent(key, character: character);
          }
          await tester.sendKeyUpEvent(key);
          // Of the held keys only the arrows go on.
          for (var n = _goesOn.contains(key) ? held : 0; n >= 0; n--) {
            want(before);
            place = place.clamp(0, isOpen ? filmMs : 1 << 40);
          }
        },
      },
      if (shown &&
          !full &&
          composer(generalChannel.id).hitTestable().evaluate().isNotEmpty)
        'a key in the chat': () async {
          await tester.showKeyboard(composer(generalChannel.id));
          final (key, character, _) = tc.draw(sampled(_keys));
          await tester.sendKeyEvent(key, character: character);
        },
    };
    // Few histories come to the end, and few wait for a file for long.
    int weight(String name) => switch ((before, name)) {
      (FilmPhase.end, 'close' || 'it breaks' || 'the message is deleted') => 16,
      (
        FilmPhase.standing,
        'close' || 'it breaks' || 'the message is deleted',
      ) =>
        6,
      (FilmPhase.cannotPlay, 'the message is deleted') => 10,
      (FilmPhase.noFile, 'a key on the picture') => 10,
      _ => _weights[name] ?? 3,
    };
    final String name =
        only ??
        tc.draw(
          sampled([
            for (final name in steps.keys)
              for (var n = weight(name); n > 0; n--) name,
          ]),
        );
    tc.note(name);
    final wasFull = full;
    if (full) await _point();
    noWish = false;
    await steps[name]!();
    if (!full || !wasFull) confirmed = false;
    await _settle();
    if (tooMuch case (
      final speed,
      final last,
    ) when noWish && identical(last, target)) {
      tooMuch = (speed, this.deck!.target!);
    }
    if (full) await _point();
    check(name);
  }

  /// In the whole screen, and in the window.
  final _speedAt = <Object, Offset>{};
  final _keeps = PictureKeeps();

  void check(String after) {
    expect(runner.wrong.all, isEmpty, reason: after);
    final film = store.film;
    expect(film != null, shown, reason: after);
    expect(runner.decks.length, lessThanOrEqualTo(1), reason: after);
    expect(store.state.channelPrefs.filmVolume, level, reason: after);
    expect(runner.awake, isOpen && plays, reason: 'awake after $after');
    final keys = FocusManager.instance.primaryFocus;
    expect(keys, isNot(isA<FocusScopeNode>()), reason: 'keyboard after $after');
    if (film == null) {
      expect(byId('film-picture'), findsNothing, reason: after);
      expect(runner.decks, isEmpty, reason: after);
      return;
    }
    if (film != _heard) {
      _heard = film;
      told = film.positionMs;
      film.addListener(() => told = film.positionMs);
    }
    final phase = this.phase;
    expect(film.phase, phase, reason: after);
    expect(film.plays, plays, reason: after);
    expect(film.positionMs, place, reason: after);
    if (isOpen) {
      // The player is on its way to my newest wish, whatever came between.
      final target = deck!.target!;
      if (!deck!.there) {
        expect(
          (target.positionMs, target.playing),
          (place, plays && !starved),
          reason: after,
        );
        expect(target.rateMilli, speed, reason: after);
      } else if (!deck!.ended) {
        expect(target.playing, plays && !starved, reason: after);
      }
      expect(
        find.byType(Texture),
        hidden ? findsNothing : findsOneWidget,
        reason: after,
      );
      // The smallest bar has no room for the time.
      if (!hidden) {
        expect(
          find.byWidgetPredicate(
            (w) =>
                w is Text &&
                [
                  // It is also drawn anew between two words, as by F.
                  for (var ms = told; ms < place; ms += 1000) ms,
                  place,
                ].any((ms) => w.data == '${time(ms)} / ${time(filmMs)}'),
          ),
          findsOneWidget,
          reason: '$after: ${time(told)} to ${time(place)}',
        );
      }
      expect(byHint(plays ? 'Pause' : 'Play'), findsOneWidget);
      if (byHint('Speed and volume').evaluate().isEmpty) {
        expect(
          find.text(rateLabel(speed)),
          hidden ? findsNothing : findsOneWidget,
          reason: after,
        );
      }
      final surface = film.surface!, shape = surface.width / surface.height;
      final sound = surface.tracks.isNotEmpty;
      expect(
        find.text(refusedSound(surface.tracks.firstOrNull?.format)),
        sound && !hidden ? findsOneWidget : findsNothing,
        reason: after,
      );
      if (!hidden) {
        // A word that comes leads no hand to the wrong button.
        final button = tester.getCenter(byId('film-speed'));
        expect(
          button,
          _speedAt[full ? 0 : (tester.getRect(pictureInPane), shape)] ??=
              button,
          reason: 'the buttons stay after $after',
        );
        if (!full) _keeps.check(tester, shape, after);
      }
      final heard = runner.heard.value;
      expect((heard.level, heard.muted), (level, muted), reason: after);
    } else {
      expect(find.byType(Texture), findsNothing, reason: after);
      expect(byId('film-play'), findsNothing, reason: after);
    }
    if (!full) expect(filmHidden(tester, after), hidden, reason: after);
    void says(String words, bool expected) => expect(
      find.text(words),
      expected ? findsOneWidget : findsNothing,
      reason: '$words, after $after',
    );
    final opens = phase == FilmPhase.opening;
    says('Waiting for the file', phase == FilmPhase.noFile || opens && _waits);
    says('Opening', opens && !_waits);
    says('Loading', !starved && (deck?.stalled ?? false));
    expect(
      find.textContaining('s ahead'),
      starved ? findsOneWidget : findsNothing,
      reason: 'starved: $starved, after $after',
    );
    if (load case final load? when starved) {
      final ahead = (load.to - load.at) * filmMs ~/ speed ~/ 1000;
      says('Loading, $ahead s ahead', true);
    }
    // My next wish ends the sentence.
    if (tooMuch case (final speed, final target)?) {
      says(
        'This computer is too slow for ${rateLabel(speed)}',
        !hidden && identical(deck?.target, target),
      );
    }
    says('Paused', phase == FilmPhase.standing && !starved);
    expect(
      find.byWidgetPredicate((w) => w is FilmView && w.fullscreen),
      full ? findsOneWidget : findsNothing,
      reason: after,
    );
    says('The end', phase == FilmPhase.end);
    says(
      'Try again',
      !hidden && phase == FilmPhase.cannotPlay && problem != PlayerFailure.gone,
    );
    if (problem case final kind?) {
      says(filmProblem(kind, format), true);
      if (const {'unsupported', 'sound', 'decoder', 'package'}.contains(kind)) {
        expect(
          find.textContaining('video: ${format ?? ''}'),
          format == null ? findsNothing : findsOneWidget,
        );
      }
    }
    expect(
      byId('film-decoder'),
      !hidden && problem == 'decoder' ? findsOne : findsNothing,
      reason: after,
    );
    checkFit(tester, after);
  }
}

/// A core whose chat has one message with a film and a document.
class _Posted extends StagedVoice implements FilmStore {
  int _rev = 0;
  final films = <((String, String, int), Completer<Film?>)>[];
  final abandoned = <Completer<Film?>>[];

  @override
  Future<Film?> film(String chat, String item, int part, Future<void> closed) {
    final answer = Completer<Film?>();
    unawaited(closed.then((_) => abandoned.add(answer)));
    films.add(((chat, item, part), answer));
    return answer.future;
  }

  void showUse(FileUseState? state, {int done = 0, Row? message}) => out.add(
    Snapshot(
      rev: ++_rev,
      online: true,
      chats: const [generalChannel],
      rows: [message ?? _message],
      defaultChat: generalChannel.id,
      localEndpoint: '1' * 64,
      networkId: '0' * 64,
      fileUses: [
        if (state != null)
          FileUse(
            chat: generalChannel.id,
            item: 'e1',
            part: 1,
            file: _message.files[1],
            state: state,
            done: done,
            from: 'kai',
          ),
      ],
    ),
  );
}

final _message = Row(
  chat: generalChannel.id,
  id: 'm',
  eventId: 'e1',
  author: 'mira',
  text: 'look',
  status: 'received',
  files: const [
    NamedFile(hash: 'aa', size: 9, name: 'notes.pdf'),
    NamedFile(hash: 'ab', size: 2048, name: 'Trip.MP4'),
  ],
);

void main() {
  testWidgets('changing sound keeps only the live players’ reads', (
    tester,
  ) async {
    final runner = FilmRunner();
    final closed = <int>{};
    final sources = <Completer<Film?>>[];
    final film = MyFilm(
      name: 'Film',
      device: runner,
      now: () => runner.now,
      open: (over) {
        final id = sources.length;
        unawaited(over.then((_) => closed.add(id)));
        final source = Completer<Film?>();
        sources.add(source);
        return source.future;
      },
    );
    addTearDown(film.dispose);
    Future<StreamController<FilmLoad>> give() async {
      final loads = StreamController<FilmLoad>();
      sources.last.complete((
        session: 1,
        id: sources.length,
        size: 1000,
        drop: () {},
        gone: Completer<void>().future,
        loads: loads.stream,
      ));
      await tester.pump();
      return loads;
    }

    final first = await give();
    final old = runner.decks.values.single;
    old.opening.complete(
      const PlayerSurface(
        texture: 7,
        durationMs: filmMs,
        width: 640,
        height: 360,
        tracks: [SoundTrack(1), SoundTrack(2)],
        sound: 1,
      ),
    );
    await tester.pump();
    runner.say(old, PlayerAligned.new);
    film.chooseSound(2);
    film.chooseSound(1);
    await tester.pump();
    expect(closed, {1}, reason: 'abandon the pending replacement only');
    sources[1].complete(null);
    film.chooseSound(2);
    final second = await give();
    first.add((waits: true, at: 30, to: 30));
    await tester.pump();
    expect(film.reads, isFalse, reason: 'held player cannot stall the new one');
    second.add((waits: true, at: 10, to: 10));
    await tester.pump();
    expect(film.reads, isTrue);
    second.add((waits: false, at: 10, to: 1000));
    await tester.pump();
    runner.breaks(runner.decks.values.last, 'playback');
    await tester.pump();
    expect(film.reads, isTrue, reason: 'old read restored on failure');
    expect(second.hasListener, isFalse);
    expect(first.hasListener, isTrue);
    expect(closed, {1, 2});
    film.close();
    await tester.pump();
    expect(first.hasListener, isFalse);
    expect(closed, {0, 1, 2});
    expect(runner.wrong.all, isEmpty);
  });

  // The screens runner answers at once. Only this history can hold the
  // change between the new player's opening and its first picture.
  testWidgets(
    'changing sound keeps the picture and follows the newest wish',
    (tester) async {
      await tester.runAsync(loadFontsForPictures);
      var run = 0;
      await checkProperty(testCases: 32, (tc) async {
        final core = StagedVoice(), runner = FilmRunner();
        final store = await pumpApp(
          tester,
          core: core,
          player: runner,
          key: 'change ${run++}',
          size: tc.draw(sampled([const Size(370, 600), const Size(1280, 800)])),
          clock: () => runner.now,
          disposeAtEnd: false,
        );
        core.out.add(network({generalChannel.id: 'General'}));
        await tester.pump();
        final h = _History(tc, tester, store, runner);
        final badTitle = 'A\n\u202eB${'c' * 100}';
        final tracks = [
          const SoundTrack(1, language: 'en', name: 'English', channels: 6),
          SoundTrack(2, language: 'ja', name: 'Japanese', title: badTitle),
          const SoundTrack(
            3,
            title: 'Commentary',
            language: 'fr',
            commentary: true,
          ),
          const SoundTrack(4, format: 'ALAC', playable: false),
        ];
        Future<FilmDeck> give(int? request, {String? language}) async {
          expect(h.source, isNotNull, reason: 'reopen for the chosen sound');
          final answer = h.source!;
          h.source = null;
          answer.complete(h._film());
          await tester.pump();
          final deck = runner.decks.values.last;
          expect(deck.sound, request, reason: 'requested track');
          expect(deck.language, language, reason: 'language at open');
          return deck;
        }

        Future<void> open(FilmDeck deck, int? sound) async {
          deck.opening.complete(
            PlayerSurface(
              texture: deck.id,
              durationMs: filmMs,
              width: 640,
              height: 360,
              audio: sound == null ? 'none' : 'available',
              tracks: tracks,
              sound: sound,
            ),
          );
          await tester.pump();
        }

        Future<void> arrive(FilmDeck deck) async {
          deck
            ..there = true
            ..positionMs = deck.target!.positionMs;
          runner.say(deck, PlayerAligned.new);
          await h._settle();
        }

        Future<void> menu(int tick, int choose) async {
          final focus = pictureKeys(tester)..requestFocus();
          await tester.pump();
          expect(focus.hasPrimaryFocus, isTrue);
          if (byId('film-sound').evaluate().isEmpty) {
            await tester.tap(byId('film-speed'));
            await tester.pumpAndSettle();
          } else {
            expectButtonName(tester, byId('film-sound'), 'Sound');
          }
          await tester.tap(byId('film-sound'));
          await tester.pumpAndSettle();
          for (final t in tracks) {
            final row = byId('film-sound-${t.number}');
            expect(
              tester.getSemantics(row).getSemanticsData().label,
              isNotEmpty,
              reason: 'screen reader',
            );
            expect(
              find.descendant(of: row, matching: find.byIcon(Icons.check)),
              t.number == tick ? findsOneWidget : findsNothing,
              reason: 'menu tick',
            );
            expect(
              tester.getRect(row).right,
              lessThanOrEqualTo(tester.view.physicalSize.width),
            );
            expect(tester.getRect(row).width, lessThanOrEqualTo(320));
          }
          expect(find.textContaining('English · 5.1'), findsOneWidget);
          expect(
            find.textContaining('\u2068A\uFFFd\uFFFdB${'c' * 76}\u2069'),
            findsOneWidget,
            reason: 'one isolated line of at most 80 characters',
          );
          await tester.tap(byId('film-sound-4'));
          await tester.pump();
          expect(h.source, isNull, reason: 'grey track cannot be chosen');
          await tester.tap(byId('film-sound-$choose'));
          await tester.pumpAndSettle();
          expect(
            focus.hasPrimaryFocus,
            isTrue,
            reason: 'keyboard back on picture',
          );
        }

        try {
          h._start();
          final first = await give(null);
          await open(first, 1);
          final film = store.film!;
          final at = tc.draw(integers(min: 100, max: 30000));
          film.jump(at);
          await arrive(first);
          final full = tc.draw(booleans());
          if (full) {
            await tester.tap(byId('watch-fullscreen'));
            await h._settle();
          }
          await menu(1, 2);
          final busy = await give(2);
          // The other slot can close while the busy answer is in flight.
          final raced = tc.draw(booleans());
          if (raced) runner.freed();
          runner.breaks(busy, 'busy');
          await tester.pump();
          expect(
            film.canChoose(tracks[1]),
            isTrue,
            reason: 'busy is not refusal',
          );
          if (!raced) {
            expect(
              first.target!.playing,
              isTrue,
              reason: 'busy resumes old sound',
            );
            expect(h.source, isNull, reason: 'waits for a close');
            runner.freed();
            await tester.pump();
          }
          final second = await give(2);
          await open(second, 2);
          expect(second.target!.positionMs, at, reason: 'same place');
          expect(
            film.surface!.texture,
            first.id,
            reason: 'wait for the picture',
          );
          await menu(1, 3);
          final third = await give(3);
          expect(runner.decks.keys, [first.id, third.id]);
          film.pause();
          final jump = tc.draw(integers(min: 1, max: filmMs - 1));
          final speed = tc.draw(sampled(filmSpeeds));
          film.jump(jump);
          film.setSpeed(speed);
          await open(third, 3);
          runner.say(
            second,
            PlayerAligned.new,
            revision: third.target!.revision,
          );
          expect(
            film.surface!.sound,
            1,
            reason: 'late answer to earlier choice',
          );
          expect(third.target!.playing, isFalse, reason: 'pause during change');
          expect(third.target!.positionMs, jump, reason: 'latest jump');
          expect(third.target!.rateMilli, speed);
          await arrive(third);
          expect(film.surface!.sound, 3, reason: 'latest choice');
          expect(runner.decks.keys, [third.id], reason: 'old player closed');
          expect(
            store.state.channelPrefs.filmSound,
            isNull,
            reason: 'commentary',
          );
          expect(
            find.byWidgetPredicate((w) => w is FilmView && w.fullscreen),
            full ? findsOneWidget : findsNothing,
            reason: 'same full screen',
          );
          await menu(3, 1);
          final failed = await give(1);
          runner.breaks(failed, 'playback');
          await tester.pump();
          expect(film.surface?.sound, 3, reason: 'old sound on failure');
          expect(
            film.canChoose(tracks.first),
            isFalse,
            reason: 'failed track grey',
          );
          expect(film.soundProblem, isNotNull);
          await tester.pump();
          expect(find.text(film.soundProblem!), findsOneWidget);
          expect(store.state.channelPrefs.filmSound, isNull);
          film.chooseSound(2);
          expect(film.soundProblem, isNull);
          final chosen = await give(2);
          await open(chosen, 2);
          await arrive(chosen);
          expect(store.state.channelPrefs.filmSound, 'ja', reason: 'by hand');
          runner.breaks(chosen, 'sound');
          final fallback = await give(null, language: 'ja');
          expect(
            find.byType(Texture),
            findsNothing,
            reason: 'the runner can reuse the failed player’s texture',
          );
          expect(fallback.skip, {1, 2}, reason: 'failed decoders excluded');
          await open(fallback, 3);
          await arrive(fallback);
          expect(film.positionMs, jump);
          runner.breaks(fallback, 'sound');
          final silent = await give(null, language: 'ja');
          expect(silent.skip, {1, 2, 3});
          await open(silent, null);
          await arrive(silent);
          expect(
            film.phase,
            FilmPhase.standing,
            reason: 'picture without sound',
          );
          expect(
            store.state.channelPrefs.filmSound,
            'ja',
            reason: 'automatic fallback',
          );
          h._start();
          final prerollFails = tc.draw(booleans());
          if (prerollFails) {
            final bad = await give(null, language: 'ja');
            runner.decks.remove(bad.id);
            if (tc.draw(booleans())) {
              bad.opening.completeError(const PlayerFailure('sound', sound: 1));
            } else {
              // The event can get here while the channel restores volume.
              runner.said.add(PlayerBroke(bad.id, 0, 'sound', sound: 1));
              await open(bad, 1);
            }
            await tester.pump();
            expect(
              store.film!.problem,
              isNull,
              reason: 'failure during preroll',
            );
          }
          final next = await give(null, language: 'ja');
          expect(next.skip, {
            if (prerollFails) 1,
          }, reason: 'failures belong to this film');
          await open(next, 2);
          await arrive(next);
          store.film!.chooseSound(3);
          final cancelled = await give(3, language: 'ja');
          store.film!.chooseSound(2);
          await tester.pump();
          expect(runner.decks.keys, [
            next.id,
          ], reason: 'cancel by choosing current');
          expect(store.film!.surface?.sound, 2);
          expect(cancelled.opening.isCompleted, isTrue);
          // The core can take longer than the player. A cancelled request
          // still owns the socket that arrives after the next choice.
          store.film!.chooseSound(3);
          final late = h.source!;
          h.source = null;
          store.film!.chooseSound(2);
          store.film!.chooseSound(3);
          late.complete(h._film());
          await tester.pump();
          expect(runner.decks.keys, [next.id], reason: 'cancelled source');
          final pending = await give(3, language: 'ja');
          if (tc.draw(booleans())) await open(pending, 3);
          switch (tc.draw(sampled(['gone', 'sleep', 'close', 'stop', 'old']))) {
            case 'gone':
              h.inChat!.complete();
            case 'sleep':
              runner.breaks(next, PlayerFailure.asleep);
            case 'stop':
              await core.out.close();
            case 'old':
              runner.breaks(next, 'sound');
              expect(store.film!.problem, isNull, reason: 'old decoder failed');
              await tester.pump();
              expect(find.byType(Texture), findsNothing);
              if (!pending.opening.isCompleted) await open(pending, 3);
              await arrive(pending);
              expect(
                store.film!.surface?.sound,
                3,
                reason: 'old decoder failed',
              );
              expect(store.film!.canChoose(tracks[1]), isFalse);
              store.closeFilm();
            default:
              store.closeFilm();
          }
          await h._settle();
          expect(runner.decks, isEmpty, reason: 'both players closed');
          expect(runner.wrong.all, isEmpty);
          expect(h.taken, h.films, reason: 'all sockets dropped');
        } finally {
          await tester.pumpWidget(const SizedBox());
          store.dispose();
          await tester.pump();
        }
      });
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  test('time is written in minutes and seconds, with hours when any', () {
    expect(time(768000), '12:48');
    expect(time(1690000), '28:10');
    expect(time(0), '00:00');
    expect(time(999), '00:00');
    expect(time(5400000), '1:30:00');
    expect(time(-5), '00:00');
    expect(time(null), '--:--');
  });

  testWidgets('only the last of three quick film clicks plays', (tester) async {
    await tester.runAsync(loadFontsForPictures);
    final core = _Posted(), runner = FilmRunner();
    final store = await pumpApp(
      tester,
      core: core,
      player: runner,
      clock: () => runner.now,
    );
    final films = Row(
      chat: generalChannel.id,
      id: 'm',
      eventId: 'e1',
      author: 'mira',
      text: 'look',
      status: 'received',
      files: [
        for (final name in ['A', 'B', 'C'])
          NamedFile(hash: 'a$name', size: 2048, name: '$name.mkv'),
      ],
    );
    core.showUse(null, message: films);
    await tester.pumpAndSettle();
    for (final file in films.files) {
      await tester.tap(byHint('Play ${file.name}'));
      await tester.pump();
    }
    final [a, b, c] = core.films;
    expect([a.$1.$3, b.$1.$3, c.$1.$3], [0, 1, 2]);
    expect(core.abandoned, [a.$2, b.$2]);
    final dropped = <int>[];
    Film answer(int id) => (
      session: 1,
      id: id,
      size: 2048,
      drop: () => dropped.add(id),
      gone: Completer<void>().future,
      loads: const Stream<FilmLoad>.empty(),
    );
    c.$2.complete(answer(3));
    await tester.pump();
    final deck = runner.decks.values.single;
    expect(deck.film.id, 3);
    deck.opening.complete(
      const PlayerSurface(
        texture: 7,
        durationMs: filmMs,
        width: 640,
        height: 360,
        audio: 'available',
      ),
    );
    await tester.pump();
    deck.there = true;
    runner.say(deck, PlayerAligned.new);
    deck.runs(1900);
    runner.now += 1900;
    await tester.pump(const Duration(milliseconds: 1900));
    store.film!.jump(30000);
    b.$2.completeError(const PlayerFailure(PlayerFailure.gone));
    a.$2.complete(answer(1));
    await tester.pump();
    expect(deck.target!.positionMs, 30000);
    deck
      ..positionMs = 30000
      ..there = true;
    runner.say(deck, PlayerAligned.new);
    await tester.pump();
    expect(store.film!.name, 'C.mkv');
    expect(store.film!.phase, FilmPhase.playing);
    expect(runner.used, hasLength(1));
    expect(core.abandoned, [a.$2, b.$2]);
    expect(dropped, [3, 1]);
    expect(find.textContaining('no longer'), findsNothing);
    expect(find.textContaining('Waiting'), findsNothing);
    expect(runner.wrong.all, isEmpty);
  }, variant: filmPlatforms);

  testWidgets(
    'a posted film offers only the players in this build',
    (tester) async {
      final core = _Posted();
      await pumpApp(tester, core: core, player: FilmRunner());
      core.showUse(null);
      core.told.add(inVoice(generalChannel.id));
      await tester.pumpAndSettle();
      const macFilms =
          bool.fromEnvironment('LALIA_MAC_VOICE') &&
          bool.fromEnvironment('LALIA_MAC_FILMS');
      final films =
          defaultTargetPlatform == TargetPlatform.linux ||
          defaultTargetPlatform == TargetPlatform.windows && windowsFilms ||
          defaultTargetPlatform == TargetPlatform.macOS && macFilms;
      expect(byHint('Play Trip.MP4'), films ? findsOne : findsNothing);
      expect(find.text('Watch together'), films ? findsOne : findsNothing);
      expect(core.films, isEmpty);
    },
    variant: TargetPlatformVariant.desktop(),
  );

  testWidgets('Play and picture clicks focus the film', (tester) async {
    await tester.runAsync(loadFontsForPictures);
    final core = _Posted(), runner = FilmRunner();
    final store = await pumpApp(tester, core: core, player: runner);
    core.showUse(null);
    await tester.pumpAndSettle();
    final chat = generalChannel.id, field = composer(chat);
    await tester.enterText(field, 'draft');
    await tester.pumpAndSettle();
    await tester.tap(byHint('Play Trip.MP4'));
    await tester.pumpAndSettle();
    final film = store.film!;
    expect(pictureKeys(tester).hasPrimaryFocus, isTrue);
    await tester.sendKeyEvent(LogicalKeyboardKey.keyL);
    expect(film.positionMs, 10000);
    expect(store.state.conv(chat).draft, 'draft');

    await tester.tap(field);
    await tester.pumpAndSettle();
    expect(typingGoesTo(tester, chat), isTrue);
    await tester.enterText(field, 'draft j ');
    core.films.single.$2.complete((
      session: 1,
      id: 1,
      size: 2048,
      drop: () {},
      gone: Completer<void>().future,
      loads: const Stream<FilmLoad>.empty(),
    ));
    await tester.pump();
    runner.decks.values.single.opening.complete(
      const PlayerSurface(
        texture: 7,
        durationMs: filmMs,
        width: 640,
        height: 360,
        audio: 'available',
      ),
    );
    await tester.pumpAndSettle();
    expect(typingGoesTo(tester, chat), isTrue);
    await tester.sendKeyEvent(LogicalKeyboardKey.keyJ);
    expect(film.positionMs, 10000);

    final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
    await mouse.down(tester.getCenter(byId('film-picture')));
    await mouse.up();
    await tester.pump();
    expect(pictureKeys(tester).hasPrimaryFocus, isTrue);
    await tester.sendKeyEvent(LogicalKeyboardKey.keyJ);
    expect(film.positionMs, 0);
    await tester.pump(kDoubleTapTimeout);
    expect(film.plays, isFalse);
    await tester.sendKeyEvent(LogicalKeyboardKey.space);
    await tester.sendKeyEvent(LogicalKeyboardKey.period, character: '>');
    expect((film.plays, film.speed), (true, 1250));
    expect(store.state.conv(chat).draft, 'draft j ');
    expect(tester.widget<TextField>(field).controller!.text, 'draft j ');
    expect(runner.wrong.all, isEmpty);
  }, variant: filmPlatforms);

  Future<void> playPostedFilm(WidgetTester tester) async {
    await tester.runAsync(loadFontsForPictures);
    final core = _Posted(), runner = FilmRunner();
    final store = await pumpApp(tester, core: core, player: runner);
    core.showUse(null);
    await tester.pumpAndSettle();
    expect(core.films, isEmpty, reason: 'nothing is read before the click');
    expect(byHint('Play notes.pdf'), findsNothing);
    Future<Completer<Film?>> play() async {
      await tester.tap(byHint('Play Trip.MP4'));
      await tester.pump();
      final (key, answer) = core.films.last;
      expect(key, (generalChannel.id, 'e1', 1));
      return answer;
    }

    final first = await play();
    expect(find.text('Waiting for the file'), findsOneWidget);
    core.showUse(FileUseState.fetching, done: 1024);
    await tester.pump();
    final loads = find.descendant(
      of: byId('film-status'),
      matching: find.text('1 of 2 KB from kai'),
    );
    expect(loads, findsOneWidget);
    // Cancel at the file ends the wish to see it.
    await tester.tap(byHint('Cancel'));
    await tester.pumpAndSettle();
    expect(store.film, isNull);
    expect(core.abandoned, [first]);

    core.showUse(null);
    await tester.pumpAndSettle();
    // The pane's cross leaves the film playing in the bar. The bar's
    // cross ends its wait, without Cancel on the file.
    final second = await play();
    await hideFilm(tester, store.film!.name);
    await tester.pumpAndSettle();
    expect(core.abandoned, [first]);
    expect(byId('film-show'), findsOneWidget);
    await tester.tap(byHint('Close the video'));
    await tester.pumpAndSettle();
    expect(store.film, isNull);
    expect(core.abandoned, [first, second]);
    final gone = Completer<void>();
    var dropped = 0;
    final answer = await play();
    first.complete(null);
    second.completeError(const PlayerFailure(PlayerFailure.stopped));
    await tester.pump();
    expect(find.text('Waiting for the file'), findsOneWidget);
    expect(core.abandoned, [first, second]);
    var deleted = false;
    unawaited(waitForDeletion(store.film!).then((_) => deleted = true));
    answer.complete((
      session: 1,
      id: 1,
      size: 2048,
      drop: () => dropped++,
      gone: gone.future,
      loads: const Stream<FilmLoad>.empty(),
    ));
    await tester.pump();
    expect(runner.decks, hasLength(1));
    expect(deleted, isFalse);
    gone.complete();
    await tester.idle();
    expect(deleted, isTrue, reason: 'only the film reported the deletion');
    await tester.pumpAndSettle();
    expect(find.text('This video is no longer in the chat.'), findsOneWidget);
    expect(find.text('Try again'), findsNothing);
    expect((runner.decks.length, dropped), (0, 1));
  }

  testWidgets(
    'a film of a message plays once it is here',
    playPostedFilm,
    variant: filmPlatforms,
  );

  testWidgets(
    'a film follows my wishes and tells the truth',
    (tester) async {
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      await tester.runAsync(loadFontsForPictures);
      final reached = <(FilmPhase, _Event)>{};
      var run = 0;
      Future<void> histories(int count, [List<String>? way]) => checkProperty(
        testCases: count,
        (tc) async {
          final core = StagedVoice(), runner = FilmRunner();
          final (size, scale) = tc.draw(sampled(filmWindows));
          tester.platformDispatcher.textScaleFactorTestValue = scale;
          final store = await pumpApp(
            tester,
            core: core,
            key: 'film ${run++}',
            size: size,
            player: runner,
            clock: () => runner.now,
            disposeAtEnd: false,
          );
          core.out.add(
            network({generalChannel.id: 'General', 'random': 'Random'}),
          );
          await tester.pump();
          final history = _History(tc, tester, store, runner);
          final steps = tc.draw(integers(min: 1, max: 40));
          try {
            if (way != null) {
              await history.begin(way);
              // Count only the prefix, so a lucky draw cannot hide a gap.
              reached.addAll(history.reached);
            }
            for (var i = 0; i < steps; i++) {
              await history.step();
            }
          } finally {
            // Else a history that fails would spoil the next ones.
            await history.letGo();
          }
          // Closing the window ends the film, and every socket is let go.
          await tester.pumpWidget(const SizedBox());
          store.dispose();
          for (final answer in [...history.late, ?history.source]) {
            answer.complete(history._film());
          }
          await history._settle();
          expect(runner.decks, isEmpty);
          expect(history.taken, history.films, reason: 'sockets let go, once');
        },
      );
      // Within a run Hegel mostly changes one history a little. So each rare way
      // has a run of its own, and none hangs on chance.
      for (final way in _History.rare) {
        await histories(10, way);
      }
      expect(_cells.difference(reached), isEmpty, reason: 'cells not reached');
      await histories(150);
      // Only there does the app hear of a click on an alert.
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );
}
