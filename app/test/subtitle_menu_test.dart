import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/frb/api.dart' show FeatureDto;
import 'package:lalia/core/player_device.dart';
import 'package:lalia/core/protocol.dart' show generalChannel;
import 'package:lalia/core/subtitle_files.dart';
import 'package:lalia/core/voice.dart'
    show FilmIdDto, FilmStepDto, MyFilmDto, PostedFilm;
import 'package:lalia/ui/desktop_files.dart' show desktopPaths;
import 'package:lalia/ui/film.dart';
import 'package:lalia/ui/subtitle_choices.dart';

import 'support/app.dart';
import 'support/film_player.dart';
import 'support/fonts.dart';
import 'support/voice.dart';

class _Player extends FilmRunner {
  Completer<void>? listing;
  List<int>? liveAtRequest;

  @override
  Future<SubtitleList> subtitleTracks(int player) async {
    liveAtRequest = decks.keys.toList();
    if (listing case final wait?) await wait.future;
    return super.subtitleTracks(player);
  }
}

class _Files extends StagedVoice implements SubtitleStore {
  final names = Completer<List<SubtitleFileDto>>();
  final choices = <(int, String?)>[];
  final pairs = <List<String>>[];
  final requests = <bool>[];
  List<SubtitleStreamDto> streams = const [];
  int revision = 0;
  final news = <int, Completer<SubtitleStateDto?>>{};
  int opened = 0, closed = 0;

  @override
  SubtitleFiles subtitlesFor(PostedFilm film) {
    ++opened;
    return (
      opening: 91,
      list: () => names.future,
      choose: (number, local) {
        choices.add((number, local?.first));
        if (local != null && local.length == 2) pairs.add(local);
        return ++revision;
      },
      streams: (rev) => streams,
      pictures: (rev, wanted) {
        expect(rev, revision);
        requests.add(wanted);
        return ++revision;
      },
      next: (revision, known) {
        final answer = news[revision] = Completer<SubtitleStateDto?>();
        return answer.future;
      },
      close: () {
        ++closed;
      },
    );
  }
}

const _labels =
    'en\teng\teng\tEnglish\nfr\tfre\tfra\tFrench\npt\tpor\tpor\tPortuguese\n';

