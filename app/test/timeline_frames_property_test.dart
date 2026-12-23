import 'dart:io';

import 'package:flutter/foundation.dart' show listEquals;
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show TestCase, integers;
import 'package:lalia/core/frb/api.dart';
import 'package:lalia/core/frb_core.dart';

import 'support/hegel.dart';
import 'support/timeline_fixture.dart';

const epoch = 1700000000000;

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

/// The app's reading loop: it keeps the rows that it is not sent again.
class Reader {
  Reader(this.sid);
  final BigInt sid;
  final frames = <SessionFrameReceived>[];

  Future<SessionFrameReceived?> next() async {
    final last = frames.lastOrNull;
    final frame = await nextFrame(
      sessionId: sid,
      lastNumber: last?.frame.number ?? BigInt.zero,
    );
    if (frame == null) return null;
    final taken = SessionFrameReceived(frame, last?.rows ?? const {});
    for (final MapEntry(key: address, value: rows) in taken.rows.entries) {
      final sent = frame.windows.singleWhere(
        (w) => w.chatIdHex == address.chatIdHex,
      );
      final held = last?.rows[address];
      expect(sent.rows == null, held != null && listEquals(held, rows));
    }
    frames.add(taken);
    return taken;
  }
}

Future<void> exercise(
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
    );
    shown = number;
  }

  Future<void> receiveThrough(BigInt number) async {
    while (true) {
      // However long the app did not ask: one frame, with all of it.
      final (show, state) = (shown, saved);
      final last = frames.lastOrNull?.frame;
      final frame = (await reader.next())!.frame;
      expect(frame.showNumber, greaterThanOrEqualTo(show));
      expect(frame.stateRev, greaterThanOrEqualTo(state));
      expect(
        (frame.showNumber, frame.stateRev),
        isNot((last?.showNumber, last?.stateRev)),
      );
      if (frame.showNumber >= number) return;
    }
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
      postedMs: epoch + index,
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
    // Leave one size unchanged while changing the other, including
    // repeated selections. Start all three calls before awaiting any.
    final slow = step >= 2;
    await Future.wait([
      write(0),
      show(which),
      write(1),
      if (!slow) receiveThrough(BigInt.from(requests.length)),
    ]);
    count(slow ? 'slow app' : 'resize $which');
  }
  await show(0);
  await receiveThrough(requests.keys.last);
  for (final (i, chat) in chats.indexed) {
    final saved = commits[chat]!;
    var alreadySeen = 0;
    var lastShow = BigInt.zero;
    var lastRev = BigInt.zero;
    for (final SessionFrameReceived(:frame, :rows) in frames) {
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
      expect(window.hasMore, isFalse);
      final floor = saved.where((c) => c.rev <= frame.stateRev).length;
      final now = rows[(chatIdHex: chat, feature: FeatureDto.chat, item: null)]!;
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
      expect(
        now.map((r) => (r.clientId, r.id, r.body.chat!.text)),
        [for (final c in saved.take(actual)) (c.client, c.id, c.client)],
      );
      // The node signs its own clock, not the time that the app gives.
      for (final (n, r) in now.indexed) {
        final c = saved[n];
        expect(r.body.chat!.postedMs, inInclusiveRange(c.before, c.after));
      }
    }
    expect(lastRev >= saved.last.rev, isTrue);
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
        postedMs: epoch,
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
      );
      final first = (await nextFrame(
        sessionId: sid,
        lastNumber: BigInt.zero,
      ))!;
      expect(first.showNumber, BigInt.one);
      expect(first.windows.single.rows!.single.id, saved.item);
      expect(first.stateRev, greaterThanOrEqualTo(saved.stateRev));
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
      final reader = Reader(founder.sessionId);
      await exercise(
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

  property('each visible window covers the advertised state', (
    TestCase tc,
  ) async {
    final steps = tc.draw(integers(min: 2, max: 12));
    await run([
      for (var i = 0; i < steps; i++) tc.draw(integers(min: 0, max: 3)),
    ]);
  }, testCases: 12);
  test(
    'a cold second window cannot hide a commit in the first',
    () => run(List.filled(8, 1), preload: 500),
  );
}
