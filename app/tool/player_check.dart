// Linux smoke test. Run via tool/linux-player.py for fixtures and pixel checks.
import 'dart:async';
import 'dart:ffi' show DynamicLibrary;
import 'dart:io';

import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/rendering.dart' show RenderParagraph;
import 'package:flutter/services.dart';
import 'package:lalia/core/protocol.dart' show Command;
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/desktop_files.dart';
import 'package:lalia/ui/model.dart' show Inject;
import 'package:lalia/ui/store.dart';

import 'painted.dart';

const player = MethodChannel('lalia/player');
const events = EventChannel('lalia/player/events');

Never fail(Object reason) {
  stderr.writeln('player_check: FAIL: $reason');
  exit(1);
}

void check(bool ok, Object reason) {
  if (!ok) fail(reason);
}

Future<void> command(String method, Map<String, Object> args) async {
  final result = await player.invokeMethod<Object?>(method, args);
  check(result == null, '$method returned $result');
}

Future<void> reject(
  String method,
  Map<String, Object?> args, [
  String code = 'invalid',
  String? format,
]) async {
  try {
    await player.invokeMethod<Object?>(method, args);
  } on PlatformException catch (e) {
    check(e.code == code, '$method expected $code: $e');
    final named = switch (e.details) {
      final String name => format != null && name.contains(format),
      _ => format == null,
    };
    check(named, '$method expected to name $format: $e');
    return;
  }
  fail('$method accepted $args');
}

void main() {
  runZonedGuarded(run, (error, _) => fail(error));
}

Future<void> doubleClickWord(Store store) async {
  const text = 'select planet here';
  store.dispatch(
    Inject(
      Command.incoming(
        chat: store.state.activeChat!,
        id: 'primary',
        author: 'mira',
        text: text,
        ts: 1,
      ),
    ),
  );
  final binding = WidgetsBinding.instance;
  await binding.endOfFrame;
  Offset? point;
  void locate(RenderObject render) {
    if (render is RenderParagraph && render.text.toPlainText() == text) {
      final box = render
          .getBoxesForSelection(
            const TextSelection(baseOffset: 7, extentOffset: 13),
          )
          .single;
      point = render.localToGlobal(box.toRect().center);
    } else {
      render.visitChildren(locate);
    }
  }

  locate(binding.renderViews.single);
  final position = point ?? fail('missing transcript body');
  const mouse = PointerDeviceKind.mouse;
  const device = 901;
  binding.handlePointerEvent(
    PointerAddedEvent(device: device, kind: mouse, position: position),
  );
  for (final pointer in [1, 2]) {
    binding.handlePointerEvent(
      PointerDownEvent(
        device: device,
        pointer: pointer,
        kind: mouse,
        position: position,
      ),
    );
    binding.handlePointerEvent(
      PointerUpEvent(
        device: device,
        pointer: pointer,
        kind: mouse,
        position: position,
      ),
    );
  }
  binding.handlePointerEvent(
    PointerRemovedEvent(device: device, kind: mouse, position: position),
  );
  await binding.endOfFrame;
}

