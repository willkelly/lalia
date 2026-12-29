import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/player_device.dart';
import 'package:lalia/core/protocol.dart' show generalChannel;
import 'package:lalia/ui/film.dart';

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

void main() {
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
      }
      expect(find.text('Subtitles'), findsOneWidget);
      await tap('film-subtitle-1');
      tester.platformDispatcher.clearTextScaleFactorTestValue();
      expect(words.number, 1);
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
