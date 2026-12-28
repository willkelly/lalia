import 'dart:async';

import 'package:flutter/material.dart' show Scrollable;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/devices.dart' show NetworkDevice;
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/search.dart';
import 'package:lalia/ui/model.dart';

import 'support/app.dart';
import 'support/fonts.dart';
import 'support/player.dart' show Staged;

const _chat = '#general';

Row _message(
  int n,
  String text, {
  bool reply = false,
  bool deleted = false,
  bool edited = false,
  bool reacted = false,
}) {
  final id = n.toRadixString(16).padLeft(64, '0');
  return Row(
    chat: _chat,
    id: id,
    eventId: id,
    author: 'b' * 64,
    ts: 1798430400000 - n * 60000,
    text: text,
    edited: edited,
    reactions: {
      if (reacted) '👍': Reaction(members: ['2' * 64], pending: false),
    },
    namesMe: !reply && !deleted,
    answersMe: reply && !deleted,
    gap: deleted ? 'deleted' : null,
    status: 'received',
  );
}

final _named = _message(1, 'See you at seven, @Will. ||Secret: @Will||');
final _reply = _message(2, 'I’ll bring the film.', reply: true);

MentionHit _hit(Row r) => (row: r, stamp: r.ts!, chat: r.chat, tie: r.id);

typedef _Request = ({
  int rev,
  int? after,
  int number,
  Completer<MentionPage?> answer,
});

class _Core extends Staged implements MentionsCore {
  final counts = <int, Completer<int?>>{};
  final pages = <_Request>[];
  final closed = <int>[];

  @override
  Future<int?> unreadMentions(int revision) {
    final count = Completer<int?>();
    expectSync(counts.containsKey(revision), isFalse);
    counts[revision] = count;
    return count.future;
  }

  @override
  Future<MentionPage?> mentions(
    int revision,
    int number, {
    required bool open,
    int? after,
  }) {
    if (!open) {
      closed.add(number);
      return Future.value();
    }
    final answer = Completer<MentionPage?>();
    pages.add((rev: revision, after: after, number: number, answer: answer));
    return answer.future;
  }

  void answer(List<Row> rows, {bool more = false, bool incomplete = false}) {
    pages.last.answer.complete((
      hits: rows.map(_hit).toList(),
      more: more,
      incomplete: incomplete,
      replace: pages.last.after == null,
    ));
  }

  void frame(
    int n, {
    int? revision,
    int? history,
    int marks = 0,
    List<Row>? rows,
    String network = '9',
    bool denied = false,
  }) {
    final devices = [
      for (final (device, member, name) in [
        ('a', '1', 'Will'),
        ('b', '2', 'Mira'),
      ])
        NetworkDevice(
          id: device * 64,
          code: device * 8,
          member: member * 64,
          name: name,
          active: true,
          confirmed: true,
        ),
    ];
    out.add(
      Snapshot(
        rev: n,
        online: true,
        localEndpoint: 'a' * 64,
        networkId: network * 64,
        devices: devices,
        networkMembers: {for (final d in devices) d.id: d.member},
        networkNames: {
          for (final d in devices)
            d.id: NetworkName.fromJson({
              'account': d.member,
              'self_name': d.name,
            }),
        },
        defaultChat: _chat,
        chats: const [generalChannel],
        rows: rows ?? [_reply, _named],
        extensions: {
          'mention_revision': revision ?? n,
          'mention_history': history ?? n,
          'mention_marks': marks,
          if (denied) 'denied_chats': [_chat],
        },
      ),
    );
  }
}

