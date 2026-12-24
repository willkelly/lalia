import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/path.dart';
import 'package:lalia/ui/store.dart';

import 'support/app.dart';
import 'support/player.dart' show Staged;

final _chat = generalChannel.id;
const _file = NamedFile(hash: 'ab', size: 2048, name: 'a report.final.pdf');

FileUse _use(
  FileUseState state, {
  String item = 'e1',
  int part = 0,
  int done = 0,
  String? from,
  String? reason,
  String? path,
}) => FileUse(
  chat: _chat,
  item: item,
  part: part,
  file: _file,
  state: state,
  done: done,
  from: from,
  reason: reason,
  savedPath: path,
);

void main() {
  late Staged core;
  var rev = 0;
  void show(
    List<FileUse> uses, {
    int? seq,
    String? error,
    List<Row> rows = const [],
  }) => core.out.add(
    Snapshot(
      rev: ++rev,
      seq: seq,
      error: error,
      online: true,
      chats: const [generalChannel],
      rows: rows,
      defaultChat: _chat,
      localEndpoint: '1' * 64,
      networkId: '2' * 64,
      fileUses: uses,
      extensions: const {'changes_posts': true, 'answers_actions': true},
    ),
  );

  Future<Store> open(WidgetTester tester) async {
    core = Staged();
    final store = await pumpApp(tester, core: core);
    show(const []);
    await tester.pumpAndSettle();
    return store;
  }

  testWidgets('a file of a message says what happens and has one button', (
    tester,
  ) async {
    final store = await open(tester);
    final row = Row(
      chat: _chat,
      id: 'm',
      eventId: 'e1',
      author: 'mira',
      text: '',
      status: 'received',
      files: const [_file],
    );
    const cancel = ('Cancel', 'cancel_file');
    const download = ('Download', 'save_file');
    final cases = [
      (null, null, download),
      (_use(FileUseState.here), null, download),
      (_use(FileUseState.mismatch), 'does not match', cancel),
      (_use(FileUseState.waiting), 'Waiting', cancel),
      (
        _use(FileUseState.fetching, done: 1024, from: 'kai'),
        '1 of 2 KB from kai',
        cancel,
      ),
      (_use(FileUseState.nobodyHasIt), 'Nobody online has it', cancel),
      (_use(FileUseState.nobodyOnline), 'Nobody else is online', cancel),
      (
        _use(FileUseState.storeFault, reason: 'Disk full.'),
        'Disk full',
        cancel,
      ),
      (_use(FileUseState.unreadable), 'cannot read it', download),
      (_use(FileUseState.saving), 'Saving', cancel),
      (_use(FileUseState.cannotSave, reason: 'No.'), 'No.', cancel),
    ];
    for (final (use, said, (label, op)) in cases) {
      show([?use], rows: [row]);
      await tester.pumpAndSettle();
      final reason = '${use?.state}';
      // The whole name, so that its ending can be read.
      expect(find.text(_file.name), findsOneWidget, reason: reason);
      if (said != null) {
        expect(find.textContaining(said), findsOneWidget, reason: reason);
      }
      core.sent.clear();
      await tester.tap(find.byTooltip(label));
      final (command, _) = core.sent.single;
      expect(command.op, op, reason: reason);
      expect(command.args['item'], 'e1');
      expect(command.args['part'], 0);
    }
    show([_use(FileUseState.noAccess)], rows: [row]);
    await tester.pumpAndSettle();
    expect(find.textContaining('no longer read this chat'), findsOneWidget);
    core.sent.clear();
    await tester.tap(find.byTooltip('Download'), warnIfMissed: false);
    expect(core.sent, isEmpty);
    for (final (path, folder, name, address) in [
      ('/home/a/b.pdf', '/home/a/', 'b.pdf', 'file:///home/a/'),
      (r'/home/a/b\c.pdf', '/home/a/', r'b\c.pdf', 'file:///home/a/'),
      (
        r'C:\Users\a b\c.pdf',
        r'C:\Users\a b\',
        'c.pdf',
        'file:///C:/Users/a%20b/',
      ),
      (r'\\nas\share\c.pdf', r'\\nas\share\', 'c.pdf', 'file://nas/share/'),
    ]) {
      show([_use(FileUseState.saved, path: path)], rows: [row]);
      await tester.pumpAndSettle();
      expect(find.byTooltip('Show in folder'), findsOneWidget);
      final opened = step(
        store.state,
        ShowSavedFile(store.state.core.fileUses!.single),
      ).effects.whereType<OpenFile>().single.path;
      expect(opened, folder);
      expect(splitPath(path).$2, name);
      expect('${fileAddress(opened)}', address);
    }
  });

  testWidgets('a message takes its waiting files along, also without text', (
    tester,
  ) async {
    final store = await open(tester);
    expect(store.state.canSubmit(_chat), isFalse);
    core.sent.clear();
    store.dispatch(AttachFile(_chat, paths: const ['/tmp/a.txt']));
    final (add, seq) = core.sent.single;
    expect((add.op, add.args['path']), ('add_file', '/tmp/a.txt'));
    await tester.pumpAndSettle();
    expect(find.text('Preparing a.txt…'), findsOneWidget);
    // The message would leave without the file.
    store.dispatch(DraftChanged(_chat, 'words', 5, 5));
    expect(store.state.canSubmit(_chat), isFalse);
    show([_use(FileUseState.draft, item: '', part: 7)], seq: seq);
    await tester.pumpAndSettle();
    expect(find.text('Preparing a.txt…'), findsNothing);
    expect(find.text(_file.name), findsOneWidget);
    store.dispatch(DraftChanged(_chat, '', 0, 0));
    expect(store.state.canSubmit(_chat), isTrue);

    core.sent.clear();
    await tester.tap(find.byTooltip('Remove'));
    final (remove, removing) = core.sent.single;
    expect(remove.args, {'number': 7});
    // What was removed never leaves, also before the core has answered.
    expect(store.state.canSubmit(_chat), isFalse);
    show(
      [_use(FileUseState.draft, item: '', part: 7)],
      seq: removing,
      error: 'The disk is full.',
    );
    expect(store.state.canSubmit(_chat), isTrue);

    core.sent.clear();
    store.dispatch(Submit(_chat, nowMs: 1));
    final (submit, _) = core.sent.single;
    expect(submit.args['text'], '');
    expect(submit.args['files'], [_file]);
  });

  testWidgets('a refused file says why and does not stop the message', (
    tester,
  ) async {
    final store = await open(tester);
    core.sent.clear();
    store.dispatch(AttachFile(_chat, paths: const ['/tmp/a.txt']));
    show(const [], seq: core.sent.single.$2, error: 'This is a folder.');
    await tester.pumpAndSettle();
    expect(find.textContaining('This is a folder.'), findsWidgets);
    store.dispatch(DraftChanged(_chat, 'words', 5, 5));
    expect(store.state.canSubmit(_chat), isTrue);
  });
}
