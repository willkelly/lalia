// The real window with a core that only writes down what it is asked to take.
// It shows on each system that files and pictures come in by paste, drop and
// the paperclip: flutter build SYSTEM -t tool/files_check.dart
//
// LALIA_FILES_LOG names a file that gets one line for each: "file PATH", or
// "picture NAME LENGTH SHA-256", or "text TEXT" if a message is sent. The first line is "ready". The last picture is
// beside it, with ".picture" at the end of the name.
import 'dart:io';
import 'dart:typed_data';

import 'package:crypto/crypto.dart' show sha256;
import 'package:flutter/material.dart' hide Row;
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/key_fence.dart' show answerKeyFence;
import 'package:lalia/ui/path.dart' show splitPath;
import 'package:lalia/ui/store.dart';

import '../test/support/picture_core.dart';

class _Writer extends PictureCore {
  final _log = File(Platform.environment['LALIA_FILES_LOG']!);

  void line(String line) =>
      _log.writeAsStringSync('$line\n', mode: FileMode.append, flush: true);

  @override
  void send(Command command, int seq) {
    super.send(command, seq);
    final args = command.args;
    String? name;
    switch (command.op) {
      case 'add_file':
        name = '${args['path']}';
        line('file $name');
      case 'add_picture':
        name = '${args['name']}';
        final bytes = args['bytes']! as Uint8List;
        File('${_log.path}.picture').writeAsBytesSync(bytes);
        line('picture $name ${bytes.length} ${sha256.convert(bytes)}');
      case 'submit':
        line('text ${args['text']}');
        return;
      case 'remove_file':
        break;
      default:
        return;
    }
    WidgetsBinding.instance.addPostFrameCallback(
      (_) => answer(
        waits: name == null
            ? null
            : wait(
                command,
                NamedFile(hash: name, size: 1, name: splitPath(name).$2),
              ),
      ),
    );
  }
}

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  answerKeyFence();
  final core = _Writer();
  final store = Store(core, clientId: 'check');
  runApp(LaliaApp(store: store));
  WidgetsBinding.instance.addPostFrameCallback((_) {
    core.push();
    core.line('ready');
  });
}
