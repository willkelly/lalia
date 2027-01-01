// The sidebar: what each row says and where, at every width the window
// gives it.

import 'dart:ui' show Tristate;

import 'package:flutter/material.dart' hide Badge, Row;
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/sidebar.dart';
import 'package:lalia/ui/store.dart';
import 'package:lalia/ui/theme.dart';

import 'support/app.dart';
import 'support/crowded.dart';
import 'support/hegel.dart';

/// Window sizes: the drawer on a phone and at its widest, then windows
/// that give the sidebar its narrowest, an in-between and its widest.
const sizes = [
  Size(320, 640),
  Size(720, 600),
  Size(721, 600),
  Size(1200, 700),
  Size(1600, 900),
];

/// Whether a window this wide keeps the sidebar in a drawer.
bool drawerAt(Size size) => size.width <= 720;

const channelNames = [
  '#a',
  '#general',
  '#dev',
  '#music',
  '#a-channel-with-a-name-far-too-long-for-any-sidebar',
  '#日本語のとても長いチャンネルの名前です',
  '#x y',
];
const people = ['mira', 'noah', 'a-person-with-a-very-long-name-indeed', 'kai'];

/// The number as a row writes it, restated here: two digits.
String shown(int n) => n < 10 ? '0$n' : '$n';

/// What a row is called by, with its markers in words, as the README
/// promises assistive tools.
String label(
  String name, {
  bool flagged = false,
  bool waiting = false,
  int unread = 0,
}) =>
    '$name${flagged ? ', send needs attention' : ''}'
    '${waiting ? ', unsent text' : ''}${unread > 0 ? ', $unread unread' : ''}';

/// Opens the drawer where the window keeps the sidebar in one.
Future<void> showSidebar(WidgetTester tester, Store store, Size size) async {
  if (drawerAt(size)) store.dispatch(const DrawerChanged(true));
  await tester.pump();
  await tester.pump();
}

Rect rectOf(WidgetTester tester, Finder f) => tester.getRect(f);

/// The mark called [name] in the row [identifier].  A row speaks for its
/// marks in its own label, so they are found as drawn, by the name each
/// would be read out with on its own.
Finder markIn(String identifier, String name) => find.descendant(
  of: byId(identifier),
  matching: find.byWidgetPredicate(
    (w) =>
        (w is Icon && w.semanticLabel == name) ||
        (w is Text && w.semanticsLabel == name),
  ),
);

/// Leaves [chat] with a send that got no confirmation.
void failSend(Store store, String chat, String id) {
  store.dispatch(Inject(Command.online(true)));
  store.dispatch(Inject(Command.submit(chat: chat, id: id, text: 'hello')));
  store.dispatch(Inject(Command.timeout(chat: chat, id: id, attempt: 1)));
}

