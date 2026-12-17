// Linux smoke test. Run via tool/linux-player.py for fixtures and pixel checks.
import 'dart:async';
import 'dart:convert';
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
import 'package:lalia/ui/voice_channel.dart';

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
]) async {
  try {
    await player.invokeMethod<Object?>(method, args);
  } on PlatformException catch (e) {
    check(e.code == code, '$method expected $code: $e');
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
  final mix = Platform.environment['LALIA_MIX_CHECK'];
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
    7: mix == null ? late : 0,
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
  var advanced = false;
  var startUs = 0;
  var startMs = 0;
  var lastRevision = 0;
  final standalone = Completer<void>();
  final starved = Completer<void>();
  final combined = Completer<void>();
  final restored = Completer<void>();
  final secondMoving = Completer<void>();
  final secondPaused = Completer<void>();
  final secondEnded = Completer<void>();
  final pictures = <int>{};
  var lastPosition = 0;
  final handoff = Stopwatch();
  var switchedMs = 0;
  var mixed = false;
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
        if (id == 11 && mix != null) {
          if (name == 'ended') {
            check(rev == 3 && ms == seeks[5], 'wrong second player EOS: $data');
            secondEnded.complete();
          } else if (rev == 2) {
            check(data['playing'] == false && ms == 3200, 'bad pause: $data');
            if (name == 'aligned') secondPaused.complete();
          } else if (name == 'position') {
            check(data['mixed'] == true, 'second output bypassed mix: $data');
            if (rev == 1 && ms >= 200 && !secondMoving.isCompleted) {
              secondMoving.complete();
            }
            if (rev == 3) {
              check(
                data['rate_milli'] == 1500 && ms >= 3200,
                'bad rate: $data',
              );
            }
          }
          return;
        }
        if (id != 1) return;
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
            if (rev == 7 && mix != null) {
              check(ms >= lastPosition, 'media replayed at handoff: $data');
              if (mixed != data['mixed']) {
                mixed = data['mixed'] as bool;
                stdout.writeln(
                  'player_check: mixed=$mixed at $ms ms after ${handoff.elapsedMicroseconds} us',
                );
                switchedMs = ms;
              }
              if ((mixed, data['displayed_ns']) case (true, final int pts)) {
                // Exclude stale preroll. Compare the actual raster copy
                // with the audio clock at that instant, not Dart receipt.
                final atCopy =
                    ms - (us - (data['copied_at_us'] as int)) ~/ 1000;
                if (pts ~/ 1000000 >= switchedMs &&
                    (pts ~/ 1000000 - atCopy).abs() <= 80) {
                  pictures.add(pts);
                }
              }
              lastPosition = ms;
              if (ms >= 300 && !standalone.isCompleted) {
                standalone.complete();
              } else if (mixed &&
                  ms >= switchedMs + 700 &&
                  !combined.isCompleted) {
                combined.complete();
              } else if (!mixed &&
                  combined.isCompleted &&
                  ms >= switchedMs + 300 &&
                  !restored.isCompleted) {
                restored.complete();
              }
            }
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
            starved.complete();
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
  for (final (index, name) in codecs.indexed) {
    final id = 13 + index;
    final request = {...open(id), 'path': '$tmp/$name'};
    final result = await player.invokeMethod<Object?>('open', request);
    if (result case {
      'width': 160,
      'height': 90,
      'duration_ms': int ms,
      'audio': 'available' || 'silent',
    }) {
      check((ms - 4000).abs() < 100, 'bad $name duration: $ms');
    } else {
      fail('missing video or audio for $name: $result');
    }
    await command('close', {'player': id});
    stdout.writeln('player_check: $name decoded');
  }
  final skewed = Platform.environment['LALIA_SKEW_FIXTURE'];
  if (skewed != null) {
    await reject('open', {...open(9), 'path': skewed}, 'unsupported');
  }
  await player.invokeMethod<Object?>('open', open(5));
  await reject('open', open(3), 'busy');
  await command('close', {'player': 5});
  await reject('target', {...target(1), 'revision': -1});
  await reject('target', {...target(1), 'playing': 'yes'});
  stdout.writeln('player_check: replace, ignore stale and duplicate');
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
  if (mix != null) {
    const voice = ChannelVoiceRunner();
    final name = await voice.prepare();
    if (name == null) fail('missing voice runner');
    final child = await Process.start('python3', ['-B', mix, '--player', name]);
    final errors = child.stderr.transform(utf8.decoder).forEach(stderr.write);
    final lines = StreamIterator(
      child.stdout.transform(utf8.decoder).transform(const LineSplitter()),
    );
    try {
      check(await voice.identify(name, child.pid), 'voice rendezvous failed');
      await command('target', target(7, play: true));
      await standalone.future;
      await command('starve', {'player': 1});
      await starved.future;
      handoff.start();
      child.stdin.writeln('join');
      check(await lines.moveNext() && lines.current == 'ready', 'join failed');
      await command('refill', {'player': 1});
      stdout.writeln('player_check: call ready during asynchronous pause');
      await combined.future;
      await player.invokeMethod<Object?>('open', open(11));
      await command('target', {
        ...target(1, play: true, position: 0),
        'player': 11,
      });
      await secondMoving.future;
      child.stdin.writeln('both');
      check(
        await lines.moveNext() && lines.current == 'one output',
        'two sinks',
      );
      await command('target', {...target(2, position: 3200), 'player': 11});
      await secondPaused.future;
      await command('target', {
        ...target(3, play: true, position: 3200, rate: 1500),
        'player': 11,
      });
      await secondEnded.future;
      await command('close', {'player': 11});
      check(
        pictures.length >= 3,
        'missing synchronized mixed video: $pictures',
      );
      stdout.writeln(
        'player_check: ${pictures.length} distinct mixed frames within two video frames of audio',
      );
      handoff.reset();
      child.stdin.writeln('leave');
      check(
        await lines.moveNext() && lines.current.startsWith('mixed '),
        'mix failed',
      );
      stdout.writeln('player_check: ${lines.current} samples');
      await restored.future;
      check(await child.exitCode == 0, 'voice peer failed');
      await errors;
    } finally {
      await voice.cancel(name);
      await child.stdin.close();
      await lines.cancel();
    }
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
