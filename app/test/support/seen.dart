import 'package:flutter/foundation.dart';

/// How often each thing happened in a run. A cell is named in words from the
/// outside in: "discard window". The history of the nodes has the same table.
class Seen {
  final _cells = <String, int>{};

  /// What was seen before a property run, unchanged during its replays.
  Seen snapshot() => Seen().._cells.addAll(_cells);

  /// Called once the comparison that proves the effect of [cell] has passed.
  void count(String cell) =>
      _cells.update(cell, (n) => n + 1, ifAbsent: () => 1);

  /// Which of [required], a cell and how often it must happen, came too seldom.
  Set<String> missing(Map<String, int> required) => {
    for (final MapEntry(key: cell, value: least) in required.entries)
      if ((_cells[cell] ?? 0) < least) cell,
  };

  /// Prints the table. If one of [required] came too seldom, this fails with
  /// [all] and else says so.
  void check(Map<String, int> required, {required bool all}) {
    debugPrint(
      (_cells.entries.map((e) => '${e.key}: ${e.value}').toList()..sort()).join(
        '\n',
      ),
    );
    final seldom = [
      for (final cell in missing(required))
        '$cell ${_cells[cell] ?? 0} of ${required[cell]}',
    ];
    if (seldom.isEmpty) return;
    if (all) throw StateError('happened too seldom: ${seldom.join(', ')}');
    debugPrint('not reached: ${seldom.join(', ')}');
  }
}
