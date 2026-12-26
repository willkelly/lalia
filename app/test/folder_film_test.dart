// A film of a shared folder that nobody needs to keep: the table 12.8.1 of
// doc/design/folders.md, for every state of the file and of its room.
import 'dart:async';

import 'package:flutter/foundation.dart' show TargetPlatform;
import 'package:flutter/widgets.dart' show SizedBox;
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show booleans, sampled;
import 'package:lalia/core/core.dart' show FilmStore;
import 'package:lalia/core/frb/api.dart' show FileStateDto;
import 'package:lalia/core/frb/api/folders.dart';
import 'package:lalia/core/player_device.dart';
import 'package:lalia/core/protocol.dart' show generalChannel;
import 'package:lalia/core/voice.dart';
import 'package:lalia/ui/model.dart';

import 'support/app.dart';
import 'support/film_player.dart';
import 'support/hegel.dart';
import 'support/staged_folders.dart';
import 'support/voice.dart';

class _Core extends StagedVoice with StagedFolders implements FilmStore {
  final films = <(PostedFilm, Completer<Film>)>[];

  @override
  Future<Film> film(String chat, String item, int part) {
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
    'a film of a folder is played and watched together from its details',
    (tester) async {
      final seen = <String>{};
      var run = 0;
      await checkProperty(testCases: 150, seed: 77, (tc) async {
        T pick<T>(List<T> from) => tc.draw(sampled(from));
        final (name, isFilm) = pick(const [
          ('a.mkv', true),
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
        final store = await pumpApp(
          tester,
          core: core,
          key: 'folder film ${run++}',
          player: hasPlayer ? FilmRunner() : null,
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
        await tester.tap(find.text(name));
        await tester.pumpAndSettle();
        final row = store.state.files.views[key]!.answer!.rows.single;

        // Who is where.
        final film = core.filmOf(row);
        final there = pick(const [
          <String>[],
          ['Ada'],
          ['Ada', 'Bo'],
        ]);
        final inRoom = film != null && tc.draw(booleans(p: 0.25));
        final VoiceView voice = (
          mine: inRoom ? inVoice(generalChannel.id).mine : null,
          place: null,
          film: inRoom ? film : null,
          places: const {},
          films: {
            if (film != null && there.isNotEmpty)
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
            file.ready &&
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
        shows('Watch together', plays && !inRoom && there.isEmpty);
        shows('Join', plays && !inRoom && there.isNotEmpty);
        shows('You watch this', plays && inRoom && there.isEmpty);
        if (there.isNotEmpty) {
          shows('You watch this with $names', plays && inRoom);
          shows('$names ${one ? 'watches' : 'watch'} this', plays && !inRoom);
        }
        final isHere = isOwn || file.use == FileStateDto.here;
        shows('3.4 GB to load. You join muted.', plays && !inRoom && !isHere);
        shows('You join muted.', plays && !inRoom && isHere);

        // What a press asks for. Nothing of it is kept.
        core.calls.clear();
        core.done.clear();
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
          final join = inRoom
              ? null
              : (there.isEmpty ? 'Watch together' : 'Join');
          if (join != null && tc.draw(booleans())) {
            await tester.ensureVisible(says(join));
            await tester.tap(says(join));
            await tester.pump();
            expect(
              core.done.whereType<JoinFilm>().single.film,
              film,
              reason: why,
            );
            seen.add('joined');
          } else {
            await tester.ensureVisible(says('Play'));
            await tester.tap(says('Play'));
            await tester.pump();
            expect(core.films.single.$1, film, reason: why);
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
        'ended',
      });
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );
}
