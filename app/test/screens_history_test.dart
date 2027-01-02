@TestOn('linux')
library;

import 'dart:async' show Zone, ZoneSpecification;
import 'dart:io';
import 'dart:math';

import 'package:flutter/foundation.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest/hegeltest.dart'
    show HegelStopTest, TestCase, booleans, integers;
import 'package:lalia/ui/model.dart' show OpenPoll, PollDialog;

import 'support/channel_gestures.dart';
import 'support/chat_gestures.dart';
import 'support/extension_gestures.dart';
import 'support/film_gestures.dart';
import 'support/fonts.dart';
import 'support/hegel.dart';
import 'support/layout_gestures.dart';
import 'support/long_chat.dart';
import 'support/menu_gestures.dart';
import 'support/note_gestures.dart';
import 'support/poll_gestures.dart';
import 'support/screen_devices.dart';
import 'support/screen_world.dart';
import 'support/search_gestures.dart';
import 'support/seen.dart';
import 'support/spoiler_gestures.dart';
import 'support/voice_gestures.dart';
import 'support/voice_worker.dart';

int get _cases => int.parse(Platform.environment['SCREEN_CASES'] ?? '40');

/// Says every shorter history as it is found: a run that is ended while it
/// looks for the shortest has still said the best so far.
void Function(Object, World) _shortest([int? seed]) {
  int? steps;
  return (e, world) {
    if (steps case final n? when world.history.length >= n) return;
    if (steps == null && seed != null) debugPrint('SCREEN_SEED=$seed');
    steps = world.history.length;
    debugPrint('RED $e\nafter ${world.history.join('; ')}');
  };
}

/// It must reach every row, so whether a run is red does not hang on chance.
const _fixed = 77;

void main() {
  testWidgets('a shared layout across spaces, a phone and a restart', (
    tester,
  ) async {
    await tester.runAsync(loadFontsForPictures);
    final red = _shortest();
    await checkProperty(
      (tc) => _saysWhatNobodyAwaits(() async {
        final world = _Directed(tc, tester, const [ChatGestures()], Seen());
        await _play(
          world,
          most: 0,
          red: red,
          first: () => arrangeWindow(world),
        );
      }),
      seed: _fixed,
      testCases: 1,
    );
  }, variant: _desktop);

  testWidgets(
    'Preview and use posted themes, including a correction and late reads',
    usePostedTheme,
    variant: _desktop,
  );

  testWidgets(
    'Use a posted layout, Undo, lose access or leave before the answer',
    usePostedLayout,
    variant: _desktop,
  );

  testWidgets(
    'a chat disappears from a shared layout while it is open',
    loseLayoutChat,
    variant: _desktop,
  );

  testWidgets(
    'every line of a long chat can be reached and none jumps',
    (tester) async {
      await tester.runAsync(loadFontsForPictures);
      final red = _shortest();
      await checkProperty((tc) async {
        final world = LongChat(tc, tester, const [ChatGestures()], Seen(), {});
        try {
          await world.start(ownDevice: false);
          world.compare();
          for (var n = tc.draw(integers(min: 1, max: 12)); n > 0; n--) {
            await world.step();
            world.compare();
          }
          await world.walk();
          // From the newest line most of the hits are not loaded.
          await world.openHit();
          world.compare();
        } on HegelStopTest {
          rethrow;
        } on Object catch (e) {
          red(e, world);
          rethrow;
        } finally {
          await world.end();
        }
      }, testCases: (_cases + 3) ~/ 4);
    },
    timeout: const Timeout(Duration(minutes: 30)),
  );

  testWidgets('leaving a film ends only an unfinished watch', (tester) async {
    await tester.runAsync(loadFontsForPictures);
    final (features, close) = _features(tester);
    addTearDown(close);
    final red = _shortest();
    await checkProperty(
      (tc) => _saysWhatNobodyAwaits(() async {
        for (final keep in [false, true]) {
          final world = _Directed(tc, tester, features, Seen());
          await _play(
            world,
            most: 0,
            red: red,
            first: () => world.leaveFilm(keep: keep),
          );
        }
      }),
      seed: _fixed,
      testCases: 1,
    );
  }, variant: _desktop);

  testWidgets('code and a spoiler survive edits from the other device', (
    tester,
  ) async {
    await tester.runAsync(loadFontsForPictures);
    final red = _shortest();
    await checkProperty(
      (tc) => _saysWhatNobodyAwaits(() async {
        final world = _Directed(tc, tester, const [
          ChatGestures(),
          SpoilerGestures(),
        ], Seen());
        await _play(world, most: 0, red: red, first: world.code);
      }),
      seed: _fixed,
      testCases: 1,
    );
  }, variant: _desktop);

  testWidgets('an offline edit meets a permanent deletion', (tester) async {
    await tester.runAsync(loadFontsForPictures);
    final red = _shortest();
    await checkProperty(
      (tc) => _saysWhatNobodyAwaits(() async {
        final world = _Directed(tc, tester, const [ChatGestures()], Seen());
        await _play(world, most: 0, red: red, first: world.offlineEdit);
      }),
      seed: _fixed,
      testCases: 1,
    );
  }, variant: _desktop);

  final given = int.tryParse(Platform.environment['SCREEN_SEED'] ?? '');
  // Both runs are in one process, so what differs only between two machines is
  // not seen here. For that compare what SCREEN_TRACE prints on each.
  testWidgets(
    'one seed plays the same histories in every run',
    (tester) async {
      await tester.runAsync(loadFontsForPictures);
      final seed = given ?? Random().nextInt(1 << 31);
      Future<List<List<String>>> traces() async {
        final (features, close) = _features(tester);
        // Also after a red history.
        addTearDown(close);
        final wanted = {...requiredOf(features).keys};
        final red = _shortest(seed), all = <List<String>>[];
        await checkProperty(
          (tc) => _saysWhatNobodyAwaits(() async {
            final world = _world(tc, tester, features, Seen(), wanted);
            await _play(
              world,
              most: 12,
              red: red,
              // Their IDs are random. So a list in the order of IDs is the
              // same in all ten histories once in a thousand runs.
              first: () async {
                await makeChannel(world, 'milk');
                await makeChannel(world, 'beer');
                world.pick(world.window.chats);
              },
              before: () => all.add(world.trace),
            );
          }),
          testCases: 10,
          seed: seed,
        );
        await close();
        return all;
      }

      final once = await traces(), again = await traces();
      for (final (n, first) in once.indexed) {
        for (final (at, line) in first.indexed) {
          if (again[n].elementAtOrNull(at) == line) continue;
          fail(
            'SCREEN_SEED=$seed, history $n was another one the second time.\n'
            'Both: ${first.take(at).join('; ')}\n'
            'First: $line\n'
            'Then: ${again[n].elementAtOrNull(at)}',
          );
        }
      }
      expect(again, once, reason: 'SCREEN_SEED=$seed');
    },
    variant: _desktop,
    timeout: const Timeout(Duration(minutes: 30)),
  );
  _shows('every screen shows what people did', given ?? _fixed, all: true);
  if (given == null) {
    final seed = Random().nextInt(1 << 31);
    _shows('every screen shows it for a new seed too', seed, all: false);
  }
}

