@TestOn('linux')
library;

import 'dart:io';
import 'dart:math';

import 'package:flutter/foundation.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest/hegeltest.dart'
    show HegelStopTest, booleans, integers;

import 'support/chat_gestures.dart';
import 'support/fonts.dart';
import 'support/hegel.dart';
import 'support/screen_world.dart';
import 'support/seen.dart';

int get _cases => int.parse(Platform.environment['SCREEN_CASES'] ?? '40');

void main() {
  testWidgets(
    'every screen shows what people did',
    (tester) async {
      await tester.runAsync(loadFontsForPictures);
      final took = Stopwatch()..start();
      const features = [ChatGestures()];
      final required = requiredOf(features), seen = Seen();
      final seed =
          int.tryParse(Platform.environment['SCREEN_SEED'] ?? '') ??
          Random().nextInt(1 << 31);
      var runs = 0, steps = 0, shortest = 1 << 30;
      Future<void> histories(int count, Set<String> wanted) => checkProperty(
        (tc) async {
          final world = World(tc, tester, features, seen, wanted);
          runs++;
          final ownDevice = tc.draw(booleans());
          final trace = Platform.environment.containsKey('SCREEN_TRACE');
          try {
            await world.start(ownDevice: ownDevice);
            world.compare();
            // The last ones to be reached are those that need others first.
            final most = wanted.length < 12 ? 24 : 12;
            for (var n = tc.draw(integers(min: 1, max: most)); n > 0; n--) {
              await world.step();
              steps++;
              world.compare();
            }
          } on HegelStopTest {
            rethrow;
          } on Object catch (e) {
            // Every shorter one as it is found: a run that is ended while it
            // looks for the shortest has still said the best so far.
            if (world.history.length < shortest) {
              if (shortest == 1 << 30) debugPrint('SCREEN_SEED=$seed');
              shortest = world.history.length;
              debugPrint('RED $e\nafter ${world.history.join('; ')}');
            }
            rethrow;
          } finally {
            if (trace) {
              debugPrint('${took.elapsed} ${world.history.join('; ')}');
            }
            await world.end();
          }
        },
        testCases: count,
        seed: seed + runs,
      );

      // Within a run Hegel mostly changes one history a little, so there are
      // many short runs. Each prefers what the ones before did not draw.
      while (runs < _cases ||
          runs < _cases + 60 && seen.missing(required).isNotEmpty) {
        await histories(10, seen.missing(required));
      }
      debugPrint(
        '$runs histories with $steps deeds in ${took.elapsed.inSeconds} s, '
        'SCREEN_SEED=$seed',
      );
      seen.check(required);
    },
    timeout: const Timeout(Duration(minutes: 30)),
  );
}
