import 'dart:io';
import 'dart:typed_data';

import 'appearance_file.dart';
import 'path.dart';

Future<AppearanceFile> readAppearance(String path, {int? expectedSize}) async {
  if (pathProblem(path) case final why?) throw FormatException(why);
  if (await FileSystemEntity.type(path, followLinks: false) !=
      FileSystemEntityType.file) {
    throw const FormatException('Choose a regular file on this device.');
  }
  final file = await File(path).open();
  try {
    // Even if the file grows after opening, never read more than one
    // byte beyond the limit. A short read need not mean end of file.
    final bytes = BytesBuilder(copy: false);
    while (bytes.length <= AppearanceFile.limit) {
      final part = await file.read(AppearanceFile.limit + 1 - bytes.length);
      if (part.isEmpty) break;
      bytes.add(part);
    }
    final source = AppearanceFile.read(lastName(path), bytes.takeBytes());
    if (expectedSize != null && source.bytes.length != expectedSize) {
      throw const FormatException('This saved copy has changed.');
    }
    return source;
  } finally {
    await file.close();
  }
}

Future<void> saveAppearance(
  String path,
  AppearanceKind kind,
  Uint8List bytes,
) async {
  if (pathProblem(path) case final why?) throw FormatException(why);
  final file = File(path.endsWith(kind.suffix) ? path : '$path${kind.suffix}');
  await writeNewFile(
    file,
    (created) => created.writeAsBytes(bytes, flush: true),
  );
}

/// A failed write must leave the name available for another attempt.
Future<void> writeNewFile(File file, Future<void> Function(File) write) async {
  try {
    await file.create(exclusive: true);
  } on PathExistsException {
    throw const FormatException('That name is taken. Choose another name.');
  }
  try {
    await write(file);
  } on Object {
    try {
      await file.delete();
    } on PathNotFoundException {
      // The partial file has already gone.
    }
    rethrow;
  }
}
