import 'dart:convert';
import 'dart:io';
import 'dart:isolate';

import 'network_pairing.dart';
import 'private_files.dart';
import 'protocol.dart' show isEndpointId;

/// Shortcuts belong to this desktop login, outside every network profile.
class LocalFriendFolders implements FriendFolders {
  const LocalFriendFolders({this.environment});
  final Map<String, String>? environment;

  Directory get _dir {
    final env = environment ?? Platform.environment;
    final state = env['XDG_STATE_HOME'];
    final home = env['HOME'];
    if (state != null && state.startsWith('/')) {
      return Directory('$state/lalia');
    }
    if (home != null && home.startsWith('/')) {
      return Directory('$home/.local/state/lalia');
    }
    throw const FileSystemException();
  }

  @override
  Future<FriendFolderList> read() => Isolate.run(() => _access(_dir));

  @override
  Future<FriendFolderList> save(
    FriendProfile profile, {
    required bool remove,
  }) => Isolate.run(() => _access(_dir, edit: profile, remove: remove));
}

const _limit = 1 << 20;

FriendFolderList _access(
  Directory dir, {
  FriendProfile? edit,
  bool remove = false,
}) {
  final type = FileSystemEntity.typeSync(dir.path, followLinks: false);
  if (type == FileSystemEntityType.notFound) {
    if (edit == null || remove) {
      return (folders: <FriendProfile>{}, reset: false);
    }
    dir.parent.createSync(recursive: true);
    createPrivate(dir);
  } else if (type != FileSystemEntityType.directory) {
    throw const FileSystemException();
  }
  final fd = openDirectory(dir, noFollow: true);
  try {
    if (!lockDirectory(fd)) throw const FileSystemException();
    if (dir.statSync().mode & 0x3f != 0) restrictDirectory(fd);
    if (edit != null) syncParent(dir);
    final file = File('${dir.path}/friends.json');
    final result = _load(fd, file);
    final folders = result.folders;
    if (edit == null) return result;
    if (remove) {
      if (!folders.remove(edit)) return result;
    } else {
      _insert(folders, edit);
    }
    final data = utf8.encode(
      jsonEncode([
        for (final p in folders) [p.path, p.network, p.endpoint, p.account],
      ]),
    );
    if (data.length > _limit) throw const FormatException();
    final next = File('${dir.path}/friends.next');
    if (next.existsSync()) next.deleteSync();
    replacePrivate(next, file, data);
    syncDirectory(fd);
    return result;
  } finally {
    closeDirectory(fd);
  }
}

FriendFolderList _load(int fd, File file) {
  try {
    return (folders: _read(file), reset: false);
  } on Exception {
    // Move the entry, never its referent. A private directory also
    // isolates a file whose original mode was too permissive.
    final type = FileSystemEntity.typeSync(file.path, followLinks: false);
    if (type == FileSystemEntityType.notFound) rethrow;
    final entry = switch (type) {
      FileSystemEntityType.directory => Directory(file.path),
      FileSystemEntityType.link => Link(file.path),
      _ => file,
    };
    setAsidePrivate(entry, fd, 'friends.bad-', 'friends.json');
    return (folders: <FriendProfile>{}, reset: true);
  }
}

Set<FriendProfile> _read(File file) {
  final folders = <FriendProfile>{};
  final type = FileSystemEntity.typeSync(file.path, followLinks: false);
  if (type == FileSystemEntityType.notFound) return folders;
  if (type != FileSystemEntityType.file || file.statSync().mode & 0x3f != 0) {
    throw const FileSystemException();
  }
  if (file.lengthSync() > _limit) throw const FormatException();
  final data = jsonDecode(file.readAsStringSync());
  if (data is! List<Object?>) throw const FormatException();
  for (final row in data) {
    if (row case [
      String path,
      String network,
      String endpoint,
      String account,
    ]) {
      _insert(folders, (
        path: path,
        network: network,
        endpoint: endpoint,
        account: account,
      ));
    } else {
      throw const FormatException();
    }
  }
  return folders;
}

void _insert(Set<FriendProfile> folders, FriendProfile p) {
  if (!p.path.startsWith('/') ||
      p.path.contains('\x00') ||
      !isEndpointId(p.network) ||
      !isEndpointId(p.endpoint) ||
      !isEndpointId(p.account) ||
      folders.any((other) => sameFolder(p, other))) {
    throw const FormatException();
  }
  folders.add(p);
}
