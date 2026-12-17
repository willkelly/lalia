import 'dart:io';

// The peer locks the directory itself. This separate lock covers only
// the interval when the old window is hidden but its peer still owns it.
File _marker(String profile) => File('$profile/network.draining');

Future<void> waitForDrain(String profile, void Function()? waiting) async {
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

Future<void> drainProfile(
  String profile, {
  required Future<void> Function() hide,
  required Future<void> Function() close,
}) async {
  final lock = await _begin(profile);
  if (lock == null) return close();
  // A session manager can request termination while the window is
  // already closing. Finish the same drain within its grace period.
  final termination = ProcessSignal.sigterm.watch().listen((_) {});
  try {
    try {
      await hide();
    } finally {
      await close();
    }
  } finally {
    await lock.close();
    await termination.cancel();
  }
}
