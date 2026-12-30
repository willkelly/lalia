/// The runner's player of films, for tests: it does what a real one does, when
/// the test says so. tool/film_check.dart has the real one.
library;

import 'dart:async';
import 'dart:math';

import 'package:flutter/foundation.dart'
    show TargetPlatform, ValueListenable, ValueNotifier;
import 'package:flutter/material.dart'
    show Icons, PopupMenuButton, PopupMenuItem;
import 'package:flutter/services.dart' show HardwareKeyboard;
import 'package:flutter/widgets.dart'
    show EdgeInsets, Focus, FocusNode, Size, ValueKey, Text;
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/player_device.dart';
import 'package:lalia/core/protocol.dart' show generalChannel;
import 'package:lalia/ui/film.dart' show filmSpeeds;
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/hint.dart' show Hint, HintsAbove;
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/player_channel.dart' show LocalSound, SoundLevel;
import 'package:lalia/ui/watch.dart' show rateLabel;

import 'app.dart' show byId;
import 'profiles.dart' show takeFilm;

const windowsFilms =
    bool.fromEnvironment('LALIA_WINDOWS_VOICE') &&
    bool.fromEnvironment('LALIA_WINDOWS_FILMS');
final filmPlatforms = TargetPlatformVariant({
  TargetPlatform.linux,
  if (windowsFilms) TargetPlatform.windows,
});

/// Windows for a film, each with its size of text. The short one is a tile
/// of a desktop that lays its windows side by side.
const filmWindows = [
  (Size(1280, 800), 1.0),
  (Size(1280, 800), 1.0),
  (Size(420, 800), 1.0),
  (Size(420, 500), 1.0),
  (Size(420, 800), 2.0),
];

final pictureInPane = byId(ident('pane', filmPane));

/// Of the picture. In the window it is the one of its pane.
FocusNode pictureKeys(WidgetTester tester) => tester
    .widget<Focus>(
      find
          .descendant(
            of: byId('film-picture'),
            matching: find.byWidgetPredicate(
              (it) => it is Focus && it.focusNode != null,
            ),
          )
          .first,
    )
    .focusNode!;

/// The picture is whole and as large as its pane allows, and what stands
/// around it does not depend on what happens in the film.
class PictureKeeps {
  final _edges = <Object, EdgeInsets>{};
  void check(
    WidgetTester tester,
    double shape,
    String after, {
    Finder Function(String) findId = byId,
  }) {
    final pane = tester.getRect(findId(ident('pane', filmPane)));
    final picture = tester.getRect(findId('film-picture'));
    final edges = EdgeInsets.fromLTRB(
      picture.left - pane.left,
      picture.top - pane.top,
      pane.right - picture.right,
      pane.bottom - picture.bottom,
    );
    expect(
      edges,
      _edges[(pane.size, shape)] ??= edges,
      reason: 'the picture keeps its size after $after',
    );
    final frame = tester.getRect(find.byKey(const ValueKey('film-frame')));
    expect(
      pane.expandToInclude(frame),
      pane,
      reason: 'the picture is whole after $after',
    );
    expect(
      frame.width,
      closeTo(frame.height * shape, max(1, shape)),
      reason: 'the shape of the picture after $after',
    );
    final below = tester.getRect(
      find
          .ancestor(
            of: findId('film-position'),
            matching: find.byType(HintsAbove),
          )
          .first,
    );
    // Either its sides or the buttons below it reach the edge.
    expect(
      min(pane.width - frame.width, pane.bottom - below.bottom),
      lessThanOrEqualTo(1),
      reason: 'the picture is as large as it can be after $after',
    );
  }
}

/// The open menu of speeds says which one it is.
void checkChosen(int speed) => expect(
  find.descendant(
    of: find.ancestor(
      of: find.byIcon(Icons.check),
      matching: find.byType(PopupMenuItem<void>),
    ),
    matching: find.text(rateLabel(speed)),
  ),
  findsOneWidget,
);

/// Exactly one of them is there: the pane, or the bar that stands for it.
bool filmHidden(WidgetTester tester, String after) {
  final hidden = pictureInPane.hitTestable().evaluate().isEmpty;
  expect(
    byId('film-show'),
    hidden ? findsOneWidget : findsNothing,
    reason: 'one place for the film after $after',
  );
  if (!hidden) _checkHeader(tester, after);
  return hidden;
}

