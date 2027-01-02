// The player over its channels (`lib/ui/player_channel.dart`), with the
// test's messenger standing for the runner.

import 'dart:async';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/player_device.dart';
import 'package:lalia/ui/film.dart';
import 'package:lalia/ui/film_view.dart' show filmProblem;
import 'package:lalia/ui/player_channel.dart';

import 'support/hegel.dart';

const MethodChannel methods = MethodChannel('lalia/player');
const MethodChannel stream = MethodChannel('lalia/player/events');
const MethodCodec codec = StandardMethodCodec();

const _reports = {
  'aligned': PlayerAligned,
  'position': PlayerPosition,
  'stalled': PlayerStalled,
  'slow': PlayerSlow,
  'resumed': PlayerResumed,
  'ended': PlayerEnded,
};

void main() {
  final binding = TestWidgetsFlutterBinding.ensureInitialized();
  final messenger = binding.defaultBinaryMessenger;

  /// Every call the runner got, on either channel.
  late List<(String, String, Object?)> calls;

  /// Stands for a runner that answers `lalia/player` with [answer].
  void runner(Object? Function(MethodCall call) answer) {
    calls = [];
    messenger.setMockMethodCallHandler(methods, (call) async {
      calls.add(('player', call.method, call.arguments));
      return answer(call);
    });
    messenger.setMockMethodCallHandler(stream, (call) async {
      calls.add(('events', call.method, call.arguments));
      return null;
    });
    addTearDown(() {
      messenger.setMockMethodCallHandler(methods, null);
      messenger.setMockMethodCallHandler(stream, null);
    });
  }

  /// The runner says [event] on the event channel.
  Future<void> emit(Object? event) => messenger.handlePlatformMessage(
    'lalia/player/events',
    codec.encodeSuccessEnvelope(event),
    (_) {},
  );

  Future<String> kindOf(Future<Object?> call) async {
    try {
      await call;
    } on PlayerFailure catch (e) {
      return e.kind;
    }
    return 'no failure';
  }

  property(
    'event maps keep their type and fields; each required field is checked',
    (tc) {
      int number() => tc.draw(booleans(p: 0.2))
          ? 0
          : tc.draw(integers(min: -17179869184, max: 17179869184));
      final player = number(), revision = number(), position = number();
      final ms = number(), fraction = tc.draw(integers(min: 0, max: 999));
      // Whole milliseconds truncate towards zero even before the origin.
      final us = ms * 1000 + ms.sign * fraction;
      final rate = tc.draw(integers(min: -4000, max: 4000));
      final playing = tc.draw(booleans());
      final kind = tc.draw(sampled(['', 'playback', 'future $position']));
      final future = 'new $ms';
      final extra = tc.draw(
        sampled<Object?>([
          null,
          0.0,
          false,
          'later',
          [position],
        ]),
      );
      expect(() => decodeEvent(extra), throwsFormatException);
      // A whole double is also an int on the web.
      final nonIntegers = <Object>[1.0, 1.5, '1', false]
        ..removeWhere((v) => v is int);
      for (final name in [..._reports.keys, 'error', future]) {
        final map = <String, Object>{
          'event': name,
          'player': player,
          'revision': revision,
          if (name == 'error') 'kind': kind,
          if (_reports.containsKey(name)) ...{
            'position_ms': position,
            'at_us': us,
            'rate_milli': rate,
            'playing': playing,
          },
        };
        final event = decodeEvent({...map, 'extension': extra})!;
        expect((event.player, event.revision), (player, revision));
        if (name == 'error') {
          if (event is! PlayerBroke) fail('Expected error, got $event');
          expect(event.kind, kind.isEmpty ? 'unknown' : kind);
        } else if (name == future) {
          expect(event, isA<PlayerOther>());
        } else {
          expect(event.runtimeType, _reports[name]);
          if (event is! PlayerReport) fail('Expected report, got $event');
          expect(
            (event.positionMs, event.atMs, event.rateMilli, event.playing),
            (position, ms, rate, playing),
          );
        }
        for (final key in map.keys) {
          final wrong = switch (map[key]) {
            int() => tc.draw(sampled(nonIntegers)),
            bool() => 1,
            _ => true,
          };
          for (final bad in [
            {...map}..remove(key),
            {...map, key: null},
            {...map, key: wrong},
          ]) {
            if (name == future && key != 'event') {
              expect(decodeEvent(bad), isNull);
            } else {
              expect(
                () => decodeEvent(bad),
                throwsFormatException,
                reason: '$name.$key',
              );
            }
          }
        }
      }
    },
  );

  test('open, target and close go out as the boundary has them', () async {
    runner(
      (call) => call.method == 'open'
          ? {
              'texture': 12,
              'duration_ms': 90000,
              'width': 640,
              'height': 480,
              'audio': 'silent',
              // A key a newer runner adds.
              'codec': 'av1',
            }
          : null,
    );
    final device = ChannelPlayerDevice();
    final surface = await device.open(3, '/store/abc', 7);
    expect(surface.audio, 'silent');
    expect(
      (surface.texture, surface.durationMs, surface.width, surface.height),
      (12, 90000, 640, 480),
    );
    await device.target(
      3,
      const PlayerTarget(
        revision: 8,
        positionMs: 1500,
        rateMilli: 2000,
        playing: true,
      ),
    );
    await device.close(3);
    expect(calls.map((c) => (c.$1, c.$2)), [
      ('player', 'open'),
      ('player', 'target'),
      ('player', 'close'),
    ]);
    expect(calls[0].$3, {'player': 3, 'path': '/store/abc', 'revision': 7});
    expect(calls[1].$3, {
      'player': 3,
      'revision': 8,
      'position_ms': 1500,
      'rate_milli': 2000,
      'playing': true,
    });
    expect(calls[2].$3, {'player': 3});
  });

  test('only known codecs and player numbers reach the log', () async {
    const private = 'a title\n/private/example';
    final lines = <String>[];
    final response = <String, Object>{
      'texture': 12,
      'duration_ms': 90000,
      'width': 640,
      'height': 480,
      'audio_format': private,
      'video_codec': private,
      'pixel_width': private,
      'fps_n': private,
      'fps_d': 1,
    };
    runner((_) => response);
    final device = ChannelPlayerDevice(log: lines.add);
    final listening = device.events.listen((_) {});
    addTearDown(listening.cancel);
    await device.open(1, private, 0, stamp: private);
    response.addAll({
      'video_codec': 'avdec_h265',
      'pixel_width': 720,
      'fps_n': 24000,
      'fps_d': 1001,
    });
    await device.open(2, private, 0);
    const aligned = {
      'event': 'aligned',
      'player': 2,
      'revision': 4,
      'position_ms': 345,
      'at_us': 5000000,
      'playing': true,
      'rate_milli': 1000,
      'mixed_output': true,
      'move_ms': 251,
      'play_ms': 101,
      'sink_rendered': 80,
      'sink_dropped': 2,
      'worst_ms': 73,
      'tags': private,
    };
    await emit(aligned);
    await emit({...aligned, 'move_ms': private, 'worst_ms': private});
    expect(lines, [
      'open=unknown width=640 height=480 fps=unknown',
      'open=HEVC width=720 height=480 fps=24000/1001',
      'move=4 native_ms=251 mixed=1 play_ms=101',
      'rendered=80 dropped=2 worst_ms=73',
    ]);
  });

  test('a stamp goes out as it came, and none goes out as no key', () async {
    const good = {'texture': 12, 'duration_ms': 1, 'width': 1, 'height': 1};
    const odd = 'ü\n"\\{}\u0000 9 /store';
    runner((call) => good);
    final device = ChannelPlayerDevice();
    await device.open(1, '/store/abc', 1, stamp: odd);
    await device.open(2, '/store/abc', 2);
    final stamped = calls[0].$3, bare = calls[1].$3;
    expect(stamped, {
      'player': 1,
      'path': '/store/abc',
      'revision': 1,
      'stamp': odd,
    });
    // Not a null value: no key.  The runner refuses a null.
    expect(bare is Map && !bare.containsKey('stamp'), isTrue);
    expect(bare, {'player': 2, 'path': '/store/abc', 'revision': 2});
  });

  test('each refusal is its code and has words; what came with it is '
      'dropped', () async {
    final words = <String>{};
    for (final code in const [
      'unreadable', 'unsupported', 'invalid', 'busy', 'closed', 'playback', //
      'apart',
    ]) {
      runner(
        (call) => throw PlatformException(
          code: code,
          message: 'cannot open /store/abc',
          details: '/store/abc',
        ),
      );
      final device = ChannelPlayerDevice();
      for (final call in [
        device.open(1, '/store/abc', 1),
        device.target(
          1,
          const PlayerTarget(
            revision: 2,
            positionMs: 0,
            rateMilli: 1000,
            playing: false,
          ),
        ),
        device.close(1),
      ]) {
        expect(await kindOf(call), code);
      }
      final text = filmProblem(code);
      expect(text, endsWith('.'));
      expect(text.contains('/store'), isFalse);
      words.add(text);
    }
    expect(words.length, 7);
    expect(
      filmProblem('apart'),
      'The picture and sound of this video are too far apart to play here.',
    );
  });

  test('a code this version does not know is a failure all the same', () async {
    runner((call) => throw PlatformException(code: 'overheated'));
    expect(
      await kindOf(ChannelPlayerDevice().open(1, '/store/abc', 1)),
      'overheated',
    );
    expect(
      filmProblem('overheated'),
      'This video cannot be played (overheated).',
    );
  });

  test('an answer that is not what was promised is refused', () async {
    const good = {'texture': 12, 'duration_ms': 1, 'width': 1, 'height': 1};
    for (final answer in const [
      {'texture': '12', 'duration_ms': 1, 'width': 1},
      {...good, 'audio': 3},
      {...good, 'audio': 'refused', 'audio_format': 3},
      {...good, 'tracks': '3'},
      {...good, 'tracks': -1},
      {...good, 'tracks': 101},
      {...good, 'tracks': 3},
      {...good, 'tracks': 1, 'track_1_playable': false, 'track_1_format': 3},
      {...good, 'sound': 1, 'tracks': 0},
      {...good, 'sound': 1, 'tracks': 1, 'track_1_playable': false},
      {...good, 'tracks': 1, 'track_2_playable': true},
    ]) {
      runner((call) => answer);
      expect(
        await kindOf(ChannelPlayerDevice().open(1, '/store/abc', 1)),
        'unknown',
      );
    }
    // Without a word on sound, and with one this version does not know.
    for (final answer in const [
      good,
      {...good, 'audio': 'surround'},
    ]) {
      runner((call) => answer);
      final surface = await ChannelPlayerDevice().open(1, '/store/abc', 1);
      expect(surface.audio, answer['audio']);
      expect(surface.tracks, isEmpty);
    }
    runner((_) => {...good, 'audio': 'refused', 'audio_format': 'DTS'});
    final old = await ChannelPlayerDevice().open(1, '/store/abc', 1);
    expect(old.tracks.single.format, 'DTS');
    expect(old.tracks.single.playable, isFalse);
  });

  test('a sound failure before preroll identifies the track to skip', () async {
    runner((call) => throw PlatformException(code: 'sound', details: 2));
    await expectLater(
      ChannelPlayerDevice().open(1, '/store/abc', 0),
      throwsA(
        isA<PlayerFailure>().having((e) => (e.kind, e.sound), 'track', (
          'sound',
          2,
        )),
      ),
    );
  });

  test(
    'both players get my volume, also after cancelling the change',
    () async {
      runner(
        (call) => call.method == 'open'
            ? {
                'texture': 7,
                'width': 1,
                'height': 1,
                'duration_ms': 3000,
                'audio': 'available',
                'sound': 1,
                'tracks': 2,
                'track_1_playable': true,
                'track_1_format': 'AAC',
                'track_1_language': 'ja',
                'track_1_name': 'Japanese',
                'track_1_channels': 2,
                'track_1_default': true,
                'track_1_commentary': false,
                'track_1_title': 'Main',
                'track_2_playable': false,
                'track_2_format': 'DTS',
              }
            : null,
      );
      final device = ChannelPlayerDevice()..beginAt(33);
      for (final id in [1, 2]) {
        final answer = await device.openFilm(
          id,
          (
            session: 10,
            id: id,
            size: 99,
            drop: () {},
            gone: Future<void>.value(),
            loads: const Stream<FilmLoad>.empty(),
          ),
          0,
          language: 'ja',
          sound: id == 2 ? 1 : null,
          skip: {2},
        );
        expect(calls[calls.length - 2].$3, {
          'session': 10,
          'film': id,
          'size': 99,
          'player': id,
          'revision': 0,
          'language': 'ja',
          if (id == 2) 'sound': 1,
          'skip_2': true,
        });
        expect(calls.last.$3, {'player': id, 'level': 33, 'muted': false});
        expect(answer.sound, 1);
        final main = answer.tracks.first;
        expect(
          (main.language, main.name, main.title, main.channels, main.isDefault),
          ('ja', 'Japanese', 'Main', 2, true),
        );
        expect(answer.tracks.last.playable, isFalse);
      }
      calls.clear();
      await device.volume(12, muted: true);
      expect(calls.map((e) => e.$3), [
        for (final id in [1, 2]) {'player': id, 'level': 12, 'muted': true},
      ]);
      final free = device.nextClose;
      await device.close(2);
      await free;
      await device.volume(20, muted: false);
      expect(calls.last.$3, {'player': 1, 'level': 20, 'muted': false});
    },
  );

  test('a failed close wakes a sound change waiting for a player', () async {
    final choices = <int?>[];
    runner((call) {
      if (call.method == 'close' && call.arguments['player'] == 1) {
        throw PlatformException(code: 'closed');
      }
      if (call.method != 'open') return null;
      final int? sound = call.arguments['sound'];
      choices.add(sound);
      if (choices.length == 2) throw PlatformException(code: 'busy');
      return {
        'texture': choices.length,
        'duration_ms': 3000,
        'width': 1,
        'height': 1,
        'sound': sound ?? 1,
        'tracks': 2,
        for (final number in [1, 2]) 'track_${number}_playable': true,
      };
    });
    final device = ChannelPlayerDevice();
    final film = MyFilm(
      name: 'Film',
      device: device,
      now: () => 0,
      open: (_) async => (
        session: 10,
        id: choices.length + 1,
        size: 99,
        drop: () {},
        gone: Completer<void>().future,
        loads: const Stream<FilmLoad>.empty(),
      ),
    );
    addTearDown(film.dispose);
    await pumpEventQueue();
    film.chooseSound(2);
    await pumpEventQueue();
    expect(choices, [null, 2]);
    expect(film.surface!.sound, 1);
    expect(await kindOf(device.close(1)), 'closed');
    await pumpEventQueue();
    expect(choices, [null, 2, 2], reason: 'retry after the failed close');
  });

  test(
    'the player gets only the opening and revision of a separate file',
    () async {
      const names = 'en\teng\teng\tEnglish\n';
      final draws = <Map<Object?, Object?>>[];
      runner((call) {
        if (call.method == 'subtitleTracks') {
          return {
            'subtitles': 0,
            'subtitle_texture': 4,
            'subtitle_languages': names,
          };
        }
        if (call.method == 'subtitle') draws.add(call.arguments);
        return null;
      });
      final device = ChannelPlayerDevice();
      final list = await device.subtitleTracks(5);
      expect(list.languages, names);
      expect(list.tracks, isEmpty);
      await device.subtitle(
        5,
        track: 0,
        source: (opening: 11, revision: 23, stream: 0),
        offsetMs: -300,
        width: 640,
        height: 360,
        lift: 30,
        size: 125,
        serial: 9,
      );
      expect(draws.single, {
        'player': 5,
        'track': 0,
        'opening': 11,
        'file': 23,
        'stream': 0,
        'offset_ms': -300,
        'width': 640,
        'height': 360,
        'lift': 30,
        'size': 125,
        'serial': 9,
      });
      await device.subtitle(
        5,
        track: 0,
        width: 640,
        height: 360,
        lift: 30,
        size: 125,
        serial: 10,
      );
      expect(draws.last.containsKey('opening'), isFalse);
      expect(draws.last.containsKey('file'), isFalse);
      expect(draws.last.containsKey('stream'), isFalse);
      expect(draws.last.containsKey('offset_ms'), isFalse);
    },
  );

  test(
    'only the visible player draws and a failed layer leaves it playing',
    () async {
      final lists = <int, Completer<Object?>>{};
      final draws = <Map<Object?, Object?>>[];
      final players = <int>[];
      runner((call) {
        final int player = call.arguments['player'];
        if (call.method == 'open') {
          players.add(player);
          return {
            'texture': players.length,
            'duration_ms': 3000,
            'width': 640,
            'height': 360,
            'sound': call.arguments['sound'] ?? 1,
            'tracks': 2,
            'track_1_playable': true,
            'track_2_playable': true,
            'track_1_language': 'ja',
            'track_2_language': 'en',
            'has_subtitles': true,
          };
        }
        if (call.method == 'subtitleTracks') {
          return (lists[player] = Completer<Object?>()).future;
        }
        if (call.method == 'subtitle') draws.add(call.arguments);
        return null;
      });
      final film = MyFilm(
        name: 'Film',
        device: ChannelPlayerDevice(),
        now: () => 0,
        open: (_) async => (
          session: 10,
          id: players.length + 1,
          size: 99,
          drop: () {},
          gone: Completer<void>().future,
          loads: const Stream<FilmLoad>.empty(),
        ),
      );
      addTearDown(film.dispose);
      Future<void> arrive(int player) async {
        await emit({
          'event': 'aligned',
          'player': player,
          'revision': 1,
          'position_ms': 50,
          'at_us': 0,
          'rate_milli': 1000,
          'playing': true,
        });
        await pumpEventQueue();
      }

      const answer = {
        'subtitles': 1,
        'subtitle_texture': 7,
        'subtitle_1_playable': true,
        'subtitle_1_language': 'fr',
        'subtitle_1_title': 'SDH',
        'subtitle_1_forced': true,
      };
      await pumpEventQueue();
      final first = players.single;
      await arrive(first);
      expect(film.phase, FilmPhase.playing, reason: 'list has not answered');
      final words = film.subtitles;
      film.chooseSound(2);
      await pumpEventQueue();
      final second = players.last;
      expect(lists.keys, [first]);
      lists[first]!.complete(answer);
      await pumpEventQueue();
      expect(words.tracks.single.hearing, isTrue);
      expect(words.tracks.single.forced, isTrue);
      words.layout(1, fullscreen: false, width: 640, height: 360);
      words.choose(1);
      await pumpEventQueue();
      expect(draws.single['player'], first);
      expect(words.texture, 7);
      words.resize(125);
      await pumpEventQueue();
      expect(draws.last['size'], 125);
      await arrive(second);
      expect(words.texture, isNull);
      words.layout(1, fullscreen: false, width: 960, height: 540);
      await pumpEventQueue();
      expect(draws, hasLength(2), reason: 'the new player is listing tracks');
      lists[second]!.complete({...answer, 'subtitle_texture': 8});
      await pumpEventQueue();
      expect(words.texture, 8);
      expect(draws.last['width'], 960);
      expect(draws.last['height'], 540);
      expect(draws.last['size'], 125);
      expect(words.number, 1, reason: 'manual choice across languages');
      expect(words.failed, isFalse);
      expect(draws.last['player'], second);
      final old = draws.last['serial'];
      words.layout(2, fullscreen: true, width: 8192, height: 4608, lift: 240);
      words.layout(1, fullscreen: false, width: 320, height: 180);
      await pumpEventQueue();
      expect(draws.last['width'], 4096);
      expect(draws.last['lift'], 120);
      words.hide(2);
      await pumpEventQueue();
      expect(draws.last['width'], 320);
      Future<void> fail(int player, Object? serial) async {
        await emit({
          'event': 'subtitle_failed',
          'player': player,
          'serial': serial,
        });
        await pumpEventQueue();
      }

      await fail(first, draws.last['serial']);
      await fail(second, old);
      expect(words.texture, 8);
      await fail(second, draws.last['serial']);
      expect(words.texture, isNull);
      expect(words.failed, isTrue);
      expect(film.phase, FilmPhase.playing);
      expect(film.problem, isNull);
      words.choose(0);
      await pumpEventQueue();
      expect(draws.last['track'], 0);
      final before = draws.length;
      film.chooseSound(1);
      await pumpEventQueue();
      await arrive(players.last);
      lists[players.last]!.complete({...answer, 'subtitle_1_language': 'ja'});
      await pumpEventQueue();
      expect(words.tracks.single.forced, isTrue);
      expect(words.number, 0, reason: 'Off includes foreign parts this film');
      expect(words.failed, isFalse);
      expect(draws, hasLength(before));
      film.chooseSound(2);
      await pumpEventQueue();
      await arrive(players.last);
      lists[players.last]!.complete({...answer, 'subtitle_texture': -1});
      await pumpEventQueue();
      expect(words.failed, isTrue);
      expect(words.canChoose(words.tracks.single), isFalse);
      words.toggle();
      words.choose(0);
      words.preferencesLoaded();
      await pumpEventQueue();
      expect(words.failed, isTrue, reason: 'the layer is unavailable');
      expect(words.texture, isNull);
      expect(draws, hasLength(before));
      expect(film.phase, FilmPhase.playing);
      expect(film.problem, isNull);
      film.chooseSound(1);
      await pumpEventQueue();
      await arrive(players.last);
      film.close();
      lists[players.last]!.complete(answer);
      await pumpEventQueue();
      expect(words.tracks, isEmpty);
      expect(words.texture, isNull);
    },
  );

  test('a silent player keeps mute for a later voice output', () async {
    const answer = {
      'texture': 7,
      'width': 1,
      'height': 1,
      'duration_ms': 3000,
      'audio': 'silent',
      'sound': 1,
      'tracks': 1,
      'track_1_playable': true,
    };
    final late = Completer<Object?>();
    runner(
      (call) => switch ((call.method, call.arguments)) {
        ('open', {'player': 1}) => answer,
        ('open', _) => late.future,
        _ => null,
      },
    );
    final device = ChannelPlayerDevice();
    await device.open(1, '/store/first', 0);
    final pending = device.open(2, '/store/second', 0);
    await device.volume(25, muted: true);
    expect(calls.last.$3, {'player': 1, 'level': 25, 'muted': true});
    await device.close(2);
    late.complete(answer);
    await pending;
    expect(
      calls.last.$2,
      'close',
      reason: 'a late reply cannot restore volume',
    );
    await device.close(1);
    expect(device.sound, isNull);
  });

  test('a runner without a player says so for every method, and listening '
      'to it is no error', () async {
    // Nothing answers: an older runner, or the web.
    final device = ChannelPlayerDevice();
    final heard = <Object>[];
    final listening = device.events.listen(heard.add, onError: heard.add);
    final target = const PlayerTarget(
      revision: 2,
      positionMs: 0,
      rateMilli: 1000,
      playing: false,
    );
    expect(await kindOf(device.open(1, '/store/abc', 1)), PlayerFailure.absent);
    expect(await kindOf(device.target(1, target)), PlayerFailure.absent);
    expect(await kindOf(device.close(1)), PlayerFailure.absent);
    await listening.cancel();
    await pumpEventQueue();
    expect(heard, isEmpty);
    expect(
      filmProblem(PlayerFailure.absent),
      'Lalia cannot play videos on this computer yet.',
    );
  });

  test(
    'events are heard while listened to, whatever else they carry',
    () async {
      runner((call) => null);
      final device = ChannelPlayerDevice();
      final heard = <PlayerEvent>[];
      final errors = <Object>[];
      final listening = device.events.listen(heard.add, onError: errors.add);
      await pumpEventQueue();
      // Listening is told to the runner before anything is opened.
      expect(calls.map((c) => (c.$1, c.$2)), [('events', 'listen')]);
      final base = {'player': 3, 'revision': 8, 'later': 'ignored'};
      await emit({
        ...base,
        'event': 'aligned',
        'rate_milli': 2000,
        'playing': true,
        'position_ms': 1500,
        'at_us': 9000999,
      });
      await emit({
        ...base,
        'event': 'position',
        'position_ms': 1600,
        'at_us': 9100000,
        'rate_milli': 2000,
        'playing': true,
      });
      // Each of these says where the player is, as `position` does.
      final where = {
        ...base,
        'position_ms': 1700,
        'at_us': 9200000,
        'rate_milli': 2000,
        'playing': false,
      };
      await emit({...where, 'event': 'stalled'});
      await emit({...where, 'event': 'resumed'});
      await emit({...where, 'event': 'ended'});
      await emit({...base, 'event': 'error', 'kind': 'playback'});
      // One a newer runner adds, with nothing this version knows in it.
      await emit({'event': 'subtitles', 'tracks': 2});
      // And one it says of a player: heard as that and no more.
      await emit({...base, 'event': 'buffering', 'percent': 40});
      await emit({...base, 'event': 'error', 'kind': 'sound', 'sound': 2});
      await pumpEventQueue();
      expect(errors, isEmpty);
      expect(heard.map((e) => e.runtimeType), [
        PlayerAligned, PlayerPosition, PlayerStalled, PlayerResumed, //
        PlayerEnded, PlayerBroke, PlayerOther, PlayerBroke,
      ]);
      for (final event in heard) {
        expect((event.player, event.revision), (3, 8));
      }
      final aligned = heard[0];
      // Microseconds of the monotonic clock, kept as its milliseconds.
      expect(aligned is PlayerAligned && aligned.positionMs == 1500, isTrue);
      expect(aligned is PlayerAligned && aligned.atMs == 9000, isTrue);
      final position = heard[1];
      expect(
        position is PlayerPosition &&
            position.positionMs == 1600 &&
            position.atMs == 9100 &&
            position.rateMilli == 2000 &&
            position.playing,
        isTrue,
      );
      final resumed = heard[3];
      expect(
        resumed is PlayerResumed &&
            resumed.positionMs == 1700 &&
            resumed.atMs == 9200,
        isTrue,
      );
      final broke = heard[5];
      expect(broke is PlayerBroke && broke.kind == 'playback', isTrue);
      final decoder = heard.last;
      expect(decoder is PlayerBroke && decoder.sound == 2, isTrue);

      // One that is not what it says is refused, loudly.
      await emit({...where, 'event': 'aligned', 'position_ms': '1500'});
      await emit({...base, 'event': 'ended'});
      await emit('aligned');
      await pumpEventQueue();
      expect(errors.length, 3);
      expect(errors.every((e) => e is PlayerFailure), isTrue);

      // No longer listened to, the runner is told, and nothing is heard.
      await listening.cancel();
      await pumpEventQueue();
      expect(calls.last.$2, 'cancel');
      await emit({...where, 'event': 'ended'});
      await pumpEventQueue();
      expect(heard.length, 8);
    },
  );
}
