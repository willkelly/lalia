import 'dart:io';

import 'package:flutter/foundation.dart' show listEquals;
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show TestCase, integers;
import 'package:lalia/core/frb/api.dart';
import 'package:lalia/core/frb/api/files.dart';
import 'package:lalia/core/frb/api/folders.dart';
import 'package:lalia/core/frb_core.dart';

import 'support/hegel.dart';
import 'support/timeline_fixture.dart';

// Append-only per chat, one writer per chat, increasing timestamps. Thus a
// fresh query after the run contains every earlier prefix in order. A frame
// may include commits newer than its announced floor, but must include ALL
// commits up to that floor. No read of the node can race this comparison.
typedef Commit = ({
  BigInt rev,
  String id,
  String client,
  int before,
  int after,
});

int clockNow() => DateTime.now().millisecondsSinceEpoch;

final _lists = <List<Object?>>[];

/// `==` of the generated classes asks whether two lists are one object. So this
/// gives the same object for equal lists.
List<T> _one<T>(List<T> list) =>
    _lists.whereType<List<T>>().where((l) => listEquals(l, list)).firstOrNull ??
    (_lists..add(list)).last as List<T>;

/// The folders of a frame, so that `==` compares what they say.
/// Every field of the three classes must be copied here: one that is not would
/// never be compared.
FoldersDto _comparable(FoldersDto folders) => FoldersDto(
  known: folders.known,
  can: folders.can,
  newFiles: folders.newFiles,
  asked: _one(folders.asked),
  waited: _one(folders.waited),
  chosen: switch (folders.chosen) {
    null => null,
    final c => ChosenFolderDto(
      state: c.state,
      name: c.name,
      files: c.files,
      bytes: c.bytes,
      leftOut: c.leftOut,
      wide: c.wide,
      reason: c.reason,
      warnings: _one(c.warnings),
    ),
  },
  shared: _one([
    for (final f in folders.shared)
      SharedFolderDto(
        share: f.share,
        name: f.name,
        memberIdHex: f.memberIdHex,
        deviceHex: f.deviceHex,
        mine: f.mine,
        files: f.files,
        bytes: f.bytes,
        changedMs: f.changedMs,
        list: f.list,
        listFile: f.listFile,
        listReason: f.listReason,
        newFiles: f.newFiles,
        newer: f.newer,
        own: switch (f.own) {
          null => null,
          final own => OwnFolderDto(
            place: own.place,
            lookedMs: own.lookedMs,
            look: own.look,
            found: own.found,
            unread: own.unread,
            written: _one(own.written),
            problem: own.problem,
            silent: own.silent,
          ),
        },
        follows: _one(f.follows),
      ),
  ]),
);

/// The app's reading loop: it keeps what it is not sent again, and shows what
/// no newer view has overtaken.
class Reader {
  Reader(SessionOpenDto session)
    : sid = session.sessionId,
      app = FrbAdapterState.initial(
        defaultChatIdHex: session.defaultChatIdHex,
        localEndpoint: 'local',
        networkIdHex: '07' * 32,
      );
  final BigInt sid;
  FrbAdapterState app;

  /// What Rust said last of the files, and how often that was overtaken.
  List<FileDto>? files;
  var overtaken = 0;

  final frames = <SessionFrameReceived>[];

  Future<SessionFrameReceived?> next() async {
    final last = frames.lastOrNull;
    final frame = await nextFrame(
      sessionId: sid,
      lastNumber: last?.frame.number ?? BigInt.zero,
    );
    if (frame == null) return null;
    // Files, folders and writer names can change without either number moving.
    final had = last?.frame;
    if ((frame.writerNames == null ||
            listEquals(frame.writerNames, had?.writerNames)) &&
        (frame.files == null || listEquals(frame.files, had?.files)) &&
        (frame.folders == null ||
            (had != null &&
                _comparable(frame.folders!) == _comparable(had.folders!)))) {
      expect(
        (frame.showNumber, frame.stateRev),
        isNot((had?.showNumber, had?.stateRev)),
        reason: 'a frame without news',
      );
    }
    final taken = SessionFrameReceived(frame, last);
    for (final (i, sent) in frame.windows.indexed) {
      final held = last?.frame.windows
          .where((w) => w.chatIdHex == sent.chatIdHex)
          .firstOrNull
          ?.rows;
      final now = taken.frame.windows[i].rows;
      expect(sent.rows == null, held != null && listEquals(held, now));
    }
    frames.add(taken);
    files = frame.files ?? files;
    final (after, snapshot) = stepFrbAdapter(app, taken);
    app = after;
    if (snapshot == null) {
      if (frame.files != null) overtaken++;
    } else {
      expect(
        snapshot.fileUses?.map((use) => (use.part, use.file.name)),
        files!.map((f) => (f.key.part_, f.file.name)),
      );
    }
    return taken;
  }

