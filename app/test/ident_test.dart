// Every name on screen means one thing, whatever the ids look like.
// Ids are opaque: a message from a peer is `endpoint:id`, and nothing
// stops a chat id from holding a colon or a percent sign.

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/model.dart';

import 'support/app.dart';
import 'support/hegel.dart';

Chat channel(String id) => Chat(id: id, name: id, kind: 'channel');

/// The names that more than one thing on screen answers to.
List<String> sharedIds(WidgetTester tester) {
  final seen = <String>{};
  return [
    for (final id in exposedIds(tester))
      if (!seen.add(id)) id,
  ];
}

void main() {
  test('ordinary ids are spelled as they are', () {
    expect(ident('pane', '#general'), 'pane:#general');
    expect(ident('msg', '@mira', 'm1'), 'msg:@mira:m1');
    expect(ident('reaction', '#dev', 'm1', '❤️'), 'reaction:#dev:m1:❤️');
  });

  property('different ids never share a name, and equal ids always do', (tc) {
    // The same characters cut into ids at different colons, which is
    // what runs together when ids are simply joined.
    final words = tc.draw(
      lists(
        sampled(const ['', 'a', '%', '3A', '25', '%3A', '%25']),
        minSize: 1,
        maxSize: 5,
      ),
    );
    List<String> ids() {
      final parts = [words.first];
      for (final word in words.skip(1)) {
        if (parts.length < 3 && tc.draw(booleans())) {
          parts.add(word);
        } else {
          parts.last = '${parts.last}:$word';
        }
      }
      return parts;
    }

    // And an id against the spelling another id is given.
    List<String> respelled(List<String> ids) => [
      for (final id in ids)
        switch (tc.draw(integers(min: 0, max: 2))) {
          0 => id,
          1 => id.replaceAll(':', '%3A'),
          _ => id.replaceAll('%', '%25'),
        },
    ];
    String name(List<String> p) => switch (p) {
      [final a] => ident('k', a),
      [final a, final b] => ident('k', a, b),
      [final a, final b, final c] => ident('k', a, b, c),
      _ => fail('$p'),
    };
    final p = ids();
    for (final q in [ids(), respelled(p)]) {
      expect(name(p) == name(q), listEquals(p, q), reason: '$p and $q');
    }
  });

  testWidgets('two chats whose ids and message ids run together stay apart', (
    tester,
  ) async {
    // Message `b:c` in chat `a`, and message `c` in chat `a:b`.
    final store = await pumpApp(tester, chats: [channel('a'), channel('a:b')]);
    store.dispatch(const SelectChat('a'));
    store.dispatch(const SelectChat('a:b', beside: true));
    say(store, 'a', 'b:c', 'first');
    say(store, 'a:b', 'c', 'second');
    await tester.pump();
    expect(tester.takeException(), isNull);
    checkScreen(tester, store.state, 'both open');
    expect(sharedIds(tester), isEmpty);

    Finder said(String chat, String id, String text) => find.descendant(
      of: byId(ident('msg', chat, id)),
      matching: find.textContaining(text, findRichText: true),
    );
    expect(said('a', 'b:c', 'first'), findsOneWidget);
    expect(said('a', 'b:c', 'second'), findsNothing);
    expect(said('a:b', 'c', 'second'), findsOneWidget);
    expect(said('a:b', 'c', 'first'), findsNothing);
    // Each line is inside its own conversation.
    for (final (chat, id) in [('a', 'b:c'), ('a:b', 'c')]) {
      expect(
        find.descendant(
          of: byId(ident('pane', chat)),
          matching: byId(ident('msg', chat, id)),
        ),
        findsOneWidget,
      );
    }
    expect(
      find.descendant(
        of: byId(ident('pane', 'a')),
        matching: byId(ident('msg', 'a:b', 'c')),
      ),
      findsNothing,
    );
  });

  testWidgets('a reaction chip is the one on its own message', (tester) async {
    // `c:d` on message `b`, and `d` on message `b:c`, in one chat.
    final store = await pumpApp(tester, chats: [channel('a')]);
    store.dispatch(const SelectChat('a'));
    say(store, 'a', 'b', 'first');
    say(store, 'a', 'b:c', 'second');
    for (final (msg, emoji) in [('b', 'c:d'), ('b:c', 'd')]) {
      store.dispatch(
        Inject(
          Command.reacted(
            chat: 'a',
            msg: msg,
            emoji: emoji,
            member: 'mira',
            want: true,
            opid: 'r-$msg',
          ),
        ),
      );
    }
    await tester.pump();
    expect(sharedIds(tester), isEmpty);

    await tester.tap(byId(ident('reaction', 'a', 'b', 'c:d')));
    await tester.pump();
    final rows = {for (final r in store.state.rowsOf('a')) r.id: r};
    expect(rows['b']!.reactions['c:d']!.mine, isTrue);
    expect(rows['b:c']!.reactions['d']!.mine, isFalse);
    expect(tester.takeException(), isNull);
  });

  testWidgets('a chat called query is not the search field', (tester) async {
    final store = await pumpApp(
      tester,
      chats: [channel('query'), channel('100%'), channel('100%25')],
    );
    await click(tester, byId(ident('destination', 'query')));
    expect(store.state.dialog, isA<PickerDialog>());
    expect(sharedIds(tester), isEmpty);
    expect(byId('picker-query'), findsOneWidget);
    expect(byId(ident('picker', 'query')), findsOneWidget);
    expect(
      find.descendant(
        of: byId('picker-query'),
        matching: find.byType(TextField),
      ),
      findsOneWidget,
    );
    await click(tester, byId(ident('picker', '100%')));
    expect(store.state.activeChat, '100%');
    checkScreen(tester, store.state, 'picked 100%');
    await click(tester, byId(ident('destination', '100%')));
    await click(tester, byId(ident('picker', '100%25')));
    expect(store.state.activeChat, '100%25');
    checkScreen(tester, store.state, 'picked 100%25');
  });

  testWidgets('the simulator counts outgoing text across hidden chats', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    expect(byId('outgoing:0'), findsOneWidget);
    for (final n in [1, 2]) {
      store.dispatch(const SelectChat('#dev'));
      store.dispatch(const DraftChanged('#dev', '/msg mira hello', 15, 15));
      store.dispatch(const Submit('#dev'));
      await tester.pumpAndSettle();
      expect(store.state.activeChat, '@mira');
      store.dispatch(const SelectChat('#dev'));
      await tester.pumpAndSettle();
      expect(byId('outgoing:$n:@mira'), findsOneWidget);
    }
    for (final action in ['two', 'file-share', 'online', 'confirm']) {
      final button = byId('sim:$action');
      await tester.ensureVisible(button);
      await tester.pumpAndSettle();
      await click(tester, button);
      expect(byId('outgoing:2:@mira'), findsOneWidget, reason: action);
    }
    store.dispatch(const DraftChanged('#dev', 'hello', 5, 5));
    store.dispatch(const Submit('#dev'));
    await tester.pumpAndSettle();
    expect(byId('outgoing:3:#dev'), findsOneWidget);
  });
}
