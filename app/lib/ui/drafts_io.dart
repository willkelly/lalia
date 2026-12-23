import 'dart:async';
import 'dart:io';
import 'dart:isolate';
import 'dart:typed_data';

import 'package:flutter/foundation.dart' show listEquals;

import '../core/core.dart';
import '../core/line_core.dart';
import '../core/private_files.dart';
import '../core/protocol.dart' show isEndpointId;
import 'drafts.dart';

NoteDrafts? draftsFor(Core core) => core is DraftStore
    ? NoteDrafts.using(NodeDraftStorage(core))
    : core is LocalCore && core.stateFile != null && Platform.isLinux
    ? NoteDrafts.using(
        DraftWorker(core.stateFile!, peer: core is LineCore ? core : null),
      )
    : null;

enum _Control { setAside, close }

/// The worker owns the lock, raw checkpoint and codec for the lifetime
/// of the window. Each request has exactly one response. An unexpected
/// exit also wakes the pending operation, without leaking exception text.
class DraftWorker implements DraftWriter {
  DraftWorker(this.path, {this.peer});
  final String path;
  final LineCore? peer;
  late final DraftProfile _profile;
  final _port = ReceivePort();
  late final _responses = StreamIterator<Object?>(_port);
  SendPort? _commands;

  Future<T> _receive<T>() async {
    while (await _responses.moveNext()) {
      final response = _responses.current;
      if (response case (final SendPort reply, final Object batch)) {
        try {
          reply.send(await peer!.draftBatch(_profile, batch));
        } on Object {
          reply.send(null);
        }
        continue;
      }
      if (response is DraftFailure) throw response;
      if (response is T) return response;
      break;
    }
    _commands = null;
    throw DraftFailure.unexpected;
  }

  @override
  Future<DraftBook> open(DraftProfile profile) async {
    _profile = profile;
    await Isolate.spawn(
      _serve,
      (path, _port.sendPort, peer?.draftDatabase != null),
      onExit: _port.sendPort,
      debugName: 'local drafts',
    );
    _commands = await _receive<SendPort>();
    _commands!.send(profile);
    return _receive<DraftBook>();
  }

  @override
  Future<void> replace(DraftCheckpoint notes) async {
    _commands!.send(notes);
    await _receive<bool>();
  }

  @override
  Future<String> setAside() async {
    _commands!.send(_Control.setAside);
    return _receive<String>();
  }

  @override
  Future<void> close() async {
    try {
      if (_commands != null) {
        _commands!.send(_Control.close);
        await _receive<Null>(); // onExit, after finally released the lock
      }
    } finally {
      _port.close();
    }
  }
}

Future<void> _serve((String, SendPort, bool) start) async {
  final (path, replies, selected) = start;
  Future<Map<String, Object?>> exchange(Object batch) async {
    final port = ReceivePort();
    try {
      replies.send((port.sendPort, batch));
      final result = await port.first;
      if (result is Map<String, Object?>) return result;
      throw DraftFailure.storage;
    } finally {
      port.close();
    }
  }

  final file = LocalDraftFile(path);
  late final DraftWriter storage;
  final commands = ReceivePort();
  replies.send(commands.sendPort);
  try {
    await for (final Object? request in commands) {
      try {
        switch (request) {
          case DraftProfile profile:
            storage = selected
                ? PeerDraftStorage(exchange)
                : profile.networkId == null
                ? DraftStorage(file)
                : NetworkDraftStorage(file);
            replies.send(await storage.open(profile));
          case DraftCheckpoint notes:
            await storage.replace(notes);
            replies.send(true);
          case _Control.setAside:
            replies.send(await storage.setAside());
          case _Control.close:
            return;
          default:
            throw DraftFailure.unexpected;
        }
      } on Object catch (error) {
        replies.send(error is DraftFailure ? error : DraftFailure.unexpected);
      }
    }
  } finally {
    file.close();
    commands.close();
  }
}

