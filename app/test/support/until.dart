import 'dart:async';

import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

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
  return done.future.whenComplete(() => store.removeListener(check));
}
