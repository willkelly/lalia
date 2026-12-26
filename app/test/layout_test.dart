// What fits, and what follows the reader, in small and changing windows.

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/pane.dart';

import 'support/app.dart';

Finder line(String chat, String id) => find.byKey(ValueKey('msg:$chat:$id'));

void main() {
  testWidgets('Overview fits a phone with every marker showing', (
    tester,
  ) async {
    final store = await pumpApp(tester, size: const Size(320, 640));
    store.dispatch(const SelectChat('#dev', beside: true));
    store.dispatch(const DraftChanged('#dev', 'half a thought', 14, 14));
    for (var i = 0; i < 121; i++) {
      say(store, '#dev', 'm$i', 'line $i');
    }
    await tester.pump();
    expect(store.state.conv('#dev').unread, 121);
    store.dispatch(const OpenOverview());
    await tester.pump();
    expect(tester.takeException(), isNull);
    expect(
      tester.getSemantics(byId('overview:#dev')).label,
      '#dev, Unsent draft, unsent text, 121 unread',
    );
    // What the draft says stays private.
    expect(find.textContaining('half a thought'), findsNothing);
  });

  testWidgets('a phone wide pane still says which conversation it is', (
    tester,
  ) async {
    final store = await pumpApp(tester, size: const Size(320, 640));
    store.dispatch(const SelectChat('#dev', beside: true));
    await tester.pump();
    await tester.pump();
    expect(tester.takeException(), isNull);
    final chat = store.state.activeChat!;
    final title = find.descendant(
      of: find.byKey(ValueKey('pane:$chat')),
      matching: find.text(chat),
    );
    expect(tester.getSize(title.first).width, greaterThan(60));
    final input = find.descendant(
      of: composer(chat),
      matching: find.byType(EditableText),
    );
    expect(tester.getSize(input).width, greaterThan(120));
  });

  testWidgets('a reply excerpt jumps to the message it answers', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    for (var i = 0; i < 60; i++) {
      say(store, '#general', 'm$i', 'line $i');
    }
    say(store, '#general', 'answer', 'about the first', reply: 'm0');
    await tester.pump();
    await tester.pump();
    expect(line('#general', 'm0'), findsNothing);
    await tester.tap(byId('excerpt:#general:answer'));
    await tester.pump();
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 300));
    final log = tester.getRect(find.byType(Log));
    final original = tester.getRect(line('#general', 'm0'));
    expect(log.contains(original.topLeft), isTrue);
    expect(log.contains(original.bottomRight), isTrue);
    expect(store.state.conv('#general').atEnd, isFalse);
  });

  testWidgets('an excerpt finds its message among rows of every height', (
    tester,
  ) async {
    final store = await pumpApp(tester, size: const Size(700, 500));
    // Tall rows first, short rows after: an estimate by position lands
    // far from the target.
    for (var i = 0; i < 30; i++) {
      say(store, '#general', 't$i', 'tall $i ${'word ' * 400}');
    }
    for (var i = 0; i < 300; i++) {
      say(store, '#general', 's$i', 'short $i');
    }
    for (final target in ['t3', 't29', 's0', 's150']) {
      say(store, '#general', 'to-$target', 'about that', reply: target);
      store.dispatch(const JumpToLatest('#general'));
      await tester.pumpAndSettle();
      await tester.tap(byId('excerpt:#general:to-$target'));
      await tester.pumpAndSettle();
      final log = tester.getRect(find.byType(Log));
      expect(line('#general', target), findsOneWidget, reason: target);
      final row = tester.getRect(line('#general', target));
      expect(row.overlaps(log), isTrue, reason: target);
    }
  });

  testWidgets('asking for the latest line wins over a jump in progress', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    for (var i = 0; i < 80; i++) {
      say(store, '#general', 'm$i', i < 20 ? 'long\n' * 8 : 'line $i');
    }
    say(store, '#general', 'answer', 'about 30', reply: 'm30');
    await tester.pumpAndSettle();
    await tester.tap(byId('excerpt:#general:answer'));
    await tester.pump();
    expect(store.state.conv('#general').atEnd, isFalse);
    await tester.tap(byId('latest:#general'));
    await tester.pumpAndSettle();
    expect(store.state.conv('#general').atEnd, isTrue);
    final log = tester.getRect(find.byType(Log));
    final last = tester.getRect(line('#general', 'answer'));
    expect(last.overlaps(log), isTrue);
  });

  testWidgets('growing the window to the end counts as reading to it', (
    tester,
  ) async {
    final store = await pumpApp(tester, size: const Size(1000, 360));
    for (var i = 0; i < 12; i++) {
      say(store, '#general', 'm$i', 'line $i');
    }
    await tester.pump();
    await tester.pump();
    await tester.drag(find.byType(Log), const Offset(0, 200));
    await tester.pump();
    expect(store.state.conv('#general').atEnd, isFalse);
    say(store, '#general', 'late', 'did you see this');
    await tester.pump();
    expect(store.state.conv('#general').unread, 1);
    tester.view.physicalSize = const Size(1000, 1400);
    await tester.pump();
    await tester.pump();
    await tester.pump();
    expect(find.text('did you see this').hitTestable(), findsOneWidget);
    expect(store.state.conv('#general').atEnd, isTrue);
    expect(store.state.conv('#general').unread, 0);
  });

  testWidgets('a tap hands only the address to the browser', (tester) async {
    final launched = <Uri>[];
    final store = await pumpApp(
      tester,
      launch: (uri) async {
        launched.add(uri);
        return true;
      },
    );
    say(
      store,
      '#general',
      'm1',
      'see "https://example.org/a" or (https://example.org/b). '
          'HTTPS://EXAMPLE.ORG/C! https://example.org/wiki/Test_(foo), '
          '(https://example.org/wiki/Test_(bar)).',
    );
    await tester.pump();
    for (final url in [
      'https://example.org/a',
      'https://example.org/b',
      'HTTPS://EXAMPLE.ORG/C',
      'https://example.org/wiki/Test_(foo)',
      'https://example.org/wiki/Test_(bar)',
    ]) {
      expect(find.text(url), findsOneWidget, reason: url);
    }
    expect(launched, isEmpty);
    await tester.tap(find.text('https://example.org/b'));
    await tester.pump();
    expect(launched, [Uri.parse('https://example.org/b')]);
    expect(store.state.dialog, isNull);
  });

  testWidgets('a failed launch leaves the address available to copy', (
    tester,
  ) async {
    final store = await pumpApp(tester, launch: (_) async => false);
    say(store, '#general', 'm1', 'https://example.org/b');
    await tester.pump();
    await tester.tap(find.text('https://example.org/b'));
    await tester.pump();
    expect(
      store.state.dialog,
      isA<LinkDialog>().having((d) => d.url, 'url', 'https://example.org/b'),
    );
    expect(find.byType(SelectableText), findsOneWidget);
  });

  testWidgets('a long reaction from the core fits its chip', (tester) async {
    final store = await pumpApp(tester, size: const Size(360, 640));
    say(store, '#general', 'm1', 'hello');
    store.dispatch(
      Inject(
        Command.reacted(
          chat: '#general',
          msg: 'm1',
          emoji: 'a very long reaction name ' * 3,
          want: true,
          opid: 'o1',
          member: 'mira',
        ),
      ),
    );
    await tester.pump();
    expect(store.state.rowsOf('#general').single.reactions, hasLength(1));
    expect(tester.takeException(), isNull);
  });
}