// Without it a test shows the layout for touch, which has fewer buttons and
// hears of no click on a notification.
final _desktop = TargetPlatformVariant.only(TargetPlatform.linux);

/// What people do, and what ends it.
(List<ScreenFeature>, Future<void> Function()) _features(WidgetTester tester) {
  final workers = VoiceWorkers(tester.binding.defaultBinaryMessenger);
  final voice = VoiceGestures(workers);
  return (
    [
      const ChatGestures(),
      const PollGestures(),
      const NoteGestures(),
      // A dialog that is of none above is taken for one of a channel.
      const ChannelGestures(),
      const MenuGestures(),
      const SpoilerGestures(),
      const SearchGestures(),
      const ExtensionGestures(),
      voice,
      FilmGestures(voice),
      SideGestures(),
      ThemeGestures(),
    ],
    () async => workers.close(),
  );
}

/// Half of the histories want only a few of the rows: one that wants them all
/// goes to and fro between the ways there.
World _world(
  TestCase tc,
  WidgetTester tester,
  List<ScreenFeature> features,
  Seen seen,
  Set<String> wanted,
) {
  final all = [...wanted];
  final aims = all.isNotEmpty && tc.draw(booleans())
      ? {
          for (var n = 0; n < 3; n++)
            all[tc.draw(integers(min: 0, max: all.length - 1))],
        }
      : wanted;
  return World(tc, tester, features, seen, aims);
}

/// Keep the edit open and leave each next deed to the history itself.
class _Directed extends World {
  _Directed(
    TestCase tc,
    WidgetTester tester,
    List<ScreenFeature> features,
    Seen seen,
  ) : super(tc, tester, features, seen, {});

  @override
  bool goesOn() => false;

  Future<void> perform(Device d, String name) {
    final gestures = features.expand((f) => f.gestures);
    return act(gestures.singleWhere((g) => g.name == name), d);
  }