void main() {
  test('DVD streams share one read and remember their own timing', () async {
    for (final language in ['pt-BR', 'pt-PT', 'fr']) {
      final core = _Files()
        ..streams = const [
          SubtitleStreamDto(index: 2, language: 'pt'),
          SubtitleStreamDto(index: 0, language: 'pt-BR'),
          SubtitleStreamDto(index: 7, language: 'pt-BR'),
        ];
      final player = _Player()..languages = _labels;
      var choices = SubtitleChoices(
        bySound: {'ja': (language: language, hearing: false, forced: false)},
      );
      final film = MyFilm(
        name: 'Title',
        device: player,
        now: () => player.now,
        subtitleFiles: () => core.subtitlesFor(('chat', 'post', 0)),
        subtitleChoices: () => choices,
        rememberSubtitles: (changes) => choices = choices.withChanges(changes),
        open: (_) async => (
          session: 7,
          id: 1,
          size: 1000,
          drop: () {},
          gone: Completer<void>().future,
          loads: const Stream<FilmLoad>.empty(),
        ),
      );
      film.pause();
      await pumpEventQueue();
      final deck = player.decks.values.single;
      deck.opening.complete(
        PlayerSurface(
          texture: deck.id,
          width: 640,
          height: 360,
          durationMs: filmMs,
          sound: 1,
          tracks: const [SoundTrack(1, language: 'ja')],
          hasSubtitles: true,
        ),
      );
      await pumpEventQueue();
      deck.there = true;
      player.say(deck, PlayerAligned.new);
      final words = film.subtitles;
      words.layout(1, fullscreen: false, width: 640, height: 360);
      core.names.complete([
        SubtitleFileDto(name: 'Title.$language.idx', label: language),
        for (var i = 2; i <= 50; i++)
          SubtitleFileDto(name: 'Title.$i.srt', label: '$i'),
      ]);
      await pumpEventQueue();
      expect(core.choices.single, (1, null));
      expect(core.requests, isEmpty);
      core.news[1]!.complete(SubtitleStateDto.indexed);
      await pumpEventQueue();
      expect(words.tracks, hasLength(50));
      final streams = words.tracks.take(3).toList();
      expect(streams.map((t) => t.title), ['Stream 3', 'Stream 1', 'Stream 8']);
      expect(words.number, 0);
      if (language == 'fr') {
        expect(core.requests, isEmpty);
        words.choose(streams.last.number);
        final stale = core.news[2]!;
        words.choose(0);
        stale.complete(SubtitleStateDto.ready);
        await pumpEventQueue();
        expect(words.number, 0);
        words.toggle();
        expect(core.requests, [true, false, true]);
        words.choose(streams.first.number);
        expect(core.requests, hasLength(3));
      } else {
        expect(core.requests, [true]);
      }
      core.news[core.revision]!.complete(SubtitleStateDto.ready);
      await pumpEventQueue();
      final selected = language == 'pt-BR' ? 0 : 2;
      expect(player.drawing!.source!.stream, selected);
      words.setTiming(7);
      final first = words.number;
      words.choose(streams.last.number);
      expect(player.drawing!.source!.stream, 7);
      expect(words.timing, 0);
      words.setTiming(-3);
      words.toggle();
      words.toggle();
      expect(player.drawing!.offsetMs, -300);
      words.choose(first);
      expect(player.drawing!.offsetMs, 700);
      expect(core.requests, language == 'fr' ? [true, false, true] : [true]);
      expect(core.choices, hasLength(1));
      film.dispose();
      expect(player.wrong.all, isEmpty);
    }
  });

  test('subtitle timing stays with my opening through room moves', () async {
    final player = _Player()
      ..subtitles = const [SubtitleTrack(1, language: 'en')];
    MyFilmDto step(int count) => MyFilmDto(
      id: const FilmIdDto(feature: FeatureDto.chat, item: 'e1', part_: 0),
      step: FilmStepDto(
        count: BigInt.from(count),
        byHex: 'Bo',
        byName: 'Bo',
        join: BigInt.one,
        mine: false,
        playing: false,
        positionMs: 1000 * count,
        atUs: 0,
        speedMilli: count == 1 ? 500 : 2000,
      ),
      withinUs: 0,
    );
    for (var opening = 1; opening <= 2; opening++) {
      final film = RoomFilm(
        name: 'One',
        device: player,
        now: () => player.now,
        join: BigInt.from(opening),
        film: step(1),
        tell: (_) => fail('subtitle timing moved the room'),
        open: (_) async => (
          session: 7,
          id: opening,
          size: 1000,
          drop: () {},
          gone: Completer<void>().future,
          loads: const Stream<FilmLoad>.empty(),
        ),
      );
      await pumpEventQueue();
      final deck = player.decks.values.single;
      deck.opening.complete(
        PlayerSurface(
          texture: deck.id,
          width: 640,
          height: 360,
          durationMs: filmMs,
          hasSubtitles: true,
        ),
      );
      await pumpEventQueue();
      void align() {
        deck.there = true;
        player.say(deck, PlayerAligned.new);
      }

      align();
      await pumpEventQueue();
      final words = film.subtitles;
      words.layout(1, fullscreen: false, width: 640, height: 360);
      words.choose(1);
      expect(player.drawing!.offsetMs, 0);
      final first = deck.target;
      words.setTiming(-7);
      expect(player.drawing!.offsetMs, -700);
      expect(deck.target, first);
      film.told(step(2));
      align();
      final second = deck.target!;
      expect((second.positionMs, second.rateMilli), (2000, 2000));
      words.toggle();
      words.toggle();
      expect(player.drawing!.offsetMs, -700);
      expect(deck.target, second);
      film.dispose();
    }
    expect(player.wrong.all, isEmpty);
  });

  test(
    'a separate choice belongs to the film, including late answers and retry',
    () async {
      final core = _Files(), player = _Player()..languages = _labels;
      var id = 0;
      var preferences = const SubtitleChoices();
      final gone = Completer<void>();
      final film = MyFilm(
        name: 'One',
        device: player,
        now: () => player.now,
        subtitleFiles: () => core.subtitlesFor(('chat', 'post', 0)),
        subtitleChoices: () => preferences,
        rememberSubtitles: (changes) =>
            preferences = preferences.withChanges(changes),
        open: (_) async => (
          session: 7,
          id: ++id,
          size: 1000,
          drop: () {},
          gone: gone.future,
          loads: const Stream<FilmLoad>.empty(),
        ),
      );
      addTearDown(film.dispose);
      Future<FilmDeck> arrive() async {
        await pumpEventQueue();
        final deck = player.decks.values.last;
        deck.opening.complete(
          PlayerSurface(
            texture: deck.id,
            width: 640,
            height: 360,
            durationMs: filmMs,
            sound: deck.sound ?? 1,
            hasSubtitles: true,
            tracks: const [
              SoundTrack(1, language: 'ja'),
              SoundTrack(2, language: 'en'),
            ],
          ),
        );
        await pumpEventQueue();
        deck.there = true;
        player.say(deck, PlayerAligned.new);
        await pumpEventQueue();
        return deck;
      }

      film.pause();
      await arrive();
      final words = film.subtitles;
      words.layout(1, fullscreen: false, width: 640, height: 360);
      core.names.complete([
        SubtitleFileDto(name: 'One.eng.srt', label: 'eng'),
        SubtitleFileDto(name: 'One.2_French.cc.ass', label: '2_French.cc'),
        SubtitleFileDto(name: 'One.pt-BR.forced.vtt', label: 'pt-BR.forced'),
        SubtitleFileDto(name: 'One.en.fr.srt', label: 'en.fr'),
        for (var i = 5; i <= 50; i++)
          SubtitleFileDto(name: 'One.$i.srt', label: '$i'),
      ]);
      await pumpEventQueue();
      expect(core.choices, isEmpty, reason: 'listing alone cannot fetch');
      expect(words.tracks, hasLength(50));
      expect(words.tracks.take(4).map((t) => t.language), [
        'en',
        'fr',
        'pt-BR',
        null,
      ]);
      expect(words.tracks[1].hearing, isTrue);
      expect(words.tracks[2].forced, isTrue);
      words.toggle();
      expect(core.choices.single, (1, null));
      expect(words.number, 0);
      core.news[1]!.complete(SubtitleStateDto.nobodyOnline);
      await pumpEventQueue();
      expect(words.reason(101), 'Nobody else is online');
      final stale = core.news[1]!;
      words.toggle();
      expect(core.choices.last, (0, null));
      stale.complete(SubtitleStateDto.ready);
      await pumpEventQueue();
      expect(words.texture, isNull);
      words.toggle();
      expect(core.choices.last, (1, null));
      core.news[3]!.complete(SubtitleStateDto.gone);
      await pumpEventQueue();
      expect(words.failure, 'No longer shared');
      expect(film.problem, isNull);
      expect(preferences.last, isNull);
      words.choose(102);
      film.chooseSound(2);
      final listing = player.listing = Completer<void>();
      final replacement = await arrive();
      final before = player.drawing;
      core.news[4]!.complete(SubtitleStateDto.ready);
      await pumpEventQueue();
      expect(player.drawing, before);
      listing.complete();
      await pumpEventQueue();
      expect(words.number, 102);
      expect(player.drawing!.player, replacement.id);
      expect(player.drawing!.source, (opening: 91, revision: 4, stream: null));
      expect(preferences.bySound['ja']?.language, 'fr');
      final saved = preferences;
      words.setTiming(-12);
      expect(player.drawing!.offsetMs, -1200);
      expect(preferences, same(saved));
      words.toggle();
      words.toggle();
      expect(player.drawing!.offsetMs, -1200);
      player.breaks(replacement, 'unreadable');
      expect(film.phase, FilmPhase.cannotPlay);
      film.tryAgain();
      await arrive();
      expect(words.number, 102);
      expect(player.drawing!.offsetMs, -1200);
      expect(core.opened, 1);
      expect(core.choices, hasLength(4));
      final picker = Completer<List<String>?>();
      final picking = words.fromFile(() => picker.future);
      words.choose(0);
      picker.complete(['/discarded.srt']);
      await picking;
      expect(core.choices, hasLength(4));
      await words.fromFile(() async => ['/place/mine.srt']);
      expect(words.tracks, hasLength(50));
      expect(words.tracks.first.file, 'mine.srt');
      expect(core.choices.last, (0, '/place/mine.srt'));
      core.news[5]!.complete(SubtitleStateDto.ready);
      await pumpEventQueue();
      expect(words.number, 151);
      expect(player.drawing!.offsetMs, 0);
      words.setTiming(6);
      expect(player.drawing!.offsetMs, 600);
      await words.fromFile(() async => ['/place/second.vtt']);
      expect(words.tracks.where((t) => t.local).single.file, 'second.vtt');
      expect(words.texture, isNull);
      core.news[6]!.complete(SubtitleStateDto.ready);
      await pumpEventQueue();
      expect(player.drawing!.offsetMs, 0);
      await words.fromFile(() async => ['/place/mine.srt']);
      core.news[7]!.complete(SubtitleStateDto.ready);
      await pumpEventQueue();
      expect(player.drawing!.offsetMs, 600);
      words.choose(102);
      final afterClosing = Completer<List<String>?>();
      final picked = words.fromFile(() => afterClosing.future);
      gone.complete();
      await pumpEventQueue();
      expect(core.closed, 1);
      player.said.addError(const PlayerFailure('playback'));
      film.tryAgain();
      await pumpEventQueue();
      expect(film.problem, PlayerFailure.gone);
      expect(player.decks, isEmpty);
      expect(core.opened, 1);
      afterClosing.complete(['/place/third.ass']);
      await picked;
      expect(core.choices, hasLength(8));
      core.news[8]!.complete(SubtitleStateDto.ready);
      await pumpEventQueue();
      expect(words.texture, isNull);
      expect(player.wrong.all, isEmpty);
    },
  );

  testWidgets(
    'From a file works without pads and ignores a cancelled dialog',
    (tester) async {
      await tester.runAsync(loadBundledFonts);
      final core = _Files(), runner = _Player()..languages = _labels;
      final store = await pumpApp(
        tester,
        core: core,
        player: runner,
        clock: () => runner.now,
      );
      core.out.add(network({generalChannel.id: 'General'}));
      await tester.pump();
      List<String>? answer;
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        desktopPaths,
        (call) async {
          expect(call.method, 'openSubtitles');
          return answer;
        },
      );
      addTearDown(
        () => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
          desktopPaths,
          null,
        ),
      );
      store.playFilm(
        'One',
        (_) async => (
          session: 7,
          id: 1,
          size: 1000,
          drop: () {},
          gone: Completer<void>().future,
          loads: const Stream<FilmLoad>.empty(),
        ),
        of: (generalChannel.id, 'item', 0),
      );
      await tester.pump();
      final film = store.film!..pause();
      final deck = runner.decks.values.single;
      deck.opening.complete(
        PlayerSurface(
          texture: deck.id,
          width: 640,
          height: 360,
          durationMs: filmMs,
          tracks: const [SoundTrack(1, language: 'en')],
          sound: 1,
          hasSubtitles: true,
        ),
      );
      await tester.pump();
      deck.there = true;
      runner.say(deck, PlayerAligned.new);
      await tester.pumpAndSettle();
      Future<void> menu() async {
        if (byId('film-sound').evaluate().isEmpty) {
          await tester.tap(byId('film-speed'));
          await tester.pumpAndSettle();
        }
        await tester.tap(byId('film-sound'));
        await tester.pumpAndSettle();
      }

      Future<void> pick() async {
        await menu();
        await tester.tap(find.text('From a file…'));
        await tester.pumpAndSettle();
      }

      await pick();
      expect(core.choices, isEmpty);
      answer = ['/place/mine.en.srt'];
      await pick();
      expect(core.choices.single, (0, answer.single));
      core.news[1]!.complete(SubtitleStateDto.ready);
      await tester.pumpAndSettle();
      expect(runner.drawing!.source, (opening: 91, revision: 1, stream: null));
      core.names.complete([
        SubtitleFileDto(name: 'One.\u202e\n${'x' * 90}.en.srt', label: 'en'),
      ]);
      await tester.pumpAndSettle();
      expect(film.subtitles.number, 151);
      expect(store.state.channelPrefs.filmSubtitles.isEmpty, isTrue);
      await menu();
      expect(find.textContaining('mine.en.srt'), findsOneWidget);
      expect(find.textContaining('/place'), findsNothing);
      await tester.tap(byId('film-subtitle-101'));
      await tester.pumpAndSettle();
      expect(film.subtitles.texture, isNull);
      await menu();
      expect(find.textContaining('Loading · English'), findsOneWidget);
      expect(find.text('Timing'), findsNothing);
      expect(find.textContaining('\u202e'), findsNothing);
      expect(find.textContaining('x' * 81), findsNothing);
      expect(
        tester.widget<Semantics>(byId('film-subtitle-0')).properties.checked,
        isTrue,
      );
      core.news[2]!.complete(SubtitleStateDto.noRoom);
      await tester.pumpAndSettle();
      expect(find.textContaining('Not enough room'), findsOneWidget);
      core.news[2]!.complete(SubtitleStateDto.unreadable);
      await tester.pumpAndSettle();
      expect(find.textContaining('This file cannot be read ·'), findsOneWidget);
      expect(
        tester.widget<Semantics>(byId('film-subtitle-101')).properties.checked,
        isFalse,
      );
      await tester.tap(byId('film-subtitle-101'));
      await tester.pumpAndSettle();
      await menu();
      expect(find.text('Size'), findsNothing);
      expect(find.text('Timing'), findsNothing);
      core.news[3]!.complete(SubtitleStateDto.ready);
      await tester.pumpAndSettle();
      expect(film.subtitles.number, 101);
      expect(film.phase, FilmPhase.standing);
      expect(
        tester.widget<Semantics>(byId('film-subtitle-0')).properties.checked,
        isFalse,
      );
      expect(
        tester.widget<Semantics>(byId('film-subtitle-101')).properties.checked,
        isTrue,
      );
      expect(find.text('Size'), findsOneWidget);
      expect(find.text('Timing'), findsOneWidget);
      await tester.tap(find.text('Off'));
      await tester.pumpAndSettle();
      expect(film.subtitles.texture, isNull);
      await menu();
      expect(find.text('Timing'), findsNothing);
      await tester.tap(find.text('Off'));
      await tester.pumpAndSettle();
      for (final (ext, missing) in [('idx', 'sub'), ('sub', 'idx')]) {
        answer = ['/place/mine.$ext'];
        await pick();
        expect(film.subtitles.failure, contains('matching .$missing'));
      }
      answer = ['/place/other.sub', '/place/mine.idx'];
      await pick();
      core.news[core.revision]!.complete(SubtitleStateDto.unreadable);
      await tester.pumpAndSettle();
      expect(film.subtitles.failure, contains('matching .idx and .sub'));
      answer = ['/place/mine.SUB', '/place/mine.idx'];
      core.streams = const [
        SubtitleStreamDto(index: 4, language: 'fr'),
        SubtitleStreamDto(index: 3, language: 'en'),
      ];
      await pick();
      expect(core.pairs.last, ['/place/mine.idx', '/place/mine.SUB']);
      core.news[core.revision]!.complete(SubtitleStateDto.indexed);
      await tester.pumpAndSettle();
      expect(core.requests, [true]);
      core.news[core.revision]!.complete(SubtitleStateDto.gone);
      await tester.pumpAndSettle();
      expect(film.subtitles.failure, 'This file has changed. Choose it again.');
      await pick();
      core.news[core.revision]!.complete(SubtitleStateDto.indexed);
      await tester.pumpAndSettle();
      expect(core.requests, [true, true]);
      core.news[core.revision]!.complete(SubtitleStateDto.ready);
      await tester.pumpAndSettle();
      expect(runner.drawing!.source!.stream, 4);
      film.close();
      await tester.pumpAndSettle();
      expect(core.closed, 1);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'subtitles follow the pane, the fullscreen bar and C',
    (tester) async {
      await tester.runAsync(loadBundledFonts);
      final core = StagedVoice(), runner = _Player();
      final store = await pumpApp(
        tester,
        core: core,
        player: runner,
        clock: () => runner.now,
      );
      core.out.add(network({generalChannel.id: 'General'}));
      await tester.pump();
      runner.subtitles = [
        const SubtitleTrack(1, language: 'en', name: 'English'),
        const SubtitleTrack(2, language: 'en', name: 'English', hearing: true),
        const SubtitleTrack(3, language: 'ja', name: 'Japanese', forced: true),
        SubtitleTrack(4, title: 'A\n\u202eB${'c' * 100}', playable: false),
      ];
      var opening = 0;
      store.playFilm(
        'Two voices',
        (_) async => (
          session: 1,
          id: ++opening,
          size: 1000,
          drop: () {},
          gone: Completer<void>().future,
          loads: const Stream<FilmLoad>.empty(),
        ),
      );
      await tester.pump();
      final film = store.film!..pause();
      Future<FilmDeck> arrive(int? requested) async {
        final deck = runner.decks.values.last;
        expect(deck.sound, requested);
        deck.opening.complete(
          PlayerSurface(
            texture: deck.id,
            width: 640,
            height: 360,
            durationMs: filmMs,
            tracks: const [
              SoundTrack(1, language: 'ja', name: 'Japanese'),
              SoundTrack(2, language: 'en', name: 'English'),
            ],
            sound: requested ?? 1,
            hasSubtitles: true,
          ),
        );
        await tester.pump();
        deck.there = true;
        runner.say(deck, PlayerAligned.new);
        await tester.pumpAndSettle();
        return deck;
      }

      await arrive(null);
      final words = film.subtitles;
      expect(words.number, 3);
      expect(find.byType(Texture), findsNWidgets(2));
      Future<void> menu() async {
        if (byId('film-sound').evaluate().isEmpty) {
          await tester.tap(byId('film-speed'));
          await tester.pumpAndSettle();
        }
        await tester.tap(byId('film-sound'));
        await tester.pumpAndSettle();
      }

      Future<void> tap(String id) async {
        await tester.ensureVisible(byId(id));
        await tester.pumpAndSettle();
        await tester.tap(byId(id));
        await tester.pumpAndSettle();
      }

      void checkSize() {
        final size = tester.getSize(
          find.byKey(const ValueKey('film-frame')).last,
        );
        final ratio = tester.view.devicePixelRatio;
        expect(runner.drawing!.width, (size.width * ratio).round());
        expect(runner.drawing!.height, (size.height * ratio).round());
      }

      checkSize();
      await menu();
      await tap('film-sound-2');
      expect(words.number, 3, reason: 'the Japanese picture is still here');
      await arrive(2);
      expect(words.number, 0, reason: 'no foreign parts for English');
      await menu();
      await tap('film-sound-1');
      await arrive(1);
      expect(words.number, 3, reason: 'foreign parts for Japanese again');
      expect(store.state.channelPrefs.filmSubtitles.isEmpty, isTrue);
      final focus = pictureKeys(tester)..requestFocus();
      await tester.pump();
      await menu();
      expect(find.text('Subtitles'), findsOneWidget);
      expect(find.textContaining('foreign parts only'), findsOneWidget);
      expect(find.textContaining('\u202e'), findsNothing);
      await tap('film-subtitle-2');
      expect(words.number, 2);
      final earlier = runner.drawing!;
      words.setTiming(7);
      runner.failures.add((player: earlier.player, serial: earlier.serial));
      await tester.pumpAndSettle();
      expect(words.number, 2);
      expect(runner.drawing!.offsetMs, 700);
      expect(focus.hasPrimaryFocus, isTrue);
      await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
      await tester.sendKeyEvent(LogicalKeyboardKey.keyC);
      await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
      await tester.pumpAndSettle();
      expect(words.number, 2, reason: 'Shift+C leaves subtitles alone');
      await tester.sendKeyEvent(LogicalKeyboardKey.keyC);
      await tester.pumpAndSettle();
      expect(find.byType(Texture), findsOneWidget);
      expect(words.number, 0);
      await tester.sendKeyEvent(LogicalKeyboardKey.keyC);
      await tester.pumpAndSettle();
      expect(words.number, 2);
      expect(runner.drawing!.offsetMs, 700);
      await menu();
      await tap('film-sound-2');
      expect(runner.decks, hasLength(2));
      expect(words.number, 2);
      final old = runner.drawing;
      final listing = runner.listing = Completer<void>();
      final deck = await arrive(2);
      expect(runner.liveAtRequest, [deck.id], reason: 'close before listing');
      expect(runner.decks, hasLength(1));
      expect(find.byType(Texture), findsOneWidget);
      tester.view.physicalSize = const Size(740, 1200);
      tester.view.devicePixelRatio = 2;
      await tester.pumpAndSettle();
      expect(runner.drawing, old, reason: 'no drawing before the list');
      listing.complete();
      await tester.pumpAndSettle();
      expect(words.failed, isFalse);
      expect(words.number, 2);
      expect(runner.drawing!.player, deck.id);
      expect(runner.drawing!.track, 2);
      expect(runner.drawing!.offsetMs, 700);
      expect(find.byType(Texture), findsNWidgets(2));
      checkSize();
      final target = deck.target;
      // Exercise wider labels with the public face at 120%.
      tester.platformDispatcher.textScaleFactorTestValue = 1.2;
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      await tester.pumpAndSettle();
      await menu();
      await tester.ensureVisible(byId('film-subtitle-size-200'));
      await tester.pumpAndSettle();
      await tester.runAsync(() => picture(tester, 'subtitle-sizes'));
      final row = tester.getCenter(find.text('Size')).dy;
      for (final size in [75, 100, 125, 200, 150]) {
        final button = byId('film-subtitle-size-$size');
        expect(tester.getCenter(button).dy, row, reason: '$size%');
        expect(button.hitTestable(), findsOneWidget);
        await tester.tap(button);
        await tester.pumpAndSettle();
        expect(runner.drawing!.size, size);
        expect(runner.drawing!.offsetMs, 700);
      }
      Future<void> adjust(int step, int tenths, String text) async {
        await tap('film-subtitle-timing-$step');
        expect(runner.drawing!.offsetMs, tenths * 100);
        expect(find.text(text), findsOneWidget);
        expect(deck.target, target);
        expect(film.phase, FilmPhase.standing);
      }

      await adjust(-10, -3, '−0.3 s');
      await adjust(-1, -4, '−0.4 s');
      await adjust(1, -3, '−0.3 s');
      await adjust(10, 7, '+0.7 s');
      words.setTiming(599);
      await adjust(10, 600, '+60.0 s');
      words.setTiming(-599);
      await adjust(-10, -600, '−60.0 s');
      await adjust(0, 0, '0.0 s');
      await adjust(10, 10, '+1.0 s');
      expect(find.text('Subtitles'), findsOneWidget);
      await tap('film-subtitle-1');
      tester.platformDispatcher.clearTextScaleFactorTestValue();
      expect(words.number, 1);
      expect(runner.drawing!.offsetMs, 0);
      words.choose(2);
      expect(runner.drawing!.offsetMs, 1000);
      tester.view.physicalSize = const Size(1920, 1080);
      await tester.pumpAndSettle();
      await tap('watch-fullscreen');
      checkSize();
      expect(runner.drawing!.lift, greaterThan(0));
      expect(deck.target, target, reason: 'no motion or sound change');
      final last = runner.drawing!;
      runner.failures.add((player: deck.id, serial: last.serial));
      await tester.pumpAndSettle();
      expect(words.texture, isNull);
      expect(film.phase, FilmPhase.standing);
      await menu();
      expect(find.text('These subtitles cannot be shown.'), findsWidgets);
      await tap('film-subtitle-0');
      expect(film.problem, isNull);
      film.close();
      await tester.pumpAndSettle();
      expect(runner.wrong.all, isEmpty);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );
}
