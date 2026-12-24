// The real window with a core that only writes down what it is asked to take.
// It shows on each system that files come in by paste, drop and the paperclip,
// and that a picture without a file is refused:
// flutter build SYSTEM -t tool/files_check.dart
//
// LALIA_FILES_LOG names a file that gets one line for each: "file PATH", or
// "picture NAME", which must never come so far. The first line is "ready".
import 'dart:io';

import 'package:flutter/material.dart' hide Row;
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/key_fence.dart' show answerKeyFence;
import 'package:lalia/ui/path.dart' show splitPath;
import 'package:lalia/ui/store.dart';

import '../test/support/files_core.dart';

class _Writer extends FilesCore {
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
        line('picture ${args['name']}');
        return;
      case 'remove_file':
        break;
      default:
        return;
    }
    if (name != null) {
      wait(command, NamedFile(hash: name, size: 1, name: splitPath(name).$2));
    }
    WidgetsBinding.instance.addPostFrameCallback((_) => answer());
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