  Future<void> besideEdit(Device d) async {
    // Creating a channel at the start leaves the window in an empty chat.
    if (ownLines(d).isEmpty) {
      await const ChatGestures().begin(this, d);
      compare();
    }
    await perform(d, 'change');
    await perform(d, 'change the text');
    await perform(d, 'open the notes');
    await perform(d, 'new note');
    await perform(d, 'write in a note');
    // A first piece may not have ended the sentence.
    if (d.held.word != null) await perform(d, 'write in a note');
  }

  Future<void> takeAlong(Device d) async {
    final from = across(d);
    await perform(from, 'post a film');
    await perform(from, 'watch together');
    await perform(from, 'pause or play for everyone');
    await perform(d, 'take the film along that plays');
  }

  Future<void> code() async {
    final line = ownLines(window).single;
    for (final text in [
      '```unfinished ||secret||',
      'see `x + y` ||secret||',
      '```dart\nx\ty\n```',
      '> **look**\n- ~~once~~\n2. __again__ ||secret||',
      r'\*literal\* and ***both***',
      'encyclopaedia' * 12,
    ]) {
      note('The other device changes the post to "$text"');
      await changeAt(other, line, other.held.text(line)!, text);
      await quiet();
      compare();
      if (text.contains('||')) {
        await perform(window, 'open a spoiler by a click');
        compare();
        expect(window.page(window.chat).last, contains('Hide secret'));
      }
    }
  }

  Future<void> offlineEdit() async {
    final line = ownLines(window).single;
    await changeAt(other, line, other.held.text(line)!, 'known');
    await quiet();
    compare();
    await restart(window, dies: true);
    await changeAt(other, line, 'known', 'offline');
    await changeAt(other, line, 'offline', 'again');
    await changeAt(window, line, 'known', null);
    await quiet();
    compare();
    await link();
  }

  /// Called away over a poll, then straight back to its chat before the
  /// next comparison. A spoiler stays open only if its pane stayed open.
  Future<void> calledOverPoll({required bool beside}) async {
    final general = window.chat, dm = chats.singleWhere(isPrivate);
    final line = ownLines(window).single;
    await changeAt(other, line, other.held.text(line)!, '||secret|| or not');
    await quiet();
    if (beside) {
      await window.open(dm, beside: true);
      await quiet();
    }
    await perform(window, 'open a spoiler by a click');
    compare();
    expect(window.page(general).last, contains('Hide secret'));
    window.store.dispatch(OpenPoll(general));
    await tester.pumpAndSettle();
    expect(window.store.state.dialog, isA<PollDialog>());
    await window.called(dm);
    window.held.open(dm);
    expect(window.store.state.dialog, isNull);
    expect(window.store.state.activeChat, dm);
    expect(window.store.state.isOpen(general), beside);
    await window.open(general);
    await quiet();
    compare();
    expect(
      window.page(general).last,
      contains(beside ? 'Hide secret' : 'Spoiler'),
    );
  }

  Future<void> leaveFilm({required bool keep}) async {
    final films = features.whereType<FilmGestures>().single;
    if (other.chat != window.chat) await other.open(window.chat);
    await quiet();
    await perform(other, 'post a film');
    await restart(window, dies: true);
    await SideGestures.use(this);
    await perform(window, 'watch together');
    expect(window.core.opening, hasLength(1));
    await perform(window, foldPeople);
    if (keep) await films.getFilm(window);
    await perform(window, 'join voice');
    await perform(window, foldPeople);
    // End the open offline. Only an explicit Get survives the restart.
    await restart(window, dies: true);
    compare();
    if (!keep) {
      // The later join on my other device takes the room on relink.
      await perform(window, 'watch together');
      await perform(other, 'watch together');
    }
    await link();
    await films.rest(this);
    compare();
    // Once whole, the file stays after closing and restarting.
    await perform(window, 'watch together');
    await perform(window, 'close the film');
    await restart(window, dies: true);
  }
}

/// One history. It says how many random deeds followed its opening.
Future<int> _play(
  World world, {
  required int most,
  required void Function(Object, World) red,
  Future<void> Function()? first,
  void Function()? before,
}) async {
  final World(:tc, :features) = world;
  final ownDevice =
      world is _Directed ||
      tc.draw(booleans()) ||
      wantsSamePerson(features, world.wanted) && tc.draw(booleans());
  var steps = 0;
  try {
    await world.start(ownDevice: ownDevice);
    await first?.call();
    world.compare();
    if (most == 0) return steps;
    for (var n = tc.draw(integers(min: 1, max: most)); n > 0; n--) {
      await world.step();
      steps++;
      world.compare();
      await world.checkPanes();
    }
    for (final sides in features.whereType<SideGestures>()) {
      await sides.finish(world);
    }
    // A history cannot finish on the allowance for an outstanding open.
    if ([world.window, world.other].any((d) => d.core.opening.isNotEmpty)) {
      expect(world.linked, isFalse);
      await world.link();
      for (final f in features) {
        await f.rest(world);
      }
      world.compare();
    }
    return steps;
  } on HegelStopTest {
    rethrow;
  } on Object catch (e) {
    red(e, world);
    rethrow;
  } finally {
    before?.call();
    await world.end();
  }
}

