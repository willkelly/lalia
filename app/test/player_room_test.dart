// The player's picture in the room (`lib/ui/room.dart`): its shape at
// any width and text size, and that it takes nothing from the keyboard.

import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/store.dart';
import 'package:lalia/ui/watch.dart';

import 'support/app.dart';
import 'support/player.dart';

/// The app on a real core with a player, in a room whose file is here.
Future<(Store, Staged, FakePlayer, List<int>)> pumpRoom(
  WidgetTester tester, {
  Size size = const Size(1280, 800),
  Map<String, Object?>? watch,
  bool here = true,
}) async {
  tester.view.devicePixelRatio = 1;
  tester.view.physicalSize = size;
  addTearDown(tester.view.reset);
  final clock = [1000];
  final core = Staged();
  final device = FakePlayer(Pipeline(() => clock[0]));
  final store = Store(
    core,
    clientId: 't',
    clock: () => clock[0],
    player: device,
  );
  addTearDown(store.dispose);
  core.show(
    watch: watch ?? roomJson(status: 'in_sync', playing: true),
    files: [fileJson(here: here)],
  );
  await tester.pumpWidget(LaliaApp(store: store));
  store.watching(const PanelOpened());
  await tester.pump();
  return (store, core, device, clock);
}

/// The core says where the file is and the player opens it.
Future<void> open(
  WidgetTester tester,
  Staged core,
  FakePlayer device, {
  int width = 1920,
  int height = 1080,
  String? audio,
}) async {
  core.show(seq: core.asked('file').last.$2, path: secretPath);
  device.finish(width: width, height: height, audio: audio);
  await tester.pump();
  await tester.pump();
}

