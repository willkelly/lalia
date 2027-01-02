import 'dart:async';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/player_device.dart';
import 'package:lalia/ui/player_channel.dart';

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
  Future<void> tap(WidgetTester tester, String id) async {
    await tester.tap(byId(id));
    await tester.pump();
    await tester.pump();
  }

  testWidgets('the volume and fullscreen of a film go with the keyboard', (
    tester,
  ) async {
    fullscreen = [];
    calls = [];
    messenger.setMockMethodCallHandler(window, (call) async {
      if (call.method == 'fullscreen') fullscreen.add(call.arguments);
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
        'audio': 'available',
      };
    });
    final core = Staged();
    final store = await pumpApp(
      tester,
      core: core,
      player: ChannelPlayerDevice(),
    );
    core.show();
    store.playFilm(
      'film.mkv',
      (_) async => (
        session: 1,
        id: 1,
        size: 10,
        drop: () {},
        gone: Completer<void>().future,
        loads: const Stream<FilmLoad>.empty(),
      ),
    );
    await tester.pumpAndSettle();
    // The window beside the chat has no room for the slider.
    await tap(tester, 'watch-fullscreen');
    await tester.pumpAndSettle();
    await tap(tester, 'watch-volume');
    final volume = tester.getSemantics(byId('watch-volume')).getSemanticsData();
    expect(volume.label, 'Volume on this device');
    expect(volume.value, '50%');
    await tabTo(tester, 'watch-volume');
    await pressKey(tester, LogicalKeyboardKey.arrowRight);
    await tap(tester, 'watch-mute');
    expect(byHint('Unmute video'), findsOneWidget);
    await pressKey(tester, LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(fullscreen, [true, false]);
    expect(store.film!.positionMs, 0, reason: 'no jump');
    expect(
      [
        for (final call in calls)
          if (call.method == 'volume')
            (call.arguments['level'], call.arguments['muted']),
      ],
      [(50, false), (55, false), (55, true)],
    );
    store.closeFilm();
    await tester.pumpAndSettle();
  });
}