/// The history of [seed]. It has to reach every row only with [all].
void _shows(String name, int seed, {required bool all}) {
  testWidgets(
    name,
    (tester) async {
      await tester.runAsync(loadFontsForPictures);
      final took = Stopwatch()..start();
      final (features, close) = _features(tester);
      addTearDown(close);
      final required = requiredOf(features), seen = Seen();
      final red = _shortest(seed);
      // The usual rounds have missed both of these. Prove each on both
      // devices before drawing, without moving the seeds of the batches.
      if (all) {
        await checkProperty(
          (tc) => _saysWhatNobodyAwaits(() async {
            for (final beside in [false, true]) {
              final world = _Directed(tc, tester, const [
                ChatGestures(),
                SpoilerGestures(),
              ], Seen());
              await _play(
                world,
                most: 0,
                red: red,
                first: () => world.calledOverPoll(beside: beside),
              );
            }
          }),
          testCases: 1,
          seed: _fixed,
        );
        await checkProperty(
          (tc) => _saysWhatNobodyAwaits(() async {
            for (final window in [true, false]) {
              for (final note in [true, false]) {
                final world = _Directed(tc, tester, features, seen);
                await _play(
                  world,
                  most: 0,
                  red: red,
                  first: () async {
                    final d = window ? world.window : world.other;
                    if (note) {
                      await world.besideEdit(d);
                    } else {
                      await world.takeAlong(d);
                    }
                    final row = note
                        ? noteBesideEdit
                        : 'take the film along that plays';
                    expect(seen.missing({'$row ${d.name}': 1}), isEmpty);
                  },
                );
              }
            }
          }),
          testCases: 1,
          seed: seed,
        );
      }
      var runs = 0, steps = 0;
      Future<void> histories(int count, Set<String> wanted) => checkProperty(
        (tc) => _saysWhatNobodyAwaits(() async {
          final world = _world(tc, tester, features, seen, wanted);
          runs++;
          steps += await _play(
            world,
            // What is still wanted often needs other deeds first.
            most: wanted.isEmpty ? 12 : 24,
            red: red,
            before: () {
              if (Platform.environment.containsKey('SCREEN_TRACE')) {
                debugPrint('${took.elapsed} ${world.trace.join('; ')}');
              }
            },
          );
        }),
        testCases: count,
        seed: seed + runs,
      );

      // Within a run Hegel mostly changes one history a little, so there are
      // many short runs. Each prefers what the ones before did not draw.
      // The fixed seed always plays the same ones, however many it takes.
      final most = _cases + (all ? 300 : 60);
      while (runs < _cases ||
          runs < most && seen.missing(required).isNotEmpty) {
        final wanted = seen.missing(required);
        // The rows that come last are the ones to steer better.
        if (runs >= _cases) debugPrint('after $runs still missing: $wanted');
        await histories(10, wanted);
      }
      debugPrint(
        '$runs histories with $steps deeds in ${took.elapsed.inSeconds} s, '
        'SCREEN_SEED=$seed',
      );
      debugPrint('A film could lie ${FilmGestures.mostUs} us off its teller.');
      seen.check(required, all: all);
    },
    variant: _desktop,
    timeout: const Timeout(Duration(minutes: 30)),
  );
}

/// An error that nobody awaits ends the history for Hegel while it still goes
/// on, and the next one is red for that. So it is told here, where it happens.
Future<void> _saysWhatNobodyAwaits(Future<void> Function() history) async {
  // An error does not leave the zone in which it is looked for.
  final failed = await Zone.current
      .fork(
        specification: ZoneSpecification(
          handleUncaughtError: (_, parent, zone, error, stack) {
            debugPrint('RED, and nobody awaits it: $error\n$stack');
            parent.handleUncaughtError(zone, error, stack);
          },
        ),
      )
      .run(() async {
        try {
          await history();
          return null;
        } on Object catch (error, stack) {
          return (error, stack);
        }
      });
  if (failed case (final error, final stack)?) {
    Error.throwWithStackTrace(error, stack);
  }
}
