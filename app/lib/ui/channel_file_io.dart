import 'dart:convert';
import 'dart:io';
import 'dart:isolate';

import '../core/protocol.dart' show isEndpointId;
import 'model.dart';

/// Only the file and the choices cross the isolate boundary. Neither disk
/// access nor decoding a future version's fields belongs on the UI thread.
class ChannelFile {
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

  Future<ChannelPreferences> read() => Isolate.run(() => _read().choices);

  ({ChannelPreferences choices, Map<String, Object?> fields}) _read() {
    final type = FileSystemEntity.typeSync(_file.path, followLinks: false);
    if (type == FileSystemEntityType.notFound) {
      return (choices: const ChannelPreferences(), fields: const {});
    }
    if (type != FileSystemEntityType.file) throw const FileSystemException();
    final Object? json = jsonDecode(_file.readAsStringSync());
    if (json is! Map<String, Object?>) throw const FormatException();
    Set<String> ids(String key) {
      final values = json[key];
      if (values is! List<Object?> || values.any((id) => id is! String)) {
        throw const FormatException();
      }
      return Set.unmodifiable(values.whereType<String>());
    }

    final lastChat = json['lastChat'];
    return (
      choices: ChannelPreferences(
        muted: ids('muted'),
        dimmed: ids('dimmed'),
        hiddenNotes: json.containsKey('hiddenNotes')
            ? ids('hiddenNotes')
            : const {},
        lastChat: lastChat is String ? lastChat : null,
        variableWidth: json['variableWidth'] == true,
        externalMedia:
            !json.containsKey('externalMedia') || json['externalMedia'] == true,
      ),
      fields: json,
    );
  }

  Future<void> write(ChannelPreferences choices) => Isolate.run(() {
    // Recheck the sidecar before atomic replacement. Keep unknown fields
    // even if they were added after this window opened.
    final fields = _read().fields;
    final changes = choices.toJson();
    if (fields.containsKey('hiddenNotes')) {
      changes['hiddenNotes'] = choices.hiddenNotes.toList();
    }
    if (fields['externalMedia'] is bool) {
      changes['externalMedia'] = choices.externalMedia;
    } else if (fields.containsKey('externalMedia')) {
      changes.remove('externalMedia');
    }
    // A newer representation is opaque. Keep it even on explicit selection.
    if (fields['lastChat'] is! String?) changes.remove('lastChat');
    if (fields['variableWidth'] is bool) {
      changes['variableWidth'] = choices.variableWidth;
    } else if (fields.containsKey('variableWidth')) {
      changes.remove('variableWidth');
    }
    final dir = _file.parent.createTempSync('.channels-');
    try {
      File('${dir.path}/next')
        ..writeAsStringSync(jsonEncode({...fields, ...changes}), flush: true)
        ..renameSync(_file.path);
    } finally {
      dir.deleteSync(recursive: true);
    }
  });
}