  /// What the app has put together is what a new program would be told now.
  /// Whoever lets Rust leave out one more field finds this red: `==` sees the
  /// field, and neither this test nor the app knows it yet.
  Future<void> missesNothing() async {
    final full = (await nextFrame(sessionId: sid, lastNumber: BigInt.zero))!;
    final seen = frames.last.frame;
    expect(
      SessionFrameDto(
        writerNames: full.writerNames,
        reading: full.reading,
        alerts: full.alerts,
        number: full.number,
        showNumber: seen.showNumber,
        stateRev: full.stateRev,
        channels: full.channels,
        windows: full.windows,
        files: full.files,
        folders: full.folders,
        folderViews: full.folderViews,
      ),
      full,
    );
    expect(
      seen.files!.map((f) => (f.key.part_, f.file.name, f.state)),
      full.files!.map((f) => (f.key.part_, f.file.name, f.state)),
    );
    expect(seen.writerNames, full.writerNames);
    expect(_comparable(seen.folders!), _comparable(full.folders!));
    expect(seen.folderViews, full.folderViews);
    for (final (i, now) in full.windows.indexed) {
      final had = seen.windows[i];
      expect(
        WindowDto(
          chatIdHex: had.chatIdHex,
          feature: had.feature,
          item: had.item,
          limit: had.limit,
          status: had.status,
          rows: now.rows,
          at: had.at,
          older: had.older,
          hasOlder: had.hasOlder,
          hasNewer: had.hasNewer,
          arrival: had.arrival,
        ),
        now,
      );
      expect(had.rows!.map((r) => r.id), now.rows!.map((r) => r.id));
    }
    frames.add(SessionFrameReceived(full));
  }
}

