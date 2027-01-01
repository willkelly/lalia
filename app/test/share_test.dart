// A shared screen in its tile and over the whole window. What stands beside
// voice is drawn in voice_test.dart.
import 'dart:async';

import 'package:flutter/gestures.dart' show PointerDeviceKind;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:flutter/material.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show booleans, sampled;
import 'package:lalia/core/protocol.dart' show generalChannel;
import 'package:lalia/core/voice.dart';
import 'package:lalia/ui/desktop_media.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/share.dart';

import 'support/app.dart';
import 'support/hegel.dart';
import 'support/staged_folders.dart';
import 'support/voice.dart';
import 'support/voice_model.dart';

class _Core extends StagedVoice with StagedFolders {}

class _MacVoice extends StagedVoice {
  @override
  Future<List<ListedApp>?> soundApps({int? window}) =>
      fail('Only the picker knows whose window it is');
}

void main() {
  testWidgets('Only explain a relay when it limits the encoder', (
    tester,
  ) async {
    final core = _Core();
    await pumpApp(tester, core: core);
    final chat = generalChannel.id;
    core.out.add(network({chat: 'General'}));
    for (final limited in [false, true, false]) {
      core.told.add(
        viewOf(relayLimited: limited, (
          mine: (
            join: 1,
            place: chat,
            mic: Mic.off,
            opening: null,
            unheard: null,
            muted: false,
            sound: Sound.running,
            share: 'Jo watches',
            shareSound: null,
          ),
          people: const {},
          volumes: const {},
          places: const {},
          notice: null,
          way: Way.speak,
          muted: false,
        )),
      );
      await tester.pumpAndSettle();
      expect(find.textContaining('Jo watches'), findsOneWidget);
      expect(
        find.textContaining('30 pictures a second'),
        limited ? findsOneWidget : findsNothing,
      );
    }
  });

  testWidgets(
    'Mac offers each picked app once and remembers No sound for the share',
    (tester) async {
      final core = _MacVoice();
      final store = await pumpApp(tester, core: core);
      final chat = generalChannel.id;
      core.out.add(network({chat: 'General'}));
      const safari = SoundAppDto(name: 'Safari', program: 'pick-1');
      const music = SoundAppDto(name: 'Music', program: 'pick-2');
      const again = SoundAppDto(name: 'Music', program: 'pick-3');
      const books = SoundAppDto(name: 'Books', program: 'pick-4');
      const next = SoundAppDto(name: 'Safari', program: 'pick-5');
      const fresh = SoundAppDto(name: 'Safari', program: 'pick-6');

      Future<void> tell(SoundAppDto? app, {bool? plays, int? process}) async {
        final window = app == null && process == null
            ? null
            : SharedWindowDto(process: process, picked: app);
        core.told.add(
          viewOf(window: window, (
            mine: (
              join: 1,
              place: chat,
              mic: Mic.off,
              opening: null,
              unheard: null,
              muted: false,
              sound: Sound.running,
              share: 'nobody watches',
              shareSound: plays == null ? null : (app!.name, plays),
            ),
            people: const {},
            volumes: const {},
            places: const {},
            notice: null,
            way: Way.speak,
            muted: false,
          )),
        );
        await tester.pumpAndSettle();
        expect(find.text('All apps'), findsNothing);
        expect(find.textContaining('programs it starts'), findsNothing);
      }

      void chosen(SoundAppDto app, {bool on = true}) {
        final choice = core.done.single as ShareSound;
        expect(choice.app, on ? app : null);
        expect(choice.picked, app.program);
        core.done.clear();
      }

      // Remount the tile without ending the share. Exercise the trial here
      // even when the app above was built without it.
      Future<void> mount() async {
        await tester.pumpWidget(
          MaterialApp(
            key: UniqueKey(),
            home: Scaffold(
              body: ListenableBuilder(
                listenable: store,
                builder: (context, _) => ScreenTiles(
                  store: store,
                  pictures: core.pictures,
                  appSound: DesktopMedia.macFilms.appSound,
                  height: 400,
                  soundMenu: MenuController(),
                ),
              ),
            ),
          ),
        );
        await tester.pumpAndSettle();
      }

      final control = byId('voice:share sound');
      final off = find.text('No sound');
      const films =
          bool.fromEnvironment('LALIA_MAC_VOICE') &&
          bool.fromEnvironment('LALIA_MAC_FILMS');
      await tell(safari);
      if (!films) {
        expect(control, findsNothing);
        expect(core.done, isEmpty);
        await mount();
      }
      chosen(safari);
      await mount();
      await tell(safari);
      expect(core.done, isEmpty, reason: 'the choice is still on its way');
      for (final plays in [false, true]) {
        await tell(safari, plays: plays);
        expect(control, findsOneWidget);
        expect(
          find.text('Sound of Safari · includes its other windows'),
          findsOneWidget,
        );
        expect(off.hitTestable(), findsOneWidget);
        expect(find.textContaining('plays nothing'), findsNothing);
        expect(core.done, isEmpty);
      }

      await tell(music);
      chosen(music);
      await tell(music, plays: false);
      await tell(again);
      chosen(again);
      await tell(again, plays: false);
      await tester.tap(off);
      chosen(again, on: false);
      await tell(again);
      await mount();
      await tell(null);
      expect(control, findsNothing);
      await tell(books);
      await mount();
      store.dispatch(const DoVoice(ShareSound(again, picked: 'pick-3')));
      store.dispatch(const DoVoice(ShareSound(again, picked: 'pick-4')));
      expect(core.done, isEmpty, reason: 'No sound survives a repick');
      final on = find.text('Share sound of Books · includes its other windows');
      await tester.tap(on);
      chosen(books);
      await tell(books, plays: true);

      // An unproven window makes no choice. A press left over from Books
      // cannot silence the next selection either.
      await tell(null, process: 7);
      expect(control, findsNothing);
      store.dispatch(const DoVoice(ShareSound(null, picked: 'pick-4')));
      expect(core.done, isEmpty);
      await tell(next);
      chosen(next);
      await tell(next, plays: false);
      await tester.tap(off);
      chosen(next, on: false);
      // The share may end and another begin between paints.
      core.told.add(inVoice(chat));
      await tell(fresh);
      chosen(fresh);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.macOS),
  );

  testWidgets(
    'Windows offers a verified tree and All apps only by explicit choice',
    (tester) async {
      final core = StagedVoice()
        ..apps = ['Web', 'Game']
        ..ofWindow = {'Game'};
      final store = await pumpApp(
        tester,
        core: core,
        size: const Size(1280, 800),
      );
      final chat = generalChannel.id;
      core.out.add(network({chat: 'General'}));
      core.told.add(
        viewOf(window: const SharedWindowDto(process: 7), (
          mine: (
            join: 1,
            place: chat,
            mic: Mic.off,
            opening: null,
            unheard: null,
            muted: false,
            sound: Sound.running,
            share: 'nobody watches',
            shareSound: null,
          ),
          people: const {},
          volumes: const {},
          places: const {},
          notice: null,
          way: Way.speak,
          muted: false,
        )),
      );
      await tester.pumpAndSettle();
      if (!const bool.fromEnvironment('LALIA_WINDOWS_VOICE')) {
        expect(core.askedFor, isNull);
        expect(find.text('Add sound'), findsNothing);
        // Exercise the trial's consent menu even in an ordinary test run.
        await tester.pumpWidget(
          MaterialApp(
            home: Scaffold(
              body: ScreenTiles(
                store: store,
                pictures: core.pictures,
                appSound: AppCapture.tree,
                height: 400,
                soundMenu: MenuController(),
              ),
            ),
          ),
        );
        await tester.pumpAndSettle();
      }
      expect(core.askedFor, 7);
      expect(core.done, isEmpty);
      expect(find.text('No sound'), findsOneWidget);
      final game = find.text('Sound of Game and programs it starts');
      final web = find.text('Sound of Web and programs it starts');
      expect(tester.getTopLeft(game).dy, lessThan(tester.getTopLeft(web).dy));
      expect(tester.widget<Text>(game).overflow, isNot(TextOverflow.ellipsis));
      expect(
        find.text('This includes its other windows and programs it starts.'),
        findsOneWidget,
      );
      expect(
        find.text('Use headphones, or others may hear the app twice.'),
        findsOneWidget,
      );
      await tester.tap(game);
      await tester.pumpAndSettle();
      expect((core.done.single as ShareSound).app?.name, 'Game');
      expect((core.done.single as ShareSound).picked, isNull);
      core.done.clear();
      await tester.tap(find.text('Add sound'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('All apps'));
      await tester.pumpAndSettle();
      expect((core.done.single as ShareSound).app, allApps);
      core.apps = null;
      await tester.tap(find.text('Add sound'));
      await tester.pumpAndSettle();
      expect(find.text('All apps'), findsNothing);
      expect(
        find.text("Windows can't share app sound on this computer."),
        findsOneWidget,
      );
    },
    variant: TargetPlatformVariant.only(TargetPlatform.windows),
  );

  testWidgets(
    'the large view lasts as long as I watch',
    (tester) async {
      var run = 0;
      await checkProperty((tc) async {
        final core = StagedVoice();
        final store = await pumpApp(
          tester,
          key: run++,
          core: core,
          size: const Size(1000, 700),
          disposeAtEnd: false,
        );
        final chat = generalChannel.id;
        core.out.add(network({chat: 'General'}));
        void tell(Shares? jo) => core.told.add(
          viewOf((
            mine: (
              join: 1,
              place: chat,
              mic: Mic.off,
              opening: null,
              unheard: null,
              muted: false,
              sound: Sound.running,
              share: null,
              shareSound: null,
            ),
            people: {
              chat: [Person('Jo', shares: jo), const Person('Mira')],
            },
            volumes: const {},
            places: const {},
            notice: null,
            way: Way.speak,
            muted: false,
          )),
        );
        try {
          tell(tc.draw(sampled([Shares.playing, Shares.stalled])));
          await tester.pumpAndSettle();
          await tester.tap(byHint('Large view'));
          await tester.pumpAndSettle();
          final back = find.text('Back to the chat');
          expect(back, findsOneWidget);
          expect(core.staged.open_.values.toSet(), {('device Jo', BigInt.one)});

          // Bad pictures are no reason to leave it.
          final then = tc.draw(sampled(Shares.values.skip(1).toList()));
          tell(then);
          await tester.pumpAndSettle();
          expect(back, findsOneWidget);
          if (then == Shares.starting) {
            expect(find.text('Starting…').hitTestable(), findsOneWidget);
          }

          switch (tc.draw(
            sampled(['stop', 'gone', 'back', 'escape', 'leave']),
          )) {
            case 'stop':
              await tester.tap(find.text('Stop watching').hitTestable());
              expect(core.done.single, isA<StopWatching>());
              tell(Shares.offered);
            case 'gone':
              tell(null);
            case 'back':
              await tester.tap(back);
            case 'escape':
              await tester.sendKeyEvent(LogicalKeyboardKey.escape);
            case _:
              core.told.add(
                viewOf((
                  mine: null,
                  people: const {},
                  volumes: const {},
                  places: const {},
                  notice: null,
                  way: Way.speak,
                  muted: false,
                )),
              );
          }
          await tester.pumpAndSettle();
          expect(back, findsNothing);
        } finally {
          await tester.pumpWidget(const SizedBox());
          store.dispose();
        }
        await tester.pumpAndSettle();
        expect(core.staged.open_, isEmpty);
      });
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'the volume of a screen is in sight in every usual window',
    (tester) async {
      var run = 0;
      await checkProperty((tc) async {
        final core = StagedVoice();
        final size = tc.draw(
          sampled(const [Size(1920, 1080), Size(1280, 800), Size(1000, 700)]),
        );
        final store = await pumpApp(
          tester,
          key: run++,
          core: core,
          size: size,
          disposeAtEnd: false,
        );
        final chat = generalChannel.id;
        core.out.add(network({chat: 'General'}));
        // I may share a screen myself, with a sound.
        final share = tc.draw(sampled(const [null, 'nobody watches']));
        void tell(int? volume, [Shares shares = Shares.playing]) =>
            core.told.add(
              viewOf((
                mine: (
                  join: 1,
                  place: chat,
                  mic: Mic.off,
                  opening: null,
                  unheard: null,
                  muted: false,
                  sound: Sound.running,
                  share: share,
                  shareSound: share == null ? null : ('Game', true),
                ),
                people: {
                  chat: [Person('Jo', shares: shares, appVolume: volume)],
                },
                volumes: const {},
                places: const {},
                notice: null,
                way: Way.speak,
                muted: false,
              )),
            );
        try {
          // Its app is chosen before or after I begin to watch.
          if (tc.draw(booleans())) {
            tell(null);
            await tester.pumpAndSettle();
            expect(find.byType(Slider), findsNothing);
          }
          tell(100, Shares.starting);
          await tester.pumpAndSettle();
          // Its button keeps the focus when the pictures come.
          final button = tester.element(find.text('Stop watching'));
          final stop = Focus.of(button);
          for (var i = 0; i < 80 && !stop.hasPrimaryFocus; i++) {
            await tester.sendKeyEvent(LogicalKeyboardKey.tab);
            await tester.pumpAndSettle();
          }
          expect(stop.hasPrimaryFocus, isTrue, reason: 'Tab reaches it');
          tell(100);
          await tester.pumpAndSettle();
          expect(stop.hasPrimaryFocus, isTrue);
          final tiles = tester.getRect(find.byType(ScreenTiles));
          for (final it in [
            find.byType(Slider),
            find.text('Stop watching'),
            byHint('Large view'),
          ]) {
            expect(it.hitTestable(), findsOneWidget);
            final at = tester.getRect(it);
            expect(at.top, greaterThanOrEqualTo(tiles.top));
            expect(at.bottom, lessThanOrEqualTo(tiles.bottom));
          }
          final picture = tester.getRect(find.byType(Texture));
          // Beside a share of my own it may need more than there is.
          if (share == null) {
            expect(picture.bottom, lessThanOrEqualTo(tiles.bottom));
          }
          expect(picture.height, greaterThan(tiles.height / 2 - 1));
        } finally {
          await tester.pumpWidget(const SizedBox());
          store.dispose();
        }
      });
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'a window brings the sound of its app, or the list once',
    (tester) async {
      var run = 0;
      final seen = <String>{};
      // What the computer knows, what I do before it answers, and how I leave
      // the list. Each of them is sure to happen, the rest is drawn.
      Future<void> check(
        String knows,
        String early, [
        String? leave,
        bool? narrow,
      ]) => checkProperty(testCases: 6, (tc) async {
        // Something of mine that Escape ends, which I began before the list.
        final busy = const {
          'an edit',
          'a menu',
          'a form',
          'a folder',
        }.contains(leave);
        final bool slim = narrow ?? tc.draw(booleans());
        final core = _Core();
        final store = await pumpApp(
          tester,
          key: run++,
          core: core,
          size: slim ? const Size(400, 700) : const Size(1280, 800),
          disposeAtEnd: false,
        );
        final chat = generalChannel.id;
        core.out.add(network({chat: 'General'}));
        const both = {'Game', 'Web'};
        const some = [
          <String>{},
          {'Game'},
          {'Web'},
          both,
        ];
        core.apps = knows == 'anything'
            ? tc.draw(
                sampled(const [
                  null,
                  <String>[],
                  ['Game'],
                  ['Game', 'Web'],
                ]),
              )
            : const ['Game', 'Web'];
        final apps = core.apps ?? const <String>[];
        core.paused = knows == 'silence'
            ? both
            : tc.draw(sampled(knows == 'sound' ? some.sublist(0, 3) : some));
        core.ofWindow = tc.draw(
          sampled(switch (knows) {
            'its app' => some.sublist(1, 3),
            'sound' || 'silence' => const [<String>{}, both],
            _ => some,
          }),
        );
        core.serverGone = knows == 'anything' && tc.draw(booleans());
        final process = knows == 'its app'
            ? 7
            : tc.draw(sampled(const [null, 7]));
        final answer = core.asksServer = Completer();

        // What the core says, as it would.
        String? sound;
        SharedWindowDto? window;
        String? share;
        Future<void> tell() async {
          core.told.add(
            viewOf(window: window, (
              mine: (
                join: 1,
                place: chat,
                mic: Mic.off,
                opening: null,
                unheard: null,
                muted: false,
                sound: Sound.running,
                share: share,
                shareSound: sound == null ? null : (sound!, true),
              ),
              people: const {},
              volumes: const {},
              places: const {},
              notice: null,
              way: Way.speak,
              muted: false,
            )),
          );
          await tester.pumpAndSettle();
        }

        /// The deeds since the last time. The core takes each of them.
        Future<List<String?>> asked() async {
          for (final deed in core.done.cast<ShareSound>()) {
            expect(deed.picked, isNull);
          }
          final all = [
            for (final deed in core.done.cast<ShareSound>()) deed.app?.name,
          ];
          core.done.clear();
          if (all.isNotEmpty) (sound, window) = (all.last, null);
          await tell();
          return all;
        }

        final list = find.widgetWithText(MenuItemButton, 'No sound');
        final asks = find.text('Choose sound');
        Future<void> press(String button) async {
          await tester.ensureVisible(find.text(button));
          await tester.tap(find.text(button));
          await tester.pumpAndSettle();
        }

        bool inMenu() {
          final now = FocusManager.instance.primaryFocus?.context;
          return now != null && (MenuController.maybeOf(now)?.isOpen ?? false);
        }

        Future<void> goAway() async {
          core.told.add(
            viewOf((
              mine: null,
              people: const {},
              volumes: const {},
              places: const {},
              notice: null,
              way: Way.speak,
              muted: false,
            )),
          );
          await tester.pumpAndSettle();
        }

        try {
          await tell();
          // Somebody writes while the dialog of the desktop does its work.
          final text = find.byType(EditableText).last;
          await tester.tap(text);
          await tester.enterText(text, 'half');
          share = 'nobody watches';
          await tell();
          expect(list, findsNothing, reason: 'a screen opens nothing');
          // My choice may cross what the core tells of the window.
          final crossed = early == 'chooses' && tc.draw(booleans());
          if (crossed) {
            await press('Add sound');
            await tester.tap(list);
            await tester.pumpAndSettle();
            expect(core.done, hasLength(1));
          }
          window = SharedWindowDto(process: process);
          await tell();
          expect(list, findsNothing, reason: 'nothing is known yet');
          expect(core.done, hasLength(crossed ? 1 : 0));
          switch (leave) {
            case 'an edit':
              store.state.conv(chat).editing = PostEdit(
                'mine',
                draft: (text: 'new', quote: null, base: 3, extent: 3),
                seen: 'old',
              );
              store.dispatch(FocusItem(chat));
            case 'a menu':
              await tester.tap(byHint('Voice settings'));
            case 'a form':
              store.dispatch(const OpenSettings());
            case 'a folder':
              store.dispatch(const OpenFiles(allFilesPane));
              store.dispatch(const TypeInFiles(allFilesPane, on: true));
          }
          await tester.pumpAndSettle();
          expect(inMenu(), leave == 'a menu');
          final writes = FocusManager.instance.primaryFocus;
          // The core may answer my choice after the sound server has answered.
          final late = crossed || early == 'chooses' && tc.draw(booleans());
          final chooses = early == 'chooses' && !crossed;
          if (early == 'opens' || chooses) await press('Add sound');
          if (chooses) {
            if (tc.draw(booleans())) {
              await tester.tap(list);
            } else {
              await tester.sendKeyEvent(LogicalKeyboardKey.escape);
            }
            await tester.pumpAndSettle();
            if (!late) expect(await asked(), [null]);
          } else if (early == 'stops') {
            (share, window) = (null, null);
            await tell();
          }
          answer.complete();
          await tester.pumpAndSettle();
          if (!crossed) expect(core.askedFor, process);
          final own = {
            if (process != null && !core.serverGone)
              for (final app in apps)
                if (core.ofWindow.contains(app)) app,
          };
          final audible =
              !core.serverGone && apps.any((a) => !core.paused.contains(a));

          if (early == 'stops' || early == 'chooses') {
            expect(await asked(), late ? [null] : isEmpty);
            expect(list, findsNothing);
            expect(asks, findsNothing);
            return;
          }
          if (early == 'no' && own.length == 1) {
            expect(await asked(), [own.single]);
            expect(list, findsNothing);
            expect(
              find.text('Viewers hear all that ${own.single} plays'),
              findsOneWidget,
            );
            seen.add('the app of the window');
          } else if (early == 'no' && !audible) {
            expect(await asked(), [null]);
            expect(list, findsNothing);
            seen.add('nothing to hear');
          } else {
            Future<void> offered() async {
              expect(await asked(), isEmpty);
              if (slim) {
                expect(list, findsNothing, reason: 'it would hide the text');
                await press('Choose sound');
              }
              expect(list, findsOneWidget);
            }

            if (early == 'no') {
              await offered();
            } else {
              expect(await asked(), isEmpty);
              expect(list, findsOneWidget);
            }
            if (early == 'no' && !slim) {
              expect(FocusManager.instance.primaryFocus, writes);
              // The mouse passes over the list on its way.
              final mouse = await tester.createGesture(
                kind: PointerDeviceKind.mouse,
              );
              await mouse.addPointer(location: const Offset(1, 1));
              await mouse.moveTo(tester.getCenter(list));
              await tester.pumpAndSettle();
              final after = FocusManager.instance.primaryFocus;
              await mouse.removePointer();
              expect(after, writes);
              if (!busy) {
                await tester.enterText(text, 'half a text');
                await tester.pumpAndSettle();
                expect(list, findsOneWidget, reason: 'writing goes on');
              }
            }
            if (busy) {
              await tester.sendKeyEvent(LogicalKeyboardKey.escape);
              await tester.pumpAndSettle();
              expect(store.state.conv(chat).editing, null);
              expect(store.state.dialog, null);
              expect(
                store.state.files.views[allFilesPane]?.isTyping,
                isNot(true),
              );
              expect(inMenu(), false);
              expect(list, findsOneWidget, reason: 'the key was for $leave');
              expect(await asked(), isEmpty);
            }
            if (leave == 'it ends') {
              // The share, or the call with it. The next share asks again.
              window = null;
              if (tc.draw(booleans())) {
                share = null;
                await tell();
              } else {
                await goAway();
              }
              expect(list, findsNothing);
              expect(core.done, isEmpty);
              (share, window) = (
                'nobody watches',
                SharedWindowDto(process: process),
              );
              await tell();
              await offered();
            }
            final how = const {'beside', 'an app', 'none'}.contains(leave)
                ? leave
                : leave == null
                ? tc.draw(
                    sampled([
                      'escape',
                      'beside',
                      if (audible) 'an app',
                      'none',
                    ]),
                  )
                : 'escape';
            switch (how) {
              case 'escape':
                await tester.sendKeyEvent(LogicalKeyboardKey.escape);
              case 'beside':
                await tester.tapAt(const Offset(1, 1));
              case 'an app':
                await tester.tap(find.widgetWithText(MenuItemButton, 'Game'));
              case _:
                await tester.tap(list);
            }
            await tester.pumpAndSettle();
            expect(await asked(), [how == 'an app' ? 'Game' : null]);
            expect(asks, findsNothing);
            seen.add('$early, ${slim ? 'narrow' : 'wide'}: ${leave ?? how}');
          }
          // Once for a share, also if its tile goes and comes.
          await goAway();
          await tell();
          expect(list, findsNothing);
          expect(core.done, isEmpty);
        } finally {
          await tester.pumpWidget(const SizedBox());
          store.dispose();
        }
      });
      await check('its app', 'no');
      await check('silence', 'no');
      const ways = ['escape', 'beside', 'an app', 'none', 'it ends'];
      const busy = ['an edit', 'a menu', 'a form', 'a folder'];
      for (final how in ways) {
        await check('sound', 'no', how, false);
        await check('sound', 'no', how, true);
      }
      for (final how in busy) {
        await check('sound', 'no', how, false);
      }
      await check('anything', 'no');
      await check('anything', 'opens');
      for (final knows in ['its app', 'sound', 'anything']) {
        await check(knows, 'chooses');
      }
      await check('sound', 'stops');
      expect(
        seen,
        containsAll([
          'the app of the window',
          'nothing to hear',
          for (final how in ways) ...['no, wide: $how', 'no, narrow: $how'],
          for (final how in busy) 'no, wide: $how',
        ]),
      );
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  test('my share says who sees it', () {
    String words(List<String> viewers) => shareWords(
      MyShareDto(picking: false, viewers: viewers, relayLimited: false),
    );
    expect(words([]), 'You are sharing · nobody watches');
    expect(words(['Jo']), 'You are sharing · Jo watches');
    expect(words(['Jo', 'Mira']), 'You are sharing · Jo and Mira watch');
    expect(
      words(['Jo', 'Mira', 'Kim']),
      'You are sharing · Jo, Mira and Kim watch',
    );
  });
}