// Two independent GTK clients on linux-player's disposable X display.
// The harness starts the second only after the first acquired PRIMARY.
Future<Never> checkPrimary(String role) async {
  final store = Store(ReferenceCore(), clientId: 'primary');
  runApp(LaliaApp(store: store));
  await WidgetsBinding.instance.endOfFrame;
  Future<String?> read() => desktopPaths.invokeMethod<String>('getPrimary');
  const first = '14:23 <猫> first\n14:24 <Kim> ↳ reply';
  const second = 'another client';
  if (role == 'first') {
    await Clipboard.setData(const ClipboardData(text: 'explicit'));
    final old = claimPrimary('old');
    final current = claimPrimary(first);
    refreshPrimary(old, 'obsolete');
    releasePrimary(old);
    check(await read() == first, 'old pane cleared the current selection');
    refreshPrimary(current, 'updated');
    check(await read() == 'updated', 'owned PRIMARY was not refreshed');
    releasePrimary(current);
    check(await read() == null, 'owned PRIMARY was not cleared');
    final claim = claimPrimary(first);
    check(await read() == first, 'could not reclaim PRIMARY');
    final chat = store.state.activeChat!;
    final focus = FocusManager.instance.primaryFocus!;
    final editor = focus.context!.findAncestorStateOfType<EditableTextState>()!;
    await pasteInComposer(
      store,
      chat,
      focus,
      primaryAt: editor.renderEditable.localToGlobal(Offset.zero),
      cause: SelectionChangedCause.tap,
    );
    await WidgetsBinding.instance.endOfFrame;
    check(store.state.conv(chat).draft == first, 'composer paste failed');
    check(await read() == first, 'composer paste consumed PRIMARY');
    await doubleClickWord(store);
    check(await read() == 'planet', 'double click did not claim PRIMARY');
    stdout.writeln('primary: ready');
    await stdin.first;
    check(await read() == second, 'second owner did not replace PRIMARY');
    await desktopPaths.invokeMethod<void>('refreshPrimary', 'obsolete');
    check(await read() == second, 'refresh stole another owner’s PRIMARY');
    releasePrimary(claim);
    check(await read() == second, 'cleared another owner’s PRIMARY');
    check(
      (await Clipboard.getData(Clipboard.kTextPlain))?.text == 'explicit',
      'PRIMARY changed CLIPBOARD',
    );
  } else {
    check(await read() == 'planet', 'double-click selection unavailable');
    claimPrimary(second);
    check(await read() == second, 'second claim failed');
    stdout.writeln('primary: ready');
    await stdin.first;
    check(await read() == second, 'second owner lost PRIMARY');
  }
  exit(0);
}

// linux-player.py --stream supplies a socket and signals each distant
// read on stdin. Neither distant target can ever finish its preroll.
Future<Never> checkReplacement(String tmp, int size) async {
  runApp(const SizedBox.shrink());
  DynamicLibrary.open('$tmp/liblalia_api.so');
  final aligned = Completer<void>();
  final subscription = events.receiveBroadcastStream().listen((data) {
    if (data case {
      'player': 1,
      'revision': 3,
      'event': 'aligned',
      'position_ms': 240,
      'playing': false,
    }) {
      aligned.complete();
    } else if (!aligned.isCompleted ||
        data['event'] != 'position' ||
        data['revision'] != 3) {
      fail('unexpected event: $data');
    }
  }, onError: fail);
  await player.invokeMethod<Object?>('open', {
    'player': 1,
    'revision': 0,
    'session': 1,
    'film': 1,
    'size': size,
  });
  Future<void> jump(int revision, int ms) => command('target', {
    'player': 1,
    'revision': revision,
    'position_ms': ms,
    'playing': false,
    'rate_milli': 1000,
  });
  final blocked = StreamIterator(stdin);
  await jump(1, 32000);
  check(await blocked.moveNext(), 'missing first read');
  await jump(2, 44000);
  check(await blocked.moveNext(), 'missing second read');
  await blocked.cancel();
  await jump(3, 240);
  await jump(2, 32000);
  await jump(3, 44000);
  await aligned.future;
  await command('close', {'player': 1});
  await subscription.cancel();
  stdout.writeln('player_check: PASS');
  await stdout.flush();
  exit(0);
}

