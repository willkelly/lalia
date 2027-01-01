// What the window says: counts, labels, statuses and how much fits.

import 'package:flutter/material.dart' hide Badge, Row;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/pane.dart';
import 'package:lalia/ui/sidebar.dart' show Badge, markerLabel;
import 'package:lalia/ui/store.dart';

import 'support/app.dart';

/// Types [text] into [chat]'s composer and sends it; the new message's id.
Future<String> send(
  WidgetTester tester,
  Store store,
  String chat,
  String text,
) async {
  await tester.enterText(composer(chat), text);
  await tester.sendKeyEvent(LogicalKeyboardKey.enter);
  await tester.pump();
  final row = store.state.rowsOf(chat).last;
  expect(row.text, text);
  return row.id;
}

Finder badgeIn(String identifier) =>
    find.descendant(of: byId(identifier), matching: find.byType(Badge));

void main() {
  testWidgets('confirmations move to the menu while failures stay visible', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    store.dispatch(Inject(Command.online(true)));
    for (final id in ['first', 'second', 'third']) {
      store.dispatch(
        Inject(Command.submit(chat: '#general', id: id, text: id)),
      );
      store.dispatch(
        Inject(
          id == 'second'
              ? Command.timeout(chat: '#general', id: id, attempt: 1)
              : Command.receipt(chat: '#general', id: id, kind: 'peer'),
        ),
      );
    }
    say(store, '#general', 'reply', 'OK');
    await tester.pumpAndSettle();
    expect(byId('delivery:#general:first'), findsNothing);
    expect(
      textIn('delivery:#general:second', 'No confirmation'),
      findsOneWidget,
    );
    expect(find.text('Retry'), findsOneWidget);
    expect(byId('delivery:#general:third'), findsNothing);
    await tester.tap(byId('actions:#general:first'));
    await tester.pumpAndSettle();
    expect(find.text('Sent to a peer'), findsOneWidget);
  });

  testWidgets('a failed message brings a quiet channel back, and it stays', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    store.dispatch(Inject(Command.online(true)));
    store.dispatch(
      Inject(Command.submit(chat: '#woodworking', id: 'hidden', text: 'hi')),
    );
    store.dispatch(
      Inject(Command.timeout(chat: '#woodworking', id: 'hidden', attempt: 1)),
    );
    await tester.pump();
    expect(textIn('chat:#woodworking', '!'), findsOneWidget);
    expect(badgeIn('chat:#woodworking'), findsNothing);
    store.dispatch(
      Inject(Command.receipt(chat: '#woodworking', id: 'hidden', kind: 'peer')),
    );
    await tester.pump();
    expect(byId('chat:#woodworking'), findsOneWidget);
    expect(textIn('chat:#woodworking', '!'), findsNothing);
  });

  testWidgets('a chat shows "!" for a failed message, else a pencil for text', (
    tester,
  ) async {
    for (final failed in [false, true]) {
      for (final words in ['none', 'draft', 'edit', 'put aside']) {
        for (final active in [false, true]) {
          final store = await pumpApp(tester);
          void inject(Command command) => store.dispatch(Inject(command));
          inject(Command.online(true));
          store.dispatch(const SelectChat('#dev'));
          inject(Command.submit(chat: '#dev', id: 'mine', text: 'hi'));
          inject(
            failed
                ? Command.timeout(chat: '#dev', id: 'mine', attempt: 1)
                : Command.receipt(chat: '#dev', id: 'mine', kind: 'peer'),
          );
          await tester.pumpAndSettle();
          if (words == 'draft') {
            store.dispatch(const DraftChanged('#dev', 'later', 5, 5));
          } else if (words != 'none') {
            // This core of a test offers no editing.
            store.state.conv('#dev').editing = PostEdit(
              'mine',
              draft: (text: 'new', quote: null, base: 3, extent: 3),
              seen: 'another text',
            );
          }
          if (words == 'put aside') {
            store.dispatch(const CancelEdit('#dev'));
            expect(store.state.conv('#dev').copies, hasLength(1));
          }
          if (!active) store.dispatch(const SelectChat('#general'));
          await tester.pumpAndSettle();
          final reason = 'failed: $failed, words: $words, active: $active';
          final pencil = !failed && words != 'none' && !active;
          expect(
            textIn('chat:#dev', '!'),
            failed ? findsOneWidget : findsNothing,
            reason: reason,
          );
          expect(
            find.descendant(
              of: byId('chat:#dev'),
              matching: byHint('You have unsent text here'),
            ),
            pencil ? findsOneWidget : findsNothing,
            reason: reason,
          );
          expect(
            markerLabel(store.state, '#dev'),
            failed
                ? ', send needs attention'
                : pencil
                ? ', unsent text'
                : '',
            reason: reason,
          );
        }
      }
    }
  });

  testWidgets(
    'a long text that another device wrote leaves room for the chat',
    (tester) async {
      final store = await pumpApp(tester, size: const Size(900, 700));
      say(store, '#general', 'old', 'OK');
      await tester.pumpAndSettle();
      final long = [for (var i = 0; i < 400; i++) 'line $i'].join('\n');
      store.state.conv('#general').editing = PostEdit(
        'old',
        draft: (text: 'mine', quote: null, base: 4, extent: 4),
        seen: 'other',
        error: 'This message was edited in the meantime:\n$long',
      );
      store.dispatch(const FocusItem('#general'));
      await tester.pumpAndSettle();
      expect(tester.takeException(), isNull);
      final box = find.ancestor(
        of: byId('edit-error:#general'),
        matching: find.byType(SingleChildScrollView),
      );
      expect(tester.getSize(box.first).height, lessThan(700 / 4));
      expect(find.text('OK').hitTestable(), findsOneWidget);
      expect(composer('#general').hitTestable(), findsOneWidget);
      // Its end can be reached.
      final notice = find.textContaining('line 399');
      await tester.drag(box.first, const Offset(0, -20000));
      await tester.pumpAndSettle();
      expect(
        tester.getRect(notice).bottom,
        moreOrLessEquals(tester.getRect(box.first).bottom),
      );
    },
  );

  testWidgets('unread messages are counted wherever the conversation shows', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    store.dispatch(const SelectChat('#dev', beside: true));
    await tester.pump();
    expect(find.byType(Badge), findsNothing);

    say(store, '#general', 'g1', 'read as it arrives');
    say(store, '#music', 'm1', 'one');
    say(store, '#music', 'm2', 'two');
    for (var i = 0; i < 3; i++) {
      say(store, '#dev', 'd$i', 'dev $i');
    }
    await tester.pump();
    // In the sidebar, and in the header of the pane not in use.
    expect(textIn('chat:#music', '2'), findsOneWidget);
    expect(textIn('chat:#dev', '3'), findsOneWidget);
    expect(textIn('pane:#dev', '3'), findsOneWidget);
    expect(badgeIn('chat:#general'), findsNothing);
    expect(badgeIn('pane:#general'), findsNothing);
    expect(badgeIn('chat:#design'), findsNothing);

    await tester.tap(byHint('Overview'));
    await tester.pump();
    expect(textIn('overview:#dev', '3'), findsOneWidget);
    expect(badgeIn('overview:#general'), findsNothing);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pump();

    // Reading a conversation takes its count away.
    await tester.tap(pane('#dev'));
    await tester.pump();
    expect(badgeIn('chat:#dev'), findsNothing);
    expect(textIn('chat:#music', '2'), findsOneWidget);
    await tester.tap(byId('chat:#music'));
    await tester.pump();
    expect(find.byType(Badge), findsNothing);
  });

  testWidgets('Retry is offered only while a send has no confirmation', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    final retry = find.widgetWithText(TextButton, 'Retry');
    Row row(String id) => store.state.row('#general', id)!;
    void inject(Command c) => store.dispatch(Inject(c));

    final first = await send(tester, store, '#general', 'first');
    expect(row(first).status, 'queued');
    expect(retry, findsNothing);

    inject(Command.online(true));
    await tester.pump();
    expect(row(first).status, 'sending');
    expect(retry, findsNothing);

    inject(
      Command.timeout(chat: '#general', id: first, attempt: row(first).attempt),
    );
    await tester.pump();
    expect(row(first).status, 'unconfirmed');
    expect(
      textIn('delivery:#general:$first', 'No confirmation'),
      findsOneWidget,
    );
    expect(retry, findsOneWidget);

    inject(
      Command.reject(
        chat: '#general',
        id: first,
        attempt: row(first).attempt,
        reason: 'not a member',
      ),
    );
    await tester.pump();
    expect(row(first).status, 'rejected');
    expect(find.text('Not sent: not a member'), findsOneWidget);
    expect(retry, findsNothing);

    final second = await send(tester, store, '#general', 'second');
    inject(Command.receipt(chat: '#general', id: second, kind: 'peer'));
    await tester.pump();
    expect(row(second).status, 'sent');
    expect(retry, findsNothing);
  });

  testWidgets('peer reactions need support and a post that was not rejected', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    for (final (simulated, flag, status, enabled) in const [
      (false, null, 'sent', false),
      (false, false, 'sent', false),
      (false, true, 'queued', true),
      (false, true, 'rejected', false),
      (true, null, 'rejected', true),
    ]) {
      final row = Row(
        chat: '#general',
        id: 'm1',
        author: localMember,
        text: 'hello',
        status: status,
        reactions: const {
          '👍': Reaction(members: ['mira'], pending: false),
        },
      );
      store.dispatch(
        CoreSnapshot(
          Snapshot(
            rev: store.state.core.rev + 1,
            online: false,
            simulated: simulated,
            reactions: flag,
            chats: store.state.chats,
            rows: [row],
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(byId('sim:online'), simulated ? findsOneWidget : findsNothing);
      final chip = byId('reaction:#general:m1:👍');
      expect(
        tester.getSemantics(chip),
        isSemantics(isEnabled: enabled, hasTapAction: enabled),
      );
      await tester.tap(byId('actions:#general:m1'));
      await tester.pumpAndSettle();
      expect(find.text('Reply in #general'), findsOneWidget);
      expect(
        find.bySemanticsLabel('React 👍'),
        enabled ? findsOneWidget : findsNothing,
      );
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();

      // A menu could have opened before a rejection arrived.
      final change = step(
        store.state,
        const ToggleReaction('#general', 'm1', '👍'),
      );
      expect(
        change.effects.whereType<SendCommand>(),
        hasLength(enabled ? 1 : 0),
      );
    }
  });

  testWidgets('a reply quotes the person it answers', (tester) async {
    final store = await pumpApp(tester);
    await tester.tap(byId('chat:@mira'));
    await tester.pump();
    say(store, '@mira', 'd1', 'Need a lift?');
    await tester.pump();
    await tester.tap(byId('actions:@mira:d1'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Reply in @mira'));
    await tester.pumpAndSettle();
    final id = await send(tester, store, '@mira', 'Yes please');
    expect(store.state.row('@mira', id)?.reply, 'd1');
    expect(textIn('excerpt:@mira:$id', '↳ mira: Need a lift?'), findsOneWidget);
    expect(find.textContaining('↳'), findsOneWidget);
  });

  testWidgets('the title bar says what was refused, in the core\'s words', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    expect(textIn('status', 'Simulation · No chat peers'), findsOneWidget);
    store.dispatch(Inject(Command.retry(chat: '#nowhere', id: 'x')));
    await tester.pump();
    expect(store.state.lastError, 'unknown chat');
    expect(textIn('status', 'Refused: unknown chat'), findsOneWidget);
    // The next command that is accepted clears it.
    store.dispatch(Inject(Command.online(true)));
    await tester.pump();
    expect(textIn('status', 'Simulation · No chat peers'), findsOneWidget);
  });

  testWidgets('the title bar reports a problem nobody asked about', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    final core = store.state.core;
    store.dispatch(
      CoreSnapshot(
        Snapshot(
          rev: core.rev + 1,
          error: 'could not save',
          online: core.online,
          simulated: core.simulated,
          chats: core.chats,
          rows: core.rows,
        ),
      ),
    );
    await tester.pump();
    expect(textIn('status', 'Problem: could not save'), findsOneWidget);
  });

  testWidgets('the title bar says why Lalia stopped', (tester) async {
    final store = await pumpApp(tester);
    store.dispatch(Inject(Command.online(true)));
    // A refusal is still showing when the core goes away.
    store.dispatch(Inject(Command.retry(chat: '#nowhere', id: 'x')));
    store.dispatch(const CoreStopped('The core exited.'));
    await tester.pump();
    expect(textIn('status', 'Stopped'), findsOneWidget);
    // The line below the bar says it, and nothing says it again.
    expect(find.textContaining('The core exited.'), findsOneWidget);
    expect(textIn('core-stopped', 'The core exited.'), findsOneWidget);
    expect(textIn('presence', 'Chat offline'), findsOneWidget);
  });

  testWidgets('a successful query does not imply that saving recovered', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    void answer(int seq, {String? error, String? storage}) {
      store.dispatch(
        CoreSnapshot(
          Snapshot.fromJson({
            ...store.state.core.toJson(),
            'rev': store.state.core.rev + 1,
            'seq': seq,
            'error': error,
            'storage_error': storage,
          }),
        ),
      );
    }

    answer(2, error: 'disk full', storage: 'disk full');
    answer(3, storage: 'disk full');
    await tester.pump();
    expect(textIn('status', 'Problem: disk full'), findsOneWidget);
    answer(4);
    await tester.pump();
    expect(find.textContaining('disk full'), findsNothing);
  });

  for (final (width, panes) in const [(955.0, 1), (956.0, 2)]) {
    testWidgets('a window $width wide shows $panes of two open panes', (
      tester,
    ) async {
      final store = await pumpApp(tester, size: Size(width, 700));
      store.dispatch(const SelectChat('#dev', beside: true));
      await tester.pump();
      await tester.pump();
      expect(tester.takeException(), isNull);
      expect(store.state.items, hasLength(2));
      expect(find.byType(PaneView), findsNWidgets(panes));
      expect(store.state.narrow, panes == 1);
      // Wide enough for the sidebar to stay either way.
      expect(byId('sidebar'), findsOneWidget);
      expect(byHint('Conversations'), findsNothing);
    });
  }

  for (final (width, drawer) in const [(720.0, true), (721.0, false)]) {
    testWidgets('a window $width wide keeps the sidebar '
        '${drawer ? 'in a drawer' : 'in view'}', (tester) async {
      final store = await pumpApp(tester, size: Size(width, 700));
      await tester.pump();
      expect(tester.takeException(), isNull);
      expect(byId('sidebar'), drawer ? findsNothing : findsOneWidget);
      expect(byHint('Conversations'), drawer ? findsOneWidget : findsNothing);
      expect(store.state.drawerOpen, isFalse);
    });
  }

  testWidgets('Overview says that a draft exists and never what it says', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    store.dispatch(const SelectChat('#dev', beside: true));
    store.dispatch(const FocusItem('#dev'));
    await tester.pump();
    await tester.enterText(composer('#dev'), 'Ωmega secret');
    await tester.pump();
    expect(store.state.conv('#dev').draft, 'Ωmega secret');
    await tester.tap(byHint('Overview'));
    await tester.pump();
    expect(textIn('overview:#dev', 'Unsent draft'), findsOneWidget);
    expect(textIn('overview:#dev', 'No draft'), findsNothing);
    expect(textIn('overview:#general', 'Channel'), findsOneWidget);
    expect(textIn('overview:#general', 'Unsent draft'), findsNothing);
    final shown = [
      for (final t in tester.widgetList<Text>(
        find.descendant(of: byId('dialog'), matching: find.byType(Text)),
      ))
        t.data ?? '',
    ];
    expect(shown, isNotEmpty);
    expect(shown, everyElement(isNot(contains('Ω'))));
    expect(shown, everyElement(isNot(contains('secret'))));
  });

  testWidgets('the pill over old messages counts what is new below', (
    tester,
  ) async {
    final store = await pumpApp(tester, size: const Size(1280, 500));
    for (var i = 0; i < 40; i++) {
      say(store, '#general', 'h$i', 'line $i');
    }
    await tester.pumpAndSettle();
    expect(byId('latest:#general'), findsNothing);

    await tester.drag(find.text('line 39'), const Offset(0, 300));
    await tester.pumpAndSettle();
    expect(textIn('latest:#general', 'Jump to latest'), findsOneWidget);
    say(store, '#general', 'n1', 'new one');
    await tester.pump();
    expect(textIn('latest:#general', '1 new message'), findsOneWidget);
    say(store, '#general', 'n2', 'new two');
    await tester.pump();
    expect(textIn('latest:#general', '2 new messages'), findsOneWidget);
    expect(find.text('new two').hitTestable(), findsNothing);

    await tester.tap(byId('latest:#general'));
    await tester.pumpAndSettle();
    expect(byId('latest:#general'), findsNothing);
    expect(find.text('new two').hitTestable(), findsOneWidget);
    expect(store.state.conv('#general').unread, 0);

    // With nothing new it still leads back to the end.
    await tester.drag(find.text('new two'), const Offset(0, 300));
    await tester.pumpAndSettle();
    expect(find.text('new two').hitTestable(), findsNothing);
    await tester.tap(find.text('Jump to latest'));
    await tester.pumpAndSettle();
    expect(byId('latest:#general'), findsNothing);
    expect(find.text('new two').hitTestable(), findsOneWidget);
  });

  testWidgets('the way to the newest message covers no line, also in a low '
      'window', (tester) async {
    tester.platformDispatcher.textScaleFactorTestValue = 2;
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    final store = await pumpApp(tester, size: const Size(320, 480));
    for (var i = 0; i < 20; i++) {
      say(store, '#general', 'h$i', 'line $i');
    }
    await tester.pumpAndSettle();
    await tester.drag(find.byType(Log), const Offset(0, 200));
    await tester.pumpAndSettle();
    final way = byId('latest:#general');
    expect(
      tester.getRect(find.byType(Log)).bottom,
      lessThanOrEqualTo(tester.getRect(way).top),
    );
    expect(textIn('latest:#general', 'Jump to latest'), findsOneWidget);
    await tester.tap(way);
    await tester.pumpAndSettle();
    expect(way, findsNothing);
    expect(find.text('line 19').hitTestable(), findsOneWidget);
  });

  testWidgets('a message says how far it has got, step by step', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    await tester.tap(byId('chat:@mira'));
    await tester.pump();
    final id = await send(tester, store, '@mira', 'on my way');
    Row row() => store.state.row('@mira', id)!;

    Future<void> shows(String label, [Command? after]) async {
      if (after != null) store.dispatch(Inject(after));
      await tester.pump();
      final all = find.descendant(
        of: byId('delivery:@mira:$id'),
        matching: find.byType(Text),
      );
      expect(
        tester.widget<Text>(all).data,
        label,
        reason: 'status ${row().status}, attempt ${row().attempt}',
      );
    }

    Command receipt(String kind) =>
        Command.receipt(chat: '@mira', id: id, kind: kind);

    await shows('Queued on this device');
    await shows('Sending…', Command.online(true));
    await shows(
      'No confirmation',
      Command.timeout(chat: '@mira', id: id, attempt: row().attempt),
    );
    await tester.tap(find.widgetWithText(TextButton, 'Retry'));
    await shows('Retrying…');
    for (final (kind, label) in [
      ('peer', 'Sent to a peer'),
      ('history', 'Retained'),
      ('device', 'Delivered to device'),
    ]) {
      store.dispatch(Inject(receipt(kind)));
      await tester.pumpAndSettle();
      expect(byId('delivery:@mira:$id'), findsNothing);
      await tester.tap(byId('actions:@mira:$id'));
      await tester.pumpAndSettle();
      expect(find.text(label), findsOneWidget);
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
    }
  });
}
