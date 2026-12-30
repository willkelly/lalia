import 'dart:io';
import 'dart:isolate';

import '../core/protocol.dart' show isEndpointId;
import 'channel_choices.dart';
import 'model.dart';

/// Only the file and the choices cross the isolate boundary. Neither disk
/// access nor decoding a future version's fields belongs on the UI thread.
class ChannelFile implements ChoiceStore {
  ChannelFile(String path, ChannelScope scope) : _file = _location(path, scope);
  final File _file;

  static File _location(String path, ChannelScope scope) {
    final local = scope.localEndpoint;
    final remote = scope.remoteEndpoint;
    final network = scope.networkId;
    if (scope.simulated && local == null && remote == null && network == null) {
      return File('$path.channels');
    }
    if (scope.simulated || local == null || !isEndpointId(local)) {
      throw const FormatException();
    }
    if (network != null && remote == null && isEndpointId(network)) {
      return File('$path/network-$network-$local.channels');
    }
    if (network != null || remote == null || !isEndpointId(remote)) {
      throw const FormatException();
    }
    return File('$path/$local-$remote.channels');
  }

  @override
  Future<ChannelPreferences> read() => Isolate.run(() => _read().choices);

  SavedChoices _read() {
    final type = FileSystemEntity.typeSync(_file.path, followLinks: false);
    if (type == FileSystemEntityType.notFound) return readChoices(null);
    if (type != FileSystemEntityType.file) throw const FileSystemException();
    return readChoices(_file.readAsStringSync());
  }

  @override
  Future<void> write(
    ChannelPreferences choices, {
    bool replaceWindow = false,
    bool replaceTheme = false,
  }) => Isolate.run(() {
    // Recheck the sidecar before atomic replacement. Keep unknown fields
    // even if they were added after this window opened.
    final next = _read().encode(
      choices,
      replaceWindow: replaceWindow,
      replaceTheme: replaceTheme,
    );
    final dir = _file.parent.createTempSync('.channels-');
    try {
      File('${dir.path}/next')
        ..writeAsStringSync(next, flush: true)
        ..renameSync(_file.path);
    } finally {
      dir.deleteSync(recursive: true);
    }
  });
}
