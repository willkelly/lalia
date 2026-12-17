import 'dart:convert';

import 'embedded_session.dart';
import 'line_core.dart';

/// Opt-in Linux simulator using the same protocol adapter as ProcessCore.
class EmbeddedCore extends LineCore {
  EmbeddedCore(
    String library, {
    String? stateFile,
    bool pairing = false,
    bool otherSimulator = false,
  }) : this._(
         EmbeddedSession.open(
           library,
           stateFile: stateFile,
           pairing: pairing,
           otherSimulator: otherSimulator,
         ),
         stateFile,
         pairing,
       );

  EmbeddedCore._(this._session, String? stateFile, bool pairing)
    : super(_session.records.map(utf8.decode), stateFile, pairing);

  final EmbeddedSession _session;

  @override
  void sendLine(String line) => _session.send(line);

  @override
  Future<void> cancel() => _session.stop();

  @override
  Future<void> close() => _session.close();
}