Future<void> exercise(
  Directory dir,
  SessionOpenDto session,
  Reader reader,
  List<String> chats,
  List<int> schedule,
  Map<String, int> counts, {
  int preload = 0,
}) async {
  final sid = session.sessionId;
  final commits = {for (final chat in chats) chat: <Commit>[]};
  final frames = reader.frames;
  final requests = <BigInt, List<int>>{};
  void count(String name) =>
      counts.update(name, (n) => n + 1, ifAbsent: () => 1);

  var shown = BigInt.zero;
  var saved = BigInt.zero;
  Future<void> show(int which, {bool hideSecond = false}) async {
    final number = BigInt.from(requests.length + 1);
    final limits = [
      schedule.length + 1,
      if (!hideSecond) preload + schedule.length + 1 + which,
    ];
    requests[number] = limits;
    reader.app = stepFrbAdapter(reader.app, ShowRequested(number)).$1;
    await showWindows(
      sessionId: sid,
      showNumber: number,
      windows: [
        for (final (i, chat) in chats.take(limits.length).indexed)
          WindowRequestDto(
            chatIdHex: chat,
            feature: FeatureDto.chat,
            limit: limits[i],
          ),
      ],
      lookingAt: const [],
    );
    shown = number;
  }

  Future<void> receiveThrough(BigInt number) async {
    while (true) {
      // However long the app did not ask: one frame, with all of it.
      final (show, state) = (shown, saved);
      final frame = (await reader.next())!.frame;
      expect(frame.showNumber, greaterThanOrEqualTo(show));
      expect(frame.stateRev, greaterThanOrEqualTo(state));
      if (frame.showNumber >= number) return;
    }
  }

  var added = 0;
  Future<void> addFile() async {
    final file = File('${dir.path}/${added++} a.txt');
    await file.writeAsString('$added');
    await doAddDraftFile(
      sessionId: sid,
      number: await doNextDraftFile(sessionId: sid),
      chatIdHex: chats.first,
      path: file.path,
      original: false,
    );
  }

  Future<void> write(int i) async {
    final chat = chats[i];
    final index = commits[chat]!.length;
    final client = 'chat-$i-post-$index';
    final before = clockNow();
    final answer = await doSendPost(
      sessionId: sid,
      chatIdHex: chat,
      clientMsgId: client,
      text: client,
      files: const [],
    );
    commits[chat]!.add((
      rev: answer.stateRev,
      id: answer.item!,
      client: client,
      before: before,
      after: clockNow(),
    ));
    if (answer.stateRev > saved) saved = answer.stateRev;
    count('post $i');
  }

  for (var i = 0; i < preload; i++) {
    await write(1);
  }
  await show(0, hideSecond: preload > 0);
  await receiveThrough(BigInt.one);
  for (final step in schedule) {
    final which = step % 2;
    if (preload > 0) {
      // B is cold. Keep A the same size while reading B, writing A
      // and changing B's size. No delay or scheduling assumptions.
      await show(0);
      await write(0);
      await show(1);
      await receiveThrough(requests.keys.last);
      await show(0, hideSecond: true);
      await receiveThrough(requests.keys.last);
      count('cold B');
      continue;
    }
    if (step >= 4) {
      // A frame with a new file is on its way when the app looks elsewhere.
      await addFile();
      final coming = reader.next();
      await show(which);
      await coming;
      count('looks elsewhere');
      continue;
    }
    // Leave one size unchanged while changing the other, including
    // repeated selections. Start all three calls before awaiting any.
    final slow = step >= 2;
    await Future.wait([
      write(0),
      show(which),
      write(1),
      addFile(),
      if (!slow) receiveThrough(BigInt.from(requests.length)),
    ]);
    count(slow ? 'slow app' : 'resize $which');
  }
  await show(0);
  await receiveThrough(requests.keys.last);
  // The answer to a new file can come before the frame that has it.
  while (frames.last.frame.files!.length < added) {
    await reader.next();
  }
  await reader.missesNothing();
  counts.update(
    'overtaken files',
    (n) => n + reader.overtaken,
    ifAbsent: () => reader.overtaken,
  );
  for (final (i, chat) in chats.indexed) {
    final saved = commits[chat]!;
    var alreadySeen = 0;
    var lastShow = BigInt.zero;
    var lastRev = BigInt.zero;
    for (final SessionFrameReceived(:frame) in frames) {
      expect(frame.showNumber >= lastShow, isTrue);
      expect(frame.stateRev >= lastRev, isTrue);
      lastShow = frame.showNumber;
      lastRev = frame.stateRev;
      if (frame.showNumber == BigInt.zero) {
        expect(frame.windows, isEmpty);
        continue;
      }
      final limits = requests[frame.showNumber]!;
      expect(
        frame.windows.map((w) => w.chatIdHex),
        unorderedEquals(chats.take(limits.length)),
      );
      if (i >= limits.length) continue;
      final window = frame.windows.singleWhere((w) => w.chatIdHex == chat);
      expect(window.status.state, StateDto.ready);
      expect(window.limit, limits[i]);
      expect(window.hasOlder, isFalse);
      final floor = saved.where((c) => c.rev <= frame.stateRev).length;
      final now = window.rows!;
      final actual = now.length;
      count('window $i');
      if (actual > floor) count('ahead of floor $i');
      expect(
        actual,
        greaterThanOrEqualTo(floor),
        reason:
            'chat $i show ${frame.showNumber} state ${frame.stateRev}, '
            'commit revisions ${saved.map((c) => c.rev).toList()}',
      );
      expect(actual, greaterThanOrEqualTo(alreadySeen));
      alreadySeen = actual;
      expect(now.map((r) => (r.clientId, r.id, r.body.chat!.text)), [
        for (final c in saved.take(actual)) (c.client, c.id, c.client),
      ]);
      // The node signs its own clock, not the time that the app gives.
      for (final (n, r) in now.indexed) {
        final c = saved[n];
        expect(r.body.chat!.postedMs, inInclusiveRange(c.before, c.after));
      }
    }
    // A history can be of files alone.
    expect(saved.every((c) => c.rev <= lastRev), isTrue);
    expect(alreadySeen, saved.length);
  }
}

