// A film of a shared folder that nobody needs to keep: the table 12.8.1 of
// doc/design/folders.md, for every state of the file and of its room.
import 'dart:async';

import 'package:flutter/material.dart'
    show Focus, Icon, PopupMenuButton, Size, SizedBox, VoidCallback;
import 'package:flutter/services.dart' show LogicalKeyboardKey, TargetPlatform;
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show booleans, sampled;
import 'package:lalia/core/core.dart' show FilmStore;
import 'package:lalia/core/frb/api.dart' show FileStateDto;
import 'package:lalia/core/frb/api/folders.dart';
import 'package:lalia/core/player_device.dart';
import 'package:lalia/core/protocol.dart' show generalChannel;
import 'package:lalia/core/voice.dart';
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/message_file.dart' show FileName;
import 'package:lalia/ui/model.dart';

import 'support/app.dart';
import 'support/film_player.dart';
import 'support/hegel.dart';
import 'support/staged_folders.dart';
import 'support/voice.dart';

class _Core extends StagedVoice with StagedFolders implements FilmStore {
  final films = <(PostedFilm, Completer<Film>)>[];

  @override
  Future<Film> film(String chat, String item, int part, Future<void> closed) {
    final answer = Completer<Film>();
    films.add(((chat, item, part), answer));
    return answer.future;
  }
}

VoicePersonDto _person(String name) => VoicePersonDto(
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
);

