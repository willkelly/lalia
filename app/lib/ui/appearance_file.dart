import 'dart:convert';
import 'dart:typed_data';

import '../core/outside.dart' show labelControls;
import '../core/protocol.dart' show wellFormed;

enum AppearanceKind {
  layout('.lalia-layout'),
  theme('.lalia-theme');

  const AppearanceKind(this.suffix);
  final String suffix;

  static AppearanceKind? of(String filename) =>
      values.where((kind) => filename.endsWith(kind.suffix)).firstOrNull;
}

/// The common envelope for files that change the look of this window.
/// Only the original bytes go back out on Save a copy.
class AppearanceFile {
  AppearanceFile._(this.kind, this.bytes, this.fields);

  static const limit = 64 * 1024;
  final AppearanceKind kind;
  final Uint8List bytes;
  final Map<String, Object?> fields;

  String? get name => _claim(fields['name']);
  String? get by => _claim(fields['by']);

  static String? _claim(Object? value) {
    if (value is! String) return null;
    final line = wellFormed(value).replaceAll(labelControls, ' ').trim();
    return line.isEmpty ? null : line;
  }

  factory AppearanceFile.read(String filename, Uint8List bytes) {
    final kind = AppearanceKind.of(filename);
    if (kind == null) {
      throw const FormatException(
        'Choose a .lalia-layout or .lalia-theme file.',
      );
    }
    if (bytes.length > limit) {
      throw const FormatException('This file is larger than 64 KB.');
    }
    final String text;
    try {
      text = utf8.decode(bytes);
    } on FormatException {
      throw const FormatException('This file needs to be UTF-8 text.');
    }
    final Object? json;
    try {
      json = jsonDecode(text);
    } on FormatException catch (error) {
      final before = text.substring(0, error.offset ?? 0);
      final line = 1 + RegExp(r'\r\n?|\n').allMatches(before).length;
      throw FormatException('Invalid JSON on line $line.');
    }
    if (json is! Map<String, Object?>) {
      throw const FormatException('The file must contain a JSON object.');
    }
    // jsonDecode keeps the last spelling. After checking syntax, look at
    // the written keys too, including those spelled with Unicode escapes.
    final objects = <Set<String>>[];
    for (final token in _tokens.allMatches(text)) {
      switch (token[0]) {
        case '{':
          objects.add({});
        case '}':
          objects.removeLast();
        default:
          if (token[2] != null && !objects.last.add(jsonDecode(token[1]!))) {
            throw const FormatException('A field is given twice.');
          }
      }
    }
    return AppearanceFile._(
      kind,
      Uint8List.fromList(bytes).asUnmodifiableView(),
      Map.unmodifiable(json),
    );
  }

  static final _tokens = RegExp(r'[{}]|("(?:[^"\\]|\\.)*")\s*(:)?');
}
