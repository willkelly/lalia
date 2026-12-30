import 'dart:collection';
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
import 'support/profiles.dart' show admitNew, connectSessions;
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

/// Generated equality compares lists by identity. Give each side its own
/// lists with value equality, starting at the leaves of the frame.
class _Values<T> extends UnmodifiableListView<T> {
  _Values(super.source);

  @override
  bool operator ==(Object other) =>
      other is _Values<T> && listEquals(this, other);

  @override
  int get hashCode => Object.hashAll(this);
}

FoldersDto _comparable(FoldersDto folders) => FoldersDto(
  known: folders.known,
  can: folders.can,
  newFiles: folders.newFiles,
  asked: _Values(folders.asked),
  waited: _Values(folders.waited),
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
      warnings: _Values(c.warnings),
    ),
  },
  shared: _Values([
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
            written: _Values(own.written),
            problem: own.problem,
            silent: own.silent,
          ),
        },
        follows: _Values(f.follows),
      ),
  ]),
);

FolderViewDto _view(FolderViewDto view) {
  final a = view.answer!;
  return FolderViewDto(
    key: view.key,
    answer: FolderAnswerDto(
      question: a.question,
      gone: a.gone,
      files: a.files,
      bytes: a.bytes,
      canGet: a.canGet,
      kinds: _Values(a.kinds),
      folders: _Values(a.folders),
      rows: _Values(a.rows),
      missing: _Values(a.missing),
      lists: _Values(a.lists),
    ),
  );
}

// These histories open only chat windows and write plain messages.
ItemRowDto _row(ItemRowDto r) {
  final c = r.body.chat!;
  return ItemRowDto(
    id: r.id,
    status: r.status,
    place: r.place,
    at: r.at,
    changed: r.changed,
    unread: r.unread,
    author: r.author,
    authorDeviceHex: r.authorDeviceHex,
    mine: r.mine,
    delivered: r.delivered,
    clientId: r.clientId,
    reason: r.reason,
    body: BodyDto(
      note: r.body.note,
      setting: r.body.setting,
      chat: ChatBodyDto(
        canErase: false,
        text: c.text,
        channels: _Values(c.channels),
        postedMs: c.postedMs,
        edited: c.edited,
        newer: c.newer,
        textNewer: c.textNewer,
        namesMe: c.namesMe,
        answersMe: c.answersMe,
        replyTo: c.replyTo,
        reactions: _Values(c.reactions),
        files: _Values(c.files),
        poll: c.poll,
        outside: c.outside,
      ),
    ),
  );
}

List<ItemRowDto> _rows(WindowDto w) => _Values(w.rows!.map(_row).toList());

WindowDto _window(WindowDto w) => WindowDto(
  chatIdHex: w.chatIdHex,
  feature: w.feature,
  item: w.item,
  limit: w.limit,
  status: w.status,
  rows: _rows(w),
  at: w.at,
  older: w.older,
  hasOlder: w.hasOlder,
  hasNewer: w.hasNewer,
  arrival: w.arrival,
);

