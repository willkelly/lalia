// Messages with files whose disk is slow or dead (doc/design/files.md 7):
// the real screens and the real adapter, and a node that says when a disk
// answers.
import 'dart:async';

import 'package:flutter/material.dart' hide Row;
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show booleans, integers, sampled, TestCase;
import 'package:lalia/core/frb/api.dart';
import 'package:lalia/core/frb/api/files.dart';
import 'package:lalia/core/frb/frb_generated.dart';
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/app.dart';
import 'support/hegel.dart';
import 'support/quiet_bridge.dart';

const _changed = 'has changed or is gone. Choose it again.';

/// What the node got of a message.
typedef _Post = ({String text, List<String> files, bool looked});

class _SlowDisks extends QuietBridge {
  /// The looks without an answer, by the first file.
  final looks = <String, Completer<void>>{};

  /// What it gave out itself: nobody else can say that a file was looked at.
  final looked = Set<LookedFileDto>.identity();
  final posts = <String, List<_Post>>{};

  /// What the person does at the moment when a message has just gone.
  void Function(String id)? onPost;

  @override
  Future<List<LookedFileDto>> crateApiFilesDoLookBeforeSend({
    required BigInt sessionId,
    required List<FileRefDto> files,
  }) async {
    final name = files.first.name;
    await (looks[name] = Completer<void>()).future;
    final all = [for (final file in files) LookedFileDto(file: file)];
    looked.addAll(all);
    return all;
  }

  @override
  Future<AnswerDto> crateApiDoSendPost({
    required BigInt sessionId,
    required String chatIdHex,
    required String clientMsgId,
    required String text,
    String? replyToUiIdHex,
    required List<LookedFileDto> files,
  }) async {
    onPost?.call(clientMsgId);
    final names = [for (final one in files) one.file.name];
    (posts[chatIdHex] ??= []).add((
      text: text,
      files: names,
      looked: files.every(looked.contains),
    ));
    this.files.removeWhere((file) => names.contains(file.file.name));
    news();
    return AnswerDto(stateRev: BigInt.zero, reason: '');
  }

  @override
  Future<AnswerDto> crateApiDoSendPoll({
    required BigInt sessionId,
    required String chatIdHex,
    required String clientMsgId,
    required String question,
    required List<String> choices,
    required bool several,
  }) async {
    (posts[chatIdHex] ??= []).add((text: question, files: [], looked: true));
    return AnswerDto(stateRev: BigInt.zero, reason: '');
  }
}

/// A message as this test expects it.
class _Message {
  _Message(this.text, this.files, {this.isPoll = false});
  final String text;
  final bool isPoll;
  final List<String> files;
}

class _Chat {
  _Chat(this.backend, this.ui);
  final String backend, ui;
  final posted = <_Post>[];

  /// In the order of the clicks. The disk of the first is being asked.
  final queue = <_Message>[];
  var field = '';
  final aside = <String>[];

  /// They go with the next message.
  final files = <String>[];

  /// All goes until a disk has to answer. [checked]: that of the first did.
  void go({bool checked = false, bool closing = false}) {
    while (queue.isNotEmpty) {
      final first = queue.first;
      final looked = checked || first.files.isEmpty;
      if (!looked && !closing) return;
      posted.add((text: first.text, files: first.files, looked: looked));
      checked = false;
      queue.removeAt(0);
    }
  }

  void back(_Message message) {
    queue.remove(message);
    // Files wait in the order in which they were chosen.
    files
      ..addAll(message.files)
      ..sort((a, b) => _chosen(a).compareTo(_chosen(b)));
    if (field.isEmpty) {
      field = message.text;
    } else {
      aside.add(message.text);
    }
  }

  Iterable<_Message> get held =>
      queue.skipWhile((message) => message.files.isEmpty);
}

