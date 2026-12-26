// The runner can refuse a texture after the core has given it the feed.
// The voice histories use a PictureDevice, so never cross this channel.
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/picture_channel.dart';
import 'package:lalia/core/voice.dart';
import 'package:lalia/ui/share.dart';

void main() {
  final messenger =
      TestWidgetsFlutterBinding.ensureInitialized().defaultBinaryMessenger;
  const channel = MethodChannel('lalia/pictures');

  testWidgets('two views share a texture and can reopen after a refusal', (
    tester,
  ) async {
    final closed = <int>[];
    var feeds = 0;
    messenger.setMockMethodCallHandler(channel, (call) async {
      switch (call.method) {
        case 'ready':
          return null;
        case 'open':
          if (call.arguments == 1) throw PlatformException(code: 'texture');
          return call.arguments;
        case 'close':
          closed.add(call.arguments as int);
          return null;
        default:
          fail(call.method);
      }
    });
    addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
    final pictures = (await ChannelPictures.find((_, _) => ++feeds))!;
    final person = VoicePersonDto(
      name: 'Ada',
      memberIdHex: '01',
      deviceHex: '02',
      mic: false,
      muted: false,
      relayed: false,
      volume: 100,
      place: 0,
      ownPlace: false,
      loaded: 0,
      stream: StreamDto(
        stream: BigInt.one,
        width: 640,
        height: 360,
        state: StreamStateDto.playing,
      ),
    );
    Future<void> show(int count) async {
      await tester.pumpWidget(
        MaterialApp(
          home: Scaffold(
            body: Row(
              children: [
                for (var i = 0; i < count; i++)
                  Expanded(
                    child: StreamTile(
                      person: person,
                      pictures: pictures,
                      onWatch: () {},
                      onStop: () {},
                      onVolume: (_) {},
                      height: 100,
                    ),
                  ),
              ],
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
    }

    for (final texture in [null, 2, 3]) {
      await show(2);
      if (texture == null) {
        expect(find.text('Cannot show this picture'), findsNWidgets(2));
        await show(0);
        continue;
      }
      final shown = tester.widgetList<Texture>(find.byType(Texture));
      expect(shown.map((it) => it.textureId), [texture, texture]);
      await show(1);
      expect(closed, isNot(contains(texture)));
      await show(0);
      expect(closed.last, texture);
    }
    expect(feeds, 3);
    expect(closed, [2, 3]);
  });
}