SessionFrameDto _values(SessionFrameDto f) {
  final c = f.channels;
  return SessionFrameDto(
    extensionRuns: f.extensionRuns,
    number: f.number,
    showNumber: f.showNumber,
    stateRev: f.stateRev,
    mentionHistory: f.mentionHistory,
    mentionMarks: f.mentionMarks,
    channels: ChannelsViewDto(
      online: c.online,
      relayRefusals: c.relayRefusals,
      localEndpoint: c.localEndpoint,
      networkIdHex: c.networkIdHex,
      defaultChatIdHex: c.defaultChatIdHex,
      personalChatIdHex: c.personalChatIdHex,
      waitingForMarks: c.waitingForMarks,
      channels: _Values(c.channels),
      channelAlert: c.channelAlert,
      canManageChannels: c.canManageChannels,
      canRenameChannels: c.canRenameChannels,
      pendingReaders: _Values(c.pendingReaders),
      waiting: _Values(c.waiting),
      damagedChats: c.damagedChats,
      networkNames: _Values(c.networkNames),
      routes: _Values(c.routes),
      lastError: c.lastError,
    ),
    windows: _Values(f.windows.map(_window).toList()),
    files: _Values(f.files!),
    reading: _Values(f.reading),
    alerts: AlertsDto(
      rings: f.alerts.rings,
      chats: _Values([
        for (final a in f.alerts.chats)
          AlertDto(
            chatIdHex: a.chatIdHex,
            number: a.number,
            count: a.count,
            item: a.item,
            authorDeviceHex: a.authorDeviceHex,
            outsideName: a.outsideName,
            text: a.text,
            channels: _Values(a.channels),
          ),
      ]),
    ),
    writerNames: _Values(f.writerNames!),
    folders: _comparable(f.folders!),
    folderViews: _Values(f.folderViews.map(_view).toList()),
  );
}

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
  var _number = BigInt.zero;

  Future<SessionFrameReceived?> next() async {
    final last = frames.lastOrNull;
    final frame = await nextFrame(sessionId: sid, lastNumber: _number);
    if (frame == null) return null;
    expect(frame.number, _number + BigInt.one);
    _number = frame.number;
    final taken = SessionFrameReceived(frame, last);
    // Files, folder answers and writer names have their own wakes.
    final had = last?.frame;
    if (had != null &&
        listEquals(frame.reading, had.reading) &&
        listEquals(
          taken.frame.folderViews.map(_view).toList(),
          had.folderViews.map(_view).toList(),
        ) &&
        (frame.writerNames == null ||
            listEquals(frame.writerNames, had.writerNames)) &&
        (frame.files == null || listEquals(frame.files, had.files)) &&
        (frame.folders == null ||
            _comparable(frame.folders!) == _comparable(had.folders!))) {
      expect(
        (frame.showNumber, frame.stateRev),
        isNot((had.showNumber, had.stateRev)),
        reason: 'a frame without news',
      );
    }
    for (final (i, sent) in frame.windows.indexed) {
      final held = last?.frame.windows
          .where(
            (w) =>
                w.chatIdHex == sent.chatIdHex &&
                w.feature == sent.feature &&
                w.item == sent.item,
          )
          .singleOrNull;
      final now = taken.frame.windows[i];
      expect(
        sent.rows == null,
        held != null &&
            (identical(held.rows, now.rows) || _rows(held) == _rows(now)),
      );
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

  /// The full read takes a number but never replaces the app's delta base.
  Future<SessionFrameDto> missesNothing() async {
    final seen = _values(frames.last.frame);
    final full = (await nextFrame(sessionId: sid, lastNumber: BigInt.zero))!;
    final fresh = _values(full);
    expect(seen.number + BigInt.one, fresh.number);
    expect(seen.showNumber, fresh.showNumber);
    expect(seen.stateRev, fresh.stateRev);
    expect(seen.channels, fresh.channels, reason: 'channels after deltas');
    expect(seen.alerts, fresh.alerts, reason: 'alerts after deltas');
    expect(seen.reading, fresh.reading, reason: 'progress after deltas');
    expect(seen.files, fresh.files, reason: 'files after deltas');
    expect(seen.writerNames, full.writerNames);
    expect(seen.folders, fresh.folders, reason: 'folders after deltas');
    expect(seen.folderViews, fresh.folderViews, reason: 'views after deltas');
    expect(seen.windows, fresh.windows, reason: 'windows after deltas');
    _number = full.number;
    return full;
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
      outsideCode: client,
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
  while (frames.last.frame.files!.length < added ||
      frames.last.frame.reading.isNotEmpty) {
    await reader.next();
  }
  final full = await reader.missesNothing();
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
    for (final frame in [...frames.map((event) => event.frame), full]) {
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
      dataDir: '${dir.path}/first',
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
        outsideCode: 'before',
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
      final reader = Reader(session);
      final first = (await reader.next())!.frame;
      expect(first.showNumber, BigInt.one);
      expect(first.windows.single.rows!.single.id, saved.item);
      expect(first.stateRev, greaterThanOrEqualTo(saved.stateRev));

      // The same row and channel IDs now stand for different values. Let
      // the next pull cover all three writes, with no intervening show.
      final chat = session.defaultChatIdHex;
      ChannelViewDto channel(SessionFrameDto f) =>
          f.channels.channels.singleWhere((c) => c.idHex == chat);
      final edit = await doEditPost(
        sessionId: sid,
        chatIdHex: chat,
        opId: 'edit',
        targetUiIdHex: saved.item!,
        text: 'after',
        outsideCode: 'after',
      );
      expect(edit.refusal, isNull);
      final rename = await doRenameChannel(
        sessionId: sid,
        chatIdHex: chat,
        from: channel(first).name,
        to: 'tea',
      );
      expect(rename.request, isNull);
      expect(rename.answer.refusal, isNull);
      final level = await doSetAlert(
        sessionId: sid,
        personalChatIdHex: first.channels.personalChatIdHex,
        chatIdHex: chat,
        opId: 'alert',
        level: AlertLevelDto.everything,
      );
      expect(level.refusal, isNull);
      final changed = (await reader.next())!.frame;
      expect(changed.stateRev, greaterThanOrEqualTo(level.stateRev));
      await reader.missesNothing();
      final row = changed.windows.single.rows!.single;
      expect((row.id, row.body.chat!.text), (saved.item, 'after'));
      expect(channel(changed).name, 'tea');
      expect(channel(changed).ownAlert, AlertLevelDto.everything);

      // Only somebody else's post can ring. The window is open but this
      // person is not looking at it. Wait on the message, not on the alert.
      final other = '${dir.path}/second';
      final (_, join) = await admitNew(session, other, memberName: 'second');
      final sender = await openJoinedSession(
        dataDir: other,
        join: join,
        localOnly: true,
      );
      final String item;
      try {
        connectSessions(session, sender);
        final incoming = await doSendPost(
          sessionId: sender.sessionId,
          chatIdHex: chat,
          clientMsgId: 'incoming',
          text: 'hello',
          outsideCode: 'hello',
          files: const [],
        );
        expect(incoming.refusal, isNull);
        item = incoming.item!;
        while (channel(reader.frames.last.frame).unreadCount != 1) {
          expect(await reader.next(), isNotNull);
        }
      } finally {
        await closeSession(sessionId: sender.sessionId);
      }
      while (reader.frames.last.frame.channels.online) {
        expect(await reader.next(), isNotNull);
      }
      await reader.missesNothing();
      final announced = reader.frames.last.frame.alerts;
      expect(announced.chats.single.item, item);
      expect(announced.rings, BigInt.one);

      await showWindows(
        sessionId: sid,
        showNumber: BigInt.two,
        windows: [
          WindowRequestDto(chatIdHex: chat, feature: FeatureDto.chat, limit: 1),
        ],
        lookingAt: [chat],
      );
      final focused = (await reader.next())!.frame;
      expect(focused.showNumber, BigInt.two);
      await reader.missesNothing();
      expect(focused.alerts.chats, isEmpty);
      expect(focused.alerts.rings, announced.rings);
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
      final draft = await doAddDraftFile(
        sessionId: sid,
        number: await doNextDraftFile(sessionId: sid),
        chatIdHex: session.defaultChatIdHex,
        path: file.path,
        original: false,
      );
      expect(draft, isNotNull);
      // Another answer can wake the reader before the file driver has
      // published the new row. None of them changes the show or revision.
      var visible = false;
      while (true) {
        final after = (await reader.next())!.frame;
        expect(
          (after.showNumber, after.stateRev),
          (before.showNumber, before.stateRev),
        );
        if (!visible && after.files!.isEmpty) continue;
        expect(after.files!.map((f) => f.file.name), ['a.txt']);
        visible = true;
        if (after.reading.isEmpty) break;
      }
      await reader.missesNothing();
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
      // Windows TEMP can be under hidden AppData. A folder there cannot
      // be shared, even when its own name and attributes are ordinary.
      final scratch = Platform.isWindows
          ? await Directory('build').absolute.create(recursive: true)
          : Directory.systemTemp;
      final dir = await scratch.createTemp('f');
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
      Future<void> until([bool Function(SessionFrameDto)? done]) async {
        while (done != null &&
            (reader.frames.isEmpty || !done(reader.frames.last.frame))) {
          expect(await reader.next(), isNotNull);
        }
        final open = reader.frames.last.frame.folderViews.singleOrNull;
        final post = await doSendPost(
          sessionId: sid,
          chatIdHex: general,
          clientMsgId: 'post-${posts++}',
          text: 'post',
          outsideCode: 'post',
          files: const [],
        );
        expect(post.refusal, isNull);
        while (reader.frames.last.frame.stateRev < post.stateRev) {
          final last = reader.frames.last.frame;
          final now = (await reader.next())!.frame;
          if (identical(now.folders, last.folders)) leftOut++;
        }
        await reader.missesNothing();
        if (open != null && open.answer!.rows.isNotEmpty) {
          final kept = reader.frames.last.frame.folderViews.single;
          expect(
            kept.answer,
            same(open.answer),
            reason: 'post omitted the view',
          );
        }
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
        await until((f) {
          final choice = f.folders!.chosen;
          if (choice?.state == ChosenStateDto.refused) {
            fail('Folder refused: ${choice!.reason}');
          }
          return choice?.state == ChosenStateDto.reviewed;
        });
        final chosen = reader.frames.last.frame.folders!.chosen!;
        expect((chosen.name, chosen.files.toInt()), ('Films', 1));
        expect((chosen.bytes.toInt(), chosen.leftOut.hidden), (4, 1));

        final shared = await doShareFolder(sessionId: sid, actionId: 'share');
        final share = shared.item!;
        bool listed(SessionFrameDto f) {
          final entry = f.folders!.shared.singleOrNull;
          // The look sends names before the files are ready to be read.
          return entry != null &&
              entry.files != null &&
              entry.list == FolderListDto.here &&
              entry.own!.look != LookDto.looking;
        }

        await until(listed);
        final folder = reader.frames.last.frame.folders!.shared.single;
        expect(folder.share, '$general$share');
        expect((folder.name, folder.mine), ('Films', true));
        expect((folder.files!.toInt(), folder.own!.problem), (1, null));

        // Search below the root so both the old and new files have rows.
        final question = FolderQuestionDto(
          place: FolderPlaceDto.all,
          share: folder.share,
          path: '',
          words: 'txt',
          notHere: false,
          order: FolderOrderDto.size,
          descending: false,
        );
        await doShowFolderViews(
          sessionId: sid,
          views: [FolderViewAskDto(key: 'films', question: question, limit: 2)],
        );
        Future<void> checkView(List<String> paths) async {
          await until(
            (f) =>
                listed(f) &&
                f.folders!.shared.single.files == BigInt.from(paths.length) &&
                f.folderViews.singleOrNull?.answer?.files == paths.length,
          );
          final view = reader.frames.last.frame.folderViews.single;
          expect((view.key, view.answer!.question), ('films', question));
          expect(view.answer!.gone, isFalse);
          expect(view.answer!.rows.map((row) => row.path), paths);
        }

        await checkView(['old/é.txt']);
        await File('${films.path}/a.txt').writeAsString('new');
        await doLookAgain(sessionId: sid, share: folder.share);
        await checkView(['a.txt', 'old/é.txt']);

        final stopped = await doStopFolder(
          sessionId: sid,
          share: folder.share,
          actionId: 'stop',
        );
        expect(stopped.refusal, isNull);
        await until(
          (f) =>
              f.folders!.known &&
              f.folders!.shared.isEmpty &&
              f.folderViews.single.answer!.gone,
        );
        expect(
          reader.frames.last.frame.folderViews.single.answer!.rows,
          isEmpty,
        );
        // Closing removes the key immediately. The post supplies the wake.
        await doShowFolderViews(sessionId: sid, views: const []);
        await until();
        expect(reader.frames.last.frame.folderViews, isEmpty);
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
    // 500 real saves, each flushed to disk: 18 s on a GitHub Windows runner.
    timeout: const Timeout(Duration(minutes: 4)),
  );
}
