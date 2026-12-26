import 'dart:async';
import 'dart:io';

/// The system cannot answer the warning about a file still being read.
/// Scope this to the exit request: a failed save can leave the app running.
int _terminations = 0;
bool get terminating => _terminations > 0;

Future<T> onSystemExit<T>(Future<T> Function() close) async {
  _terminations++;
  try {
    return await close();
  } finally {
    _terminations--;
  }
}

/// An empty file that a new start touches when it wants [profile]. The lock
/// of the profile alone says who has it.
File _marker(String profile) => File('$profile/network.draining');

/// If another process says goodbye with [profile], it ends now.
Future<void> cutGoodbye(String profile) async {
  try {
    // Dart sets whole seconds, and the ending process looks for a new time.
    final marker = _marker(profile);
    final before = await marker.lastModified();
    await marker.setLastModified(before.add(const Duration(seconds: 1)));
  } on PathNotFoundException {
    // Nobody has closed this profile yet.
  }
}

/// [save] everything, hide the window, then [close] while a new start of
/// [profile] waits. If [save] fails, the window stays. [close] learns when it
/// is asked to end at once, by a SIGTERM or by that new start.
Future<void> drainProfile(
  String profile, {
  required Future<void> Function() save,
  required Future<void> Function() hide,
  required Future<void> Function(Future<void> asked) close,
}) async {
  final asked = Completer<void>();
  void ask() {
    if (!asked.isCompleted) asked.complete();
  }

  // Windows has no such signal.
  final termination = Platform.isWindows
      ? null
      : ProcessSignal.sigterm.watch().listen((_) => ask());
  StreamSubscription<void>? touched;
  try {
    try {
      final marker = _marker(profile);
      await marker.create();
      // The folder, because Windows cannot watch a single file. macOS also
      // reports what happened shortly before, so only a new time counts.
      final before = await marker.lastModified();
      touched = marker.parent.watch(events: FileSystemEvent.modify).listen((
        event,
      ) {
        if (event.path.endsWith('network.draining') &&
            marker.lastModifiedSync() != before) {
          ask();
        }
      });
    } on FileSystemException {
      // Then a new start waits for the whole goodbye.
    }
    await save();
    try {
      await hide();
    } finally {
      await close(asked.future);
    }
  } finally {
    await touched?.cancel();
    await termination?.cancel();
  }
}
