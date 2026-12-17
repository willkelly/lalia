import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/open_io.dart';
import 'package:lalia/core/protocol.dart';

class _Runner implements VoiceRunner {
  _Runner({this.available = true});
  final bool available;
  static const name = '1234567890abcdef1234567890abcdef';
  final child = Completer<int>();
  final acknowledged = Completer<bool>();
  final cancelled = Completer<String>();

  @override
  Future<String?> prepare() async => available ? name : null;

  @override
  Future<bool> identify(String launch, int pid) {
    expect(launch, name);
    child.complete(pid);
    return acknowledged.future;
  }

  @override
  Future<void> cancel(String launch) async {
    if (!cancelled.isCompleted) cancelled.complete(launch);
  }
}

void main() {
  test(
    'a relaunch waits for a hidden peer before starting the next one',
    () async {
      final dir = await Directory.systemTemp.createTemp('relaunch-');
      addTearDown(() => dir.delete(recursive: true));
      await File('${dir.path}/network.json').create();
      final peer = File('${dir.path}/peer');
      await peer.writeAsString(r'''#!/bin/sh
set -eu
read -r line
echo '{"rev":1,"seq":1,"online":false,"chats":[],"rows":[]}'
read -r more || exit 0
exit 1
''');
      expect((await Process.run('chmod', ['700', peer.path])).exitCode, 0);
      // POSIX record locks belong to processes, not Dart isolates.
      final drain = await Process.start('python3', [
        '-c',
        '''
import fcntl, sys
with open(sys.argv[1], 'a') as marker:
    fcntl.lockf(marker, fcntl.LOCK_EX)
    print('hidden', flush=True)
    sys.stdin.read()
''',
        '${dir.path}/network.draining',
      ]);
      addTearDown(() => drain.stdin.close());
      expect(
        await drain.stdout
            .transform(utf8.decoder)
            .transform(const LineSplitter())
            .first,
        'hidden',
      );
      final runner = _Runner();
      final waiting = Completer<void>();
      final opening = openCore(
        environment: {'LALIA_PROFILE': dir.path, 'LALIA_PEER': peer.path},
        onDraining: waiting.complete,
        voice: runner,
      );
      await Future.any<void>([waiting.future, runner.child.future, opening]);
      expect(waiting.isCompleted, isTrue);
      expect(runner.child.isCompleted, isFalse);
      await drain.stdin.close();
      expect(await drain.exitCode, 0);
      runner.acknowledged.complete(true);
      final core = await opening;
      expect(runner.child.isCompleted, isTrue);
      final response = core.snapshots.first;
      core.send(const Command.snapshot(), 1);
      expect((await response).seq, 1);
      var hidden = false;
      await closeWindow(core, () async {
        final probe = await Process.run('python3', [
          '-c',
          '''
import fcntl, sys
with open(sys.argv[1]) as marker:
    try:
        fcntl.lockf(marker, fcntl.LOCK_SH | fcntl.LOCK_NB)
    except BlockingIOError:
        sys.exit(0)
    sys.exit(1)
''',
          '${dir.path}/network.draining',
        ]);
        expect(probe.exitCode, 0);
        expect(runner.cancelled.isCompleted, isFalse);
        hidden = true;
      });
      expect(hidden, isTrue);
      expect(await runner.cancelled.future, _Runner.name);
    },
    skip: !Platform.isLinux,
  );

  test(
    'unavailable runner gives chat an empty voice environment',
    () async {
      final dir = await Directory.systemTemp.createTemp('voice-disabled-');
      addTearDown(() => dir.delete(recursive: true));
      await File('${dir.path}/network.json').create();
      final peer = File('${dir.path}/peer');
      await peer.writeAsString(r'''#!/bin/sh
set -eu
test -z "$LALIA_VOICE"
read -r line
echo '{"rev":1,"seq":1,"online":false,"chats":[],"rows":[]}'
''');
      expect((await Process.run('chmod', ['700', peer.path])).exitCode, 0);
      final runner = _Runner(available: false);
      final core = await openCore(
        environment: {'LALIA_PROFILE': dir.path, 'LALIA_PEER': peer.path},
        voice: runner,
      );
      try {
        final response = core.snapshots.first;
        core.send(const Command.snapshot(), 1);
        expect((await response).seq, 1);
      } finally {
        await core.close();
      }
      expect(runner.child.isCompleted, isFalse);
      expect(runner.cancelled.isCompleted, isFalse);
    },
    skip: !Platform.isLinux,
  );

  for (final success in [true, false]) {
    test(
      'installed chat waits for voice PID acknowledgement ($success)',
      () async {
        final dir = await Directory.systemTemp.createTemp('voice-launch-');
        addTearDown(() => dir.delete(recursive: true));
        final peer = File('${dir.path}/peer');
        await File('${dir.path}/network.json').create();
        await peer.writeAsString(r'''#!/bin/sh
set -eu
test "$#" = 1
read -r line
printf '%s\n%s\n' "$$" "$LALIA_VOICE" > "$1/launch"
echo '{"rev":1,"seq":1,"online":false,"chats":[],"rows":[]}'
read -r more || exit 0
exit 1
''');
        expect((await Process.run('chmod', ['700', peer.path])).exitCode, 0);
        final runner = _Runner();
        var returned = false;
        final opening = openCore(
          environment: {'LALIA_PROFILE': dir.path, 'LALIA_PEER': peer.path},
          voice: runner,
        ).whenComplete(() => returned = true);
        final pid = await runner.child.future;
        expect(returned, isFalse);
        runner.acknowledged.complete(success);
        final core = await opening;
        try {
          expect(runner.cancelled.isCompleted, !success);
          final reply = core.snapshots.first;
          core.send(const Command.snapshot(), 1);
          expect((await reply).seq, 1);
          expect(await File('${dir.path}/launch').readAsLines(), [
            '$pid',
            _Runner.name,
          ]);
          final later = await Process.run('/bin/sh', [
            '-c',
            r'echo "${LALIA_VOICE-}"',
          ]);
          expect(
            later.stdout,
            '${Platform.environment["LALIA_VOICE"] ?? ""}\n',
          );
        } finally {
          await core.close();
        }
        expect(await runner.cancelled.future, _Runner.name);
      },
      skip: !Platform.isLinux,
    );
  }

  test('a failed spawn discards the pending rendezvous', () async {
    final dir = await Directory.systemTemp.createTemp('voice-missing-');
    addTearDown(() => dir.delete(recursive: true));
    final runner = _Runner();
    await File('${dir.path}/network.json').create();
    await File('${dir.path}/nonexecutable').create();
    final pairing = await openPairing(
      environment: {
        'LALIA_PAIR_PROFILE': dir.path,
        'LALIA_PEER': '${dir.path}/nonexecutable',
      },
      voice: runner,
    );
    await expectLater(pairing!.openChat(), throwsA(isA<CoreFailure>()));
    expect(runner.child.isCompleted, isFalse);
    expect(await runner.cancelled.future, _Runner.name);
  }, skip: !Platform.isLinux);
}