void main() {
  testWidgets('a row reads number, name, marks, with the count at its right '
      'edge, whatever the names, the marks and the width', (tester) async {
    final handle = tester.ensureSemantics();
    var run = 0;
    await checkProperty((tc) async {
      // The sidebar alone, at its narrowest, an in-between and its
      // widest, with one channel more than it shows at once.
      final size = Size(tc.draw(sampled(const [320.0, 1200.0, 1600.0])), 600);
      final channels = tc.draw(integers(min: 1, max: 7));
      final dms = tc.draw(integers(min: 0, max: 2));
      final chats = [
        for (var i = 0; i < channels; i++)
          Chat(
            id: '#c$i',
            name: tc.draw(sampled(channelNames)),
            kind: 'channel',
            newestMessage: i < 6 ? null : longAgo,
          ),
        for (var i = 0; i < dms; i++)
          Chat(id: '@d$i', name: '@${tc.draw(sampled(people))}', kind: 'dm'),
      ];
      tester.view.devicePixelRatio = 1;
      tester.view.physicalSize = size;
      final store = Store(ReferenceCore(chats: chats), clientId: 't');
      await tester.pumpWidget(
        MaterialApp(
          key: ValueKey(run++),
          theme: Look.standard.theme(),
          home: Material(
            child: Align(
              alignment: Alignment.centerLeft,
              child: ListenableBuilder(
                listenable: store,
                builder: (context, _) => Sidebar(store: store),
              ),
            ),
          ),
        ),
      );
      try {
        // The first conversation is open and being read; the others can
        // each have every mark.
        final unread = <String, int>{};
        final drafts = <String>{};
        final flagged = <String>{};
        for (final c in chats.skip(1)) {
          final n = tc.draw(sampled(const [0, 0, 1, 10]));
          for (var i = 0; i < n; i++) {
            say(store, c.id, 'in$i', 'line $i');
          }
          if (n > 0) unread[c.id] = n;
          if (tc.draw(booleans())) {
            store.dispatch(DraftChanged(c.id, 'half a thought', 0, 0));
            drafts.add(c.id);
          }
          if (tc.draw(booleans(p: 0.3))) {
            failSend(store, c.id, 'out');
            flagged.add(c.id);
          }
        }
        final expanded = tc.draw(booleans());
        if (expanded) store.dispatch(const ToggleGroup(archived: false));
        await tester.pump();
        await tester.pump();
        final why =
            '$size, ${[for (final c in chats) c.name]}, '
            'unread $unread, drafts $drafts, flagged $flagged';
        expect(tester.takeException(), isNull, reason: why);
        expect(crowded(tester), isEmpty, reason: why);

        final sidebar = rectOf(tester, byId('sidebar'));
        expect(sidebar.width, inInclusiveRange(216, 276), reason: why);
        expect(sidebar.right, lessThanOrEqualTo(size.width), reason: why);

        // The number is the place in the list as it stands. Those without
        // a row come after the last one.
        bool back(String id) =>
            flagged.contains(id) ||
            drafts.contains(id) ||
            unread.containsKey(id);
        final ids = [for (final c in chats) c.id];
        final folded = [
          for (final id in ids.take(channels).skip(6))
            if (!back(id)) id,
        ];
        final order = [
          ...ids.take(channels).where((id) => !folded.contains(id)),
          if (expanded) ...folded,
          ...ids.skip(channels),
          if (!expanded) ...folded,
        ];
        for (final c in chats) {
          final id = 'chat:${c.id}';
          final number = order.indexOf(c.id) + 1;
          if (!expanded && folded.contains(c.id)) {
            expect(byId(id), findsNothing, reason: '$id: $why');
            continue;
          }
          final because = '$id: $why';
          final row = rectOf(tester, byId(id));
          final name = c.isDm ? c.name.substring(1) : c.name;
          final shortcut = textIn(id, shown(number)).first;
          final leading = rectOf(tester, shortcut);
          expect(
            tester.widget<Text>(shortcut).style!.color,
            c.isDm ? Look.standard.dmNumber : isNot(Look.standard.dmNumber),
            reason: because,
          );
          final nameBox = rectOf(tester, textIn(id, name));
          expect(row.left, greaterThanOrEqualTo(sidebar.left), reason: because);
          expect(row.right, lessThanOrEqualTo(sidebar.right), reason: because);
          expect(leading.left, greaterThanOrEqualTo(row.left), reason: because);
          expect(leading.right, lessThan(nameBox.left), reason: because);
          expect(nameBox.right, lessThanOrEqualTo(row.right), reason: because);
          // A name keeps room to be recognised by.
          expect(nameBox.width, greaterThan(40), reason: because);
          var edge = row.right;
          final count = unread[c.id];
          if (count == null) {
            expect(
              find.descendant(
                of: byId(id),
                matching: find.textContaining(RegExp(r'^\d+$')),
              ),
              findsOneWidget,
              reason: 'one shortcut per conversation: $because',
            );
          } else {
            final countBox = rectOf(
              tester,
              textIn(id, c.isDm ? '@$count' : '$count').last,
            );
            expect(
              countBox.left,
              greaterThanOrEqualTo(nameBox.right),
              reason: because,
            );
            expect(
              countBox.right,
              lessThanOrEqualTo(row.right),
              reason: because,
            );
            expect(
              row.right - countBox.right,
              lessThanOrEqualTo(16),
              reason: because,
            );
            edge = countBox.left;
          }
          // A message that was not sent matters more than waiting words.
          final waiting = drafts.contains(c.id) && !flagged.contains(c.id);
          final pencil = markIn(id, 'unsent text');
          final failed = markIn(id, 'send needs attention');
          expect(
            pencil,
            waiting ? findsOneWidget : findsNothing,
            reason: because,
          );
          expect(
            failed,
            flagged.contains(c.id) ? findsOneWidget : findsNothing,
            reason: because,
          );
          // Marks sit between the name and the count, in a fixed order.
          for (final mark in [
            pencil,
            failed,
          ].where((f) => f.evaluate().isNotEmpty)) {
            final box = rectOf(tester, mark);
            expect(
              box.left,
              greaterThanOrEqualTo(nameBox.right),
              reason: because,
            );
            expect(box.right, lessThanOrEqualTo(edge), reason: because);
            edge = box.left;
          }
          final node = tester.getSemantics(byId(id));
          expect(
            node.label,
            label(
              c.name,
              flagged: flagged.contains(c.id),
              waiting: waiting,
              unread: count ?? 0,
            ),
            reason: because,
          );
          expect(
            node,
            isSemantics(isButton: true, isSelected: c.id == chats.first.id),
            reason: because,
          );
        }
      } finally {
        await tester.pumpWidget(const SizedBox());
        store.dispose();
      }
    }, testCases: 60);
    tester.view.reset();
    handle.dispose();
  });

  testWidgets('a long name ends in an ellipsis and leaves the count in place', (
    tester,
  ) async {
    const long = '#a-channel-with-a-name-far-too-long-for-any-sidebar';
    final store = await pumpApp(
      tester,
      size: const Size(721, 600),
      chats: const [
        Chat(id: '#general', name: '#general', kind: 'channel'),
        Chat(id: '#short', name: '#short', kind: 'channel'),
        Chat(id: '#long', name: long, kind: 'channel'),
      ],
    );
    for (final chat in ['#short', '#long']) {
      for (var i = 0; i < 12; i++) {
        say(store, chat, 'm$i', 'line $i');
      }
    }
    await tester.pump();
    expect(tester.takeException(), isNull);
    final name = tester.widget<Text>(textIn('chat:#long', long));
    expect(name.overflow, TextOverflow.ellipsis);
    expect(name.maxLines, 1);
    // The whole name is wider than the row, so it was cut; the row is
    // as high as any other, and both counts end at the same place.
    double natural(Text text) {
      final painter = TextPainter(
        text: TextSpan(text: text.data, style: text.style),
        textDirection: TextDirection.ltr,
      )..layout();
      addTearDown(painter.dispose);
      return painter.width;
    }

    final row = tester.getRect(byId('chat:#long'));
    expect(natural(name), greaterThan(row.width));
    expect(
      tester.getSize(textIn('chat:#long', long)).width,
      lessThan(row.width),
    );
    expect(
      tester.getSize(byId('chat:#long')),
      tester.getSize(byId('chat:#short')),
    );
    expect(
      tester.getRect(textIn('chat:#long', '12')).right,
      tester.getRect(textIn('chat:#short', '12')).right,
    );
    // A name that fits is shown whole.
    final short = textIn('chat:#short', '#short');
    expect(
      tester.getSize(short).width,
      greaterThanOrEqualTo(natural(tester.widget<Text>(short))),
    );
  });

  testWidgets('groups have uppercase headings, and only groups with rows', (
    tester,
  ) async {
    final handle = tester.ensureSemantics();
    await pumpApp(tester);
    Finder inSidebar(String text) => textIn('sidebar', text);
    expect(inSidebar('Channels'), findsNothing);
    expect(inSidebar('CHANNELS'), findsOneWidget);
    expect(inSidebar('DIRECT MESSAGES'), findsOneWidget);
    for (final heading in ['CHANNELS', 'DIRECT MESSAGES']) {
      expect(
        tester.getSemantics(inSidebar(heading)),
        isSemantics(isHeader: true, label: heading),
      );
    }
    // In reading order: the field, then each group.
    final tops = [
      for (final t in ['Search', 'CHANNELS'])
        tester.getTopLeft(inSidebar(t)).dy,
      tester.getTopLeft(byId('chat:#general')).dy,
      tester.getTopLeft(byId('quiet')).dy,
      tester.getTopLeft(inSidebar('DIRECT MESSAGES')).dy,
      tester.getTopLeft(byId('chat:@mira')).dy,
    ];
    expect(tops, orderedEquals([...tops]..sort()));
    expect(tops.toSet().length, tops.length);
    // Nothing is invented: no group for what the directory lacks.
    for (final absent in ['PROJECTS', 'VOICE', 'DIRECT', 'New message…']) {
      expect(find.text(absent), findsNothing, reason: absent);
    }
    handle.dispose();
  });

  testWidgets('a directory without direct messages has no heading for them', (
    tester,
  ) async {
    await pumpApp(
      tester,
      chats: const [Chat(id: '#dev', name: '#dev', kind: 'channel')],
    );
    expect(textIn('sidebar', 'CHANNELS'), findsOneWidget);
    expect(find.text('DIRECT MESSAGES'), findsNothing);
    expect(byId('quiet'), findsNothing);
    expect(byId('archived'), findsNothing);
    expect(byId('chat:#dev'), findsOneWidget);
  });

  for (final n in [0, 1, 2]) {
    testWidgets('$n damaged private chats are counted, without a name', (
      tester,
    ) async {
      final store = await pumpApp(
        tester,
        chats: const [Chat(id: '#dev', name: '#dev', kind: 'channel')],
      );
      store.dispatch(
        CoreSnapshot(
          Snapshot(
            rev: store.state.core.rev + 1,
            online: true,
            chats: const [Chat(id: '#dev', name: '#dev', kind: 'channel')],
            rows: const [],
            extensions: {if (n > 0) 'damaged_chats': n},
          ),
        ),
      );
      await tester.pump();
      final said = switch (n) {
        1 => '1 private chat is damaged',
        _ => '$n private chats are damaged',
      };
      final once = n == 0 ? findsNothing : findsOneWidget;
      expect(find.textContaining(said), once);
      expect(find.text('DIRECT MESSAGES'), once);
    });
  }

  testWidgets('exactly the active conversation is marked selected', (
    tester,
  ) async {
    final handle = tester.ensureSemantics();
    final store = await pumpApp(tester);
    List<String> selected() => [
      for (final c in store.state.chats)
        if (byId('chat:${c.id}').evaluate().isNotEmpty &&
            tester
                    .getSemantics(byId('chat:${c.id}'))
                    .flagsCollection
                    .isSelected ==
                Tristate.isTrue)
          c.id,
    ];
    expect(selected(), ['#general']);
    await tester.tap(byId('chat:@mira'));
    await tester.pump();
    expect(selected(), ['@mira']);
    // A second pane opens beside without taking over, and choosing its
    // row moves the selection: one row at a time, never both.
    store.dispatch(const SelectChat('#dev', beside: true));
    await tester.pump();
    expect(store.state.items, hasLength(2));
    expect(selected(), ['@mira']);
    await tester.tap(byId('chat:#dev'));
    await tester.pump();
    expect(store.state.items, hasLength(2));
    expect(selected(), ['#dev']);
    // The toggle and the picker entries are never the selection.
    for (final id in ['quiet', 'find']) {
      expect(
        tester.getSemantics(byId(id)).flagsCollection.isSelected,
        isNot(Tristate.isTrue),
        reason: id,
      );
    }
    handle.dispose();
  });

  const id = 'find';
  const name = 'Quick switcher';
  for (final size in const [Size(1280, 800), Size(320, 640)]) {
    testWidgets('"$name" opens the picker in a window ${size.width} wide', (
      tester,
    ) async {
      final handle = tester.ensureSemantics();
      final store = await pumpApp(tester, size: size);
      await showSidebar(tester, store, size);
      expect(store.state.dialog, isNull);
      expect(byId('dialog'), findsNothing);
      expect(
        tester.getSemantics(byId(id)),
        isSemantics(isButton: true, label: name, hasTapAction: true),
      );
      await tester.ensureVisible(byId(id));
      await tester.tap(byId(id));
      await tester.pump();
      expect(tester.takeException(), isNull);
      final dialog = store.state.dialog;
      expect(dialog, isA<PickerDialog>());
      if (dialog is PickerDialog) {
        expect(dialog.beside, isFalse);
        expect(dialog.query, '');
      }
      expect(byId('picker-query'), findsOneWidget);
      // Nothing was selected by merely asking.
      expect(store.state.activeChat, '#general');
      // Choosing there opens the conversation and puts the drawer away.
      await tester.tap(byId('picker:#music'));
      await tester.pump();
      await tester.pump();
      expect(store.state.dialog, isNull);
      expect(store.state.activeChat, '#music');
      expect(store.state.drawerOpen, isFalse);
      checkScreen(tester, store.state, 'picked from $id');
      handle.dispose();
    });
  }

  testWidgets('archived channels are folded, with what is unread in them', (
    tester,
  ) async {
    final handle = tester.ensureSemantics();
    final store = await pumpApp(
      tester,
      chats: const [
        Chat(id: '#dev', name: '#dev', kind: 'channel'),
        Chat(id: '#old', name: '#old', kind: 'channel', archived: true),
        Chat(id: '#older', name: '#older', kind: 'channel', archived: true),
      ],
    );
    final group = byId('archived');
    expect(tester.getSemantics(group).label, 'Show 2 archived channels');
    expect(textIn('archived', 'Archived 2'), findsOneWidget);
    expect(byId('chat:#old'), findsNothing);
    say(store, '#old', 'o1', 'one');
    say(store, '#old', 'o2', 'two');
    say(store, '#dev', 'd1', 'not hidden');
    await tester.pump();
    expect(
      tester.getSemantics(group).label,
      'Show 2 archived channels, 2 unread',
    );
    final row = tester.getRect(group);
    final count = tester.getRect(textIn('archived', '2'));
    expect(row.right - count.right, inInclusiveRange(0, 16));
    await tester.tap(group);
    await tester.pump();
    // The count moves to its own row and stays unread.
    expect(tester.getSemantics(group).label, 'Fold 2 archived channels');
    expect(textIn('archived', '2'), findsNothing);
    expect(tester.getSemantics(byId('chat:#old')).label, contains('2 unread'));
    // The open one keeps its row when the others are folded away.
    await tester.tap(byId('chat:#old'));
    await tester.pump();
    await tester.tap(group);
    await tester.pump();
    expect(byId('chat:#old'), findsOneWidget);
    expect(byId('chat:#older'), findsNothing);
    handle.dispose();
  });

  testWidgets('a count is a plain figure at the end of a row, and a pill '
      'where it stands beside other text', (tester) async {
    final store = await pumpApp(tester);
    store.dispatch(const SelectChat('#dev', beside: true));
    store.dispatch(const SelectChat('#music', beside: true));
    store.dispatch(const FocusItem('#music'));
    store.dispatch(const MoveColumn(1));
    store.dispatch(const SwitchSpace(-1));
    say(store, '#dev', 'm1', 'one');
    say(store, '#music', 'm2', 'two');
    await tester.pump();
    await tester.pump();
    Finder pill(Finder within) => find.descendant(
      of: find.descendant(of: within, matching: find.byType(Badge)),
      matching: find.byWidgetPredicate(
        (w) =>
            w is Container &&
            w.decoration ==
                BoxDecoration(
                  color: Look.standard.accent,
                  borderRadius: BorderRadius.circular(Lalia.radius),
                ),
      ),
    );
    // Each count is drawn, once, in each of these places.
    for (final id in ['chat:#dev', 'chat:#music', 'pane:#dev']) {
      expect(textIn(id, '1'), findsOneWidget, reason: id);
    }
    expect(textIn('activity:#music', '1'), findsOneWidget);
    expect(pill(byId('chat:#dev')), findsNothing);
    expect(pill(byId('chat:#music')), findsNothing);
    expect(pill(pane('#dev')), findsOneWidget);
    expect(pill(byId('activity:#music')), findsOneWidget);
    // In the picker and on an Overview card it ends a row again.
    store.dispatch(const OpenPicker());
    await tester.pump();
    expect(textIn('picker:#dev', '1'), findsOneWidget);
    expect(pill(byId('picker:#dev')), findsNothing);
    store.dispatch(const Escape());
    store.dispatch(const OpenOverview());
    await tester.pump();
    expect(textIn('overview:#dev', '1'), findsOneWidget);
    expect(pill(byId('overview:#dev')), findsNothing);
  });

  testWidgets('presence says whether the chat is online', (tester) async {
    final store = await pumpApp(tester);
    expect(textIn('presence', 'Chat offline'), findsOneWidget);
    expect(textIn('presence', 'Chat online'), findsNothing);
    store.dispatch(Inject(Command.online(true)));
    await tester.pump();
    expect(textIn('presence', 'Chat online'), findsOneWidget);
    expect(textIn('presence', 'Chat offline'), findsNothing);
    expect(textIn('sidebar', localMember), findsOneWidget);
  });

  testWidgets('a direct unread count makes no claim about peer presence', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    store.dispatch(Inject(Command.online(true)));
    say(store, '@mira', 'one', 'hi');
    await tester.pumpAndSettle();
    expect(textIn('chat:@mira', '@1'), findsOneWidget);
    expect(tester.getSemantics(byId('chat:@mira')).label, '@mira, 1 unread');
    store.dispatch(const SelectChat('@mira'));
    await tester.pumpAndSettle();
    expect(textIn('chat:@mira', '@1'), findsNothing);
    expect(textIn('pane:@mira', '· online'), findsNothing);
    expect(find.text('CONNECTED'), findsNothing);
  });

  for (final size in sizes) {
    testWidgets('everything fits at $size with every row and mark showing', (
      tester,
    ) async {
      final store = await pumpApp(tester, size: size);
      store.dispatch(const ToggleGroup(archived: false));
      for (final chat in ['#music', '@mira', '#woodworking']) {
        for (var i = 0; i < 120; i++) {
          say(store, chat, 'm$i', 'line $i');
        }
        store.dispatch(DraftChanged(chat, 'half a thought', 0, 0));
        failSend(store, chat, 'out');
      }
      await tester.pump();
      await showSidebar(tester, store, size);
      expect(tester.takeException(), isNull);
      final sidebar = tester.getRect(byId('sidebar'));
      expect(sidebar.width, drawerAt(size) ? 216 : inInclusiveRange(216, 276));
      for (final chat in ['#music', '@mira']) {
        final row = tester.getRect(byId('chat:$chat'));
        final count = tester.getRect(
          textIn('chat:$chat', chat == '@mira' ? '@120' : '120'),
        );
        expect(row.right, lessThanOrEqualTo(sidebar.right), reason: chat);
        expect(row.right - count.right, inInclusiveRange(0, 16), reason: chat);
      }
      store.dispatch(const ToggleGroup(archived: false));
      await tester.pump();
      expect(tester.takeException(), isNull);
      expect(textIn('chat:#woodworking', '120'), findsOneWidget);
      // The same chats with the same marks, wherever they are listed.
      for (final open in const [OpenPicker(), OpenOverview()]) {
        store.dispatch(open);
        await tester.pumpAndSettle();
        expect(tester.takeException(), isNull);
        expect(crowded(tester), isEmpty, reason: '$open');
      }
    });
  }
}
