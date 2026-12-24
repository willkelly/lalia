/// What may be given to the core as the place of a file on this device.
library;

import 'package:flutter/foundation.dart'
    show TargetPlatform, defaultTargetPlatform, kIsWeb;

import '../core/library.dart' show isWindowsPath, safeLibraryLabel;

export '../core/library.dart' show isFullPath, isWindowsPath;

bool get _onWindows =>
    !kIsWeb && defaultTargetPlatform == TargetPlatform.windows;

/// The folder of [path] with its last separator, and the name after it. A
/// backslash separates only in a path of Windows: elsewhere it is a character
/// of a name like any other.
(String, String) splitPath(String path) {
  final last = isWindowsPath(path)
      ? path.lastIndexOf(RegExp(r'[\\/]'))
      : path.lastIndexOf('/');
  return (path.substring(0, last + 1), path.substring(last + 1));
}

/// The last name of [path], also of a folder with a separator at its end.
String lastName(String path) {
  final (folder, name) = splitPath(path);
  return name.isEmpty && folder.isNotEmpty
      ? splitPath(folder.substring(0, folder.length - 1)).$2
      : name;
}

/// The path of [name] in [folder], which is a full path.
String joinPath(String folder, String name) => splitPath(folder).$2.isEmpty
    ? '$folder$name'
    : '$folder${isWindowsPath(folder) ? r'\' : '/'}$name';

/// What an empty field for a path shows, with [what] as its last part.
String pathHint(String what) =>
    _onWindows ? 'C:\\path\\to\\$what' : '/path/to/$what';

/// The name of what came without a valid one. Without a name only a [picture]
/// comes; of anything else the core finds out what it is.
String looseName(int nowMs, {required bool picture}) {
  final time = '${DateTime.fromMillisecondsSinceEpoch(nowMs)}'.split('.').first;
  final at = time.replaceAll(':', '.');
  return picture ? 'Picture $at.png' : 'File $at';
}

const tooManyFiles = 'Choose up to 32 files at a time.';

/// Validate the entire selection before showing any of it. A desktop
/// selection must never be silently shortened or repaired.
String? selectionProblem(List<String> paths) {
  if (paths.length > 32) return tooManyFiles;
  if (paths.isEmpty) return 'There is no file here that can be sent.';
  for (final path in paths) {
    if (!safeLibraryLabel(path) || pathProblem(path) != null) {
      return 'Nothing was added. The name or the place of a file has '
          'characters that cannot be sent.';
    }
  }
  return null;
}

/// Why [path] cannot be sent to the core as it was typed, in words for
/// the person; null if it can.
///
/// Only a full path can: the core would take any other from the folder
/// its own process runs in, which the person neither chose nor sees,
/// and no `file:` address can be made of one.  A full path here starts
/// with `/`, and on [windows] with a drive or a computer and its share;
/// left out, that is what this runs on.  `~` is not replaced by the home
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
String? pathProblem(String path, {bool folder = false, bool? windows}) {
  if (windows ?? _onWindows) return _windowsProblem(path, folder: folder);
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

String? _windowsProblem(String path, {required bool folder}) {
  final example = folder
      ? r'such as C:\Users\Ada\Pictures.'
      : r'such as C:\Users\Ada\photo.jpg.';
  if (path.isEmpty) return 'Type the full path, $example';
  if (path.contains('/')) {
    return r'Windows puts \ between folders, not /. Use a full path, '
        '$example';
  }
  if (folder && !safeLibraryLabel(path)) {
    return 'Use a folder path without control or direction characters.';
  }
  final root = RegExp(
    r'^(?:[A-Za-z]:\\|\\\\[^\\/]+\\[^\\/]+(?:\\|$))',
  ).firstMatch(path)?[0];
  if (root == null) return 'Use a full path, $example';
  if (path.length == root.length) {
    return folder ? null : 'That names a folder. Add the file\'s name.';
  }
  final parts = path.substring(root.length).split('\\');
  if (parts.last.isEmpty) {
    if (!folder) return 'That names a folder. Add the file\'s name.';
    parts.removeLast();
  }
  // Windows drops a dot or a space at the end of a name, so the path would
  // name another file; a colon names a hidden part of one, and NUL or COM1
  // no file at all but a device, whatever ends its name.
  final other = RegExp(r'[<>:"|?*\x00-\x1f]|[. ]$');
  final device = RegExp(
    r'^(?:con|prn|aux|nul|conin\$|conout\$|(?:com|lpt)[0-9¹²³]) *(?:\.|$)',
    caseSensitive: false,
  );
  if (parts.any(
        (part) => part.isEmpty || other.hasMatch(part) || device.hasMatch(part),
      ) ||
      path.substring(0, root.length).contains(RegExp(r'[<>"|?*]')) ||
      root.startsWith(r'\\.\') ||
      // The name of a computer comes back in small letters.
      fileAddress(path).toFilePath(windows: true).toLowerCase() !=
          path.toLowerCase()) {
    return 'This path cannot be used as written.';
  }
  return null;
}

/// The `file:` address of the file at the full path [path], made by the
/// form of the path whatever this runs on.  Of a path [pathProblem] takes,
/// it is the address of that very file and gives the path back as it was.
Uri fileAddress(String path) => Uri.file(path, windows: isWindowsPath(path));

/// [path] as it is shown back to the person, between quotation marks so
/// that a space at either end of it can be seen.
String quotedPath(String path) => '“$path”';
