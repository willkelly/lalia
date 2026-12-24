import 'dart:math' show max;
import 'dart:ui' show PointerDeviceKind;

import 'package:flutter/material.dart' hide Row;
import 'package:flutter/rendering.dart' show RenderParagraph;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/pane.dart';
import 'package:lalia/ui/store.dart';
import 'package:lalia/ui/theme.dart';

import 'support/app.dart';
import 'support/hegel.dart';
import 'support/room.dart' show focusedId, pressKey, tabTo;
import 'support/wire.dart';

void _react(Store store, String id, String emoji) => store.dispatch(
  Inject(
    Command.reacted(
      chat: '#general',
      msg: id,
      emoji: emoji,
      member: 'kai',
      want: true,
      opid: '$id-$emoji',
    ),
  ),
);

// The buttons share a paragraph with the body; measure the actual words.
Rect _words(WidgetTester tester, String text) {
  final body = find.descendant(
    of: byId('msg:#general:m'),
    matching: find.textContaining(text, findRichText: true),
  );
  final paragraph = tester.renderObject<RenderParagraph>(body);
  final boxes = paragraph.getBoxesForSelection(
    TextSelection(baseOffset: 0, extentOffset: text.length),
  );
  return boxes.last.toRect().shift(tester.getTopLeft(body));
}