/// The header of a page can arrange and close the pane, and has nothing of a
/// conversation: no search, members, files, notes or settings of a channel.
void _checkHeader(WidgetTester tester, String after) {
  final more = find.descendant(
    of: pictureInPane,
    matching: byId(ident('pane-actions', filmPane)),
  );
  final offers = <String>[
    for (final it in tester.widgetList<Hint>(
      find.descendant(
        of: pictureInPane,
        matching: find.byWidgetPredicate(
          (it) =>
              it is Hint &&
              it.key is ValueKey<String> &&
              '${it.key}'.contains('action:'),
        ),
      ),
    ))
      it.words,
    if (more.evaluate().isNotEmpty)
      for (final entry
          in tester
              .widget<PopupMenuButton<void>>(
                find.descendant(
                  of: more,
                  matching: find.byType(PopupMenuButton<void>),
                ),
              )
              .itemBuilder(tester.element(more)))
        switch (entry) {
          PopupMenuItem(child: Text(:final data?)) => data,
          _ => 'something else: $entry',
        },
  ];
  expect(
    offers.where((it) => it.startsWith('Close ')),
    hasLength(1),
    reason: 'one way to close the pane, of $offers after $after',
  );
  expect(
    offers.where((it) => !_arranges.hasMatch(it)),
    isEmpty,
    reason: 'only what arranges a pane is in its header after $after',
  );
}

final _arranges = RegExp(
  '^(Close .*|Conversations|Open beside|Cycle column width'
  r'|Stack under .*|Move to its own column)$',
);

/// The X of its pane, which a narrow one has in its menu.
Future<void> hideFilm(WidgetTester tester, String name) async {
  final cross = find.descendant(
    of: pictureInPane,
    matching: find.byKey(ValueKey('action:Close $name')),
  );
  if (cross.evaluate().isNotEmpty) return tester.tap(cross);
  await tester.tap(byId(ident('pane-actions', filmPane)));
  await tester.pumpAndSettle();
  await tester.tap(find.text('Close $name'));
  await tester.pumpAndSettle();
}

/// What a person can do to the panes, whatever is in them.
final layoutDeeds = <String, UiEvent>{
  'the pane on the left': const FocusColumn(-1),
  'the pane on the right': const FocusColumn(1),
  'the pane above': const FocusInStack(-1),
  'the pane below': const FocusInStack(1),
  'stack the next one below': const Consume(),
  'out of the stack': const Expel(),
  'the divider down': const MoveDivider(1),
  'the space above': const SwitchSpace(-1),
  'the space below': const SwitchSpace(1),
  'move the column up': const MoveColumn(-1),
  'move the column down': const MoveColumn(1),
  'the width of the film': const CycleWidth(filmPane),
  'the width of the chat': CycleWidth(generalChannel.id),
  'the film': const FocusItem(filmPane),
  'the chat': SelectChat(generalChannel.id),
  'another chat': const SelectChat('random'),
  'another chat beside': const SelectChat('random', beside: true),
  'close the chat': CloseItem(generalChannel.id),
  'back': const Navigate(Nav.back),
  'forward': const Navigate(Nav.forward),
};

/// How long a film is, unless a test says otherwise.
const filmMs = 60000;

/// A history that fails within a press leaves the key down for the next one.
Future<void> letGoOfKeys(WidgetTester tester) async {
  for (final key in HardwareKeyboard.instance.logicalKeysPressed) {
    await tester.sendKeyUpEvent(key);
  }
}

/// What a stand-in for the runner or the core was wrongly asked. The app catches
/// what they throw, so the test itself must look here.
class Wrong {
  final all = <Object>[];

  void unless(Object? actual, Object? matcher, {String? reason}) {
    try {
      expectSync(actual, matcher, reason: reason);
    } on Object catch (e) {
      all.add(e);
      rethrow;
    }
  }
}

/// One open player as the runner has it.
class FilmDeck {
  FilmDeck(
    this.id,
    this.film,
    this.lengthMs,
    this.sound,
    this.language,
    this.skip,
  );
  final int id, lengthMs;
  final Film film;
  final int? sound;
  final String? language;
  final Set<int> skip;

  /// Until it is open.
  final opening = Completer<PlayerSurface>();
  PlayerTarget? target;

  /// The newest target is reached.
  bool there = false;

  /// When it was asked for.
  int askedAt = 0;
  int _saidMs = 0, _sinceMs = 0;

