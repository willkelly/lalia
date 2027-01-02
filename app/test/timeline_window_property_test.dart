import 'dart:io';
import 'dart:math';

import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show TestCase, integers, booleans, sampled;
import 'package:lalia/core/frb/api.dart';
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/core/protocol.dart' show localMember;
import 'package:lalia/core/shared_folders.dart' show noFolders;
import 'package:lalia/ui/model.dart';

import 'support/hegel.dart';

final general = '01' * 32, other = '02' * 32;
String hex(int n, int width) => n.toRadixString(16).padLeft(width, '0');
final _ready = StatusDto(
  state: StateDto.ready,
  done: BigInt.zero,
  total: BigInt.zero,
);
typedef Key = ({int device, int event});
typedef View = ({String chat, int size, int number});
typedef Answer = ({View view, WindowDto page, int revision});

class Post {
  Post(this.key, this.clock, this.alias, this.text, {this.signedClock});
  final Key key;
  final int clock;
  final int? signedClock;
  final String? alias;
  String text;
  bool withdrawn = false, reacted = false, edited = false, delivered = false;

  String get id => '${hex(key.device, 2) * 32}${hex(key.event, 32)}';

  ItemRowDto get row => ItemRowDto(
    id: id,
    status: withdrawn ? RowStatusDto.deleted : RowStatusDto.shown,
    place: clock,
    at: id,
    changed: 0,
    unread: 0,
    author: 'synthetic',
    authorDeviceHex: hex(key.device, 2) * 32,
    mine: key.device == 1,
    delivered: delivered,
    clientId: alias,
    body: BodyDto(
      chat: ChatBodyDto(
        canErase: false,
        channels: const [],
        text: withdrawn ? '' : text,
        postedMs: signedClock ?? clock,
        edited: edited,
        newer: false,
        textNewer: false,
        namesMe: false,
        answersMe: false,
        files: const [],
        reactions: [
          if (reacted && !withdrawn)
            ReactionViewDto(
              emoji: '🙂',
              authors: const ['other'],
              memberEndpoints: ['02' * 32],
            ),
        ],
      ),
    ),
  );
}

// Independent of previous answers: sort the current facts and take a suffix.
Answer query(View view, Iterable<Post> posts, {int revision = 0}) {
  final all = posts.toList()
    ..sort((a, b) {
      final time = a.clock.compareTo(b.clock);
      if (time != 0) return time;
      final device = a.key.device.compareTo(b.key.device);
      return device != 0 ? device : a.key.event.compareTo(b.key.event);
    });
  final rows = [
    for (final p in all.skip(max(0, all.length - view.size))) p.row,
  ];
  final more = all.length > rows.length;
  return (
    view: view,
    revision: revision,
    page: WindowDto(
      limit: view.size,
      chatIdHex: view.chat,
      feature: FeatureDto.chat,
      status: _ready,
      rows: rows,
      older: rows.length,
      hasOlder: more,
      hasNewer: false,
      arrival: 7,
    ),
  );
}

class Screen {
  int _frames = 0;
  FrbAdapterState adapter = FrbAdapterState.initial(
    defaultChatIdHex: general,
    localEndpoint: 'local',
    networkIdHex: '07' * 32,
  );
  UiState ui = UiState(clientId: 'window');

  void select(View view) => apply(ShowRequested(BigInt.from(view.number)));

  // Forward every answer. Only production decides whether one is stale.
  void deliver(Answer answer, {List<WindowDto>? windows}) => apply(
    SessionFrameReceived(
      SessionFrameDto(
        extensionRuns: const [],
        reading: const [],
        number: BigInt.from(++_frames),
        folders: noFolders,
        folderViews: const [],
        showNumber: BigInt.from(answer.view.number),
        stateRev: BigInt.from(answer.revision),
        mentionHistory: BigInt.from(answer.revision),
        mentionMarks: BigInt.from(answer.revision),
        channels: ChannelsViewDto(
          online: true,
          relayRefusals: 0,
          localEndpoint: 'local',
          networkIdHex: '07' * 32,
          defaultChatIdHex: general,
          personalChatIdHex: '08' * 32,
          waitingForMarks: false,
          canManageChannels: true,
          canRenameChannels: true,
          channels: [
            for (final id in [general, other])
              ChannelViewDto(
                idHex: id,
                name: id,
                kind: 'channel',
                archived: false,
                unreadCount: 0,
                status: _ready,
                unconfirmed: BigInt.zero,
                dimmed: false,
                needsNewer: false,
                empty: false,
              ),
          ],
          pendingReaders: const [],
          waiting: const [],
          damagedChats: 0,
          networkNames: const [],
          routes: const [],
        ),
        windows: windows ?? [answer.page],
        files: const [],
        alerts: AlertsDto(rings: BigInt.zero, chats: const []),
      ),
    ),
  );

