import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/player_channel.dart';
import 'package:lalia/ui/store.dart';
import 'package:lalia/ui/watch.dart';

import 'support/app.dart';
import 'support/player.dart';
import 'support/room.dart';

void main() {
  final messenger =
      TestWidgetsFlutterBinding.ensureInitialized().defaultBinaryMessenger;
  const window = MethodChannel('lalia/window');
  const player = MethodChannel('lalia/player');
  const events = MethodChannel('lalia/player/events');
  late List<Object?> fullscreen;
  late List<MethodCall> calls;
  late Staged core;
  late Store store;
  void setup({String audio = 'available'}) {
    fullscreen = [];
    calls = [];
    messenger.setMockMethodCallHandler(window, (call) async {
      expect(call.method, 'fullscreen');
      fullscreen.add(call.arguments);
      return null;
    });
    messenger.setMockMethodCallHandler(events, (_) async => null);
    messenger.setMockMethodCallHandler(player, (call) async {
      calls.add(call);
      if (call.method != 'open') return null;
      return {
        'texture': 7,
        'duration_ms': 60000,
        'width': 640,
        'height': 480,
        'audio': audio,
      };
    });
    core = Staged();
    store = Store(
      core,
      clientId: 't',
      clock: () => 1000,
      player: ChannelPlayerDevice(),
    );
    addTearDown(store.dispose);
  }

  Future<void> open(
    WidgetTester tester, {
    bool controls = false,
    String audio = 'available',
  }) async {
    setup(audio: audio);
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(1280, 800);
    addTearDown(tester.view.reset);
    core.show(
      watch: {
        ...roomJson(status: 'in_sync', playing: true),
        if (controls) 'controls': ['pause', 'seek', 'leave'],
      },
      files: [fileJson()],
    );
    await tester.pumpWidget(LaliaApp(store: store));
    store.watching(const PanelOpened());
    core.show(seq: core.asked('file').last.$2, path: secretPath);
    await tester.pump();
    await tester.pump();
    expect(find.byType(Texture), findsOneWidget);
    final target = calls.lastWhere((call) => call.method == 'target');
    await messenger.handlePlatformMessage(
      events.name,
      const StandardMethodCodec().encodeSuccessEnvelope({
        'event': 'aligned',
        'player': target.arguments['player'],
        'revision': target.arguments['revision'],
        'position_ms': 0,
        'at_us': 1000000,
        'rate_milli': 1000,
        'playing': true,
      }),
      (_) {},
    );
    await tester.pump();
  }

  Future<void> tap(WidgetTester tester, String id) async {
    await tester.tap(byId(id));
    await tester.pump();
    await tester.pump();
  }

  testWidgets('short windows fit the picture and transport without scrolling', (
    tester,
  ) async {
    await open(tester, controls: true);
    core.show(
      watch: {
        ...roomJson(status: 'in_sync', playing: true),
        'controls': [
          'play',
          'pause',
          'seek',
          'set_rate',
          'pause_for_me',
          'leave',
        ],
      },
    );
    for (final size in const [
      Size(1280, 680),
      Size(1400, 820),
      Size(370, 720),
    ]) {
      tester.view.physicalSize = size;
      await tester.pump();
      await tester.pump();
      final room = tester.getRect(byId('watch'));
      expect(byId('watch-action:play'), findsNothing);
      expect(
        tester.getSize(find.byType(Texture)).aspectRatio,
        closeTo(4 / 3, .001),
      );
      for (final id in [
        'watch-surface',
        'watch-seek',
        'watch-action:pause_for_me',
        'watch-action:pause',
        'watch-action:set_rate',
        'watch-mute',
        if (size.width >= 480) 'watch-volume',
        'watch-fullscreen',
        'watch-action:leave',
      ]) {
        final rect = tester.getRect(byId(id));
        expect(rect.intersect(room), rect, reason: '$size $id');
        expect(byId(id).hitTestable(), findsOneWidget, reason: '$size $id');
      }
      if (size.width < 480) {
        expect(byId('watch-volume'), findsNothing);
        final picture = tester.getRect(find.byType(Texture));
        await tap(tester, 'watch-viewers');
        expect(tester.getRect(find.byType(Texture)), picture);
      }
    }
    await tap(tester, 'watch-fullscreen');
    expect(find.byTooltip('Pause for me').hitTestable(), findsOneWidget);
    expect(find.byTooltip('Pause for everyone').hitTestable(), findsOneWidget);
  });

  testWidgets(
    'a viewer can adjust local sound and exit fullscreen from the slider',
    (tester) async {
      await open(tester);
      await tester.enterText(composer('#general'), 'a draft');
      await tap(tester, 'watch-volume');
      final volume = tester
          .getSemantics(byId('watch-volume'))
          .getSemanticsData();
      expect(volume.label, 'Volume on this device');
      expect(volume.value, '50%');
      expect(calls.last.method, 'volume');
      expect(calls.last.arguments, {'player': 1, 'level': 50, 'muted': false});
      await tap(tester, 'watch-mute');
      expect(calls.last.arguments, {'player': 1, 'level': 50, 'muted': true});
      await tap(tester, 'watch-fullscreen');
      expect(fullscreen, [true]);
      expect(byId('watch'), findsNothing);
      expect(focusedId(), 'watch-surface');
      expect(tester.getSize(byId('watch-surface')), const Size(1280, 800));
      expect(
        tester.getSize(find.byType(Texture)).aspectRatio,
        closeTo(4 / 3, 0.001),
      );
      expect(tester.getSize(find.byType(Texture)).height, 800);
      expect(find.byTooltip('Unmute video'), findsOneWidget);
      expect(byId('watch-action:pause'), findsNothing);
      expect(byId('watch-action:request'), findsNothing);
      expect(byId('watch-action:pause_for_me'), findsOneWidget);
      await pressKey(tester, LogicalKeyboardKey.arrowRight);
      expect(core.asked('watch'), isEmpty);
      await tap(tester, 'watch-mute');
      expect(calls.last.arguments, {'player': 1, 'level': 50, 'muted': false});
      await tabTo(tester, 'watch-volume');
      await pressKey(tester, LogicalKeyboardKey.arrowRight);
      expect(calls.last.arguments, {'player': 1, 'level': 55, 'muted': false});
      await pressKey(tester, LogicalKeyboardKey.escape);
      await tester.pump();
      expect(fullscreen, [true, false]);
      expect(byId('watch'), findsOneWidget);
      expect(tester.widget<Slider>(find.byType(Slider)).value, 55);
      expect(store.state.conv('#general').draft, 'a draft');
      expect(core.asked('watch'), isEmpty);
      expect(calls.where((c) => c.method == 'target'), hasLength(1));
    },
  );

  testWidgets(
    'mute survives a new playback target and is applied before replay',
    (tester) async {
      await open(tester);
      await tap(tester, 'watch-mute');
      core.show(
        watch: roomJson(status: 'in_sync', token: 't2', groupMs: 20000),
      );
      await tester.pump();
      expect(calls.last.method, 'target');
      expect(find.byTooltip('Unmute video'), findsOneWidget);
      await tap(tester, 'watch-player-reload');
      core.show(seq: core.asked('file').last.$2, path: secretPath);
      await tester.pump();
      await tester.pump();
      expect(calls.reversed.take(3).map((c) => c.method), [
        'target',
        'volume',
        'open',
      ]);
      expect(calls[calls.length - 2].arguments, {
        'player': 2,
        'level': 100,
        'muted': true,
      });
      expect(find.byTooltip('Unmute video'), findsOneWidget);
      expect(core.asked('watch'), isEmpty);
    },
  );

  testWidgets(
    'fullscreen shows who controls playback and follows the room’s offers',
    (tester) async {
      await open(tester);
      Map<String, Object?> guest(int revision, String op) => {
        ...roomJson(status: 'in_sync', playing: true),
        'revision': revision,
        'controls': ['pause_for_me', op, 'leave'],
      };
      core.show(watch: guest(2, 'request'));
      await tester.pump();
      await tap(tester, 'watch-fullscreen');
      expect(find.text('Film'), findsOneWidget);
      expect(byId('watch-status'), findsOneWidget);
      expect(find.text('Mira controls playback'), findsOneWidget);
      expect(find.text('Esc · Back to panes'), findsOneWidget);
      await tap(tester, 'watch-action:request');
      final (request, seq) = core.asked('watch').single;
      expect(request.args['action'], {'op': 'request'});
      core.show(seq: seq, watch: guest(3, 'cancel'));
      await tester.pump();
      expect(byId('watch-action:request'), findsNothing);
      await tap(tester, 'watch-action:cancel');
      expect(core.asked('watch').last.$1.args['action'], {'op': 'cancel'});
      await tester.tap(find.byTooltip('Back to panes (Esc)'));
      await tester.pump();
      await tester.pump();
      expect(fullscreen, [true, false]);
      expect(byId('watch'), findsOneWidget);
      expect(core.asked('watch'), hasLength(2));
    },
  );

  testWidgets(
    'double click fills the window and the player ending restores it',
    (tester) async {
      await open(tester, controls: true, audio: 'none');
      expect(byId('watch-volume'), findsNothing);
      await tester.tap(byId('watch-surface'));
      await tester.pump(kDoubleTapMinTime);
      await tester.tap(byId('watch-surface'));
      await tester.pump(kDoubleTapMinTime);
      await tester.pump();
      expect(fullscreen, [true]);
      expect(byId('watch-action:pause'), findsOneWidget);
      await pressKey(tester, LogicalKeyboardKey.arrowRight);
      expect(core.asked('watch').single.$1.args['action'], {
        'op': 'seek',
        'position_ms': seekStepMs,
      });
      await messenger.handlePlatformMessage(
        events.name,
        const StandardMethodCodec().encodeSuccessEnvelope({
          'event': 'ended',
          'player': 1,
          'revision': 2,
          'position_ms': 60000,
          'at_us': 1000000,
          'rate_milli': 1000,
          'playing': false,
        }),
        (_) {},
      );
      await tester.pump();
      await tester.pump();
      await tester.pump();
      expect(fullscreen, [true, false]);
      expect(byId('watch'), findsOneWidget);
      expect(core.asked('watch'), hasLength(1));
    },
  );

  testWidgets(
    'fullscreen follows a resize across room layouts and keeps an exit',
    (tester) async {
      await open(tester);
      await tabTo(tester, 'watch-surface');
      await pressKey(tester, LogicalKeyboardKey.keyF);
      await tester.pump();
      tester.view.physicalSize = const Size(320, 600);
      tester.platformDispatcher.textScaleFactorTestValue = 2;
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      await tester.pump();
      expect(tester.getSize(find.byType(Texture)), const Size(320, 240));
      await tester.tap(byId('watch-surface'));
      await tester.pump(kDoubleTapTimeout);
      expect(byId('watch-exit-fullscreen'), findsNothing);
      await pressKey(tester, LogicalKeyboardKey.tab);
      await tap(tester, 'watch-exit-fullscreen');
      // The shell returns focus to the composer after a pointer click.
      await tester.pump(Duration.zero);
      expect(typingIn(tester), ['#general']);
      expect(fullscreen, [true, false]);
      expect(byId('watch'), findsOneWidget);
      expect(core.asked('watch'), isEmpty);
    },
  );

  testWidgets(
    'a vanished session leaves fullscreen without sending a command',
    (tester) async {
      await open(tester);
      await tap(tester, 'watch-fullscreen');
      core.show(noRoom: true);
      await tester.pump();
      await tester.pump();
      expect(fullscreen, [true, false]);
      expect(find.byType(Texture), findsNothing);
      expect(core.asked('watch'), isEmpty);
    },
  );

  testWidgets('fullscreen preview and mute neither host nor dismiss the file', (
    tester,
  ) async {
    setup();
    final hash = 'ab' * 32;
    core.show(
      files: [
        {
          ...fileJson(),
          'blob': {'id': hash, 'size': 10},
        },
      ],
    );
    await tester.pumpWidget(LaliaApp(store: store));
    store.hostFile((chat: '#general', sender: 'mira', id: 'f1'));
    core.show(seq: core.asked('file').last.$2, path: secretPath);
    await tester.pumpAndSettle();
    await tap(tester, 'watch-fullscreen');
    await tap(tester, 'watch-mute');
    await pressKey(tester, LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(fullscreen, [true, false]);
    expect(byId('host-confirm'), findsOneWidget);
    expect(find.byTooltip('Unmute video'), findsOneWidget);
    expect(core.asked('watch'), isEmpty);
    expect(calls.map((c) => c.method), ['open', 'volume']);
  });
}