  /// Where it is, also between two words of the player.
  int get positionMs =>
      min(lengthMs, _saidMs + _sinceMs * (target?.rateMilli ?? 0) ~/ 1000);
  set positionMs(int ms) {
    _saidMs = ms;
    _sinceMs = 0;
  }

  void runs(int ms) => _sinceMs += ms;

  bool stalled = false;
  bool ended = false;

  bool get moves => there && target!.playing && !ended;
}

class FilmRunner
    implements PlayerDevice, FilmDevice, LocalSound, SubtitleDevice {
  FilmRunner({this.lengthMs = filmMs});
  final int lengthMs;
  final wrong = Wrong();
  List<SubtitleTrack> subtitles = const [];
  String languages = '';
  final failures = StreamController<SubtitleFailure>.broadcast(sync: true);
  @override
  Stream<SubtitleFailure> get subtitleFailures => failures.stream;
  @override
  Future<SubtitleList> subtitleTracks(int player) async =>
      (texture: player + 1000000, tracks: subtitles, languages: languages);
  ({
    int player,
    int track,
    SubtitleSource? source,
    int offsetMs,
    int width,
    int height,
    int lift,
    int size,
    int serial,
  })?
  drawing;
  @override
  Future<void> subtitle(
    int player, {
    required int track,
    SubtitleSource? source,
    int offsetMs = 0,
    required int width,
    required int height,
    required int lift,
    required int size,
    required int serial,
  }) async {
    wrong.unless(
      decks.containsKey(player),
      isTrue,
      reason: 'live subtitle player',
    );
    drawing = (
      player: player,
      track: track,
      source: source,
      offsetMs: offsetMs,
      width: width,
      height: height,
      lift: lift,
      size: size,
      serial: serial,
    );
  }

  /// The device's clock. It stands still unless the test moves it.
  int now = 0;

  final heard = ValueNotifier((level: 100, muted: false, failed: false));
  @override
  ValueListenable<SoundLevel> get chosen => heard;
  @override
  void beginAt(int level) =>
      heard.value = (level: level, muted: false, failed: false);
  @override
  ValueListenable<SoundLevel>? get sound =>
      decks.values.any((deck) => deck.opening.isCompleted) ? heard : null;
  @override
  Future<void> volume(int level, {required bool muted}) async =>
      heard.value = (level: level, muted: muted, failed: false);

  /// Whether it keeps the screen on.
  bool awake = false;
  @override
  Future<void> keepAwake(bool on) async => awake = on;

  final said = StreamController<PlayerEvent>.broadcast(sync: true);
  final decks = <int, FilmDeck>{};
  final used = <int>{};
  var vacancy = Completer<void>();
  @override
  Future<void> get nextClose => vacancy.future;

  void freed() {
    vacancy.complete();
    vacancy = Completer();
  }

  @override
  Stream<PlayerEvent> get events => said.stream;

  @override
  Future<PlayerSurface> open(int _, String url, int _, {String? stamp}) {
    wrong.unless(url, isNull, reason: 'only films of the core are opened');
    throw const PlayerFailure('unknown');
  }

  @override
  Future<PlayerSurface> openFilm(
    int player,
    Film film,
    int revision, {
    int? sound,
    String? language,
    Set<int> skip = const {},
  }) {
    wrong.unless(used.add(player), isTrue, reason: 'a number used before');
    if (sound == null) {
      wrong.unless(decks, isEmpty, reason: 'one player outside a change');
    } else {
      wrong.unless(decks.length, lessThan(2), reason: 'two during a change');
      for (final old in decks.values) {
        wrong.unless(old.target?.playing, isFalse, reason: 'old player stands');
        wrong.unless(old.film.id, isNot(film.id), reason: 'fresh film socket');
      }
    }
    final deck = FilmDeck(player, film, lengthMs, sound, language, {...skip});
    decks[player] = deck;
    return deck.opening.future;
  }

  @override
  Future<void> target(int player, PlayerTarget target) async {
    final deck = decks[player];
    if (deck == null) throw const PlayerFailure('closed');
    wrong.unless(deck.opening.isCompleted, isTrue, reason: 'not open yet');
    wrong.unless(target.revision, greaterThan(deck.target?.revision ?? 0));
    wrong.unless(target.positionMs, inInclusiveRange(0, lengthMs));
    wrong.unless(filmSpeeds, contains(target.rateMilli));
    deck
      ..target = target
      ..askedAt = now
      ..there = false
      ..stalled = false
      ..ended = false;
  }

  @override
  Future<void> close(int player) async {
    final deck = decks.remove(player);
    if (deck != null) {
      _end(deck, 'closed');
      freed();
    }
  }

  void _end(FilmDeck deck, String kind, [String? format]) {
    if (!deck.opening.isCompleted) {
      deck.opening.completeError(PlayerFailure(kind, format: format));
    }
  }

  void breaks(FilmDeck deck, String kind, [String? format]) {
    decks.remove(deck.id);
    if (deck.opening.isCompleted) {
      said.add(PlayerBroke(deck.id, deck.target?.revision ?? 0, kind));
    }
    _end(deck, kind, format);
  }

  void say(
    FilmDeck deck,
    PlayerReport Function(
      int,
      int, {
      required int positionMs,
      required int atMs,
      int rateMilli,
      bool playing,
    })
    what, {
    int? revision,
    int? positionMs,
  }) {
    if (revision == null) deck.positionMs = deck.positionMs;
    said.add(
      what(
        deck.id,
        revision ?? deck.target!.revision,
        positionMs: positionMs ?? deck.positionMs,
        atMs: now,
        playing: deck.moves,
      ),
    );
  }
}

