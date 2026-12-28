import 'dart:async';

import 'package:flutter/foundation.dart' show debugPrintSynchronously;
import 'package:lalia/core/open_io.dart' show closeWindow;
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

// A runner can be stopped without giving the test time to say where it
// was. Print the caller now. Include the next caller for shared helpers.
final _source = RegExp(r'[/\\]test[/\\]([^/\\]+\.dart:\d+:\d+)');

Future<T> traceWait<T>(Future<T> result) {
  final stack = StackTrace.current.toString();
  final calls = _source.allMatches(stack).take(2).map((m) => m[1]);
  final where = calls.isEmpty
      ? stack.split('\n').take(4).join(' ')
      : calls.join(' from ');
  debugPrintSynchronously('Waiting at $where');
  return result.whenComplete(() => debugPrintSynchronously('Ended at $where'));
}

extension LiveWait<T> on Stream<T> {
  Future<T> awaitWhere(bool Function(T) test) => traceWait(firstWhere(test));
}

/// As in the app, save the last chat choice before the core stops taking writes.
Future<bool> closeForRestart(Store store) => traceWait(
  store.requestExit(closeWindow: () => closeWindow(store.core, () async {})),
);

/// Completes when [store]'s state first satisfies [test], and fails if
/// the core stops before that.
Future<void> until(Store store, bool Function(UiState) test) {
  final done = Completer<void>();
  void check() {
    if (done.isCompleted) return;
    if (test(store.state)) {
      done.complete();
    } else if (store.state.coreStopped != null) {
      // Nothing more will come, so this would otherwise wait for ever.
      done.completeError(
        StateError('core stopped: ${store.state.coreStopped}'),
      );
    }
  }

  store.addListener(check);
  check();
  return traceWait(done.future.whenComplete(() => store.removeListener(check)));
}
