// A scripted stand-in for a paired peer's core, speaking the part of
// `doc/files.md` that a simulator does not: a file of this device read
// from a path and offered, with the command on disk that the snapshots
// show meanwhile and its stopping.  Nothing in it happens by itself:
// the test says when bytes are read and how the reading ends.  Chat,
// and what becomes of a card once it is there, is the reference
// machine's.

import 'dart:async';

import 'package:lalia/core/core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';

/// The most bytes the scripted peer shares in one file.
const scriptedLimit = 8 * 1024 * 1024 * 1024;

class ScriptedPeer {
  final ReferenceMachine machine = ReferenceMachine();

  /// Every `file` action it was sent, in order, with the `seq` of each.
  final List<({int seq, Map<String, Object?> action})> asked = [];

  /// The chats that take a file of this device (`file_offer_chats`);
  /// null as an older core, which does not say.
  List<String>? offerChats;

  /// What is wrong with file storage as things stand (`file_error`
  /// on every snapshot), if anything.
  String? storage;

  /// The command on disk, as `file_pending` has it, if there is one.
  Map<String, Object?>? pending;

  Snapshot? _last;
  int _bump = 0;
  int _ts = 100;

  /// [from], which is the machine's, as a paired peer would say it;
  /// with [own], as this script's own answer to [seq] or to nothing.
  Snapshot _say(Snapshot from, {bool own = false, int? seq, String? refusal}) {
    _last = from;
    final j = from.toJson()
      ..['simulated'] = false
      ..['file_max_bytes'] = scriptedLimit
      ..['rev'] = from.rev + _bump
      ..remove('file_pending');
    if (own) {
      j
        ..['seq'] = seq
        ..remove('error')
        ..remove('error_kind')
        ..remove('file_error');
    }
    if (pending case final p?) j['file_pending'] = {...p};
    if (offerChats case final chats?) j['file_offer_chats'] = [...chats];
    if (storage case final code?) j['file_error'] = code;
    if (refusal != null) {
      j
        ..['error'] = refusal
        ..['error_kind'] = refusal
        ..['file_error'] = refusal;
    }
    return Snapshot.fromJson(j);
  }

  /// What it has to say of its own accord, or to a command it answers
  /// without the machine.
  Snapshot _again({int? seq, String? refusal}) {
    _bump += 1;
    return _say(
      _last ?? machine.handleLine(const Command.snapshot().encode()),
      own: true,
      seq: seq,
      refusal: refusal,
    );
  }

  /// The answer to [command].
  Snapshot receive(Command command, int seq) {
    final action = command.op == 'file' ? command.args['action'] : null;
    if (action is! Map<String, Object?>) {
      return _say(machine.handleLine(command.encode(seq)));
    }
    asked.add((seq: seq, action: action));
    switch (action['op']) {
      case 'offer':
        final path = action['path'];
        if (pending != null) return _again(seq: seq, refusal: 'file_busy');
        if (path is! String) return _again(seq: seq, refusal: 'invalid_path');
        pending = {
          'seq': seq,
          'op': 'offer',
          'chat': action['chat'],
          'sender': localMember,
          'id': action['id'],
          'filename': path.substring(path.lastIndexOf('/') + 1),
          'phase': 'copying',
          'bytes': 0,
          'total': null,
        };
        // No answer yet: the snapshot that follows only shows the work.
        return _again();
      case 'cancel_pending':
        final p = pending;
        // Reading and checking can both be stopped; finishing cannot.
        if (p == null ||
            p['seq'] != action['seq'] ||
            p['phase'] == 'finishing') {
          return _again(seq: seq, refusal: 'stale_pending');
        }
        p['cancelling'] = true;
        return _again(seq: seq);
      default:
        return _say(machine.handleLine(command.encode(seq)));
    }
  }

  /// [bytes] of [total] have been read.
  Snapshot read(int bytes, int total) {
    pending!
      ..['bytes'] = bytes
      ..['total'] = total;
    return _again();
  }

  /// Says how things stand, of its own accord.
  Snapshot quiet() => _again();

  /// The chat loop has taken the file: it is too late to stop.
  Snapshot finishing() {
    pending!['phase'] = 'finishing';
    return _again();
  }

  /// The file is offered: the answer to the offer, with its card and
  /// its post.
  Snapshot offered() {
    final p = pending!;
    pending = null;
    final seq = p['seq'];
    final total = p['total'];
    final answer = machine.handleLine(
      Command.fileOffer(
        sender: localMember,
        chat: p['chat'] is String ? '${p['chat']}' : null,
        id: '${p['id']}',
        filename: '${p['filename']}',
        size: total is int ? total : 0,
        ts: _ts++,
      ).encode(seq is int ? seq : null),
    );
    return _say(answer);
  }

  /// The offer ends without a file offered, refused as [code]: stopped
  /// is `file_cancelled`.
  Snapshot refused(String code) {
    final seq = pending!['seq'];
    pending = null;
    return _again(seq: seq is int ? seq : null, refusal: code);
  }
}

/// [ScriptedPeer] as the core of a window.
class ScriptedCore implements Core {
  final ScriptedPeer peer = ScriptedPeer();
  final StreamController<Snapshot> _out = StreamController.broadcast(
    sync: true,
  );

  @override
  Stream<Snapshot> get snapshots => _out.stream;

  final List<(Command, int)> _lines = [];
  bool _answering = false;

  @override
  void send(Command command, int seq) {
    _lines.add((command, seq));
    if (_answering) return;
    _answering = true;
    while (_lines.isNotEmpty) {
      final (next, at) = _lines.removeAt(0);
      _out.add(peer.receive(next, at));
    }
    _answering = false;
  }

  /// Says what the script made happen.
  void say(Snapshot snapshot) => _out.add(snapshot);

  @override
  Future<void> close() => _out.close();
}