void main() {
  final desktop = TargetPlatformVariant.only(TargetPlatform.linux);

  testWidgets('crowded posts wrap under the nick with only a clock gutter', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    const first =
        'A long message to read in a narrow pane without losing half the line.';
    const second =
        'Another message that needs room to wrap below the same name.';
    say(store, '#general', 'a', first);
    say(store, '#general', 'b', second);
    await checkProperty((tc) async {
      final width = tc.draw(integers(min: 320, max: 430));
      tester.view.physicalSize = Size(width.toDouble(), 900);
      await tester.pumpAndSettle();
      final row = tester.getRect(byId('msg:#general:a'));
      final author = tester.getRect(textIn('msg:#general:a', '<mira>'));
      final body = tester.getRect(find.text(first));
      expect(body.left - row.left, lessThanOrEqualTo(row.width * .30));
      expect(body.left, author.left);
      expect(body.top, author.bottom);
      expect(tester.getTopLeft(find.text(second)).dx, body.left);
      expect(
        tester.getSemantics(textIn('msg:#general:b', '<mira>')).label,
        contains('mira'),
      );
    }, testCases: 12);
  }, variant: desktop);

  testWidgets('a short reply never hangs from a stacked name', (tester) async {
    final store = await pumpApp(tester, size: const Size(370, 720));
    say(
      store,
      '#general',
      'a',
      'A long message that needs room to wrap under its author.',
    );
    say(store, '#general', 'b', 'Hi');
    say(store, '#general', 'c', 'Bye');
    await tester.pumpAndSettle();
    final name = textIn('msg:#general:b', '<mira>');
    expect(unpainted(tester, name), isFalse);
    expect(tester.getTopLeft(name).dy, tester.getTopLeft(find.text('Hi')).dy);
    expect(unpainted(tester, textIn('msg:#general:c', '<mira>')), isTrue);
    expect(
      tester.getTopLeft(find.text('Hi')).dx,
      tester.getTopLeft(find.text('Bye')).dx,
    );
  }, variant: desktop);

  testWidgets(
    'a continuation keeps its attribution, alignment and own keyboard menu',
    (tester) async {
      final store = await pumpApp(tester);
      store.dispatch(
        SetChatFont(store.state.channelScope, variableWidth: true),
      );
      say(store, '#general', 'a', 'First');
      say(store, '#general', 'b', 'Second');
      await tester.pumpAndSettle();
      for (final label in ['<mira>', clock(1)]) {
        final first = textIn('msg:#general:a', label);
        final next = textIn('msg:#general:b', label);
        expect(unpainted(tester, first), isFalse);
        expect(unpainted(tester, next), isTrue);
        expect(
          tester.getSemantics(next).label,
          contains(label == '<mira>' ? 'mira' : label),
        );
        final style = tester.widget<Text>(first).style!;
        expect(style.fontFamily, Lalia.mono.fontFamily);
        if (label == clock(1)) {
          final ink = style.color!;
          expect(ink.a, .50);
          for (final pane in const [
            Lalia.activePane,
            Lalia.inactivePane,
            Lalia.panelRaised,
          ]) {
            final painted = Color.alphaBlend(ink, pane);
            final contrast =
                (painted.computeLuminance() + .05) /
                (pane.computeLuminance() + .05);
            expect(contrast, greaterThanOrEqualTo(4.5));
          }
        }
      }
      final body = find.text('First');
      expect(
        tester.widget<Text>(body).style!.fontFamily,
        Lalia.chat(true).fontFamily,
      );
      expect(
        tester.getTopLeft(find.text('Second')).dx,
        tester.getTopLeft(body).dx,
      );
      const actions = 'actions:#general:b';
      expect(focusActions(tester, actions), 1);
      await tabTo(tester, actions);
      await tester.pumpAndSettle();
      expect(unpainted(tester, textIn('msg:#general:b', clock(1))), isFalse);
      await pressKey(tester, LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      await tester.tap(find.text('Reply in #general'));
      await tester.pumpAndSettle();
      expect(find.text('Replying to mira: Second'), findsOneWidget);
    },
    variant: desktop,
  );

  testWidgets('selecting a run skips invisible names and times', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    say(store, '#general', 'a', 'First');
    say(store, '#general', 'b', 'Second');
    await tester.pumpWidget(
      MaterialApp(
        home: Material(
          child: SelectionArea(
            child: Log(store: store, chat: '#general'),
          ),
        ),
      ),
    );
    bool selectable(String id, String text) {
      final label = textIn('msg:#general:$id', text);
      final rich = find.descendant(of: label, matching: find.byType(RichText));
      return tester.widget<RichText>(rich).selectionRegistrar != null;
    }

    for (final label in ['<mira>', clock(1)]) {
      expect(selectable('a', label), isTrue);
      expect(selectable('b', label), isFalse);
    }
    expect(selectable('b', 'Second'), isTrue);
  });

  testWidgets('scrolling a run restores attribution at the viewport edge', (
    tester,
  ) async {
    final store = await pumpApp(tester, size: const Size(900, 550));
    for (var i = 0; i < 45; i++) {
      say(store, '#general', 'm$i', 'Message $i');
    }
    await tester.pumpAndSettle();
    final log = find.byType(Log);
    final list = find.descendant(of: log, matching: find.byType(Scrollable));
    final position = tester.state<ScrollableState>(list).position;
    for (final offset in [position.maxScrollExtent, 123.0, 0.0]) {
      position.jumpTo(offset);
      await tester.pump();
      final viewport = tester.getRect(log);
      final nicks = find.descendant(of: log, matching: find.text('<mira>'));
      final shown = [
        for (final e in nicks.evaluate())
          find.byElementPredicate((x) => e == x),
      ].where((nick) => viewport.contains(tester.getTopLeft(nick))).toList();
      expect(shown.length, greaterThan(2));
      expect(unpainted(tester, shown.first), isFalse);
      expect(unpainted(tester, shown[1]), isTrue);
    }
  });

  testWidgets(
    'only nearby posts on the same local day by the same author group',
    (tester) async {
      final wire = Wire(ReferenceMachine())..hold = true;
      final store = await pumpApp(tester, core: wire);
      await checkProperty((tc) async {
        final midnight = DateTime(2026, 1, tc.draw(integers(min: 1, max: 365)));
        final noon = midnight.add(const Duration(hours: 12));
        final delay = tc.draw(integers(min: 1, max: 300000));
        final gap = Duration(milliseconds: delay);
        final rows = <Row>[];
        final expected = <String, bool>{};
        void pair(
          DateTime a,
          DateTime b, {
          required bool group,
          String author = 'mira',
        }) {
          for (final (name, time) in [('mira', a), (author, b)]) {
            final id = 'm${rows.length}';
            rows.add(
              Row(
                chat: '#general',
                id: id,
                author: name,
                text: id,
                status: 'received',
                ts: time.millisecondsSinceEpoch,
              ),
            );
          }
          expected[rows.last.id] = group;
        }

        final boundary = noon.add(const Duration(minutes: 5));
        pair(noon, noon, group: true);
        final author = tc.draw(sampled(['mira', 'kai']));
        pair(noon, noon.add(gap), author: author, group: author == 'mira');
        pair(noon, boundary, group: true);
        pair(noon, boundary.add(const Duration(milliseconds: 1)), group: false);
        pair(noon, noon.subtract(gap), group: false);
        pair(midnight.subtract(gap), midnight, group: false);
        final before = tc.draw(integers(min: 1, max: 300001));
        final start = midnight.subtract(Duration(milliseconds: before));
        pair(start, start.add(gap), group: delay < before);
        store.dispatch(
          CoreSnapshot(
            Snapshot(
              rev: store.state.core.rev + 1,
              online: false,
              chats: const [generalChannel],
              rows: rows,
            ),
          ),
        );
        // Check the first frame, including when a row identity is reused.
        await tester.pump();
        for (final row in rows.where((r) => expected.containsKey(r.id))) {
          for (final label in ['<${row.author}>', clock(row.ts)]) {
            final text = textIn('msg:#general:${row.id}', label);
            expect(
              unpainted(tester, text),
              expected[row.id],
              reason: '${row.id}: $label',
            );
          }
        }
      }, testCases: 25);
    },
    variant: desktop,
  );

  testWidgets('a day change, long gap, clock reversal or notice breaks a run', (
    tester,
  ) async {
    final wire = Wire(ReferenceMachine())..hold = true;
    final store = await pumpApp(tester, core: wire);
    final start = DateTime(2026, 1, 1, 23, 58);
    Row post(String id, int minutes, {bool late = false, String? gap}) => Row(
      chat: '#general',
      id: id,
      author: 'mira',
      text: id,
      status: 'received',
      ts: start.add(Duration(minutes: minutes)).millisecondsSinceEpoch,
      late: late,
      gap: gap,
    );
    store.dispatch(
      CoreSnapshot(
        Snapshot(
          rev: store.state.core.rev + 1,
          online: false,
          chats: const [generalChannel],
          rows: [
            post('start', 0),
            post('close', 1),
            post('midnight', 2),
            post('gap', 15),
            post('back', 14),
            post('late', 15, late: true),
            post('after', 16),
            post('missing', 17, gap: 'missing'),
            post('resume', 18),
          ],
        ),
      ),
    );
    await tester.pumpAndSettle();
    // The gap restarts the date even though both neighbours are Friday.
    expect(find.text('Friday, 2 January 2026'), findsNWidgets(2));
    for (final id in [
      'start',
      'close',
      'midnight',
      'gap',
      'back',
      'late',
      'after',
      'resume',
    ]) {
      expect(
        unpainted(tester, textIn('msg:#general:$id', '<mira>')),
        id == 'close',
        reason: id,
      );
    }
  });

  testWidgets('a message says that it has a part this version cannot show', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    const line = 'Unsupported message. Update Lalia.';
    Row post(String id, String text, {bool newer = true}) => Row(
      chat: '#general',
      id: id,
      author: 'mira',
      text: text,
      status: 'received',
      newer: newer,
    );
    store.dispatch(
      CoreSnapshot(
        Snapshot(
          rev: store.state.core.rev + 1,
          online: false,
          chats: const [generalChannel],
          rows: [
            post('both', 'some words'),
            post('alone', ''),
            post('known', 'other words', newer: false),
          ],
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text(line), findsNWidgets(2));
    expect(textIn('msg:#general:known', line), findsNothing);
    final words = tester.getRect(textIn('msg:#general:both', 'some words'));
    expect(
      tester.getRect(textIn('msg:#general:both', line)).topLeft,
      words.bottomLeft,
    );
    // Without text the line stands where the text would be.
    expect(
      tester.getRect(textIn('msg:#general:alone', line)).top,
      tester.getRect(textIn('msg:#general:alone', '<mira>')).top,
    );
  });

  testWidgets('a reaction follows the last word of a wrapped paragraph', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    final text = '${'long line ' * 20}\nlast word';
    say(store, '#general', 'm', text);
    _react(store, 'm', '👍');
    await tester.pumpAndSettle();
    final last = _words(tester, text);
    final button = tester.getRect(byId('reaction:#general:m:👍'));
    expect(button.left, moreOrLessEquals(last.right, epsilon: 1));
    expect(button.center.dy, inInclusiveRange(last.top, last.bottom));
  });

  testWidgets('a preview sits under the body, after its inline reactions', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    const url = 'https://example.org/';
    say(store, '#general', 'm', '$url look');
    store.dispatch(
      Inject(
        Command.preview('#general', 'm', const LinkPreview(url, 'Title', '')),
      ),
    );
    _react(store, 'm', '👍');
    await tester.pumpAndSettle();
    final card = tester.getRect(byId('preview:#general:m'));
    final link = tester.getRect(find.text(url));
    final reaction = tester.getRect(byId('reaction:#general:m:👍'));
    expect(card.left, moreOrLessEquals(link.left, epsilon: 1));
    expect(card.top, moreOrLessEquals(reaction.bottom, epsilon: 1));
    expect(reaction.left, greaterThan(link.right));
    expect(reaction.center.dy, inInclusiveRange(link.top, link.bottom));
  });

  testWidgets('a reaction follows the last word and takes a click', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    say(store, '#general', 'm', 'He looks very busy.');
    _react(store, 'm', '❤️');
    await tester.pumpAndSettle();
    final line = tester.getRect(byId('msg:#general:m'));
    final text = _words(tester, 'He looks very busy.');
    final heart = byId('reaction:#general:m:❤️');
    final button = tester.getRect(heart);
    expect(line.height, lineHeight);
    expect(button.height, lineHeight);
    expect(button.left, moreOrLessEquals(text.right, epsilon: 1));
    expect(button.top, line.top);
    expect(
      tester.getSemantics(heart),
      isSemantics(
        label: '1 person reacted with \u2068❤️\u2069. Add yours',
        hasTapAction: true,
        isFocusable: true,
      ),
    );
    await tester.tap(heart);
    await tester.pumpAndSettle();
    expect(
      tester.getSemantics(heart).label,
      '2 people reacted with \u2068❤️\u2069. Remove yours',
    );
    expect(find.text('Reaction pending'), findsOneWidget);
    expect(typingGoesTo(tester, '#general'), isTrue);
  }, variant: desktop);

  testWidgets('paired-style quotes bound text and replace control characters', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    final prefix = 'a' * 76;
    say(store, '#general', 'm', 'A\n\u202e${prefix}e\u0301 and more');
    store.dispatch(const Reply('#general', 'm'));
    await tester.pumpAndSettle();
    expect(find.text('Replying to mira: A  $prefix…'), findsOneWidget);
  });

  testWidgets('reaction labels isolate peer text without changing its key', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    say(store, '#general', 'm', 'Hi');
    const key = 'שלום\u2069\u202e!';
    _react(store, 'm', key);
    await tester.pumpAndSettle();
    final chip = byId('reaction:#general:m:$key');
    expect(
      tester.getSemantics(chip).label,
      '1 person reacted with \u2068שלום\uFFFD\uFFFD!\u2069. Add yours',
    );
    await tester.tap(chip);
    await tester.pumpAndSettle();
    expect(store.state.row('#general', 'm')!.reactions[key]!.mine, isTrue);
  });

  testWidgets('reactions wrap individually and stay within a narrow pane', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    say(store, '#general', 'm', 'Hi');
    for (final emoji in reactionChoices) {
      _react(store, 'm', emoji);
    }
    await tester.pumpAndSettle();
    final message = byId('msg:#general:m');
    expect(tester.getSize(message).height, lineHeight);
    tester.view.physicalSize = const Size(320, 720);
    await tester.pumpAndSettle();
    final line = tester.getRect(message);
    expect(tester.getRect(byId('reaction:#general:m:❤️')).top, line.top);
    expect(line.height, greaterThan(lineHeight));
    for (final emoji in reactionChoices) {
      final chip = byId('reaction:#general:m:$emoji');
      final rect = tester.getRect(chip);
      expect(line.intersect(rect), rect);
      expect(chip.hitTestable(), findsOneWidget);
    }
    expect(tester.takeException(), isNull);
  }, variant: desktop);

  testWidgets('the newest message stays in view when all text grows', (
    tester,
  ) async {
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    final store = await pumpApp(tester, size: const Size(320, 1600));
    // Only the first rows are built while the end is guessed, so a long
    // one before short ones puts the guess far below the true end.
    say(store, '#general', 'a', 'A paragraph that needs many lines. ' * 40);
    for (var i = 0; i < 12; i++) {
      say(store, '#general', 'b$i', 'Hi');
    }
    await tester.pumpAndSettle();
    expect(byId('msg:#general:b11'), findsOneWidget);
    tester.platformDispatcher.textScaleFactorTestValue = 2;
    for (var frame = 0; frame < 4; frame++) {
      await tester.pump(const Duration(milliseconds: 40));
    }
    final last = byId('msg:#general:b11');
    expect(last, findsOneWidget);
    final position = Scrollable.of(tester.element(last)).position;
    expect(position.pixels, position.maxScrollExtent);
  }, variant: desktop);

  testWidgets('a reaction covers nothing in any frame, whatever changes', (
    tester,
  ) async {
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    final store = await pumpApp(tester);
    const long = 'A paragraph that needs more than one line to be read here. ';
    const direct = Chat(id: 'bob', name: 'Bob', kind: 'dm', encrypted: true);
    var rev = store.state.core.rev;
    await checkProperty((tc) async {
      final chat = tc.draw(booleans()) ? '#general' : direct.id;
      tester.view.physicalSize = Size(
        tc.draw(sampled(const [320, 380, 600, 1000])),
        1600,
      );
      tester.platformDispatcher.textScaleFactorTestValue = tc.draw(
        sampled(const [1, 1.25, 1.5, 2]),
      );
      final texts = [
        for (var i = 0; i < 3; i++)
          tc.draw(
            sampled([
              'Hi',
              'He looks very busy.',
              'first\nand second',
              long * 3,
              '$long https://example.org/ and more',
              '\u{1f642}',
            ]),
          ),
      ];
      Row row(int i) => Row(
        chat: chat,
        id: 'm$i',
        author: tc.draw(sampled(const ['mira', 'kai', localMember])),
        ts: i,
        text: texts[i],
        edited: tc.draw(booleans()),
        late: tc.draw(booleans()),
        status: tc.draw(sampled(const ['received', 'queued', 'rejected'])),
        peer: tc.draw(booleans()),
        device: tc.draw(booleans()),
        undeliverable: tc.draw(booleans()),
        reactions: {
          for (final emoji in [
            '❤️',
            '👍',
            '👨‍👩‍👧‍👦',
            'a long one',
            'Z\u0334\u0327\u031b',
          ])
            if (tc.draw(integers(min: 0, max: 2)) == 0)
              emoji: Reaction(
                members: [localMember, if (tc.draw(booleans())) 'kai'],
                pending: tc.draw(booleans()),
              ),
        },
      );
      for (var step = 0; step < 4; step++) {
        store.dispatch(
          CoreSnapshot(
            Snapshot(
              rev: ++rev,
              online: true,
              defaultChat: '#general',
              chats: const [generalChannel, direct],
              rows: [for (var i = 0; i < 3; i++) row(i)],
            ),
          ),
        );
        if (store.state.activeChat != chat) store.dispatch(SelectChat(chat));
        for (var frame = 0; frame < 4; frame++) {
          await tester.pump(const Duration(milliseconds: 40));
          expect(coveredByReactions(tester), isEmpty);
        }
        expect(byId('msg:$chat:m2'), findsOneWidget);
      }
      expect(tester.takeException(), isNull);
    }, testCases: 60);
  }, variant: desktop);

  testWidgets('the menu of a message opens beside it and goes at once', (
    tester,
  ) async {
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    final store = await pumpApp(tester);
    var rev = store.state.core.rev;
    const words = 'A few words that fill a line and go on in the next one. ';
    // Opens the menu of one message and says where it came to be.
    Future<String?> open(
      Size size,
      double scale,
      List<String> texts,
      double Function() drag,
      String Function(List<String>) pick,
    ) async {
      // Each case starts with an empty chat. The log keeps its old place when
      // its messages change size, a fault of its own (OPEN in the roadmap).
      store.dispatch(
        CoreSnapshot(
          Snapshot(
            rev: ++rev,
            online: true,
            defaultChat: '#general',
            chats: const [generalChannel],
            rows: const [],
          ),
        ),
      );
      store.dispatch(const JumpToLatest('#general'));
      await tester.pumpAndSettle();
      tester.view.physicalSize = size;
      tester.platformDispatcher.textScaleFactorTestValue = scale;
      store.dispatch(
        CoreSnapshot(
          Snapshot(
            rev: ++rev,
            online: true,
            reactions: true,
            defaultChat: '#general',
            chats: const [generalChannel],
            rows: [
              for (final (i, text) in texts.indexed)
                Row(
                  chat: '#general',
                  id: 'r$rev-$i',
                  author: i.isEven ? 'mira' : localMember,
                  ts: i,
                  text: text,
                  status: 'received',
                ),
            ],
          ),
        ),
      );
      await tester.pumpAndSettle();
      await tester.dragFrom(
        Offset(size.width / 2, size.height / 2),
        Offset(0, drag()),
      );
      await tester.pumpAndSettle();
      final ids = [
        for (var i = 0; i < texts.length; i++)
          if (byId('actions:#general:r$rev-$i').hitTestable() case final button
              when button.evaluate().isNotEmpty)
            'r$rev-$i',
      ];
      if (ids.isEmpty) return null;
      final id = pick(ids);
      await tester.tap(byId('actions:#general:$id'));
      await tester.pumpAndSettle();
      final heart = find.bySemanticsLabel('React ❤️');
      final menu = tester.getRect(
        find
            .ancestor(of: heart, matching: find.byType(SingleChildScrollView))
            .first,
      );
      final message = tester.getRect(byId('msg:#general:$id'));
      expect(heart.hitTestable(), findsOneWidget);
      expect((Offset.zero & size).expandToInclude(menu), Offset.zero & size);
      final room = max(message.top, size.height - message.bottom) - 8;
      final String place;
      if (room >= 150) {
        place = menu.top >= message.bottom ? 'below' : 'above';
        expect(menu.overlaps(message), isFalse, reason: '$menu on $message');
      } else {
        place = 'on a long message';
        expect(menu.height, lessThanOrEqualTo(size.height / 2));
      }
      await tester.tap(heart);
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 1));
      expect(heart, findsNothing, reason: 'the menu does not fade out');
      await tester.pumpAndSettle();
      expect(tester.takeException(), isNull);
      return place;
    }

    // The drawn cases reach each place only by chance, so these do it first.
    const wide = Size(1000, 480);
    expect(
      [
        await open(wide, 1, ['Hi'], () => 0, (ids) => ids.first),
        await open(wide, 1, List.filled(30, 'Hi'), () => 0, (ids) => ids.last),
        await open(wide, 1, [words * 40], () => 5000, (ids) => ids.single),
      ],
      ['below', 'above', 'on a long message'],
    );
    await checkProperty((tc) async {
      final size = Size(
        tc.draw(sampled(const [320, 380, 600, 1000])),
        tc.draw(sampled(const [480, 800, 1200])),
      );
      final scale = tc.draw(sampled(const [1.0, 1.5, 2.0]));
      final count = tc.draw(integers(min: 1, max: 30));
      await open(
        size,
        scale,
        [
          for (var i = 0; i < count; i++)
            tc.draw(sampled(['Hi', words, words * 6, words * 40, 'one\ntwo'])),
        ],
        () => 100.0 * tc.draw(integers(min: 0, max: 12)),
        (ids) => tc.draw(sampled(ids)),
      );
    }, testCases: 80);
  }, variant: desktop);

  testWidgets(
    'at large type a reaction scales once and the pending notice wraps',
    (tester) async {
      tester.platformDispatcher.textScaleFactorTestValue = 2;
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      final store = await pumpApp(tester, size: const Size(360, 740));
      say(store, '#general', 'm', 'Hi');
      await tester.pumpAndSettle();
      final line = byId('msg:#general:m');
      // The date and wrapped pending notice can scroll this narrow log.
      // The reaction must not displace the words within their message.
      Rect wordsInLine() =>
          _words(tester, 'Hi').shift(-tester.getTopLeft(line));
      final text = wordsInLine();
      final height = tester.getSize(line).height;
      store.dispatch(const ToggleReaction('#general', 'm', '👍'));
      await tester.pumpAndSettle();
      final reaction = byId('reaction:#general:m:👍');
      final chip = tester.getRect(reaction);
      expect(wordsInLine(), text);
      // At 2× the chip takes the next line in a narrow tile.
      expect(chip.top, tester.getTopLeft(line).dy + height);
      expect(tester.getTopLeft(find.text('Reaction pending')).dy, chip.bottom);
      expect(chip.height, height);
      expect(tester.getRect(line).intersect(chip), chip);
      expect(find.text('Reaction pending'), findsOneWidget);
      await tester.tap(reaction);
      await tester.pumpAndSettle();
      expect(tester.getSize(line).height, height);
    },
    variant: desktop,
  );

  testWidgets(
    'hover and Tab reveal the menu without displacing time or text',
    (tester) async {
      final store = await pumpApp(tester);
      say(store, '#general', 'm', '    first\n    second\n');
      _react(store, 'm', '👍');
      await tester.pumpAndSettle();
      const actions = 'actions:#general:m';
      final time = find.text(clock(1));
      final text = find.textContaining('    first\n    second\n');
      final before = tester.getRect(text);
      final stamp = tester.getRect(time);
      expect(
        tester.getTopLeft(byId('reaction:#general:m:👍')).dy,
        before.bottom - lineHeight,
      );
      expect(focusActions(tester, actions), 1);
      final dots = find.descendant(
        of: byId(actions),
        matching: find.byType(Icon),
      );
      expect(dots, findsNothing);
      final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
      await mouse.addPointer(location: before.center);
      await tester.pumpAndSettle();
      expect(dots, findsOneWidget);
      expect(tester.getRect(time), stamp);
      expect(tester.getRect(text), before);
      await mouse.removePointer();
      await tester.pumpAndSettle();
      expect(dots, findsNothing);
      await tabTo(tester, actions);
      await tester.pumpAndSettle();
      expect(dots, findsOneWidget);
      // At high magnification the menu needs its own button again.
      tester.platformDispatcher.textScaleFactorTestValue = 2;
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      tester.view.physicalSize = const Size(360, 740);
      await tester.pumpAndSettle();
      expect(time, findsNothing);
      expect(focusedId(), actions);
      expect(dots, findsOneWidget);
      await pressKey(tester, LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      expect(find.text('Copy text'), findsOneWidget);
    },
    variant: desktop,
  );

  testWidgets(
    'touch keeps a visible menu separate from the reaction',
    (tester) async {
      final store = await pumpApp(tester);
      say(store, '#general', 'm', 'Hi');
      _react(store, 'm', '👍');
      await tester.pumpAndSettle();
      final menu = byId('actions:#general:m');
      expect(
        find.descendant(of: menu, matching: find.byType(Icon)),
        findsOneWidget,
      );
      final chip = byId('reaction:#general:m:👍');
      expect(tester.getRect(menu).overlaps(tester.getRect(chip)), isFalse);
      await tester.tap(menu);
      await tester.pumpAndSettle();
      expect(find.text('Reply in #general'), findsOneWidget);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.android),
  );

  testWidgets('nick colours follow the account across signing devices', (
    tester,
  ) async {
    final wire = Wire(ReferenceMachine())..hold = true;
    final store = await pumpApp(tester, core: wire);
    final local = 'a' * 64;
    final mine = '1' * 64;
    final theirs = '2' * 64;
    final devices = {'b' * 64: mine, 'c' * 64: theirs, 'd' * 64: theirs};
    final names = {
      for (final e in {local: mine, ...devices}.entries)
        e.key: NetworkName.fromJson({
          'account': e.value,
          'self_name': e.value == mine ? 'Will' : 'Maya',
        }),
    };
    store.dispatch(
      CoreSnapshot(
        Snapshot(
          rev: store.state.core.rev + 1,
          online: false,
          networkId: 'e' * 64,
          defaultChat: '#general',
          localEndpoint: local,
          networkNames: names,
          chats: const [generalChannel],
          rows: [
            for (final id in devices.keys)
              Row(
                chat: '#general',
                id: id,
                author: id,
                ts: 1,
                text: 'Hello',
                status: 'received',
              ),
          ],
        ),
      ),
    );
    await tester.pumpAndSettle();
    for (final e in devices.entries) {
      final own = e.value == mine;
      final nick = textIn('msg:#general:${e.key}', own ? '<Will>' : '<Maya>');
      expect(unpainted(tester, nick), isFalse);
      expect(
        tester.widget<Text>(nick).style!.color,
        own ? Lalia.accent : nickColor(theirs),
      );
      expect(find.byTooltip(e.key), findsNothing);
      expect(find.byTooltip(store.state.memberName(e.key)), findsWidgets);
    }
  });
}
