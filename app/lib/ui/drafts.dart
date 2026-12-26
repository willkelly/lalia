import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';

import 'package:crypto/crypto.dart';
import 'package:flutter/foundation.dart' show listEquals, mapEquals;

import '../core/core.dart' show DiskIoFailure, DraftStore, SavedDraft;
import '../core/protocol.dart';
import 'model.dart';

part 'draft_codec.dart';
part 'network_drafts.dart';
part 'node_drafts.dart';
part 'peer_drafts.dart';

typedef DraftProfile = HistoryIdentity;

/// One private checkpoint per history. Replace completes durably or throws.
abstract interface class DraftFile {
  (String, int) open(DraftProfile profile);
  Uint8List? read();
  void replace(Uint8List? contents);
  String setAside();
  void close();
}

// Only checkpoint fields cross the isolate boundary. In particular do not
// copy the core snapshot, undo stack or widget state on each keystroke.
class DraftCheckpoint {
  const DraftCheckpoint({this.chats = const [], this.edits = const {}});
  final List<Map<String, Object?>> chats;
  final Map<EditKey, EditDraft> edits;
}

class DraftBook {
  DraftBook._([
    this._chats = const {},
    this._damaged = const {},
    this._protected = const {},
    this._edits = const {},
  ]);
  final Set<_Target> _damaged;
  final Set<_Target> _protected;
  final Map<String, _ChatDrafts> _chats;
  final Map<EditKey, EditDraft> _edits;
}

/// One operation at a time. The synchronous implementation also runs
/// directly in deterministic tests; desktop windows use a worker isolate.
abstract interface class DraftWriter {
  FutureOr<DraftBook> open(DraftProfile profile);
  FutureOr<void> replace(DraftCheckpoint drafts);
  FutureOr<String> setAside();
  FutureOr<void> close();
}

enum DraftFailure implements Exception {
  locked(
    'Another window has the chat drafts open. Close it and reopen this window.',
  ),
  stale('The chat drafts changed on disk. Reopen this window.'),
  full('No room for chat drafts. Free disk space.'),
  io(DiskIoFailure.message),
  permissions('Check permissions on the private chat drafts folder.'),
  storage('Could not access chat drafts. Check the disk.'),
  identity('Cannot identify this network history. Check the profile.'),
  foreign('The saved drafts belong to another network or profile.'),
  corrupt('The saved drafts are damaged or unreadable.'),
  invalid('Could not verify the new draft. The previous checkpoint was kept.'),
  unexpected('An unexpected error stopped chat draft recovery.');

  const DraftFailure(this.message);
  final String message;
  bool get canSetAside => this == corrupt || this == foreign;
}

String _text(Object? value) => value is String && wellFormed(value) == value
    ? value
    : throw const FormatException();

// Bind an ID to a text without a second copy of the text.
String _digest(String text) => sha256.convert(utf8.encode(text)).toString();
