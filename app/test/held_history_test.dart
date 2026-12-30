// Messages whose files are not ready (doc/design/files.md 7, "The way out of
// the field"): the real screens and the real adapter, and a node that says how
// far a file is read and when a disk answers.
import 'dart:async';

import 'package:flutter/material.dart' hide Row;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show booleans, integers, sampled, TestCase;
import 'package:lalia/core/drain.dart' show onSystemExit;
import 'package:lalia/core/frb/api.dart';
import 'package:lalia/core/frb/api/files.dart';
import 'package:lalia/core/frb/frb_generated.dart';
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/ui/message_file.dart' show MessageFile;
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/app.dart';
import 'support/hegel.dart';
import 'support/quiet_bridge.dart';

const _changed = 'It has changed or is gone. Choose it again.';
const _bad = 'It cannot be read.';
const _leftOut = 'This file was left out.';
const _lostRight = 'This chat no longer takes your messages.';
const _warning = 'May contain the place where it was taken';

/// What the node got of a message.
typedef _Post = ({String text, List<String> files, bool looked});

class _SlowDisks extends QuietBridge {
  /// The files that are read, by their names. The answer is false if place and
  /// camera data cannot be removed.
  final reads = <String, Completer<bool>>{};
  final place = <int, PlaceDataDto>{};
  final originals = <int>{};
  bool delayFrame = false;
  Completer<void>? saving;

  @override
  Future<void> crateApiDoSaveDrafts({
    required BigInt sessionId,
    required String chatIdHex,
    required List<DraftDto> drafts,
  }) async {
    if (saving case final gate?) await gate.future;
    await super.crateApiDoSaveDrafts(
      sessionId: sessionId,
      chatIdHex: chatIdHex,
      drafts: drafts,
    );
  }

  /// The looks without an answer, by the first file.
  final looks = <String, Completer<void>>{};

  /// What it gave out itself: nobody else can say that a file was looked at.
  final looked = Set<LookedFileDto>.identity();
  final posts = <String, List<_Post>>{};

  /// What the person does at the moment when a message has just gone.
  void Function(String id)? onPost;
  bool refuseNext = false;
  final edits = <(String, String, String)>[];

  @override
  Future<AnswerDto> crateApiDoEditPost({
    required BigInt sessionId,
    required String chatIdHex,
    required String opId,
    required String targetUiIdHex,
    required String text,
    required String outsideCode,
    String? baseFpHex,
  }) async {
    edits.add((chatIdHex, targetUiIdHex, text));
    return AnswerDto(stateRev: BigInt.zero, reason: '');
  }

  var _number = 0;

  @override
  Future<int> crateApiFilesDoNextDraftFile({required BigInt sessionId}) async =>
      ++_number;

  @override
  Future<DraftFileDto?> crateApiFilesDoAddDraftFile({
    required BigInt sessionId,
    required int number,
    required String chatIdHex,
    required String path,
    required bool original,
  }) async {
    final name = path.split('/').last;
    if (original) originals.add(number);
    return _read(chatIdHex, number, name);
  }

  @override
  Future<DraftFileDto> crateApiFilesDoAddDraftPicture({
    required BigInt sessionId,
    required int number,
    required String chatIdHex,
    required String name,
    required List<int> bytes,
  }) async => (await _read(chatIdHex, number, name))!;

  Future<DraftFileDto?> _read(String chatIdHex, int number, String name) async {
    progress(number, 0, 0);
    final read = reads[name] = Completer();
    try {
      if (!await read.future) return null;
      final row = _draft(chatIdHex, number, name, place[number]);
      if (!files.contains(row)) files.add(row);
      return DraftFileDto(
        number: number,
        file: row.file,
        mayHavePlace: row.placeData == PlaceDataDto.unknown,
      );
    } finally {
      reading.removeWhere((file) => file.number == number);
      if (!delayFrame) news();
    }
  }

  void progress(int number, int done, int size, {bool warns = false}) {
    reading
      ..removeWhere((file) => file.number == number)
      ..add(
        ReadingFileDto(
          number: number,
          done: BigInt.from(done),
          size: BigInt.from(size),
          mayHavePlace: warns,
        ),
      );
    news();
  }

  @override
  Future<void> crateApiFilesDoRemoveDraftFile({
    required BigInt sessionId,
    required int number,
  }) async {
    files.removeWhere((file) => file.key.part_ == number);
    reads.remove(nameOf(number))?.completeError(_leftOut);
    news();
  }

  final _names = <int, String>{};
  String nameOf(int number) => _names[number]!;