void main() {
  testWidgets(
    'changing sound after a wait keeps the first hash',
    (tester) async {
      final file = StagedFile('In/a.mkv', ready: false);
      final folder = StagedFolder('s0', files: [file]);
      final core = _Core()..shares.add(folder);
      final runner = FilmRunner();
      final store = await pumpApp(tester, core: core, player: runner);
      core.out.add(network({generalChannel.id: 'General'}));
      core.change(() {});
      await tester.pump();
      const key = 'files:s0/In';
      store.dispatch(OpenFiles(key));
      await tester.pumpAndSettle();
      FolderFileDto row() => store.state.files.views[key]!.answer!.rows.single;
      store.playIn(row());
      expect(core.waited, hasLength(1));
      core.newList(folder, () => file.ready = true);
      await tester.pump();
      final (first, answer) = core.films.single;
      answer.complete((
        session: 1,
        id: 1,
        size: file.size,
        drop: () {},
        gone: Completer<void>().future,
        loads: const Stream<FilmLoad>.empty(),
      ));
      await tester.pump();
      runner.decks.values.single.opening.complete(
        const PlayerSurface(
          texture: 1,
          durationMs: filmMs,
          width: 640,
          height: 360,
          tracks: [SoundTrack(1), SoundTrack(2)],
          sound: 1,
        ),
      );
      await tester.pump();
      core.newList(folder, () => file.content = 'replacement');
      await tester.pump();
      expect(core.filmOf(row()), isNot(first));
      store.film!.chooseSound(2);
      await tester.pump();
      expect(core.films.map((f) => f.$1), [first, first]);
      expect(core.calls.where((c) => c.startsWith('wait ')), hasLength(1));
      store.closeFilm();
      await tester.pumpAndSettle();
      expect(runner.wrong.all, isEmpty);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'the owner hears why Watch together ended',
    (tester) async {
      final core = _Core()
        ..can = const FoldersCanDto(
          share: true,
          load: true,
          follow: true,
          watch: true,
        )
        ..shares.add(
          StagedFolder(
            's0',
            name: 'Films',
            device: 'Me',
            mine: true,
            own: OwnFolderDto(
              place: '/home/me/Films',
              lookedMs: 0,
              look: LookDto.quiet,
              found: BigInt.one,
              unread: BigInt.one,
              written: const [],
              silent: false,
            ),
            files: [StagedFile('In/a.mkv', size: 40000, ready: false)],
          ),
        );
      final store = await pumpApp(
        tester,
        core: core,
        player: FilmRunner(),
        size: const Size(1600, 860),
      );
      core.out.add(network({generalChannel.id: 'General'}));
      core.change(() {});
      await tester.pump();
      store.dispatch(OpenFiles('files:s0/In'));
      await tester.pumpAndSettle();
      await tester.tap(find.byType(FileName));
      core.told.add(inVoice(generalChannel.id));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Watch together'));
      await tester.pumpAndSettle();
      expect(find.text('Not ready yet, asked for'), findsWidgets);
      const reason = 'This file could not be read.';
      final wait = core.waited.single;
      core.change(() => core.waited.remove(wait));
      wait.$2.completeError(reason);
      await tester.pumpAndSettle();
      expect(find.text(reason), findsOneWidget);
      expect(find.text('Not ready yet, asked for'), findsNothing);
      expect(core.done.whereType<JoinFilm>(), isEmpty);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'a film of a folder is played and watched together from its details and its line',
    (tester) async {
      final seen = <String>{};
      var run = 0;
      await checkProperty(testCases: 300, seed: 77, (tc) async {
        T pick<T>(List<T> from) => tc.draw(sampled(from));
        final (name, isFilm) = pick(const [
          ('a.mkv', true),
          ('Clip.M2TS', true),
          ('Camera.mts', true),
          ('Clip.m2ts.txt', false),
          ('Trip.MP4', true),
          ('notes.pdf', false),
          ('song.flac', false),
          ('mp4', false),
        ]);
        final file = StagedFile(
          'In/$name',
          size: 3700000000,
          ready: tc.draw(booleans(p: 0.8)),
          newer: tc.draw(booleans(p: 0.1)),
          change: pick(const [
            null,
            null,
            FileChangeDto.added,
            FileChangeDto.changed,
            FileChangeDto.gone,
          ]),
          use: pick(const [
            null,
            null,
            FileStateDto.here,
            FileStateDto.fetching,
          ]),
        );
        // What is new comes from others.
        final mine =
            file.change != FileChangeDto.gone && tc.draw(booleans(p: 0.4));
        // Else it lies on another computer of mine.
        final isOwn = mine && tc.draw(booleans());
        final core = _Core();
        final watch = tc.draw(booleans(p: 0.85));
        final hasPlayer = tc.draw(booleans(p: 0.85));
        core
          ..can = FoldersCanDto(
            share: true,
            load: true,
            follow: true,
            watch: watch,
          )
          ..shares.add(
            StagedFolder(
              's0',
              name: 'Films',
              device: 'Mira',
              mine: mine,
              own: isOwn
                  ? OwnFolderDto(
                      place: '/home/me/Films',
                      lookedMs: 0,
                      look: LookDto.quiet,
                      found: BigInt.zero,
                      unread: BigInt.zero,
                      written: const [],
                      silent: false,
                    )
                  : null,
              files: [file],
            ),
          );
        final width = pick(const <double>[1600, 1000, 420]);
        final isWide = width == 1600;
        final store = await pumpApp(
          tester,
          core: core,
          key: 'folder film ${run++}',
          player: hasPlayer ? FilmRunner() : null,
          size: Size(width, 860),
          disposeAtEnd: false,
        );
        core.out.add(network({generalChannel.id: 'General'}));
        core.change(() {});
        await tester.pump();
        // Only there does one see what somebody took away.
        final key = file.change == FileChangeDto.gone
            ? 'files:new'
            : 'files:s0/In';
        store.dispatch(OpenFiles(key));
        await tester.pumpAndSettle();
        // Its middle can be missing where the line is narrow.
        await tester.tap(find.byType(FileName));
        await tester.pumpAndSettle();
        final row = store.state.files.views[key]!.answer!.rows.single;

        // Who is where.
        final film = core.filmOf(row);
        final there = pick(const [
          <String>[],
          ['Ada'],
          ['Ada', 'Bo'],
        ]);
        // One that is not read plays only here, alone.
        final alone = isOwn && !file.ready;
        final inRoom = film != null && !alone && tc.draw(booleans(p: 0.25));
        final VoiceView voice = (
          mine: inRoom ? inVoice(generalChannel.id).mine : null,
          place: null,
          film: inRoom ? film : null,
          places: const {},
          films: {
            if (film != null && !alone && there.isNotEmpty)
              film: [for (final name in there) _person(name)],
          },
          filmNames: {?film: name},
          notice: null,
          way: VoiceWayDto.speak,
          muted: true,
          hasWorker: true,
        );
        core.told.add(voice);
        await tester.pumpAndSettle();

        // The table.
        final plays =
            watch &&
            hasPlayer &&
            isFilm &&
            !file.newer &&
            file.change != FileChangeDto.gone;
        final details = byId('files-details');
        Finder says(String text) =>
            find.descendant(of: details, matching: find.text(text));
        final why =
            '$name ready ${file.ready} newer ${file.newer} '
            '${file.change} ${file.use} mine $mine own $isOwn watch $watch '
            'player $hasPlayer in $inRoom there $there';
        void shows(String text, bool really) {
          expect(
            says(text),
            really ? findsOneWidget : findsNothing,
            reason: '"$text", $why',
          );
          if (really) seen.add(text);
        }

        final names = there.join(' and ');
        final one = there.length == 1;
        shows('Play', plays);
        final together = plays && file.ready;
        if (plays && alone) seen.add('played before it is read');
        shows(
          'Watch together',
          plays && !inRoom && (!file.ready || there.isEmpty),
        );
        shows('Join', together && !inRoom && there.isNotEmpty);
        shows('You watch this', plays && inRoom && there.isEmpty);
        if (there.isNotEmpty) {
          shows('You watch this with $names', plays && inRoom);
          shows(
            '$names ${one ? 'watches' : 'watch'} this',
            together && !inRoom,
          );
        }
        final isHere = isOwn || file.use == FileStateDto.here;
        shows(
          '3.4 GB to load. You join muted.',
          together && !inRoom && !isHere,
        );
        shows('You join muted.', together && !inRoom && isHere);

        // Its line has the same ways in, as two buttons or in a menu.
        final join = inRoom
            ? null
            : (!file.ready || there.isEmpty ? 'Watch together' : 'Join');
        final onLine = tc.draw(booleans());
        Finder line(Finder what) => find.descendant(
          of: byId(ident('files-row', 's0', 'In/$name')),
          matching: what,
        );
        final play = line(byHint(RegExp('^Play ${RegExp.escape(name)}')));
        final joinButton = line(byHint('$join, $name'));
        final menu = line(find.byType(PopupMenuButton<VoidCallback>));
        if (onLine) {
          store.dispatch(CloseDetails(key));
          await tester.pumpAndSettle();
          final isMenu = menu.evaluate().isNotEmpty;
          expect(isMenu, plays && join != null && !isWide, reason: why);
          expect(
            [play.evaluate().length, joinButton.evaluate().length],
            [
              plays && !isMenu ? 1 : 0,
              plays && !isMenu && join != null ? 1 : 0,
            ],
            reason: why,
          );
          if (plays) seen.add(isMenu ? 'a menu' : 'buttons');
        }
        Future<void> press(String label) async {
          if (!onLine) {
            await tester.ensureVisible(says(label));
            await tester.tap(says(label));
          } else if (menu.evaluate().isEmpty) {
            await click(tester, label == 'Play' ? play : joinButton);
          } else {
            // By the keyboard: into the line, and past its tick.
            await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
            await tester.pumpAndSettle();
            for (var n = 0; n < 4; n++) {
              await tester.sendKeyEvent(LogicalKeyboardKey.tab);
              await tester.pumpAndSettle();
              if (Focus.of(
                tester.element(
                  find.descendant(of: menu, matching: find.byType(Icon)),
                ),
              ).hasFocus) {
                break;
              }
            }
            await tester.sendKeyEvent(LogicalKeyboardKey.enter);
            await tester.pumpAndSettle();
            await click(tester, find.text(label).last);
            seen.add('$label in the menu');
          }
          await tester.pump();
        }

        // What a press asks for. Nothing of it is kept.
        core.calls.clear();
        core.done.clear();
        if (!onLine && !file.ready && !isOwn && file.canGet) {
          await tester.ensureVisible(says('Get it'));
          await tester.tap(says('Get it'));
          await tester.pumpAndSettle();
          expect(core.getsLater, contains(('s0', file.path)));
          expect(says('Not ready yet, asked for'), findsOneWidget);
          await tester.tap(says('Cancel'));
          await tester.pumpAndSettle();
          expect(core.getsLater, isEmpty);
          core.calls.clear();
        }
        if (inRoom && tc.draw(booleans())) {
          // The folder ends, or the film leaves it, while I am in its room.
          core.told.add((
            mine: null,
            place: null,
            film: null,
            places: const {},
            films: const {},
            filmNames: const {},
            notice: VoiceNoticeDto(
              number: BigInt.one,
              kind: VoiceNoticeKindDto.filmUnshared,
            ),
            way: VoiceWayDto.speak,
            muted: true,
            hasWorker: true,
          ));
          await tester.pumpAndSettle();
          expect(
            find.text('This film is no longer shared.'),
            findsOneWidget,
            reason: why,
          );
          seen.add('ended');
        } else if (plays) {
          Future<void> finishReading() async {
            expect(core.waited, hasLength(1), reason: why);
            expect(core.done.whereType<JoinFilm>(), isEmpty);
            expect(core.films, isEmpty);
            core.newList(core.shares.single, () => file.ready = true);
            await tester.pump();
          }

          if (join != null && tc.draw(booleans())) {
            await press(join);
            if (!file.ready) await finishReading();
            expect(
              core.done.whereType<JoinFilm>().single.film,
              core.filmOf(store.state.files.views[key]!.answer!.rows.single),
              reason: why,
            );
            seen.add('joined');
          } else {
            await press('Play');
            if (film == null) {
              // The hash is on its way back as this player closes. An
              // answer for it must not start a second fetch on reopen.
              final old = core.waited.single;
              core.change(() => core.waited.remove(old));
              store.closeFilm();
              store.playIn(row);
              old.$2.complete((generalChannel.id, 'old', 0));
              await tester.pump();
              await finishReading();
            }
            expect(
              core.films.single.$1,
              film ??
                  core.filmOf(
                    store.state.files.views[key]!.answer!.rows.single,
                  ),
              reason: why,
            );
            expect(store.film!.name, name);
            expect(store.state.isOpen(filmPane), isTrue, reason: why);
            core.films.single.$2.completeError(
              const PlayerFailure(PlayerFailure.gone),
            );
            await tester.pumpAndSettle();
            expect(
              find.text('This film is no longer shared.'),
              findsOneWidget,
              reason: why,
            );
            seen.add('played');
          }
          expect(
            core.calls.where((call) => call.startsWith('get')),
            isEmpty,
            reason: why,
          );
        }
        await tester.pumpWidget(const SizedBox());
        // Run the focus timer left by the last frame, even on the last draw.
        await tester.pump(Duration.zero);
        store.dispose();
      });
      expect(seen, {
        'Play',
        'Watch together',
        'Join',
        'You watch this',
        'You watch this with Ada',
        'You watch this with Ada and Bo',
        'Ada watches this',
        'Ada and Bo watch this',
        '3.4 GB to load. You join muted.',
        'You join muted.',
        'joined',
        'played',
        'played before it is read',
        'ended',
        'a menu',
        'buttons',
        'Play in the menu',
        'Watch together in the menu',
        'Join in the menu',
      });
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );
}
