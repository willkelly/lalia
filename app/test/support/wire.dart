import 'dart:async';
import 'dart:convert';

import 'package:lalia/core/core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';

/// A connection to a reference core that outlives it, as a core
/// process with its state on disk outlives the pipe to it.  Commands go
/// through as they are sent, or wait while [hold] is set until the test
/// lets each through, loses its answer or loses it altogether.
class Wire implements Core {
  Wire(this.machine);

  final ReferenceMachine machine;
  final StreamController<Snapshot> _out = StreamController.broadcast(
    sync: true,
  );

  bool hold = false;

  /// The commands the core has not read, oldest first.
  final List<String> waiting = [];

  /// Every command sent, as it went over the wire.
  final List<Map<String, Object?>> sent = [];

  @override
  Stream<Snapshot> get snapshots => _out.stream;

  /// Answers not yet heard: whoever hears one may send again.
  final List<Snapshot> _answers = [];
  bool _delivering = false;

  void _say(Snapshot answer) {
    _answers.add(answer);
    if (_delivering) return;
    _delivering = true;
    while (_answers.isNotEmpty) {
      _out.add(_answers.removeAt(0));
    }
    _delivering = false;
  }

  @override
  void send(Command command, int seq) {
    final line = command.encode(seq);
    if (jsonDecode(line) case final Map<String, Object?> said) sent.add(said);
    if (hold) {
      waiting.add(line);
    } else {
      _say(machine.handleLine(line));
    }
  }

  /// The core reads the oldest waiting command and answers.
  void deliver() => _say(machine.handleLine(waiting.removeAt(0)));

  void deliverAll() {
    while (waiting.isNotEmpty) {
      deliver();
    }
  }

  /// The core reads the oldest waiting command; its answer is lost.
  void swallow() => machine.handleLine(waiting.removeAt(0));

  /// Something happens at the core that no command of this window
  /// asked for, and it says so.
  void happen(Command command) => _say(machine.handleLine(command.encode()));

  /// The commands sent with [op].
  List<Map<String, Object?>> ops(String op) => [
    for (final c in sent)
      if (c['op'] == op) c,
  ];

  /// The `seq` of each command sent with [op].
  List<int> seqs(String op) => [
    for (final c in ops(op))
      if (c['seq'] case final int seq) seq,
  ];

  @override
  Future<void> close() => _out.close();
}