  @override
  Future<List<LookedFileDto>> crateApiFilesDoLookBeforeSend({
    required BigInt sessionId,
    required List<DraftFileDto> files,
  }) async {
    final name = files.first.file.name;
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
    required String outsideCode,
    String? replyToUiIdHex,
    required List<LookedFileDto> files,
  }) async {
    onPost?.call(clientMsgId);
    if (refuseNext) {
      refuseNext = false;
      return AnswerDto(
        stateRev: BigInt.zero,
        refusal: RefusalKindDto.noAccess,
        reason: _lostRight,
      );
    }
    (posts[chatIdHex] ??= []).add((
      text: text,
      files: [for (final one in files) one.file.file.name],
      looked: files.every(looked.contains),
    ));
    for (final LookedFileDto(:file) in files) {
      final row = this.files.singleWhere((row) => row.key.part_ == file.number);
      if (row.file != file.file ||
          row.key.chatIdHex != chatIdHex ||
          file.mayHavePlace != (row.placeData == PlaceDataDto.unknown)) {
        throw StateError('another file waits under this number');
      }
      this.files.remove(row);
    }
    news();
    return AnswerDto(stateRev: BigInt.zero, reason: '');
  }

  @override
  Future<AnswerDto> crateApiDoSendPoll({
    required BigInt sessionId,
    required String chatIdHex,
    required String clientMsgId,
    required String question,
    required String outsideCode,
    required List<String> choices,
    required bool several,
  }) async {
    (posts[chatIdHex] ??= []).add((text: question, files: [], looked: true));
    return AnswerDto(stateRev: BigInt.zero, reason: '');
  }
}

enum _Is { read, ready, asks }

/// A file as this test expects it. They are numbered in the order of the
/// clicks.
class _File {
  _File(this.name, this.number);
  final String name;
  final int number;
  var state = _Is.read;
  int? percent;
  bool warns = false;
  PlaceDataDto? place;

  String get line =>
      'Reading \u2068$name\u2069${percent == null ? '' : ', $percent %'}';
}

class _Message {
  _Message(this.text, this.files)
    : warned = {
        for (final file in files)
          if (file.warns || file.place == PlaceDataDto.unknown) file.number,
      };
  final String text;
  final List<_File> files;
  final Set<int> warned;

  _File? get reading =>
      files.where((file) => file.state == _Is.read).firstOrNull;
  String get line {
    final names = files.map((file) => file.name).join(', ');
    final waits = reading?.line ?? 'Waiting for the disk with $names';
    return text.isEmpty ? waits : '$waits: $text';
  }
}

class _Chat {
  _Chat(this.backend, this.ui);
  final String backend, ui;
  final posted = <_Post>[];

  /// In the order of the clicks.
  final held = <_Message>[];
  var field = '';
  final aside = <String>[];

  /// They go with the next message.
  final files = <_File>[];

  /// Why something was not sent or taken.
  final said = <String>[];

  Iterable<_File> get reading => files.where((file) => file.state == _Is.read);
  bool get asks => files.any((file) => file.state == _Is.asks);

  void goes(_Message message, {bool looked = true}) {
    for (final file in message.files) {
      if (file.place == PlaceDataDto.unknown) {
        expect(message.warned, contains(file.number), reason: file.name);
      }
    }
    held.remove(message);
    posted.add((
      text: message.text,
      files: [for (final file in message.files) file.name],
      looked: looked,
    ));
  }

  void send() {
    final message = _Message(field, [...files]);
    field = '';
    files.clear();
    said.clear();
    message.files.isEmpty ? goes(message) : held.add(message);
  }

  void back(_Message message) {
    held.remove(message);
    files
      ..addAll(message.files)
      ..sort((a, b) => a.number.compareTo(b.number));
    if (field.isEmpty) {
      field = message.text;
    } else if (message.text.isNotEmpty) {
      aside.add(message.text);
    }
  }

  void refuse(_File file, String why) =>
      said.add('\u2068${file.name}\u2069: $why');
}

// Draw the order of the answers independently of what happens to the
// next message. A single long list of openings often misses a race.
const _orders = [
  <String>[],
  [
    ...['one', 'type', 'save unknown', 'enter', 'accepted'],
    ...['one', 'type', 'save last', 'accepted'],
  ],
  [
    ...['one', 'row first', 'enter', 'unknown', 'enter', 'accepted'],
    ...['one', 'answer first', 'accepted'],
  ],
  ['one', 'type', 'before frame', 'unknown', 'enter', 'accepted'],
  [
    ...['one', 'type', 'ready before frame', 'enter', 'accepted'],
    ...['one', 'type', 'warn', 'ready before frame', 'accepted'],
  ],
  [
    ...['one', 'enter', 'ask', 'original', 'enter', 'kept', 'accepted'],
    ...['one', 'enter', 'removed', 'accepted'],
  ],
];

