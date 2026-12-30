import 'dart:async';
import 'dart:typed_data';

import 'package:lalia/core/core.dart';
import 'package:lalia/core/protocol.dart';

/// A core that knows of files and pictures only what the screens ask for
/// (doc/design/files.md 7). The test says when it answers.
class PictureCore implements PictureStore {
  final _out = StreamController<Snapshot>.broadcast(sync: true);

  /// What it was asked for about files.
  final List<Command> asked = [];

  /// The requests that wait for [answer], oldest first.
  final List<(Command, int)> open = [];

  /// Who waits for pixels, oldest first.
  final List<(NamedFile, int, Completer<Picture?>)> decoding = [];
  final List<FileUse> uses = [];
  List<Chat> chats = const [generalChannel];
  List<Row> rows = [];
  String? readOnly;

  /// Whether messages wait for [answer] too.
  var holdsMessages = false;
  var _rev = 0, _next = 0;

  @override
  Stream<Snapshot> get snapshots => _out.stream;

  void push({
    int? seq,
    String? error,
    bool placeDataStays = false,
    int? waitingFile,
  }) => _out.add(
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
      chosenFiles: {
        for (final MapEntry(key: seq, value: command) in _sent.entries)
          if (_made[command] case final number?)
            seq: (number: number, percent: null, mayHavePlace: false),
      },
      networkReadOnly: readOnly,
      extensions: {
        'changes_posts': true,
        'answers_actions': true,
        'native_channels': true,
        if (placeDataStays) 'place_data_stays': true,
        'waiting_file': ?waitingFile,
      },
    ),
  );

  @override
  void send(Command command, int seq) {
    final message = command.op == 'submit';
    if (command.op.endsWith('_file') ||
        const {
          'add_picture',
          'leave_out',
          'use_original',
        }.contains(command.op) ||
        message && holdsMessages) {
      if (!message) asked.add(command);
      _sent[seq] = command;
      open.add((command, seq));
    } else {
      scheduleMicrotask(() => push(seq: seq));
    }
  }

  final Map<int, Command> _sent = {};
  final Map<Command, int> _made = {};

  /// What the request [seq] asked for.
  Object? name(int seq) => _sent[seq]!.args['path'] ?? _sent[seq]!.args['name'];

  /// The file that waits as [number].
  FileUse? waiting(int number) =>
      uses.where((use) => use.item.isEmpty && use.part == number).firstOrNull;

  /// [command] made [named] wait. Gives its number, which no other file gets.
  int wait(
    Command command,
    NamedFile named, {
    PlaceData? placeData,
    bool originalKnown = false,
  }) {
    final use = FileUse(
      chat: '${command.args['chat']}',
      item: '',
      part: _next++,
      file: named,
      state: FileUseState.draft,
      placeData: placeData,
      originalKnown: originalKnown,
    );
    uses.add(use);
    return _made[command] = use.part;
  }

  /// [named] waits instead of [use], under its number and at its place.
  void exchange(
    FileUse use,
    NamedFile named, {
    required PlaceData? placeData,
    required bool originalKnown,
  }) => uses[uses.indexOf(use)] = FileUse(
    chat: use.chat,
    item: '',
    part: use.part,
    file: named,
    state: FileUseState.draft,
    placeData: placeData,
    originalKnown: originalKnown,
  );

  /// Answers the request [at], the oldest if it is not named: [waits] is the
  /// number that a file got.
  Command answer({
    int at = 0,
    int? waits,
    bool placeDataStays = false,
    String? error,
  }) {
    final (command, seq) = open.removeAt(at);
    if (error == null) {
      switch (command.op) {
        case 'leave_out':
          // It can wait already, before the app has heard of it.
          final number = _made[_sent[command.args['asked']! as int]];
          if (number != null) uses.remove(waiting(number));
        case 'remove_file':
          uses.remove(waiting(command.args['number']! as int));
        case 'submit':
          // Like the real one: those with these numbers.
          for (final number in [
            ...?(command.args['files'] as Map<int, NamedFile>?)?.keys,
            for (final seq in command.args['reading'] as List<int>? ?? const [])
              _made[_sent[seq]]!,
          ]) {
            uses.remove(waiting(number));
          }
      }
    }
    push(
      seq: seq,
      error: error,
      placeDataStays: placeDataStays,
      waitingFile: waits,
    );
    return command;
  }

  @override
  Future<Picture?> picture(NamedFile file, {required int side}) {
    final answer = Completer<Picture?>();
    decoding.add((file, side, answer));
    return answer.future;
  }

  @override
  Future<void> close() async => _out.close();
}

/// A plain picture of one colour.
Picture plainPicture(
  int width,
  int height, {
  int red = 40,
  PictureMotion? motion,
}) => (
  frame: (
    width: width,
    height: height,
    delay: const Duration(milliseconds: 100),
    rgba: Uint8List.fromList([
      for (var i = 0; i < width * height; i++) ...[red, 120, 90, 255],
    ]),
  ),
  motion: motion,
);
