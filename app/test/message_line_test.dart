import 'dart:math' show max;
import 'dart:ui' show PointerDeviceKind;

import 'package:flutter/foundation.dart' show precisionErrorTolerance;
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
import 'support/commands.dart';
import 'support/crowded.dart';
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

/// Scrolls this button to a place in the list, from 0 at the top to 1.
Future<void> _bring(WidgetTester tester, Finder button, double place) async {
  final at = Scrollable.ensureVisible(
    button.evaluate().single,
    alignment: place,
  );
  await tester.pumpAndSettle();
  await at;
}

/// The part of a message that the list shows.
Rect? _visible(WidgetTester tester, Finder message) {
  if (message.evaluate().isEmpty) return null;
  final log = Scrollable.of(message.evaluate().single);
  final cut = tester
      .getRect(message)
      .intersect(tester.getRect(find.byWidget(log.widget)));
  return cut.height > precisionErrorTolerance ? cut : null;
}

/// Where the open menu of a message stands, and whether it had to be made
/// shorter there. It must be a right place.
(String, bool) _beside(
  WidgetTester tester,
  Finder menu,
  Rect message,
  String when,
) {
  final window = Offset.zero & tester.view.physicalSize;
  final box = tester.getRect(menu);
  expect(window.expandToInclude(box), window);
  final room = max(message.top, window.height - message.bottom) - 8;
  final more = tester
      .state<ScrollableState>(
        find.descendant(of: menu, matching: find.byType(Scrollable)),
      )
      .position
      .maxScrollExtent;
  // The list adds up its entries in another order than the menu's measure
  // did, so the sums differ in their last bits. Flutter's own bound for that:
  // 1e-10, a ten-billionth of a pixel.
  final shortened = more > precisionErrorTolerance;
  if (room >= 150) {
    expect(
      box.deflate(precisionErrorTolerance).overlaps(message),
      isFalse,
      reason: '$box on $message, $when',
    );
    if (shortened) {
      expect(
        box.height + more,
        greaterThan(room),
        reason: '$box and $more more, $when',
      );
    }
    return (box.top >= message.bottom ? 'below' : 'above', shortened);
  }
  expect(
    box.height,
    lessThanOrEqualTo(window.height / 2),
    reason: 'more than half of $window, $when',
  );
  // Not squeezed into the little room beside the message.
  expect(
    box.height >= 150 || !shortened,
    isTrue,
    reason: '$box beside $message, $when',
  );
  expect(box.overlaps(message), isTrue, reason: '$box beside $message, $when');
  return ('on a long message', shortened);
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
          expect(ink, Look.standard.text.withValues(alpha: .5));
          for (final pane in [
            Look.standard.activePane,
            Look.standard.inactivePane,
          ]) {
            final painted = Color(Color.alphaBlend(ink, pane).toARGB32());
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
      final rich = find.descendant(
        of: label,
        matching: find.bySubtype<RichText>(),
      );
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
    for (final back in [0.0, 123.0, 700.0]) {
      position.jumpTo(position.maxScrollExtent - back);
      await tester.pump();
      final viewport = tester.getRect(log);
      final nicks = find.descendant(of: log, matching: find.text('<mira>'));
      final shown = [
        for (final e in nicks.evaluate())
          find.byElementPredicate((x) => e == x),
      ].where((nick) => viewport.contains(tester.getTopLeft(nick))).toList();
      double top(Finder nick) => tester.getTopLeft(nick).dy;
      shown.sort((a, b) => top(a).compareTo(top(b)));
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
    const part = 'Part of this message needs a newer Lalia.';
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
    // Beside a text it speaks of the part, not of the whole message.
    expect(find.text(line), findsOneWidget);
    expect(find.text(part), findsOneWidget);
    final words = tester.getRect(textIn('msg:#general:both', 'some words'));
    expect(
      tester.getRect(textIn('msg:#general:both', part)).topLeft,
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
    expect(button.left, moreOrLessEquals(last.right + 4, epsilon: 1));
    expect(button.center.dy, inInclusiveRange(last.top, last.bottom));
  });

  testWidgets('a preview sits under the body, after its inline reactions', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    const url = 'https://example.org/';
    say(store, '#general', 'm', '$url look');
    store.dispatch(
      Inject(previewOf('#general', 'm', const LinkPreview(url, 'Title', ''))),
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
    expect(button.left, moreOrLessEquals(text.right + 4, epsilon: 1));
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
          expect(crowded(tester), isEmpty);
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
    Future<String> open(
      Size size,
      double scale,
      List<String> texts, {
      bool last = false,
      bool centered = false,
    }) async {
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
      final id = 'r$rev-${last ? texts.length - 1 : 0}';
      final button = byId('actions:#general:$id');
      if (centered) await _bring(tester, button, 0.5);
      await tester.tap(button);
      await tester.pumpAndSettle();
      final heart = find.bySemanticsLabel('React ❤️');
      expect(heart.hitTestable(), findsOneWidget);
      final menu = find
          .ancestor(of: heart, matching: find.byType(SingleChildScrollView))
          .first;
      final (place, _) = _beside(
        tester,
        menu,
        _visible(tester, byId('msg:#general:$id'))!,
        '$size at $scale',
      );
      await tester.tap(heart);
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 1));
      expect(heart, findsNothing, reason: 'the menu does not fade out');
      await tester.pumpAndSettle();
      expect(tester.takeException(), isNull);
      return place;
    }

    const wide = Size(1000, 480), low = Size(1000, 330);
    expect(
      [
        await open(wide, 1, List.filled(10, 'Hi')),
        await open(wide, 1, List.filled(30, 'Hi'), last: true),
        await open(wide, 1, [words * 40], centered: true),
        // Only here half the window is less than the whole menu.
        await open(low, 1.8, [words * 40], centered: true),
      ],
      ['below', 'above', 'on a long message', 'on a long message'],
    );
  }, variant: desktop);

  testWidgets('the menu of a message stays beside it and goes at once', (
    tester,
  ) async {
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    final store = await pumpApp(tester);
    var rev = store.state.core.rev;
    final seen = <String>{};
    await checkProperty((tc) async {
      // A trial that failed leaves its menu open.
      tester
          .state<NavigatorState>(find.byType(Navigator).first)
          .popUntil((route) => route.isFirst);
      store.dispatch(const CancelQuote('#general'));
      await tester.pumpAndSettle();
      Size size() => Size(
        tc.draw(sampled(const [320, 380, 600, 1000])),
        tc.draw(sampled(const [480, 800, 1200])),
      );
      var window = size();
      tester.view.physicalSize = window;
      tester.platformDispatcher.textScaleFactorTestValue = tc.draw(
        sampled(const [1, 1.5, 2]),
      );
      const words = 'A few words that fill a line and go on in the next one. ';
      String text() =>
          tc.draw(sampled(['Hi', words, words * 6, words * 40, 'one\ntwo']));
      final trial = rev;
      Row post(int i, String text, {String? gap}) => Row(
        chat: '#general',
        id: 'r$trial-$i',
        author: i.isEven ? 'mira' : localMember,
        ts: i,
        text: text,
        gap: gap,
        status: 'received',
      );
      final rows = [
        for (var i = 0, n = tc.draw(integers(min: 1, max: 30)); i < n; i++)
          post(i, text()),
      ];
      void say(List<Row> rows) => store.dispatch(
        CoreSnapshot(
          Snapshot(
            rev: ++rev,
            online: true,
            reactions: true,
            defaultChat: '#general',
            chats: const [generalChannel],
            rows: [...rows],
          ),
        ),
      );
      store.dispatch(const JumpToLatest('#general'));
      await tester.pumpAndSettle();
      say(rows);
      await tester.pumpAndSettle();
      final log = Scrollable.of(
        find.bySemanticsIdentifier(RegExp('^msg:#general:')).evaluate().first,
      );
      log.position.jumpTo(
        max(
          0,
          log.position.maxScrollExtent -
              100 * tc.draw(integers(min: 0, max: 12)),
        ),
      );
      await tester.pumpAndSettle();
      // A message covers most of the list only from its first line on.
      if (tc.draw(booleans())) {
        final built = [
          for (final row in rows)
            if (byId('actions:#general:${row.id}') case final button
                when button.evaluate().isNotEmpty)
              button,
        ];
        await _bring(tester, tc.draw(sampled(built)), 0);
      }
      final ids = [
        for (final row in rows)
          if (byId('actions:#general:${row.id}').hitTestable() case final button
              when button.evaluate().isNotEmpty)
            row.id,
      ];
      if (ids.isEmpty) return;
      final id = tc.draw(sampled(ids));
      final reply = find.text('Reply in General');
      Rect? message() => _visible(tester, byId('msg:#general:$id'));

      // The menu is right in this frame, not only in the next one.
      bool holds(String after, {bool atRest = false}) {
        final at = message();
        final menu = find.ancestor(
          of: reply,
          matching: find.byType(SingleChildScrollView),
        );
        if (at == null || menu.evaluate().isEmpty) {
          expect(
            at,
            isNull,
            reason: 'the menu went without its message, $after',
          );
          return false;
        }
        if (menu.hitTestable().evaluate().isEmpty) {
          expect(atRest, isFalse, reason: 'the menu stays away, $after');
          seen.add('one frame without');
          return true;
        }
        final (place, shortened) = _beside(tester, menu, at, after);
        seen.addAll([place, if (shortened) 'shortened']);
        return true;
      }

      await tester.tap(byId('actions:#general:$id'));
      await tester.pump();
      await tester.pump();
      var open = holds('opened');
      expect(open, isTrue);
      final at = rows.indexWhere((r) => r.id == id);
      for (var n = tc.draw(integers(min: 0, max: 4)); n > 0 && open; n--) {
        final what = tc.draw(
          sampled(const ['arrives', 'edited', 'deleted', 'scrolls', 'window']),
        );
        switch (what) {
          case 'arrives':
            rows.add(post(rows.length, text()));
            say(rows);
          case 'edited':
            rows[at] = post(at, text());
            say(rows);
          case 'deleted':
            rows[at] = post(at, '', gap: 'deleted');
            say(rows);
          case 'scrolls':
            final p = log.position;
            p.jumpTo(
              (p.pixels + 60 * tc.draw(integers(min: -10, max: 10))).clamp(
                p.minScrollExtent,
                p.maxScrollExtent,
              ),
            );
          case 'window':
            tester.view.physicalSize = window = size();
        }
        for (var frame = 0; frame < 3 && open; frame++) {
          await tester.pump();
          open = holds('$what, frame $frame');
        }
        await tester.pumpAndSettle();
        open = open && holds('$what, at rest', atRest: true);
        if (what == 'deleted') {
          expect(open, isFalse, reason: 'there is nothing left to choose for');
          seen.add(what);
        }
        seen.add(open ? what : 'left with its message');
      }
      expect(reply.evaluate().isNotEmpty, open);
      if (open) {
        await tester.ensureVisible(reply);
        await tester.pump();
        await tester.tap(reply);
        await tester.pump();
        await tester.pump(const Duration(milliseconds: 1));
        expect(reply, findsNothing, reason: 'the menu does not fade out');
        expect(store.state.conv('#general').quote, id);
        store.dispatch(const CancelQuote('#general'));
      }
      await tester.pumpAndSettle();
      expect(tester.takeException(), isNull);
    }, testCases: 150);
    // The next test always meets these two. Here they are rare.
    expect(seen.difference({'one frame without', 'shortened'}), {
      'below',
      'above',
      'on a long message',
      'scrolls',
      'arrives',
      'edited',
      'deleted',
      'window',
      'left with its message',
    });
  }, variant: desktop);

  testWidgets('a menu that needs another height is away for one frame', (
    tester,
  ) async {
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    tester.platformDispatcher.textScaleFactorTestValue = 2;
    tester.view.physicalSize = const Size(600, 1200);
    final store = await pumpApp(tester);
    store.dispatch(
      CoreSnapshot(
        Snapshot(
          rev: store.state.core.rev + 1,
          online: true,
          reactions: true,
          defaultChat: '#general',
          chats: const [generalChannel],
          rows: const [
            Row(
              chat: '#general',
              id: 'only',
              author: localMember,
              ts: 0,
              text: 'Hi',
              status: 'received',
            ),
          ],
        ),
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(byId('actions:#general:only'));
    await tester.pumpAndSettle();
    final menu = find.ancestor(
      of: find.text('Reply in General'),
      matching: find.byType(SingleChildScrollView),
    );
    final before = tester.getRect(menu);
    tester.view.physicalSize = const Size(600, 440);
    final shown = <bool>[];
    for (var frame = 0; frame < 4; frame++) {
      await tester.pump();
      expect(menu, findsOneWidget);
      shown.add(menu.hitTestable().evaluate().isNotEmpty);
    }
    // The list moves in the first frame, and the menu then needs its height.
    expect(shown, [false, true, true, true]);
    final after = tester.getRect(menu);
    expect(after.height, lessThan(before.height));
    expect(after.overlaps(tester.getRect(byId('msg:#general:only'))), isFalse);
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
      const words = '    first\n    second';
      say(store, '#general', 'm', '$words\n');
      _react(store, 'm', '👍');
      await tester.pumpAndSettle();
      const actions = 'actions:#general:m';
      final time = find.text(clock(1));
      final text = find.textContaining(words);
      final before = tester.getRect(text);
      expect(before.height, 2 * lineHeight);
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
        own ? Look.standard.accent : Look.standard.nickColor(theirs),
      );
      expect(byHint(e.key), findsNothing);
      expect(byHint(store.state.memberName(e.key)), findsWidgets);
    }
  });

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

  // The hidden rows have grown past the old distance to the end. Putting
  // back one per layout used up the viewport's allowance before it got there.
  testWidgets(
    'rows grow out of sight before a jump back to the last message',
    (tester) async {
      final store = await pumpApp(tester, size: const Size(600, 480));
      var rev = store.state.core.rev;
      void show(bool grown) => store.dispatch(
        CoreSnapshot(
          Snapshot(
            rev: ++rev,
            online: true,
            defaultChat: '#general',
            chats: const [generalChannel],
            rows: [
              for (var i = 0; i < 80; i++)
                Row(
                  chat: '#general',
                  id: 'r$i',
                  author: 'mira',
                  ts: i,
                  text: grown && i >= 40 && i < 79 ? 'more\n' * 12 : 'Hi',
                  status: 'received',
                ),
            ],
          ),
        ),
      );
      show(false);
      await tester.pumpAndSettle();
      final scroll = await toFirstRow(tester, find.byType(Log));
      final first = byId('msg:#general:r0');
      final last = byId('msg:#general:r79');
      expect(first, findsOneWidget);
      expect(last, findsNothing);
      show(true);
      await tester.pumpAndSettle();
      expect(first, findsOneWidget);
      scroll.jumpTo(scroll.maxScrollExtent);
      await tester.pumpAndSettle();
      expect(last, findsOneWidget);
      expect(scroll.pixels, closeTo(scroll.maxScrollExtent, 1));
    },
    variant: desktop,
  );

  // A list that has moved by itself takes the message away from under the
  // pointer. Every way in which its rows change is here, wide or narrow.
  for (final way in ['size', 'shorter', 'fewer', 'other rows']) {
    testWidgets('a message stays while its menu opens: $way', (tester) async {
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      const words = 'A few words that fill a line and go on in the next one. ';
      final texts = ['Hi', words, words * 6, words * 40, 'one\ntwo'];
      const loaded = 40;
      var opened = 0;
      Future<void> attempt(TestCase tc, Store store) async {
        var rev = store.state.core.rev;
        void show({Set<int> changed = const {}, int from = 0}) =>
            store.dispatch(
              CoreSnapshot(
                Snapshot(
                  rev: ++rev,
                  online: true,
                  reactions: true,
                  defaultChat: '#general',
                  chats: const [generalChannel],
                  rows: [
                    for (var i = from; i < from + loaded; i++)
                      if (way != 'fewer' || !changed.contains(i))
                        Row(
                          chat: '#general',
                          id: 'r$i',
                          author: i.isEven ? 'mira' : localMember,
                          ts: i,
                          text: changed.contains(i)
                              ? 'Hi'
                              : texts[(i * 7 + i ~/ 5) % texts.length],
                          status: 'received',
                        ),
                  ],
                ),
              ),
            );
        show();
        await tester.pumpAndSettle();
        // Keep the preceding change and scroll in the same example, so
        // replay can reproduce rows growing while outside the viewport.
        for (var step = 0; step < 2; step++) {
          var size = tester.view.physicalSize;
          if (way == 'size') {
            size = Size(
              tc.draw(sampled(const [320, 380, 600, 1000])),
              tc.draw(sampled(const [480, 800, 1200])),
            );
            tester.view.physicalSize = size;
            tester.platformDispatcher.textScaleFactorTestValue = tc.draw(
              sampled(const [1.0, 1.5, 2.0]),
            );
          } else if (way == 'other rows') {
            show(from: loaded ~/ 2 * tc.draw(integers(min: 0, max: 4)));
          } else {
            show(
              changed: tc.draw(booleans())
                  ? {
                      for (var i = 0; i < loaded; i++)
                        if (tc.draw(integers(min: 0, max: 3)) > 0) i,
                    }
                  : const {},
            );
          }
          await tester.pumpAndSettle();
          final by = 400.0 * tc.draw(integers(min: -3, max: 6));
          await tester.dragFrom(size.center(Offset.zero), Offset(0, by));
          await tester.pumpAndSettle();
        }
        Finder button(String id) => byId('actions:#general:$id');
        List<String> inReach() => [
          for (final row in store.state.core.rows)
            if (button(row.id).hitTestable().evaluate().isNotEmpty) row.id,
        ];
        var shown = inReach();
        if (shown.isEmpty) {
          // A tall row can fill several screens, leaving its button
          // above the view. Jump to the nearest built button just once.
          final built = [
            for (final row in store.state.core.rows)
              if (button(row.id).evaluate().isNotEmpty) button(row.id),
          ];
          if (built.isEmpty) {
            expect(
              find.bySemanticsIdentifier(RegExp('^msg:#general:')),
              findsNothing,
            );
            return;
          }
          final log = Scrollable.of(tester.element(built.first));
          final middle = tester.getCenter(find.byWidget(log.widget)).dy;
          double distance(Finder f) => (tester.getCenter(f).dy - middle).abs();
          final nearest = built.reduce(
            (a, b) => distance(a) <= distance(b) ? a : b,
          );
          await _bring(tester, nearest, 0.5);
          shown = inReach();
          expect(shown, isNotEmpty);
        }
        final id = tc.draw(sampled(shown));
        final message = byId('msg:#general:$id');
        final top = tester.getTopLeft(message).dy;
        await tester.tap(byId('actions:#general:$id'));
        await tester.pumpAndSettle();
        opened++;
        expect(message, findsOneWidget);
        expect(tester.getTopLeft(message).dy, closeTo(top, 1));
      }

      await checkProperty((tc) async {
        tester.platformDispatcher.textScaleFactorTestValue = 1;
        final store = await pumpApp(tester, disposeAtEnd: false);
        try {
          await attempt(tc, store);
        } finally {
          // Discard the route and the list even after a failed check.
          await tester.pumpWidget(const SizedBox());
          store.dispose();
        }
      }, testCases: 100);
      expect(opened, greaterThanOrEqualTo(95));
    }, variant: desktop);
  }
}
