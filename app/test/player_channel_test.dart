// The player over its channels (`lib/ui/player_channel.dart`), with the
// test's messenger standing for the runner.

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/player_device.dart';
import 'package:lalia/ui/player.dart';
import 'package:lalia/ui/player_channel.dart';

const MethodChannel methods = MethodChannel('lalia/player');
const MethodChannel stream = MethodChannel('lalia/player/events');
const MethodCodec codec = StandardMethodCodec();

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
      final text = failureText(code);
      expect(text, endsWith('.'));
      expect(text.contains('/store'), isFalse);
      words.add(text);
    }
    expect(words.length, 6);
  });

  test('a code this version does not know is a failure all the same', () async {
    runner((call) => throw PlatformException(code: 'overheated'));
    expect(
      await kindOf(ChannelPlayerDevice().open(1, '/store/abc', 1)),
      'overheated',
    );
    expect(failureText('overheated'), 'This device could not play this video.');
  });

  test('an answer that is not what was promised is refused', () async {
    const good = {'texture': 12, 'duration_ms': 1, 'width': 1, 'height': 1};
    for (final answer in const [
      {'texture': '12', 'duration_ms': 1, 'width': 1},
      {...good, 'audio': 3},
      {...good, 'audio': 'refused', 'audio_format': 3},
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
      {...good, 'audio': 'refused'},
      {...good, 'audio': 'refused', 'audio_format': 'DTS'},
    ]) {
      runner((call) => answer);
      final surface = await ChannelPlayerDevice().open(1, '/store/abc', 1);
      expect(surface.audio, answer['audio']);
      expect(surface.audioFormat, answer['audio_format']);
    }
  });

  test('a runner without a player is "No player on this device yet", for '
      'every method, and listening to it is no error', () async {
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
    expect(failureText(PlayerFailure.absent), 'No player on this device yet');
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
      await pumpEventQueue();
      expect(errors, isEmpty);
      expect(heard.map((e) => e.runtimeType), [
        PlayerAligned, PlayerPosition, PlayerStalled, PlayerResumed, //
        PlayerEnded, PlayerBroke, PlayerOther,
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
      expect(heard.length, 7);
    },
  );
}
