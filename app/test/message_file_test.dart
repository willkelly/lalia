import 'dart:typed_data';

import 'package:flutter/material.dart' hide Row;
import 'package:flutter/rendering.dart' show RenderParagraph;
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show integers, sampled;
import 'package:lalia/core/core.dart' show CoreFailure, FileRoom;
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/message_file.dart' show FileName;
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/path.dart';
import 'package:lalia/ui/store.dart';

import 'support/app.dart';
import 'support/hegel.dart';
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

/// A core that keeps a limit for files.
class _Room extends Staged implements FileRoom {
  int? limit = 10000000000;
  bool refuses = false;
  bool unreadable = false;

  @override
  Future<({int? limit, int own})> fileRoom() async => unreadable
      ? throw StateError('no core')
      : (limit: limit, own: 3200000000);

  @override
  Future<void> setFileLimit(int? bytes) async {
    if (refuses) throw const CoreFailure('the disk is full');
    limit = bytes;
  }
}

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
      extensions: const {
        'changes_posts': true,
        'answers_actions': true,
        'replies': true,
      },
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
      (_use(FileUseState.nobodyLeft), 'No device of this chat', cancel),
      (_use(FileUseState.makingRoom), 'Making room', cancel),
      (_use(FileUseState.noRoom, reason: '80 MB'), '80 MB', cancel),
      (_use(FileUseState.saving), 'Saving', cancel),
      (
        _use(FileUseState.waitingForDisk, from: 'kai'),
        "Waiting for kai's disk",
        cancel,
      ),
      (_use(FileUseState.onlyHere), 'Only on this device', download),
      (_use(FileUseState.moved), 'changed or moved', download),
      (_use(FileUseState.diskAway), 'cannot be reached now', download),
      (_use(FileUseState.cannotSave, reason: 'No.'), 'No.', cancel),
      (
        _use(FileUseState.notThere, reason: '/mnt/disk/films'),
        'The folder \u2068films\u2069 is not there. Is its disk connected?',
        ('Try again', 'show_file'),
      ),
      (_use(FileUseState.notThere, reason: '/mnt/'), 'not there', cancel),
      (_use(FileUseState.notThere), 'Its folder is not there', cancel),
    ];
    for (final (use, said, (label, op)) in cases) {
      show([?use], rows: [row]);
      await tester.pumpAndSettle();
      final reason = '${use?.state}';
      // The whole name, so that its ending can be read.
      expect(find.text(_file.name), findsOneWidget, reason: reason);
      if (use?.state == FileUseState.here) {
        expectButtonName(
          tester,
          byId('message-file:$_chat:e1:0'),
          'Download ${_file.name}',
        );
      }
      if (said != null) {
        expect(find.textContaining(said), findsOneWidget, reason: reason);
      }
      core.sent.clear();
      await tester.tap(byHint(label));
      final (command, _) = core.sent.single;
      expect(command.op, op, reason: reason);
      expect(command.args['item'], 'e1');
      expect(command.args['part'], 0);
    }
    show([_use(FileUseState.noAccess)], rows: [row]);
    await tester.pumpAndSettle();
    expect(find.textContaining('no longer read this chat'), findsOneWidget);
    core.sent.clear();
    await tester.tap(byHint('Download'), warnIfMissed: false);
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
      expect(byHint('Show in folder'), findsOneWidget);
      final opened = step(
        store.state,
        ShowSavedFile(store.state.core.fileUses!.single),
      ).effects.whereType<OpenFile>().single.path;
      expect(opened, folder);
      expect(splitPath(path).$2, name);
      expect('${fileAddress(opened)}', address);
    }
  });

  testWidgets('a wide ending still shows the last whole characters', (
    tester,
  ) async {
    for (final (name, tail) in [
      ('x.aaaaaaaaaaaaaaa👩‍🚀👩‍🚀y', '👩‍🚀👩‍🚀y'),
      ('a long name.settingcontent-ms', '.settingcontent-ms'),
    ]) {
      await tester.pumpWidget(
        MaterialApp(
          home: Material(
            child: Center(child: SizedBox(width: 300, child: FileName(name))),
          ),
        ),
      );
      final text = tester.renderObject<RenderParagraph>(find.byType(RichText));
      expect(text.didExceedMaxLines, false, reason: name);
      final shown = tester.widget<Text>(find.byType(Text)).data!;
      expect(shown, endsWith('…$tail'));
      expect(find.bySemanticsLabel(name), findsOneWidget);
    }
  });

  testWidgets('a name stays on one line and keeps its ending', (tester) async {
    var whole = 0, cut = 0;
    await checkProperty((tc) async {
      String draw(int most) => [
        for (var n = tc.draw(integers(min: 1, max: most)); n > 0; n--)
          tc.draw(sampled(const ['a', 'M', ' ', '.', 'é', '猫', '👩‍🚀'])),
      ].join();
      final ending = tc.draw(
        sampled(const ['', '.mkv', '.exe', '.webm', '.settingcontent-ms']),
      );
      final name = 'x${draw(40)}y$ending';
      // Room for every explicit ending above. A dot drawn in the name
      // itself may be followed by much wider characters.
      final width = tc.draw(integers(min: 300, max: 600)).toDouble();
      await tester.pumpWidget(
        MaterialApp(
          home: Material(
            child: Center(
              child: SizedBox(width: width, child: FileName(name)),
            ),
          ),
        ),
      );
      final text = find.byType(RichText);
      final shown = tester.widget<Text>(find.byType(Text)).data!;
      expect(find.bySemanticsLabel(name), findsOneWidget);
      expect(
        tester.renderObject<RenderParagraph>(text).didExceedMaxLines,
        false,
      );
      if (shown == name) {
        whole++;
        return;
      }
      cut++;
      final [head, tail] = shown.split('…');
      expect(name, allOf(startsWith(head), endsWith(tail)));
      expect(tail, endsWith(ending));
      double measure(String value) {
        final painter = TextPainter(
          text: TextSpan(
            text: value,
            style: tester.widget<RichText>(text).text.style,
          ),
          textDirection: TextDirection.ltr,
        )..layout();
        final result = painter.width;
        painter.dispose();
        return result;
      }

      final suffix = name.substring(name.lastIndexOf('.') + 1);
      if (name.contains('.') && suffix.characters.length < 20) {
        if (measure('….$suffix') <= width) {
          expect(tail, endsWith('.$suffix'));
        } else {
          expect(tail, name.characters.takeLast(3).toString());
        }
      }
      // One more character would not fit.
      final next = name.characters.take(head.characters.length + 1);
      expect(measure('$next…$tail'), greaterThan(width));
    });
    expect((whole > 0, cut > 0), (true, true));
  });

  testWidgets('a file that cannot be saved goes to another folder', (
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
    show([_use(FileUseState.saving)], rows: [row]);
    await tester.pumpAndSettle();
    expect(byHint('Choose another folder'), findsNothing);
    final size = tester.view.physicalSize;
    tester.view.physicalSize = const Size(320, 480);
    show([_use(FileUseState.notThere, reason: '/mnt/films')], rows: [row]);
    await tester.pumpAndSettle();
    for (final label in ['Try again', 'Choose another folder', 'Cancel']) {
      final button = byHint(label);
      expect(button, findsOneWidget, reason: label);
      await tester.ensureVisible(button);
      await tester.pumpAndSettle();
      expect(button.hitTestable(), findsOneWidget, reason: label);
    }
    expect(byHint('/mnt/films'), findsOneWidget);
    tester.view.physicalSize = size;
    show([_use(FileUseState.cannotSave, reason: 'No.')], rows: [row]);
    await tester.pumpAndSettle();
    core.sent.clear();
    await tester.tap(byHint('Choose another folder'));
    await tester.pumpAndSettle();
    final path = find.bySemanticsIdentifier('save-elsewhere-path');
    final field = find.descendant(of: path, matching: find.byType(TextField));
    // Nothing is sent for a path that is not a full one.
    await tester.enterText(field, 'music');
    await tester.pumpAndSettle();
    await tester.tap(find.text('Save here'), warnIfMissed: false);
    expect(core.sent, isEmpty);
    await tester.enterText(field, '/mnt/big');
    await tester.pumpAndSettle();
    // A click on an alert takes the form away, but not what was typed.
    store.dispatch(OpenMessage(_chat, null));
    await tester.pumpAndSettle();
    expect(find.text('Save here'), findsNothing);
    await tester.tap(byHint('Choose another folder'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Save here'));
    await tester.pumpAndSettle();
    final (command, _) = core.sent.single;
    expect(command.op, 'save_file');
    expect(command.args, {
      'chat': _chat,
      'item': 'e1',
      'part': 0,
      'folder': '/mnt/big',
    });
    expect(find.text('Save here'), findsNothing);
  });

  testWidgets('the room for files is chosen in the settings', (tester) async {
    final room = _Room();
    core = room;
    final store = await pumpApp(tester, core: core);
    show(const []);
    await tester.pumpAndSettle();
    store.dispatch(const OpenSettings());
    await tester.pumpAndSettle();
    expect(find.text('10 GB'), findsOneWidget);
    expect(find.text('Files you sent: 3.2 GB (always kept)'), findsOneWidget);
    Future<void> choose(String label) async {
      await tester.ensureVisible(find.text('Room for files from others'));
      await tester.tap(find.byType(DropdownButton<(int?,)>));
      await tester.pumpAndSettle();
      await tester.tap(find.text(label).last);
      await tester.pumpAndSettle();
    }

    await choose('No limit');
    expect(room.limit, null);
    expect(find.text('No limit'), findsOneWidget);
    await choose('50 GB');
    expect(room.limit, 50000000000);
    // If it cannot be saved, what is shown is what holds.
    room.refuses = true;
    await choose('1 GB');
    expect(find.text('50 GB'), findsOneWidget);
    expect(
      find.text('This could not be saved: the disk is full'),
      findsOneWidget,
    );
    // The words go with the next choice that works.
    room.refuses = false;
    await choose('1 GB');
    expect(find.textContaining('could not be saved'), findsNothing);
    room.unreadable = true;
    await choose('5 GB');
    expect(find.textContaining('cannot be read now'), findsOneWidget);
    expect(find.textContaining('Bad state'), findsNothing);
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
    expect(find.text('Reading \u2068a.txt\u2069'), findsOneWidget);
    // The message can be sent, and waits for the file.
    expect(store.state.canSubmit(_chat), isTrue);
    show([_use(FileUseState.draft, item: '', part: 7)], seq: seq);
    await tester.pumpAndSettle();
    expect(find.text('Reading \u2068a.txt\u2069'), findsNothing);
    expect(find.text(_file.name), findsOneWidget);
    store.dispatch(DraftChanged(_chat, '', 0, 0));
    expect(store.state.canSubmit(_chat), isTrue);

    core.sent.clear();
    await tester.tap(byHint('Remove'));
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
    expect(submit.args['files'], {7: _file});
  });

  testWidgets('an edit keeps the files of its message and takes no others', (
    tester,
  ) async {
    final store = await open(tester);
    final (mine, other) = ('ab' * 32, 'cd' * 32);
    Row post(String id, List<NamedFile> files) => Row(
      chat: _chat,
      id: id,
      eventId: id,
      author: localMember,
      text: 'words',
      status: 'confirmed',
      files: files,
    );
    final waits = _use(FileUseState.draft, item: '', part: 7);
    show(
      [waits],
      rows: [
        post(mine, const [_file]),
        post(other, const []),
      ],
    );
    await tester.pumpAndSettle();
    // One below its message and one above the text box.
    expect(find.text(_file.name), findsNWidgets(2));
    store.dispatch(EditPost(_chat, mine));
    await tester.pumpAndSettle();
    expect(store.state.conv(_chat).editing?.msg, mine);
    expect(find.text(_file.name), findsOneWidget);

    core.sent.clear();
    for (final adds in [
      AttachFile(_chat, paths: const ['/tmp/a.txt']),
      AttachLoose(_chat, [
        (name: 'a.txt', bytes: Uint8List(1), problem: null),
      ], nowMs: 1),
    ]) {
      store.dispatch(adds);
      expect(core.sent, isEmpty);
      expect(store.state.conv(_chat).editing?.error, contains('edit first'));
    }
    // The desktop can also bring a file late, when an edit stands in the field.
    final late = AttachFile(
      _chat,
      paths: const ['/tmp/a.txt'],
      afterwards: true,
    );
    store.dispatch(DraftChanged(_chat, 'other words', 5, 5, edit: mine));
    expect(store.state.conv(_chat).editing?.error, isNull);
    store.dispatch(late);
    expect(core.sent, isEmpty);
    expect(store.state.conv(_chat).editing?.msg, mine);
    expect(store.state.conv(_chat).editing?.draft.text, 'other words');
    expect(store.state.conv(_chat).editing?.error, contains('edit first'));
    // The draft beneath still takes files.
    store
      ..dispatch(CancelEdit(_chat))
      ..dispatch(late);
    expect(core.sent.single.$1.op, 'add_file');
    store.dispatch(EditPost(_chat, mine));
    expect(store.state.canSubmit(_chat), isTrue);

    core.sent.clear();
    store.dispatch(DraftChanged(_chat, '', 0, 0, edit: mine));
    expect(store.state.canSubmit(_chat), isTrue);
    store.dispatch(Submit(_chat, nowMs: 1));
    expect(store.state.conv(_chat).editing?.error, isNull);
    final (edit, _) = core.sent.single;
    expect((edit.op, edit.args['text']), ('edit_post', ''));
  });

  testWidgets('a message of files alone takes a reply', (tester) async {
    final store = await open(tester);
    final id = 'ab' * 32;
    show(
      const [],
      rows: [
        Row(
          chat: _chat,
          id: id,
          eventId: id,
          author: 'mira',
          text: '',
          status: 'received',
          files: const [_file],
        ),
      ],
    );
    await tester.pumpAndSettle();
    expect(store.state.canReply(store.state.core.rows.single), isTrue);
    store.dispatch(Reply(_chat, id));
    await tester.pumpAndSettle();
    expect(find.textContaining('Replying to'), findsOneWidget);
    expect(find.textContaining(_file.name), findsNWidgets(2));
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
