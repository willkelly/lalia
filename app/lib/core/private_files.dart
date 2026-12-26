import 'dart:ffi';
import 'dart:io';
import 'dart:typed_data';

import 'package:ffi/ffi.dart';

// dart:io lacks private creation modes, directory fsync and locks that
// exclude another fd in this process. Linux only.
int _check(int result) =>
    result < 0 ? throw const FileSystemException() : result;

void createPrivate(Directory dir) => using((arena) {
  _check(_mkdir(dir.path.toNativeUtf8(allocator: arena), 0x1c0)); // 0700
});

void ensurePrivateProfiles(Directory dir) {
  try {
    if (!dir.existsSync()) {
      dir.parent.createSync(recursive: true);
      createPrivate(dir);
    } else if (dir.statSync().mode & 0x3f != 0) {
      using((arena) {
        _check(_chmod(dir.path.toNativeUtf8(allocator: arena), 0x1c0)); // 0700
      });
    }
  } on FileSystemException {
    // A failure to restrict the directory must not prevent startup.
  }
}

// The caller holds the parent directory lock. createTempSync uses the
// process umask, so restrict access before moving anything inside.
String setAsidePrivate(
  FileSystemEntity entry,
  int parent,
  String prefix,
  String name,
) {
  final backup = entry.parent.createTempSync(prefix);
  using((arena) {
    _check(_chmod(backup.path.toNativeUtf8(allocator: arena), 0x1c0)); // 0700
  });
  final fd = openDirectory(backup);
  try {
    final saved = entry.renameSync('${backup.path}/$name');
    syncDirectory(fd);
    syncDirectory(parent);
    return saved.path;
  } finally {
    closeDirectory(fd);
  }
}

void replacePrivate(File next, File saved, Uint8List contents) {
  next.createSync(exclusive: true);
  try {
    using((arena) {
      _check(_chmod(next.path.toNativeUtf8(allocator: arena), 0x180)); // 0600
    });
    next.writeAsBytesSync(contents, flush: true);
    next.renameSync(saved.path);
  } on Object {
    next.deleteSync();
    rethrow;
  }
}

int openDirectory(Directory dir, {bool noFollow = false}) => using((arena) {
  // Linux O_DIRECTORY | O_NOFOLLOW differs between our two targets.
  final flags = Abi.current() == Abi.linuxArm64 ? 0xc000 : 0x30000;
  return _check(
    _open(
      dir.path.toNativeUtf8(allocator: arena),
      0x80000 | (noFollow ? flags : 0), // O_CLOEXEC
    ),
  );
});

void restrictDirectory(int fd) {
  _check(_fchmod(fd, 0x1c0)); // 0700 on the locked directory itself.
  syncDirectory(fd);
}

bool lockDirectory(int fd) => _flock(fd, 2 | 4) == 0; // LOCK_EX | LOCK_NB

void syncDirectory(int fd) {
  _check(_fsync(fd));
}

void syncParent(Directory dir) {
  final fd = openDirectory(dir.parent);
  try {
    syncDirectory(fd);
  } finally {
    closeDirectory(fd);
  }
}

@Native<Int Function(Pointer<Utf8>, Int)>(symbol: 'mkdir')
external int _mkdir(Pointer<Utf8> path, int mode);
@Native<Int Function(Pointer<Utf8>, Int)>(symbol: 'chmod')
external int _chmod(Pointer<Utf8> path, int mode);
@Native<Int Function(Int, Int)>(symbol: 'fchmod')
external int _fchmod(int fd, int mode);
@Native<Int Function(Pointer<Utf8>, Int)>(symbol: 'open')
external int _open(Pointer<Utf8> path, int flags);
@Native<Int Function(Int, Int)>(symbol: 'flock')
external int _flock(int fd, int operation);
@Native<Int Function(Int)>(symbol: 'fsync')
external int _fsync(int fd);
@Native<Int Function(Int)>(symbol: 'close')
external int closeDirectory(int fd);
