import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'core.dart';
import 'line_core.dart';
import 'network_pairing.dart' show FriendProfile;

/// The real core, run as a child process speaking JSON Lines on its
/// standard input and output.  [snapshots] ends when the process does.
class ProcessCore extends LineCore {
  ProcessCore._(this._process, String? stateFile, bool pairing)
    : super(_lines(_process), stateFile, pairing, broadcast: true);

  static Stream<String> _lines(Process process) =>
      process.stdout.transform(utf8.decoder).transform(const LineSplitter());

  @override
  Future<void> checkStartupExit() async =>
      checkProfileExit(await _process.exitCode);

  /// Starts [executable], optionally keeping its state in [stateFile].
  static Future<ProcessCore> start(
    String executable, {
    String? stateFile,
    bool pairing = false,
    bool otherSimulator = false,
    VoiceRunner? voice,
    FriendProfile? expected,
  }) async {
    if (expected != null && (pairing || expected.path != stateFile)) {
      throw ArgumentError('Expected the selected network profile.');
    }
    if (otherSimulator && (!pairing || stateFile != null)) {
      throw ArgumentError('The second simulator requires ephemeral setup.');
    }
    final arguments = [
      ?stateFile,
      if (expected != null) ...[
        'network',
        'open',
        expected.network,
        expected.endpoint,
        expected.account,
      ],
      if (pairing) stateFile == null ? '--setup' : 'setup',
      if (otherSimulator) '--other',
    ];
    final process =
        voice != null && !pairing && stateFile != null && Platform.isLinux
        ? await _network(executable, arguments, voice)
        : await Process.start(
            executable,
            arguments,
            environment: !pairing && Platform.isLinux && stateFile != null
                ? _desktop
                : null,
          );
    // The core logs to stderr; pass it through for whoever runs the app.
    process.stderr.listen(stderr.add);
    // A write after the core has gone fails here.  The end of [snapshots]
    // already reports that, so this needs no second report.
    process.stdin.done.ignore();
    return ProcessCore._(process, stateFile, pairing);
  }

  static const _desktop = {
    'LALIA_HISTORY_RECOVERY': '1',
    'LALIA_OPENING_PANES': '1',
  };

  static Future<Process> _network(
    String executable,
    List<String> arguments,
    VoiceRunner runner,
  ) async {
    final name = await runner.prepare();
    final Process process;
    try {
      process = await Process.start(
        executable,
        arguments,
        environment: {..._desktop, 'LALIA_VOICE': name ?? ''},
      );
    } on Object {
      if (name != null) await runner.cancel(name);
      rethrow;
    }
    if (name != null) {
      unawaited(process.exitCode.then((_) => runner.cancel(name)));
      // No caller can send the first stdin request before acknowledgement.
      if (!await runner.identify(name, process.pid)) await runner.cancel(name);
    }
    return process;
  }

  final Process _process;

  @override
  void sendLine(String line) => _process.stdin.writeln(line);

  @override
  void malformed() => _process.kill();

  @override
  Future<void> cancel() async {
    // A stuck setup may be blocked somewhere other than reading input.
    _process.stdin.close().ignore();
    _process.kill(ProcessSignal.sigkill);
    await _process.exitCode;
  }

  @override
  Future<void> finishRecovery() async {
    final int status;
    try {
      status = await close();
    } on IOException {
      // A broken input pipe does not say whether publication succeeded.
      // Prefer a specific disk failure if the peer reported one.
      final code = await _process.exitCode;
      if (code == 6 || code == 7) checkProfileExit(code);
      rethrow;
    }
    if (status == 6 || status == 7) checkProfileExit(status);
    if (status != 0) {
      throw const CoreFailure(
        'Lalia couldn’t finish restoring your history. Keep this folder and reopen it to check recovery.',
      );
    }
  }

  /// Closes the core's input, which makes it persist and exit, and
  /// completes with its exit code.
  @override
  Future<int> close() async {
    try {
      await _process.stdin.close();
    } on IOException {
      // A broken pipe can precede exit. Keep the profile drain lock
      // until the peer actually releases its directory and sockets.
      await _process.exitCode;
      rethrow;
    }
    return _process.exitCode;
  }
}
