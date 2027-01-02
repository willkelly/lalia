import 'dart:async';

import 'package:lalia/core/core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';

/// A real core (it does not say it is the simulator) that the test
/// speaks for.
class Staged implements Core {
  final StreamController<Snapshot> out = StreamController.broadcast(sync: true);
  final List<(Command, int)> sent = [];
  final ReferenceMachine _base = ReferenceMachine();
  List<Map<String, Object?>> _files = [];

  @override
  Stream<Snapshot> get snapshots => out.stream;

  @override
  void send(Command command, int seq) => sent.add((command, seq));

  /// The commands sent with [op], with their request numbers.
  List<(Command, int)> asked(String op) => [
    for (final (command, seq) in sent)
      if (command.op == op) (command, seq),
  ];

  /// A snapshot. The files stay as last shown unless given; [seq] is the
  /// request it answers, and [error] why it was refused.
  void show({
    List<Map<String, Object?>>? files,
    int? seq,
    String? error,
    Map<String, Object?> extra = const {},
  }) {
    if (files != null) _files = files;
    out.add(
      Snapshot.fromJson({
        ..._base.handleLine('{"op":"snapshot"}').toJson(),
        'seq': seq,
        'error': error,
        'error_kind': ?error,
        'simulated': false,
        'files': _files,
        ...extra,
      }),
    );
  }

  @override
  Future<void> close() => out.close();
}
