import 'dart:async';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/network_pairing.dart';
import 'package:lalia/core/network_pairing_io.dart';
import 'package:lalia/core/process_core.dart';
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
      final core = await ProcessCore.start(
        peer.path,
        stateFile: dir.path,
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
        final opening = ProcessCore.start(
          peer.path,
          stateFile: dir.path,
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
    final pairing = PeerPairing(
      '${dir.path}/nonexecutable',
      dir.path,
      PairProfile.installed,
      voice: runner,
    );
    await expectLater(pairing.openChat(), throwsA(isA<CoreFailure>()));
    expect(runner.child.isCompleted, isFalse);
    expect(await runner.cancelled.future, _Runner.name);
  }, skip: !Platform.isLinux);
}