void main() {
  // How often what was drawn, over all histories.
  final seen = <String, int>{};
  void saw(String what) => seen[what] = (seen[what] ?? 0) + 1;

  testWidgets('messages of one chat keep their order behind a slow disk', (
    tester,
  ) async {
    await checkProperty((tc) => _history(tester, tc, saw), testCases: 100);
    printOnFailure('$seen');
    for (final what in const [
      'waits behind another',
      'a poll waits',
      'too late to take back',
      'both chats wait',
      'taken back, first',
      'taken back, behind',
      'put aside',
      'answered late',
      'found changed',
      'closed with a queue',
    ]) {
      expect(seen[what] ?? 0, greaterThan(0), reason: '$what, of $seen');
    }
  });
}

Future<void> _history(
  WidgetTester tester,
  TestCase tc,
  void Function(String) saw,
) async {
  const garden = '05';
  final bridge = _SlowDisks()..channels[garden * 32] = 'garden';
  RustLib.initMock(api: bridge);
  Store? store;
  try {
    final core = await FrbCore.openLocal(dataDir: 'unused');
    store = await pumpApp(tester, core: core, disposeAtEnd: false);
    await tester.pumpAndSettle();
    final names = {for (final c in store.state.core.chats) c.name: c.id};
    final chats = [
      _Chat(quietChat, store.state.activeChat!),
      _Chat(
        garden * 32,
        names.entries.firstWhere((c) => c.key.contains('garden')).value,
      ),
    ];
    // Disks whose answer nobody waits for any more.
    final late = <Completer<void>>[];
    var at = 0, number = 0;
    if (tc.draw(booleans())) {
      bridge.onPost = (id) {
        if (store!.state.pending.values.any((sent) => sent.id == id)) {
          saw('too late to take back');
        }
        store.dispatch(TakeBack(id));
      };
    }

    Future<void> check(String after) async {
      await tester.pumpAndSettle();
      final s = store!.state;
      expect(tester.takeException(), isNull, reason: after);
      // Nothing stands in front of the way out.
      expect(s.dialog, isNull, reason: after);
      expect(s.lastError, isNot('Taken back.'), reason: after);
      for (final chat in chats) {
        expect(
          [...?bridge.posts[chat.backend]].map((p) => '$p').toList(),
          chat.posted.map((p) => '$p').toList(),
          reason: after,
        );
        final conv = s.convs[chat.ui]!;
        expect(conv.box.text, chat.field, reason: after);
        expect(
          [for (final d in conv.otherDrafts) d.text]..sort(),
          [...chat.aside]..sort(),
          reason: after,
        );
        expect(
          {for (final use in s.waitingFiles(chat.ui)) use.file.name},
          {...chat.files},
          reason: after,
        );
      }
      expect(
        {...bridge.looks.keys},
        {
          for (final chat in chats)
            if (chat.queue.isNotEmpty) chat.queue.first.files.first,
        },
        reason: '$after: the disks that are asked',
      );
      expect(
        [
          for (final t in tester.widgetList<Text>(
            find.byType(Text, skipOffstage: false),
          ))
            if ((t.data ?? '').startsWith('Waiting for the disk with ') ||
                (t.data ?? '').startsWith('Waits for the message before it'))
              t.data!,
        ],
        [
          for (final m in chats[at].held)
            m.files.isEmpty
                ? 'Waits for the message before it: ${m.text}'
                : 'Waiting for the disk with ${m.files.join(', ')}: ${m.text}',
        ],
        reason: after,
      );
      if (chats.every((chat) => chat.queue.isNotEmpty)) saw('both chats wait');
    }

    final steps = tc.draw(integers(min: 3, max: 14));
    for (var step = 0; step < steps; step++) {
      final chat = chats[at];
      final asked = [
        for (final chat in chats)
          if (chat.queue.isNotEmpty) chat,
      ];
      final String did;
      switch (tc.draw(
        sampled(const [
          'send',
          'send',
          'send',
          'poll',
          'back',
          'disk',
          'late',
          'go',
        ]),
      )) {
        case 'send':
          final id = ++number;
          final files = tc.draw(integers(min: 0, max: 2));
          for (var n = 0; n < files; n++) {
            final name = '$id-$n.bin';
            chat.files.add(name);
            bridge.files.add(_draft(chat.backend, _chosen(name), name));
          }
          bridge.news();
          await tester.pumpAndSettle();
          await tester.enterText(composer(chat.ui), 'words $id');
          chat.field = 'words $id';
          await tester.pump();
          // Sometimes only typed, so that a text that comes back finds it.
          if (tc.draw(integers(min: 0, max: 3)) > 0) {
            store.dispatch(Submit(chat.ui));
            if (chat.queue.isNotEmpty) saw('waits behind another');
            chat.queue.add(_Message(chat.field, [...chat.files]));
            chat.field = '';
            chat.files.clear();
            chat.go();
          }
          did = 'sent $id';
        case 'poll' when !chat.queue.any((message) => message.isPoll):
          final question = 'poll ${++number}';
          store
            ..dispatch(OpenPoll(chat.ui))
            ..dispatch(QuestionChanged(question))
            ..dispatch(const ChoiceChanged(0, 'yes'))
            ..dispatch(const ChoiceChanged(1, 'no'))
            ..dispatch(const SavePoll());
          if (chat.queue.isNotEmpty) saw('a poll waits');
          chat.queue.add(_Message(question, const [], isPoll: true));
          chat.go();
          did = 'asked $question';
        case 'back' when chat.held.isNotEmpty:
          // Sometimes the next message is already being typed.
          if (chat.field.isEmpty && tc.draw(booleans())) {
            chat.field = 'new words ${++number}';
            await tester.enterText(composer(chat.ui), chat.field);
            await check('step $step: typed ${chat.field} before taking back');
          }
          final held = [
            for (final message in chat.held)
              if (!message.isPoll) message,
          ];
          final n = tc.draw(integers(min: 0, max: held.length - 1));
          final message = held[n];
          saw('taken back, ${n == 0 ? 'first' : 'behind'}');
          if (chat.field.isNotEmpty) saw('put aside');
          if (n == 0) late.add(bridge.looks.remove(message.files.first)!);
          final button = find.text('Take back').at(n);
          await tester.ensureVisible(button);
          await tester.pumpAndSettle();
          await tester.tap(button);
          chat.back(message);
          chat.go();
          did = 'took back ${message.text}';
        case 'disk' when asked.isNotEmpty:
          final of = asked[tc.draw(integers(min: 0, max: asked.length - 1))];
          final first = of.queue.first;
          final look = bridge.looks.remove(first.files.first)!;
          if (tc.draw(booleans())) {
            look.complete();
            of.go(checked: true);
            did = 'the disk of ${first.text} answered';
          } else {
            saw('found changed');
            look.completeError('${first.files.first} $_changed');
            of
              ..back(first)
              ..go();
            did = '${first.text} has changed';
          }
        case 'late' when late.isNotEmpty:
          // It belongs to nothing any more.
          saw('answered late');
          final look = late.removeAt(0);
          tc.draw(booleans()) ? look.complete() : look.completeError(_changed);
          did = 'a late answer';
        case 'go':
          at = 1 - at;
          store.dispatch(SelectChat(chats[at].ui));
          did = 'went to the other chat';
        default:
          continue;
      }
      await check('step $step: $did');
    }

    if (chats.any((chat) => chat.queue.length > 1)) saw('closed with a queue');
    expect(await core.settled(), isTrue);
    for (final chat in chats) {
      chat.go(closing: true);
    }
    // Nobody waits for them now.
    bridge.looks.clear();
    await check('closed');
  } finally {
    store?.dispose();
    await tester.pumpWidget(const SizedBox());
    await tester.pumpAndSettle();
    RustLib.dispose();
  }
}

/// The number of a file, from its name.
int _chosen(String name) {
  final [id, n] = name.split('.').first.split('-').map(int.parse).toList();
  return id * 10 + n;
}

FileDto _draft(String chat, int number, String name) => FileDto(
  key: FileKeyDto(
    chatIdHex: chat,
    feature: FeatureDto.chat,
    item: '',
    part_: number,
  ),
  file: FileRefDto(
    hashHex: number.toRadixString(16).padLeft(64, '0'),
    size: BigInt.from(5),
    name: name,
  ),
  state: FileStateDto.draft,
  done: BigInt.zero,
  originalKnown: false,
);
