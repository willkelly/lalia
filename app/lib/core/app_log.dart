import 'dart:io';

import 'package:flutter/foundation.dart';

import 'frb/api.dart' show logLine, startLog;

/// Where a person finds the log of the profile at [dir]: beside it, so that
/// nobody sends the keys inside the profile with it.
String logPath(String dir) => '$dir-log.txt';

/// The log a person can send when something does not work. Like the Rust side
/// (backend/api/src/log.rs), which writes the file as soon as it is loaded, it
/// takes no text that a person wrote: callers pass fixed words and numbers.
class AppLog {
  AppLog(this.path) {
    try {
      final file = File(path)..parent.createSync(recursive: true);
      // Start again before it gets large. One start writes a few lines.
      if (file.existsSync() && file.lengthSync() > 1 << 20) file.deleteSync();
      _file = file.openSync(mode: FileMode.append);
    } on FileSystemException {
      return; // The app must work without its log.
    }
    line(
      'start ${const String.fromEnvironment('LALIA_BUILD', defaultValue: 'local')} '
      '${Platform.operatingSystem} ${Platform.operatingSystemVersion}',
    );
    final before = FlutterError.onError;
    FlutterError.onError = (details) {
      _failure(details.exception, details.stack);
      before?.call(details);
    };
    PlatformDispatcher.instance.onError = (error, stack) {
      _failure(error, stack);
      return false;
    };
  }

  final String path;
  RandomAccessFile? _file;
  bool _backend = false;

  /// Adds what the Rust library reports, and from then on lets it write every
  /// line. Dart finds the end of a file only when it opens it, so two writers
  /// would write over each other. Call it once the library is loaded.
  void includeBackend() {
    if (_file == null) return;
    startLog(path: path);
    _backend = true;
    close();
  }

  /// Release the Dart file handle. The backend owns its own handle.
  void close() {
    final file = _file;
    _file = null;
    file?.closeSync();
  }

  void line(String text) {
    if (_backend) return logLine(text: text);
    final ms = DateTime.now().millisecondsSinceEpoch;
    try {
      _file?.writeStringSync('$ms app $text\n');
    } on FileSystemException {
      // A full disk must not stop it either.
    }
  }

  // The words of an error can quote a message. Its type and place cannot.
  void _failure(Object error, StackTrace? stack) => line(
    'error ${error.runtimeType} ${('$stack').split('\n').take(12).join(' | ')}',
  );
}