void main() {
  for (final width in [1100, 320]) {
    testWidgets('Mentions, jump and Back at $width', (tester) async {
      await tester.runAsync(() async {
        await loadFontsForPictures();
        await loadPackedFonts();
      });
      final core = _Core();
      final store = await pumpApp(
        tester,
        core: core,
        size: Size(width.toDouble(), 800),
        wallClock: () => 1798430500000,
      );
      expect(core.counts, isEmpty);
      core.frame(1, revision: 42);
      await tester.pumpAndSettle();
      await tester.enterText(composer(_chat), 'unfinished');
      core.counts[42]!.complete(2);
      await tester.pumpAndSettle();
      if (width == 320) {
        await click(tester, find.byTooltip('Conversations'));
        await tester.pumpAndSettle();
      }
      expect(core.pages, isEmpty);
      final entry = byId('mentions');
      expect(tester.getSemantics(entry).label, 'Mentions, 2 unread');
      await tester.runAsync(() => picture(tester, 'mentions-entry-$width'));
      await click(tester, entry);
      expect(core.pages.single.rev, 42);
      core.answer([_named, _reply], more: true);
      await tester.pumpAndSettle();
      expect(store.state.conv(_chat).draft, 'unfinished');
      expect(store.state.unreadMentions, 2);
      expect(core.pages.last.after, core.pages.first.number);
      expect(find.text('Looking through older messages…'), findsOneWidget);
      final hit = byId('mention-message:$_chat:${_named.id}');
      final label = tester.getSemantics(hit).label;
      expect(label, contains('Mentioned you'));
      expect(label, contains('Mira'));
      expect(label, contains('seven'));
      expect(label, isNot(contains('Secret')));
      expect(find.textContaining('Secret', findRichText: true), findsNothing);
      expect(find.text('Replied to you'), findsOneWidget);
      if (width == 1100) {
        await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      } else {
        await click(tester, hit);
      }
      await tester.pumpAndSettle();
      expect(core.closed.single, greaterThan(core.pages.last.number));
      expect(store.state.mentionReturn?.target.id, _named.id);
      expect(store.state.conv(_chat).draft, 'unfinished');
      core.answer([_named]);
      core.frame(
        2,
        revision: 43,
        rows: [_reply, _message(1, '', deleted: true)],
      );
      await tester.pumpAndSettle();
      expect(find.text('This message was deleted.'), findsOneWidget);
      if (width == 320) {
        expect(find.byTooltip('Conversations'), findsOneWidget);
      }
      await tester.runAsync(() => picture(tester, 'mentions-back-$width'));
      await click(tester, find.byTooltip('Back to Mentions'));
      expect(core.pages.last.after, isNull);
      expect(core.pages.last.rev, 43);
      core.answer([_reply, _message(3, 'What time, @Will?')], more: true);
      await tester.pumpAndSettle();
      expect(hit, findsNothing);
      expect(find.text('This message was deleted.'), findsOneWidget);
      expect(find.text('Looking through older messages…'), findsOneWidget);
      await tester.runAsync(() => picture(tester, 'mentions-list-$width'));
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      expect(store.state.dialog, isNull);
      expect(core.closed, hasLength(2));
    });
  }

  testWidgets('Back remembers a later page across a failed read', (
    tester,
  ) async {
    final core = _Core();
    await pumpApp(tester, core: core);
    final earlier = _message(51, 'Earlier, @Will');
    core.frame(1, rows: [earlier]);
    await tester.pumpAndSettle();
    await click(tester, byId('mentions'));
    final first = [for (var n = 1; n <= 50; n++) _message(n, 'Hi @Will $n')];
    core.answer(first, more: true);
    await tester.pumpAndSettle();
    final scrollable = find.descendant(
      of: byId('dialog'),
      matching: find.byType(Scrollable),
    );
    final more = find.text('More');
    await click(tester, more);
    final last = core.pages.first.number;
    expect(core.pages.last.after, last);
    core.pages.last.answer.completeError(StateError('scripted read failure'));
    await tester.pumpAndSettle();
    final retry = find.text('Try again');
    await click(tester, retry);
    expect(core.pages.last.after, last);
    core.answer([earlier]);
    await tester.pumpAndSettle();
    final hit = byId('mention-message:$_chat:${earlier.id}');
    await tester.scrollUntilVisible(hit, 400, scrollable: scrollable);
    await tester.ensureVisible(hit);
    await tester.pumpAndSettle();
    final before = tester.getTopLeft(hit);
    await click(tester, hit);
    await tester.pumpAndSettle();
    await click(tester, find.byTooltip('Back to Mentions'));
    core.answer(first, more: true);
    await tester.pumpAndSettle();
    core.answer([earlier]);
    await tester.pumpAndSettle();
    expect(tester.getTopLeft(hit), before);
  });

  testWidgets('Mentions keeps the badge and the open page through arrivals', (
    tester,
  ) async {
    final core = _Core();
    final store = await pumpApp(tester, core: core);
    core.frame(1);
    core.counts[1]!.complete(1);
    await tester.pumpAndSettle();
    await click(tester, byId('mentions'));
    final first = [
      for (var i = 1; i <= 18; i++) _message(i * 2, 'Hi @Will $i'),
    ];
    core.answer(first, more: true);
    await tester.pumpAndSettle();
    final scrollable = find.descendant(
      of: byId('dialog'),
      matching: find.byType(Scrollable),
    );
    final hit = byId('mention-message:$_chat:${first[12].id}');
    await tester.scrollUntilVisible(hit, 200, scrollable: scrollable);
    await tester.ensureVisible(hit);
    await tester.pumpAndSettle();
    final at = tester.getTopLeft(hit);
    for (var n = 2; n <= 21; n++) {
      core.frame(n, history: 1);
      await tester.pump();
      expect(store.state.unreadMentions, 1);
      expect(tester.getTopLeft(hit), at);
      expect(core.pages, hasLength(2));
    }
    expect(core.counts.keys, [1, 2]);
    core.counts[2]!.complete(2);
    core.answer([]);
    await tester.pumpAndSettle();
    expect(store.state.unreadMentions, 2);
    expect(core.counts.keys, [1, 2, 21]);
    expect(find.text('Looking through older messages…'), findsNothing);
    expect(find.text('That is all.'), findsOneWidget);
    expect(tester.getTopLeft(hit), at);
    expect(core.pages.last.rev, 21);
    expect(core.pages.last.after, core.pages[1].number);
    core.counts[21]!.complete(3);
    final late = _message(7, 'Late @Will');
    core.answer([_named, late]);
    await tester.pumpAndSettle();
    final d = store.state.dialog;
    if (d is! MentionsDialog) fail('Mentions closed');
    expect(d.rows, [_named, ...first.take(3), late, ...first.skip(3)]);
    expect(d.more || d.reading, isFalse);
    expect(tester.getTopLeft(hit), at);
    expect(store.state.unreadMentions, 3);
    // Someone reacts, then edits. Hold each replacement for a frame.
    final rows = d.rows.toList();
    for (final n in [22, 23]) {
      rows[0] = _message(
        1,
        n == 22 ? _named.text : 'See you at eight, @Will.',
        reacted: true,
        edited: n == 23,
      );
      core.frame(n, rows: [_reply, rows.first]);
      await tester.pump();
      expect(tester.getTopLeft(hit), at);
      expect(core.pages.last.after, isNull);
      core.answer(rows);
      await tester.pumpAndSettle();
      expect(tester.getTopLeft(hit), at);
      final updated = store.state.dialog;
      if (updated is! MentionsDialog) fail('Mentions closed');
      expect(updated.rows.first, rows.first);
    }
    // A shorter replacement can arrive before the next paint.
    core.frame(24);
    core.answer([_reply]);
    await tester.pumpAndSettle();
    expect(hit, findsNothing);
    final remaining = byId('mention-message:$_chat:${_reply.id}');
    expect(remaining, findsOneWidget);
    core.frame(25, denied: true);
    expect(store.state.unreadMentions, isNull);
    final denied = store.state.dialog;
    if (denied is! MentionsDialog) fail('Mentions closed');
    expect(denied.rows, isEmpty);
    await tester.pumpAndSettle();
    expect(remaining, findsNothing);
  });

  testWidgets('Mentions at 99+ waits for changed marks or history', (
    tester,
  ) async {
    final core = _Core();
    final store = await pumpApp(tester, core: core);
    core.frame(1);
    core.counts[1]!.complete(100);
    await tester.pumpAndSettle();
    core.frame(2, history: 1);
    expect(core.counts.keys, [1]);
    core.frame(3, history: 1, marks: 1);
    core.counts[3]!.complete(null);
    await tester.pumpAndSettle();
    expect(store.state.unreadMentions, 100);
    core.frame(4, history: 1, marks: 1);
    core.counts[4]!.complete(100);
    await tester.pumpAndSettle();
    core.frame(5, history: 2, marks: 1);
    core.counts[5]!.complete(0);
    await tester.pumpAndSettle();
    expect(store.state.unreadMentions, 0);
  });

  testWidgets('late counts and pages cannot restore a stale preview', (
    tester,
  ) async {
    final core = _Core();
    final store = await pumpApp(tester, core: core);
    core.frame(1);
    core.frame(2);
    core.counts[2]!.complete(100);
    core.counts[1]!.complete(1);
    await tester.pumpAndSettle();
    final entry = byId('mentions');
    expect(tester.getSemantics(entry).label, 'Mentions, 99+ unread');
    await click(tester, byId('mentions'));
    core.answer([_named], more: true);
    await tester.pumpAndSettle();
    expect(store.state.dialog, isA<MentionsDialog>());
    final stale = core.pages.last;
    core.frame(3, rows: []);
    expect(store.state.unreadMentions, 100);
    expect(core.pages.last.after, isNull);
    expect(core.pages.last.rev, 3);
    stale.answer.complete((
      hits: [_hit(_named)],
      more: false,
      incomplete: false,
      replace: false,
    ));
    core.answer([], incomplete: true);
    await tester.pumpAndSettle();
    expect(find.textContaining('seven', findRichText: true), findsNothing);
    expect(find.text('Some messages are unavailable.'), findsOneWidget);
    expect(find.text('No mentions or replies yet.'), findsNothing);
    core.frame(4, rows: []);
    core.answer([]);
    await tester.pumpAndSettle();
    expect(find.text('No mentions or replies yet.'), findsOneWidget);
    core.frame(5, network: '8');
    await tester.pumpAndSettle();
    expect(store.state.dialog, isNull);
    expect(byId('mentions'), findsNothing);
  });
}
