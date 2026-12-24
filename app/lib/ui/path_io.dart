import 'dart:io';

import '../core/protocol.dart' show validFolderComponent;
import 'path.dart';

String displayPath(String path) {
  final home = Platform.environment['HOME'];
  return home != null && home.isNotEmpty && path.startsWith('$home/')
      ? '~${path.substring(home.length)}'
      : path;
}

/// Only create the default folder. Never recreate a missing custom mount.
Future<String?> downloadPath(String? selected, String filename) async {
  if (!validFolderComponent(filename)) return null;
  final home =
      Platform.environment[Platform.isWindows ? 'USERPROFILE' : 'HOME'];
  final path =
      selected ??
      (home == null ? null : joinPath(joinPath(home, 'Downloads'), 'Lalia'));
  if (path == null || pathProblem(path, folder: true) != null) return null;
  try {
    if (selected == null) await Directory(path).create(recursive: true);
    if (await FileSystemEntity.type(path, followLinks: false) !=
        FileSystemEntityType.directory) {
      return null;
    }
    final wanted = joinPath(path, filename);
    if (!await destinationExists(wanted)) return wanted;
    final dot = filename.lastIndexOf('.');
    final stem = dot < 0 ? filename : filename.substring(0, dot);
    final suffix = dot < 0 ? '' : filename.substring(dot);
    // The peer's exclusive create remains authoritative if a name is
    // taken between this check and the export.
    for (var i = 2; ; i++) {
      final name = '$stem ($i)$suffix';
      if (!validFolderComponent(name)) return null;
      final free = joinPath(path, name);
      if (!await destinationExists(free)) return free;
    }
  } on FileSystemException {
    return null;
  }
}

/// A dangling link also occupies the name. This is early feedback only:
/// the core must create the copy without replacing anything at save time.
Future<bool> destinationExists(String path) async =>
    await FileSystemEntity.type(path, followLinks: false) !=
    FileSystemEntityType.notFound;