/// A player that does at once what it is asked, and plays on the clock of the
/// test. It takes the films of a real core.
class GoodPlayer extends FilmRunner {
  GoodPlayer(this._clock);
  final int Function() _clock;
  final _sockets = <int, void Function()>{};
  final _atEnd = <int, Timer>{};
  List<SoundTrack> tracks = const [];

  @override
  int get now => _clock();
  @override
  set now(int ms) => throw StateError('The clock of the test goes by itself.');

  @override
  Future<PlayerSurface> openFilm(
    int player,
    Film film,
    int revision, {
    int? sound,
    String? language,
    Set<int> skip = const {},
  }) {
    final opened = super.openFilm(
      player,
      film,
      revision,
      sound: sound,
      language: language,
      skip: skip,
    );
    _sockets[player] = takeFilm(film.session, film.id);
    final playable = tracks.where(
      (t) => t.playable && !skip.contains(t.number),
    );
    final ordinary = playable.where((t) => !t.commentary);
    final choices = ordinary.isEmpty ? playable : ordinary;
    final matching = choices.where((t) => t.language == language);
    final pick = matching.isEmpty ? choices : matching;
    final selected =
        sound ??
        pick.where((t) => t.isDefault).firstOrNull?.number ??
        pick.firstOrNull?.number;
    decks[player]!.opening.complete(
      PlayerSurface(
        texture: player,
        durationMs: filmMs,
        width: 640,
        height: 360,
        audio: selected == null ? 'none' : 'available',
        tracks: tracks,
        sound: selected,
        hasSubtitles: subtitles.isNotEmpty,
      ),
    );
    return opened;
  }

  @override
  Future<void> target(int player, PlayerTarget target) async {
    await super.target(player, target);
    _atEnd.remove(player)?.cancel();
    scheduleMicrotask(() {
      final deck = decks[player];
      if (deck?.target != target) return;
      deck!
        ..there = true
        ..positionMs = target.positionMs;
      say(deck, PlayerAligned.new);
      say(deck, PlayerPosition.new);
      if (!deck.moves) return;
      final left = (filmMs - target.positionMs) * 1000 ~/ target.rateMilli;
      _atEnd[player] = Timer(Duration(milliseconds: left), () {
        deck
          ..positionMs = filmMs
          ..ended = true;
        say(deck, PlayerEnded.new);
      });
    });
  }

  @override
  Future<void> close(int player) async {
    _atEnd.remove(player)?.cancel();
    await super.close(player);
    _sockets.remove(player)?.call();
  }

  @override
  void breaks(FilmDeck deck, String kind, [String? format]) {
    _atEnd.remove(deck.id)?.cancel();
    super.breaks(deck, kind, format);
    _sockets.remove(deck.id)?.call();
  }

  /// The app has ended, perhaps without a word.
  void die() {
    for (final timer in _atEnd.values) {
      timer.cancel();
    }
    _atEnd.clear();
    decks.clear();
    for (final letGo in _sockets.values) {
      letGo();
    }
    _sockets.clear();
  }
}
