import 'dart:async';
import 'dart:convert';

import 'core.dart';
import 'protocol.dart';
import 'setup.dart';

class _Setup implements SetupConnection {
  _Setup(this.core);
  final LineCore core;
  final output = StreamController<Fields>();

  @override
  Stream<Fields> get replies => output.stream;

  @override
  void send(Fields request) {
    if (!output.isClosed) core.sendLine(jsonEncode(request));
  }

  @override
  Future<void> stop() async {
    await core.cancel();
    unawaited(output.close());
  }

  @override
  void enterChat() => unawaited(output.close());
}

/// One decoder for native transports. Only the setup reader sees private
/// replies. It drains unsolicited updates until the store takes over and
/// requests a fresh snapshot on the same connection.
abstract class LineCore implements LocalCore, SetupCapable {
  LineCore(
    Stream<String> lines,
    this.stateFile,
    bool pairing, {
    bool broadcast = false,
  }) {
    final prefix = pairing ? _Setup(this) : null;
    setup = prefix;
    final decoded = _decode(lines, prefix);
    if (prefix == null && broadcast) {
      snapshots = decoded.asBroadcastStream();
    } else {
      // The embedded reader is single-subscription so that pausing the
      // store also pauses output credit. Keep the child's broadcast API.
      late final StreamSubscription<Snapshot> reader;
      final chat = StreamController<Snapshot>(
        onPause: () => reader.pause(),
        onResume: () => reader.resume(),
        onCancel: () {
          if (reader.isPaused) reader.resume();
        },
      );
      snapshots = broadcast ? chat.stream.asBroadcastStream() : chat.stream;
      reader = decoded.listen(
        chat.add,
        onError: chat.addError,
        onDone: chat.close,
      );
    }
  }

  @override
  final String? stateFile;

  @override
  late final SetupConnection? setup;

  @override
  late final Stream<Snapshot> snapshots;

  @override
  void send(Command command, int seq) => sendLine(command.encode(seq));

  void sendLine(String line);
  Future<void> cancel();
  void malformed() => unawaited(cancel());

  Stream<Snapshot> _decode(Stream<String> lines, _Setup? prefix) async* {
    try {
      await for (final line in lines) {
        if (prefix != null && !prefix.output.isClosed) {
          final fields = jsonDecode(line);
          if (fields is! Fields) throw const FormatException();
          if (fields['seq'] != null || fields['setup'] != null) {
            prefix.output.add(fields);
          }
        } else {
          yield Snapshot.decode(line);
        }
      }
    } on CoreFailure catch (error) {
      if (prefix == null || prefix.output.isClosed) rethrow;
      prefix.output.addError(error);
    } on Object {
      malformed();
      throw const CoreFailure('The core wrote something that is no snapshot.');
    } finally {
      if (prefix != null) unawaited(prefix.output.close());
    }
  }
}
