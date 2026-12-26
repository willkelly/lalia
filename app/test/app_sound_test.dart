import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/app_sound.dart';
import 'package:lalia/core/frb/api/voice.dart';

import 'support/hegel.dart';

/// Without a word in the app there would only be silence.
void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  const channel = MethodChannel('lalia/app_sound');
  final messenger =
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
  tearDown(() => messenger.setMockMethodCallHandler(channel, null));

  MySoundDto sound(int number) => MySoundDto(
    number: BigInt.from(number),
    app: SoundAppDto(name: 'App $number', program: 'program-$number'),
    plays: false,
  );

  test(
    'each choice is recorded once, or the core hears that it is not',
    () async {
      await checkProperty((tc) async {
        final recorded = <List<Object?>>[], closed = <int>[], taken = <int>[];
        final works = tc.draw(sampled(['yes', 'refused', 'no such part']));
        messenger.setMockMethodCallHandler(channel, (call) async {
          expect(call.method, 'record');
          if (works == 'refused') throw PlatformException(code: 'x');
          recorded.add(call.arguments as List<Object?>);
          return null;
        });
        if (works == 'no such part') {
          // The empty answer of an engine that knows no such part. The real
          // one gives it from another thread, for which nobody waits here.
          messenger.setMockMessageHandler(channel.name, (_) async => null);
        }
        final follower = AppSound();
        final gone = <int>{};
        var last = 0;
        for (var n = tc.draw(integers(min: 1, max: 12)); n > 0; n--) {
          // The core tells the same many times, and numbers only grow.
          final now = switch (tc.draw(integers(min: 0, max: 3))) {
            0 => null,
            1 => sound(++last),
            _ => last == 0 ? null : sound(last),
          };
          // Taken away by another change before the app came.
          final late = tc.draw(booleans());
          follower.follow(
            now,
            take: (number) {
              final it = number.toInt();
              if (late || taken.contains(it)) {
                gone.add(it);
                return null;
              }
              taken.add(it);
              return 100 + it;
            },
            close: closed.add,
          );
          await pumpEventQueue();
        }
        final sockets = [for (final it in taken) 100 + it];
        final right = [
          for (final it in taken) [100 + it, it, 'App $it', 'program-$it'],
        ];
        expect(recorded, works == 'yes' ? right : isEmpty);
        expect(closed, works == 'yes' ? isEmpty : sockets);
        expect({...taken, ...gone}, {for (var it = 1; it <= last; it++) it});
      });
    },
  );

  test('the apps, none, no sound server and no such part differ', () async {
    expect(await AppSound.apps(), isNull);
    messenger.setMockMethodCallHandler(
      channel,
      (call) async => [
        ['Chrome', 'chrome', true, call.arguments == 7],
        ['Firefox', 'firefox', false, false],
      ],
    );
    for (final window in [null, 7]) {
      final apps = await AppSound.apps(window: window);
      expect(apps!.map((it) => it.window), [window == 7, false]);
    }
    expect(await AppSound.apps(), [
      (
        app: const SoundAppDto(name: 'Chrome', program: 'chrome'),
        plays: true,
        window: false,
      ),
      (
        app: const SoundAppDto(name: 'Firefox', program: 'firefox'),
        plays: false,
        window: false,
      ),
    ]);
    messenger.setMockMethodCallHandler(channel, (_) async => <Object?>[]);
    expect(await AppSound.apps(), isEmpty);
    messenger.setMockMethodCallHandler(
      channel,
      (_) async => throw PlatformException(code: 'server'),
    );
    expect(AppSound.apps(), throwsA(isA<PlatformException>()));
  });
}
