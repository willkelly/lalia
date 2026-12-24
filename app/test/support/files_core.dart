import 'dart:async';

import 'package:lalia/core/core.dart';
import 'package:lalia/core/protocol.dart';

/// A core that knows of files only what the screens ask for, and nothing of
/// pictures, like the real one so far (doc/design/files.md 7). The test says
/// when it answers.
class FilesCore implements Core {
  final _out = StreamController<Snapshot>.broadcast(sync: true);

  /// What it was asked for about files.
  final List<Command> asked = [];

  /// The requests that wait for [answer], oldest first.
  final List<(Command, int)> open = [];

  final List<FileUse> uses = [];
  List<Chat> chats = const [generalChannel];
  List<Row> rows = [];
  String? readOnly;

  /// Whether messages wait for [answer] too.
  var holdsMessages = false;
  var _rev = 0, _next = 0;

  @override
  Stream<Snapshot> get snapshots => _out.stream;

  void push({int? seq, String? error}) => _out.add(
    Snapshot(
      rev: ++_rev,
      seq: seq,
      error: error,
      online: true,
      chats: chats,
      rows: [...rows],
      defaultChat: chats.first.id,
      localEndpoint: '1' * 64,
      networkId: '2' * 64,
      fileUses: [...uses],
      networkReadOnly: readOnly,
      extensions: {
        'changes_posts': true,
        'answers_actions': true,
        'native_channels': true,
      },
    ),
  );

  @override
  void send(Command command, int seq) {
    final message = command.op == 'submit';
    if (command.op.endsWith('_file') || message && holdsMessages) {
      if (!message) asked.add(command);
      open.add((command, seq));
    } else {
      asked.add(command);
      scheduleMicrotask(
        () => push(
          seq: seq,
          error: command.op == 'add_picture'
              ? 'not available yet: add_picture'
              : null,
        ),
      );
    }
  }

  /// The file that waits as [number].
  FileUse? waiting(int number) =>
      uses.where((use) => use.item.isEmpty && use.part == number).firstOrNull;

  /// [command] made [named] wait. No other file gets its number.
  void wait(Command command, NamedFile named) => uses.add(
    FileUse(
      chat: '${command.args['chat']}',
      item: '',
      part: _next++,
      file: named,
      state: FileUseState.draft,
    ),
  );

  /// Answers the request [at], the oldest if it is not named.
  void answer({int at = 0, String? error}) {
    final (command, seq) = open.removeAt(at);
    if (error == null) {
      switch (command.op) {
        case 'remove_file':
          uses.remove(waiting(command.args['number']! as int));
        case 'submit':
          // Like the real one: the first that waits with this content.
          for (final file in command.args['files'] as List<NamedFile>? ?? []) {
            uses.remove(
              uses
                  .where(
                    (use) =>
                        use.item.isEmpty &&
                        use.chat == command.args['chat'] &&
                        use.file.hash == file.hash,
                  )
                  .firstOrNull,
            );
          }
      }
    }
    push(seq: seq, error: error);
  }

  @override
  Future<void> close() async => _out.close();
}