void main() {
  for (final size in const [Size(320, 640), Size(700, 600), Size(1280, 800)]) {
    for (final (width, height) in const [
      (1920, 1080),
      (640, 480),
      (500, 1000),
    ]) {
      testWidgets('a picture $width by $height keeps its shape within the '
          'surface, ${size.width.round()} wide at twice the text size', (
        tester,
      ) async {
        final handle = tester.ensureSemantics();
        tester.platformDispatcher.textScaleFactorTestValue = 2.0;
        addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
        final (_, core, device, _) = await pumpRoom(tester, size: size);
        // Until there is a player the surface is what it always was.
        expect(find.byType(Texture), findsNothing);
        expect(find.byKey(const ValueKey('watch-time')), findsOneWidget);
        await open(
          tester,
          core,
          device,
          width: width,
          height: height,
          audio: 'silent',
        );
        expect(tester.takeException(), isNull);
        final picture = tester.getRect(find.byType(Texture));
        final surface = tester.getRect(byId('watch-surface'));
        final room = tester.getRect(byId('watch'));
        expect(tester.widget<Texture>(find.byType(Texture)).textureId, 7);
        expect(picture.width / picture.height, closeTo(width / height, 0.02));
        // Letterboxed: all of it within the surface, touching two sides.
        expect(surface.contains(picture.topLeft), isTrue);
        expect(
          surface.contains(picture.bottomRight - const Offset(1, 1)),
          isTrue,
        );
        expect(
          (picture.width - surface.width).abs() < 5 ||
              (picture.height - surface.height).abs() < 5,
          isTrue,
        );
        expect(surface.left, greaterThanOrEqualTo(room.left));
        expect(surface.right, lessThanOrEqualTo(room.right));
        // What is said under it is whole too.
        final sound = tester.getRect(byId('watch-player-sound'));
        expect(sound.left, greaterThanOrEqualTo(room.left));
        expect(sound.right, lessThanOrEqualTo(room.right));
        // The time is still shown, whole.
        final time = tester.getRect(find.byKey(const ValueKey('watch-time')));
        expect(surface.contains(time.topLeft), isTrue);
        expect(surface.contains(time.bottomRight - const Offset(1, 1)), isTrue);
        handle.dispose();
      });
    }
  }

  testWidgets('typing stays in the composer while the player opens, plays, '
      'stalls, drifts, ends and breaks', (tester) async {
    final (store, core, device, clock) = await pumpRoom(tester);
    var typed = '';
    Future<void> type(String why) async {
      await tester.pump();
      expect(tester.takeException(), isNull, reason: why);
      expect(typingIn(tester), ['#general'], reason: why);
      typed += 'a';
      tester.testTextInput.enterText(typed);
      await tester.pump();
      expect(store.state.conv('#general').draft, typed, reason: why);
    }

    await type('loading');
    await open(tester, core, device);
    await type('opened');
    expect(find.byType(CircularProgressIndicator), findsOneWidget);
    device.say(device.pipe.align());
    await type('playing');
    expect(find.byType(CircularProgressIndicator), findsNothing);
    await tester.tap(find.byType(Texture));
    await tester.pump(kDoubleTapTimeout);
    await type('the picture clicked');
    clock[0] += 2000;
    device.say(device.pipe.stall());
    await type('stalled');
    expect(find.byType(CircularProgressIndicator), findsOneWidget);
    device.say(device.pipe.resume());
    device.say(device.pipe.position());
    await type('drift corrected');
    device.say(device.pipe.align());
    device.say(device.pipe.end());
    await type('ended');
    device.say(device.pipe.fail());
    await type('broken');
    // The picture goes with its player, and the file is opened again.
    expect(find.byType(Texture), findsNothing);
    expect(textIn('watch-player', 'Loading…'), findsOneWidget);
    await open(tester, core, device, audio: 'silent');
    await type('opened again');
    expect(find.byType(Texture), findsOneWidget);
    expect(
      textIn('watch-player-sound', 'No sound on this device'),
      findsOneWidget,
    );
    device.say(device.pipe.align());
    device.say(device.pipe.fail());
    await type('broken again');
    expect(find.byType(Texture), findsNothing);
    expect(byId('watch-player-sound'), findsNothing);
    // The room still counts this device as in sync; it does not say so
    // of itself.
    expect(
      textIn(
        'watch-banner',
        'Not playable on this device: playback failed. The others are not '
            'told that it is in sync.',
      ),
      findsOneWidget,
    );
    expect(
      textIn('watch-status', 'Syncing · 2 watching · Mira is hosting'),
      findsOneWidget,
    );
    // Asked for, it is tried once more; and the way out is still there.
    await tester.tap(byId('watch-player-retry'));
    await type('tried again');
    expect(textIn('watch-player', 'Loading…'), findsOneWidget);
    expect(device.pipe.calls.where((c) => c.$1 == 'open').length, 2);
    expect(byId('watch-action:leave'), findsOneWidget);
    expect(typed.length, 11);
  });

  testWidgets('"Try again" is in no frame of a seek that lands; "Reload this '
      'video" is always there, and nothing moves when the first comes', (
    tester,
  ) async {
    final (_, core, device, clock) = await pumpRoom(tester);
    Finder button(String text) => find.widgetWithText(OutlinedButton, text);
    final seen = <String>[];
    // "Try again" is neither seen, nor said, nor to be pressed.
    void quiet(String why) {
      seen.add(why);
      expect(tester.takeException(), isNull, reason: why);
      expect(byId('watch-player-retry'), findsNothing, reason: why);
      expect(button('Try again').hitTestable(), findsNothing, reason: why);
      for (final b in tester.widgetList<OutlinedButton>(button('Try again'))) {
        expect(b.enabled, isFalse, reason: why);
      }
    }

    Future<void> seekTo(int ms, int n) async {
      clock[0] += 1000;
      core.show(
        watch: roomJson(
          status: 'in_sync',
          token: 't$n',
          playing: true,
          groupMs: ms,
          asOfMs: n,
        ),
      );
      await tester.pump();
    }

    quiet('loading');
    core.show(seq: core.asked('file').last.$2, path: secretPath);
    await tester.pump();
    quiet('opening');
    device.finish();
    await tester.pump();
    quiet('opened');
    await tester.pump();
    quiet('aimed');
    // The room counts this device as in sync; until its player says it
    // is in place, it does not say so of itself.
    expect(
      textIn('watch-status', 'Syncing · 2 watching · Mira is hosting'),
      findsOneWidget,
    );
    device.say(device.pipe.align());
    await tester.pump();
    quiet('in place');
    expect(
      textIn('watch-status', 'In sync · 2 watching · Mira is hosting'),
      findsOneWidget,
    );
    var reload = tester.getRect(byId('watch-player-reload'));
    device.say(device.pipe.position());
    await tester.pump();
    quiet('playing');
    await seekTo(30000, 2);
    quiet('seeking');
    await tester.pump(const Duration(seconds: 1));
    quiet('still seeking');
    device.say(device.pipe.align());
    await tester.pump();
    quiet('landed');
    expect(tester.getRect(byId('watch-player-reload')), reload);

    // A target that is never answered: nothing to say of it but
    // "Reload this video", which is there to press, as is the way out.
    await seekTo(40000, 3);
    // (Not so long that the film is over, which is said above it.)
    clock[0] += 5000;
    await tester.pump(const Duration(minutes: 10));
    quiet('never answered');
    expect(find.byType(CircularProgressIndicator), findsOneWidget);
    expect(
      tester.widget<OutlinedButton>(button('Reload this video')).enabled,
      isTrue,
    );
    expect(byId('watch-action:leave'), findsOneWidget);
    expect(typingIn(tester), ['#general']);
    expect(
      textIn('watch-status', 'Syncing · 2 watching · Mira is hosting'),
      findsOneWidget,
    );
    reload = tester.getRect(byId('watch-player-reload'));
    final surface = tester.getRect(byId('watch-surface'));

    // It says something else of that target than that it reached it:
    // now there is "Try again", where room was kept for it.
    device.say(device.pipe.position());
    await tester.pump();
    expect(byId('watch-player-retry'), findsOneWidget);
    expect(button('Try again').hitTestable(), findsOneWidget);
    expect(tester.getRect(byId('watch-player-reload')), reload);
    expect(tester.getRect(byId('watch-surface')), surface);
    expect(typingIn(tester), ['#general']);
    await tester.tap(byId('watch-player-retry'));
    await tester.pump();
    expect(device.pipe.calls.last.$1, 'close');
    expect(core.asked('file').length, 2);
    // Opening, it can be given up and begun again.
    core.show(seq: core.asked('file').last.$2, path: secretPath);
    await tester.pump();
    quiet('opening again');
    await tester.tap(byId('watch-player-reload'));
    await tester.pump();
    expect(device.pipe.calls.last.$1, 'close');
    expect(core.asked('file').length, 3);
    expect(typingIn(tester), ['#general']);
    expect(seen.length, 11);
  });

  testWidgets('while syncing the banner says why the others are not told', (
    tester,
  ) async {
    final (store, core, device, _) = await pumpRoom(tester, watch: roomJson());
    expect(textIn('watch-banner', 'Syncing to the group…'), findsOneWidget);
    core.show(seq: core.asked('file').last.$2, path: secretPath);
    device.refuse('unsupported');
    await tester.pump();
    await tester.pump();
    const why =
        'This device cannot play this kind of video. The others are not '
        'told that it is in sync.';
    expect(textIn('watch-banner', why), findsOneWidget);
    // Said once.
    expect(byId('watch-player'), findsNothing);
    expect(core.asked('watch'), isEmpty);
    expect(store.playerShown!.texture, isNull);
  });

  testWidgets('a file that is not here is shown where it can be fetched, and '
      'is not fetched', (tester) async {
    final (store, core, device, _) = await pumpRoom(tester, here: false);
    expect(
      textIn(
        'watch-banner',
        'This title is not on this device yet. Fetch its file to watch it '
            'here. The others are not told that it is in sync.',
      ),
      findsOneWidget,
    );
    await tester.tap(byId('watch-fetch'));
    await tester.pump();
    // There need not be a post for the file in this window.
    expect(
      byId('shared-file-action:download:#general:mira:f1'),
      findsOneWidget,
    );
    expect(store.state.lastError, isNull);
    expect(core.asked('file'), isEmpty);
    expect(device.pipe.calls, isEmpty);
    await chord(tester, LogicalKeyboardKey.escape);
    expect(typingIn(tester), ['#general']);
  });

  testWidgets('a runner without a player says what it said before there '
      'could be one', (tester) async {
    final (_, core, device, _) = await pumpRoom(tester, watch: roomJson());
    core.show(seq: core.asked('file').last.$2, path: secretPath);
    device.refuse('absent');
    await tester.pump();
    await tester.pump();
    expect(
      textIn(
        'watch-banner',
        'No player on this device yet: the others are not told that it is '
            'in sync.',
      ),
      findsOneWidget,
    );
  });
}
