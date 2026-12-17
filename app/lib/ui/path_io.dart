import 'dart:io';

/// A dangling link also occupies the name. This is early feedback only:
/// the core must create the copy without replacing anything at save time.
Future<bool> destinationExists(String path) async =>
    await FileSystemEntity.type(path, followLinks: false) !=
    FileSystemEntityType.notFound;