Future<void> run() async {
  final binding = WidgetsFlutterBinding.ensureInitialized();
  FlutterError.onError = (details) => fail(details.exception);
  if (Platform.environment['LALIA_PRIMARY_CHECK'] case final role?) {
    await checkPrimary(role);
  }
  final path = Platform.environment['LALIA_PLAYER_FIXTURE'];
  final tmp = Platform.environment['TMPDIR'];
  if (path == null || !path.startsWith('/') || !File(path).existsSync()) {
    fail('LALIA_PLAYER_FIXTURE must name an existing absolute file');
  }
  if (tmp == null || !tmp.startsWith('/')) fail('Set TMPDIR to scratch');
  if (Platform.environment['LALIA_CHECK_STREAM'] == '1') {
    await checkReplacement(tmp, File(path).lengthSync());
  }
  if (Platform.environment['LALIA_LAUNCH_PROBE'] == '1') {
    const launcher = MethodChannel('lalia/launch');
    final launched = Directory(tmp)
        .watch(events: FileSystemEvent.create)
        .firstWhere(
          (e) => e.path == '$tmp/launched' || e.path == '$tmp/wrong-launch',
        );
    final ok = await launcher.invokeMethod<bool>('open', 'lalia-check:open');
    check(ok == true, 'private launch handler failed');
    check((await launched).path == '$tmp/launched', 'Launch overrides leaked');
    stdout.writeln('player_check: launch environment restored');
  }

  final texture = ValueNotifier<int?>(null);
  runApp(
    Center(
      child: ValueListenableBuilder<int?>(
        valueListenable: texture,
        builder: (context, id, child) => SizedBox(
          width: 160,
          height: 90,
          child: id == null ? null : Texture(textureId: id),
        ),
      ),
    ),
  );

  final tail = Platform.environment['LALIA_TAIL_MS'];
  if (tail != null) {
    check(
      Platform.environment['GST_PLUGIN_PATH_1_0'] == '$tmp/host-plugins' &&
          Platform.environment['GST_REGISTRY_1_0'] == '$tmp/host-registry',
      'runner leaked its private media configuration',
    );
  }
  // Seek well beyond the shorter track. The longer one must not block
  // the demuxer before it can finish prerolling both sinks.
  final pauseMs = int.parse(tail ?? '3600');
  final duration = int.parse(
    Platform.environment['LALIA_DURATION_MS'] ?? '4000',
  );
  final late = int.parse(Platform.environment['LALIA_LATE_MS'] ?? '$pauseMs');
  final seeks = {
    1: 3000,
    2: 500,
    3: pauseMs,
    4: 0,
    5: duration,
    6: 0,
    7: late,
    8: 1800,
  };
  Map<String, Object> target(
    int revision, {
    bool play = false,
    int rate = 1000,
    int? position,
  }) => {
    'player': 1,
    'revision': revision,
    'position_ms': position ?? seeks[revision]!,
    'playing': play,
    'rate_milli': rate,
  };

  // Keep listening across method replies: an event can precede its reply.
  final moving = Completer<void>();
  final paused = Completer<void>();
  final ended = Completer<void>();
  final atEnd = Completer<void>();
  final rewound = Completer<void>();
  final tailEnded = Completer<void>();
  var tailStarted = 0;
  final aligned = <int>{};
  // By player: it plays, and Flutter has a picture past 1.3 s of it.
  final shows = <int, Completer<void>>{};
  final changes = <int, Completer<int>>{};
  final finishes = <int, Completer<int>>{};
  final started = <int, int>{};
  var advanced = false;
  var startUs = 0;
  var startMs = 0;
  var lastRevision = 0;
  final subscription = events.receiveBroadcastStream().listen(
    (Object? data) {
      if (data case {'event': 'error'}) fail('playback failed: $data');
      if (data case {
        'player': int id,
        'revision': int rev,
        'event': String name,
        'position_ms': int ms,
        'at_us': int us,
      }) {
        if (id != 1) {
          if (name == 'aligned' && rev == 1) changes[id]?.complete(ms);
          if (name == 'ended' && rev == 1) finishes[id]?.complete(ms);
          // A reused texture can still report the preceding film's picture.
          if (name == 'aligned') started[id] = us;
          final shown = data['displayed_ns'];
          final copied = data['copied_at_us'];
          final start = started[id];
          if (name == 'position' &&
              shown is int &&
              shown > 1300000000 &&
              start != null &&
              copied is int &&
              copied >= start) {
            final seen = shows[id];
            if (seen != null && !seen.isCompleted) seen.complete();
          }
          return;
        }
        check(rev >= lastRevision && rev <= 8, 'unexpected revision: $data');
        lastRevision = rev;
        if (rev == 3 || rev == 5) {
          check(data['playing'] == false, 'expected paused: $data');
        }
        switch (name) {
          case 'aligned':
            if (rev == 0) return;
            check(aligned.add(rev), 'duplicate alignment: $data');
            check((ms - seeks[rev]!).abs() <= 250, 'wrong seek: $data');
            if (rev == 3) paused.complete();
            if (rev == 5) check(ms == seeks[5], 'not at duration: $data');
            if (rev == 6) rewound.complete();
            if (rev == 7 && tail != null) {
              check(data['playing'] == true, 'tail did not start: $data');
              tailStarted = us;
            }
          case 'position':
            check(aligned.contains(rev), 'position before alignment: $data');
            if (rev == 4) {
              check(data['rate_milli'] == 1500, 'wrong playback rate: $data');
              // Measure between moving samples, excluding device startup.
              if (startUs == 0 && ms > seeks[4]!) {
                startUs = us;
                startMs = ms;
              }
            }
            if (rev == 2 &&
                aligned.contains(2) &&
                ms > seeks[2]! &&
                !moving.isCompleted) {
              moving.complete();
            }
            if (rev == 4 && ms - startMs >= 1200 && !advanced) {
              final elapsed = us - startUs;
              final progress = ms - startMs;
              check(
                (progress - elapsed * 1.5 / 1000).abs() < 200,
                'expected 1.5x: $progress ms over $elapsed us',
              );
              advanced = true;
              stdout.writeln('player_check: playing');
            }
          case 'ended':
            check(
              (rev == 4 || rev == 5 || rev == 7 && tail != null) &&
                  aligned.contains(rev) &&
                  advanced &&
                  ms == seeks[5] &&
                  data['playing'] == false,
              'unexpected end: $data',
            );
            if (rev == 4) {
              ended.complete();
            } else if (rev == 5) {
              atEnd.complete();
            } else {
              check(
                us - tailStarted >= (ms - late - 250) * 1000,
                'ended before playing the remaining track: $data',
              );
              tailEnded.complete();
            }
          case 'starved':
          case 'stalled':
          case 'resumed':
            break;
          default:
            fail('unexpected event: $data');
        }
      } else {
        fail('malformed event: $data');
      }
    },
    onError: fail,
    onDone: () => fail('event stream ended'),
  );

  Map<String, Object> open(int id) => {
    'player': id,
    'path': path,
    'revision': 0,
  };
  if (Platform.environment['LALIA_INCOMPLETE'] == '1') {
    await reject('open', open(1), 'package');
    stdout.writeln('player_check: PASS');
    exit(0);
  }
  stdout.writeln('player_check: preroll');
  final info = await player.invokeMethod<Object?>('open', open(1));
  if (info case {
    'texture': int id,
    'duration_ms': int ms,
    'width': 160,
    'height': 90,
    'audio': String audio,
  }) {
    final expected = Platform.environment['LALIA_EXPECT_AUDIO'];
    if (expected != null) check(audio == expected, 'expected $expected: $info');
    check(id >= 0 && (ms - duration).abs() <= 100, 'bad preroll: $info');
    seeks[5] = ms;
    texture.value = id;
    await binding.endOfFrame;
  } else {
    fail('bad preroll: $info');
  }

  await reject('open', open(1), 'busy');
  final codecs = Platform.environment['LALIA_CODECS']?.split('\n') ?? [];
  final unheard = Platform.environment['LALIA_REFUSED_SOUND'];
  for (final (index, name) in [...codecs, ?unheard].indexed) {
    final id = 13 + index;
    final request = {...open(id), 'path': '$tmp/$name'};
    final result = await player.invokeMethod<Object?>('open', request);
    final first = texture.value;
    if (result case {
      'texture': int picture,
      'width': 160,
      'height': 90,
      'duration_ms': int ms,
      'audio': String audio,
    }) {
      final length = name.endsWith('.m2ts') ? 16000 : 4000;
      check((ms - length).abs() < 100, 'bad $name duration: $ms');
      if (name == unheard) {
        check(
          audio == 'none' &&
              result['sound'] == null &&
              switch (result) {
                {
                  'tracks': 1,
                  'track_1_format': final String format,
                  'track_1_playable': false,
                } =>
                  format.contains('ALAC'),
                _ => false,
              },
          'expected refused ALAC sound for $name: $result',
        );
      } else {
        check(
          audio == 'available' || audio == 'silent',
          'missing audio for $name: $result',
        );
        if (name.endsWith('.m2ts')) {
          final format = '${result['track_1_format']}';
          final correct = name.contains('tagged')
              ? format.startsWith('AC-3 (')
              : name.contains('AC3')
              ? format == 'AC-3 / E-AC-3'
              : format.startsWith('DTS');
          check(
            result['sound'] == 1 && correct,
            'wrong sound for $name: $result',
          );
        }
      }
      texture.value = picture;
    } else {
      fail('missing video or audio for $name: $result');
    }
    final seen = shows[id] = Completer<void>();
    final looked = Directory(tmp)
        .watch(events: FileSystemEvent.create)
        .firstWhere((event) => event.path == '$tmp/$name.checked');
    await command('target', {
      ...target(1, position: 1000, play: true),
      'player': id,
    });
    await seen.future;
    await painted();
    // The harness looks at the colours now.
    stdout.writeln('player_check: shows $name');
    await looked;
    texture.value = first;
    await binding.endOfFrame;
    await command('close', {'player': id});
    stdout.writeln('player_check: $name decoded');
  }
  var changing = 50;
  // Matroska sends a gap before late sound. Its provisional format can
  // differ from the first frame. A short track may have no frames left.
  if (codecs.isNotEmpty) {
    for (final name in ['late-ac3', 'late-eac3', 'short', 'change']) {
      final id = changing++;
      final short = name == 'short';
      final sound = short ? 2 : 1;
      final answer = await player.invokeMapMethod<Object?, Object?>('open', {
        ...open(id),
        'path': '$tmp/$name.mkv',
        'sound': sound,
      });
      check(answer?['sound'] == sound, '$name: $answer');
      final finish = finishes[id] = Completer<int>();
      final arrived = changes[id] = Completer<int>();
      final position = short ? 4800 : 0;
      await command('target', {
        ...target(1, position: position, play: true),
        'player': id,
      });
      final ms = await arrived.future;
      check((ms - position).abs() <= 100, '$name aligned at $ms ms');
      final end = await finish.future;
      check((end - 6000).abs() <= 100, '$name ended at $end ms');
      await command('close', {'player': id});
      stdout.writeln('player_check: $name.mkv played to the end');
    }
  }
  for (final name in codecs.where((name) => name.endsWith('-AC3-DTS.m2ts'))) {
    final id = changing++;
    final answer = await player.invokeMapMethod<Object?, Object?>('open', {
      ...open(id),
      'path': '$tmp/$name',
      'sound': 2,
    });
    check(
      answer?['tracks'] == 2 &&
          answer?['sound'] == 2 &&
          answer?['track_1_format'] == 'AC-3 / E-AC-3' &&
          '${answer?['track_2_format']}'.contains('DTS'),
      'missing second sound for $name: $answer',
    );
    final arrived = changes[id] = Completer<int>();
    await command('target', {...target(1, position: 1000), 'player': id});
    final ms = await arrived.future;
    check((ms - 1000).abs() <= 100, '$name aligned at $ms ms');
    await command('close', {'player': id});
  }
  for (final name
      in Platform.environment['LALIA_TRACKS']?.split('\n') ?? <String>[]) {
    for (final (args, selected) in [
      (const <String, Object>{}, 2),
      (const <String, Object>{'language': 'ja'}, 3),
      (const <String, Object>{'language': 'en'}, 2),
      (const <String, Object>{'sound': 1, 'language': 'ja'}, 1),
      (const <String, Object>{'skip_2': true, 'skip_3': true}, 1),
    ]) {
      final id = changing++;
      final answer = await player.invokeMapMethod<Object?, Object?>('open', {
        ...open(id),
        'path': '$tmp/$name',
        ...args,
      });
      check(answer?['sound'] == selected, '$name $args: $answer');
      check(switch (answer) {
        {
          'tracks': 3,
          'track_1_commentary': true,
          'track_1_language': 'en',
          'track_2_default': true,
          'track_2_language': 'fr',
          'track_3_language': 'ja',
          'track_3_name': 'Japanese',
        } =>
          true,
        _ => false,
      }, '$name tracks: $answer');
      final arrived = changes[id] = Completer<int>();
      await command('target', {...target(1, position: 1000), 'player': id});
      final ms = await arrived.future;
      check((ms - 1000).abs() <= 100, '$name $args: aligned at $ms ms');
      await command('close', {'player': id});
    }
  }
  final vc1 = Platform.environment['LALIA_REFUSED_VC1'];
  if (vc1 != null) {
    final watch = Stopwatch()..start();
    await reject(
      'open',
      {...open(42), 'path': '$tmp/$vc1'},
      'unsupported',
      'VC-1',
    );
    check(watch.elapsed.inSeconds < 2, 'slow refusal of $vc1');
    stdout.writeln('player_check: refused $vc1 by name');
  }
  final m2ts = Platform.environment['LALIA_REFUSED_TRANSPORT'];
  if (m2ts != null) {
    await reject('open', {...open(41), 'path': '$tmp/$m2ts'}, 'unsupported');
    stdout.writeln('player_check: Guix refused $m2ts');
  }
  final refused = Platform.environment['LALIA_REFUSED'];
  if (refused != null) {
    await reject(
      'open',
      {...open(40), 'path': '$tmp/$refused'},
      'unsupported',
      'AV1',
    );
  }
  final lateSound = Platform.environment['LALIA_LATE_SOUND'];
  if (lateSound != null) {
    final result = await player.invokeMethod<Object?>('open', {
      ...open(8),
      'path': lateSound,
    });
    if (result case {'audio': 'available' || 'silent'}) {
      await command('close', {'player': 8});
    } else {
      fail('missing late sound: $result');
    }
  }
  final skewed = Platform.environment['LALIA_SKEW_FIXTURE'];
  if (skewed != null) {
    await reject('open', {...open(9), 'path': skewed}, 'apart');
  }
  await player.invokeMethod<Object?>('open', open(5));
  await reject('open', open(3), 'busy');
  await command('close', {'player': 5});
  await reject('target', {...target(1), 'revision': -1});
  await reject('target', {...target(1), 'playing': 'yes'});
  // Speeds that nobody tried.
  await reject('target', target(1, rate: 249));
  await reject('target', target(1, rate: 4001));
  stdout.writeln('player_check: replace, ignore stale and duplicate');
  // The harness listens to the whole play further down, and to nothing else.
  // So it does not hear whether sound from before the jump is left after it.
  Future<void> mute(bool on) =>
      command('volume', {'player': 1, 'level': 100, 'muted': on});
  await mute(true);
  await Future.wait([
    command('target', target(1)),
    command('target', target(2, play: true)),
    command('target', target(1, position: 3500)),
    command('target', target(2, position: 3500)),
  ]);
  await moving.future;
  stdout.writeln('player_check: pause');
  await command('target', target(3));
  await paused.future;
  await mute(false);
  stdout.writeln('player_check: play at 1.5x to EOS');
  // Arm before 'playing'. Even after EOS, keep the last picture mounted
  // until the harness has captured and checked it.
  final checked = File(path).parent
      .watch(events: FileSystemEvent.create)
      .firstWhere((event) => event.path == '$path.checked');
  await command('target', target(4, play: true, rate: 1500));
  await ended.future;
  await checked;
  stdout.writeln('player_check: end boundary and rewind');
  await command('target', target(5, play: true));
  await atEnd.future;
  await command('target', target(6));
  await rewound.future;
  if (tail != null) {
    stdout.writeln('player_check: play remaining track');
    await command('target', target(7, play: true));
    await tailEnded.future;
  }
  await Future.wait([
    command('target', target(8)),
    command('close', {'player': 1}),
  ]);
  texture.value = null;
  await binding.endOfFrame;

  stdout.writeln('player_check: close during open, invalid inputs');
  Future<void> interruptedOpen() async {
    try {
      await player.invokeMethod<Object?>('open', open(2));
    } on PlatformException catch (e) {
      // Close may cancel preroll or arrive just after it succeeds.
      check(e.code == 'closed', 'unexpected open failure: $e');
    }
  }

  await Future.wait([
    interruptedOpen(),
    command('close', {'player': 2}),
  ]);
  await reject('open', open(0));
  await reject('open', {...open(12), 'stamp': null});
  await reject('open', {...open(10), 'stamp': 0});
  await reject('open', {...open(11), 'stamp': 'replaced'}, 'unreadable');
  await reject('open', {...open(3), 'revision': -1});
  await reject('target', target(7), 'closed');
  await reject('open', {...open(3), 'path': tmp}, 'unreadable');
  await reject('open', {...open(3), 'path': 'https://example.org/movie'});
  final dir = await Directory(tmp).createTemp('player-check-');
  try {
    final bad = await File('${dir.path}/bad.webm').writeAsString('not WebM');
    final link = await Link('${dir.path}/link').create(path);
    await reject('open', {...open(3), 'path': link.path}, 'unreadable');
    await reject('open', {...open(4), 'path': bad.path}, 'unsupported');
  } finally {
    await dir.delete(recursive: true);
  }
  await player.invokeMethod<Object?>('open', open(6));
  await subscription.cancel();
  await reject('target', {...target(1), 'player': 6}, 'closed');
  await reject('open', open(7), 'closed');
  stdout.writeln('player_check: PASS');
  exit(0);
}
