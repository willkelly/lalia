import 'dart:async';
import 'dart:io';

// The peer locks the directory itself. This separate lock covers only
// the interval when the old window is hidden but its peer still owns it.
File _marker(String profile) => File('$profile/network.draining');

/// Wait until the process that closes [profile] has ended.
///
/// A thread of Dart that waits for the lock keeps this process from
/// ending, so its window could not be closed: [wait] waits elsewhere.
Future<void> waitForDrain(
  String profile,
  void Function()? waiting, {
  Future<void> Function(String path)? wait,
}) async {
  if (!Platform.isLinux) return;
  final marker = _marker(profile);
  final kind = await FileSystemEntity.type(marker.path, followLinks: false);
  if (kind == FileSystemEntityType.notFound) return;
  if (kind != FileSystemEntityType.file) {
    throw const FileSystemException('Invalid profile drain lock');
  }
  final file = await marker.open();
  try {
    try {
      await file.lock(FileLock.shared);
    } on FileSystemException catch (error) {
      // Linux F_SETLK reports a conflicting lock as EAGAIN or EACCES.
      if (!const {11, 13}.contains(error.osError?.errorCode)) rethrow;
      waiting?.call();
      if (wait != null) return await wait(marker.path);
      await file.lock(FileLock.blockingShared);
    }
  } finally {
    await file.close();
  }
}

Future<RandomAccessFile?> _begin(String profile) async {
  final marker = _marker(profile);
  RandomAccessFile? file;
  try {
    final kind = await FileSystemEntity.type(marker.path, followLinks: false);
    if (kind == FileSystemEntityType.notFound) {
      await marker.create(exclusive: true);
    } else if (kind != FileSystemEntityType.file) {
      return null;
    }
    file = await marker.open(mode: FileMode.append);
    await file.lock(FileLock.exclusive);
    return file;
  } on FileSystemException {
    await file?.close();
    return null;
  }
}

/// Hide the window, then [close] while a new start of [profile] waits.
/// [close] learns of a SIGTERM: a session manager can ask for the end
/// while the window is already closing, but only what has been saved
/// may be cut short.
Future<void> drainProfile(
  String profile, {
  required Future<void> Function() hide,
  required Future<void> Function(Future<void> terminated) close,
}) async {
  final terminated = Completer<void>();
  final termination = ProcessSignal.sigterm.watch().listen((_) {
    if (!terminated.isCompleted) terminated.complete();
  });
  final lock = await _begin(profile);
  try {
    try {
      if (lock != null) await hide();
    } finally {
      await close(terminated.future);
    }
  } finally {
    await lock?.close();
    await termination.cancel();
  }
}