  void apply(FrbAdapterEvent event) {
    final (next, snapshot) = stepFrbAdapter(adapter, event);
    adapter = next;
    if (snapshot != null) ui = step(ui, CoreSnapshot(snapshot)).state;
  }

  void check(Answer expected) {
    final chat = expected.view.chat;
    final uiChat = chat == general ? '#general' : chat;
    final rows = ui.rowsOf(uiChat);
    final page = expected.page, wantedRows = page.rows!;
    expect(ui.core.rows.every((row) => row.chat == uiChat), isTrue);
    expect(rows.length, wantedRows.length, reason: 'window ${expected.view}');
    final ids = <String>{};
    final gestures = <String>{};
    for (var i = 0; i < rows.length; i++) {
      final r = rows[i], wanted = wantedRows[i];
      expect(
        r.ts,
        wanted.body.chat!.postedMs.toInt(),
        reason: 'display time for row $i',
      );
      expect(
        r.text == wanted.body.chat!.text,
        isTrue,
        reason: 'row $i text, ${expected.view}',
      );
      expect(
        r.reactions.keys,
        wanted.body.chat!.reactions.map((rx) => rx.emoji),
      );
      expect(r.peer, wanted.delivered);
      if (wanted.clientId != null) expect(r.id, wanted.clientId);
      expect(ids.add(r.id), isTrue, reason: 'two rows share a display id');
      final gesture = ui.messageId(r)!;
      expect(gestures.add(gesture), isTrue, reason: 'ambiguous gesture');
      expect(gesture, wanted.id);
      expect(r.author, wanted.mine ? localMember : wanted.authorDeviceHex);
      if (chat == general && r.text.trim().isNotEmpty) {
        final excerpt = ui.replyTarget(uiChat, gesture);
        expect(
          (excerpt?.id, excerpt?.text),
          (r.id, r.text),
          reason: 'reply excerpt must name the selected row',
        );
      }
    }
    expect(
      ui.core.toJson()['timeline_bounds'],
      containsPair(uiChat, {
        'arrival': page.arrival,
        'limit': expected.view.size,
        'older': page.older,
        'has_older': page.hasOlder,
        'has_newer': false,
      }),
    );
  }
}

