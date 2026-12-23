import 'dart:io';

import 'package:flutter/foundation.dart';

import 'frb/api.dart' show startLog;

/// Where a person finds the log of the profile at [dir]: beside it, so that
/// nobody sends the keys inside the profile with it.
String logPath(String dir) => '$dir-log.txt';

/// The log a person can send when something does not work. Like the Rust side
/// (backend/api/src/log.rs), which appends to the same file, it takes no text
/// that a person wrote: callers pass fixed words and numbers.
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

  /// Adds what the Rust library reports. Call it once that is loaded.
  void includeBackend() {
    if (_file != null) startLog(path: path);
  }

  void line(String text) {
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
