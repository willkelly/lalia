/// What may be given to the core as the place of a file on this device.
library;

import '../core/library.dart' show safeLibraryLabel;

/// Validate the entire selection before showing any of it. A desktop
/// selection must never be silently shortened or repaired.
String? selectionProblem(List<String> paths) {
  if (paths.length > 32) return 'Choose up to 32 files at a time.';
  if (paths.isEmpty ||
      paths.any((p) => !safeLibraryLabel(p) || pathProblem(p) != null)) {
    return 'Choose local files with full paths and no control or direction characters.';
  }
  return null;
}

/// Why [path] cannot be sent to the core as it was typed, in words for
/// the person; null if it can.
///
/// Only a full path can: the core would take any other from the folder
/// its own process runs in, which the person neither chose nor sees,
/// and no `file:` address can be made of one.  A full path here starts
/// with `/`; Windows path forms are not taken. `~` is not replaced by the home
/// folder, by this app or by the core, and is refused rather than
/// taken for a folder of that name.  A path that ends in `/` names a
/// folder, so is taken only for the [folder] browser.
///
/// The path is sent to the core as it is, and the copy at it may then
/// be opened by its `file:` address, so the two must name one file.  An
/// address is made without `.` and `..` parts, where the core follows
/// them as the system does: after a link to another folder, `link/..`
/// is not where the address says.  Such parts are refused, and `//`
/// with them, rather than trusted to mean the same to both; a dot
/// within a name is no such part, and `%`, `#` and `?` are characters
/// of a name like any other.  Whatever else would not come back from
/// its address as it went in is refused too.
///
/// Nothing is cut off or changed: a name may begin or end with a space,
/// and what was typed is what is sent.  A path with a space before its
/// `/` is therefore not a full one.
String? pathProblem(String path, {bool folder = false}) {
  if (path.isEmpty) return 'Type the full path, starting with /.';
  if (path.startsWith('~')) {
    return '~ is not replaced by your home folder. Type the path in full.';
  }
  if (!path.startsWith('/')) {
    return 'A full path starts with /. A space before it counts.';
  }
  if (folder && !safeLibraryLabel(path)) {
    return 'Use a folder path without control or direction characters.';
  }
  if (path.endsWith('/')) {
    if (!folder) return 'That names a folder. Add the file\'s name.';
    if (path == '/') return null;
    path = path.substring(0, path.length - 1);
  }
  final parts = path.substring(1).split('/');
  if (parts.contains('.') || parts.contains('..')) {
    return 'Use a path without . or .. parts.';
  }
  if (parts.contains('')) return 'Use a path without // in it.';
  if (fileAddress(path).toFilePath(windows: false) != path) {
    return 'This path cannot be used as written.';
  }
  return null;
}

/// The `file:` address of the file at the full path [path], made as for
/// POSIX whatever this runs on.  Of a path [pathProblem] takes, it is
/// the address of that very file and gives the path back as it was.
Uri fileAddress(String path) => Uri.file(path, windows: false);

/// [path] as it is shown back to the person, between quotation marks so
/// that a space at either end of it can be seen.
String quotedPath(String path) => '“$path”';