// The walk continues from here, often with a file or a disk still out.
const _openings = [
  <String>[],
  [
    ...['one', 'enter', 'one', 'warn', 'enter', 'unknown', 'accepted'],
    ...['enter', 'poll', 'go', 'one', 'enter'],
  ],
  [
    ...['pair', 'warn', 'enter', 'warn last', 'type'],
    ...['unknown', 'unknown', 'enter', 'accepted'],
  ],
  ['paste', 'reply', 'enter', 'unknown', 'restart'],
  ['pair', 'enter', 'type', 'second bad', 'enter', 'ask'],
  [
    ...['one', 'type', 'immediate back', 'enter', 'type', 'back'],
    ...['enter', 'last ready', 'back', 'late'],
  ],
  ['one', 'enter', 'last ready', 'type', 'changed', 'enter', 'refused'],
  ['one', 'warn', 'enter', 'unknown'],
  ['one', 'reply', 'enter', 'edit and take back'],
  ['one', 'enter', 'edit', 'one', 'private'],
  ['go', 'one', 'enter', 'last ready', 'archive'],
  ['go', 'one', 'enter', 'go', 'withdraw'],
];

void main() {
  // How often what was drawn, over all histories.
  final seen = <String, int>{};
  void saw(String what) => seen[what] = (seen[what] ?? 0) + 1;

  testWidgets('only the message waits whose files are not ready', (
    tester,
  ) async {
    await checkProperty((tc) => _history(tester, tc, saw), testCases: 150);
    debugPrint('Held histories: $seen');
    for (final what in const [
      'words go past a held one',
      'files go past a held one',
      'a poll goes past a held one',
      'an edit goes past a held one',
      '/msg leaves the files here',
      'read on the way',
      'answer before the file row',
      'second refused first',
      'before the draft is saved',
      'read before the draft is saved',
      'warned before reading ended',
      'warning too late',
      'only one copy warned at Send',
      'hidden draft before the answer',
      'Enter before the frame',
      'ready before the warning frame',
      'ready after the warning frame',
      'warning before dispatch only',
      'pasted carrier',
      'sent after restart with warning',
      'original kept',
      'place removed',
      'reply returned during edit',
      'archived before sending',
      'lost the right to send',
      'chat went away',
      'too late to take back',
      'both chats wait',
      'taken back, still read',
      'taken back, all read',
      'put aside',
      'answered late',
      'found changed',
      'cannot be read',
      'asks',
      'left out',
      'closed while reading',
      'closed while asking the disk',
      'system exit during a read',
      'core stopped during a read',
      'started again',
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
  final bridge = _SlowDisks()
    ..channels[garden * 32] = 'garden'
    ..rows.add(quietMessage(2, 'mine', mine: true));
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
    var at = 0, words = 0, chosen = 0;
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
      // Another frame must carry only the adds still in flight, even
      // when a finished file belongs to a message waiting for the disk.
      bridge.news();
      await tester.pumpAndSettle();
      final s = store!.state;
      expect(
        s.core.chosenFiles.values.map((file) => file.number),
        unorderedEquals(bridge.reading.map((file) => file.number)),
        reason: '$after: outstanding choices on the next frame',
      );
      expect(tester.takeException(), isNull, reason: after);
      // Nothing stands in front of the way out.
      expect(s.dialog, isNull, reason: after);
      expect(
        s.lastError,
        anyOf(isNull, _changed, _lostRight),
        reason: '$after: anything else is said above the field',
      );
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
          [for (final use in s.waitingFiles(chat.ui)) use.file.name]..sort(),
          [
            for (final file in chat.files)
              if (file.state == _Is.ready) file.name,
          ]..sort(),
          reason: after,
        );
        expect(
          [
            for (final file in s.notTaken)
              if (file.chat == chat.ui) file.text,
          ],
          chat.said,
          reason: after,
        );
      }
      expect(
        {...bridge.reads.keys},
        {
          for (final chat in chats)
            for (final file in [
              ...chat.files,
              for (final message in chat.held) ...message.files,
            ])
              if (file.state == _Is.read) file.name,
        },
        reason: '$after: the files that are read',
      );
      expect(
        {...bridge.looks.keys},
        {
          for (final chat in chats)
            for (final message in chat.held)
              if (message.reading == null) message.files.first.name,
        },
        reason: '$after: the disks that are asked',
      );
      expect(
        [
          for (final t in tester.widgetList<Text>(
            find.bySubtype<Text>(skipOffstage: false),
          ))
            if (t.data case final String line
                when line.startsWith('Waiting for the disk with ') ||
                    line.startsWith('Reading '))
              line,
        ],
        [
          for (final message in chats[at].held) message.line,
          for (final file in chats[at].reading) file.line,
        ],
        reason: after,
      );
      expect(
        find.text('Take back', skipOffstage: false),
        findsNWidgets(chats[at].held.length),
        reason: after,
      );
      // A held progress line can warn, too, but only the lines in the
      // field can count at the next click.
      final here = chats[at];
      expect(
        find.text(_warning, skipOffstage: false),
        findsNWidgets(
          here.reading.where((f) => f.warns).length +
              here.held.where((m) => m.reading?.warns == true).length,
        ),
        reason: after,
      );
      for (final file in here.reading) {
        final line = find.byKey(ValueKey(('reading', file.number)));
        expect(
          find.descendant(of: line, matching: find.text(file.line)),
          findsOneWidget,
          reason: after,
        );
        expect(
          find.descendant(of: line, matching: find.text(_warning)),
          file.warns ? findsOneWidget : findsNothing,
          reason: '$after: warning on ${file.name}',
        );
      }
      for (final file in here.files.where((f) => f.state == _Is.ready)) {
        final card = find.byWidgetPredicate(
          (w) =>
              w is MessageFile &&
              w.use?.item == '' &&
              w.use?.part == file.number,
          skipOffstage: false,
        );
        expect(card, findsOneWidget, reason: after);
        expect(
          find.descendant(of: card, matching: find.textContaining(_warning)),
          file.place == PlaceDataDto.unknown ? findsOneWidget : findsNothing,
          reason: after,
        );
      }
      expect(
        s.canSubmit(chats[at].ui),
        !chats[at].asks &&
            (chats[at].field.isNotEmpty || chats[at].files.isNotEmpty),
        reason: after,
      );
      if (chats.every((chat) => chat.held.isNotEmpty)) saw('both chats wait');
    }

    /// Whatever this chat waits for.
    List<(_Chat, _Message?, _File)> read() => [
      for (final chat in chats) ...[
        for (final file in chat.reading) (chat, null, file),
        for (final message in chat.held)
          for (final file in message.files)
            if (file.state == _Is.read) (chat, message, file),
      ],
    ];
    List<(_Chat, _Message)> asked() => [
      for (final chat in chats)
        for (final message in chat.held)
          if (message.reading == null) (chat, message),
    ];

    final start = [
      ...tc.draw(sampled(_orders)),
      ...tc.draw(sampled(_openings)),
    ];
    saw('histories');
    final restart = start.lastOrNull == 'restart';
    final steps = restart
        ? start.length - 1
        : start.length + tc.draw(integers(min: 3, max: 16));
    for (var step = 0; step < steps; step++) {
      final chat = chats[at];
      final String did;
      final action = step < start.length
          ? start[step]
          : tc.draw(
              sampled(const [
                ...['send', 'send', 'send', 'choose', 'choose', 'choose'],
                ...['read', 'read', 'read', 'disk', 'disk'],
                ...['type', 'back', 'leave out', 'decide'],
                ...['poll', 'progress', 'late', 'go'],
              ]),
            );
      switch (action) {
        case 'ready before frame':
          // The last frame still says Reading. The add answer has arrived,
          // so the command will name the ready file, not a pending read.
          final file = chat.files.single;
          bridge.place[file.number] = PlaceDataDto.unknown;
          bridge.reads.remove(file.name)!.complete(true);
          await tester.idle();
          expect(store.state.waitingFiles(chat.ui).single.part, file.number);
          expect(find.text(file.line), findsOneWidget);
          expect(
            find.text(_warning),
            file.warns ? findsOneWidget : findsNothing,
          );
          await tester.sendKeyEvent(LogicalKeyboardKey.enter);
          chat.send();
          file.state = _Is.ready;
          file.place = PlaceDataDto.unknown;
          if (!file.warns) chat.back(chat.held.single);
          did = file.warns
              ? 'ready after the warning frame'
              : 'ready before the warning frame';
          saw(did);
        case 'before frame':
          final file = chat.files.single;
          bridge.progress(file.number, 0, 0, warns: true);
          await tester.idle();
          expect(
            store.state.core.chosenFiles.values.single.mayHavePlace,
            isTrue,
          );
          expect(find.text(_warning), findsNothing);
          await tester.sendKeyEvent(LogicalKeyboardKey.enter);
          chat.send();
          file.warns = true;
          did = 'Enter before the frame';
          saw(did);
        case 'paste':
          final file = _File('${++chosen}.mp4', chosen);
          bridge._names[file.number] = file.name;
          store.dispatch(
            AttachLoose(chat.ui, [
              (name: file.name, bytes: Uint8List(20), problem: null),
            ], nowMs: 1),
          );
          chat.files.add(file);
          did = 'pasted carrier';
          saw(did);
        case 'row first':
          final file = chat.files.single;
          bridge.place[file.number] = PlaceDataDto.unknown;
          bridge.files.add(
            _draft(chat.backend, file.number, file.name, PlaceDataDto.unknown),
          );
          bridge.news();
          did = 'hidden draft before the answer';
          saw(did);
        case 'pair':
        case 'one':
        case 'choose':
          final count = switch (action) {
            'one' => 1,
            'pair' => 2,
            _ => tc.draw(integers(min: 1, max: 2)),
          };
          final prefix = action == 'pair' ? 'copy' : '';
          final files = [
            for (var n = count; n > 0; n--)
              _File('$prefix${++chosen}.bin', chosen),
          ];
          for (final file in files) {
            bridge._names[file.number] = file.name;
          }
          store.dispatch(
            AttachFile(
              chat.ui,
              paths: [for (final file in files) '/there/${file.name}'],
            ),
          );
          chat.files.addAll(files);
          chat.said.clear();
          did = 'chose ${files.map((file) => file.name)}';
        case 'save unknown':
        case 'save last':
          final gate = bridge.saving = Completer<void>();
          store.dispatch(Submit(chat.ui));
          final file = chat.files.single;
          chat.send();
          if (action == 'save unknown') {
            bridge.place[file.number] = file.place = PlaceDataDto.unknown;
          }
          bridge.reads.remove(file.name)!.complete(true);
          file.state = _Is.ready;
          await tester.pumpAndSettle();
          bridge.news();
          await tester.pumpAndSettle();
          expect(store.state.core.chosenFiles, isEmpty);
          expect(store.state.waitingFiles(chat.ui), isEmpty);
          expect(store.state.held(chat.ui).single.files, [file.name]);
          expect(bridge.looks, isEmpty);
          bridge.saving = null;
          gate.complete();
          if (action == 'save unknown') chat.back(chat.held.single);
          did = action == 'save unknown'
              ? 'warning before dispatch only'
              : 'read before the draft is saved';
          saw(did);
        case 'immediate back':
          store.dispatch(Submit(chat.ui));
          final id = store.state.pending.values.single.id;
          store.dispatch(TakeBack(id));
          saw('before the draft is saved');
          did = 'took back before saving';
        case 'withdraw':
          final gone = chats.last;
          bridge.channels.remove(gone.backend);
          bridge.news();
          await tester.pumpAndSettle();
          expect(store.state.pending, isEmpty);
          final message = gone.held.single;
          gone.back(message);
          bridge.channels[gone.backend] = 'garden';
          bridge.news();
          saw('chat went away');
          did = 'chat went away and returned';
        case 'archive':
        case 'refused':
          final message = chat.held.single;
          if (action == 'archive') {
            bridge.archived.add(chat.backend);
            bridge.news();
            await tester.pumpAndSettle();
            expect(store.state.archived(chat.ui), isTrue);
          }
          bridge.refuseNext = true;
          bridge.looks.remove(message.files.single.name)!.complete();
          await tester.pumpAndSettle();
          expect(bridge.refuseNext, isFalse);
          expect(store.state.lastError, _lostRight);
          chat.back(message);
          if (action == 'archive') {
            saw('archived before sending');
            bridge.archived.clear();
            bridge.news();
          } else {
            saw('lost the right to send');
          }
          did = 'the core refused the held message';
        case 'reply':
          final row = store.state.core.rows.firstWhere((r) => !r.outgoing);
          store.dispatch(Reply(chat.ui, row.eventId!));
          expect(store.state.conv(chat.ui).quote, row.eventId);
          did = 'chose a reply';
        case 'private':
          final to = chats.last;
          bridge.direct.add(to.backend);
          bridge.news();
          await tester.pumpAndSettle();
          final text = 'private ${++words}';
          await tester.enterText(composer(chat.ui), '/msg garden $text');
          await tester.pump();
          await tester.sendKeyEvent(LogicalKeyboardKey.enter);
          await tester.pumpAndSettle();
          expect(store.state.activeChat, to.ui);
          to.posted.add((text: text, files: [], looked: true));
          expect(
            store.state.readingFiles(chat.ui).map((entry) => entry.value.path),
            ['/there/${chat.files.single.name}'],
          );
          expect(store.state.held(chat.ui), hasLength(1));
          store.dispatch(SelectChat(chat.ui));
          bridge.direct.clear();
          bridge.news();
          did = '/msg leaves the files here';
          saw(did);
        case 'edit':
          final mine = store.state.core.rows.firstWhere((r) => r.outgoing);
          store.dispatch(EditPost(chat.ui, mine.eventId!));
          await tester.pumpAndSettle();
          final text = 'changed ${++words}';
          await tester.enterText(composer(chat.ui), text);
          await tester.pump();
          await tester.sendKeyEvent(LogicalKeyboardKey.enter);
          await tester.pumpAndSettle();
          expect(bridge.edits, [(chat.backend, mine.eventId, text)]);
          expect(store.state.held(chat.ui), hasLength(1));
          did = 'an edit goes past a held one';
          saw(did);
        case 'edit and take back':
          final mine = store.state.core.rows.firstWhere((r) => r.outgoing);
          final other = store.state.core.rows.firstWhere((r) => !r.outgoing);
          store.dispatch(EditPost(chat.ui, mine.eventId!));
          await tester.pumpAndSettle();
          await tester.tap(find.text('Take back'));
          await tester.pumpAndSettle();
          final conv = store.state.conv(chat.ui);
          expect(conv.editing?.msg, mine.eventId);
          expect(conv.otherDrafts.map((draft) => draft.quote), [other.eventId]);
          final message = chat.held.removeLast();
          chat.aside.add(message.text);
          chat.files.addAll(message.files);
          store.dispatch(CancelEdit(chat.ui));
          saw('reply returned during edit');
          did = 'ended edit after taking back a reply';
        case 'type':
          chat.field = 'words ${++words}';
          await tester.enterText(composer(chat.ui), chat.field);
          did = 'typed ${chat.field}';
        case 'enter':
        case 'send' when !chat.asks:
          if (chat.field.isEmpty &&
              (action == 'enter' ||
                  chat.files.isEmpty ||
                  tc.draw(booleans()))) {
            chat.field = 'words ${++words}';
            await tester.enterText(composer(chat.ui), chat.field);
            await tester.pump();
          }
          if (chat.held.isNotEmpty && chat.files.isEmpty) {
            saw('words go past a held one');
          }
          did = 'sent ${chat.field} with ${chat.files.length}';
          if (action == 'enter') {
            final before = store.state.readingFiles(chat.ui);
            await tester.sendKeyEvent(LogicalKeyboardKey.enter);
            if (before.isNotEmpty) store.dispatch(LeaveOut(before.first.key));
          } else {
            store.dispatch(Submit(chat.ui));
          }
          chat.send();
        case 'poll':
          final question = 'poll ${++words}';
          store
            ..dispatch(OpenPoll(chat.ui))
            ..dispatch(QuestionChanged(question))
            ..dispatch(const ChoiceChanged(0, 'yes'))
            ..dispatch(const ChoiceChanged(1, 'no'))
            ..dispatch(const SavePoll());
          if (chat.held.isNotEmpty) saw('a poll goes past a held one');
          chat.goes(_Message(question, const []));
          did = 'asked $question';
        case 'warn':
        case 'warn last':
        case 'progress' when read().isNotEmpty:
          final (_, _, file) = switch (action) {
            'warn' => read().firstWhere((r) => r.$2 == null),
            'warn last' => read().last,
            _ => tc.draw(sampled(read())),
          };
          file.warns |= action != 'progress' || tc.draw(booleans());
          if (action == 'warn') {
            bridge.progress(file.number, 0, 0, warns: true);
          } else {
            file.percent = tc.draw(integers(min: file.percent ?? 0, max: 99));
            bridge.progress(
              file.number,
              file.percent! * 10 + 3,
              1000,
              warns: file.warns,
            );
          }
          did = file.percent == null
              ? 'the first bytes of ${file.name} warn'
              : '${file.name} is at ${file.percent} %';
        case 'answer first':
          final file = chat.files.single;
          bridge.delayFrame = true;
          bridge.reads.remove(file.name)!.complete(true);
          await tester.pumpAndSettle();
          expect(store.state.readingFiles(chat.ui), hasLength(1));
          store.dispatch(Submit(chat.ui));
          await tester.pumpAndSettle();
          expect(store.state.held(chat.ui).single.files, [file.name]);
          chat.send();
          file.state = _Is.ready;
          bridge.delayFrame = false;
          bridge.news();
          did = 'answer before the file row';
          saw(did);
        case 'original':
          final old = chat.files.removeLast();
          final file = _File(old.name, ++chosen);
          bridge._names[file.number] = file.name;
          chat.files.add(file);
          await tester.tap(find.text('Send the original'));
          did = 'chose the original';
        case 'unknown':
        case 'kept':
        case 'removed':
        case 'last ready':
        case 'second bad':
        case 'ask':
        case 'read' when read().isNotEmpty:
          final (of, message, file) = action == 'read'
              ? tc.draw(sampled(read()))
              : read().last;
          final answer = bridge.reads.remove(file.name)!;
          final result = switch (action) {
            'unknown' || 'kept' || 'removed' => action,
            'last ready' => 'ready',
            'second bad' => 'bad',
            'ask' => 'asks',
            _ => tc.draw(
              sampled(const ['ready', 'ready', 'unknown', 'bad', 'asks']),
            ),
          };
          switch (result) {
            case 'unknown':
            case 'removed':
            case 'kept':
            case 'ready':
              if (result != 'ready') {
                final place = PlaceDataDto.values.byName(result);
                bridge.place[file.number] = file.place = place;
              }
              if (result == 'kept') {
                expect(bridge.originals, contains(file.number));
                saw('original kept');
              }
              if (result == 'removed') saw('place removed');
              file.state = _Is.ready;
              answer.complete(true);
              if (message != null) saw('read on the way');
              if (message != null && result == 'unknown') {
                if (message.warned.contains(file.number)) {
                  saw('warned before reading ended');
                } else {
                  saw('warning too late');
                  if (message.files.length == 2 &&
                      message.warned.length == 1 &&
                      message.files.every((f) => f.name.startsWith('copy'))) {
                    saw('only one copy warned at Send');
                  }
                  of.back(message);
                }
              }
            case 'bad':
              answer.completeError(_bad);
              of.refuse(file, _bad);
              if (message == null) {
                of.files.remove(file);
              } else {
                saw('cannot be read');
                if (message.reading != file) saw('second refused first');
                message.files.remove(file);
                of.back(message);
              }
            default:
              file.state = _Is.asks;
              answer.complete(false);
              if (message != null) {
                saw('asks');
                of.back(message);
              }
          }
          did = '${file.name} is read: $result';
        case 'decide' when chat.asks:
          final file = chat.files.lastWhere((file) => file.state == _Is.asks);
          final button = find.text('Leave out').last;
          await tester.ensureVisible(button);
          await tester.pumpAndSettle();
          await tester.tap(button);
          chat.files.remove(file);
          did = 'goes without ${file.name}';
        case 'leave out' when chat.reading.isNotEmpty:
          final file = tc.draw(sampled([...chat.reading]));
          final button = byHint('Leave out ${file.name}');
          await tester.ensureVisible(button);
          await tester.pumpAndSettle();
          await tester.tap(button);
          chat.files.remove(file);
          saw('left out');
          did = 'left out ${file.name}';
        case 'back' when chat.held.isNotEmpty:
          // Sometimes the next message is already being typed.
          if (chat.field.isEmpty && tc.draw(booleans())) {
            chat.field = 'new words ${++words}';
            await tester.enterText(composer(chat.ui), chat.field);
            await check('step $step: typed ${chat.field} before taking back');
          }
          final n = tc.draw(integers(min: 0, max: chat.held.length - 1));
          final message = chat.held[n];
          if (chat.field.isNotEmpty && message.text.isNotEmpty) {
            saw('put aside');
          }
          if (message.reading == null) {
            saw('taken back, all read');
            late.add(bridge.looks.remove(message.files.first.name)!);
          } else {
            saw('taken back, still read');
          }
          final button = find.text('Take back').at(n);
          await tester.ensureVisible(button);
          await tester.pumpAndSettle();
          await tester.tap(button);
          chat.back(message);
          did = 'took back ${message.text}';
        case 'accepted':
        case 'changed':
        case 'disk' when asked().isNotEmpty:
          final (of, message) = tc.draw(sampled(asked()));
          final look = bridge.looks.remove(message.files.first.name)!;
          if (action == 'accepted' ||
              action == 'disk' && tc.draw(integers(min: 0, max: 3)) > 0) {
            look.complete();
            if (of.held.first != message) saw('files go past a held one');
            of.goes(message);
            did = 'the disk of ${message.text} answered';
          } else {
            saw('found changed');
            // The core says which.
            look.completeError(_changed);
            of.back(message);
            await tester.pumpAndSettle();
            expect(store.state.lastError, _changed);
            did = '${message.text} has changed';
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

    final ending = tc.draw(sampled(const ['close', 'close', 'system', 'stop']));
    if (ending == 'stop' && read().any((r) => r.$2 != null)) {
      await store.flushDrafts();
      bridge
        ..ended = true
        ..fault.completeError(SessionEndDto.mustRestart);
      await tester.pumpAndSettle();
      expect(store.state.coreStopped, isNotNull);
      expect(store.state.pending, isEmpty);
      for (final chat in chats) {
        final conv = store.state.conv(chat.ui);
        final words = [
          if (chat.field.isNotEmpty) chat.field,
          ...chat.aside,
          for (final held in chat.held)
            if (held.text.isNotEmpty) held.text,
        ]..sort();
        expect(
          [
            if (conv.draft.isNotEmpty) conv.draft,
            for (final draft in conv.otherDrafts)
              if (draft.text.isNotEmpty) draft.text,
          ]..sort(),
          words,
        );
        expect(
          [
            for (final d in bridge.drafts)
              if (d.chatIdHex == chat.backend && d.actionId != 'unsent-aside')
                d.text,
          ]..sort(),
          words,
        );
      }
      saw('core stopped during a read');
      return;
    }

    // What only waits for its disk goes. A file that is still being read holds
    // its message back, and the window stays.
    var stays = false;
    for (final chat in chats) {
      for (final message in [...chat.held]) {
        if (message.reading == null) {
          saw('closed while asking the disk');
          chat.goes(message, looked: false);
          continue;
        }
        saw('closed while reading');
        stays = true;
        for (final file in message.files) {
          if (file.state != _Is.read) continue;
          chat.refuse(
            file,
            'This file was still being read. The message has not been sent.',
          );
        }
        chat.back(message);
      }
    }
    if (ending == 'system') {
      var flushed = false;
      final closes = await onSystemExit(
        () => core.settled(() async {
          flushed = await store!.flushDrafts();
        }),
      );
      expect(closes && flushed, isTrue);
      if (stays) saw('system exit during a read');
    } else {
      expect(await core.settled(), !stays);
    }
    // Nobody waits for them now.
    bridge.looks.clear();
    await check('closing');
    expect(await core.settled(), isTrue, reason: 'the second click closes');
    await check('closed');

    // The next start: what was being read has to be chosen again.
    await tester.pumpWidget(const SizedBox());
    store.dispose();
    store = null;
    await tester.pumpAndSettle();
    if (!restart && !tc.draw(booleans())) return;
    saw('started again');
    final next = _SlowDisks()
      ..channels.addAll(bridge.channels)
      ..files.addAll(bridge.files)
      ..posts.addAll(bridge.posts)
      ..drafts = bridge.drafts;
    RustLib.dispose();
    RustLib.initMock(api: next);
    final again = await FrbCore.openLocal(dataDir: 'unused');
    store = await pumpApp(tester, core: again, disposeAtEnd: false);
    await tester.pumpAndSettle();
    for (final chat in chats) {
      final conv = store.state.convs[chat.ui];
      expect(
        [
          if (conv != null) ...[
            if (conv.box.text.isNotEmpty) conv.box.text,
            for (final d in conv.otherDrafts) d.text,
          ],
        ]..sort(),
        [if (chat.field.isNotEmpty) chat.field, ...chat.aside]..sort(),
      );
      expect(
        [
          for (final file in store.state.notTaken)
            if (file.chat == chat.ui) file.text,
        ],
        [
          for (final file in chat.reading)
            '\u2068${file.name}\u2069: This file was still being read. '
                'Choose it again.',
        ],
      );
      expect(
        {for (final use in store.state.waitingFiles(chat.ui)) use.file.name},
        {
          for (final file in chat.files)
            if (file.state == _Is.ready) file.name,
        },
      );
    }
    if (restart) {
      final chat = chats.first;
      expect(find.textContaining(_warning), findsOneWidget);
      expect(store.state.conv(chat.ui).quote, isNotNull);
      await tester.showKeyboard(composer(chat.ui));
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      next.looks.remove(chat.files.single.name)!.complete();
      await tester.pumpAndSettle();
      final posts = next.posts[chat.backend]!;
      expect(posts, hasLength(chat.posted.length + 1));
      expect(posts.last.files, [chat.files.single.name]);
      saw('sent after restart with warning');
    }
  } finally {
    store?.dispose();
    await tester.pumpWidget(const SizedBox());
    await tester.pumpAndSettle();
    RustLib.dispose();
  }
}

/// The two copies have the same bytes, however many files went before them.
FileDto _draft(String chat, int number, String name, PlaceDataDto? place) =>
    FileDto(
      key: FileKeyDto(
        chatIdHex: chat,
        feature: FeatureDto.chat,
        item: '',
        part_: number,
      ),
      file: FileRefDto(
        hashHex: '${name.startsWith('copy') ? 0 : number % 3 ~/ 2}'.padLeft(
          64,
          '0',
        ),
        size: BigInt.from(5),
        name: name,
      ),
      state: FileStateDto.draft,
      placeData: place,
      done: BigInt.zero,
      originalKnown: false,
    );
