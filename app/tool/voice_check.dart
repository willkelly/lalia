// Installed two-view check. The supervisor supplies synthetic profiles and
// separate private Pulse servers. Never print device names or ports.
import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/widgets.dart';
import 'package:lalia/core/process_core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/voice_channel.dart';

void main() {
  runZonedGuarded(run, (error, stack) {
    stderr.writeln('voice_check: $error\n$stack');
    exit(1);
  });
}

Future<void> run() async {
  WidgetsFlutterBinding.ensureInitialized();
  const runner = ChannelVoiceRunner();
  final lists = <int, AudioDevices>{};
  runner.listen((value) {
    final devices = AudioDevices.read(value);
    if (devices == null) return;
    lists[devices.revision] = devices;
    stdout.writeln(
      'voice_audio: ${jsonEncode({
        'revision': devices.revision,
        'output': devices.current.output,
        'input': devices.current.input,
        'stereo': [for (final d in devices.outputs)
          if (d.stereo) d.index],
        'inputs': [for (final d in devices.inputs) d.index],
      })}',
    );
  });
  final core = await ProcessCore.start(
    Platform.environment['LALIA_PEER']!,
    stateFile: Platform.environment['LALIA_PROFILE'],
    voice: runner,
  );
  var closing = false;
  core.snapshots.listen(
    (snapshot) {
      final view = snapshot.toJson();
      stdout.writeln(
        'voice_check: ${jsonEncode({
          for (final key in ['seq', 'error', 'voice_runner', 'voice_call', 'voice_rooms', 'block_review']) key: view[key],
        })}',
      );
    },
    onDone: () {
      if (!closing) throw StateError('Peer stopped early');
    },
  );
  await for (final line
      in stdin.transform(utf8.decoder).transform(const LineSplitter())) {
    final request = jsonDecode(line) as Map<String, Object?>;
    final seq = request.remove('seq') as int;
    final op = request.remove('op') as String;
    if (op == 'applyAudio') {
      final ok = await runner.apply(lists[request['revision']]!, (
        output: request['output'] as int,
        input: request['input'] as int,
        headphones: request['headphones'] as bool,
      ));
      stdout.writeln('voice_applied: ${jsonEncode([seq, ok])}');
      continue;
    }
    core.send(Command(op, request), seq);
  }
  closing = true;
  await core.close();
  exit(0);
}