void main() {
  final counts = <String, int>{};
  tearDownAll(() => stdout.writeln('native frame coverage: $counts'));
  test('the first frame covers commits before subscription', () async {
    await ensureFrbInitialized();
    final dir = await Directory.systemTemp.createTemp('first-frame-');
    final session = await createProfile(
      dataDir: dir.path,
      memberName: 'first',
      localOnly: true,
    );
    final sid = session.sessionId;
    try {
      final saved = await doSendPost(
        sessionId: sid,
        chatIdHex: session.defaultChatIdHex,
        clientMsgId: 'before-watch',
        text: 'before',
        files: const [],
      );
      await showWindows(
        sessionId: sid,
        showNumber: BigInt.one,
        windows: [
          WindowRequestDto(
            chatIdHex: session.defaultChatIdHex,
            feature: FeatureDto.chat,
            limit: 1,
          ),
        ],
        lookingAt: const [],
      );
      final first = (await nextFrame(sessionId: sid, lastNumber: BigInt.zero))!;
      expect(first.showNumber, BigInt.one);
      expect(first.windows.single.rows!.single.id, saved.item);
      expect(first.stateRev, greaterThanOrEqualTo(saved.stateRev));
    } finally {
      await closeSession(sessionId: sid);
      await dir.delete(recursive: true);
    }
  });

  test('a new file alone comes with the numbers of the last frame', () async {
    await ensureFrbInitialized();
    final dir = await Directory.systemTemp.createTemp('file-frame-');
    final session = await createProfile(
      dataDir: dir.path,
      memberName: 'first',
      localOnly: true,
    );
    final sid = session.sessionId;
    try {
      await showWindows(
        sessionId: sid,
        showNumber: BigInt.one,
        windows: [
          WindowRequestDto(
            chatIdHex: session.defaultChatIdHex,
            feature: FeatureDto.chat,
            limit: 1,
          ),
        ],
        lookingAt: const [],
      );
      final reader = Reader(session);
      final before = (await reader.next())!.frame;
      expect(before.files, isEmpty);
      final file = File('${dir.path}/a.txt');
      await file.writeAsString('a');
      await doAddDraftFile(
        sessionId: sid,
        number: await doNextDraftFile(sessionId: sid),
        chatIdHex: session.defaultChatIdHex,
        path: file.path,
        original: false,
      );
      final after = (await reader.next())!.frame;
      expect(
        (after.showNumber, after.stateRev),
        (before.showNumber, before.stateRev),
      );
      expect(after.files!.map((f) => f.file.name), ['a.txt']);
    } finally {
      await closeSession(sessionId: sid);
      await dir.delete(recursive: true);
    }
  });

  Future<void> run(List<int> schedule, {int preload = 0}) async {
    await ensureFrbInitialized();
    final dir = await Directory.systemTemp.createTemp('f');
    final founder = await createProfile(
      dataDir: dir.path,
      memberName: 'first',
      localOnly: true,
    );
    try {
      final dm = await createOfflineDm(founder);
      final reader = Reader(founder);
      await exercise(
        dir,
        founder,
        reader,
        [founder.defaultChatIdHex, dm],
        schedule,
        counts,
        preload: preload,
      );
      // The app waits for the next frame while the session closes.
      final rest = () async {
        while (await reader.next() != null) {}
      }();
      await closeSession(sessionId: founder.sessionId);
      await rest;
    } finally {
      await closeSession(sessionId: founder.sessionId);
      await dir.delete(recursive: true);
    }
  }

  test(
    'the frames follow a shared folder from its choice to its end',
    () async {
      await ensureFrbInitialized();
      final dir = await Directory.systemTemp.createTemp('f');
      final session = await createProfile(
        dataDir: '${dir.path}/profile',
        memberName: 'first',
        localOnly: true,
      );
      final sid = session.sessionId;
      final general = session.defaultChatIdHex;
      final reader = Reader(session);
      // Something else changes too, so that some frames leave the folders out.
      var posts = 0;
      var leftOut = 0;
      Future<void> until(bool Function(SessionFrameDto) done) async {
        while (reader.frames.isEmpty || !done(reader.frames.last.frame)) {
          await reader.next();
        }
        final post = await doSendPost(
          sessionId: sid,
          chatIdHex: general,
          clientMsgId: 'post-${posts++}',
          text: 'post',
          files: const [],
        );
        while (reader.frames.last.frame.stateRev < post.stateRev) {
          final last = reader.frames.last.frame;
          final now = (await reader.next())!.frame;
          if (identical(now.folders, last.folders)) leftOut++;
        }
        await reader.missesNothing();
      }

      try {
        final films = Directory('${dir.path}/Films');
        await Directory('${films.path}/old').create(recursive: true);
        await File('${films.path}/old/é.txt').writeAsString('four');
        await File('${films.path}/.hidden').writeAsString('x');
        await doStartFolders(sessionId: sid, downloads: '${dir.path}/Lalia');
        // Even an absent writer has an answer. The next post leaves it out.
        await showWriterNames(
          sessionId: sid,
          number: BigInt.one,
          writers: const ['9'],
        );
        await until((f) => f.writerNames!.isNotEmpty);
        expect(reader.frames.last.frame.writerNames, const [
          WriterNameDto(writer: '9'),
        ]);
        expect(
          await doChooseFolder(
            sessionId: sid,
            chatIdHex: general,
            path: films.path,
          ),
          isTrue,
        );
        await until((f) => f.folders!.chosen?.state == ChosenStateDto.reviewed);
        final chosen = reader.frames.last.frame.folders!.chosen!;
        expect((chosen.name, chosen.files.toInt()), ('Films', 1));
        expect((chosen.bytes.toInt(), chosen.leftOut.hidden), (4, 1));

        final shared = await doShareFolder(sessionId: sid, actionId: 'share');
        final share = shared.item!;
        await until((f) => f.folders!.shared.singleOrNull?.files != null);
        final folder = reader.frames.last.frame.folders!.shared.single;
        expect(folder.share, '$general$share');
        expect((folder.name, folder.mine), ('Films', true));
        expect((folder.files!.toInt(), folder.own!.problem), (1, null));

        await File('${films.path}/a.txt').writeAsString('new');
        await doLookAgain(sessionId: sid, share: folder.share);
        await until((f) => f.folders!.shared.single.files == BigInt.two);

        await doStopFolder(
          sessionId: sid,
          share: folder.share,
          actionId: 'stop',
        );
        await until((f) => f.folders!.known && f.folders!.shared.isEmpty);
        expect(leftOut, greaterThan(0));
      } finally {
        await closeSession(sessionId: sid);
        await dir.delete(recursive: true);
      }
    },
  );

  property('each visible window covers the advertised state', (
    TestCase tc,
  ) async {
    final steps = tc.draw(integers(min: 2, max: 12));
    await run([
      for (var i = 0; i < steps; i++) tc.draw(integers(min: 0, max: 5)),
    ]);
  }, testCases: 12);
  // Makes sure that such frames bring files at all. Whether a loss shows here
  // depends on what the next frame brings; the drawn test above finds it.
  test('files come with a frame that the app has overtaken', () async {
    final before = counts['overtaken files'] ?? 0;
    await run(List.filled(12, 4));
    final overtaken = counts['overtaken files']! - before;
    stdout.writeln('overtaken here: $overtaken');
    expect(overtaken, greaterThan(0));
  });
  test(
    'a cold second window cannot hide a commit in the first',
    () => run(List.filled(8, 1), preload: 500),
  );
}
