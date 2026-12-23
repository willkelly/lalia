import 'dart:async';
import 'dart:io';

// The peer locks the directory itself. This separate lock covers only
// the interval when the old window is hidden but its peer still owns it.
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

typedef _Mark = ({
  RandomAccessFile file,
  Completer<void> asked,
  StreamSubscription<void> watch,
});

// A mark lasts as long as its process, also when the window came back
// because something could not be saved.
final _marks = <String, _Mark>{};

Future<_Mark?> _begin(String profile) async {
  if (_marks[profile] case final mark?) return mark;
  final marker = _marker(profile);
  RandomAccessFile? file;
  StreamSubscription<void>? watch;
  final asked = Completer<void>();
  try {
    final kind = await FileSystemEntity.type(marker.path, followLinks: false);
    if (kind == FileSystemEntityType.notFound) {
      await marker.create(exclusive: true);
    } else if (kind != FileSystemEntityType.file) {
      return null;
    }
    file = await marker.open(mode: FileMode.append);
    // Before the lock, so that no new start can ask unheard. The folder,
    // because Windows cannot watch a single file. macOS also reports what
    // happened shortly before, so only a new time of the marker counts.
    final before = await marker.lastModified();
    watch = marker.parent.watch(events: FileSystemEvent.modify).listen((event) {
      if (event.path.endsWith('network.draining') &&
          !asked.isCompleted &&
          marker.lastModifiedSync() != before) {
        asked.complete();
      }
    });
    await file.lock(FileLock.exclusive);
    return _marks[profile] = (file: file, asked: asked, watch: watch);
  } on FileSystemException {
    await watch?.cancel();
    await file?.close();
    return null;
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
  final terminated = Completer<void>();
  // Windows has no such signal.
  final termination = Platform.isWindows
      ? null
      : ProcessSignal.sigterm.watch().listen((_) {
          if (!terminated.isCompleted) terminated.complete();
        });
  try {
    final mark = await _begin(profile);
    await save();
    try {
      await hide();
    } finally {
      await close(Future.any([terminated.future, ?mark?.asked.future]));
    }
  } finally {
    await termination?.cancel();
  }
}