void main() {
  final counts = <String, int>{};
  void record(String name) =>
      counts.update(name, (n) => n + 1, ifAbsent: () => 1);
  tearDownAll(
    () => stdout.writeln('window operations including replays: $counts'),
  );

  property('the displayed time is the signed clock, not the place', (
    TestCase tc,
  ) {
    final screen = Screen();
    final view = (chat: general, size: 2, number: 1);
    final time = tc.draw(integers(min: 0, max: 10));
    final skew = tc.draw(integers(min: 1, max: 86400000));
    final answer = query(view, [
      Post((device: 2, event: 1), time, null, 'fast', signedClock: time + skew),
      Post(
        (device: 1, event: 2),
        time + 1,
        'local',
        'next',
        signedClock: time + skew + 1,
      ),
    ]);
    screen.select(view);
    screen.deliver(answer);
    screen.check(answer);
    record('fast clock');
  });

  for (final mode in ['control', 'equal event', 'hex alias', 'cross chat']) {
    property('gesture identifies the selected row: $mode', (TestCase tc) {
      final n = tc.draw(integers(min: 1, max: 3));
      final at = tc.draw(integers(min: 0, max: 2));
      final screen = Screen();
      final view = (chat: general, size: 2, number: 1);
      final local = Post((device: 1, event: n), at, 'local-$n', 'one');
      final second = Post(
        (
          device: mode == 'hex alias' ? 1 : 2,
          event: mode == 'equal event' ? n : n + 1,
        ),
        at,
        mode == 'hex alias' ? hex(n, tc.draw(booleans()) ? 32 : 64) : null,
        'two',
      );
      var answer = query(view, [local, second]);
      screen.select(view);
      screen.deliver(answer);
      if (mode == 'cross chat') {
        final next = (chat: other, size: 1, number: 2);
        screen.select(next);
        screen.deliver(
          query(next, [Post((device: 2, event: n), at, null, 'elsewhere')]),
        );
        final back = (chat: general, size: 2, number: 3);
        screen.select(back);
        answer = query(back, [local, second]);
        screen.deliver(answer);
      }
      record(mode);
      screen.check(answer);
    });
  }
  // Even if local action IDs never repeat, a received (device, event) is
  // scoped to a chat. A lookup by event alone would lose whichever window
  // was flattened first.
  for (final generalFirst in [false, true]) {
    property(
      'chat screens: same signed key in both windows, general first = $generalFirst',
      (TestCase tc) {
        final screen = Screen();
        final key = (device: 2, event: tc.draw(integers(min: 1, max: 3)));
        final at = tc.draw(integers(min: 0, max: 2));
        Answer page(String chat, String text) => query(
          (chat: chat, size: 1, number: 1),
          [Post(key, at, null, text)],
        );
        final a = page(general, 'one');
        final b = page(other, 'two');
        screen.apply(ShowRequested(BigInt.one));
        screen.deliver(
          a,
          windows: generalFirst ? [a.page, b.page] : [b.page, a.page],
        );
        final ui = screen.ui;
        final original = ui.rowsOf('#general').single;
        final second = ui.rowsOf(other).single;
        expect((original.text, second.text), ('one', 'two'));
        expect(ui.messageId(original), ui.messageId(second));
        expect(
          ui.replyTarget('#general', ui.messageId(original)),
          same(original),
        );
      },
    );
  }

  property('an older window cannot undo a committed change', (TestCase tc) {
    final screen = Screen();
    final count = tc.draw(integers(min: 1, max: 3));
    final facts = [
      for (var n = 1; n <= count; n++)
        Post((device: 1, event: n), 0, 'client-$n', 'before $n'),
    ];
    final first = (chat: general, size: count, number: 1);
    final last = (chat: general, size: count + 1, number: 2);
    screen.select(first);
    final delayed = query(first, facts);
    screen.select(last);
    final target = facts[tc.draw(integers(min: 0, max: count - 1))];
    final action = tc.draw(
      sampled(['edit', 'withdraw', 'reaction', 'delivery']),
    );
    switch (action) {
      case 'edit':
        target.edited = true;
        target.text = 'after';
      case 'withdraw':
        target.withdrawn = true;
      case 'reaction':
        target.reacted = true;
      case 'delivery':
        target.delivered = true;
    }
    final current = query(last, facts, revision: 1);
    screen.deliver(current);
    screen.check(current);
    screen.deliver(delayed);
    record('late $action');
    screen.check(current);
  });

  for (final late in [false, true]) {
    property(
      'screen equals one query after commits and resizes, late=$late',
      (TestCase tc) {
        final screen = Screen();
        final chats = {general: <Key, Post>{}, other: <Key, Post>{}};
        var view = (chat: general, size: 2, number: 1);
        screen.select(view);
        final old = <Answer>[];
        final steps = tc.draw(integers(min: 2, max: 18));
        for (var i = 0; i < steps; i++) {
          final facts = chats[view.chat]!;
          final op = tc.draw(
            sampled([
              'post',
              'edit',
              'withdraw',
              'reaction',
              'delivery',
              'resize',
              'switch',
              'burst',
            ]),
          );
          if (op == 'resize' || op == 'switch') {
            old.add(query(view, facts.values, revision: i));
            final chat = op == 'switch'
                ? (view.chat == general ? other : general)
                : view.chat;
            view = (
              chat: chat,
              size: tc.draw(integers(min: 1, max: 6)),
              number: view.number + 1,
            );
            screen.select(view);
            record(op);
          } else {
            final times = op == 'burst' ? tc.draw(integers(min: 2, max: 5)) : 1;
            if (times > 1) record('burst');
            for (var k = 0; k < times; k++) {
              final key = (
                device: view.chat == general ? 1 : 2,
                event: tc.draw(integers(min: 1, max: 6)),
              );
              final existing = facts[key];
              if (existing == null) {
                final value = tc.draw(integers(min: 0, max: 10));
                facts[key] = Post(
                  key,
                  tc.draw(integers(min: 0, max: 2)),
                  key.device == 1 ? 'client-${key.event}' : null,
                  value == 0
                      ? ''
                      : value == 10
                      ? 'λ' * 16385
                      : 'post $i/$k',
                );
                record('post');
              } else if (!existing.withdrawn) {
                switch (op) {
                  case 'withdraw':
                    existing.withdrawn = true;
                  case 'reaction':
                    existing.reacted = !existing.reacted;
                  case 'delivery':
                    existing.delivered = true;
                  case 'edit':
                    existing.edited = true;
                    existing.text = 'edited $i/$k';
                  default:
                    record('duplicate');
                    continue;
                }
                record(op);
              }
            }
          }
          final current = query(
            view,
            chats[view.chat]!.values,
            revision: i + 1,
          );
          screen.deliver(current);
          screen.check(current);
          if (late && old.isNotEmpty && tc.draw(booleans())) {
            final delayed = old.removeAt(
              tc.draw(integers(min: 0, max: old.length - 1)),
            );
            screen.deliver(delayed);
            record('late');
            screen.check(current);
          }
        }
      },
      testCases: 80,
    );
  }
}
