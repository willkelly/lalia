import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:flutter/foundation.dart' show listEquals;
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/embedded_session.dart';

String? get embeddedLibrary {
  final library = Platform.environment['LALIA_EMBEDDED_SIM'];
  if (const bool.fromEnvironment('LALIA_REQUIRE_EMBEDDED') &&
      (library == null || library.isEmpty)) {
    throw StateError('Embedded parity requires LALIA_EMBEDDED_SIM.');
  }
  return library;
}

String? get childExecutable {
  final env = Platform.environment;
  final executable = env['LALIA_CORE'];
  if ((executable == null || executable.isEmpty) && embeddedLibrary != null) {
    throw StateError('Embedded parity also requires LALIA_CORE.');
  }
  return executable;
}

// LineSplitter would hide CR, missing final LF and changes in framing.
Stream<Uint8List> _records(Stream<List<int>> bytes) async* {
  final record = BytesBuilder(copy: false);
  await for (final chunk in bytes) {
    var start = 0;
    while (start < chunk.length) {
      final lf = chunk.indexOf(10, start);
      if (lf == -1) {
        record.add(chunk.sublist(start));
        break;
      }
      record.add(chunk.sublist(start, lf + 1));
      yield record.takeBytes();
      start = lf + 1;
    }
  }
  expect(record.isEmpty, isTrue, reason: 'unterminated child output');
}

/// Run the shipped child in every trace. Opting in also requires the
/// embedded driver to reproduce every byte before any model comparisons.
class RustTrace {
  RustTrace._(this._child, this._session)
    : _childLines = StreamIterator(_records(_child.stdout)),
      _errors = _child.stderr.transform(utf8.decoder).join(),
      _embedded = _session == null ? null : StreamIterator(_session.records);

  static Future<RustTrace> start(
    String executable, {
    bool setup = false,
    bool other = false,
    Directory? state,
  }) async {
    final library = embeddedLibrary;
    final session = library == null
        ? null
        : EmbeddedSession.open(
            library,
            pairing: setup,
            otherSimulator: other,
            stateFile: state == null ? null : '${state.path}/embedded',
          );
    try {
      return RustTrace._(
        await Process.start(executable, [
          if (state != null) '${state.path}/child',
          if (setup) '--setup',
          if (other) '--other',
        ]),
        session,
      );
    } catch (_) {
      await session?.stop();
      rethrow;
    }
  }

  final Process _child;
  final Future<String> _errors;
  final StreamIterator<Uint8List> _childLines;
  final EmbeddedSession? _session;
  final StreamIterator<Uint8List>? _embedded;
  Future<void>? _inputClosed;

  // Keep the setup trace pipelined through the child, including commands
  // buffered behind acceptance. The embedded input has a bounded queue.
  void batch(String trace) {
    _child.stdin.writeln(trace);
    // Read stdout concurrently: both pipes can fill on a long trace.
    _inputClosed = _child.stdin.close();
  }

  Future<String> send(String line, String reason) =>
      sendBytes(utf8.encode(line), reason);

  Future<String> sendBytes(Uint8List input, String reason) async {
    if (_inputClosed == null) {
      _child.stdin.add(input);
      _child.stdin.add(const [10]);
    }
    final embedded = _embedded;
    if (embedded != null) {
      expect(_session!.sendBytes(input), isTrue, reason: reason);
    }
    expect(await _childLines.moveNext(), isTrue, reason: reason);
    final bytes = _childLines.current;
    if (embedded != null) {
      expect(await embedded.moveNext(), isTrue, reason: reason);
      if (!listEquals(bytes, embedded.current)) {
        expect(embedded.current, orderedEquals(bytes), reason: reason);
      }
    }
    return utf8.decode(bytes);
  }

  Future<void> close() async {
    final closed = _session?.close();
    try {
      final inputClosed = _inputClosed ?? _child.stdin.close();
      expect(
        await _childLines.moveNext(),
        isFalse,
        reason: 'extra child output',
      );
      if (_embedded case final lines?) {
        expect(
          await lines.moveNext(),
          isFalse,
          reason: 'extra embedded output',
        );
      }
      await closed;
      await inputClosed;
      expect(await _child.exitCode, 0, reason: await _errors);
    } finally {
      await _embedded?.cancel();
      await _session?.stop();
      await _childLines.cancel();
    }
  }
}
