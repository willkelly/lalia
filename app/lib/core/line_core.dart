import 'dart:async';
import 'dart:convert';

import 'core.dart';
import 'protocol.dart';
import 'setup.dart';

enum RecoveryStatus {
  locked,
  kept,
  rebuilding,
  restored,
  full,
  io,
  unverified,
  failed,
}

class HistoryRecovery {
  const HistoryRecovery(
    this.status, {
    this.requiredBytes,
    this.backup,
    this.check,
  });
  final RecoveryStatus status;
  final int? requiredBytes;
  final String? backup, check;
}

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
  Future<void> checkStartupExit() async {}

  /// EOF can publish a staged recovery. Do not reopen or hide the window
  /// until the peer has released its lock and reported success.
  Future<void> finishRecovery() => close();

  // One private exchange at a time, separate from snapshot sequence
  // numbers. Startup can be waiting on this very reply to release a push.
  String? _database;
  String? get draftDatabase => _database;
  bool _identified = false;
  bool _ended = false;
  int _request = 0;
  Completer<Fields>? _pending;

  // Startup only. Neither the generation nor the choice is a chat
  // command, a draft capability, or part of a public snapshot.
  final _recovery = StreamController<HistoryRecovery>.broadcast();
  Stream<HistoryRecovery> get recovery => _recovery.stream;
  // Display only: no identification, draft request or command response.
  final _opening = StreamController<Snapshot?>.broadcast(sync: true);
  Stream<Snapshot?> get openingUpdates => _opening.stream;
  Stream<Snapshot> get opening =>
      openingUpdates.where((page) => page != null).map((page) => page!);
  String? _locked;
  RecoveryStatus? _status;

  void decideRecovery({required bool rebuild}) {
    final database = _locked;
    if (database == null ||
        _identified ||
        _ended ||
        _status != RecoveryStatus.locked) {
      return;
    }
    final status = rebuild ? RecoveryStatus.rebuilding : RecoveryStatus.kept;
    _status = status;
    _recovery.add(HistoryRecovery(status));
    sendLine(
      jsonEncode({
        'history_recovery': rebuild ? 'continue' : 'keep',
        'database': database,
      }),
    );
  }

  void _history(Fields fields) {
    if (_identified || stateFile == null) throw const FormatException();
    final name = fields['history_recovery'];
    if (name is! String) throw const FormatException();
    final status = RecoveryStatus.values.byName(name);
    final bytes = fields['required'];
    final database = fields['database'];
    final check = fields['check'];
    final backup = fields['backup'];
    if (status == RecoveryStatus.locked &&
        _status == null &&
        database is String &&
        check is String &&
        isEndpointId(database) &&
        bytes is int &&
        bytes > 0) {
      _locked = database;
      _status = status;
      _recovery.add(
        HistoryRecovery(status, requiredBytes: bytes, check: check),
      );
    } else if (status == RecoveryStatus.restored &&
        (_status == null || _status == RecoveryStatus.rebuilding) &&
        backup is String &&
        backup.isNotEmpty) {
      _status = status;
      _recovery.add(HistoryRecovery(status, backup: backup));
    } else if (_status == null && status == RecoveryStatus.unverified) {
      // A previously authorized installation failed verification on reopen.
      _status = status;
      _recovery.add(HistoryRecovery(status));
    } else if (_status == RecoveryStatus.rebuilding &&
        const {
          RecoveryStatus.full,
          RecoveryStatus.io,
          RecoveryStatus.unverified,
          RecoveryStatus.failed,
        }.contains(status) &&
        bytes is int &&
        bytes > 0) {
      _status = status;
      _recovery.add(
        HistoryRecovery(
          status,
          requiredBytes: bytes,
          check: check is String ? check : null,
        ),
      );
    } else {
      throw const FormatException();
    }
  }

  Future<Fields> draftBatch(HistoryIdentity profile, Object batch) async {
    if (_ended || _pending != null || _database == null) {
      throw const CoreFailure('Draft checkpoint unavailable.');
    }
    final pending = _pending = Completer<Fields>();
    try {
      sendLine(
        jsonEncode({
          'op': 'drafts',
          'request': ++_request,
          'network': profile.networkId,
          'local': profile.localEndpoint,
          'database': _database,
          'batch': batch,
        }),
      );
      return await pending.future;
    } finally {
      _pending = null;
    }
  }

  Stream<Snapshot> _decode(Stream<String> lines, _Setup? prefix) async* {
    final displayed = <String>{};
    (String?, String?, String?)? selection;
    String? layout;
    var startup = true;
    var discarded = false;
    try {
      await for (final line in lines) {
        final fields = jsonDecode(line);
        if (fields is! Fields) throw const FormatException();
        if (prefix != null || !fields.containsKey('opening_pane')) {
          startup = false;
        }
        if (prefix != null && !prefix.output.isClosed) {
          if (fields['seq'] != null || fields['setup'] != null) {
            prefix.output.add(fields);
          }
        } else if (fields.containsKey('history_recovery')) {
          if (fields.containsKey('opening_pane')) throw const FormatException();
          if (selection != null &&
              fields['history_recovery'] == 'locked' &&
              fields['database'] != selection.$3) {
            throw const FormatException('Opening selection changed');
          }
          _history(fields);
        } else if (_status != null && _status != RecoveryStatus.restored) {
          throw const FormatException();
        } else if (fields.containsKey('opening_pane')) {
          if (prefix != null ||
              stateFile == null ||
              _identified ||
              _status != null ||
              fields.containsKey('draft_reply') ||
              fields['seq'] != null) {
            throw const FormatException('Mixed opening and command traffic');
          }
          if (discarded) continue;
          final chat = fields['opening_pane'];
          final Snapshot pane;
          try {
            pane = Snapshot.fromJson(fields);
          } on Object {
            discarded = true;
            _opening.add(null);
            continue;
          }
          final current = (
            pane.networkId,
            pane.localEndpoint,
            pane.layoutDatabase,
          );
          final saved = pane.paneLayout;
          if (chat is! String ||
              !displayed.add(chat) ||
              saved == null ||
              !saved.panes.any((p) => p.chat == chat) ||
              selection != null && selection != current ||
              layout != null && layout != jsonEncode(saved) ||
              pane.chats.length != 1 ||
              pane.chats.single.id != chat ||
              chat != generalChannel.id &&
                  pane.discordChannels?[chat]?.loaded != true ||
              pane.rows.length > 100 ||
              pane.rows.any((row) => row.chat != chat)) {
            discarded = true;
            _opening.add(null);
            continue;
          }
          selection = current;
          layout ??= jsonEncode(saved);
          _opening.add(pane);
        } else if (fields.containsKey('draft_reply')) {
          final pending = _pending;
          if (pending == null ||
              pending.isCompleted ||
              fields['draft_reply'] is! int ||
              fields['draft_reply'] != _request) {
            throw const FormatException();
          }
          pending.complete(fields);
        } else {
          final snapshot = Snapshot.fromJson(fields);
          final database = fields['draft_database'];
          if (fields.containsKey('draft_database') &&
              (snapshot.networkId == null ||
                  database is! String ||
                  !isEndpointId(database))) {
            throw const FormatException();
          }
          if ((_identified && database != _database) ||
              (_status == null &&
                  selection != null &&
                  (snapshot.recoveryHold ||
                      selection !=
                          (
                            snapshot.networkId,
                            snapshot.localEndpoint,
                            database,
                          ))) ||
              (_status == RecoveryStatus.restored &&
                  (database == null || database == _locked))) {
            throw const FormatException();
          }
          _identified = true;
          if (database is String) _database = database;
          yield snapshot;
        }
      }
      if (startup) await checkStartupExit();
    } on CoreFailure catch (error) {
      if (prefix == null || prefix.output.isClosed) rethrow;
      prefix.output.addError(error);
    } on Object {
      malformed();
      throw const CoreFailure('The core wrote something that is no snapshot.');
    } finally {
      _ended = true;
      if (_status == RecoveryStatus.locked ||
          _status == RecoveryStatus.rebuilding) {
        _recovery.add(const HistoryRecovery(RecoveryStatus.failed));
      }
      unawaited(_recovery.close());
      unawaited(_opening.close());
      final pending = _pending;
      if (pending != null && !pending.isCompleted) {
        pending.completeError(
          const CoreFailure('Draft checkpoint interrupted.'),
        );
      }
      if (prefix != null) unawaited(prefix.output.close());
    }
  }
}