/// Paired and simulated histories already have a lock file. A network
/// driver locks the profile directory itself, so use a private marker
/// for this window's checkpoint, independent of the mutable journal.
String _history(String path, DraftProfile snapshot) {
  final local = snapshot.localEndpoint;
  final remote = snapshot.remoteEndpoint;
  if (snapshot.networkId case final network?) {
    if (snapshot.simulated ||
        remote != null ||
        local == null ||
        !isEndpointId(local) ||
        !isEndpointId(network)) {
      throw DraftFailure.identity;
    }
    path = '$path/network-$network-$local';
    final marker = File('$path.lock');
    if (!marker.existsSync()) marker.createSync(exclusive: true);
  } else if (!snapshot.simulated) {
    if (local == null ||
        remote == null ||
        !isEndpointId(local) ||
        !isEndpointId(remote)) {
      throw DraftFailure.identity;
    }
    path = '$path/$local-$remote.json';
  }
  final lock = File('$path.lock');
  _requireType(lock, FileSystemEntityType.file);
  return lock.resolveSymbolicLinksSync();
}

void _requireType(FileSystemEntity entity, FileSystemEntityType type) {
  if (FileSystemEntity.typeSync(entity.path, followLinks: false) != type) {
    throw DraftFailure.permissions;
  }
}

/// The app can outlive the child holding the driver's lock. Exclude a
/// second window even then, and check the previous checkpoint before
/// replacing it. Neither lock proves anything about intervening runs.
class LocalDraftFile implements DraftFile {
  LocalDraftFile(this.path);

  final String path;
  late final Directory _dir;
  late final File _lock;
  late final DateTime _changed;
  int _fd = -1;
  Uint8List? _previous;

  File get _saved => File('${_dir.path}/saved');
  File get _next => File('${_dir.path}/next');

  @override
  (String, int) open(DraftProfile snapshot) => _io(() {
    _lock = File(_history(path, snapshot));
    _changed = _lock.statSync().changed;
    _dir = Directory('${_lock.path}.drafts');
    if (!_dir.existsSync()) {
      createPrivate(_dir);
    }
    _requireType(_dir, FileSystemEntityType.directory);
    if (_dir.statSync().mode & 0x3f != 0) throw DraftFailure.permissions;
    _fd = openDirectory(_dir);
    if (!lockDirectory(_fd)) throw DraftFailure.locked;
    syncParent(_dir);
    // The commit point is rename. Ignore any interrupted preparation.
    if (_next.existsSync()) _next.deleteSync();
    syncDirectory(_fd);
    return (_lock.path, _changed.microsecondsSinceEpoch);
  });

  Uint8List? _current() {
    if (_fd < 0 || _lock.statSync().changed != _changed) {
      throw DraftFailure.stale;
    }
    _requireType(_dir, FileSystemEntityType.directory);
    if (_dir.statSync().mode & 0x3f != 0) throw DraftFailure.permissions;
    final file = _saved;
    final type = FileSystemEntity.typeSync(file.path, followLinks: false);
    if (type == FileSystemEntityType.notFound) return null;
    if (type != FileSystemEntityType.file || file.statSync().mode & 0x3f != 0) {
      throw DraftFailure.permissions;
    }
    return file.readAsBytesSync();
  }

  @override
  Uint8List? read() => _previous = _io(_current);

  @override
  void replace(Uint8List? contents) => _io(() {
    if (!listEquals(_current(), _previous)) throw DraftFailure.stale;
    if (contents == null) {
      if (_previous != null) _saved.deleteSync();
    } else {
      replacePrivate(_next, _saved, contents);
    }
    // Rename has happened even if syncing its parent fails. A manual
    // retry must compare against these exact bytes and sync again.
    _previous = contents;
    syncDirectory(_fd);
  });

  @override
  String setAside() => _io(() {
    if (_previous == null || !listEquals(_current(), _previous)) {
      throw DraftFailure.stale;
    }
    final saved = setAsidePrivate(_saved, _fd, 'recovery-', 'saved');
    _previous = null;
    return saved;
  });

  @override
  void close() {
    if (_fd >= 0) closeDirectory(_fd);
    _fd = -1;
  }
}

T _io<T>(T Function() action) {
  try {
    return action();
  } on FileSystemException catch (error) {
    throw switch (error.osError?.errorCode) {
      28 || 122 => DraftFailure.full,
      1 || 13 || 30 => DraftFailure.permissions,
      _ => DraftFailure.storage,
    };
  }
}
